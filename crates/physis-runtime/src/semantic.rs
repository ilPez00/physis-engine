//! Bounded, explicit semantic projection of the canonical snapshot.
//! No new store: conclusions and summaries cite the input revision and edges.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use physis_kernel::{compression::CompressedGraph, stable_id, Relation, RelationType};
use physis_query::Snapshot;
use physis_reasoning::semantic::{Assertion, Explanation, TruthMaintenance};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_EDGES: usize = 4096;
pub const MAX_NODES: usize = 256;
pub const MAX_DEPTH: usize = 16;
pub const MAX_ROWS: usize = 50;

fn edge_id(edge: &Relation) -> String {
    format!(
        "edge:{}",
        stable_id(&[&edge.source.0, edge.predicate.as_str(), &edge.target.0])
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DerivedFact {
    pub assertion: Assertion,
    pub explanation: Explanation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticInspection {
    pub revision: Option<String>,
    /// Observation watermark, distinct from the event-log revision (which may be absent).
    pub observation_watermark: Option<u64>,
    pub source: String,
    pub predicate: String,
    pub rule: String,
    pub derived: Vec<DerivedFact>,
    pub projection: CompressedGraph,
    pub truncated: bool,
}

/// Only declared dependency theories are inferred. In particular SUPPORTS,
/// CONTRADICTS and similarity are not silently made transitive.
pub fn inspect(
    snap: &Snapshot,
    source: &str,
    predicate: RelationType,
) -> Result<SemanticInspection, String> {
    if !matches!(predicate, RelationType::Calls | RelationType::DependsOn) {
        return Err("inference supports only CALLS and DEPENDS_ON; other predicates have no declared transitive dependency rule".into());
    }
    if !snap.entities.contains_key(source) {
        return Err(format!("unknown source entity: {source}"));
    }
    let mut adjacency: BTreeMap<String, Vec<Relation>> = BTreeMap::new();
    let mut count = 0;
    for edge in snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && e.temporal.is_current())
    {
        count += 1;
        if count > MAX_EDGES {
            return Err(format!(
                "semantic input exceeds {MAX_EDGES} current edges; narrow the observed workspace"
            ));
        }
        adjacency
            .entry(edge.source.0.clone())
            .or_default()
            .push(edge.clone());
    }
    for edges in adjacency.values_mut() {
        edges.sort_by(|a, b| {
            (&a.source.0, a.predicate.as_str(), &a.target.0).cmp(&(
                &b.source.0,
                b.predicate.as_str(),
                &b.target.0,
            ))
        });
    }
    let mut paths = BTreeMap::from([(source.to_owned(), Vec::<String>::new())]);
    let mut queue = VecDeque::from([source.to_owned()]);
    let mut selected = BTreeMap::new();
    let mut truncated = false;
    while let Some(current) = queue.pop_front() {
        let path = paths[&current].clone();
        for edge in adjacency.get(&current).into_iter().flatten() {
            if !paths.contains_key(&edge.target.0) {
                if paths.len() >= MAX_NODES || path.len() >= MAX_DEPTH {
                    truncated = true;
                    continue;
                }
                let mut next = path.clone();
                next.push(edge_id(edge));
                paths.insert(edge.target.0.clone(), next);
                queue.push_back(edge.target.0.clone());
            }
            selected.insert(edge_id(edge), edge.clone());
        }
    }
    let rule = format!("physis:{}-dependency-path:v1", predicate.as_str());
    let mut truth = TruthMaintenance::new();
    for (key, edge) in &selected {
        let mut assertion =
            Assertion::observed(key, &edge.source.0, predicate.as_str(), &edge.target.0);
        assertion.evidence.clone_from(&edge.provenance);
        assertion.revision.clone_from(&snap.revision);
        truth.assert_observed(assertion);
    }
    let mut derived = Vec::new();
    for target in paths.keys().filter(|target| target.as_str() != source) {
        let key = format!("inferred:{}", stable_id(&[&rule, source, target]));
        let mut proofs = 0;
        let mut proofs_truncated = false;
        for edge in selected.values().filter(|e| &e.target.0 == target) {
            let path = &paths[&edge.source.0];
            // A simple observed path is evidence. A cycle through the target
            // cannot justify that target by assuming the conclusion itself.
            if path.iter().any(|k| selected[k].target.0 == *target) {
                continue;
            }
            if proofs == 4 {
                proofs_truncated = true;
                break;
            }
            let mut premises = path.clone();
            premises.push(edge_id(edge));
            let mut assertion = Assertion::observed(&key, source, "DEPENDS_ON", target);
            assertion.revision.clone_from(&snap.revision);
            truth
                .derive_assertion(&rule, assertion, premises)
                .map_err(|e| e.to_string())?;
            proofs += 1;
        }
        if let Some(mut explanation) = truth.explain_bounded(&key, 64) {
            explanation.truncated |= proofs_truncated;
            derived.push(DerivedFact {
                assertion: truth.assertions[&key].clone(),
                explanation,
            });
        }
    }
    let relations = selected.into_values().collect::<Vec<_>>();
    let nodes = paths.into_keys().collect::<Vec<_>>();
    let edges = relations
        .iter()
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect::<Vec<_>>();
    let groups = CompressedGraph::condense_scc(&nodes, &edges);
    let projection = CompressedGraph::from_relations(groups, snap.revision.clone(), &relations);
    Ok(SemanticInspection {
        revision: snap.revision.clone(),
        observation_watermark: snap.observations.iter().map(|o| o.seq).max(),
        source: source.into(),
        predicate: predicate.as_str().into(),
        rule,
        derived,
        projection,
        truncated,
    })
}

/// One bounded packet used by MCP and the GUI inspector. `target` selects an
/// explanation; `node` expands a summary without implying all-to-all edges.
pub fn packet(
    report: &SemanticInspection,
    target: Option<&str>,
    node: Option<&str>,
    limit: usize,
) -> Value {
    let limit = limit.clamp(1, MAX_ROWS);
    let graph = &report.projection;
    let derived = report
        .derived
        .iter()
        .filter(|fact| target.is_none_or(|t| fact.assertion.object == t))
        .take(limit)
        .collect::<Vec<_>>();
    let expansion = node.map(|id| json!({
        "id": id,
        "members": graph.expand(id).map(|members| members.iter().take(limit).collect::<Vec<_>>()),
        "member_count": graph.expand(id).map_or(0, Vec::len),
        "edges": graph.expand_edges(id).into_iter().take(limit).map(edge_packet).collect::<Vec<_>>(),
        "truncated": graph.expand(id).is_some_and(|members| members.len() > limit) || graph.expand_edges(id).len() > limit,
    }));
    json!({
        "revision": report.revision,
        "observation_watermark": report.observation_watermark,
        "source": report.source,
        "predicate": report.predicate,
        "rule": report.rule,
        "scope": "current observed dependency paths; not evidence of runtime execution or universal correctness",
        "derived_count": report.derived.len(),
        "derived": derived,
        "sample": derived.iter().map(|d| json!({"source": d.assertion.subject, "target": d.assertion.object})).collect::<Vec<_>>(),
        "observed": graph.source_edges.iter().take(limit).map(edge_packet).collect::<Vec<_>>(),
        "observed_count": graph.source_edges.len(),
        "projection": {
            "revision": graph.revision,
            "original_nodes": graph.member_mapping.len(),
            "supernodes": graph.supernodes.len(),
            "compression_ratio": graph.compression_ratio,
            "inter_edges": graph.edges.len(),
            "source_edge_triples_preserved": graph.verify_reversibility() && graph.verify_edge_precision(),
            "lossy": graph.lossy,
            "groups": graph.supernodes.values().take(limit).map(|g| json!({"id": g.id, "members": g.members.iter().take(limit).collect::<Vec<_>>(), "member_count": g.members.len(), "truncated": g.members.len() > limit})).collect::<Vec<_>>(),
            "edges": graph.edges.iter().take(limit).map(|(source, target, predicate, count, _)| json!({
                "source": source, "target": target, "predicate": predicate, "multiplicity": count,
                "meaning": "at least one source edge connects these groups; not all-to-all"
            })).collect::<Vec<_>>(),
            "expansion": expansion,
        },
        "truncated": report.truncated || report.derived.len() > limit || graph.source_edges.len() > limit || graph.supernodes.len() > limit || graph.edges.len() > limit,
        "limits": {"input_edges": MAX_EDGES, "nodes": MAX_NODES, "depth": MAX_DEPTH, "rows": limit, "proofs_per_conclusion": 4},
    })
}

fn edge_packet(edge: &physis_kernel::compression::SourceEdge) -> Value {
    json!({"id": edge.id, "source": edge.source, "predicate": edge.predicate, "target": edge.target,
        "status": "OBSERVED", "observations": edge.observations.iter().take(64).collect::<Vec<_>>(), "evidence_truncated": edge.observations.len() > 64})
}

/// Compression without inference is valid for any typed predicate.
pub fn compress(snap: &Snapshot, predicate: RelationType) -> Result<CompressedGraph, String> {
    let relations = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && e.temporal.is_current())
        .take(MAX_EDGES + 1)
        .cloned()
        .collect::<Vec<_>>();
    if relations.len() > MAX_EDGES {
        return Err(format!(
            "compression input exceeds {MAX_EDGES} current edges"
        ));
    }
    let nodes = relations
        .iter()
        .flat_map(|e| [e.source.0.clone(), e.target.0.clone()])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let edges = relations
        .iter()
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect::<Vec<_>>();
    let groups = CompressedGraph::condense_scc(&nodes, &edges);
    Ok(CompressedGraph::from_relations(
        groups,
        snap.revision.clone(),
        &relations,
    ))
}
