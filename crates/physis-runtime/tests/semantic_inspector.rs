use physis_discover::DiscoverConfig;
use physis_kernel::RelationType;
use physis_runtime::{semantic, Runtime};

fn write_graph(root: &std::path::Path, source: &str) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"semantic_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), source).unwrap();
}

#[test]
fn real_observe_explain_compress_and_reobserve_with_alternative_path() {
    let root = tempfile::tempdir().unwrap();
    write_graph(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() { c(); }\npub fn d() { c(); }\npub fn c() {}\n",
    );
    let (runtime, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let source = "symbol:src/lib.rs::a";
    let target = "symbol:src/lib.rs::c";
    let before = semantic::inspect(&runtime.snap, source, RelationType::Calls).unwrap();
    let fact = before
        .derived
        .iter()
        .find(|f| f.assertion.object == target)
        .unwrap();
    assert_eq!(fact.explanation.justifications.len(), 2);
    assert!(!fact.explanation.evidence.is_empty());
    for seq in &fact.explanation.evidence {
        assert!(runtime.snap.observations.iter().any(|o| &o.seq == seq));
    }
    assert!(before.projection.verify_edge_precision());
    assert!(before.projection.verify_reversibility());
    assert_eq!(before.projection.revision, runtime.snap.revision);
    assert!(before
        .projection
        .source_edges
        .iter()
        .any(|e| e.target == target));

    write_graph(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() { c(); }\npub fn c() {}\n",
    );
    let (runtime, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let after = semantic::inspect(&runtime.snap, source, RelationType::Calls).unwrap();
    let fact = after
        .derived
        .iter()
        .find(|f| f.assertion.object == target)
        .unwrap();
    assert_eq!(fact.explanation.justifications.len(), 1);
    assert_ne!(before.observation_watermark, after.observation_watermark);

    write_graph(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() {}\npub fn c() {}\n",
    );
    let (runtime, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let final_state = semantic::inspect(&runtime.snap, source, RelationType::Calls).unwrap();
    assert!(final_state
        .derived
        .iter()
        .all(|f| f.assertion.object != target));
    assert_eq!(
        semantic::packet(&final_state, Some(target), None, 10)["derived"],
        serde_json::json!([])
    );
}

#[test]
fn inference_refuses_undeclared_theories_and_reports_depth_budget() {
    let root = tempfile::tempdir().unwrap();
    write_graph(root.path(), "pub fn a() { b(); }\npub fn b() { a(); }\n");
    let (runtime, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let source = "symbol:src/lib.rs::a";
    assert!(semantic::inspect(&runtime.snap, source, RelationType::Supports).is_err());
    let result = semantic::inspect(&runtime.snap, source, RelationType::Calls).unwrap();
    assert_eq!(result.derived.len(), 1);
    assert_eq!(result.projection.supernodes.len(), 1);
    let node = result.projection.supernode_for(source).unwrap();
    let packet = semantic::packet(&result, None, Some(node), 1);
    assert_eq!(packet["projection"]["expansion"]["truncated"], true);
    assert_eq!(packet["projection"]["expansion"]["member_count"], 2);
}

#[test]
fn distinct_edges_with_delimiters_keep_distinct_premises() {
    use physis_kernel::{EntityId, Relation, TemporalValidity};
    use physis_query::{Entity, Snapshot};
    let mut snapshot = Snapshot::default();
    for id in ["a", "a|CALLS|b", "b|CALLS|c", "c"] {
        snapshot.entities.insert(
            id.into(),
            Entity {
                id: EntityId(id.into()),
                kind: "test".into(),
                label: id.into(),
                evidence: vec![],
            },
        );
    }
    for (source, target) in [("a", "b|CALLS|c"), ("a", "a|CALLS|b"), ("a|CALLS|b", "c")] {
        snapshot.edges.push(Relation {
            source: EntityId(source.into()),
            target: EntityId(target.into()),
            predicate: RelationType::Calls,
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
    }
    let report = semantic::inspect(&snapshot, "a", RelationType::Calls).unwrap();
    assert_eq!(report.derived.len(), 3);
    assert_eq!(report.projection.source_edges.len(), 3);
    assert!(report
        .derived
        .iter()
        .any(|fact| fact.assertion.object == "c"));
    for fact in &report.derived {
        for proof in &fact.explanation.justifications {
            for premise in &proof.premises {
                assert!(report
                    .projection
                    .source_edges
                    .iter()
                    .any(|edge| &edge.id == premise));
            }
        }
    }
}
