//! Query the exported Relate projection through MCP (M1 stretch).
//!
//! `physis export-relate --serve` writes a Cypher 25 graph to
//! `<store>/relate/world.rl` beside a provenance sidecar. This area is the
//! read-only door onto that projection: one Cypher statement in, columns and
//! rows out, always carrying the projection's provenance and its distance
//! from the live world.
//!
//! The world model stays the only canonical, writable truth. A projection is
//! a snapshot, so every answer names the seq it was exported at and how many
//! observations the world has advanced past it — a stale answer is labelled
//! stale, never silently presented as current. There is no auto-refresh:
//! re-export stays an explicit operator action.

use serde_json::json;
use serde_json::Value;

use super::super::{n, s, ToolDef};
use crate::schema::{Access, ErrorCode, ToolOutcome};

pub(crate) fn handles(name: &str) -> bool {
    matches!(name, "physis.relate_query")
}

/// The catalogue entry. `max_rows` is declared because a graph query that
/// silently truncates is the failure mode this surface exists to avoid.
pub fn definitions() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "physis.relate_query",
        description: "run one read-only Cypher statement against the exported world projection (`physis export-relate --serve`). Answers with columns, rows, the engine's stats and the projection manifest (path, exported-at seq, node/edge counts). When the world has advanced past the export the answer says `stale_by_seqs` — re-export to refresh; this never auto-refreshes. The projection is not canonical: the world model is.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "query":{"type":"string"},
            "max_rows":{"type":"integer","minimum":1,"maximum":1000,"default":100}},
            "required":["query"],"additionalProperties":false}),
        area: "relate",
    }]
}

/// The projection an answer came from, as JSON.
///
/// The manifest is the exporter's own report, carried verbatim; `path` is
/// added so the answer names the file the rows were read from. A missing
/// sidecar is stated as missing — the rows are still real, their provenance
/// is simply not recorded.
fn projection_json(store: &std::path::Path, manifest: Option<Value>) -> Value {
    let path = store.display().to_string();
    match manifest {
        Some(mut manifest) => {
            if let Some(obj) = manifest.as_object_mut() {
                obj.insert("path".into(), json!(path));
            }
            manifest
        }
        None => json!({
            "path": path,
            "exported_at_seq": Value::Null,
            "note": "export.json sidecar missing — provenance unknown",
        }),
    }
}

/// `relate_store` is `physis serve --relate-store <path>`: an explicit
/// projection file. `None` keeps the default `<store>/relate/world.rl`.
pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    _root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
    relate_store: Option<&std::path::Path>,
) -> ToolOutcome {
    match name {
        "physis.relate_query" => {
            let cypher = s(args, "query");
            if cypher.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "query is required".to_string(),
                    Some("pass one Cypher statement, e.g. MATCH (n:FILE) RETURN n.name LIMIT 5"),
                );
            }
            let max_rows = n(args, "max_rows", 100);
            // The configured store wins over the default home, and the
            // sidecar is read beside whichever file answers: `stale_by_seqs`
            // must describe the export actually served. A missing store is a
            // refusal, never a fallback to the default and never an empty
            // result.
            let (dir, store) = match relate_store {
                Some(path) => {
                    let dir = match path.parent() {
                        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                        _ => std::path::PathBuf::from("."),
                    };
                    (dir, path.to_path_buf())
                }
                None => {
                    let dir = rt.paths.root.join("relate");
                    let store = dir.join("world.rl");
                    (dir, store)
                }
            };
            // The served world's high-water seq — the same quantity the
            // exporter stamped into the sidecar. Observation *counts* are not
            // seqs (a pruned log makes them differ), so staleness subtracts
            // like for like.
            let world_seq = rt.snap.observations.last().map(|o| o.seq).unwrap_or(0);
            match crate::relate::query(&store, &cypher, max_rows) {
                Ok(answer) => {
                    let manifest = crate::relate::load_manifest(&dir);
                    let exported_at = manifest
                        .as_ref()
                        .and_then(|m| m.get("exported_at_seq"))
                        .and_then(|v| v.as_u64());
                    // Unknown is not zero: without an export stamp staleness
                    // cannot be computed, so it is reported as null.
                    let stale_by_seqs = exported_at.map(|at| world_seq.saturating_sub(at));
                    let rows = answer.rows.len();
                    let projection = projection_json(&store, manifest);
                    let text = format!(
                        "{rows} row(s) · {} column(s){} · relate projection at {} exported at seq {} (world now {}){}",
                        answer.columns.len(),
                        if answer.truncated { " (truncated)" } else { "" },
                        store.display(),
                        exported_at
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "unknown".into()),
                        world_seq,
                        match stale_by_seqs {
                            Some(0) => String::new(),
                            Some(n) => format!(" · stale by {n} seqs — re-export to refresh"),
                            None => " · staleness unknown (no exported_at_seq)".into(),
                        }
                    );
                    ToolOutcome::ok(
                        json!({
                            "columns": answer.columns,
                            "rows": answer.rows,
                            "truncated": answer.truncated,
                            "stats": {
                                "rows_returned": rows,
                                "effect": answer.effect,
                            },
                            "projection": projection,
                            "stale_by_seqs": stale_by_seqs,
                        }),
                        text,
                    )
                }
                Err(crate::relate::RelateError::NotExported { path }) => ToolOutcome::err_code(
                    ErrorCode::Refused,
                    format!(
                        "no relate projection at {path}; run `physis export-relate --serve` first"
                    ),
                    Some("export the projection, then ask again — the graph is never auto-built"),
                ),
                // The engine's own message passes through; the class says the
                // statement was refused, and a fix is a different statement.
                Err(crate::relate::RelateError::Engine(e)) => ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("relate engine refused the query: {e}"),
                    Some("the engine's message names the problem; check labels and property names"),
                ),
            }
        }
        _ => ToolOutcome::err(format!("unhandled relate tool: {name}")),
    }
}
