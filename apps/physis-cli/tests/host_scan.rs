use serde_json::Value;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "physis {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn parse_ndjson(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("host observation must be JSON"))
        .collect()
}

#[test]
fn host_scan_emits_ndjson_observations() {
    let out = run(&["host-scan"]);
    let rows = parse_ndjson(&out.stdout);
    assert!(
        !rows.is_empty(),
        "host scan must report at least the machine"
    );
    assert!(
        rows.iter()
            .any(|r| r["subject"].as_str().unwrap_or("").starts_with("machine:")),
        "the machine identity must be present"
    );
}

#[test]
fn host_dry_run_reads_without_writing_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(&["host", "--dry-run", dir.path().to_str().unwrap()]);
    let rows = parse_ndjson(&out.stdout);
    assert!(!rows.is_empty(), "dry run must still return observations");
    assert!(
        !dir.path().join(".physis-next").exists(),
        "dry run must not create a store"
    );
}
