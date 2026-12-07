//! Integration: `scripts/demo-relate-entry.sh` — the M1 recording script.
//!
//! The demo exists so the operator's Relate entry can be recorded reproducibly
//! from a committed fixture instead of a live world. This test is what stops it
//! rotting: if the exporter's output shape changes, the committed expectation
//! stops matching and this fails, rather than the demo breaking on recording
//! day when nobody is watching.
//!
//! It shells the real script with `--check`, so what is tested is the artifact
//! the operator runs, not a re-implementation of it. When no `physis` binary
//! can be found the test **skips with a printed reason** rather than passing
//! silently or failing for an environment problem it did not cause.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `CARGO_MANIFEST_DIR` is the `tests/` crate, so the repo root is its parent.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the tests crate sits directly under the repo root")
        .to_path_buf()
}

/// Find a `physis` binary: an explicit override, the cargo-built test binary's
/// sibling, then the release/debug dirs in the configured target dirs.
fn find_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("PHYSIS_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    // Next to the test executable cargo built for us.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("physis"));
        }
    }
    for env in ["CARGO_TARGET_DIR", "CARGO_TARGET_DIR_RELEASE"] {
        if let Ok(td) = std::env::var(env) {
            for profile in ["release", "debug"] {
                candidates.push(Path::new(&td).join(profile).join("physis"));
            }
        }
    }
    // The two placements this fleet actually uses.
    for td in [
        "/mnt/faststore/cargo-target-physis-next",
        "/mnt/29F19CF06CA44E9F/cargo-target",
    ] {
        for profile in ["release", "debug"] {
            candidates.push(Path::new(td).join(profile).join("physis"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(Path::new(&home).join(".cargo/bin/physis"));
        candidates.push(Path::new(&home).join(".local/bin/physis"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[test]
fn the_m1_demo_transcript_still_matches_its_commitment() {
    let script = repo_root().join("scripts/demo-relate-entry.sh");
    assert!(
        script.is_file(),
        "the demo script is the artifact under test: {}",
        script.display()
    );

    let Some(bin) = find_binary() else {
        eprintln!(
            "SKIPPED: no physis binary found (set PHYSIS_BIN). \
             The demo script itself is present at {}.",
            script.display()
        );
        return;
    };

    let check = Command::new(&script)
        .arg("--check")
        .arg("--bin")
        .arg(&bin)
        .output()
        .expect("run the demo script");

    let stdout = String::from_utf8_lossy(&check.stdout);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        check.status.success(),
        "the demo transcript no longer matches its commitment.\n\
         If the exporter changed on purpose, re-record with `--record`.\n\
         --- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    assert!(
        stdout.contains("matches the committed expectation"),
        "expected the script to say the transcript matched; got:\n{stdout}"
    );
}

#[test]
fn the_demo_script_refuses_to_reuse_a_non_empty_store() {
    // The reason this matters: a demo that silently reuses a store reports
    // stale counts as current on the operator's recording.
    let script = repo_root().join("scripts/demo-relate-entry.sh");
    assert!(script.is_file(), "the demo script must exist");

    let occupied = tempfile::tempdir().unwrap();
    std::fs::write(occupied.path().join("leftover"), b"x").unwrap();

    let out = Command::new(&script)
        .arg("--out")
        .arg(occupied.path())
        .arg("--bin")
        .arg("/bin/true")
        .output()
        .expect("run the demo script");

    assert!(
        !out.status.success(),
        "a non-empty --out must be refused, got success"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("refusing to reuse a store"),
        "the refusal must say why; got:\n{stderr}"
    );
}

#[test]
fn the_demo_script_names_a_missing_binary_instead_of_failing_obscurely() {
    let script = repo_root().join("scripts/demo-relate-entry.sh");
    assert!(script.is_file(), "the demo script must exist");

    let out = Command::new(&script)
        .arg("--bin")
        .arg("/nonexistent/definitely-not-physis")
        .output()
        .expect("run the demo script");

    assert!(
        !out.status.success(),
        "a missing binary must not be a success"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no physis binary"),
        "the failure must name the problem; got:\n{stderr}"
    );
}
