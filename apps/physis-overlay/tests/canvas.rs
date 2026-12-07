//! P3 acceptance: the semantic canvas is the fold's own rows — concept kinds at
//! the top, files and symbols below — deterministic across runs, and capped
//! with an explicit truncation line instead of a silent cut.

use std::path::Path;
use std::process::Command;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn alpha() { beta(); }\npub fn beta() {}\n",
    )
    .unwrap();
    // The canvas displays the fold; a tree without an observation log is an
    // empty world, so the fixture observes first (the same explicit step a
    // user takes in the overlay).
    let physis = std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.parent()
                .and_then(|d| d.parent())
                .map(|d| d.join("physis"))
        })
        .filter(|p| p.is_file())
        .expect("physis binary beside the test build; run `cargo build -p physis-cli`");
    let out = Command::new(physis)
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

fn canvas_run(root: &Path, cap: usize) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_physis-overlay"))
        .arg("--snapshot")
        .arg("--canvas")
        .arg("--canvas-cap")
        .arg(cap.to_string())
        .arg("--path")
        .arg(root)
        .output()
        .expect("overlay should run");
    assert!(
        out.status.success(),
        "canvas failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn canvas_is_the_fold_deterministic_and_fully_counted() {
    let world = fixture();
    let root = world.path();
    let a = canvas_run(root, 200);
    let b = canvas_run(root, 200);
    assert_eq!(a, b, "the same fold must render the same bytes");

    for needle in [
        "CANVAS revision",
        "KIND file",
        "KIND symbol",
        "FILE file:src/lib.rs",
        "SYMBOL symbol:src/lib.rs::alpha",
    ] {
        assert!(a.contains(needle), "missing `{needle}`:\n{a}");
    }
    assert!(!a.contains("truncated=true"), "nothing was capped:\n{a}");

    // Every object is counted exactly once: the kind tallies sum to the total.
    let total: usize = a
        .split("CANVAS revision ")
        .nth(1)
        .and_then(|s| s.split(" · ").nth(1))
        .and_then(|s| s.split(' ').next())
        .and_then(|s| s.parse().ok())
        .expect("canvas total");
    let summed: usize = a
        .lines()
        .filter_map(|l| l.strip_prefix("KIND "))
        .map(|rest| rest.rsplit(' ').next().unwrap().parse::<usize>().unwrap())
        .sum();
    assert_eq!(
        total, summed,
        "kind tallies must sum to the object total:\n{a}"
    );
}

#[test]
fn capped_canvas_says_what_it_left_out_exactly_once() {
    let world = fixture();
    let text = canvas_run(world.path(), 1);
    assert_eq!(
        text.matches("truncated=true (").count(),
        1,
        "truncation must be stated once:\n{text}"
    );
    assert!(
        text.contains("beyond budget)"),
        "the truncation line must quantify:\n{text}"
    );
    let rows = text
        .lines()
        .filter(|l| l.starts_with("FILE ") || l.starts_with("SYMBOL ") || l.starts_with("DOC "))
        .count();
    assert_eq!(rows, 1, "the cap must bound detail rows exactly:\n{text}");
}
