use physis_kernel::compression::CompressedGraph;
use std::collections::BTreeSet;

fn groups(groups: &[&[&str]]) -> Vec<BTreeSet<String>> {
    groups
        .iter()
        .map(|g| g.iter().map(|s| s.to_string()).collect())
        .collect()
}

fn edge(s: &str, t: &str, relation: &str) -> (String, String, String) {
    (s.into(), t.into(), relation.into())
}

#[test]
fn compression_rejects_overlapping_or_empty_groups() {
    for partition in [groups(&[&["a"], &["a", "b"]]), groups(&[&[]])] {
        assert!(
            std::panic::catch_unwind(|| CompressedGraph::from_communities(partition, "test"))
                .is_err()
        );
    }
}

#[test]
fn compression_rejects_unmapped_endpoints() {
    assert!(
        std::panic::catch_unwind(|| CompressedGraph::from_communities_with_edges(
            groups(&[&["a"]]),
            "test",
            &[edge("a", "omitted", "CALLS")]
        ))
        .is_err()
    );
}

#[test]
fn compression_ids_follow_membership_not_partition_order() {
    let first = CompressedGraph::from_communities(groups(&[&["a", "b"], &["c"]]), "test");
    let reordered = CompressedGraph::from_communities(groups(&[&["c"], &["b", "a"]]), "test");
    assert_eq!(first.member_mapping, reordered.member_mapping);
}

#[test]
fn compression_verification_rejects_reverse_mapping_and_edge_corruption() {
    let mut graph = CompressedGraph::from_communities_with_edges(
        groups(&[&["a", "b"], &["c"]]),
        "test",
        &[edge("a", "c", "CALLS")],
    );
    graph.member_mapping.remove("b");
    assert!(!graph.verify_reversibility());
    graph
        .member_mapping
        .insert("b".into(), graph.supernode_for("a").unwrap().clone());
    graph.edges[0].3 += 1;
    assert!(!graph.verify_edge_precision());
    assert!(!graph.verify_reversibility());
}

#[test]
fn compression_restores_internal_direction_types_and_duplicate_edges() {
    let edges = vec![
        edge("a", "b", "CALLS"),
        edge("b", "a", "READS"),
        edge("a", "c", "CALLS"),
        edge("a", "c", "CALLS"),
        edge("b", "c", "READS"),
    ];
    let graph = CompressedGraph::from_communities_with_edges(
        groups(&[&["a", "b"], &["c"], &["isolated"]]),
        "test",
        &edges,
    );
    assert_eq!(graph.reconstruct_edges().unwrap(), edges);
    assert_eq!(
        graph.internal_edge_supports[graph.supernode_for("a").unwrap()],
        vec![0, 1]
    );
    let calls = graph.edges.iter().position(|e| e.2 == "CALLS").unwrap();
    assert_eq!(graph.edge_supports[calls], vec![2, 3]);
    assert_eq!(graph.edges[calls].3, 2);
    assert_eq!(graph.edges[calls].4, "source_edge_indexes:2,3");
    assert_eq!(graph.member_mapping.len(), 4);
    assert!(graph.verify_reversibility());
    let restored: CompressedGraph =
        serde_json::from_str(&serde_json::to_string(&graph).unwrap()).unwrap();
    assert_eq!(restored.reconstruct_edges().unwrap(), edges);
    assert!(restored.verify_reversibility());
    let mut missing_internal = graph.clone();
    missing_internal.internal_edge_supports.clear();
    assert!(!missing_internal.verify_reversibility());
    let mut duplicated_support = graph;
    duplicated_support.edge_supports[calls][0] = 3;
    assert!(!duplicated_support.verify_edge_precision());
}

#[test]
fn compression_checked_builder_reports_invalid_partitions() {
    assert!(CompressedGraph::try_from_communities_with_edges(
        groups(&[&["a"], &["a"]]),
        "test",
        &[]
    )
    .is_err());
    assert!(CompressedGraph::try_from_communities_with_edges(groups(&[&[]]), "test", &[]).is_err());
    assert!(CompressedGraph::try_from_communities_with_edges(
        groups(&[&["a"]]),
        "test",
        &[edge("unknown", "a", "CALLS")]
    )
    .is_err());
}

#[test]
fn compression_scc_rejects_unknown_endpoints_and_duplicate_nodes() {
    assert!(std::panic::catch_unwind(|| CompressedGraph::condense_scc(
        &["a".into()],
        &[("a".into(), "unknown".into())]
    ))
    .is_err());
    assert!(std::panic::catch_unwind(|| CompressedGraph::condense_scc(
        &["a".into(), "a".into()],
        &[]
    ))
    .is_err());
}

#[test]
fn compression_scc_handles_100k_chain_without_recursion() {
    let nodes: Vec<String> = (0..100_000).map(|i| i.to_string()).collect();
    let edges: Vec<_> = nodes
        .windows(2)
        .map(|w| (w[0].clone(), w[1].clone()))
        .collect();
    let components = CompressedGraph::condense_scc(&nodes, &edges);
    assert_eq!(components.len(), nodes.len());
    assert!(components.iter().all(|c| c.len() == 1));
    assert_eq!(
        components.into_iter().flatten().collect::<BTreeSet<_>>(),
        nodes.into_iter().collect()
    );
}

#[test]
fn compression_rejects_corrupted_source_supports_and_partition() {
    let graph = CompressedGraph::from_communities_with_edges(
        groups(&[&["a", "b"], &["c"]]),
        "test",
        &[edge("a", "b", "READS"), edge("a", "c", "CALLS")],
    );
    let mut corruptions = Vec::new();
    let mut changed = graph.clone();
    changed.original_edges[1] = edge("c", "a", "CALLS");
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed.original_edges[1].2 = "READS".into();
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed.edges[0].4 = "observed:1".into();
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed.edge_supports[0] = vec![usize::MAX];
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed.edges.clear();
    changed.edge_supports.clear();
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed.member_mapping.remove("b");
    changed
        .supernodes
        .get_mut(graph.supernode_for("a").unwrap())
        .unwrap()
        .members
        .retain(|m| m != "b");
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed
        .supernodes
        .get_mut(graph.supernode_for("a").unwrap())
        .unwrap()
        .members
        .push("a".into());
    corruptions.push(changed);
    let mut changed = graph.clone();
    changed
        .supernodes
        .get_mut(graph.supernode_for("a").unwrap())
        .unwrap()
        .outgoing_edge_types
        .clear();
    corruptions.push(changed);
    let mut changed = graph;
    changed.lossy = true;
    corruptions.push(changed);
    for (index, corrupted) in corruptions.into_iter().enumerate() {
        assert!(
            !corrupted.verify_reversibility(),
            "corruption {index} accepted"
        );
        assert!(
            corrupted.reconstruct_edges().is_err(),
            "corruption {index} reconstructed"
        );
    }
}

#[test]
fn compression_empty_graph_is_reversible() {
    let graph = CompressedGraph::from_communities(vec![], "test");
    assert!(graph.verify_reversibility());
    assert_eq!(graph.compression_ratio, 1.0);
    assert_eq!(graph.reconstruct_edges().unwrap(), vec![]);
}

#[test]
fn compression_exact_partition_rejects_omitted_isolated_nodes_and_extra_members() {
    let nodes = vec!["a".to_string(), "isolated".to_string()];
    assert!(CompressedGraph::try_from_partition(&nodes, groups(&[&["a"]]), "test", &[]).is_err());
    assert!(CompressedGraph::try_from_partition(
        &nodes,
        groups(&[&["a", "isolated", "extra"]]),
        "test",
        &[]
    )
    .is_err());
    assert!(CompressedGraph::try_from_partition(
        &["a".into(), "a".into()],
        groups(&[&["a"]]),
        "test",
        &[]
    )
    .is_err());
    let graph =
        CompressedGraph::try_from_partition(&nodes, groups(&[&["a"], &["isolated"]]), "test", &[])
            .unwrap();
    assert_eq!(graph.original_members, nodes.into_iter().collect());
    assert!(graph.verify_reversibility());
}

#[test]
fn compression_scc_matches_reachability_on_all_three_node_graphs() {
    let nodes: Vec<_> = ["a", "b", "isolated"]
        .into_iter()
        .map(String::from)
        .collect();
    for mask in 0..512 {
        let mut reach = [[false; 3]; 3];
        let mut edges = Vec::new();
        for s in 0..3 {
            reach[s][s] = true;
            for t in 0..3 {
                if mask & (1 << (s * 3 + t)) != 0 {
                    edges.push((nodes[s].clone(), nodes[t].clone()));
                    reach[s][t] = true;
                }
            }
        }
        for k in 0..3 {
            for s in 0..3 {
                for t in 0..3 {
                    reach[s][t] |= reach[s][k] && reach[k][t];
                }
            }
        }
        let components = CompressedGraph::condense_scc(&nodes, &edges);
        assert_eq!(components.iter().map(BTreeSet::len).sum::<usize>(), 3);
        for s in 0..3 {
            for t in 0..3 {
                let together = components
                    .iter()
                    .any(|c| c.contains(&nodes[s]) && c.contains(&nodes[t]));
                assert_eq!(
                    together,
                    reach[s][t] && reach[t][s],
                    "graph {mask}, {s}, {t}"
                );
            }
        }
    }
}
