//! `physis act check` — post-state predicates with no action.
//!
//! This is the composition point for a *process*'s postcondition: the command
//! runs outside `physis-act`, then its world effect is checked here. The tests
//! pin both the verdict and the honest limit — a check reports, it cannot
//! prevent.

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

/// Stand-in for a process: it touches the world, then we check what it left.
fn run_process(root: &Path, script: &str) {
    let status = Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "process failed: {script}");
}

#[test]
fn check_passes_on_the_world_a_process_left_and_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    run_process(root.path(), "printf hi > made.txt");

    let checked = act(root.path(), &["check", "--expect-present", "made.txt"]);
    assert!(checked.status.success(), "{:?}", checked);
    let stdout = String::from_utf8_lossy(&checked.stdout);
    assert!(stdout.contains("CHECK PASS"), "{stdout}");
    assert!(stdout.contains("report-only"), "{stdout}");

    // A check is a read: no transaction history may appear.
    assert!(!root.path().join(".physis-act").exists());
}

#[test]
fn a_false_predicate_fails_with_exit_2_and_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("kept"), "bytes").unwrap();

    let checked = act(root.path(), &["check", "--expect-present", "missing.txt"]);
    assert_eq!(checked.status.code(), Some(2), "{:?}", checked);
    let stdout = String::from_utf8_lossy(&checked.stdout);
    assert!(stdout.contains("CHECK FAIL"), "{stdout}");
    assert_eq!(
        fs::read_to_string(root.path().join("kept")).unwrap(),
        "bytes"
    );
}

#[test]
fn check_cannot_prevent_a_change_the_process_already_made() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("precious"), "irreplaceable").unwrap();
    run_process(root.path(), "rm precious");

    // The check agrees with the world as it now is — and the bytes are gone.
    let checked = act(root.path(), &["check", "--expect-absent", "precious"]);
    assert!(checked.status.success(), "{:?}", checked);
    assert!(!root.path().join("precious").exists());
}

#[test]
fn check_without_predicates_refuses_with_exit_2() {
    let root = tempfile::tempdir().unwrap();
    let checked = act(root.path(), &["check"]);
    assert_eq!(checked.status.code(), Some(2), "{:?}", checked);
    assert!(String::from_utf8_lossy(&checked.stdout).contains("REFUSED"));
}
