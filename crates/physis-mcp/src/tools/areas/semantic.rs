//! Semantic substrate surface: derived facts and compression over the world.

use physis_kernel::RelationType;
use physis_reasoning::semantic::TruthMaintenance;
use serde_json::json;

use super::super::s;
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    _root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> ToolOutcome {
    match name {
        "physis.semantic.attention" => {
            let budget = physis_kernel::attention::DiscoveryBudget {
                max_observations: super::super::n(args, "max_observations", 1000).min(10000),
                max_proposals: super::super::n(args, "max_proposals", 10).min(100),
                max_duration_ms: super::super::n(args, "max_duration_ms", 100).min(1000) as u64,
                allow_execution: false,
            };
            let report = rt.attention(budget);
            let text = format!(
                "{} proposals from {} scanned observations; truncated={}; execution disabled",
                report.proposals.len(),
                report.observations_scanned,
                report.truncated
            );
            match serde_json::to_value(report) {
                Ok(value) => ToolOutcome::ok(value, text),
                Err(e) => ToolOutcome::err(e.to_string()),
            }
        }
        "physis.corpus.contradictions" => {
            use physis_runtime::document_evidence::{compare, Fragment};
            let parse = |key: &str| -> Result<Fragment, String> {
                let value = args.get(key).ok_or_else(|| format!("{key} is required"))?;
                serde_json::from_value::<Fragment>(value.clone())
                    .map_err(|e| format!("invalid {key} fragment: {e}"))
            };
            let (left, right) = match (parse("left"), parse("right")) {
                (Ok(left), Ok(right)) => (left, right),
                (Err(e), _) | (_, Err(e)) => return ToolOutcome::err(e),
            };
            let unknown: Vec<&str> = [&left, &right]
                .iter()
                .map(|f| f.citation.entity_id.as_str())
                .filter(|id| !rt.snap.entities.contains_key(*id))
                .collect();
            if let Some(id) = unknown.first() {
                return ToolOutcome::err(format!("cited entity is not in this world: {id}"));
            }
            let limit = super::super::n(args, "limit", 16).clamp(1, 64);
            match compare(&left, &right, limit) {
                Ok(comparison) => {
                    let text = format!(
                        "{} candidate contradictions; truncated={}; citations are caller-supplied and unverified",
                        comparison.candidates.len(),
                        comparison.truncated
                    );
                    match serde_json::to_value(comparison) {
                        Ok(mut value) => {
                            value["citation_verification"] = json!("entity_exists_only");
                            value["claims_verified"] = json!(false);
                            ToolOutcome::ok(value, text)
                        }
                        Err(e) => ToolOutcome::err(e.to_string()),
                    }
                }
                Err(e) => ToolOutcome::err(e.to_string()),
            }
        }
        "physis.semantic.transitive_closure" => {
            let pred_str = s(args, "predicate");
            let pred = match relation_verb(&pred_str) {
                Ok(pred) => pred,
                Err(refusal) => return refusal,
            };
            let source = s(args, "source");
            if source.trim().is_empty()
                && (args.get("source").is_some() || args.get("target").is_some())
            {
                return ToolOutcome::err("a non-empty source is required");
            }
            if !source.is_empty() {
                return match physis_runtime::semantic::inspect(&rt.snap, &source, pred) {
                    Ok(report) => {
                        let target = s(args, "target");
                        let packet = physis_runtime::semantic::packet(
                            &report,
                            (!target.is_empty()).then_some(target.as_str()),
                            None,
                            super::super::n(args, "limit", 50),
                        );
                        ToolOutcome::ok(packet, "bounded dependency inspection".into())
                    }
                    Err(error) => ToolOutcome::err(error),
                };
            }
            let snap = &rt.snap;
            let edges: Vec<(String, String)> = snap
                .edges
                .iter()
                .filter(|e| e.predicate == pred)
                .map(|e| (e.source.0.clone(), e.target.0.clone()))
                .collect();
            let derived = TruthMaintenance::transitive_closure(&edges);
            let total = derived.len();
            let sample: Vec<_> = derived
                .iter()
                .take(50)
                .map(|(s, t, _)| json!({"source":s,"target":t}))
                .collect();
            let text = format!("derived {} transitive pairs over {}", total, pred.as_str());
            ToolOutcome::ok(
                json!({"predicate":pred.as_str(),"derived_count":total,"sample":sample}),
                text,
            )
        }
        "physis.semantic.track" => {
            let pred_str = s(args, "predicate");
            let pred = if pred_str.trim().is_empty() {
                RelationType::Calls
            } else {
                match RelationType::parse(&pred_str) {
                    Some(pred) => pred,
                    None => return ToolOutcome::err(format!("unknown predicate: {pred_str}")),
                }
            };
            match physis_runtime::semantic_tracking::track(rt, &s(args, "source"), pred) {
                Ok(receipt) => ToolOutcome::ok(
                    physis_runtime::semantic_tracking::packet(
                        &receipt,
                        super::super::n(args, "limit", 50),
                    ),
                    "semantic tracking checkpoint recorded".into(),
                ),
                Err(error) => ToolOutcome::err(error),
            }
        }
        "physis.semantic.compress" => {
            let pred_str = s(args, "predicate");
            let pred = match relation_verb(&pred_str) {
                Ok(pred) => pred,
                Err(refusal) => return refusal,
            };
            let snap = &rt.snap;
            let nodes: Vec<String> = snap.entities.keys().cloned().collect();
            if nodes.len() > 100_000 {
                return ToolOutcome::err(
                    "compression exceeds 100000-node budget; use a bounded projection",
                );
            }
            let edges: Vec<(String, String)> = snap
                .edges
                .iter()
                .filter(|e| e.predicate == pred)
                .map(|e| (e.source.0.clone(), e.target.0.clone()))
                .collect();
            if edges.iter().any(|(source, target)| {
                !snap.entities.contains_key(source) || !snap.entities.contains_key(target)
            }) {
                return ToolOutcome::err(
                    "compression refused: a relation endpoint is absent from the snapshot",
                );
            }
            let communities =
                physis_kernel::compression::CompressedGraph::condense_scc(&nodes, &edges);
            let edges_rel: Vec<(String, String, String)> = edges
                .iter()
                .map(|(s, t)| (s.clone(), t.clone(), pred.as_str().to_string()))
                .collect();
            let cg = match physis_kernel::compression::CompressedGraph::try_from_partition(
                &nodes,
                communities,
                "scc",
                &edges_rel,
            ) {
                Ok(graph) => graph,
                Err(error) => {
                    return ToolOutcome::err(format!("invalid compression input: {error}"))
                }
            };
            let text = format!(
                "compressed {} nodes into {} supernodes (ratio {:.2})",
                nodes.len(),
                cg.supernodes.len(),
                cg.compression_ratio
            );
            ToolOutcome::ok(
                json!({
                    "predicate": pred.as_str(),
                    "original_nodes": nodes.len(),
                    "supernodes": cg.supernodes.len(),
                    "compression_ratio": cg.compression_ratio,
                    "inter_edges": cg.edges.len(),
                    "reversible": cg.verify_reversibility(),
                }),
                text,
            )
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.semantic.transitive_closure"
            | "physis.semantic.track"
            | "physis.semantic.compress"
            | "physis.semantic.attention"
            | "physis.corpus.contradictions"
    )
}

/// Resolve the caller's predicate, or refuse. An unknown verb used to be
/// silently coerced to `CALLS`, so a typo answered about a relationship the
/// caller never asked about — the same fabrication the query path refuses.
fn relation_verb(predicate: &str) -> Result<RelationType, ToolOutcome> {
    if predicate.trim().is_empty() {
        return Ok(RelationType::Calls);
    }
    RelationType::parse(predicate).ok_or_else(|| {
        ToolOutcome::err_code(
            ErrorCode::InvalidArgument,
            format!("unknown relation verb {predicate:?}"),
            Some("pass a kernel verb such as CALLS, IMPORTS or DEPENDS_ON; an empty predicate defaults to CALLS"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A misspelt verb must not answer about a different relationship: the
    /// old `unwrap_or(Calls)` turned `CALS` into a CALLS closure report.
    #[test]
    fn a_typo_in_the_verb_is_refused_not_coerced_to_calls() {
        assert_eq!(relation_verb("").unwrap(), RelationType::Calls);
        assert_eq!(relation_verb("imports").unwrap(), RelationType::Imports);
        let refusal = relation_verb("CALS").expect_err("a typo must not answer");
        assert!(refusal.is_error, "{}", refusal.text);
        assert!(refusal.text.contains("CALS"), "{}", refusal.text);
    }
}
