//! Discovery must skip worktrees/.physis-next so observed output never
//! leaks worktree copies into the world graph.

use physis_discover::{discover_tree, DiscoverConfig};

#[test]
fn scanner_skips_worktrees_and_physis_dirs() {
    let root = std::env::temp_dir().join(format!("physis-skip-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
    std::fs::create_dir_all(root.join("worktrees/task-001/src")).unwrap();
    std::fs::create_dir_all(root.join(".physis-next")).unwrap();
    std::fs::write(root.join("crates/a/src/lib.rs"), "pub fn watch() {}\n").unwrap();
    std::fs::write(
        root.join("worktrees/task-001/src/lib.rs"),
        "pub fn leaked() {}\n",
    )
    .unwrap();
    std::fs::write(root.join(".physis-next/skip.me"), "no\n").unwrap();

    let found = discover_tree(&root, &DiscoverConfig::default());
    let subs: Vec<String> = found
        .observations
        .iter()
        .filter(|o| o.subject.contains("worktrees/") || o.subject.contains(".physis-next/"))
        .map(|o| o.subject.clone())
        .collect();
    assert!(subs.is_empty(), "scanner leaked skipped dirs: {subs:?}");

    let _ = std::fs::remove_dir_all(&root);
}

/// The measured case from issue #9: a Python checkout whose
/// gitignored `recordings/` tree entered the world as 1964 mp3
/// files, because `skip_dir` is a fixed name denylist that cannot
/// know a project-specific directory. `--exclude` is the lever: a
/// name glob prunes the whole subtree, a file-shape glob drops just
/// the matching files, and source beside the excluded tree is still
/// walked. The fixed denylist still covers the tool-state names
/// (`.tokensave`, `__pycache__`, …) without any flag.
#[test]
fn exclude_globs_keep_ignored_assets_out_of_the_world() {
    let root = std::env::temp_dir().join(format!("physis-exclude-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("recordings/nested")).unwrap();
    std::fs::create_dir_all(root.join("__pycache__")).unwrap();
    std::fs::create_dir_all(root.join(".tokensave")).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("recordings/track.mp3"), "mp3\n").unwrap();
    std::fs::write(root.join("recordings/nested/track.flac"), "flac\n").unwrap();
    std::fs::write(root.join("__pycache__/mod.cpython-311.pyc"), "pyc\n").unwrap();
    std::fs::write(root.join(".tokensave/tokensave.db"), "sqlite\n").unwrap();
    std::fs::write(root.join("src/main.py"), "print('hi')\n").unwrap();

    // Tool-state names are on the fixed denylist: no flag needed.
    let found = discover_tree(&root, &DiscoverConfig::default());
    let observed: Vec<String> = found
        .observations
        .iter()
        .filter_map(|o| o.subject.strip_prefix("file:").map(str::to_string))
        .collect();
    assert!(
        observed.contains(&"src/main.py".to_string()),
        "source must be walked: {observed:?}"
    );
    assert!(
        !observed
            .iter()
            .any(|p| p.contains("__pycache__") || p.contains(".tokensave")),
        "tool-state dirs are on the denylist: {observed:?}"
    );
    // But the project-specific asset tree is still walked (the bug).
    assert!(
        observed.contains(&"recordings/track.mp3".to_string()),
        "a project-specific dir nobody listed IS observed: {observed:?}"
    );

    // `--exclude recordings` prunes the whole subtree.
    let cfg = DiscoverConfig {
        excludes: vec!["recordings".to_string()],
        ..Default::default()
    };
    let found = discover_tree(&root, &cfg);
    let observed: Vec<String> = found
        .observations
        .iter()
        .filter_map(|o| o.subject.strip_prefix("file:").map(str::to_string))
        .collect();
    assert!(
        observed.contains(&"src/main.py".to_string()),
        "source beside the excluded tree must be walked: {observed:?}"
    );
    assert!(
        !observed.iter().any(|p| p.starts_with("recordings/")),
        "the excluded subtree must not be observed: {observed:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
