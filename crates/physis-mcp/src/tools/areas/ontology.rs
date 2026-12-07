//! Named entity/relation schemas and bounded lookups over them.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;

use super::super::{investigation_outcome, rows_tool, rows_tool_strings, s};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.ontology.publish" => {
            let Some(draft) = args.get("draft") else {
                return ToolOutcome::err("draft is required");
            };
            let draft: physis_ontology::Ontology = match serde_json::from_value(draft.clone()) {
                Ok(draft) => draft,
                Err(e) => return ToolOutcome::err(format!("invalid ontology draft: {e}")),
            };
            match rt.promote_ontology(&draft, &s(args, "expected_hash")) {
                Ok(receipt) => match serde_json::to_value(&receipt) {
                    Ok(value) => ToolOutcome::ok(
                        value,
                        format!("ontology promoted by verified action {}", receipt.action_id),
                    ),
                    Err(e) => ToolOutcome::err(format!(
                        "promotion completed but receipt serialization failed: {e}"
                    )),
                },
                Err(e) => ToolOutcome::err(format!("ontology promotion failed: {e}")),
            }
        }
        "physis.ontology.rollback" => {
            let id = s(args, "action_id");
            if id.trim().is_empty() {
                return ToolOutcome::err("action_id is required");
            }
            match rt.rollback_ontology(&id) {
                Ok(tx) => ToolOutcome::ok(
                    json!({"action_id":tx.id,"undo_of":tx.undo_of,"verified":tx.verified}),
                    format!("ontology action {id} undone by {}", tx.id),
                ),
                Err(e) => ToolOutcome::err(format!("ontology rollback failed: {e}")),
            }
        }
        "physis.globe.project" => investigation_outcome(physis_runtime::investigation::project(
            &rt.snap.observations,
            args,
            crate::transport::current_actor().map(|(_, rank)| rank),
        )),
        "physis.globe.map" => investigation_outcome(physis_runtime::investigation::map(
            &rt.snap.observations,
            args,
            crate::transport::current_actor().map(|(_, rank)| rank),
        )),
        "physis.globe.commit" => {
            let actor_cap = crate::transport::current_actor().map(|(_, rank)| rank);
            match physis_runtime::investigation::commit(&rt.snap.observations, args, actor_cap) {
                Ok((observation, receipt)) => {
                    let paths = physis_store::StorePaths::for_tree(root);
                    match physis_store::append_observation(&paths, observation) {
                        Ok(saved) => {
                            std::sync::Arc::make_mut(&mut rt.snap)
                                .observations
                                .push(saved.clone());
                            let text = format!(
                                "#{} asserted link {} → {} ({}) — not a folded edge",
                                saved.seq,
                                receipt["from"].as_str().unwrap_or(""),
                                receipt["to"].as_str().unwrap_or(""),
                                receipt["predicate"].as_str().unwrap_or("")
                            );
                            let mut structured = receipt;
                            structured["seq"] = json!(saved.seq);
                            structured["committed"] = json!(true);
                            structured["executable"] = json!(false);
                            ToolOutcome::ok(structured, text)
                        }
                        Err(e) => ToolOutcome::err(format!("append failed: {e}")),
                    }
                }
                Err(e) => ToolOutcome::err(e),
            }
        }
        "physis.ontology.schemas" => {
            let o = rt.ontology();
            rows_tool_strings(
                json!({"schemas": o.schemas()}),
                o.schemas().into_iter().map(String::from).collect(),
            )
        }

        "physis.ontology.entity" => {
            let id = s(args, "id");
            let o = rt.ontology();
            match o.get_entity(&id) {
                Some(e) => ToolOutcome::ok(
                    json!({"entity": e}),
                    format!("{}:{} {}", e.id, e.name, e.props.join(",")),
                ),
                None => ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no entity {id} in physis-default"),
                    Some("call physis.ontology.schemas to list valid schema names"),
                ),
            }
        }

        "physis.ontology.related" => {
            let from = s(args, "from");
            let o = rt.ontology();
            let rels = o.related(&from);
            let ids = rels.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
            rows_tool(
                json!({"from": from, "relations": ids}),
                rels.iter()
                    .map(|r| json!({"id": r.id, "from": r.from, "to": r.to}))
                    .collect(),
                rels.iter()
                    .map(|r| format!("{}: {} -> {}", r.id, r.from, r.to))
                    .collect(),
            )
        }

        "physis.ontology.check" => {
            // The typed-relation layer's own answer: violations the fold found
            // against the active ontology. Report-only today — the edges stay
            // in the world, and this op is how a caller sees them.
            //
            // Stale fingerprints ride here too: a file whose declared hash no
            // longer matches the disk is the other way the world and its
            // records can disagree. Kept in the same answer as the fold
            // violations so the CLI's `ontology-check` and this MCP op cannot
            // report different pictures of the same world.
            let violations = &rt.snap.contradictions;
            let stale = rt.stale_fingerprints();
            let rows = violations
                .iter()
                .map(|v| {
                    json!({
                        "predicate": v.predicate,
                        "source": v.source,
                        "target": v.target,
                        "reason": v.reason,
                        "seq": v.seq,
                    })
                })
                .collect::<Vec<_>>();
            let stale_rows = stale
                .iter()
                .map(|f| {
                    json!({
                        "subject": f.subject,
                        "declared": f.declared,
                        "actual": f.actual,
                        "seq": f.seq,
                    })
                })
                .collect::<Vec<_>>();
            let mut display: Vec<String> = violations.iter().map(ToString::to_string).collect();
            for f in &stale {
                display.push(match &f.actual {
                    Some(actual) => format!(
                        "stale fingerprint: {} claimed {} but is now {}",
                        f.subject, f.declared, actual
                    ),
                    None => format!(
                        "stale fingerprint: {} claimed {} but the file is gone or outside the tree",
                        f.subject, f.declared
                    ),
                });
            }
            let all_rows: Vec<serde_json::Value> = rows.into_iter().chain(stale_rows).collect();
            rows_tool(
                json!({
                    "count": violations.len(),
                    "stale_fingerprint_count": stale.len(),
                    "violations": all_rows,
                }),
                all_rows,
                display,
            )
        }

        "physis.ontology.find" => {
            let prop = s(args, "prop");
            let o = rt.ontology();
            let found = o.find(&prop);
            let found: Vec<String> = found.into_iter().map(String::from).collect();
            rows_tool_strings(json!({"prop": prop, "entities": found.clone()}), found)
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.ontology.entity"
            | "physis.ontology.check"
            | "physis.ontology.publish"
            | "physis.ontology.rollback"
            | "physis.ontology.find"
            | "physis.ontology.related"
            | "physis.ontology.schemas"
            | "physis.globe.project"
            | "physis.globe.map"
            | "physis.globe.commit"
    )
}
