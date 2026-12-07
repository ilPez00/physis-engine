//! P2 acceptance: the language box rides `physis jarvis --json` verbatim — the
//! route it reports is the CLI's own, an assertion is recorded as an assertion
//! (never as evidence), a verification over the same world cites the assertion
//! it found, and a line the CLI cannot route exits as `no-match` without
//! inventing an action.

use std::path::{Path, PathBuf};
use std::process::Command;

fn physis_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("PHYSIS_BIN") {
        return p.into();
    }
    let here = std::env::current_exe().expect("test binary path");
    let candidate = here
        .parent()
        .and_then(|deps| deps.parent())
        .expect("target/debug")
        .join("physis");
    assert!(
        candidate.is_file(),
        "physis binary not found at {}; build it with `cargo build -p physis-cli` \
         or set PHYSIS_BIN",
        candidate.display()
    );
    candidate
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    let out = Command::new(physis_bin())
        .arg("observe")
        .arg(dir.path())
        .output()
        .expect("physis observe");
    assert!(
        out.status.success(),
        "fixture observe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    dir
}

fn exec(root: &Path, line: &str) -> (String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_physis-overlay"))
        .arg("--exec")
        .arg(line)
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin())
        .output()
        .expect("physis-overlay should run");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn typed_assertion_then_verification_share_the_world_receipt() {
    let world = fixture();
    let root = world.path();

    let (asserted, code) = exec(root, "assert device | is_a | equipment");
    assert_eq!(code, 0, "{asserted}");
    assert!(asserted.contains("ROUTE assert"), "{asserted}");
    assert!(
        asserted.contains("RECORDED observation #"),
        "an assertion must show the observation it recorded: {asserted}"
    );
    assert!(
        asserted.contains("assertion_not_verified"),
        "a recorded assertion must not masquerade as evidence: {asserted}"
    );

    // The same world answers the verification, citing the assertion's seq.
    let (verified, code) = exec(root, "verify device | is_a | equipment");
    assert_eq!(code, 0, "{verified}");
    assert!(verified.contains("ROUTE verify"), "{verified}");
    assert!(
        verified.contains("VERDICT supported"),
        "the recorded assertion must be found as support: {verified}"
    );
    assert!(
        verified.contains("+1 -0"),
        "positive evidence must name its count: {verified}"
    );
}

#[test]
fn unknown_capability_is_no_match_and_never_invents_an_action() {
    let world = fixture();
    let root = world.path();
    let (text, code) = exec(root, "launch the printer fleet");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("ROUTE no-match"), "{text}");
    assert!(
        text.contains("no deterministic route or world match. Nothing executed."),
        "{text}"
    );
    for invented in ["RECORDED", "PLAN", "APPLIED"] {
        assert!(
            !text.contains(invented),
            "a no-match must not claim `{invented}`: {text}"
        );
    }

    // Deterministic: the same unmatched line twice is byte-equal.
    let (again, _) = exec(root, "launch the printer fleet");
    assert_eq!(text, again);
}
