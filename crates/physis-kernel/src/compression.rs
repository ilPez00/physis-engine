//! Multiscale graph compression adapter (M2 — PROMETHEUS).
//!
//! Recovers Pro Atlas (`atlas.html` / `organic.js`) concepts: community
//! detection, clustering, supernodes, typed projections. Does NOT replace
//! the deterministic `RelatedSet` renderer; it produces compressed
//! structures that the renderer can navigate (Whole → community → module
//! → object) with exact mappings preserved.
//!
//! All compression is explicit: lossless (exact mapping preserved) or lossy
//! (summary ratio reported). No invented edges; no stronger relationships
//! implied than source supports.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Exact lower-scale edge retained for expansion, including internal edges.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub predicate: String,
    pub observations: Vec<u64>,
    pub confidence: f32,
    pub temporal: crate::TemporalValidity,
}

/// A compressed community node (supernode). Preserves typed provenance.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Supernode {
    /// Stable supernode id (derived from its member entities).
    pub id: String,
    /// Original entities contained (exact mapping, never hidden).
    pub members: Vec<String>,
    /// Edge multiplicity preserved per typed relation from this supernode.
    pub outgoing_edge_types: BTreeMap<String, usize>,
    /// Human-readable label derived from members.
    pub label: String,
    /// Whether this compression step was lossless (members fully mapped)
    /// or lossy summarization.
    pub lossless: bool,
}

/// Compressed graph: supernodes + inter-supernode edges with provenance.
/// Every supernode expands exactly to its `members`; no fabricated content.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompressedGraph {
    pub revision: Option<String>,
    pub source_edges: Vec<SourceEdge>,
    /// Supernodes by id.
    pub supernodes: BTreeMap<String, Supernode>,
    /// Inter-supernode edges (source supernode, target supernode, relation type,
    /// multiplicity count, provenance label).
    pub edges: Vec<(String, String, String, usize, String)>,
    /// Exact mapping: original entity → containing supernode id.
    /// This is the reversibility contract: every compressed entity must be
    /// traceable back to its exact source set.
    pub member_mapping: HashMap<String, String>,
    /// Type of compression applied (community, scc_condensation, clustering).
    pub compression_kind: String,
    /// Ratio: original nodes / supernodes (1.0 = no compression, >1.0 = compressed).
    pub compression_ratio: f64,
    /// Whether the graph was truncated (lossy) or exactly compacted.
    pub lossy: bool,
    /// Exact source entity set, including isolated members.
    pub original_members: BTreeSet<String>,
    /// Exact typed, directed source edges in input order (duplicates retained).
    pub original_edges: Vec<(String, String, String)>,
    /// Source-edge indexes supporting each entry of `edges`, in the same order.
    pub edge_supports: Vec<Vec<usize>>,
    /// Source-edge indexes internal to each supernode, not rendered as edges.
    pub internal_edge_supports: BTreeMap<String, Vec<usize>>,
}

/// Community-level filter (from Pro Atlas rail groups): which predicates
/// and kinds are included in the compressed view. Matches existing
/// `GraphFilters` contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommunityFilter {
    pub include_preds: BTreeSet<String>,
    pub include_kinds: BTreeSet<String>,
}

impl CompressedGraph {
    /// Build a basic community-based compressed graph from member sets.
    /// This is a structural adapter — it does not invent relationships.
    pub fn from_communities(communities: Vec<BTreeSet<String>>, kind: &str) -> Self {
        Self::from_communities_with_edges(communities, kind, &[])
    }

    /// Verify the exact source partition and all typed, directed edge supports.
    pub fn verify_reversibility(&self) -> bool {
        if self.lossy || self.member_mapping.len() != self.original_members.len() {
            return false;
        }
        let mut seen = BTreeSet::new();
        for (id, sn) in &self.supernodes {
            if sn.id != *id || sn.members.is_empty() || !sn.lossless {
                return false;
            }
            for member in &sn.members {
                if self.member_mapping.get(member) != Some(id) || !seen.insert(member.clone()) {
                    return false;
                }
            }
        }
        seen == self.original_members && self.verify_edge_precision()
    }

    /// Verify every aggregate against source-edge indexes, exactly once,
    /// including internal edges, direction, relation type and multiplicity.
    pub fn verify_edge_precision(&self) -> bool {
        if self.edges.len() != self.edge_supports.len()
            || self.source_edges.len() != self.original_edges.len()
            || self.source_edges.iter().zip(&self.original_edges).any(
                |(edge, (source, target, predicate))| {
                    edge.source != *source
                        || edge.target != *target
                        || edge.predicate != *predicate
                        || edge.id
                            != format!("edge:{}", crate::stable_id(&[source, predicate, target]))
                },
            )
        {
            return false;
        }
        let mut seen = vec![false; self.original_edges.len()];
        let mut outgoing: HashMap<String, BTreeMap<String, usize>> = HashMap::new();
        let mut check = |source: &str, target: &str, relation: Option<&str>, support: &[usize]| {
            if support.is_empty()
                || !self.supernodes.contains_key(source)
                || !self.supernodes.contains_key(target)
            {
                return false;
            }
            for &index in support {
                let Some((s, t, rel)) = self.original_edges.get(index) else {
                    return false;
                };
                if seen[index]
                    || self.member_mapping.get(s).map(String::as_str) != Some(source)
                    || self.member_mapping.get(t).map(String::as_str) != Some(target)
                    || relation.is_some_and(|expected| expected != rel)
                {
                    return false;
                }
                seen[index] = true;
                *outgoing
                    .entry(source.to_string())
                    .or_default()
                    .entry(rel.clone())
                    .or_default() += 1;
            }
            true
        };
        let mut aggregates = BTreeSet::new();
        for ((s, t, rel, count, provenance), support) in self.edges.iter().zip(&self.edge_supports)
        {
            if s == t
                || !aggregates.insert((s, t, rel))
                || *count != support.len()
                || *provenance != edge_provenance(support)
                || !check(s, t, Some(rel), support)
            {
                return false;
            }
        }
        for (id, support) in &self.internal_edge_supports {
            if !check(id, id, None, support) {
                return false;
            }
        }
        seen.into_iter().all(|present| present)
            && self
                .supernodes
                .iter()
                .all(|(id, sn)| match outgoing.get(id.as_str()) {
                    Some(counts) => *counts == sn.outgoing_edge_types,
                    None => sn.outgoing_edge_types.is_empty(),
                })
    }

    /// Reconstruct exact source edges, preserving input order and duplicates.
    /// Refuse corrupted or lossy representations rather than returning a subset.
    pub fn reconstruct_edges(&self) -> Result<Vec<(String, String, String)>, String> {
        if !self.verify_reversibility() {
            return Err("compressed graph is not reversible".into());
        }
        Ok(self.original_edges.clone())
    }

    /// Return supernode id for any original entity (reversibility lookup).
    pub fn supernode_for(&self, entity: &str) -> Option<&String> {
        self.member_mapping.get(entity)
    }

    /// Return exact members of a supernode (expansion contract).
    pub fn expand(&self, supernode_id: &str) -> Option<&Vec<String>> {
        self.supernodes.get(supernode_id).map(|sn| &sn.members)
    }

    /// Exact edges incident to a summary, not an all-to-all interpretation.
    pub fn expand_edges(&self, supernode_id: &str) -> Vec<&SourceEdge> {
        self.source_edges
            .iter()
            .filter(|e| {
                self.member_mapping
                    .get(&e.source)
                    .is_some_and(|s| s == supernode_id)
                    || self
                        .member_mapping
                        .get(&e.target)
                        .is_some_and(|s| s == supernode_id)
            })
            .collect()
    }

    /// Project canonical relations without inventing observation citations.
    /// Expansion retains confidence, temporal metadata and citations.
    pub fn from_relations(
        communities: Vec<BTreeSet<String>>,
        revision: Option<String>,
        relations: &[crate::Relation],
    ) -> Self {
        let triples = relations
            .iter()
            .map(|e| {
                (
                    e.source.0.clone(),
                    e.target.0.clone(),
                    e.predicate.as_str().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let mut graph = Self::try_from_communities_with_edges(communities, "scc", &triples)
            .expect("invalid compression partition or edge endpoint");
        graph.revision = revision;
        for (source, original) in graph.source_edges.iter_mut().zip(relations) {
            source.observations.clone_from(&original.provenance);
            source.confidence = original.confidence;
            source.temporal.clone_from(&original.temporal);
        }
        graph
    }
}

impl CompressedGraph {
    /// Validate a partition against an explicit source-node universe, including
    /// isolated nodes. Reject missing/extra members and duplicate source nodes.
    pub fn try_from_partition(
        nodes: &[String],
        communities: Vec<BTreeSet<String>>,
        kind: &str,
        edges: &[(String, String, String)],
    ) -> Result<Self, String> {
        let source_nodes: BTreeSet<String> = nodes.iter().cloned().collect();
        if source_nodes.len() != nodes.len() {
            return Err("compression source contains duplicate nodes".into());
        }
        let graph = Self::try_from_communities_with_edges(communities, kind, edges)?;
        if graph.original_members != source_nodes {
            return Err("compression communities do not exactly partition source nodes".into());
        }
        Ok(graph)
    }

    /// Build from a nonempty, disjoint partition of its member universe + edges.
    /// Panics on invalid partitions/endpoints; use the checked builder for input
    /// from untrusted callers. Isolated nodes must be supplied in communities.
    pub fn from_communities_with_edges(
        communities: Vec<BTreeSet<String>>,
        kind: &str,
        edges: &[(String, String, String)],
    ) -> Self {
        Self::try_from_communities_with_edges(communities, kind, edges)
            .expect("invalid compression partition or edge endpoint")
    }

    /// Checked builder. Rejects empty/overlapping groups and unmapped endpoints.
    /// An empty graph (no groups or edges) is valid. The source node universe is
    /// the union of communities; use `try_from_partition` to detect omitted
    /// isolated nodes against an explicit source universe.
    pub fn try_from_communities_with_edges(
        communities: Vec<BTreeSet<String>>,
        kind: &str,
        edges: &[(String, String, String)],
    ) -> Result<Self, String> {
        let mut supernodes = BTreeMap::new();
        let mut member_mapping: HashMap<String, String> = HashMap::new();
        let original_nodes: usize = communities.iter().map(|c| c.len()).sum();
        let supernode_count = communities.len();

        for members in &communities {
            if members.is_empty() {
                return Err("compression community must not be empty".into());
            }
            let mut hash = Sha256::new();
            for member in members {
                hash.update((member.len() as u64).to_be_bytes());
                hash.update(member.as_bytes());
            }
            let sn_id = format!("comm:{:x}", hash.finalize());
            let members_vec: Vec<String> = members.iter().cloned().collect();
            let label = members_vec
                .first()
                .cloned()
                .unwrap_or_else(|| sn_id.clone());
            for m in &members_vec {
                if member_mapping.insert(m.clone(), sn_id.clone()).is_some() {
                    return Err(format!(
                        "compression member occurs in multiple communities: {m}"
                    ));
                }
            }
            supernodes.insert(
                sn_id.clone(),
                Supernode {
                    id: sn_id.clone(),
                    members: members_vec,
                    outgoing_edge_types: BTreeMap::new(),
                    label: label.clone(),
                    lossless: true,
                },
            );
        }

        let mut agg: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
        let mut internal_edge_supports: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, (s, t, rel)) in edges.iter().enumerate() {
            let (Some(ss), Some(ts)) = (member_mapping.get(s), member_mapping.get(t)) else {
                return Err(format!(
                    "compression edge {index} has an unmapped endpoint: {s} -> {t}"
                ));
            };
            *supernodes
                .get_mut(ss)
                .unwrap()
                .outgoing_edge_types
                .entry(rel.clone())
                .or_default() += 1;
            if ss == ts {
                internal_edge_supports
                    .entry(ss.clone())
                    .or_default()
                    .push(index);
            } else {
                agg.entry((ss.clone(), ts.clone(), rel.clone()))
                    .or_default()
                    .push(index);
            }
        }
        let mut out_edges = Vec::new();
        let mut edge_supports = Vec::new();
        for ((ss, ts, rel), support) in agg {
            out_edges.push((ss, ts, rel, support.len(), edge_provenance(&support)));
            edge_supports.push(support);
        }

        let ratio = if supernode_count == 0 {
            1.0
        } else {
            original_nodes as f64 / supernode_count as f64
        };

        Ok(CompressedGraph {
            revision: None,
            source_edges: edges
                .iter()
                .map(|(s, t, rel)| SourceEdge {
                    id: format!("edge:{}", crate::stable_id(&[s, rel, t])),
                    source: s.clone(),
                    target: t.clone(),
                    predicate: rel.clone(),
                    observations: Vec::new(),
                    confidence: 1.0,
                    temporal: crate::TemporalValidity::permanent(),
                })
                .collect(),
            supernodes,
            edges: out_edges,
            original_members: member_mapping.keys().cloned().collect(),
            original_edges: edges.to_vec(),
            edge_supports,
            internal_edge_supports,
            member_mapping,
            compression_kind: kind.to_string(),
            compression_ratio: ratio,
            lossy: false,
        })
    }

    /// Iterative Tarjan SCC condensation. Panics on duplicate nodes or unknown
    /// endpoints, so the supplied source universe is never silently truncated.
    pub fn condense_scc(nodes: &[String], edges: &[(String, String)]) -> Vec<BTreeSet<String>> {
        let n = nodes.len();
        let idx_of: std::collections::HashMap<&String, usize> =
            nodes.iter().enumerate().map(|(i, s)| (s, i)).collect();
        assert_eq!(idx_of.len(), n, "SCC input contains duplicate nodes");
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (s, t) in edges {
            let si = *idx_of.get(s).expect("SCC source endpoint is not in nodes");
            let ti = *idx_of.get(t).expect("SCC target endpoint is not in nodes");
            adj[si].push(ti);
        }
        let mut index_counter = 0usize;
        let mut stack: Vec<usize> = Vec::new();
        let mut on_stack = vec![false; n];
        let mut indices = vec![usize::MAX; n];
        let mut lowlink = vec![0usize; n];
        let mut comp = vec![usize::MAX; n];
        let mut components: Vec<Vec<usize>> = Vec::new();

        for start in 0..n {
            if indices[start] != usize::MAX {
                continue;
            }
            let mut dfs_stack: Vec<(usize, usize)> = vec![(start, 0)];
            while !dfs_stack.is_empty() {
                let (v, pi) = *dfs_stack.last().unwrap();
                if pi == 0 && indices[v] == usize::MAX {
                    indices[v] = index_counter;
                    lowlink[v] = index_counter;
                    index_counter += 1;
                    stack.push(v);
                    on_stack[v] = true;
                }
                if pi < adj[v].len() {
                    dfs_stack.pop();
                    dfs_stack.push((v, pi + 1));
                    let w = adj[v][pi];
                    if indices[w] == usize::MAX {
                        dfs_stack.push((w, 0));
                    } else if on_stack[w] && indices[w] < lowlink[v] {
                        lowlink[v] = indices[w];
                    }
                } else {
                    if lowlink[v] == indices[v] {
                        let mut comp_nodes = Vec::new();
                        loop {
                            let w = stack.pop().unwrap();
                            on_stack[w] = false;
                            comp[w] = components.len();
                            comp_nodes.push(w);
                            if w == v {
                                break;
                            }
                        }
                        components.push(comp_nodes);
                    }
                    dfs_stack.pop();
                    if let Some(&(parent, _)) = dfs_stack.last() {
                        if lowlink[v] < lowlink[parent] {
                            lowlink[parent] = lowlink[v];
                        }
                    }
                }
            }
        }
        let mut out: Vec<BTreeSet<String>> = vec![BTreeSet::new(); components.len()];
        for (i, node) in nodes.iter().enumerate() {
            let c = comp[i];
            if c != usize::MAX {
                out[c].insert(node.clone());
            }
        }
        out
    }
}

fn edge_provenance(support: &[usize]) -> String {
    format!(
        "source_edge_indexes:{}",
        support
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M2 acceptance: exact mapping preserved, no invented relationships.
    #[test]
    fn community_compression_exact_mapping() {
        let communities: Vec<BTreeSet<String>> = vec![
            ["a", "b", "c"].iter().map(|s| s.to_string()).collect(),
            ["d", "e"].iter().map(|s| s.to_string()).collect(),
        ];
        let cg = CompressedGraph::from_communities(communities, "community");
        assert!(cg.verify_reversibility());
        assert!(cg.verify_edge_precision());
        assert_eq!(cg.supernodes.len(), 2);
        assert_eq!(cg.compression_ratio, 5.0 / 2.0);
        assert!(!cg.lossy);
        // Expand contract: every compressed entity traceable to source.
        assert!(cg
            .expand(cg.supernode_for("a").unwrap())
            .unwrap()
            .contains(&"a".to_string()));
        assert!(cg
            .expand(cg.supernode_for("d").unwrap())
            .unwrap()
            .contains(&"d".to_string()));
    }

    #[test]
    fn scc_condensation_basic() {
        let nodes = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        let edges = vec![
            ("a".into(), "b".into()),
            ("b".into(), "a".into()),
            ("b".into(), "c".into()),
            ("c".into(), "d".into()),
        ];
        let comps = CompressedGraph::condense_scc(&nodes, &edges);
        // a,b in same SCC; c,d separate (unless d->? no)
        let ab = comps.iter().find(|c| c.contains("a")).unwrap();
        assert!(ab.contains("b"));
        assert!(!ab.contains("c"));
    }

    #[test]
    fn edge_aware_compression_preserves_multiplicity() {
        let communities: Vec<BTreeSet<String>> = vec![
            ["a", "b"].iter().map(|s| s.to_string()).collect(),
            ["c"].iter().map(|s| s.to_string()).collect(),
        ];
        let edges = vec![
            ("a".to_string(), "c".to_string(), "CALLS".to_string()),
            ("b".to_string(), "c".to_string(), "CALLS".to_string()),
        ];
        let cg = CompressedGraph::from_communities_with_edges(communities, "community", &edges);
        assert!(cg.verify_reversibility());
        assert!(cg.verify_edge_precision());
        // two original edges collapse to one inter-supernode edge with multiplicity 2
        assert_eq!(cg.edges.len(), 1);
        assert_eq!(cg.edges[0].3, 2);
    }

    /// Compression must distinguish lossless from lossy; lossy must be reported.
    #[test]
    fn lossy_flag_explicit() {
        let communities: Vec<BTreeSet<String>> =
            vec![["x"].iter().map(|s| s.to_string()).collect()];
        let mut cg = CompressedGraph::from_communities(communities, "clustering");
        assert!(!cg.lossy);
        cg.lossy = true;
        assert!(cg.lossy);
        // Ratio remains exact regardless of lossy flag.
        assert!((cg.compression_ratio - 1.0).abs() < 0.001);
    }
}

/// M2 benchmark measurement: structural compression only.
/// Reports actual numbers; no fabricated performance claims.
#[test]
fn benchmark_structural_compression_output() {
    use std::time::Instant;
    let nodes: Vec<String> = (0..20_000).map(|i| format!("benchmark_{i}")).collect();
    let edges: Vec<_> = nodes
        .windows(2)
        .map(|w| (w[0].clone(), w[1].clone(), "CALLS".to_string()))
        .collect();
    let identity = nodes.iter().map(|n| BTreeSet::from([n.clone()])).collect();
    let communities = nodes
        .chunks(20)
        .map(|chunk| chunk.iter().cloned().collect())
        .collect();
    for (label, partition) in [("identity", identity), ("grouped", communities)] {
        let start = Instant::now();
        let graph = CompressedGraph::from_communities_with_edges(partition, label, &edges);
        let build_duration = start.elapsed();
        assert!(graph.verify_reversibility());
        assert_eq!(graph.reconstruct_edges().unwrap(), edges);
        assert_eq!(graph.original_members.len(), nodes.len());
        println!(
            "{label}: nodes={} edges={} supernodes={} aggregates={} build_ms={:.3}",
            nodes.len(),
            edges.len(),
            graph.supernodes.len(),
            graph.edges.len(),
            build_duration.as_secs_f64() * 1000.0
        );
    }
    println!("Construction only, debug build; no render speed or memory claim.");
}
