//! The fingerprint read side: `ontology-check` must verify a declared
//! fingerprint against the file it names.
//!
//! The gap this covers: a file-kind observation carries
//! `props.fingerprint` and `props.path`, and nothing ever opened that file to
//! compare. A file that changed after it was observed is invisible to the
//! check, which is the silent gap the ontology tiers were meant to close.
//!
//! The acceptance is the property stated in the plan: **changing a prop's
//! value changes a check result**. Three states, one file:
//!
//!   1. fresh      → no stale fingerprint
//!   2. modified   → one stale fingerprint, naming both hashes and the seq
//!   3. deleted    → reported as missing, not a crash
//!
//! A fourth case guards against the check being vacuous: a *correct*
//! fingerprint must never be flagged.

use std::path::PathBuf;

fn fixture() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let root = tree.path().to_path_buf();
    (tree, store, root)
}

/// Observe `root` into `store`. Both tempdirs are returned by the caller so
/// they outlive the runtime that points at them.
fn observe(root: &std::path::Path, store: &std::path::Path) -> physis_runtime::Runtime {
    let env = physis_config::env::MapEnv::from_iter([(
        physis_store::STORE_DIR_ENV.to_string(),
        store.as_os_str().to_os_string(),
    )]);
    let (rt, _) = physis_runtime::Runtime::observe_with_env(
        root,
        &physis_discover::DiscoverConfig::default(),
        &env,
    )
    .expect("observe the fixture tree");
    rt
}

#[test]
fn a_fresh_observation_has_no_stale_fingerprints() {
    let (_tree, store, root) = fixture();
    std::fs::write(root.join("doc.txt"), b"original content\n").unwrap();
    let rt = observe(&root, store.path());

    let stale = rt.stale_fingerprints();
    assert!(
        stale.is_empty(),
        "a just-observed tree cannot be stale; got {stale:?}"
    );
}

#[test]
fn changing_a_file_after_observation_is_reported_with_both_hashes() {
    let (_tree, store, root) = fixture();
    std::fs::write(root.join("doc.txt"), b"original content\n").unwrap();
    let rt = observe(&root, store.path());

    // The world is observed; now the world moves underneath it.
    std::fs::write(root.join("doc.txt"), b"CHANGED CONTENT\n").unwrap();

    let stale = rt.stale_fingerprints();
    assert_eq!(stale.len(), 1, "exactly one record is stale; got {stale:?}");
    let finding = &stale[0];
    assert!(
        finding.subject.contains("doc.txt"),
        "the finding must name the file: {finding:?}"
    );
    assert!(
        finding.declared.starts_with("fnv:"),
        "the declared value is the one the record carries: {finding:?}"
    );
    let actual = finding
        .actual
        .as_ref()
        .expect("the file is still there, so its current hash is known");
    assert_ne!(
        finding.declared, *actual,
        "the hashes must differ, or there is nothing to report: {finding:?}"
    );
}

#[test]
fn a_deleted_file_is_reported_as_missing_not_as_a_crash() {
    let (_tree, store, root) = fixture();
    std::fs::write(root.join("doc.txt"), b"original content\n").unwrap();
    let rt = observe(&root, store.path());

    std::fs::remove_file(root.join("doc.txt")).unwrap();

    let stale = rt.stale_fingerprints();
    let finding = stale
        .iter()
        .find(|s| s.subject.contains("doc.txt"))
        .unwrap_or_else(|| panic!("the vanished file must be reported; got {stale:?}"));
    assert!(
        finding.actual.is_none(),
        "a missing file has no current hash: {finding:?}"
    );
}

#[test]
fn a_record_whose_path_escapes_the_tree_is_not_followed() {
    // The path in a record comes from the log, so it is caller-influenced
    // data. A record pointing outside the tree must not cause a read of that
    // file -- it is reported, never followed.
    let (_tree, store, root) = fixture();
    std::fs::write(root.join("doc.txt"), b"inside\n").unwrap();
    // First observation only writes the log; the runtime itself is not read
    // until after the record has been rewritten to point outside.
    let _ = observe(&root, store.path());

    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("outside.txt");
    std::fs::write(&secret, b"outside the tree\n").unwrap();

    // Point the record at the outside file by rewriting its prop in the log.
    let log = store.path().join("observations.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let mut rewritten = String::new();
    let mut touched = false;
    for line in text.lines() {
        if line.contains("\"kind\":\"file\"") {
            // The log stores the path relative to the observed tree, so the
            // escape has to be written as a relative traversal.
            let relative_to_tree = secret
                .strip_prefix(&root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| {
                    // Build a ".."-relative path back out of the tree.
                    let mut up = String::new();
                    for _ in root.components() {
                        up.push_str("../");
                    }
                    format!("{up}{}", secret.display())
                });
            let patched = line.replace(
                "\"path\":\"doc.txt\"",
                &format!("\"path\":\"{relative_to_tree}\"").replace('\\', "/"),
            );
            if patched != line {
                touched = true;
            }
            rewritten.push_str(&patched);
        } else {
            rewritten.push_str(line);
        }
        rewritten.push('\n');
    }
    assert!(touched, "the fixture must actually rewrite a file record");
    std::fs::write(&log, rewritten).unwrap();

    let rt = observe(&root, store.path());
    let stale = rt.stale_fingerprints();

    // The record must be *reported* as unverifiable rather than silently
    // passing because its path left the tree. A containment guard that
    // quietly skips escaping paths is indistinguishable from a guard that is
    // not there.
    let reported = stale.iter().find(|s| s.subject.contains("doc.txt"));
    let Some(finding) = reported else {
        panic!("an escaping record must be reported as unverifiable, not skipped; got {stale:?}");
    };
    assert!(
        finding.actual.is_none(),
        "an escaping path has no current hash to report: {finding:?}"
    );
}
