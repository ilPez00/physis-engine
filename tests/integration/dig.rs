//! Integration: `physis dig` joins the world's tombstone to the backup
//! repository's snapshot manifest and recovers a deleted file's exact bytes
//! (spec: content persistence after deletion).

use physis_runtime::Runtime;

/// Build a one-snapshot backup repository holding `rel` with `body`, in the
/// same layout the physis-data-backup script writes: gzip manifest + sha256-
/// addressed 64 KiB chunks.
fn fixture_repository(
    repo: &std::path::Path,
    rel: &str,
    body: &[u8],
    snapshot_name: &str,
) -> String {
    use sha2::Digest;
    let sha_hex = |bytes: &[u8]| {
        let mut h = sha2::Sha256::new();
        h.update(bytes);
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    std::fs::create_dir_all(repo.join("snapshots")).unwrap();
    std::fs::create_dir_all(repo.join("chunks")).unwrap();
    let chunk_sha = sha_hex(body);
    std::fs::write(repo.join("chunks").join(&chunk_sha), body).unwrap();
    let manifest = serde_json::json!({
        "format": 1,
        "files": { rel: {
            "chunks": [chunk_sha], "size": body.len(), "sha256": sha_hex(body), "mode": 0o600,
        }}
    });
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    serde_json::to_writer(&mut gz, &manifest).unwrap();
    std::fs::write(
        repo.join("snapshots").join(snapshot_name),
        gz.finish().unwrap(),
    )
    .unwrap();
    chunk_sha
}

#[test]
fn dig_recovers_a_deleted_file_from_a_backup_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("tree");
    std::fs::create_dir_all(&root).unwrap();
    let body = b"Invoice alpha\nEUR 18000 for plumbing\n";
    std::fs::write(root.join("invoice.txt"), body).unwrap();

    let store = tempfile::tempdir().unwrap();
    let _ = Runtime::observe_with_env(
        &root,
        &physis_discover::DiscoverConfig::default(),
        &physis_config::env::MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            store.path().as_os_str().to_os_string(),
        )]),
    )
    .unwrap();

    // Delete and re-observe: the tombstone lands in the world.
    std::fs::remove_file(root.join("invoice.txt")).unwrap();
    let (rt, _) = Runtime::observe_with_env(
        &root,
        &physis_discover::DiscoverConfig::default(),
        &physis_config::env::MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            store.path().as_os_str().to_os_string(),
        )]),
    )
    .unwrap();
    assert!(
        rt.snap
            .observations
            .iter()
            .any(|o| o.subject == "removed:file:invoice.txt"),
        "tombstone present"
    );

    // A backup repository (as the nightly backup would have made it) holds
    // the file's content.
    let repo = dir.path().join("backups/repository");
    fixture_repository(&repo, "invoice.txt", body, "20260101T000000000000Z.json.gz");

    // The world facts the CLI would gather: last fs row + tombstone.
    let fact = physis_cli::dig_world_fact(&rt, "invoice.txt");
    assert!(
        fact.tombstone_seq.is_some(),
        "the tombstone is part of the fact set"
    );
    assert_eq!(
        fact.size,
        Some(body.len() as u64),
        "the fs row's recorded size joins the manifest on path+size"
    );

    let report = physis_cli::dig::dig(&repo, "invoice.txt", &fact).unwrap();
    assert_eq!(report.bytes, body, "exact bytes recovered");
    assert_eq!(
        report.source_snapshot,
        "snapshots/20260101T000000000000Z.json.gz"
    );
    assert_eq!(
        report.tombstone_seq, fact.tombstone_seq,
        "tombstone context carried"
    );
}
