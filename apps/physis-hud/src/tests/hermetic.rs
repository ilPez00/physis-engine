//! Hermetic HUD world fixture for tests that load a workspace.
//!
//! The tests that render graph/scale panes used to `Hud::load` the workspace
//! root, which reads the persistent store. In a fresh checkout with no prior
//! `physis observe` the store is empty, so every assertion about incident
//! edges failed; with ambient store state they passed. The product was
//! correct, the tests were not hermetic.
//!
//! `test_hud` builds the observed world inside the test instead: a small temp
//! tree (same relative layout as the ids the tests focus) is observed, loaded,
//! then seeded with a fixed edge set in memory. No ambient store is read and
//! nothing outside the temp dir is written. Each call uses a fresh dir, so
//! parallel tests never share notebook/store state.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::app::Hud;

/// Focus id every graph/render/scale test uses.
pub const CENTER: &str = "file:crates/physis-search/src/context.rs";
/// Second file in the same crate: zoom-in has more than one child.
pub const SIBLING: &str = "file:crates/physis-search/src/lib.rs";
/// File in another crate: cross-crate IMPORTS edge for the scale report.
pub const STORE_FILE: &str = "file:crates/physis-store/src/log.rs";
/// Top-level file: outside crates/ and apps/, so no scale projection.
pub const README: &str = "file:README.md";

pub(crate) static SEQ: AtomicU64 = AtomicU64::new(0);

fn write_tree(root: &std::path::Path) {
    for dir in ["crates/physis-search/src", "crates/physis-store/src"] {
        std::fs::create_dir_all(root.join(dir)).expect("fixture dirs");
    }
    std::fs::write(
        root.join("crates/physis-search/src/context.rs"),
        "pub fn compile(query: &str) -> usize {\n    query.len()\n}\n",
    )
    .expect("fixture context.rs");
    std::fs::write(
        root.join("crates/physis-search/src/lib.rs"),
        "pub mod context;\n\npub fn run() -> usize {\n    context::compile(\"q\")\n}\n",
    )
    .expect("fixture lib.rs");
    std::fs::write(
        root.join("crates/physis-store/src/log.rs"),
        "pub fn append(line: &str) -> usize {\n    line.len()\n}\n",
    )
    .expect("fixture log.rs");
    std::fs::write(root.join("README.md"), "# fixture\n\nA top-level file.\n")
        .expect("fixture README.md");
}

fn ensure_file_entity(hud: &mut Hud, id: &str) {
    std::sync::Arc::make_mut(&mut hud.rt.snap)
        .entities
        .entry(id.to_string())
        .or_insert(physis_query::Entity {
            id: physis_kernel::EntityId(id.to_string()),
            kind: "file".into(),
            label: id.to_string(),
            evidence: vec![],
        });
}

fn seed_edge(hud: &mut Hud, source: &str, predicate: physis_kernel::RelationType, target: &str) {
    ensure_file_entity(hud, source);
    ensure_file_entity(hud, target);
    let key = format!("{}|{}|{}", source, predicate.as_str(), target);
    if hud.rt.snap.edges.iter().any(|e| e.key() == key) {
        return;
    }
    std::sync::Arc::make_mut(&mut hud.rt.snap)
        .edges
        .push(physis_kernel::Relation {
            source: physis_kernel::EntityId(source.to_string()),
            predicate,
            target: physis_kernel::EntityId(target.to_string()),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
}

/// Load a HUD over a freshly observed temp tree with a fixed edge set.
///
/// The world always contains: the CENTER focus with outgoing DEPENDS_ON,
/// CALLS and IMPORTS edges plus one incoming DEPENDS_ON (so rows are
/// non-empty, carry both directions, and span several predicates); a
/// cross-crate IMPORTS edge incident to `crates/physis-search` (so the scale
/// report has LIFTED IMPORTS support); and the README entity (so `:edit`
/// opens a real file).
pub fn test_hud() -> Hud {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("physis-hud-herm-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_tree(&dir);
    physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
        .expect("fixture observe");
    let mut hud = Hud::load(&dir, String::new()).expect("fixture loads");
    // The top-level file must exist as an entity even if discovery ever stops
    // indexing dot-directories or prose: `:edit` opens it from disk and the
    // scale report asserts it has no crate projection.
    ensure_file_entity(&mut hud, README);
    seed_edge(
        &mut hud,
        CENTER,
        physis_kernel::RelationType::DependsOn,
        SIBLING,
    );
    seed_edge(
        &mut hud,
        STORE_FILE,
        physis_kernel::RelationType::DependsOn,
        CENTER,
    );
    seed_edge(
        &mut hud,
        CENTER,
        physis_kernel::RelationType::Calls,
        SIBLING,
    );
    seed_edge(
        &mut hud,
        CENTER,
        physis_kernel::RelationType::Imports,
        STORE_FILE,
    );
    hud
}

/// Remove the fixture tree. Call at the end of each test using `test_hud`,
/// the same pattern the existing temp-tree tests follow.
pub fn cleanup(hud: &Hud) {
    let _ = std::fs::remove_dir_all(&hud.root);
}
