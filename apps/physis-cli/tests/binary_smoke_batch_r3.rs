//! Batch R, slice 3 of the G2 coverage plan: read-only verbs proven against a
//! scratch world.
//!
//! Every asserted string was read from the binary first; the probes are
//! `research/loops/results/g2-coverage/probe-slice3.txt`. Host-dependent values
//! (entity/observation counts, world revisions) are never pinned.
//!
//! Batch-R verbs deliberately absent here, with the reason measured in the
//! probes: `nn-search` consults the configured embedder (`EMBEDDER: ollama`) so
//! it is X-shaped until proven offline; `interview` and `related` need the
//! interview corpus (`corpus walk failed` outside it); `forecast` requires
//! `--tariff` (setup this slice does not fake); `packet-verify`'s happy path
//! needs a packet produced by `physis packet` (its refusal IS proven here);
//! `task new` writes worktrees (only the read-only `task list` is proven).

use std::path::Path;
use std::process::{Command, Output};

fn run_in(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn run_cwd(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Two plain-text files observed once; entity ids are `file:a.txt` and
/// `file:b.txt` (plus their document objects).
fn world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), "alpha bravo charlie\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "delta echo\n").unwrap();
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

/// A verb taking `--path <world>`, requiring exit 0 and one substring.
fn read_only(world: &Path, args: &[&str], must_contain: &str) -> String {
    let path = world.to_str().unwrap();
    let mut full = args.to_vec();
    full.extend_from_slice(&["--path", path]);
    let o = run_in(&full);
    assert!(
        o.status.success(),
        "`physis {}` must exit 0: {}",
        args.join(" "),
        err(&o)
    );
    let text = out(&o);
    assert!(
        text.contains(must_contain),
        "`physis {}` must print {:?}: {text}",
        args.join(" "),
        must_contain
    );
    text
}

#[test]
fn query_answers_a_match_for_an_observed_word() {
    let w = world();
    let text = read_only(w.path(), &["query", "alpha"], "document:a.txt");
    assert!(
        !text.trim().is_empty(),
        "a word that occurs in the world must answer with at least one id: {text}"
    );
}

#[test]
fn lens_reports_what_it_showed_for_one_object() {
    let w = world();
    let text = read_only(w.path(), &["lens", "file:a.txt"], "use=structure");
    assert!(
        text.contains("1 shown"),
        "the lens line must state how much it showed: {text}"
    );
}

#[test]
fn path_reports_honest_absence_within_the_hop_budget() {
    let w = world();
    read_only(
        w.path(),
        &["path", "file:a.txt", "file:b.txt"],
        "no path within",
    );
}

#[test]
fn series_says_insufficient_history_instead_of_inventing_a_forecast() {
    let w = world();
    read_only(w.path(), &["series", "file:a.txt"], "insufficient-history");
}

#[test]
fn series_names_the_floor_it_applied_and_absence_is_never_a_pass() {
    let w = world();
    // No periods at all: refusal at the default floor, and still a refusal when
    // the caller lowers the floor to its minimum. Absence is not a short path.
    read_only(
        w.path(),
        &["series", "file:a.txt", "--min-periods", "2"],
        "insufficient-history (0 periods, need 2)",
    );
    let path = w.path().to_str().unwrap();
    let o = run_in(&["series", "file:a.txt", "--min-periods", "1", "--path", path]);
    assert!(!o.status.success(), "a one-point series must be refused");
    assert!(
        err(&o).contains("one point is a value, not a path"),
        "the refusal must say why: {}",
        err(&o)
    );
}

#[test]
fn series_prefix_reads_rows_whose_period_is_part_of_the_identity() {
    let w = world();
    // The fixture world holds code-graph rows with no `period` prop, so a
    // prefix read over it is honestly empty rather than borrowing the
    // exact-subject rows.
    let text = read_only(
        w.path(),
        &["series", "file:", "--prefix"],
        "insufficient-history (0 periods, need 8)",
    );
    assert!(text.contains("prefix"), "the mode must be visible: {text}");
}

#[test]
fn subject_lists_its_rows_at_head_with_provenance() {
    let w = world();
    let text = read_only(w.path(), &["subject", "file:a.txt"], "1 row(s) at head");
    assert!(
        text.contains("fnv:") || text.contains("bytes:"),
        "a subject row must carry at least one observed property: {text}"
    );
}

#[test]
fn values_reports_the_base_and_the_correction_count_at_head() {
    let w = world();
    let text = read_only(
        w.path(),
        &["values", "file:a.txt"],
        "0 correction(s) at head",
    );
    assert!(
        text.contains("base #"),
        "values must name the base revision it read: {text}"
    );
}

#[test]
fn protocol_prints_the_tool_contract_and_the_count_agrees() {
    let o = run_in(&["protocol", "--json"]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    let parsed: serde_json::Value =
        serde_json::from_str(&text).expect("protocol --json must emit valid JSON");
    assert_eq!(
        parsed["protocol"], "2025-06-18",
        "the contract must name its protocol version"
    );
    let count = parsed["count"]
        .as_u64()
        .expect("the contract must count its tools");
    let tools = parsed["tools"]
        .as_array()
        .expect("the contract must list tools");
    assert_eq!(
        count as usize,
        tools.len(),
        "the advertised count must equal the listed tools"
    );
}

#[test]
fn federate_counts_its_edges_across_the_roots_it_was_given() {
    let a = world();
    let b = tempfile::tempdir().expect("temp dir");
    std::fs::write(b.path().join("c.txt"), "alpha bravo charlie\n").unwrap();
    let o = run_in(&["observe", "--json", b.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let o = run_in(&[
        "federate",
        "file:a.txt",
        "--root",
        a.path().to_str().unwrap(),
        "--root",
        b.path().to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("across 2 root(s)"),
        "federate must state how many roots it queried: {text}"
    );
    assert!(
        text.contains("edge(s) for file:a.txt"),
        "federate must name the target it queried: {text}"
    );
}

#[test]
fn mcp_refuses_an_unknown_tool_and_names_the_list_verb() {
    let w = world();
    let o = run_in(&[
        "mcp",
        "definitely-not-a-tool",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert!(
        !o.status.success(),
        "an unknown tool must not exit 0: {}",
        out(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("unknown tool"),
        "the refusal must say the tool is unknown: {text}"
    );
    assert!(
        text.contains("physis.describe"),
        "the refusal must name the verb that lists tools: {text}"
    );
}

#[test]
fn lineage_writes_its_report_into_the_working_directory() {
    let w = world();
    let cwd = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(
        cwd.path(),
        &["lineage", "--path", w.path().to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("openlineage.jsonl"),
        "lineage must name the file it wrote: {text}"
    );
    let report = cwd.path().join("openlineage.jsonl");
    assert!(
        report.exists(),
        "the named report must exist in the working directory, not the world"
    );
}

#[test]
fn review_counts_changed_files_against_the_git_history() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), "alpha bravo charlie\n").unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .expect("git must be spawnable");
        assert!(o.status.success(), "git {:?}: {}", args, err(&o));
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(dir.path().join("a.txt"), "alpha bravo charlie delta\n").unwrap();
    git(&["commit", "-qam", "second"]);
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = read_only(dir.path(), &["review"], "1 changed files; 1 examined");
    assert!(
        text.contains("with no observed test"),
        "review must state the observed-test gap, not hide it: {text}"
    );
}

#[test]
fn packet_verify_refuses_a_missing_packet_by_name() {
    let o = run_in(&["packet-verify", "/tmp/definitely-not-a-packet-dir"]);
    assert!(
        !o.status.success(),
        "a missing packet must not exit 0: {}",
        out(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("read manifest") || text.contains("No such file"),
        "the refusal must name the failed read: {text}"
    );
}

#[test]
fn task_list_reports_an_empty_worktree_set() {
    let dir = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(dir.path(), &["task", "list"]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("no tasks under worktrees/"),
        "an empty task set must be stated, not omitted: {text}"
    );
}
