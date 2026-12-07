//! `physis declare` end-to-end: the canonical declaration surface against
//! the built binary (card S1, docs/plans/2026-11-19-m1-relate-demo-substance.md).
//!
//! `CARGO_BIN_EXE_physis` is set for this package, so cargo rebuilds the
//! binary before these tests run — no stale artifact can answer for them.
//! Every test uses a fresh temp tree; no network, no long scan.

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

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn log_rows(tree: &Path) -> Vec<Value> {
    let path = tree.join(".physis-next/observations.jsonl");
    match std::fs::read_to_string(&path) {
        Ok(text) => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).expect("each log row is JSON"))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn declare(tree: &Path, source: &str, pred: &str, target: &str, extra: &[&str]) -> Output {
    let mut args: Vec<&str> = vec!["declare", source, pred, target, "--path"];
    let tree_s = tree.to_str().unwrap();
    args.push(tree_s);
    args.extend_from_slice(extra);
    run(&args)
}

#[test]
fn admitted_declaration_is_claim_verified_and_attributed() {
    let tree = scratch();
    let out = declare(tree.path(), "job:j1", "REQUIRES", "item:crate-1", &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("ADMITTED"), "{}", stdout(&out));

    // The claim surface verifies it against the fold, not the append.
    let claim = run(&[
        "claim",
        "job:j1",
        "REQUIRES",
        "item:crate-1",
        "--path",
        tree.path().to_str().unwrap(),
    ]);
    assert_eq!(claim.status.code(), Some(0), "{}", stdout(&claim));

    // The row went through the canonical path with attribution.
    let rows = log_rows(tree.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["source"], "host");
    assert_eq!(rows[0]["subject"], "rel|REQUIRES|job:j1|item:crate-1");
    assert_eq!(rows[0]["produced_by"], "physis declare");
    assert_eq!(rows[0]["seq"], 0);

    // The endpoints became world entities through the host arm.
    let list = run(&[
        "object",
        "--path",
        tree.path().to_str().unwrap(),
        "list",
        "--json",
    ]);
    assert!(stdout(&list).contains("job:j1"), "{}", stdout(&list));
    assert!(stdout(&list).contains("item:crate-1"), "{}", stdout(&list));
}

#[test]
fn lane_refusal_is_named_and_the_row_stays_in_the_log() {
    let tree = scratch();
    // CONTAINS place->asset has no measured lane (the crossdomain finding).
    let out = declare(
        tree.path(),
        "place:milazzo",
        "CONTAINS",
        "asset:depot-milazzo",
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).contains("REFUSED"), "{}", stdout(&out));
    assert!(stdout(&out).contains("lane refusal"), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("a refusal is a record, not a deletion"),
        "{}",
        stdout(&out)
    );

    // The declaration is retained, and the fold's violation surface names it.
    let rows = log_rows(tree.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["subject"],
        "rel|CONTAINS|place:milazzo|asset:depot-milazzo"
    );
    let check = run(&["ontology-check", tree.path().to_str().unwrap()]);
    let text = format!("{}{}", stdout(&check), stderr(&check));
    assert!(
        text.contains("CONTAINS") || text.contains("contains"),
        "{text}"
    );
    assert!(text.contains("lane refusal"), "{text}");
}

#[test]
fn causes_is_structurally_refused_no_fabricated_causation() {
    let tree = scratch();
    let out = declare(tree.path(), "geo:q1", "CAUSES", "job:j1", &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("lane refusal: CAUSES"),
        "{}",
        stdout(&out)
    );
    let claim = run(&[
        "claim",
        "geo:q1",
        "CAUSES",
        "job:j1",
        "--path",
        tree.path().to_str().unwrap(),
    ]);
    // Absence does not refute: no evidence, exit 2 — and certainly not verified.
    assert_eq!(claim.status.code(), Some(2), "{}", stdout(&claim));
}

#[test]
fn unknown_verb_writes_nothing() {
    let tree = scratch();
    let out = declare(tree.path(), "job:j1", "FOOBAR", "item:c1", &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("unknown predicate"),
        "{}",
        stderr(&out)
    );
    assert!(log_rows(tree.path()).is_empty());
}

#[test]
fn malformed_timestamp_writes_nothing() {
    let tree = scratch();
    let out = declare(
        tree.path(),
        "job:j1",
        "REQUIRES",
        "item:c1",
        &["--valid-from", "yesterday"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(stderr(&out).contains("--valid-from"), "{}", stderr(&out));
    assert!(log_rows(tree.path()).is_empty());
}

#[test]
fn pipe_in_an_id_writes_nothing() {
    let tree = scratch();
    let out = declare(tree.path(), "job|j1", "REQUIRES", "item:c1", &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(log_rows(tree.path()).is_empty());
}

#[test]
fn valid_from_rides_the_declared_temporality_contract_into_the_export() {
    let tree = scratch();
    let out = declare(
        tree.path(),
        "job:j1",
        "REQUIRES",
        "item:crate-1",
        &["--valid-from", "2026-11-01T00:00:00Z"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let dest = tree.path().join("world.cypher");
    let export = run(&[
        "export-relate",
        "--root",
        tree.path().to_str().unwrap(),
        "--out",
        dest.to_str().unwrap(),
    ]);
    assert_eq!(export.status.code(), Some(0), "{}", stderr(&export));
    let script = std::fs::read_to_string(&dest).unwrap();
    assert!(script.contains("REQUIRES"), "{script}");
    assert!(
        script.contains("2026-11-01"),
        "valid_from missing:\n{script}"
    );
}

#[test]
fn duplicate_declaration_dedupes_honestly() {
    let tree = scratch();
    let first = declare(tree.path(), "job:j1", "REQUIRES", "item:crate-1", &[]);
    assert_eq!(first.status.code(), Some(0));
    let second = declare(tree.path(), "job:j1", "REQUIRES", "item:crate-1", &[]);
    assert_eq!(second.status.code(), Some(0), "{}", stderr(&second));
    assert!(
        stdout(&second).contains("ALREADY DECLARED"),
        "{}",
        stdout(&second)
    );
    // Both rows are recorded; the first owns the edge.
    let rows = log_rows(tree.path());
    assert_eq!(rows.len(), 2);
    let export = run(&["export-relate", "--root", tree.path().to_str().unwrap()]);
    let script = stdout(&export);
    let edge_lines: Vec<&str> = script
        .lines()
        .filter(|l| l.contains("[:REQUIRES"))
        .collect();
    assert_eq!(edge_lines.len(), 1, "one edge, not two:\n{script}");
    assert!(
        edge_lines[0].contains("provenance: [0]"),
        "{}",
        edge_lines[0]
    );
}

#[test]
fn actor_is_recorded_as_a_typed_prop() {
    let tree = scratch();
    let out = declare(
        tree.path(),
        "job:j1",
        "REQUIRES",
        "item:c1",
        &["--actor", "gio"],
    );
    assert_eq!(out.status.code(), Some(0));
    let rows = log_rows(tree.path());
    assert_eq!(rows[0]["props"]["actor"], "gio");
}

#[test]
fn json_output_is_machine_readable() {
    let tree = scratch();
    let out = run(&[
        "declare",
        "job:j1",
        "REQUIRES",
        "item:c1",
        "--json",
        "--path",
        tree.path().to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_str(stdout(&out).trim()).expect("JSON");
    assert_eq!(v["state"], "admitted");
    assert_eq!(v["seq"], 0);
    assert_eq!(v["provenance"][0], 0);
}

#[test]
fn redeclaration_after_a_host_tombstone_is_honest_about_the_first() {
    // Measured fold semantics: host-source `removed:rel|` tombstones are not
    // honored by the host arm (the dead_relations pre-pass is code-source
    // only). The edge still cites seq 0, so the redeclaration must report
    // ALREADY DECLARED — not a fresh admission, and not a silent success.
    // The retraction gap is recorded in the card as a follow-up.
    let tree = scratch();
    let out = declare(tree.path(), "job:j1", "REQUIRES", "item:c1", &[]);
    assert_eq!(out.status.code(), Some(0));
    let log = tree.path().join(".physis-next/observations.jsonl");
    let tombstone = serde_json::json!({
        "seq": 1,
        "at": "2026-11-19T00:00:00Z",
        "source": "host",
        "subject": "removed:rel|REQUIRES|job:j1|item:c1",
        "body": "",
        "produced_by": "declare-test retraction",
    });
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(f, "{tombstone}").unwrap();
    let again = declare(tree.path(), "job:j1", "REQUIRES", "item:c1", &[]);
    assert_eq!(again.status.code(), Some(0), "{}", stdout(&again));
    assert!(
        stdout(&again).contains("ALREADY DECLARED"),
        "{}",
        stdout(&again)
    );
    assert!(stdout(&again).contains("[0]"), "{}", stdout(&again));
}
