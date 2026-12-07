//! P6 acceptance: after APPLY the world is observed again, and the canvas
//! delta is exactly the plan's moves — the same observation the CLI folds
//! (the observe summary is printed as the receipt), never a second bookkeeping
//! layer.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn physis_bin() -> std::path::PathBuf {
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
    let inbox = dir.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("photo.jpg"), "jpeg").unwrap();
    std::fs::write(inbox.join("notes.txt"), "text").unwrap();
    std::fs::write(inbox.join("song.mp3"), "audio").unwrap();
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

fn file_rows(root: &Path) -> BTreeSet<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_physis-overlay"))
        .arg("--snapshot")
        .arg("--canvas")
        .arg("--canvas-cap")
        .arg("500")
        .arg("--path")
        .arg(root)
        .output()
        .expect("overlay canvas");
    assert!(
        out.status.success(),
        "canvas failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix("FILE "))
        .map(str::to_string)
        .collect()
}

#[test]
fn apply_then_observe_lands_exactly_the_plans_moves_in_the_world() {
    let world = fixture();
    let root = world.path();
    let before = file_rows(root);
    assert!(before.contains("file:Inbox/photo.jpg"), "{before:?}");

    let out = Command::new(env!("CARGO_BIN_EXE_physis-overlay"))
        .arg("--exec")
        .arg("Organize folder Inbox")
        .arg("--apply")
        .arg("--observe")
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin())
        .output()
        .expect("overlay apply+observe");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}");
    assert!(text.contains("ROUTE sort-apply"), "{text}");
    assert!(text.contains("APPLIED 3 move(s)"), "{text}");
    assert!(
        text.lines().any(|l| l.starts_with("OBSERVED ")),
        "the observe receipt must start on its own line (not glued to the last plan row): {text}"
    );
    assert!(text.contains("CANVAS delta:"), "{text}");
    assert!(
        text.contains("->"),
        "the delta must state revision movement: {text}"
    );

    let after = file_rows(root);
    for moved in [
        "file:Inbox/photo.jpg",
        "file:Inbox/notes.txt",
        "file:Inbox/song.mp3",
    ] {
        assert!(
            !after.contains(moved),
            "`{moved}` must be tombstoned: {after:?}"
        );
    }
    for landed in [
        "file:Inbox/Sorted/Images/photo.jpg",
        "file:Inbox/Sorted/Documents/notes.txt",
        "file:Inbox/Sorted/Audio/song.mp3",
    ] {
        assert!(
            after.contains(landed),
            "`{landed}` must be observed after the apply: {after:?}"
        );
    }

    // The delta is the move set, not a rebuild: only the three destinations
    // were added among file rows.
    let added: Vec<_> = after.difference(&before).collect();
    assert_eq!(
        added.len(),
        3,
        "added rows must be exactly the plan: {added:?}"
    );
    let removed: Vec<_> = before.difference(&after).collect();
    assert_eq!(
        removed.len(),
        3,
        "removed rows must be exactly the plan: {removed:?}"
    );
}
