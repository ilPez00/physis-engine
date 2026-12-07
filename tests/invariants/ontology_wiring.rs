//! R3: one ontology loader, three surfaces (MCP / GUI / HUD).
//!
//! The world's `.physis/ontology.json` override must be honoured through
//! `Runtime::ontology()` — the same value MCP's `physis.ontology.*` ops serve —
//! and a missing or broken file must fail open to the canonical default rather
//! than a half-loaded schema. No second graph: the ops answer from the schema
//! only, never from a re-derived world.

use serde_json::json;

fn observe(root: &std::path::Path) -> physis_runtime::Runtime {
    let cfg = physis_discover::DiscoverConfig::default();
    let (rt, _found) = physis_runtime::Runtime::observe(root, &cfg).expect("observe");
    rt
}

fn world_with_override(json: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join(".physis")).expect("create .physis");
    std::fs::write(root.join(".physis/ontology.json"), json).expect("write override");
    (dir, root)
}

#[test]
fn the_runtime_serves_a_world_override_and_fails_open_to_canonical() {
    // A valid override is the world's ontology — through the runtime accessor
    // and through the MCP op that dispatches through it.
    let custom = physis_ontology::Ontology::new("test-world")
        .entity("physis:widget", "Widget", ["id", "rev"], "entity")
        .finalize();
    let (_dir, root) = world_with_override(&serde_json::to_string(&custom).unwrap());
    let mut rt = observe(&root);
    assert_eq!(rt.ontology().name, "test-world");

    let out = physis_mcp::tools::call(&mut rt, &root, "physis.ontology.schemas", &json!({}));
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains("test-world"), "{}", out.text);

    // A broken file fails open to the canonical default, never a half schema.
    std::fs::write(root.join(".physis/ontology.json"), "{ not json").unwrap();
    let rt = observe(&root);
    assert_eq!(rt.ontology().name, "physis-default");
}

#[test]
fn ontology_ops_stay_bounded_and_graphless() {
    // Ops read the schema, not the world graph: an unknown id has no entity
    // and no relations, and the canonical default carries a content hash.
    let dir = tempfile::tempdir().unwrap();
    let rt = observe(dir.path());
    let o = rt.ontology();
    assert_eq!(o.name, "physis-default");
    assert!(o.get_entity("physis:no-such-entity").is_none());
    assert!(o.related("physis:no-such-entity").is_empty());
    assert!(!o.hash.is_empty(), "finalize() must stamp a content hash");
}
