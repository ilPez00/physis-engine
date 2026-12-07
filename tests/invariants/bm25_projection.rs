//! P13: BM25 projection behind the Projection trait.

use physis_kernel::Observation;
use physis_projection::{Bm25Index, Bm25Projection, Projection};
use physis_query::build_snapshot;

#[test]
fn bm25_projection_search_returns_ranked_results() {
    let obs = vec![
        Observation::new("rust", "file:src/budget.rs#struct BudgetTracker").by("t"),
        Observation::new("rust", "file:src/budget.rs#fn calculate_budget").by("t"),
        Observation::new("rust", "file:src/auth.rs#struct AuthMiddleware").by("t"),
        Observation::new("rust", "file:src/auth.rs#fn verify_token").by("t"),
    ];
    let snap = build_snapshot(&obs, None, None);
    let idx = Bm25Projection::build(&snap);
    assert!(idx.n_docs > 0, "index should have docs");

    let results = Bm25Projection::search(&idx, "budget", 10);
    assert!(
        results.iter().any(|r| r.entity_id.contains("budget")),
        "budget results present"
    );
    assert!(!results.is_empty(), "search returns results");
    assert!(results[0].score > 0.0, "first result has positive score");

    let _ = snap;
}

#[test]
fn bm25_resolves_file_bodies_via_snapshot_root_not_cwd() {
    let dir = std::env::temp_dir().join(format!("physis-bm25-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "quetzalcoatlus flutterby wugtest\n").unwrap();

    // Explicit root: the relative entity path resolves under the given root.
    let obs = vec![Observation::new("fs", "file:note.txt").by("t")];
    let snap = build_snapshot(&obs, None, Some(dir.clone()));
    let idx = Bm25Projection::build(&snap);
    let results = Bm25Projection::search(&idx, "quetzalcoatlus", 10);
    assert!(
        results.iter().any(|r| r.entity_id == "file:note.txt"),
        "root-resolved body should be indexed, got: {:?}",
        results.iter().map(|r| &r.entity_id).collect::<Vec<_>>()
    );

    // No root: the same relative path must not resolve via process CWD.
    let snap_noroot = build_snapshot(&obs, None, None);
    let idx_noroot = Bm25Projection::build(&snap_noroot);
    let results_noroot = Bm25Projection::search(&idx_noroot, "quetzalcoatlus", 10);
    assert!(
        results_noroot.is_empty(),
        "no root must not read CWD-relative files, got: {results_noroot:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bm25_projection_empty_query_returns_empty() {
    let idx = Bm25Index::default();
    let results = Bm25Projection::search(&idx, "", 10);
    assert!(results.is_empty());
}
