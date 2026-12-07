use physis_kernel::compression::CompressedGraph;
use std::collections::BTreeSet;

fn groups() -> Vec<BTreeSet<String>> {
    vec![
        ["a", "b"].into_iter().map(String::from).collect(),
        ["c"].into_iter().map(String::from).collect(),
    ]
}

#[test]
fn source_edges_and_internal_edges_survive_compression() {
    let a = CompressedGraph::from_communities_with_edges(
        groups(),
        "community",
        &[("a".into(), "c".into(), "CALLS".into())],
    );
    let b = CompressedGraph::from_communities_with_edges(
        groups(),
        "community",
        &[("b".into(), "c".into(), "CALLS".into())],
    );
    assert_ne!(
        serde_json::to_value(&a).unwrap(),
        serde_json::to_value(&b).unwrap()
    );
    let internal = CompressedGraph::from_communities_with_edges(
        groups(),
        "community",
        &[("a".into(), "b".into(), "CALLS".into())],
    );
    assert_ne!(
        serde_json::to_value(&internal).unwrap(),
        serde_json::to_value(CompressedGraph::from_communities(groups(), "community")).unwrap()
    );
}

#[test]
fn reversibility_rejects_missing_or_changed_expansion_edges() {
    let graph = CompressedGraph::from_communities_with_edges(
        groups(),
        "community",
        &[("a".into(), "c".into(), "CALLS".into())],
    );
    assert!(graph.verify_reversibility());
    let mut missing = graph.clone();
    missing.source_edges.clear();
    assert!(!missing.verify_reversibility());
    let mut changed = graph.clone();
    changed.source_edges[0].target = "b".into();
    assert!(!changed.verify_reversibility());
    let mut changed_id = graph;
    changed_id.source_edges[0].id = "invented".into();
    assert!(!changed_id.verify_reversibility());
}

#[test]
fn summary_ids_do_not_depend_on_partition_order() {
    let a = CompressedGraph::from_communities(groups(), "community");
    let mut reversed = groups();
    reversed.reverse();
    let b = CompressedGraph::from_communities(reversed, "community");
    assert_eq!(a.supernode_for("a"), b.supernode_for("a"));
}

#[test]
fn overlapping_partition_is_refused_not_lossy() {
    let mut partitions = groups();
    partitions[1].insert("a".into());
    assert!(
        std::panic::catch_unwind(|| CompressedGraph::from_communities(partitions, "community"))
            .is_err(),
        "an overlapping partition would fabricate a lossless-looking mapping"
    );
}

#[test]
fn canonical_relation_expansion_retains_observation_citations() {
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    let relation = Relation {
        source: EntityId("a".into()),
        target: EntityId("b".into()),
        predicate: RelationType::Calls,
        confidence: 1.0,
        provenance: vec![7, 19],
        derivation: None,
        temporal: TemporalValidity::permanent(),
    };
    let graph = CompressedGraph::from_relations(groups(), Some("rev-1".into()), &[relation]);
    let id = graph.supernode_for("a").unwrap();
    let expanded = graph.expand_edges(id);
    assert_eq!(expanded.len(), 1);
    assert_eq!(expanded[0].observations, vec![7, 19]);
    assert_eq!(graph.revision.as_deref(), Some("rev-1"));
    assert!(
        !graph.lossy,
        "confidence and temporal metadata are retained, so the graph stays reversible"
    );
    assert!(graph.verify_reversibility());
    assert_eq!(expanded[0].confidence, 1.0);
    assert_eq!(expanded[0].temporal.valid_until, None);
    assert_eq!(expanded[0].temporal.valid_from, None);
}
