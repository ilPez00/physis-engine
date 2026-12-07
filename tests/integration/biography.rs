//! Integration: `physis biography` over a real observed world (magic track
//! M1). The fixture world is observed with the real fold; the biography must
//! name the file's own observation, its doc primitives via DEFINES edges,
//! and nothing from unrelated files.

use physis_runtime::Runtime;

#[test]
fn biography_of_an_observed_file_names_its_world() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("tree");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("invoice.txt"), b"Invoice alpha\nEUR 18000\n").unwrap();
    std::fs::write(root.join("garden.txt"), b"tomato seedlings\n").unwrap();
    let store = tempfile::tempdir().unwrap();
    let (rt, _) = Runtime::observe_with_env(
        &root,
        &physis_discover::DiscoverConfig::default(),
        &physis_config::env::MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            store.path().as_os_str().to_os_string(),
        )]),
    )
    .unwrap();

    let bio = physis_cli::biography::biography(&rt.snap, "file:invoice.txt", 100);
    assert_eq!(bio.kind.as_deref(), Some("file"), "the fold knows the kind");
    assert!(
        bio.entries
            .iter()
            .any(|e| e.kind == "observation" && e.summary.contains("bytes:")),
        "{bio:?}"
    );
    // Nothing from the unrelated file leaks in.
    assert!(
        !bio.entries.iter().any(|e| e.summary.contains("garden")),
        "{bio:?}"
    );
    // Ordered by seq.
    let seqs: Vec<u64> = bio.entries.iter().map(|e| e.seq).collect();
    let mut sorted = seqs.clone();
    sorted.sort();
    assert_eq!(seqs, sorted);
    assert!(!bio.truncated);

    // An unknown id is a typed absence with zero entries.
    let ghost = physis_cli::biography::biography(&rt.snap, "file:ghost.txt", 100);
    assert_eq!(ghost.kind, None);
    assert_eq!(ghost.total, 0);
}
