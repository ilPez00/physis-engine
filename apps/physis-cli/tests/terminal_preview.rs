use std::process::Command;

#[test]
fn terminal_defaults_to_a_proposal_without_spawning() {
    let root = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json", "terminal", "--path"])
        .arg(root.path())
        .args(["--", "git", "status"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        value["outcome"].is_null(),
        "default terminal spawned: {value}"
    );
    assert!(value["receipt"].is_null());
    assert_eq!(value["plan"]["will_execute"], false);
}
