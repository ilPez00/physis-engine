//! `physis support <subject>` — read-side support fold (V-9, design:
//! `docs/plans/2026-12-06-invalidation-design.md` smallest slice item 1).
//!
//! A declared relation's current claim is honest while it stays the latest
//! statement on its subject; an unknown subject reports UNVERIFIABLE
//! instead of inventing support. Premise-moved/transitive semantics are
//! pinned by the runtime unit tests in `physis-runtime` (`support`).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn physis(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn support_honest_on_declared_relation_and_unverifiable_on_unknown() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();

    let observed = physis(path, &["observe"]);
    assert!(observed.status.success(), "observe: {}", text(&observed));

    let declared = physis(path, &["declare", "printer:voron", "RUNS", "job:freight-1"]);
    assert!(declared.status.success(), "declare: {}", text(&declared));
    // "ADMITTED: <subject> at seq N (provenance [..])" — take the subject token.
    let subject = text(&declared)
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_string();
    assert!(
        subject.starts_with("rel|"),
        "unexpected declare output: {}",
        text(&declared)
    );

    let honest = physis(path, &["support", &subject]);
    assert!(honest.status.success(), "support: {}", text(&honest));
    assert!(text(&honest).contains("HONEST"), "{}", text(&honest));

    let unknown = physis(path, &["support", "rel|RUNS|nope:x|nope:y"]);
    assert!(
        unknown.status.success(),
        "support unknown: {}",
        text(&unknown)
    );
    assert!(
        text(&unknown).contains("UNVERIFIABLE"),
        "{}",
        text(&unknown)
    );

    // The fixture files the relations were declared over need not exist;
    // silence unused warnings for fs import parity with sibling tests.
    let _ = fs::metadata(path);
}

#[test]
fn support_assumption_set_roundtrip_and_unknown_set() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();

    assert!(physis(path, &["observe"]).status.success());
    let declared = physis(path, &["declare", "printer:voron", "RUNS", "job:freight-1"]);
    assert!(declared.status.success(), "{}", text(&declared));
    let subject = text(&declared)
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_string();
    assert!(subject.starts_with("rel|"), "{}", text(&declared));

    let assumed = physis(path, &["assume", "demo", "--members", "1,2"]);
    assert!(assumed.status.success(), "assume: {}", text(&assumed));
    assert!(
        text(&assumed).contains("ASSUMED demo"),
        "{}",
        text(&assumed)
    );

    let scoped = physis(path, &["--json", "support", &subject, "--set", "demo"]);
    assert!(scoped.status.success(), "{}", text(&scoped));
    let out = text(&scoped);
    assert!(out.contains("\"assumption_set\": \"demo\""), "{out}");
    assert!(out.contains("\"set_known\": true"), "{out}");
    assert!(out.contains("HONEST"), "{out}");

    let unknown = physis(path, &["--json", "support", &subject, "--set", "nope"]);
    assert!(unknown.status.success(), "{}", text(&unknown));
    let out = text(&unknown);
    assert!(out.contains("\"set_known\": false"), "{out}");
    assert!(out.contains("UNVERIFIABLE"), "{out}");
}
