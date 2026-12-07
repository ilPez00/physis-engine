//! Real CLI contract: full inverse or explicit, retained partial outcome.
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn act(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["act", "--root"])
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn nested_cli_action_and_inverse_restore_fixture() {
    let root = tempfile::tempdir().unwrap();
    let created = act(
        root.path(),
        &["do", "write", "a/b/file", "--content", "approved"],
    );
    assert!(created.status.success(), "{:?}", created);
    assert_eq!(
        fs::read_to_string(root.path().join("a/b/file")).unwrap(),
        "approved"
    );
    let undone = act(root.path(), &["undo"]);
    assert!(undone.status.success(), "{:?}", undone);
    assert!(String::from_utf8_lossy(&undone.stdout).contains("UNDONE"));
    assert!(!root.path().join("a").exists());
    let rows = fs::read_to_string(root.path().join(".physis-act/transactions.jsonl")).unwrap();
    let history: Vec<serde_json::Value> = rows
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1]["status"], "VERIFIED");
    assert_eq!(history[1]["undo_of"], history[0]["id"]);
}

#[test]
fn cli_partial_undo_exits_unsuccessfully_and_history_reports_partial() {
    let root = tempfile::tempdir().unwrap();
    assert!(act(
        root.path(),
        &["do", "write", "a/file", "--content", "approved"]
    )
    .status
    .success());
    fs::write(root.path().join("a/unrelated"), "preserve").unwrap();
    let undone = act(root.path(), &["undo"]);
    assert!(!undone.status.success());
    assert!(!String::from_utf8_lossy(&undone.stdout).contains("UNDONE"));
    assert!(String::from_utf8_lossy(&undone.stderr).contains("PARTIAL"));
    assert!(!root.path().join("a/file").exists());
    assert_eq!(
        fs::read_to_string(root.path().join("a/unrelated")).unwrap(),
        "preserve"
    );
    let history = act(root.path(), &["history"]);
    assert!(history.status.success());
    assert!(String::from_utf8_lossy(&history.stdout).contains("[PARTIAL]"));
    assert!(!act(root.path(), &["undo"]).status.success());
}
