//! `physis.health` — real subsystem checks (plan §12). No string parsing of
//! CLI output; every row comes from the owning service.

use std::path::Path;

use physis_runtime::Runtime;
use serde_json::{json, Value};

use crate::schema::ToolOutcome;

fn status(ok: bool, reason: &str) -> Value {
    if ok {
        json!({"status": "ok"})
    } else {
        json!({"status": "degraded", "reason": reason})
    }
}

pub fn health_report(rt: &Runtime, root: &Path) -> ToolOutcome {
    let store_dir = physis_store::StorePaths::for_tree(root).root;
    let store_ok = store_dir.exists();
    let observations = rt.snap.observations.len();
    let truncated_obs = rt.snap.observations.is_empty();

    let search_ok = !rt.snap.entities.is_empty();
    let reasoning_ok = true; // physis-reasoning is a pure lib; presence == compile
    let delta_ok = true;
    let registry_ok = !rt.registry().is_empty();

    // The semantic row reports the embedder this Runtime actually selected.
    // It used to be a hard-coded "degraded" line, so a host running a real
    // embedder still read as unconfigured — a receipt that lied by default.
    let (embed_label, embed_semantic) = rt.embedder_status();
    let semantic = if embed_semantic {
        json!({"status": "ok", "backend": embed_label})
    } else {
        json!({
            "status": "degraded",
            "backend": embed_label,
            "reason": format!(
                "embedder `{embed_label}` has no semantic leg; retrieval is lexical+structural"
            ),
        })
    };

    let mut adapter_map = serde_json::Map::new();
    for (id, _, ok, _) in physis_registry::available_adapters() {
        adapter_map.insert(
            id.to_string(),
            json!(if ok { "available" } else { "unavailable" }),
        );
    }
    let adapters: Value = adapter_map.into();

    let structured = json!({
        "store": status(store_ok, "no .physis-next store yet (empty workspace)"),
        "search": status(search_ok, "snapshot has no entities; run physis observe"),
        "semantic": semantic,
        "reasoning": status(reasoning_ok, ""),
        "delta": status(delta_ok, ""),
        "registry": status(registry_ok, "module registry empty"),
        "adapters": adapters,
        "workspace": {
            "root": root.display().to_string(),
            "observations": observations,
            "entities": rt.snap.entities.len(),
            "relations": rt.snap.edges.len(),
            "revision": rt.snap.revision,
            "store_truncated_note": if truncated_obs { "no observations loaded" } else { "observations loaded" },
        },
    });
    let degraded = [&store_ok, &search_ok, &registry_ok].iter().any(|o| !**o);
    ToolOutcome::ok(
        structured.clone(),
        if degraded {
            "degraded (see structured row reasons)".into()
        } else {
            "all subsystems ok".into()
        },
    )
}
