//! World mutation: the OBSERVE → WORLD loop, proven end to end.
//!
//! This is the architectural promise the README and HALF_WIRED disagree
//! about: README said "file deletions do not yet emit tombstone
//! observations" while HALF_WIRED recorded create/edit/delete ingestion as
//! complete on 2026-09-29. Both were prose. Neither was executable.
//!
//! These tests run the real loop — create, edit, delete, recreate — through
//! `Runtime::observe`, and assert what actually lands in the world. If the
//! behaviour regresses, the documentation cannot still be right.

use physis_runtime::Runtime;
use physis_store::StorePaths;

/// A scratch tree with a crate-shaped layout, so discovery produces a real
/// symbol graph rather than an empty one.
fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "physis-mutation-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    dir
}

/// Observe the tree, bypassing the ambient store so a scratch tree never
/// touches the repository's `.physis-next`.
fn observe(root: &std::path::Path) -> Runtime {
    let store = physis_config::env::from_pairs([(
        physis_store::STORE_DIR_ENV,
        root.join(".store").to_str().unwrap(),
    )]);
    let paths = StorePaths::for_tree_with(root, &store);
    paths.ensure().expect("store dir");
    let (rt, _) =
        Runtime::observe(root, &physis_discover::DiscoverConfig::default()).expect("observe");
    rt
}

fn ids(rt: &Runtime) -> Vec<String> {
    rt.snap.entities.keys().cloned().collect()
}

fn has(rt: &Runtime, id: &str) -> bool {
    rt.snap.entities.contains_key(id)
}

fn tombstoned(rt: &Runtime) -> Vec<String> {
    rt.snap
        .observations
        .iter()
        .filter(|o| o.body.starts_with("removed:") || o.subject.contains("removed:"))
        .map(|o| o.subject.clone())
        .collect()
}

#[test]
fn create_observe_edit_delete_observe_recreates_the_mutation_loop() {
    let root = scratch("loop");

    // --- create -> observe: the entity appears -------------------------------
    let file = root.join("src/lib.rs");
    std::fs::write(&file, "pub fn alpha() -> u32 { 1 }\n").unwrap();

    let rt = observe(&root);
    let id = "file:src/lib.rs";
    assert!(
        has(&rt, id),
        "a created file must appear in the world; got {:?}",
        ids(&rt)
    );
    assert!(
        tombstoned(&rt).is_empty(),
        "nothing is deleted yet, so no tombstone may exist"
    );

    // --- edit -> observe: a new observation, and the world moves on ----------
    let before_edit = rt.snap.observations.len();
    let before_bodies: Vec<String> = rt
        .snap
        .observations
        .iter()
        .map(|o| o.body.clone())
        .collect();
    std::fs::write(
        &file,
        "pub fn alpha() -> u32 { 2 }\npub fn beta() -> u32 { 3 }\n",
    )
    .unwrap();
    let rt = observe(&root);

    assert!(
        rt.snap.observations.len() > before_edit,
        "an edit must append observations, not rewrite history"
    );
    // Prior observations must still be present, verbatim (Law 4).
    for (i, body) in before_bodies.iter().enumerate() {
        assert_eq!(
            &rt.snap.observations[i].body, body,
            "observation {i} was rewritten; the log is append-only"
        );
    }
    // Note on revision: a plain `observe` does NOT advance `snap.revision`.
    // Revisions are content-addressed over *events*, and events are committed
    // by the paths that write (canonical write, delegate ingestion), not by
    // observation alone. Asserting otherwise would encode a claim the code does
    // not make; `write_path.rs` covers the revision on the canonical write path.
    assert!(
        has(&rt, "symbol:src/lib.rs::beta"),
        "a newly added symbol must appear; got {:?}",
        ids(&rt)
    );

    // --- delete -> observe: tombstone, entity gone, relations gone ----------
    let rels_before = rt.snap.edges.len();
    assert!(rels_before > 0, "fixture must have relations to orphan");
    std::fs::remove_file(&file).unwrap();
    let rt = observe(&root);

    assert!(
        !tombstoned(&rt).is_empty(),
        "a deletion must emit a tombstone observation"
    );
    assert!(
        !has(&rt, id),
        "a deleted file must leave the current snapshot"
    );
    assert!(
        !has(&rt, "symbol:src/lib.rs::alpha"),
        "the deleted file's symbols must leave too; got {:?}",
        ids(&rt)
    );
    assert!(
        !rt.snap
            .edges
            .iter()
            .any(|e| e.source.0 == id || e.target.0 == id),
        "every relation touching a deleted file must be dropped"
    );

    // --- recreate identical -> restoration is represented, not a resurrection
    std::fs::write(
        &file,
        "pub fn alpha() -> u32 { 2 }\npub fn beta() -> u32 { 3 }\n",
    )
    .unwrap();
    let rt = observe(&root);

    assert!(has(&rt, id), "a recreated file must return to the world");
    assert!(
        rt.snap
            .observations
            .iter()
            .any(|o| o.subject.starts_with("restored:")),
        "delete->recreate-identical must record a restoration marker on the \\
         subject, not look like a fresh add; subjects: {:?}",
        rt.snap
            .observations
            .iter()
            .map(|o| o.subject.as_str())
            .collect::<Vec<_>>()
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deleting_one_file_does_not_remove_its_siblings() {
    let root = scratch("siblings");
    let keep = root.join("src/keep.rs");
    let drop = root.join("src/drop.rs");
    std::fs::write(&keep, "pub fn kept() {}\n").unwrap();
    std::fs::write(&drop, "pub fn dropped() {}\n").unwrap();

    let rt = observe(&root);
    assert!(has(&rt, "file:src/keep.rs") && has(&rt, "file:src/drop.rs"));

    std::fs::remove_file(&drop).unwrap();
    let rt = observe(&root);

    assert!(has(&rt, "file:src/keep.rs"), "a sibling must survive");
    assert!(
        !has(&rt, "file:src/drop.rs"),
        "the deleted file must be gone"
    );
    assert!(
        has(&rt, "symbol:src/keep.rs::kept"),
        "the surviving file keeps its symbols"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn identical_restore_then_delete_removes_the_file_again() {
    // The delete -> recreate-identical -> delete sequence, which is what a
    // `git checkout` / revert cycle produces. The second tombstone is the one
    // that has to be *new*: a restored file's tombstone would otherwise carry
    // the same `(source, subject, body)` triple as the first one and be
    // swallowed by the dedupe, leaving a file that no longer exists live in the
    // world.
    let root = scratch("restore-delete");
    let file = root.join("src/lib.rs");
    let sibling = root.join("src/keep.rs");
    const BODY: &str = "pub fn alpha() -> u32 { 1 }\n";
    std::fs::write(&file, BODY).unwrap();
    std::fs::write(&sibling, "pub fn kept() {}\n").unwrap();

    let rt = observe(&root);
    assert!(has(&rt, "file:src/lib.rs"), "fixture must start live");

    std::fs::remove_file(&file).unwrap();
    let rt = observe(&root);
    assert!(!has(&rt, "file:src/lib.rs"), "first delete must tombstone");
    let first_removal = rt
        .snap
        .observations
        .iter()
        .find(|o| o.subject == "removed:file:src/lib.rs")
        .map(|o| o.body.clone())
        .expect("a first tombstone");

    // Restore the *same bytes*: the plain `fs file:src/lib.rs` triple is already
    // in the log, so only an explicit `restored:` marker can revive the path.
    std::fs::write(&file, BODY).unwrap();
    let rt = observe(&root);
    assert!(
        has(&rt, "file:src/lib.rs"),
        "an identical restore must return the file to the world"
    );

    let history_before: Vec<String> = rt
        .snap
        .observations
        .iter()
        .map(|o| o.body.clone())
        .collect();
    std::fs::remove_file(&file).unwrap();
    let rt = observe(&root);

    assert!(
        !has(&rt, "file:src/lib.rs"),
        "the second delete must remove the file again; a deleted file that is \
         still live is the failure this test exists for; ids: {:?}",
        ids(&rt)
    );
    assert!(
        !has(&rt, "symbol:src/lib.rs::alpha"),
        "its symbols must leave with it; ids: {:?}",
        ids(&rt)
    );
    assert!(
        !rt.snap
            .edges
            .iter()
            .any(|e| e.source.0 == "file:src/lib.rs" || e.target.0 == "file:src/lib.rs"),
        "every relation touching it must be dropped"
    );
    assert!(
        rt.snap.observations.len() > history_before.len(),
        "the second delete must append a tombstone, not reuse the first one"
    );
    assert!(
        has(&rt, "file:src/keep.rs") && has(&rt, "symbol:src/keep.rs::kept"),
        "the sibling must survive both deletes"
    );
    // History stays inspectable and verbatim: the fix appends a marker, it does
    // not sort, truncate, resequence or delete anything.
    for (i, body) in history_before.iter().enumerate() {
        assert_eq!(
            &rt.snap.observations[i].body, body,
            "observation {i} was rewritten"
        );
    }
    assert!(
        rt.snap.observations.iter().any(|o| o.body == first_removal),
        "the original tombstone must still be in the log"
    );
    for w in rt.snap.observations.windows(2) {
        assert!(
            w[0].seq < w[1].seq,
            "sequence numbers must stay strictly increasing: {} then {}",
            w[0].seq,
            w[1].seq
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn renaming_a_symbol_removes_the_old_one_and_keeps_the_new() {
    // Card L14. The world id of a definition is `<path>::<name>` — the line
    // number lives only in the observation subject — so a rename has to retire
    // the old id explicitly. Measured before this test: both ids were live.
    let root = scratch("symbol-rename");
    let file = root.join("src/lib.rs");
    let sibling = root.join("src/keep.rs");
    std::fs::write(&file, "pub fn alpha() -> u32 { 1 }\n").unwrap();
    std::fs::write(&sibling, "pub fn kept() {}\n").unwrap();

    let rt = observe(&root);
    assert!(
        has(&rt, "symbol:src/lib.rs::alpha"),
        "fixture must start live"
    );
    assert!(
        rt.snap
            .edges
            .iter()
            .any(|e| e.predicate.as_str() == "DEFINES"
                && e.source.0 == "file:src/lib.rs"
                && e.target.0 == "symbol:src/lib.rs::alpha"),
        "fixture must have the DEFINES edge to orphan"
    );

    let history_before: Vec<String> = rt
        .snap
        .observations
        .iter()
        .map(|o| o.body.clone())
        .collect();
    std::fs::write(&file, "pub fn beta() -> u32 { 1 }\n").unwrap();
    let rt = observe(&root);

    assert!(
        has(&rt, "symbol:src/lib.rs::beta"),
        "the new name must be live; ids: {:?}",
        ids(&rt)
    );
    assert!(
        !has(&rt, "symbol:src/lib.rs::alpha"),
        "the renamed-away symbol must leave the world; ids: {:?}",
        ids(&rt)
    );
    assert!(
        !rt.snap
            .edges
            .iter()
            .any(|e| e.target.0 == "symbol:src/lib.rs::alpha"),
        "no edge may point at a removed symbol"
    );
    assert!(
        rt.snap
            .observations
            .iter()
            .any(|o| { o.subject == "removed:symbol:src/lib.rs::alpha" }),
        "the removal must be first-class evidence, not a silent absence; \
         subjects: {:?}",
        rt.snap
            .observations
            .iter()
            .map(|o| o.subject.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        has(&rt, "symbol:src/keep.rs::kept"),
        "an unrelated file's symbol must be untouched"
    );
    assert_eq!(
        rt.snap
            .edges
            .iter()
            .filter(|e| e.predicate.as_str() == "DEFINES" && e.source.0 == "file:src/lib.rs")
            .count(),
        1,
        "the renamed file must define exactly one symbol"
    );
    for (i, body) in history_before.iter().enumerate() {
        assert_eq!(
            &rt.snap.observations[i].body, body,
            "observation {i} was rewritten; the log is append-only"
        );
    }
    for w in rt.snap.observations.windows(2) {
        assert!(
            w[0].seq < w[1].seq,
            "sequence numbers must stay strictly increasing: {} then {}",
            w[0].seq,
            w[1].seq
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deleting_a_symbol_removes_it_from_the_world() {
    // The rename case's twin: no new name appears, so nothing but a tombstone
    // can retire the id.
    let root = scratch("symbol-delete");
    let file = root.join("src/lib.rs");
    std::fs::write(&file, "pub fn doomed() {}\npub fn kept() {}\n").unwrap();

    let rt = observe(&root);
    assert!(has(&rt, "symbol:src/lib.rs::doomed") && has(&rt, "symbol:src/lib.rs::kept"));

    std::fs::write(&file, "pub fn kept() {}\n").unwrap();
    let rt = observe(&root);

    assert!(
        !has(&rt, "symbol:src/lib.rs::doomed"),
        "a deleted function must leave the world; ids: {:?}",
        ids(&rt)
    );
    assert!(
        has(&rt, "symbol:src/lib.rs::kept"),
        "its surviving sibling definition must stay"
    );
    assert!(has(&rt, "file:src/lib.rs"), "the file itself is untouched");
    assert!(
        rt.snap
            .observations
            .iter()
            .any(|o| o.subject == "removed:symbol:src/lib.rs::doomed"),
        "the deletion must be recorded as a tombstone"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_truncated_scan_tombstones_nothing() {
    // `max_files` caps the walk, so a capped pass has not read the rest of the
    // tree. Absence from that pass is not evidence of deletion. Measured before
    // the guard: `observe --max-files 1` over three files tombstoned two files
    // that were on disk the whole time.
    let root = scratch("truncated");
    for name in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(root.join(format!("src/{name}")), "pub fn f() {}\n").unwrap();
    }

    let rt = observe(&root);
    for name in ["a.rs", "b.rs", "c.rs"] {
        assert!(
            has(&rt, &format!("file:src/{name}")),
            "fixture {name} must start live"
        );
    }
    let history_before = rt.snap.observations.len();

    let capped = physis_discover::DiscoverConfig {
        max_files: 1,
        ..physis_discover::DiscoverConfig::default()
    };
    let (rt, found) = Runtime::observe(&root, &capped).expect("capped observe");
    assert!(found.truncated, "fixture must actually hit the cap");

    for name in ["a.rs", "b.rs", "c.rs"] {
        assert!(
            has(&rt, &format!("file:src/{name}")),
            "a truncated scan must not remove {name}; ids: {:?}",
            ids(&rt)
        );
    }
    assert!(
        !tombstoned(&rt)
            .iter()
            .any(|s| s.starts_with("removed:symbol:")),
        "a truncated scan must not tombstone symbols either"
    );
    assert_eq!(
        rt.snap.observations.len(),
        history_before,
        "a truncated scan must append nothing at all"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_observation_log_is_append_only_across_mutations() {
    let root = scratch("append-only");
    let file = root.join("src/lib.rs");
    std::fs::write(&file, "pub fn one() {}\n").unwrap();
    let rt = observe(&root);
    let seqs: Vec<u64> = rt.snap.observations.iter().map(|o| o.seq).collect();

    std::fs::write(&file, "pub fn one() {}\npub fn two() {}\n").unwrap();
    // The append is the point here, not the returned snapshot: the assertion
    // below reads the final observe's log, after the delete.
    observe(&root);
    std::fs::remove_file(&file).unwrap();
    let rt = observe(&root);

    // Strictly increasing sequence numbers: the log grew, it was not rewritten.
    for w in rt.snap.observations.windows(2) {
        assert!(
            w[0].seq <= w[1].seq,
            "observation seq must be monotonic: {} then {}",
            w[0].seq,
            w[1].seq
        );
    }
    assert!(
        rt.snap.observations.len() > seqs.len(),
        "mutations must append observations"
    );
    assert!(
        !seqs.is_empty(),
        "the first observe must have produced observations"
    );

    let _ = std::fs::remove_dir_all(&root);
}
