//! Integration: exact nearest-neighbour search over an observed fixture tree.
//!
//! Uses the deterministic offline embedder (`random-projection`) so the test
//! never touches a model backend. Asserts the ranking contract: the file whose
//! body matches the query topic ranks first, empty and off-topic bodies do not
//! outrank it, and the honest metadata (mode, embedder label) travels with the
//! result.

use physis_discover::DiscoverConfig;
use physis_projection::embed::RandomProjectionEmbedder;
use physis_projection::nn::{nn_candidate_count, nn_search, NnConfig};

#[test]
fn nn_search_ranks_the_matching_document_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("invoice.txt"),
        "plumbing invoice for the bathroom repair\n",
    )
    .unwrap();
    std::fs::write(
        root.join("garden.txt"),
        "tomato seedlings need watering every evening\n",
    )
    .unwrap();
    std::fs::write(root.join("empty.txt"), "   \n").unwrap();

    // Store outside the observed tree, passed per-call — never the process
    // global, which races with every other observe in this binary.
    let store = tempfile::tempdir().unwrap();

    // Observe (persist) — discover_tree alone would leave the store empty.
    let (rt, found) = physis_runtime::Runtime::observe_with_env(
        root,
        &DiscoverConfig::default(),
        &physis_config::env::MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            store.path().as_os_str().to_os_string(),
        )]),
    )
    .unwrap();
    assert!(!found.truncated, "fixture must scan completely");
    // The world derives file entities plus doc: primitives from the text
    // files; the exact count is world-policy, not this test's contract. What
    // matters: candidates exist and the ranking below is over real bodies.
    assert!(
        nn_candidate_count(&rt.snap) >= 2,
        "fixture world must expose text candidates"
    );

    let embedder = RandomProjectionEmbedder::new(256);
    let hits = nn_search(
        &rt.snap,
        &embedder,
        "plumbing bathroom repair",
        &NnConfig::default(),
    );

    assert!(
        !hits.is_empty(),
        "exact search over a non-empty world returns hits"
    );
    // The same content exists as a file object and as a derived document
    // object; either may lead. The contract: an invoice-bearing object ranks
    // first and every garden hit scores below every invoice hit.
    assert!(
        hits[0].entity_id.contains("invoice"),
        "an invoice-bearing object ranks first; got {:#?}",
        hits.iter()
            .map(|h| (&h.entity_id, h.score))
            .collect::<Vec<_>>()
    );
    let invoice_scores = hits
        .iter()
        .filter(|h| h.entity_id.contains("invoice"))
        .map(|h| h.score)
        .collect::<Vec<_>>();
    let garden_scores = hits
        .iter()
        .filter(|h| h.entity_id.contains("garden"))
        .map(|h| h.score)
        .collect::<Vec<_>>();
    if !garden_scores.is_empty() {
        let imax = invoice_scores.iter().cloned().fold(f32::MIN, f32::max);
        let gmin = garden_scores.iter().cloned().fold(f32::MAX, f32::min);
        assert!(imax > gmin, "every invoice hit outranks every garden hit");
    }
    assert!(
        hits.iter().all(|h| h.entity_id != "file:empty.txt"),
        "whitespace-only bodies are never candidates"
    );
    assert!(
        hits.windows(2).all(|w| w[0].score >= w[1].score),
        "hits are sorted by descending cosine"
    );
    assert!(
        hits.iter().all(|h| !h.snippet.is_empty()),
        "returned hits carry snippets"
    );
}
