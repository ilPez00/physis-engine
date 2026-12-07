//! The Phase B vertical slice, end to end on real Physis data.
//!
//! No mock graph: the test observes a real Rust tree, navigates it through the
//! same semantic functions the canvas uses, stages a symbol change, writes it
//! through `Runtime::write_symbol`, re-observes, and checks the receipt. It
//! also proves the stale-write refusal, which is what keeps a canvas from
//! silently applying a change to a world it no longer describes.

use std::path::PathBuf;

use physis_discover::DiscoverConfig;
use physis_runtime::Runtime;

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-gui-slice-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn alpha() {\n    beta();\n}\n\npub fn beta() {}\n",
    )
    .unwrap();
    dir
}

#[test]
fn observe_navigate_stage_write_reobserve_and_refuse_stale() {
    let root = fixture("main");
    // Hermetic store: the checkout's own log is never touched.
    std::env::set_var("PHYSIS_STORE_DIR", root.join(".store"));

    let (rt, discovered) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    assert!(!discovered.truncated, "fixture must be fully observed");
    assert!(rt.snap.entities.contains_key("file:src/lib.rs"));
    assert!(rt.snap.entities.contains_key("symbol:src/lib.rs::alpha"));
    assert!(rt.snap.entities.contains_key("symbol:src/lib.rs::beta"));

    // 1. The canvas's semantic step: a file's children are its symbols.
    let children = physis_gui::semantics::children(&rt.snap, "file:src/lib.rs");
    assert!(
        children
            .children
            .iter()
            .any(|id| id == "symbol:src/lib.rs::alpha"),
        "alpha is a child of the file: {:?}",
        children.children
    );
    assert!(
        children
            .children
            .iter()
            .any(|id| id == "symbol:src/lib.rs::beta"),
        "beta is a child of the file: {:?}",
        children.children
    );

    // 2. A real dependency path, not a drawn edge.
    let path = physis_gui::semantics::shortest_path(
        &rt.snap,
        "symbol:src/lib.rs::alpha",
        "symbol:src/lib.rs::beta",
        4,
    )
    .expect("observed CALLS path");
    assert_eq!(path.len(), 1);
    assert_eq!(path[0].predicate, physis_kernel::RelationType::Calls);

    // 3. A multi-selection report keeps both canonical ids and the path.
    let report = physis_gui::semantics::selection_report(
        &rt.snap,
        Some("symbol:src/lib.rs::alpha"),
        &[
            "symbol:src/lib.rs::alpha".to_string(),
            "symbol:src/lib.rs::beta".to_string(),
        ],
    );
    assert_eq!(report.kinds.get("symbol"), Some(&2));
    assert_eq!(report.paths.len(), 1);

    // 4. Stage a bounded change on the selected symbol.
    let mut editor = physis_editor::Editor::open_symbol(&root, "symbol:src/lib.rs::alpha").unwrap();
    editor.buffer = "pub fn alpha() {\n    beta();\n    beta();\n}".to_string();
    editor.dirty = true;
    let (staged, receipt) = editor.stage_or_save(&root, &rt);
    assert!(receipt.is_none(), "the first press must not write");
    assert!(staged.contains("staged"), "{staged}");
    let (written, receipt) = editor.stage_or_save(&root, &rt);
    let receipt = receipt.expect("second press writes through the canonical path");
    assert!(written.contains("wrote symbol"), "{written}");
    assert!(
        receipt.observations_added > 0 || receipt.new_revision.is_some(),
        "a write must leave evidence: {receipt:?}"
    );

    // 5. Re-observe and verify the actual bytes and the world.
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert_eq!(
        on_disk.matches("beta();").count(),
        2,
        "bytes changed: {on_disk}"
    );
    let rt2 = Runtime::load(&root).unwrap();
    assert!(
        rt2.snap
            .edges
            .iter()
            .any(|e| e.predicate == physis_kernel::RelationType::Calls
                && e.target.0.ends_with("::beta")),
        "the re-observed world still carries the call"
    );
    assert_ne!(
        rt.snap.observations.len(),
        rt2.snap.observations.len(),
        "the world log grew after the write"
    );

    // 6. Stale refusal: edit the file under an open symbol, then try to save.
    let mut stale = physis_editor::Editor::open_symbol(&root, "symbol:src/lib.rs::alpha").unwrap();
    stale.buffer = "pub fn alpha() { }".to_string();
    stale.dirty = true;
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() {\n    beta();\n}\n\npub fn beta() {}\n",
    )
    .unwrap();
    let (staged, receipt) = stale.stage_or_save(&root, &rt2);
    assert!(receipt.is_none(), "staging must not write");
    assert!(staged.contains("staged"), "{staged}");
    let (refused, receipt) = stale.stage_or_save(&root, &rt2);
    assert!(receipt.is_none(), "a stale write must never be returned");
    assert!(
        refused.contains("refused") && refused.contains("changed on disk"),
        "the refusal names the reason: {refused}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
