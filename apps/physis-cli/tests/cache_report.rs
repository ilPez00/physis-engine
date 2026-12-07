use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn cache_report(root: &Path) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json", "cache-report", "--path"])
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

fn write_ledger(root: &Path, body: &str) {
    let path = root.join(".physis-next/session-prefix/ledger.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
}

#[test]
fn cache_report_splits_kinds_labels_estimates_and_counts_torn_lines() {
    let dir = tempfile::tempdir().unwrap();
    write_ledger(
        dir.path(),
        concat!(
            "{\"ts\":1,\"kind\":\"chat\",\"session\":\"a\",\"prompt_bytes\":1000,\"prefix_bytes\":950,\"shared_bytes\":800,\"reuse_ratio\":0.8,\"lines_added\":3}\n",
            "{\"ts\":2,\"kind\":\"handoff\",\"session\":\"b\",\"prompt_bytes\":400,\"prefix_bytes\":380,\"shared_bytes\":300,\"reuse_ratio\":0.75,\"lines_added\":0}\n",
            "not json\n"
        ),
    );
    let report = cache_report(dir.path());
    assert_eq!(report["rows"], 2, "two parseable rows");
    assert_eq!(report["sessions"], 2, "two distinct sessions");
    assert_eq!(
        report["skipped_lines"], 1,
        "a torn line is reported, never hidden"
    );
    assert_eq!(report["chat"]["turns"], 1);
    assert_eq!(report["handoff"]["turns"], 1);
    assert_eq!(report["measured_shared_bytes"], 1100);
    assert_eq!(report["estimated_shared_tokens"], 275, "1100 / 4 B/token");
    assert!(
        report["basis"].as_str().unwrap().contains("measured"),
        "the split between measured bytes and estimated tokens must be in the output"
    );
}

#[test]
fn cache_report_without_a_ledger_is_zero_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let report = cache_report(dir.path());
    assert_eq!(report["rows"], 0);
    assert_eq!(report["sessions"], 0);
    assert_eq!(report["estimated_saved_usd"], 0.0);
    assert_eq!(report["chat"]["reuse_ratio"], 0.0);
}
