use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn invariants(root: &Path) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json", "invariants", "--path"])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn write_log(root: &Path, body: &str) {
    let dir = root.join(".physis-next");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("observations.jsonl"), body).unwrap();
}

fn append_only(reports: &Value) -> Value {
    reports
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "append-only-history")
        .expect("append-only-history report")
        .clone()
}

#[test]
fn append_only_history_fails_loudly_and_names_the_first_break() {
    let dir = tempfile::tempdir().unwrap();
    write_log(
        dir.path(),
        concat!(
            "{\"seq\":0,\"at\":\"2026-10-01T00:00:00Z\",\"source\":\"fs\",\"subject\":\"file:a\",\"body\":\"x\",\"produced_by\":\"t\"}\n",
            "{\"seq\":5,\"at\":\"2026-10-01T00:00:01Z\",\"source\":\"fs\",\"subject\":\"file:b\",\"body\":\"x\",\"produced_by\":\"t\"}\n",
            "{\"seq\":4,\"at\":\"2026-10-01T00:00:02Z\",\"source\":\"fs\",\"subject\":\"file:c\",\"body\":\"x\",\"produced_by\":\"t\"}\n",
        ),
    );
    let report = append_only(&invariants(dir.path()));
    assert_eq!(report["status"], "FAIL", "a backwards seq must FAIL");
    let detail = report["detail"].as_str().unwrap();
    assert!(
        detail.contains("NOT seq-monotonic"),
        "the detail must not claim monotonic; got: {detail}"
    );
    assert!(
        detail.contains("5 then 4"),
        "the FAIL must name the offending seqs; got: {detail}"
    );
}

#[test]
fn a_monotonic_log_passes_append_only_history() {
    let dir = tempfile::tempdir().unwrap();
    write_log(
        dir.path(),
        concat!(
            "{\"seq\":0,\"at\":\"2026-10-01T00:00:00Z\",\"source\":\"fs\",\"subject\":\"file:a\",\"body\":\"x\",\"produced_by\":\"t\"}\n",
            "{\"seq\":1,\"at\":\"2026-10-01T00:00:01Z\",\"source\":\"fs\",\"subject\":\"file:b\",\"body\":\"x\",\"produced_by\":\"t\"}\n",
        ),
    );
    let report = append_only(&invariants(dir.path()));
    assert_eq!(report["status"], "PASS");
    assert!(report["detail"].as_str().unwrap().contains("seq-monotonic"));
}
