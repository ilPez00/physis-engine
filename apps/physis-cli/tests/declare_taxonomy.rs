//! `physis declare --kind/--scope` — declaration taxonomy slice
//! (docs/plans/2026-12-07-declaration-taxonomy.md).
//!
//! Kinds are interpretation modes recorded as props (`decl-kind`,
//! `scope`): they never change admission or support honesty.
//! Unknown kinds refuse pre-write (exit 2, nothing appended);
//! correlation declarations land as untested hypothesis objects.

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

fn declared_subject(out: &Output) -> String {
    // "ADMITTED: <subject> at seq N (provenance [..])"
    text(out)
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[test]
fn declare_taxonomy_kind_and_scope_ride_the_row() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    assert!(physis(path, &["observe"]).status.success());

    let declared = physis(
        path,
        &[
            "declare",
            "printer:voron",
            "RUNS",
            "job:freight-1",
            "--kind",
            "bias",
            "--scope",
            "demo",
        ],
    );
    assert!(declared.status.success(), "{}", text(&declared));
    let subject = declared_subject(&declared);
    assert!(subject.starts_with("rel|"), "{}", text(&declared));

    let rows = physis(path, &["--json", "subject", &subject]);
    assert!(rows.status.success(), "{}", text(&rows));
    let out = text(&rows);
    assert!(out.contains("decl-kind"), "{out}");
    assert!(out.contains("bias"), "{out}");
    assert!(out.contains("demo"), "{out}");

    // Kind is interpretation, not evidence: honesty unchanged.
    let support = physis(path, &["support", &subject]);
    assert!(support.status.success(), "{}", text(&support));
    assert!(text(&support).contains("HONEST"), "{}", text(&support));
}

#[test]
fn declare_taxonomy_unknown_kind_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    assert!(physis(path, &["observe"]).status.success());

    let bad = physis(
        path,
        &[
            "declare",
            "printer:voron",
            "RUNS",
            "job:freight-2",
            "--kind",
            "vibes",
        ],
    );
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
    assert!(
        text(&bad).contains("unknown declaration kind"),
        "{}",
        text(&bad)
    );

    // Nothing was appended: the same triple without a kind is a fresh
    // admission, not an already-declared echo.
    let good = physis(path, &["declare", "printer:voron", "RUNS", "job:freight-2"]);
    assert!(good.status.success(), "{}", text(&good));
    assert!(text(&good).contains("ADMITTED"), "{}", text(&good));
}

#[test]
fn declare_taxonomy_correlation_is_untested_hypothesis() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    assert!(physis(path, &["observe"]).status.success());

    let declared = physis(
        path,
        &[
            "declare",
            "printer:voron",
            "RUNS",
            "job:freight-9",
            "--kind",
            "correlation",
        ],
    );
    assert!(declared.status.success(), "{}", text(&declared));
    let subject = declared_subject(&declared);
    assert!(subject.starts_with("rel|"), "{}", text(&declared));

    let rows = physis(path, &["--json", "subject", &subject]);
    assert!(rows.status.success(), "{}", text(&rows));
    let out = text(&rows);
    assert!(out.contains("decl-kind"), "{out}");
    assert!(out.contains("correlation"), "{out}");
    assert!(out.contains("untested"), "{out}");
}
