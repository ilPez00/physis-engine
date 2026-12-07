//! The canonical write path and object lifecycle.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;
use serde_json::Value;

use super::super::{n, paginate, paging_args, rows_tool, s};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.claim" => {
            let source = s(args, "source");
            let predicate = s(args, "predicate");
            let target = s(args, "target");
            let Some(pred) = physis_kernel::RelationType::parse(&predicate) else {
                return ToolOutcome::err(format!("unknown predicate: {predicate}"));
            };
            let check = rt.engine().claim(&source, pred, &target);
            let text = format!(
                "{}: {}{}",
                check.state.to_uppercase(),
                check.detail,
                if check.rows.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", check.rows.join("\n"))
                }
            );
            ToolOutcome::ok(
                json!({"state": check.state, "detail": check.detail, "rows": check.rows}),
                text,
            )
        }
        "physis.object.correct" => {
            let Some(request) = args.get("request") else {
                return ToolOutcome::err("request is required");
            };
            let request: physis_runtime::corrections::CorrectionRequest =
                match serde_json::from_value(request.clone()) {
                    Ok(request) => request,
                    Err(e) => return ToolOutcome::err(format!("invalid correction request: {e}")),
                };
            match rt.record_correction(&request) {
                Ok(correction) => match serde_json::to_value(&correction) {
                    Ok(value) => ToolOutcome::ok(
                        value,
                        format!(
                            "correction #{} recorded as a self-declared assertion; not applied",
                            correction.seq
                        ),
                    ),
                    Err(e) => ToolOutcome::err(format!(
                        "correction was recorded, but response serialization failed: {e}"
                    )),
                },
                Err(e) => ToolOutcome::err(format!("correction refused: {e}")),
            }
        }
        "physis.object.corrections" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required");
            }
            match rt.corrections(&id) {
                Ok(corrections) => ToolOutcome::ok(
                    json!({"id": id, "corrections": corrections, "applied": false}),
                    "human assertions; classification is unchanged".into(),
                ),
                Err(e) => ToolOutcome::err(format!("correction history unavailable: {e}")),
            }
        }
        "physis.object.inspect" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required");
            }
            match rt.inspect_object(&id, n(args, "limit", 30).min(200)) {
                Ok(report) => {
                    let text = format!(
                        "{}: {} observations, {} recorded events, {} action receipts; reason {}",
                        id,
                        report.observations.len(),
                        report.events.len(),
                        report.actions.len(),
                        if report.recorded_justifications.is_empty() {
                            "UNKNOWN"
                        } else {
                            "recorded"
                        }
                    );
                    match serde_json::to_value(report) {
                        Ok(value) => ToolOutcome::ok(value, text),
                        Err(e) => ToolOutcome::err(e.to_string()),
                    }
                }
                Err(e) => ToolOutcome::err(format!("inspection failed: {e}")),
            }
        }
        "physis.object.write" => {
            let id = s(args, "id");
            let content = s(args, "content");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required (`file:<rel>`)");
            }
            let expected_hash = s(args, "expected_hash");
            let expected_hash = if expected_hash.is_empty() {
                None
            } else {
                Some(expected_hash.as_str())
            };
            match rt.write_object_checked(&id, &content, expected_hash) {
                Ok(receipt) => {
                    // Refresh the in-memory world so later tools in the same
                    // session see the delta. The canonical path already
                    // re-observed on disk; this is the snapshot catching up.
                    match physis_runtime::Runtime::load(root) {
                        Ok(fresh) => {
                            *rt = fresh;
                        }
                        Err(e) => {
                            return ToolOutcome::err(format!(
                                "PARTIAL: action {} wrote the file, but the session world refresh failed: {e}",
                                receipt.action_id.as_deref().unwrap_or("unknown")
                            ));
                        }
                    }
                    let text = format!(
                        "wrote {} ({} bytes) · action {} · +{} symbols / -{} symbols · +{} observations · revision {}",
                        receipt.id, receipt.bytes_written,
                        receipt.action_id.as_deref().unwrap_or("unknown"),
                        receipt.added_symbols.len(), receipt.removed_symbols.len(),
                        receipt.observations_added,
                        receipt.new_revision.as_deref().unwrap_or("uncommitted"),
                    );
                    match serde_json::to_value(&receipt) {
                        Ok(v) => ToolOutcome::ok(v, text),
                        Err(e) => ToolOutcome::err(format!("receipt serialize failed: {e}")),
                    }
                }
                Err(e) => ToolOutcome::err(format!("write refused: {e}")),
            }
        }

        "physis.object.write_symbol" => {
            let id = s(args, "id");
            let content = s(args, "content");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required (`symbol:<rel>::<name>`)");
            }
            let expected_hash = s(args, "expected_hash");
            let expected_hash = if expected_hash.is_empty() {
                None
            } else {
                Some(expected_hash.as_str())
            };
            match rt.write_symbol_checked(&id, &content, expected_hash) {
                Ok(receipt) => {
                    // Same refresh as the file write: the canonical path
                    // re-observed on disk; this is the snapshot catching up.
                    let refresh: Option<String> = match physis_runtime::Runtime::load(root) {
                        Ok(fresh) => {
                            *rt = fresh;
                            None
                        }
                        Err(e) => Some(format!("{e}")),
                    };
                    let text = format!(
                        "wrote symbol {} ({} bytes) · +{} symbols / -{} symbols · +{} observations · revision {}{}",
                        receipt.id, receipt.bytes_written,
                        receipt.added_symbols.len(), receipt.removed_symbols.len(),
                        receipt.observations_added,
                        receipt.new_revision.as_deref().unwrap_or("uncommitted"),
                        refresh.as_deref().map(|e| format!(" (world refresh failed: {e})")).unwrap_or_default(),
                    );
                    match serde_json::to_value(&receipt) {
                        Ok(v) => ToolOutcome::ok(v, text),
                        Err(e) => ToolOutcome::err(format!("receipt serialize failed: {e}")),
                    }
                }
                Err(e) => ToolOutcome::err(format!("write refused: {e}")),
            }
        }

        "physis.object.list" => {
            let kind = args.get("kind").and_then(|v| v.as_str()).map(String::from);
            let limit = n(args, "limit", 50);
            let mut objects: Vec<Value> = Vec::new();
            let mut total_matching = 0usize;
            for e in rt.snap.entities.values() {
                // A withheld object is not counted anywhere: `total_entities`
                // and `total_matching` are the caller's view of the world, and a
                // total larger than the page would disclose that objects it
                // cannot read exist. Counted before the `kind` filter, so the
                // two totals are the same view.
                if crate::transport::above_actor_clearance(rt, &e.id.0) {
                    continue;
                }
                if let Some(k) = &kind {
                    if &e.kind != k {
                        continue;
                    }
                }
                total_matching += 1;
                if objects.len() < limit {
                    objects.push(json!({"id": e.id.0, "kind": e.kind, "label": e.label}));
                }
            }
            let visible_entities = rt
                .snap
                .entities
                .keys()
                .filter(|id| !crate::transport::above_actor_clearance(rt, id))
                .count();
            objects.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            let truncated = total_matching > objects.len();
            let display = objects
                .iter()
                .map(|o| {
                    format!(
                        "{} [{}] {}",
                        o["id"].as_str().unwrap_or(""),
                        o["kind"].as_str().unwrap_or(""),
                        o["label"].as_str().unwrap_or("")
                    )
                })
                .collect();
            // Honor the shared list contract (`rows` + `count`) while keeping
            // the historical `objects` key for existing callers.
            let mut o = rows_tool(
                json!({"kind": kind, "total_entities": visible_entities,
                    "total_matching": total_matching,
                    "truncated": truncated}),
                objects,
                display,
            );
            o.structured["objects"] = o.structured["rows"].clone();
            o
        }

        "physis.object.get" => {
            // Batch form: N ids in one call instead of N round-trips. Each
            // requested id gets a row, so a partial miss is visible rather
            // than collapsing the whole call into a single error.
            let ids: Vec<String> = match args.get("ids").and_then(|v| v.as_array()) {
                Some(a) => a
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
                None => vec![s(args, "id")],
            };
            if ids.iter().all(|i| i.trim().is_empty()) {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id (or ids) is required",
                    Some("pass one canonical id such as file:src/lib.rs, or an array of them"),
                );
            }
            // A below-world actor reads the objects it is cleared for; the rest
            // answer the same as a missing id, so the reply cannot be used to
            // prove a classified object exists.
            let visible = |id: &str| !crate::transport::above_actor_clearance(rt, id);
            if ids.len() > 1 || args.get("ids").is_some() {
                let mut rows: Vec<Value> = Vec::new();
                let mut missing: Vec<String> = Vec::new();
                let mut display: Vec<String> = Vec::new();
                for id in &ids {
                    match rt.snap.entities.get(id.as_str()).filter(|_| visible(id)) {
                        Some(e) => {
                            let rels: Vec<Value> = rt
                                .snap
                                .edges
                                .iter()
                                .filter(|r| r.source.0 == *id || r.target.0 == *id)
                                .map(|r| {
                                    let mut relation = json!({
                                        "predicate": r.predicate.as_str(),
                                        "direction": if r.source.0 == *id { "outgoing" } else { "incoming" },
                                        "other": if r.source.0 == *id { r.target.0.clone() } else { r.source.0.clone() },
                                    });
                                    if let (physis_kernel::RelationType::HsParentOf, [seq]) =
                                        (r.predicate, r.provenance.as_slice())
                                    {
                                        relation["evidence_seq"] = json!(seq);
                                    }
                                    relation
                                })
                                .collect();
                            let n = rels.len();
                            rows.push(json!({"id": e.id.0, "kind": e.kind, "label": e.label,
                                "evidence": e.evidence, "relations": rels, "found": true}));
                            display.push(format!("{} [{}] {} relation(s)", e.id.0, e.kind, n));
                        }
                        None => {
                            missing.push(id.clone());
                            rows.push(json!({"id": id, "found": false}));
                            display.push(format!("{id} (not found)"));
                        }
                    }
                }
                let found = ids.len() - missing.len();
                let mut o = rows_tool(
                    json!({"requested": ids.len(), "found": found,
                        "missing": missing,
                        "note": "a missing id is reported per-row, not as a whole-call failure"}),
                    rows,
                    display,
                );
                o.structured["objects"] = o.structured["rows"].clone();
                return o;
            }
            let id = ids[0].clone();
            match rt.snap.entities.get(&id).filter(|_| visible(&id)) {
                Some(e) => {
                    let rels: Vec<Value> = rt.snap.edges.iter()
                        .filter(|r| r.source.0 == id || r.target.0 == id)
                        .map(|r| json!({"row": format!("{} --{}--> {}", r.source.0, r.predicate.as_str(), r.target.0),
                            "direction": if r.source.0 == id { "outgoing" } else { "incoming" },
                            "predicate": r.predicate.as_str(),
                            "other": if r.source.0 == id { r.target.0.clone() } else { r.source.0.clone() }}))
                        .collect();
                    let mut structured = json!({"id": e.id.0, "kind": e.kind, "label": e.label,
                        "evidence": e.evidence, "relations": rels});
                    // A file object also reports the token its next write will be
                    // compared against, so read-then-write needs no refused write.
                    if id.starts_with("file:") {
                        if let Ok(Some(hash)) = rt.file_hash(&id) {
                            structured["hash"] = json!(hash);
                        }
                    }
                    let text = format!("{} [{}] {} relation(s)", e.id.0, e.kind, rels.len());
                    ToolOutcome::ok(structured, text)
                }
                None => ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {id}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                ),
            }
        }

        "physis.object.relations" => {
            let id = s(args, "id");
            let pred = args
                .get("predicate")
                .and_then(|v| v.as_str())
                .map(String::from);
            if !rt.snap.entities.contains_key(&id)
                || crate::transport::above_actor_clearance(rt, &id)
            {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {id}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                );
            }
            let rows: Vec<Value> = rt
                .snap
                .edges
                .iter()
                // An edge is one object's statement about another: withhold it
                // when the caller cannot read either end, or the row would leak
                // the classified object's id and predicate.
                .filter(|r| {
                    !crate::transport::above_actor_clearance(rt, &r.source.0)
                        && !crate::transport::above_actor_clearance(rt, &r.target.0)
                })
                .filter(|r| {
                    (r.source.0 == id || r.target.0 == id)
                        && pred
                            .as_deref()
                            .map(|p| r.predicate.as_str() == p)
                            .unwrap_or(true)
                })
                .map(|r| {
                    json!({
                        "source": r.source.0,
                        "predicate": r.predicate.as_str(),
                        "target": r.target.0,
                        "direction": if r.source.0 == id { "out" } else { "in" },
                        "confidence": r.confidence,
                    })
                })
                .collect();
            let (offset, limit) = paging_args(args, 200, 2000);
            let (page, meta) = paginate(rows, offset, limit);
            let display = page
                .iter()
                .map(|r| {
                    format!(
                        "{} --{}--> {}",
                        r["source"].as_str().unwrap_or(""),
                        r["predicate"].as_str().unwrap_or(""),
                        r["target"].as_str().unwrap_or(""),
                    )
                })
                .collect();
            let mut o = rows_tool(
                json!({"id": id, "predicate": pred, "page": meta.clone()}),
                page,
                display,
            );
            o.structured["page"] = meta;
            o
        }

        "physis.object.patch" => {
            // APPEND-ONLY mutation log: the observation is recorded, the graph
            // is NOT written in place. A future re-derive from the observation
            // log applies ops. This honors the plan's "observation-append
            // semantics" — destructive ops are accepted but flagged.
            let id = s(args, "id");
            let ops = args
                .get("ops")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if ops.is_empty() {
                return ToolOutcome::err(String::from(
                    "ops array is required (add|remove|link|annotate|delete)",
                ));
            }
            let destructive = ops
                .iter()
                .filter(|o| o.get("op").and_then(|v| v.as_str()) == Some("delete"))
                .count();
            let body = serde_json::to_string(&json!({"id": id, "ops": ops})).unwrap_or_default();
            let obs = physis_kernel::Observation::new("mcp:physis.object.patch", &id)
                .with_body(body)
                .by("physis-mcp");
            match physis_store::append_observation(&physis_store::StorePaths::for_tree(root), obs) {
                Ok(recorded) => {
                    let note = if destructive > 0 {
                        format!("DELETE ops recorded ({destructive}); graph NOT modified — destructive mutations require the observation-append re-derive design")
                    } else {
                        String::from("ops recorded")
                    };
                    let structured = json!({"id": id, "ops": ops.len(), "seq": recorded.seq,
                        "destructive_ops": destructive, "certified": false, "note": note});
                    let mut out = ToolOutcome::ok(
                        structured,
                        format!("{id}: {} ops recorded (seq {})", ops.len(), recorded.seq),
                    );
                    out.notification = Some(crate::protocol::resources_list_changed());
                    out
                }
                Err(e) => ToolOutcome::err(format!("observation log append failed: {e}")),
            }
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
        "physis.claim"
            | "physis.object.get"
            | "physis.object.correct"
            | "physis.object.corrections"
            | "physis.object.inspect"
            | "physis.object.list"
            | "physis.object.patch"
            | "physis.object.relations"
            | "physis.object.write"
            | "physis.object.write_symbol"
    )
}
