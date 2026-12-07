//! Batch X, slice 1 of the G2 coverage plan: external / side-effecting verbs
//! proven through their refusal or masked path — never a real effect.
//!
//! Every asserted string was read from the binary first; the probes are
//! `research/loops/results/g2-coverage/probe-x-slice1.txt`. Host-dependent
//! values (session counts, entity counts, timings) are never pinned.
//!
//! Findings recorded in `.superpowers/sdd/2026-11-14-g2-x-slice1/report.md`:
//! the plan's batch X table lists `ontology-reason`, which is not a subcommand
//! of this binary. `export` panicked (`index out of bounds`, cmd_graph.rs:375,
//! rc 101) on an empty graph — fixed in this branch and proven here: it now
//! exports zero nodes honestly and writes `physis-world.html` cwd-relative.
//!
//! Batch-X verbs deliberately absent here, with the reason measured in the
//! probes: `embed` resolves the configured ollama embedder (external, same
//! X-shape as `compile`); `update --check` reports what is published but needs
//! the network; `llm ask` would invoke a configured model (only the
//! no-invocation `llm status` is proven).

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

fn world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), "alpha bravo\n").unwrap();
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

fn must_succeed(o: &Output, what: &str) {
    assert!(
        o.status.success(),
        "`physis {what}` must exit 0: {}",
        err(o)
    );
}

#[test]
fn ask_answers_unknown_rather_than_inventing() {
    let w = world();
    let o = run_in(&[
        "ask",
        "what is the meaning",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("ANSWER") && text.contains("UNKNOWN") && text.contains("INTERPRETATION"),
        "the deterministic backend must answer UNKNOWN with its interpretation, not prose: {text}"
    );
}

#[test]
fn llm_status_reports_the_resolved_provider_without_invoking_it() {
    let w = world();
    let o = run_in(&["llm", "status", "--path", w.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("lang_backend"),
        "status must name the resolved backend setting: {text}"
    );
    assert!(
        text.contains("deterministic"),
        "an unconfigured world resolves to the deterministic backend, and status must say so: {text}"
    );
}

#[test]
fn net_scan_refuses_loopback_without_the_token() {
    let o = run_in(&["net-scan", "127.0.0.1"]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "the missing credential must be a typed refusal: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("PHYSIS_NET_TOKEN"),
        "the refusal must name the credential it needs: {text}"
    );
}

#[test]
fn serve_refuses_an_unbindable_port() {
    // Isolate the cwd: serve initializes a store in the working directory,
    // and a partial ambient store (left by other probes) fails strict load
    // before the bind is ever attempted. A fresh dir gives the bind refusal
    // this test is about (audit 2026-11-19).
    let dir = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(dir.path(), &["serve", "--http", "127.0.0.1:1"]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "an unbindable port must be a typed refusal, not a hang: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("Permission denied"),
        "the refusal must carry the bind error: {text}"
    );
}

#[test]
fn transcribe_refuses_a_missing_file() {
    let o = run_in(&["transcribe", "/tmp/definitely-not-a-recording.wav"]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "a missing audio file must be a typed refusal: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("no file was transcribed"),
        "the refusal must state that nothing was transcribed: {text}"
    );
}

#[test]
fn exec_plans_the_smallest_environment_without_executing() {
    let w = world();
    let o = run_in(&[
        "exec",
        "--",
        "/tmp/definitely-not-a-binary-xyz",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("INTENT") && text.contains("ROUTE"),
        "exec must print the plan it compiled: {text}"
    );
    assert!(
        text.contains("local"),
        "an unadorned binary plans as a local process: {text}"
    );
}

#[test]
fn activity_degrades_to_a_counted_scan_rather_than_an_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(dir.path(), &["activity", "."]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("activity observed in") && text.contains("inaccessible observations:"),
        "activity must report its scan shape, gaps included: {text}"
    );
}

#[test]
fn lean_list_reports_an_empty_statement_set() {
    let w = world();
    let o = run_in(&["lean", "list", "--path", w.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("no statements submitted"),
        "an empty statement set must be stated, not omitted: {text}"
    );
    assert!(
        text.contains("lean submit"),
        "the empty report must name the verb that records one: {text}"
    );
}

#[test]
fn program_check_refuses_a_missing_ir_artifact() {
    let w = world();
    let o = run_in(&[
        "program",
        "check",
        "/tmp/definitely-not-an-ir.json",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "a missing IR artifact must be a typed refusal: {}{}",
        out(&o),
        err(&o)
    );
}

#[test]
fn watch_once_observes_and_exits() {
    let w = world();
    let o = run_cwd(w.path(), &["watch", "--once", "."]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("watching") && text.contains("initial:"),
        "the once-form must report its initial fingerprint and exit: {text}"
    );
}

#[test]
fn solve_refuses_without_intent_and_target() {
    let w = world();
    let o = run_in(&["solve", "--path", w.path().to_str().unwrap()]);
    assert_eq!(
        o.status.code(),
        Some(2),
        "missing required arguments must be the clap refusal: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("--intent <INTENT>") && text.contains("--target <TARGET>"),
        "the refusal must name both missing arguments: {text}"
    );
}

#[test]
fn loop_decide_reports_its_selection_and_an_empty_card_set() {
    let w = world();
    let cwd = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(
        cwd.path(),
        &["loop-decide", "--path", w.path().to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("selected ") && text.contains("0 card(s)"),
        "loop-decide must state what it selected and how many cards it has: {text}"
    );
}

/// `export` reads the world through `--path` but writes `physis-world.html`
/// relative to the WORKING DIRECTORY (same family as `wiki` and `lineage`).
/// The pre-fix binary panicked here (`index out of bounds`, rc 101) whenever
/// the graph had no nodes; the fix guards the BFS on an empty keep set.
#[test]
fn export_writes_its_html_into_the_working_directory_even_for_an_empty_graph() {
    let w = world();
    let cwd = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(
        cwd.path(),
        &["export", "--path", w.path().to_str().unwrap()],
    );
    must_succeed(&o, "export");
    let text = out(&o);
    assert!(
        text.contains("exported") && text.contains("physis-world.html"),
        "export must name the file it wrote: {text}"
    );
    assert!(
        cwd.path().join("physis-world.html").is_file(),
        "the html must land in the working directory"
    );
    assert!(
        !w.path().join("physis-world.html").exists(),
        "the world must not receive the html: export writes cwd-relative"
    );
}

#[test]
fn lens_history_reports_its_passages_and_changes() {
    let w = world();
    let o = run_in(&[
        "lens-history",
        "alpha",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("passage(s) of") && text.contains("change(s)"),
        "lens-history must state its passage and change counts: {text}"
    );
}
