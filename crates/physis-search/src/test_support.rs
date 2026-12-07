//! Shared real-workspace baseline for test-only benchmarks.
//!
//! Discover the pinned checkout in memory so test results never depend on an
//! operator's ambient Physis store or its observation history.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use physis_discover::{discover_tree, DiscoverConfig};
use physis_query::{build_snapshot, Snapshot};
use sha2::{Digest, Sha256};

static REPO_SNAPSHOT: OnceLock<Snapshot> = OnceLock::new();

pub(super) fn repo_snapshot() -> &'static Snapshot {
    REPO_SNAPSHOT.get_or_init(build_repo_snapshot)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("physis-search crate has workspace parent")
        .parent()
        .expect("workspace root exists")
        .canonicalize()
        .expect("workspace root canonicalizes")
}

fn build_repo_snapshot() -> Snapshot {
    let root = workspace_root();
    let mut discovered = discover_tree(
        &root,
        &DiscoverConfig {
            max_files: 10_000,
            ..Default::default()
        },
    );
    assert!(
        !discovered.truncated,
        "real-repository benchmark baseline is incomplete: discovery truncated at {} files",
        discovered.files
    );
    assert!(
        discovered.files > 0,
        "real-repository baseline has no files"
    );

    let fs_files: Vec<_> = discovered
        .observations
        .iter()
        .filter(|observation| {
            observation.source.0 == "fs" && observation.subject.starts_with("file:")
        })
        .map(|observation| (&observation.subject, &observation.body))
        .collect();
    assert!(
        !fs_files.is_empty(),
        "real-repository baseline has no filesystem source observations"
    );
    let fingerprint = Sha256::digest(
        serde_json::to_vec(&fs_files).expect("filesystem observation manifest serializes"),
    );

    // Discovery emits seq=0 because it is normally handed to the store for
    // append. Assign the same monotonic order here before snapshot folding.
    for (sequence, observation) in discovered.observations.iter_mut().enumerate() {
        observation.seq = u64::try_from(sequence).expect("observation sequence fits u64");
    }
    let snapshot = build_snapshot(&discovered.observations, None, Some(root.clone()));
    assert!(
        snapshot.entities.contains_key("package:physis-search"),
        "fresh real-repository baseline did not discover physis-search package at {}",
        root.display()
    );
    assert!(
        snapshot
            .edges
            .iter()
            .any(|edge| edge.predicate == physis_kernel::RelationType::Imports),
        "fresh real-repository baseline has no observed import relations at {}",
        root.display()
    );
    eprintln!(
        "[physis-search test baseline] root={} files={} entities={} edges={} fs_sha256={:x}",
        root.display(),
        discovered.files,
        snapshot.entities.len(),
        snapshot.edges.len(),
        fingerprint
    );
    snapshot
}
