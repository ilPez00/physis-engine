//! Gate verdicts must name the ambient context they were reached in.
//!
//! Three confident false negatives in one day (GitHub issue #1) —
//! a stale rlib from a `target/` dir shared across worktrees, an
//! unpinned toolchain whose rustfmt differed per machine, and a
//! gate FAIL that did not reproduce on another line — were all
//! verdicts about the machine, not the code, and none could prove
//! it either way, because the receipt recorded no context. The
//! fix: every gate declares the ambient inputs it reads
//! (toolchain, target dir, store dir, working tree), and the
//! measured values travel with the verdict.
//!
//! This suite pins the contract the fix rests on: the capture
//! measures every declared input, the pin is read from the tree's
//! own file rather than guessed, a receipt names its context and
//! its declared inputs, and a recorded task outcome carries the
//! context it was reached in.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use physis_task::ambient::{AmbientContext, AmbientInput, GateReceipt};
use physis_task::{CheckStatus, Task};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A declared set, in the order the vocabulary is documented.
fn declared(inputs: &[AmbientInput]) -> BTreeSet<AmbientInput> {
    inputs.iter().copied().collect()
}

/// Parse the channel out of the tree's own pin file, with code
/// independent of the capture, so a drift between the two is a
/// finding rather than a shared bug.
fn pinned_channel(root: &Path) -> String {
    let text = std::fs::read_to_string(root.join("rust-toolchain.toml"))
        .expect("this tree pins its toolchain");
    text.lines()
        .find_map(|line| {
            let rest = line.trim().strip_prefix("channel")?;
            let value = rest
                .trim_start()
                .trim_start_matches('=')
                .trim()
                .trim_matches('"');
            (!value.is_empty()).then(|| value.to_string())
        })
        .expect("the pin file declares a channel")
}

#[test]
fn ambient_capture_measures_every_declared_input() {
    let root = root();
    let ctx = AmbientContext::measure(&root);

    // Toolchain: this suite runs under a measurable toolchain, and
    // the machine's own tools are named.
    assert!(
        ctx.toolchain.rustc.is_some() && ctx.toolchain.cargo.is_some(),
        "the toolchain this suite runs under must be measurable: {:?}",
        ctx.toolchain
    );

    // Target dir: the resolved build cache, honouring an override.
    let expected_target = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => root.join("target"),
    };
    assert_eq!(ctx.target_dir, expected_target);

    // Store dir: the same resolution the store itself uses — one
    // source of truth, not a second parser of PHYSIS_STORE_DIR.
    assert_eq!(
        ctx.store_dir,
        physis_store::StorePaths::for_tree(&root).root
    );

    // Working tree: this checkout has a HEAD.
    assert!(
        ctx.working_tree.head.is_some(),
        "the repo root is a git checkout, so its HEAD must be named: {:?}",
        ctx.working_tree
    );
}

#[test]
fn the_toolchain_pin_is_read_from_the_tree_not_guessed() {
    let root = root();
    let ctx = AmbientContext::measure(&root);
    assert_eq!(
        ctx.toolchain.pin,
        Some(pinned_channel(&root)),
        "the capture must report exactly the channel this tree pins, \
         so a receipt from this tree can be compared against one from \
         another machine"
    );
}

#[test]
fn an_unpinned_tree_is_recorded_as_unpinned() {
    // The exact class of the second false negative: a tree that
    // pins no toolchain. The capture records that fact; it does
    // not borrow a pin from the environment or another tree.
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = AmbientContext::measure(dir.path());
    assert_eq!(
        ctx.toolchain.pin, None,
        "a tree with no rust-toolchain.toml must be recorded as unpinned"
    );
    // Unpinned is a fact about the tree, not the machine: the
    // machine's own toolchain is still named.
    assert!(ctx.toolchain.rustc.is_some());
}

#[test]
fn a_gate_receipt_names_its_context_and_its_declared_inputs() {
    let root = root();
    let receipt = GateReceipt::new(
        "gate/fmt",
        CheckStatus::Passed,
        declared(&[AmbientInput::Toolchain, AmbientInput::WorkingTree]),
        &root,
    );
    let line = receipt.to_receipt_line().expect("one JSON line");
    let json: serde_json::Value = serde_json::from_str(&line).expect("the line is one JSON object");

    assert_eq!(json["card"], "gate/fmt");
    assert_eq!(json["verdict"], "passed");
    // The declaration is part of the receipt: which inputs a gate
    // reads is what makes a later comparison attributable.
    assert_eq!(
        json["declared"],
        serde_json::json!(["toolchain", "working_tree"])
    );
    // And the context is measured, not asserted.
    assert!(
        json["context"]["toolchain"]["rustc"].is_string(),
        "the toolchain must be named: {json}"
    );
    assert!(
        json["context"]["working_tree"]["head"].is_string(),
        "this tree is a git checkout, so its HEAD must be named: {json}"
    );
}

#[test]
fn a_receipt_round_trips_through_json() {
    let root = root();
    let receipt = GateReceipt::new(
        "gate/ci",
        CheckStatus::Failed,
        declared(&[
            AmbientInput::Toolchain,
            AmbientInput::TargetDir,
            AmbientInput::StoreDir,
            AmbientInput::WorkingTree,
        ]),
        &root,
    );
    let line = receipt.to_receipt_line().expect("one JSON line");
    let back: GateReceipt = serde_json::from_str(&line).expect("loads back");
    assert_eq!(back, receipt, "a receipt row must load back unchanged");
}

#[test]
fn a_dirty_working_tree_is_counted_not_silently_ignored() {
    // A verdict on a tree someone is mid-edit on cannot be
    // attributed to the tree; the dirty count is what says so.
    let dir = tempfile::tempdir().expect("tempdir");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(
        git(&["init", "-q"]).status.success(),
        "git init must work in a tempdir"
    );
    std::fs::write(dir.path().join("a.rs"), "pub fn a() {}\n").unwrap();
    git(&["add", "a.rs"]);
    assert!(git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "A",
    ])
    .status
    .success());
    // The edit nobody committed: the state a concurrent agent
    // leaves a gate in.
    std::fs::write(dir.path().join("a.rs"), "pub fn b() {}\n").unwrap();

    let ctx = AmbientContext::measure(dir.path());
    assert!(
        ctx.working_tree.head.is_some(),
        "a committed tempdir has a HEAD: {:?}",
        ctx.working_tree
    );
    assert!(
        ctx.working_tree.dirty >= 1,
        "an uncommitted edit must be counted, not silently ignored: {:?}",
        ctx.working_tree
    );
}

fn fixture_task(root: &Path) -> Task {
    let dir = root.join("worktrees").join("task-ambient-1");
    std::fs::create_dir_all(&dir).unwrap();
    Task {
        id: "task-ambient-1".into(),
        path: dir,
        goal: "name the context".into(),
        context: None,
        affected_entities: vec![],
        expected_tests: vec![],
        invariants: vec![],
        target: "file:a.rs".into(),
        target_source: "explicit".into(),
        declared_checks: vec!["check:ambient".into()],
        checks_declared: true,
        created_seq: Some(1),
    }
}

#[test]
fn a_recorded_task_outcome_carries_the_context_it_was_reached_in() {
    // The wiring half of the contract: `record_outcome` measures
    // the task worktree — the tree the checks ran in — and the
    // outcome names it, in outcome.json and in the canonical
    // observation alike.
    let root = tempfile::tempdir().expect("tempdir");
    let task = fixture_task(root.path());
    physis_store::StorePaths::for_tree(root.path())
        .ensure()
        .unwrap();

    // A baseline at the task's created_seq, then one real edit
    // after it, so the outcome has a delta to describe.
    let mut baseline = physis_kernel::Observation::new("test", "file:a.rs").by("t");
    baseline.seq = 1;
    let mut edit = physis_kernel::Observation::new("test", "file:b.rs").by("t");
    edit.seq = 2;
    let snap = physis_query::build_snapshot(&[baseline, edit], None, None);

    let outcome = physis_task::record_outcome(
        root.path(),
        &task,
        &[physis_task::CheckOutcome {
            name: "check:ambient".into(),
            status: CheckStatus::Passed,
            detail: None,
        }],
        &snap,
        None,
    )
    .expect("records");

    let ambient = outcome
        .ambient
        .clone()
        .expect("a recorded outcome names the context it was reached in");
    // Measured at the task worktree: the store dir resolves
    // against the tree the checks ran in, through the store's
    // own resolver — not a second source of truth.
    assert_eq!(
        ambient.store_dir,
        physis_store::StorePaths::for_tree(&task.path).root
    );
    assert!(
        ambient.toolchain.rustc.is_some(),
        "the toolchain of the recording machine is named: {ambient:?}"
    );

    // The canonical observation carries the context too, so the
    // world — not only the dossier beside the worktree — knows
    // what the verdict was reached in. The log is parsed, not
    // string-matched: the body is a JSON string inside a JSONL
    // row, so its quotes are escaped in the raw line.
    let (logged, _truncated) = physis_store::load_observations(
        &physis_store::StorePaths::for_tree(root.path()).observations(),
    );
    assert!(
        logged
            .iter()
            .any(|o| o.subject.contains("task-outcome:") && o.body.contains("\"ambient\"")),
        "the recorded observation must carry the ambient context"
    );

    // And the outcome.json beside the dossier round-trips it.
    let on_disk: physis_task::TaskOutcome =
        serde_json::from_str(&std::fs::read_to_string(task.path.join("outcome.json")).unwrap())
            .unwrap();
    assert_eq!(on_disk.ambient, outcome.ambient);
}

#[test]
fn an_outcome_json_from_before_the_ambient_field_still_loads() {
    // Back-compat, pinned: an outcome written before this field
    // existed must load with no ambient context rather than
    // failing to parse — the field is a record, not a gate.
    let old = r#"{"task_id":"task-001","revision":"seq:2","observed_seq":2,
        "changed_subjects":[],"excluded_subjects":0,"checks":[],
        "verdict":"unrun","recorded_seq":null}"#;
    let o: physis_task::TaskOutcome = serde_json::from_str(old).expect("loads");
    assert_eq!(
        o.ambient, None,
        "an outcome with no context recorded must load as none"
    );
}
