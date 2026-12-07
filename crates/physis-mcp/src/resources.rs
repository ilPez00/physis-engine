//! `physis://` resources (plan §10). Static addresses for self-description;
//! instance addresses are template-based so we never enumerate thousands.

use physis_runtime::Runtime;
use serde_json::{json, Value};

/// Resource descriptors for `resources/list`.
pub fn list(_rt: &Runtime, _root: &std::path::Path) -> Value {
    json!({
        "resources": [
            {"uri": "physis://workspace/current", "name": "Current workspace snapshot",
             "mimeType": "application/json",
             "description": "root, revision, observation/entity/relation counts"},
            {"uri": "physis://invariants", "name": "Kernel invariant report",
             "mimeType": "application/json"},
            {"uri": "physis://config", "name": "Runtime config (resolved + file path)",
             "mimeType": "application/json"},
            {"uri": "physis://modules", "name": "Module registry + adapters",
             "mimeType": "application/json"},
        ],
        "resourceTemplates": [
            {"uriTemplate": "physis://object/{id}", "name": "Snapshot object by id",
             "mimeType": "application/json",
             "description": "entity + incident relations; id like file:…, symbol:…, package:…"},
            {"uriTemplate": "physis://module/{id}", "name": "Module descriptor",
             "mimeType": "application/json"},
            {"uriTemplate": "physis://observation/{seq}", "name": "One observation row",
             "mimeType": "application/json"},
        ]
    })
}

/// Read one resource. Returns (contents_value) or an error message.
pub fn read(rt: &Runtime, root: &std::path::Path, uri: &str) -> Result<Value, String> {
    let wrap = |v: Value| {
        Ok(json!({
            "contents": [{"uri": uri, "mimeType": "application/json",
                          "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]
        }))
    };
    match uri {
        "physis://workspace/current" => wrap(json!({
            "root": root.display().to_string(),
            "revision": rt.snap.revision,
            "observations": rt.snap.observations.len(),
            "entities": rt.snap.entities.len(),
            "relations": rt.snap.edges.len(),
        })),
        "physis://invariants" => {
            let reports = physis_agent::invariants(rt);
            wrap(serde_json::to_value(&reports).unwrap_or_default())
        }
        "physis://config" => {
            let path = physis_config::RuntimeConfig::path_for(root);
            let cfg = physis_config::RuntimeConfig::load(Some(&path));
            wrap(
                json!({"path": path.display().to_string(), "exists": path.exists(),
                "rows": cfg.rows().iter()
                    .map(|(k, kind, v, env)| json!({"key": k, "kind": kind, "value": v, "env": env}))
                    .collect::<Vec<_>>()}),
            )
        }
        "physis://modules" => {
            let modules: Vec<Value> = rt
                .registry()
                .modules()
                .filter_map(|m| serde_json::to_value(m).ok())
                .collect();
            let adapters: Vec<Value> = physis_registry::available_adapters().into_iter()
                .map(|(id, bin, ok, caps)| json!({"id": id, "bin": bin, "available": ok, "capabilities": caps}))
                .collect();
            wrap(json!({"modules": modules, "adapters": adapters}))
        }
        other => {
            if let Some(id) = other.strip_prefix("physis://object/") {
                return match rt.snap.entities.get(id) {
                    Some(e) => {
                        let rels: Vec<String> = rt
                            .snap
                            .edges
                            .iter()
                            .filter(|r| r.source.0 == id || r.target.0 == id)
                            .map(|r| {
                                format!(
                                    "{} --{}--> {}",
                                    r.source.0,
                                    r.predicate.as_str(),
                                    r.target.0
                                )
                            })
                            .collect();
                        wrap(json!({"id": e.id.0, "kind": e.kind, "label": e.label,
                            "evidence": e.evidence, "relations": rels}))
                    }
                    None => Err(format!("no object {id} in snapshot")),
                };
            }
            if let Some(id) = other.strip_prefix("physis://module/") {
                return match rt.registry().module(id) {
                    Some(m) => serde_json::to_value(m)
                        .map(|v| {
                            json!({"contents": [{"uri": uri, "mimeType": "application/json",
                            "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]})
                        })
                        .map_err(|e| e.to_string()),
                    None => Err(format!("no module {id}")),
                };
            }
            if let Some(seq) = other.strip_prefix("physis://observation/") {
                let seq: u64 = seq.parse().map_err(|_| format!("bad seq {seq}"))?;
                return match rt.snap.observations.iter().find(|o| o.seq == seq) {
                    Some(o) => wrap(json!({"seq": o.seq, "at": o.at.to_rfc3339(),
                        "source": o.source.0, "subject": o.subject, "body": o.body,
                        "produced_by": o.produced_by})),
                    None => Err(format!("no observation #{seq}")),
                };
            }
            Err(format!("unknown resource uri: {uri}"))
        }
    }
}
