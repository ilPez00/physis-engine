//! BM25 indexes exactly what the world holds — and the world is where junk is
//! filtered, not the index.
//!
//! `docs/CLAIMS_REALITY_MATRIX.md` row 6 records the latent fragility: the
//! BM25 leg indexes every `file`/`symbol`/`document` entity, so on a store
//! where a chat-export directory was never tombstoned, export text can rank
//! above source. These tests make that coupling executable instead of prose:
//!
//! - `bm25_index_is_exactly_the_live_file_symbol_document_entities` — the
//!   named denominator. The index is the live `file`/`symbol`/`document`
//!   set, with no filter of its own, so a projection-level junk denylist
//!   would have to change this.
//! - `a_tombstoned_junk_path_leaves_the_index` — the real mitigation, and where
//!   it lives: the dead-path pass in `build_snapshot`.
//! - `discover_skips_by_name_so_junk_policy_is_not_in_the_projection` — the
//!   reason the projection carries no denylist: `skip_dir` matches on
//!   directory NAME, so a junk root nobody listed is observed and indexed. This
//!   is the tripwire for the next unlisted bundle: if a broader filter lands in
//!   `scan.rs`, this fails and the projection comment must be revisited.
//!
//! Deliberately NOT here: a copy of the junk name list. The policy belongs to
//! `physis_discover::scan::skip_dir`, and a second list is a second source of
//! truth that drifts.

use std::collections::BTreeSet;

use physis_discover::{discover_tree, DiscoverConfig};
use physis_kernel::Observation;
use physis_projection::{Bm25Projection, Projection};
use physis_query::build_snapshot;

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-bm25-junk-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The entities the projection is defined to index: every live `file`,
/// `symbol` and `document`, named rather than counted.
fn live_indexed_ids(snap: &physis_query::Snapshot) -> BTreeSet<String> {
    snap.entities
        .iter()
        .filter(|(_, e)| e.kind == "file" || e.kind == "symbol" || e.kind == "document")
        .map(|(id, _)| id.clone())
        .collect()
}

#[test]
fn bm25_index_is_exactly_the_live_file_symbol_document_entities() {
    let dir = scratch("denominator");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("chat-exports")).unwrap();
    std::fs::write(dir.join("src/retry.rs"), "pub fn retry() {}\n").unwrap();
    std::fs::write(
        dir.join("chat-exports/2026-10-04-chat.md"),
        "assistant: I will retry the retry loop\n",
    )
    .unwrap();

    // Never tombstoned, exactly the store row 6 describes. The `doc:`
    // fact is the ingested lower grade: a `document:` entity that must
    // be indexed like any other live entity — by its own prose.
    let obs = vec![
        Observation::new("fs", "file:src/retry.rs").by("t"),
        Observation::new("fs", "file:chat-exports/2026-10-04-chat.md").by("t"),
        Observation::new("doc", "doc:src/retry.rs::1")
            .with_body("the retry loop backs off before redelivery")
            .by("scan_rust_docs"),
    ];
    let snap = build_snapshot(&obs, None, Some(dir.clone()));
    let idx = Bm25Projection::build(&snap);

    let expected = live_indexed_ids(&snap);
    let indexed: BTreeSet<String> = idx.doc_ids.iter().cloned().collect();

    assert_eq!(
        expected.len(),
        3,
        "denominator: two live file entities and one ingested document, \
         source and junk alike"
    );
    assert_eq!(
        indexed, expected,
        "the BM25 index must hold exactly the live file/symbol/document \
         entities — no junk filter, no dropped document"
    );
    assert_eq!(
        idx.n_docs,
        expected.len(),
        "n_docs must equal the named denominator, not a bare number"
    );
    assert!(
        indexed.contains("document:src/retry.rs::1"),
        "an ingested doc fact is indexed by its own prose — the \
         lower-grade retrieval contract"
    );
    // The fragility itself, stated so it cannot be forgotten: junk in the
    // world is junk in the index. If this ever goes false, a filter was
    // added and the denominator above must be revisited with it.
    assert!(
        indexed.contains("file:chat-exports/2026-10-04-chat.md"),
        "an un-tombstoned junk path is indexed by design; the guard is the \
         tombstone, not the projection"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tombstoned_junk_path_leaves_the_index() {
    let obs = vec![
        Observation::new("fs", "file:chat-exports/chat.md").by("t"),
        Observation::new("fs", "removed:file:chat-exports/chat.md")
            .with_body("chat.md no longer present (last seen seq 1)")
            .by("scan_fs"),
    ];
    let snap = build_snapshot(&obs, None, None);
    assert!(
        live_indexed_ids(&snap).is_empty(),
        "the dead-path pass in build_snapshot owns the removal, so a \
         tombstoned bundle cannot reach any lens"
    );

    let idx = Bm25Projection::build(&snap);
    assert_eq!(
        idx.n_docs, 0,
        "a path absent from the world must not appear in the index"
    );
    assert!(
        Bm25Projection::search(&idx, "chat", 10).is_empty(),
        "and nothing of it must be retrievable"
    );
}

#[test]
fn discover_skips_by_name_so_junk_policy_is_not_in_the_projection() {
    let dir = scratch("scan");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("chat-exports")).unwrap();
    std::fs::create_dir_all(dir.join(".physis-bundle")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn real() {}\n").unwrap();
    std::fs::write(dir.join("chat-exports/chat.md"), "user: hi\n").unwrap();
    std::fs::write(dir.join(".physis-bundle/chat.md"), "user: hi\n").unwrap();

    let found = discover_tree(&dir, &DiscoverConfig::default());
    let observed: Vec<String> = found
        .observations
        .iter()
        .filter_map(|o| o.subject.strip_prefix("file:").map(str::to_string))
        .collect();

    assert!(
        observed.contains(&"src/lib.rs".to_string()),
        "the scanner must still see source, got: {observed:?}"
    );
    assert!(
        !observed.iter().any(|p| p.starts_with(".physis-bundle/")),
        ".physis-bundle is on the skip denylist and must not be observed"
    );
    // The measured reason the projection holds no denylist of its own.
    assert!(
        observed.contains(&"chat-exports/chat.md".to_string()),
        "skip_dir matches on directory NAME, so a junk root nobody listed IS \
         observed and DOES reach the index. If this fails, a broader filter \
         landed in scan.rs — re-check the projection's no-filter claim."
    );

    let _ = std::fs::remove_dir_all(&dir);
}
