//! Stage P16 — model/harness adapters (JEV/Hermes/OpenCode) are discoverable
//! both as module descriptors (registry) and as `adapter:` graph entities.
use physis_discover::{discover_tree, DiscoverConfig};
use physis_query::build_snapshot;

#[allow(dead_code)]
fn physis_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap()
}

#[test]
fn adapters_registered_and_in_graph() {
    let root = physis_root();
    let found = discover_tree(&root, &DiscoverConfig::default());
    let snap = build_snapshot(&found.observations, None, Some(root));

    // Registry side: each harness has a module descriptor.
    let reg = physis_registry::registry();
    for id in ["adapter:hermes", "adapter:opencode", "adapter:jev-review"] {
        assert!(
            reg.module(id).is_some(),
            "{id} must be a registered adapter"
        );
    }

    // Graph side: discover emits adapter:{id} observations whose bodies record
    // available/degraded status — so lineage can trace physis-next -> harness.
    let adapter_obs = found
        .observations
        .iter()
        .filter(|o| o.source.0 == "harness" && o.subject.starts_with("adapter:"));
    assert!(
        adapter_obs.count() >= 3,
        "harness adapter observations must be emitted"
    );

    let adapter_ids: Vec<_> = snap
        .entities
        .values()
        .filter(|e| e.kind == "adapter")
        .map(|e| e.id.0.as_str())
        .collect();
    assert!(
        adapter_ids.iter().any(|s| s.ends_with("hermes")),
        "graph must contain adapter:hermes entity (observed={:?})",
        adapter_ids
    );
}

/// P16 invoke — delegation resolves only registered harness binaries and
/// rejects invented ids (no arbitrary command execution surface).
#[test]
fn delegate_resolves_registered_binaries_only() {
    assert_eq!(physis_registry::adapter_bin("hermes"), Some("hermes"));
    assert_eq!(physis_registry::adapter_bin("opencode"), Some("opencode"));
    assert_eq!(
        physis_registry::adapter_bin("jev-review"),
        Some("jev_review")
    );
    assert_eq!(physis_registry::adapter_bin("rm-rf"), None);
    let err = physis_agent::delegate("not-a-harness", &[], 1)
        .expect_err("invented adapter ids must be rejected");
    assert!(err.to_string().contains("unknown adapter"), "got: {err}");
}
