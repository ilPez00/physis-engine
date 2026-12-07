//! The snapshot is the deterministic contract of the overlay shell (HUD
//! pattern): two runs byte-equal, and it must run in a bare checkout with no
//! store at all.

use std::path::Path;
use std::process::Command;

fn snap(root: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_physis-overlay"))
        .arg("--snapshot")
        .arg("--path")
        .arg(root)
        .output()
        .expect("physis-overlay should run");
    assert!(
        out.status.success(),
        "snapshot failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("snapshot text is utf8")
}

#[test]
fn snapshot_is_deterministic_across_runs() {
    let dir = tempfile::tempdir().unwrap();
    let a = snap(dir.path());
    let b = snap(dir.path());
    assert_eq!(a, b, "snapshot must be byte-stable across two runs");
    assert!(a.contains("hidden -> visible -> hidden"), "{a}");
    assert!(a.contains("current state: summoned"), "{a}");
}

#[test]
fn snapshot_boots_store_free_in_a_bare_checkout() {
    // A directory with no .physis-next, no store: the snapshot never loads the
    // world, so the overlay shell demonstrably returns before any heavy load.
    let dir = tempfile::tempdir().unwrap();
    let txt = snap(dir.path());
    assert!(txt.contains("root:"), "{txt}");
    for lane in [
        "command box: phase 2",
        "semantic canvas: phase 3",
        "PREVIEW -> APPLY: phase 4",
        "memory / claims panes: phase 5 (delivered; multi-root world list NOT MEASURED)",
    ] {
        assert!(txt.contains(lane), "missing lane `{lane}`: {txt}");
    }
}
