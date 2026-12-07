//! The coverage tail of the G2 plan: the heavier batch-W verbs, the gate
//! three-valued contract, the honest-zero route, and the batch-G corpus
//! refusal — every asserted string read from the binary first (probes in
//! `research/loops/results/g2-coverage/probe-tail.txt`).
//!
//! `demo` writes its world under `/tmp` and NAMES it; the test reads that name
//! from the output and removes it — that is the stated teardown. The batch-G
//! verbs (`quiz`, `cheat`, `prim`, `arch`) are pinned at their typed corpus
//! refusal only: the real journey stays G4, named not faked.
//!
//! `llm ask` is recorded, not tested: on this host it invokes a configured
//! local llama-server (external, and the host's model fails to load) — the
//! no-invocation `llm status` is already proven in `binary_smoke_batch_x.rs`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run_in(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn run_cwd(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn must_succeed(o: &Output, what: &str) {
    assert!(
        o.status.success(),
        "`physis {what}` must exit 0: {}",
        err(o)
    );
}

fn world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), "alpha bravo\n").unwrap();
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

#[test]
fn demo_runs_the_full_loop_and_names_the_world_it_leaves() {
    let cwd = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(cwd.path(), &["demo"]);
    must_succeed(&o, "demo");
    let text = out(&o);
    assert!(
        text.contains("OBSERVE") && text.contains("remember"),
        "demo must walk its observe→…→remember loop: {text}"
    );
    let left = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("world left at "))
        .expect("demo must name the world it leaves behind")
        .trim()
        .to_string();
    assert!(
        Path::new(&left).exists(),
        "the named demo world must exist: {left}"
    );
    std::fs::remove_dir_all(&left).expect("the stated teardown must succeed");
}

#[test]
fn computer_prints_the_world_trace_and_stops_without_the_tui() {
    let w = world();
    let o = run_cwd(w.path(), &["computer"]);
    must_succeed(&o, "computer");
    let text = out(&o);
    assert!(
        text.contains("THE WORLD"),
        "computer must show the world it built: {text}"
    );
    assert!(
        text.contains("entities"),
        "computer must report entity counts: {text}"
    );
}

#[test]
fn gate_verifies_when_every_claim_has_a_cited_edge() {
    let w = world();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("claims.txt");
    std::fs::write(&file, "file:a.txt DEFINES document:a.txt::1\n").unwrap();
    let o = run_in(&[
        "gate",
        file.to_str().unwrap(),
        "--path",
        w.path().to_str().unwrap(),
    ]);
    must_succeed(&o, "gate claims.txt");
    let text = out(&o);
    assert!(
        text.contains("VERIFIED") && text.contains("1 verified, 0 refuted, 0 no evidence"),
        "a fully verified claims file must exit 0 with the summary: {text}"
    );
}

#[test]
fn gate_answers_no_evidence_with_exit_two() {
    let w = world();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("claims.txt");
    std::fs::write(&file, "file:a.txt CALLS file:zzz\n").unwrap();
    let o = run_in(&[
        "gate",
        file.to_str().unwrap(),
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(2),
        "the contract is exit 2 for any no-evidence: {}{}",
        out(&o),
        err(&o)
    );
    assert!(
        out(&o).contains("1 no evidence"),
        "the summary must count the no-evidence verdicts: {}",
        out(&o)
    );
}

#[test]
fn gate_refuses_invalid_input_with_exit_three() {
    let w = world();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("claims.txt");
    std::fs::write(&file, "not a valid claim line\n").unwrap();
    let o = run_in(&[
        "gate",
        file.to_str().unwrap(),
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(3),
        "the contract is exit 3 for invalid input: {}{}",
        out(&o),
        err(&o)
    );
}

#[test]
fn release_reclassifies_append_only_with_actor_and_reason() {
    let w = world();
    let o = run_in(&[
        "release",
        "file:a.txt",
        "--reason",
        "coverage probe",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    must_succeed(&o, "release file:a.txt");
    let text = out(&o);
    assert!(
        text.contains("released file:a.txt") && text.contains("reason: coverage probe"),
        "release must name the object and carry the reason: {text}"
    );
    assert!(
        text.contains("(seq "),
        "release must report the append-only sequence: {text}"
    );
}

#[test]
fn act_verify_refuses_a_missing_plan_by_name() {
    let w = world();
    let o = run_in(&[
        "act-verify",
        "/tmp/definitely-not-a-plan.json",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "a missing plan must be a typed refusal: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("not found"),
        "the refusal must name the missing plan: {text}"
    );
}

#[test]
fn route_reports_an_honest_zero_over_no_stores() {
    let w = world();
    let o = run_cwd(w.path(), &["route", "--rep", "r1", "."]);
    must_succeed(&o, "route --rep r1 .");
    let text = out(&o);
    assert!(
        text.contains("ROUTE rep=r1") && text.contains("0 candidates · 0 stops"),
        "with no distribution stores the route must be an honest zero: {text}"
    );
    assert!(
        text.contains("HEURISTIC") || text.contains("nearest-neighbour"),
        "route must state its method, not claim optimality: {text}"
    );
}

#[test]
fn corpus_bound_verbs_refuse_with_the_same_typed_error() {
    let w = world();
    for verb in [
        vec!["quiz", "rust"],
        vec!["cheat"],
        vec!["prim", "abstain"],
        vec!["arch", "how to parse"],
    ] {
        let mut args: Vec<&str> = verb.clone();
        args.extend_from_slice(&["--path", w.path().to_str().unwrap()]);
        let o = run_in(&args);
        assert_eq!(
            o.status.code(),
            Some(1),
            "`physis {:?}` must refuse outside the corpus: {}{}",
            verb,
            out(&o),
            err(&o)
        );
        let text = format!("{}{}", out(&o), err(&o));
        assert!(
            text.contains("corpus walk failed"),
            "the refusal must name the missing corpus: {text}"
        );
    }
}
