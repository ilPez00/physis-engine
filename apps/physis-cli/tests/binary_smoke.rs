//! The invocation contract of the built `physis` binary, pinned.
//!
//! `CARGO_BIN_EXE_physis` is set for this package because the package owns the
//! binary, so cargo rebuilds it before these tests run — this file cannot test a
//! stale artifact (unlike `demo_e2e.rs`, which walks up to `target/debug/physis`
//! unless `PHYSIS_BIN` overrides it).
//!
//! Scope is deliberately a smoke gate, not the 111-verb census: five assertions
//! that the binary starts, reports its surface, accepts a real observation, and
//! refuses. Everything runs against a temp tree with two files, no network and no
//! long scan.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .output()
        .expect("the built physis binary must be spawnable")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Two small files in a temp tree: one Rust source, one markdown note.
fn scratch_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("lib.rs"), "pub fn alpha() -> u32 { 41 }\n").unwrap();
    std::fs::write(
        dir.path().join("notes.md"),
        "# Notes\nalpha is the entry point.\n",
    )
    .unwrap();
    dir
}

fn observe(tree: &Path) {
    let out = run(&["observe", "--json", tree.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "observe must succeed on a scratch tree: {}",
        stderr(&out)
    );
}

#[test]
fn help_exits_zero_and_lists_the_core_verbs() {
    let out = run(&["--help"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let help = stdout(&out);
    assert!(help.contains("Usage: physis"), "{help}");
    for verb in ["observe", "query", "serve", "terminal"] {
        assert!(
            help.contains(&format!("  {verb} ")) || help.contains(&format!("  {verb}\n")),
            "`--help` must advertise `{verb}`: {help}"
        );
    }
}

#[test]
fn version_exits_zero_and_prints_a_semver_line() {
    let out = run(&["--version"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let line = stdout(&out).lines().next().unwrap_or("").to_string();
    let rest = line
        .strip_prefix("physis ")
        .unwrap_or_else(|| panic!("expected a `physis <semver>` line, got: {line}"));
    let parts: Vec<&str> = rest.trim().split('.').collect();
    assert_eq!(parts.len(), 3, "expected three version components: {line}");
    assert!(
        parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
        "expected numeric version components: {line}"
    );
}

#[test]
fn an_unknown_verb_exits_non_zero_and_names_it() {
    let out = run(&["frobnicate"]);
    assert!(
        !out.status.success(),
        "an unknown verb must not exit 0: {}",
        stdout(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("unrecognized subcommand") && err.contains("frobnicate"),
        "the usage error must name the bad verb: {err}"
    );
}

#[test]
fn observe_then_query_round_trips_on_a_scratch_tree() {
    let tree = scratch_tree();
    let path = tree.path().to_str().unwrap();

    let observed = run(&["observe", "--json", path]);
    assert!(observed.status.success(), "{}", stderr(&observed));
    let report: Value = serde_json::from_str(&stdout(&observed))
        .unwrap_or_else(|e| panic!("observe --json must be JSON ({e}): {}", stdout(&observed)));
    let entities = report["entities"]
        .as_u64()
        .unwrap_or_else(|| panic!("observe --json must report entities: {report}"));
    assert!(entities > 0, "two files must produce entities: {report}");

    let queried = run(&["query", "--json", "what depends on alpha?", "--path", path]);
    assert!(queried.status.success(), "{}", stderr(&queried));
    let answer: Value = serde_json::from_str(&stdout(&queried))
        .unwrap_or_else(|e| panic!("query --json must be JSON ({e}): {}", stdout(&queried)));
    assert_eq!(answer["question"], "what depends on alpha?");
    assert!(
        answer["results"].is_array(),
        "query --json must answer with a results array, empty or not: {answer}"
    );
}

#[test]
fn a_refusal_exits_non_zero_with_a_typed_message() {
    let tree = scratch_tree();
    let path = tree.path().to_str().unwrap();
    observe(tree.path());

    // `context <missing>` is NOT a refusal: it exits 0 and answers "none
    // recorded (absence of evidence, not evidence of absence)". The refusal this
    // binary really has is the invariant check on a store with no claims: exit 2,
    // the documented "vacuous-or-unverifiable" verdict, so an empty store can
    // never be read as "held".
    let out = run(&["invariant", "check", "--path", path]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an empty store is vacuous, not held (rc 2): stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("no stored invariants"),
        "the refusal must name the condition: {}",
        stdout(&out)
    );
}
