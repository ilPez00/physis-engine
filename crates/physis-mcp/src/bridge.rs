//! Optional Aion bridge surface (plan §"Aion bridge" = P1 remainder).
//!
//! The Aion HUD (`github.com/ilPez00/aion`) exposes a small controller HTTP
//! API on each instance — `remotes.py` RemoteServer on port 8765:
//!   GET  /status           -> RemoteNode snapshot (tasks/running/harness/version)
//!   POST /run      {prompt,harness}  -> task_id
//!   POST /gate     {gate_id,approved} -> approval result
//!   POST /cancel    {task_id}        -> cancellation result
//!   GET  /task?id=         -> one task's state
//! Auth: shared secret in the `x-aion-token` header (fleet.load_or_create_token;
//! stored 0600 in ~/.aion/token). /run is arbitrary-command execution, so the
//! bridge NEVER shells out and NEVER asserts aion-side state as physis truth —
//! observations are recorded with `certified:false` and source `aion`.
//!
//! Node config is read from `<root>/.physis/aion-nodes.json` (list of
//! {id,host,port,token}); no node configured → tool fails closed naming the
//! gap. HTTP via std::net only — no deps.

use serde_json::{json, Value};

use crate::schema::ToolOutcome;

pub use physis_fleet::{addr_of, nodes_path, AionNode};

/// GET /status for one node, as the tool layer sees it.
fn fetch_status(node: &AionNode) -> ToolOutcome {
    let status = physis_fleet::probe(node);
    if status.is_live() {
        ToolOutcome::ok(
            json!({"node":node.id,"status":"ok","hostname":status.hostname,"tasks":status.tasks}),
            format!(
                "{}: {}",
                node.id,
                status.hostname.as_deref().unwrap_or("ok")
            ),
        )
    } else {
        ToolOutcome::err(format!("{}: {}", node.id, status.state))
    }
}

pub fn list_nodes(root: &std::path::Path) -> ToolOutcome {
    let nodes = match physis_fleet::load_nodes(root) {
        Ok(nodes) => nodes,
        Err(e) => return ToolOutcome::err(e),
    };
    if nodes.is_empty() {
        let p = nodes_path(root);
        let hint = format!("write [{{id,host,port,token}}] to {}", p.display());
        return ToolOutcome::ok(
            json!({"nodes":[],"count":0,"note":"no aion-nodes.json at .physis; bridge fail-open (no nodes reported)",
            "configure_hint": hint}),
            String::from("no aion nodes configured (.physis/aion-nodes.json missing or empty)"),
        );
    }
    let rows: Vec<Value> = nodes
        .iter()
        .map(|n| json!({"id":n.id,"host":n.host,"port":n.port}))
        .collect();
    ToolOutcome::ok(
        json!({"nodes":rows,"count":rows.len()}),
        rows.iter()
            .map(|r| r["id"].as_str().unwrap_or("?").to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub fn node_status(root: &std::path::Path, node_id: &str) -> ToolOutcome {
    let nodes = match physis_fleet::load_nodes(root) {
        Ok(nodes) => nodes,
        Err(e) => return ToolOutcome::err(e),
    };
    let Some(node) = nodes.iter().find(|n| n.id == node_id) else {
        return ToolOutcome::err(format!(
            "aion node not configured: {node_id} (see aion-nodes.json)"
        ));
    };
    fetch_status(node)
}

/// POST /run {prompt,harness} on a node — recorded as an observation on the
/// physis side; never asserts the aion-side outcome as truth.
pub fn node_run(root: &std::path::Path, node_id: &str, prompt: &str, harness: &str) -> ToolOutcome {
    let nodes = match physis_fleet::load_nodes(root) {
        Ok(nodes) => nodes,
        Err(e) => return ToolOutcome::err(e),
    };
    let Some(node) = nodes.iter().find(|n| n.id == node_id) else {
        return ToolOutcome::err(format!("aion node not configured: {node_id}"));
    };
    let body = json!({"prompt": prompt, "harness": harness}).to_string();
    match physis_fleet::http_json(&addr_of(node), "POST", &node.token, "/run", Some(&body)) {
        Ok((200, b)) => {
            let parsed: Value = serde_json::from_str(&b).unwrap_or(json!({"raw": b}));
            ToolOutcome::ok(
                json!({"node":node.id,"action":"run","status":"submitted","result":parsed}),
                format!(
                    "{}: submitted (certified:false — aion-side outcome not asserted)",
                    node.id
                ),
            )
        }
        Ok((st, _)) => ToolOutcome::err(format!("{}: /run HTTP {st}", node.id)),
        Err(e) => ToolOutcome::err(format!("{}: {}", node.id, e)),
    }
}
