//! Read-side incrementality: a file whose size and mtime did not move is not
//! re-read, and the world does not lose it.
//!
//! The write path was already a delta (`pending_observations`). These tests
//! cover the other half: the scan itself, and the two ways it could lie —
//! tombstoning a file it chose not to read, and trusting an index built under a
//! different config.

use physis_discover::DiscoverConfig;

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "/// doc\nfn b() {}\nfn a() { b(); }\n",
    )
    .expect("write");
    dir
}

#[test]
fn a_second_observe_skips_every_file_and_appends_nothing() {
    let dir = tree();
    let (first, f1) =
        physis_runtime::Runtime::observe(dir.path(), &DiscoverConfig::default()).expect("observe");
    assert_eq!(
        f1.skipped_files, 0,
        "a first scan has nothing to compare against"
    );

    let (second, f2) =
        physis_runtime::Runtime::observe(dir.path(), &DiscoverConfig::default()).expect("observe");
    assert_eq!(
        f2.skipped_files, f2.files,
        "every file is unchanged: {:?}",
        f2.skipped
    );
    assert_eq!(
        first.snap.observations.len(),
        second.snap.observations.len(),
        "a no-change scan must append nothing"
    );
    assert_eq!(
        first.snap.entities.len(),
        second.snap.entities.len(),
        "and must not lose an entity to a liveness pass"
    );
}

/// `doc_comments` changes what an *unchanged* file emits, so the index must be
/// dropped rather than trusted: the second pass has to re-read.
#[test]
fn a_changed_config_invalidates_the_index() {
    let dir = tree();
    let (before, _) =
        physis_runtime::Runtime::observe(dir.path(), &DiscoverConfig::default()).expect("observe");

    let cfg = DiscoverConfig {
        doc_comments: true,
        ..Default::default()
    };
    let (after, found) =
        physis_runtime::Runtime::observe(dir.path(), &cfg).expect("observe with docs");
    assert_eq!(
        found.skipped_files, 0,
        "a different config must not reuse the index"
    );
    assert!(
        after.snap.observations.len() > before.snap.observations.len(),
        "doc comments add observations: {} vs {}",
        before.snap.observations.len(),
        after.snap.observations.len()
    );
}
