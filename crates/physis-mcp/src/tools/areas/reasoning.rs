//! Hypotheses, evidence, contradictions, and their verification chain.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use physis_kernel::Observation;
use serde_json::json;
use serde_json::Value;

use super::super::{
    chrono_now_rfc3339, n, paginate, paging_args, rows_tool, s, set_hypothesis_status,
};
use crate::schema::{ErrorCode, ObservationRow, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.hypothesis.propose" => {
            let statement = s(args, "statement");
            if statement.trim().is_empty() {
                return ToolOutcome::err("statement is required");
            }
            use physis_delta::Embedder as _;
            let embedder = physis_delta::RandomProjectionEmbedder::new(64);
            let mut h =
                physis_reasoning::Hypothesis::new(statement.clone(), embedder.embed(&statement));
            h.provenance = Some("mcp:physis.hypothesis.propose".into());
            let mut all = crate::memory::load(root);
            let id = format!("hyp-{:03}", all.len() + 1);
            h.id = id.clone();
            all.push(h);
            if let Err(e) = crate::memory::save_all(root, &all) {
                return ToolOutcome::err(format!("hypothesis store write failed: {e}"));
            }
            // Surface the claim in the world: append a "hypothesis" observation
            // (source: "hypothesis") so it appears in the HUD history view and
            // the physis.history tool — the same surface delegate-derived
            // hypotheses use, keeping authored + derived claims unified.
            match physis_store::append_observation(
                &rt.paths,
                Observation::new("hypothesis", format!("hypothesis:{id}"))
                    .with_body(statement.clone())
                    .by("mcp:physis.hypothesis.propose"),
            ) {
                Ok(saved) => std::sync::Arc::make_mut(&mut rt.snap)
                    .observations
                    .push(saved),
                Err(e) => return super::super::partial_world_append_err(e),
            }
            let structured = json!({"id": id, "statement": statement, "status": "candidate",
                "embedding_dim": 64, "note": "candidate until evidence accumulates",
                "surfaces_in": "hud history / physis.history (source: hypothesis)"});
            ToolOutcome::ok(structured.clone(), format!("proposed {id}"))
        }

        "physis.hypothesis.list" => {
            let all = crate::memory::load(root);
            let rows: Vec<Value> = all
                .iter()
                .map(|h| {
                    json!({
                        "id": h.id, "statement": h.statement,
                        "status": h.status.as_str(),
                        "supporting": h.supporting_evidence.len(),
                        "contradicting": h.contradicting_evidence.len(),
                        "coherence": h.coherence, "fitness": h.fitness,
                    })
                })
                .collect();
            let (offset, limit) = paging_args(args, 50, 500);
            let (page, meta) = paginate(rows, offset, limit);
            let display = page
                .iter()
                .map(|r| {
                    format!(
                        "{} [{}] {} (+{}/-{})",
                        r["id"].as_str().unwrap_or("?"),
                        r["status"].as_str().unwrap_or("?"),
                        r["statement"].as_str().unwrap_or(""),
                        r["supporting"].as_u64().unwrap_or(0),
                        r["contradicting"].as_u64().unwrap_or(0)
                    )
                })
                .collect::<Vec<_>>();
            let mut o = rows_tool(
                json!({"note": "hypotheses are reported claims, not certified truth",
                       "page": meta.clone()}),
                page,
                display,
            );
            o.structured["page"] = meta;
            o
        }

        "physis.hypothesis.get" => {
            let id = s(args, "id");
            match crate::memory::load(root).into_iter().find(|h| h.id == id) {
                Some(h) => {
                    let mut structured = serde_json::to_value(&h).unwrap_or_default();
                    structured["inspection"] =
                        serde_json::to_value(physis_runtime::inspection::inspect_hypothesis(&h))
                            .unwrap_or_default();
                    let text = format!("{} [{}] {}", h.id, h.status.as_str(), h.statement);
                    ToolOutcome::ok(structured, text)
                }
                None => ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no hypothesis {id}"),
                    Some("call physis.hypothesis.list to see stored hypotheses"),
                ),
            }
        }

        "physis.hypothesis.graph" => {
            let id = s(args, "id");
            // Assemble the reasoning chain from observation citations. Subjects
            // are `hypothesis:{id}`, `evidence:{id}:{intake}` (one per item),
            // `verdict:{id}`. The edges the Relations tab renders are built from
            // these same citations in the snapshot projection (build_snapshot).
            let hyp = format!("hypothesis:{id}");
            let verdict = format!("verdict:{id}");
            let ev_prefix = format!("evidence:{id}:");
            let mut chain: Vec<ObservationRow> = rt
                .snap
                .observations
                .iter()
                .filter(|o| {
                    o.subject == hyp || o.subject == verdict || o.subject.starts_with(&ev_prefix)
                })
                .map(|o| ObservationRow {
                    seq: o.seq,
                    at: o.at.to_rfc3339(),
                    source: o.source.0.clone(),
                    subject: o.subject.clone(),
                    body: o.body.clone(),
                    produced_by: o.produced_by.clone(),
                })
                .collect();
            chain.sort_by_key(|r| r.seq);
            let h = crate::memory::load(root).into_iter().find(|h| h.id == id);
            let structured = json!({
                "id": id,
                "status": h.as_ref().map(|h| h.status.as_str()),
                "statement": h.as_ref().map(|h| h.statement.clone()),
                "edges": chain.len(),
                "chain": chain,
            });
            let text = chain
                .iter()
                .map(|r| format!("#{} [{}] {}", r.seq, r.source, r.subject))
                .collect::<Vec<_>>()
                .join("\n");
            ToolOutcome::ok(structured, text)
        }

        "physis.hypothesis.about" => {
            let target = s(args, "id");
            if target.trim().is_empty() {
                return ToolOutcome::err(
                    "id is required (the object id, e.g. symbol:src/a.rs::f or file:src/a.rs)",
                );
            }
            let report = hypotheses_about(rt, root, &target);
            let count = report["count"].as_u64().unwrap_or(0);
            let text = if count == 0 {
                format!(
                    "no hypothesis cites {target}; absence of a hypothesis is not evidence against one"
                )
            } else {
                report["hypotheses"]
                    .as_array()
                    .map(|rows| {
                        rows.iter()
                            .map(|h| {
                                format!(
                                    "{} [{}] {}",
                                    h["id"].as_str().unwrap_or(""),
                                    h["status"].as_str().unwrap_or(""),
                                    h["statement"].as_str().unwrap_or("")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
            };
            ToolOutcome::ok(report, text)
        }

        "physis.hypothesis.evidence" => {
            let id = s(args, "id");
            let claim = s(args, "claim");
            let source = s(args, "source");
            let polarity = s(args, "polarity");
            let weight = n(args, "weight", 1);
            if claim.trim().is_empty() || source.trim().is_empty() {
                return ToolOutcome::err(
                    "claim and source are required (evidence must stay traceable)",
                );
            }
            if !["supports", "contradicts"].contains(&polarity.as_str()) {
                return ToolOutcome::err("polarity must be supports|contradicts");
            }
            let mut all = crate::memory::load(root);
            let Some(h) = all.iter_mut().find(|h| h.id == id) else {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no hypothesis {id}"),
                    Some("call physis.hypothesis.list to see stored hypotheses"),
                );
            };
            let evidence = match polarity.as_str() {
                "supports" => physis_reasoning::Evidence::supports(source.clone(), claim.clone()),
                _ => physis_reasoning::Evidence::contradicts(source.clone(), claim.clone()),
            }
            .with_weight(weight as f32)
            .with_intake_id(format!("mcp:{}", chrono_now_rfc3339()));
            // Capture the unique evidence id before `evidence` is moved into the
            // hypothesis, so the world-reified observation carries a per-evidence
            // identity (hypothesis:ID -> evidence:ID:INTAKE edge, not a single
            // shared bundle).
            let intake = evidence.intake_id.clone().unwrap_or_default();
            if polarity == "supports" {
                h.add_supporting(evidence);
            } else {
                h.add_contradicting(evidence);
            }
            let (sup, con) = (h.supporting_evidence.len(), h.contradicting_evidence.len());
            if let Err(e) = crate::memory::save_all(root, &all) {
                return ToolOutcome::err(format!("hypothesis store write failed: {e}"));
            }
            // Reify the reasoning edge: evidence is a world observation so the
            // HUD history and the graph trace a hypothesis gaining (or losing)
            // support, not just its birth. Body is JSON so the snapshot
            // projection can derive the SUPPORTS/CONTRADICTS predicate.
            match physis_store::append_observation(
                &rt.paths,
                Observation::new("evidence", format!("evidence:{id}:{intake}"))
                    .with_body(
                        serde_json::json!({
                            "polarity": polarity,
                            "source": source,
                            "claim": claim,
                            "weight": weight,
                        })
                        .to_string(),
                    )
                    .by("mcp:physis.hypothesis.evidence"),
            ) {
                Ok(saved) => std::sync::Arc::make_mut(&mut rt.snap)
                    .observations
                    .push(saved),
                Err(e) => return super::super::partial_world_append_err(e),
            }
            let structured = json!({"id": id, "polarity": polarity, "source": source,
                "claim": claim, "supporting_total": sup, "contradicting_total": con});
            ToolOutcome::ok(
                structured,
                format!("{id}: {polarity} evidence appended ({sup}+/−{con})"),
            )
        }

        "physis.hypothesis.accept" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required");
            }
            set_hypothesis_status(
                rt,
                root,
                &id,
                physis_reasoning::HypothesisStatus::Certified,
                "physis.hypothesis.accept",
            )
        }

        "physis.hypothesis.reject" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required");
            }
            set_hypothesis_status(
                rt,
                root,
                &id,
                physis_reasoning::HypothesisStatus::Failed,
                "physis.hypothesis.reject",
            )
        }

        "physis.hypothesis.validate" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required");
            }
            match crate::memory::load(root).into_iter().find(|h| h.id == id) {
                Some(h) => {
                    let id_str = h.id.clone();
                    let fb = serde_json::to_value(&h.fitness_breakdown).unwrap_or_default();
                    let structured = json!({
                        "id": &h.id,
                        "status": h.status.as_str(),
                        "confidence": h.confidence,
                        "coherence": h.coherence,
                        "fitness": h.fitness,
                        "fitness_breakdown": fb,
                        "evidence": {"supporting": h.supporting_evidence.len(), "contradicting": h.contradicting_evidence.len()},
                        "predictions": h.predictions.len(),
                        "signal": {"status": "none", "reason": "model routing killed by measurement (HALF_WIRED row 5); acceptance stays authority-driven"},
                    });
                    ToolOutcome::ok(structured, format!(
                        "{id_str} [{}] fitness={:.2}; signal=none (row 5) - certify via physis.hypothesis.accept",
                        h.status.as_str(), h.fitness))
                }
                None => ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no hypothesis {id}"),
                    Some("call physis.hypothesis.list to see stored hypotheses"),
                ),
            }
        }

        "physis.contradictions" => {
            let mut rows = Vec::new();
            for h in crate::memory::load(root) {
                for e in &h.contradicting_evidence {
                    rows.push(json!({"hypothesis": h.id, "claim": e.claim,
                        "source": e.source, "status": h.status.as_str()}));
                }
            }
            let display = rows
                .iter()
                .map(|r| {
                    format!(
                        "{}: {} ({})",
                        r["hypothesis"].as_str().unwrap_or("?"),
                        r["claim"].as_str().unwrap_or(""),
                        r["source"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>();
            rows_tool(
                json!({"note": "competing claims are preserved, never auto-collapsed"}),
                rows,
                display,
            )
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Reverse reasoning query: which hypotheses cite `target`, and which evidence
/// only mentions it.
///
/// Attachment is exact: the evidence `source` must equal the object id. A prose
/// mention of the id is reported separately and never counted as attachment, and
/// a source that resolves to no object in this world is listed as unlinked —
/// visible, never silently promoted into support.
pub(crate) fn hypotheses_about(
    rt: &physis_runtime::Runtime,
    root: &std::path::Path,
    target: &str,
) -> Value {
    use std::collections::BTreeMap;
    let mut attached: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut mentions: Vec<Value> = Vec::new();
    let mut unlinked: Vec<Value> = Vec::new();
    for o in &rt.snap.observations {
        let Some(rest) = o.subject.strip_prefix("evidence:") else {
            continue;
        };
        let Some((hid, _)) = rest.split_once(':') else {
            continue;
        };
        let Ok(body) = serde_json::from_str::<Value>(&o.body) else {
            continue;
        };
        let source = body.get("source").and_then(Value::as_str).unwrap_or("");
        let claim = body.get("claim").and_then(Value::as_str).unwrap_or("");
        let polarity = body.get("polarity").and_then(Value::as_str).unwrap_or("");
        let row = json!({
            "hypothesis": hid,
            "seq": o.seq,
            "polarity": polarity,
            "claim": claim,
            "source": source,
        });
        if source == target {
            attached.entry(hid.to_string()).or_default().push(row);
        } else if claim.contains(target) {
            if rt.snap.entities.contains_key(source) {
                mentions.push(row);
            } else {
                unlinked.push(row);
            }
        }
    }
    let store = crate::memory::load(root);
    let hypotheses: Vec<Value> = attached
        .iter()
        .map(|(id, rows)| {
            let h = store.iter().find(|h| &h.id == id);
            json!({
                "id": id,
                "status": h.map(|h| h.status.as_str()).unwrap_or("not-in-store"),
                "statement": h.map(|h| h.statement.clone()),
                "attached": rows.len(),
                "supports": rows.iter().filter(|r| r["polarity"] == "supports").count(),
                "contradicts": rows.iter().filter(|r| r["polarity"] == "contradicts").count(),
                "evidence": rows,
            })
        })
        .collect();
    // Structural contradictions are the fold's own verdict on this object:
    // a rejected edge means the world's schema disagrees about it. Listed next
    // to the reasoning that rests on it, never merged into it.
    let violations: Vec<Value> = rt
        .snap
        .contradictions
        .iter()
        .filter(|v| v.source == target || v.target == target)
        .map(|v| {
            json!({"predicate": v.predicate, "source": v.source, "target": v.target,
                   "reason": v.reason, "seq": v.seq})
        })
        .collect();
    json!({
        "target": target,
        "count": hypotheses.len(),
        "hypotheses": hypotheses,
        "mentions": mentions,
        "unlinked": unlinked,
        "violations": violations,
        "note": "only an evidence source equal to the object id attaches; claim-text mentions and unresolved sources are listed, never counted",
    })
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.contradictions"
            | "physis.hypothesis.accept"
            | "physis.hypothesis.evidence"
            | "physis.hypothesis.about"
            | "physis.hypothesis.get"
            | "physis.hypothesis.graph"
            | "physis.hypothesis.list"
            | "physis.hypothesis.propose"
            | "physis.hypothesis.reject"
            | "physis.hypothesis.validate"
    )
}
