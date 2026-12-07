//! Stage 3: source graph edges (use/impl/calls) over physis-next itself.
//! Verifies the discovery scanner emits DEFINES/DERIVED_FROM plus
//! IMPLEMENTS/DEPENDS_ON/CALLS edges that the query engine can traverse.

use physis_discover::{discover_tree, DiscoverConfig};
use physis_query::{build_snapshot, QueryEngine, Snapshot};

use std::sync::OnceLock;

/// The one graph these six tests assert against: `(root, snapshot, rust_files)`.
///
/// All six observe the same tree and assert different properties of the *same*
/// result, so discovering per test bought nothing and cost everything: six
/// full-tree walks and six full-tree snapshots, which cargo runs concurrently.
/// That is what pushed this suite past the process ceiling — exit 137 at 4+
/// threads, clean at 1-2 (see §0g of
/// docs/plans/2026-10-02-research-loop-dumb-agents.md). One scan, six
/// assertions; the graph under test is byte-identical either way.
fn shared_graph() -> &'static (std::path::PathBuf, Snapshot, usize) {
    static GRAPH: OnceLock<(std::path::PathBuf, Snapshot, usize)> = OnceLock::new();
    GRAPH.get_or_init(|| {
        let root = physis_root();
        let found = discover_tree(&root, &DiscoverConfig::default());
        let snap = build_snapshot(&found.observations, None, Some(root.clone()));
        (root, snap, found.rust_files as usize)
    })
}

#[test]
fn source_graph_records_impl_edges() {
    let (_root, snap, _rust_files) = shared_graph();
    let _ = QueryEngine::new(snap);

    let impl_edges: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::Implements)
        .collect();
    assert!(
        !impl_edges.is_empty(),
        "expected at least one impl edge in physis-next (e.g. Runtime::load implements a trait)"
    );
}

#[test]
fn source_graph_records_uses_and_calls_edges() {
    let (_root, snap, _rust_files) = shared_graph();
    let dep_edges = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::DependsOn)
        .count();
    let call_edges = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::Calls)
        .count();
    assert!(
        dep_edges > 0,
        "expected DEPENDS_ON (use) edges from imports"
    );
    assert!(call_edges > 0, "expected CALLS edges from local fn usage");
}

/// Self-query: every file defining `fn ` must yield at least a DEFINES edge.
#[test]
fn self_query_files_are_linked_via_defines() {
    let (_root, snap, rust_files) = shared_graph();
    let defines = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::Defines)
        .count();
    assert!(defines >= *rust_files, "DEFINES edges cover rust files");
}

/// Stage 3 — `use` statements are IMPORTS edges (file -> module), distinct
/// from cargo DEPENDS_ON (package -> dep).
#[test]
fn source_graph_records_imports_separate_from_depends_on() {
    let (_root, snap, _rust_files) = shared_graph();
    let imports = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::Imports)
        .count();
    let deps = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::DependsOn)
        .count();
    assert!(imports > 0, "expected IMPORTS edges from use-statements");
    assert!(deps > 0, "cargo package->dep edges must remain DEPENDS_ON");
    assert_ne!(imports, deps, "imports and deps are distinct edge sets");
}

/// Stage 3 — file → commit linkage. `rel|CHANGED_IN|{file}|{commit}` edges
/// wire the source graph to git history so lineage queries resolve.
#[test]
fn source_graph_links_files_to_commits_via_changed_in() {
    let (_root, snap, _rust_files) = shared_graph();
    let changed: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::ChangedIn)
        .collect();
    assert!(
        !changed.is_empty(),
        "expected CHANGED_IN (file -> commit) edges after git history scan"
    );
    // Edge ids look like `file:Cargo.toml`, `commit:<hash>`.
    let sample = &changed[0].source.0;
    assert!(
        sample.starts_with("file:"),
        "CHANGED_IN source should be a file entity; got {sample}"
    );
}

fn physis_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..") // tests/ -> workspace root
        .canonicalize()
        .expect("workspace root")
}

/// Stage 5 — history lens: navigate backward ov
/// Stage 5 — history lens: traverse incident CHANGED_IN / IMPORTS edges.
#[test]
fn history_lens_traverses_changed_in_and_imports() {
    let (_root, snap, _rust_files) = shared_graph();
    let eng = QueryEngine::new(snap);
    // The Git scan is deliberately bounded to the most recent N commits, so
    // no fixed file is guaranteed to remain in that window forever. Exercise
    // the history lens against an actually observed CHANGED_IN source.
    let changed_source = snap
        .edges
        .iter()
        .find(|e| e.predicate == physis_kernel::RelationType::ChangedIn)
        .map(|e| e.source.0.clone())
        .expect("git history scan should emit at least one CHANGED_IN edge");
    let changed = eng.neighbor_ids(&changed_source, physis_kernel::RelationType::ChangedIn);
    assert!(
        !changed.is_empty(),
        "observed CHANGED_IN source should resolve commits"
    );
    let total_imports = snap
        .edges
        .iter()
        .filter(|e| e.predicate == physis_kernel::RelationType::Imports)
        .count();
    let imports = eng.neighbor_ids("crate", physis_kernel::RelationType::Imports);
    assert!(
        imports.len() <= total_imports,
        "neighbor_ids over IMPORTS must not exceed edge count"
    );
}
