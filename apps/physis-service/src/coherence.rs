//! The belief graph, over its log.
//!
//! A belief is registered by appending an observation to `<data-dir>/coherence.jsonl`;
//! the graph is a fold over that file (see `crate::log`), so there is no second
//! store to drift and deleting a derived cache is never data loss.
//!
//! Every handler here is pure given `(base dir, tenant, body, query)` — the
//! socket lives in `main`, and the tests run the real handlers against a temp
//! directory.

use std::path::Path;

use crate::log::{append_at, for_tenant_in, with_tenant};

/// The file this concept owns.
const LOG: &str = "coherence.jsonl";

// ── the routes ────────────────────────────────────────────────────────────────

use crate::{err, query_param, Response};
use serde_json::json;

/// `POST /api/v1/coherence/register` → `{"node_id": …}`.
///
/// The praxis client posts `{input: <label>}` and expects an id back, then
/// re-registers the same label freely. `node_id_for` makes that idempotent by
/// construction: the id *is* the folded label, so the second call writes the
/// same belief again rather than a second one.
///
/// The actor is the tenant. The caller authenticated as that tenant, so that is
/// who is asserting the belief — refusing an authorless claim while inventing
/// an author would be the worst of both.
pub fn register(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let label = body
        .get("input")
        .or_else(|| body.get("label"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if label.is_empty() {
        return err(
            400,
            "a belief needs a non-empty `input` (the text being asserted)",
        );
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| physis_coherence::node_id_for(&label));
    let weight = body
        .get("coherence_score")
        .or_else(|| body.get("weight"))
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0) as f32;
    let cell = body.get("cell").and_then(|v| v.as_str()).unwrap_or("");

    let obs = match physis_coherence::node_observation(&id, &label, cell, weight, tenant) {
        Ok(o) => with_tenant(o, tenant),
        Err(refusal) => return err(400, refusal.to_string()),
    };
    if let Err(e) = append_at(base, LOG, &obs) {
        return err(503, e);
    }
    Response::json(
        200,
        json!({ "node_id": id, "label": label, "tenant": tenant }),
    )
}

/// `GET /api/v1/coherence/nodes/all?limit=N` → `{"results":[{id,label,score}]}`.
pub fn nodes_all(base: Option<&Path>, query: &str, tenant: &str) -> Response {
    let limit = query_param(query, "limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(500)
        .min(10_000);
    let (obs, skipped) = for_tenant_in(base, LOG, tenant);
    let (g, refusals) = physis_coherence::fold(&obs);
    let results: Vec<serde_json::Value> = g
        .nodes
        .values()
        .take(limit)
        .map(|n| json!({ "id": n.id, "label": n.label, "score": n.weight, "cell": n.cell }))
        .collect();
    Response::json(
        200,
        json!({
            "results": results,
            "count": g.nodes.len(),
            "skipped_lines": skipped,
            "refusals": refusals.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
        }),
    )
}

/// `GET /api/v1/coherence/nodes?q=…&max=N` — recall by meaning.
///
/// The graph is small enough to score in the request: embed the query once and
/// compare against each stored node's label. Ties are broken by id so the same
/// query answers the same way twice.
pub fn recall(
    base: Option<&Path>,
    query: &str,
    tenant: &str,
    embed: impl Fn(&str) -> Vec<f32>,
) -> Response {
    let q = query_param(query, "q").unwrap_or_default();
    let max = query_param(query, "max")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .min(100);
    if q.trim().is_empty() {
        // No query is not an error: it is "everything", which is what the
        // caller asked for by not asking for anything specific.
        return nodes_all(base, query, tenant);
    }
    let (obs, _) = for_tenant_in(base, LOG, tenant);
    let (g, _) = physis_coherence::fold(&obs);
    let qv = embed(&q);
    let mut scored: Vec<(f32, &physis_coherence::Node)> = g
        .nodes
        .values()
        .map(|n| (physis_projection::embed::cosine(&qv, &embed(&n.label)), n))
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    let results: Vec<serde_json::Value> = scored
        .into_iter()
        .take(max)
        .map(|(score, n)| json!({ "id": n.id, "label": n.label, "score": score, "weight": n.weight }))
        .collect();
    Response::json(200, json!({ "results": results, "query": q }))
}

/// `GET /api/v1/coherence/snapshot` — the whole folded graph plus what it cannot
/// reconcile. Refusals are reported, not repaired.
pub fn snapshot(base: Option<&Path>, tenant: &str) -> Response {
    let (obs, skipped) = for_tenant_in(base, LOG, tenant);
    let (g, refusals) = physis_coherence::fold(&obs);
    Response::json(
        200,
        json!({
            "nodes": g.nodes.values().collect::<Vec<_>>(),
            "edges": g.edges,
            "contradictions": g.contradictions(),
            "support_cycles": g.support_cycles(),
            "dangling": g.dangling(),
            "holarchy": g.holarchy(),
            "containment_cycles": g.containment_cycles(),
            "refusals": refusals.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            "skipped_lines": skipped,
            "tenant": tenant,
        }),
    )
}

/// `POST /api/v1/holarchy/edge` — `{source, target, weight?, semantic_type?}`.
///
/// 404 when either end is unknown, because the praxis caller turns a non-2xx
/// into `false` and tells the user the node does not exist. Creating the missing
/// node would make that message a lie.
pub fn holarchy_edge(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let field = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let (source, target) = (field("source"), field("target"));
    if source.is_empty() || target.is_empty() {
        return err(
            400,
            "a containment edge needs `source` and `target` node ids",
        );
    }
    if source == target {
        return err(400, "a node cannot contain itself");
    }
    let (obs, _) = for_tenant_in(base, LOG, tenant);
    let (g, _) = physis_coherence::fold(&obs);
    for id in [&source, &target] {
        if !g.nodes.contains_key(id) {
            return err(
                404,
                format!("unknown node '{id}': register it before relating it"),
            );
        }
    }
    match physis_coherence::edge_observation(&source, &target, physis_coherence::EdgeKind::Contains)
    {
        Ok(o) => {
            if let Err(e) = append_at(base, LOG, &with_tenant(o, tenant)) {
                return err(503, e);
            }
            Response::json(
                201,
                json!({ "status": "edge_added", "source": source, "target": target }),
            )
        }
        Err(refusal) => err(400, refusal.to_string()),
    }
}

/// `GET /api/v1/holarchy/snapshot` — containment as `{whole: [parts]}`.
pub fn holarchy_snapshot(base: Option<&Path>, tenant: &str) -> Response {
    let (obs, _) = for_tenant_in(base, LOG, tenant);
    let (g, _) = physis_coherence::fold(&obs);
    Response::json(
        200,
        json!({
            "holarchy": g.holarchy(),
            "cycles": g.containment_cycles(),
            "nodes": g.nodes.len(),
            "tenant": tenant,
        }),
    )
}
