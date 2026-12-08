//! Notebook read surface: reopen a saved investigation in any agent host.
//!
//! Read-only map over the notebook store (physis-notebook). A pin is reported
//! against the live snapshot with an explicit state (CURRENT / CHANGED /
//! MISSING / UNKNOWN); a saved `observed` baseline is reported but never
//! trusted by itself. Arguments and ids are validated in the notebook crate's
//! own terms, and notebook files are strictly read: a missing file, a corrupt
//! file, a malformed id and a mismatched internal id each fail distinctly
//! instead of silently loading an empty default.

use crate::schema::{Access, ErrorCode, ToolOutcome};
use crate::tools::{n, paginate, rows_tool, s, ToolDef};
use physis_notebook::{validate, validate_id, Notebook};
use physis_runtime::Runtime;
use serde_json::{json, Value};

const MAX_BUDGET: usize = 8000;
const DEFAULT_BUDGET: usize = 1600;
const MAX_BYTES_PER_FILE: usize = 200_000;

/// Fingerprint of an entity in the current snapshot: kind, last evidence
/// sequence, label. For `symbol:`/`test:` ids the owning file's last evidence
/// is included, because a definition's evidence may stay unchanged when only
/// the body changes.
fn ref_fingerprint(rt: &Runtime, id: &str) -> Option<String> {
    rt.snap.entities.get(id).map(|e| {
        let last = e.evidence.iter().max().copied().unwrap_or(0);
        let mut fingerprint = format!("{}:{}:{}", e.kind, last, e.label);
        if let Some(path) = id
            .strip_prefix("symbol:")
            .or_else(|| id.strip_prefix("test:"))
            .and_then(|key| key.split_once("::").map(|(path, _)| path))
        {
            if let Some(file) = rt.snap.entities.get(&format!("file:{path}")) {
                let seq = file.evidence.iter().max().copied().unwrap_or(0);
                fingerprint.push_str(&format!(";file:{path}:{seq}"));
            }
        }
        fingerprint
    })
}

fn ref_state(rt: &Runtime, observed: Option<&str>, id: &str) -> &'static str {
    match (ref_fingerprint(rt, id), observed) {
        (None, _) => "MISSING",
        (Some(_), None) => "UNKNOWN",
        (Some(cur), Some(base)) => {
            if cur == base {
                "CURRENT"
            } else {
                "CHANGED"
            }
        }
    }
}

pub fn definitions() -> Vec<ToolDef> {
    let list = ToolDef {
        name: "physis.notebook.list",
        description: "list saved notebooks as (id, cell count, updated_at), bounded and paginated. Strict reads only: corrupt or mismatched-id notebook files are listed with their status, never silently treated as empty.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "offset":{"type":"integer","minimum":0},
            "limit":{"type":"integer","minimum":1,"maximum":200}},
            "required":[],"additionalProperties":false}),
        area: "notebook",
    };
    let resume = ToolDef {
        name: "physis.notebook.resume",
        description: "reopen one notebook: per-cell state (CURRENT/CHANGED/MISSING/UNKNOWN), goal, notes and bounded source bodies. A saved baseline is reported but never trusted on its own; freshness is always judged against the live snapshot. budget bounds assembled content (heuristic tokens, 0 = cells without bodies).",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "budget":{"type":"integer","minimum":0,"maximum":MAX_BUDGET}},
            "required":[],"additionalProperties":false}),
        area: "notebook",
    };
    vec![list, resume]
}

pub fn handles(name: &str) -> bool {
    matches!(name, "physis.notebook.list" | "physis.notebook.resume")
}

/// Strict load: `Ok(None)` for missing, `Err(message)` for corrupt/mismatched
/// ids, `Ok(Some(..))` for a valid notebook. No silent default.
fn strict_load(root: &std::path::Path, id: &str) -> Result<Option<Notebook>, String> {
    let tid = validate_id(id).map_err(|e| e.to_string())?;
    let path = physis_notebook::notebook_path(root, &tid);
    if !path.exists() {
        return Ok(None);
    }
    let resolved = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve notebook {tid}: {e}"))?;
    let root_resolved = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if !resolved.starts_with(&root_resolved) {
        return Err(format!("notebook {tid} escapes the workspace root"));
    }
    let txt = std::fs::read_to_string(&resolved)
        .map_err(|e| format!("cannot read notebook {tid}: {e}"))?;
    let nb: Notebook =
        serde_json::from_str(&txt).map_err(|e| format!("corrupt notebook {tid}: {e}"))?;
    let stored = validate_id(&nb.id).map_err(|e| format!("corrupt notebook {tid}: {e}"))?;
    if stored != tid {
        return Err(format!(
            "notebook file {tid} contains a mismatched id {stored}",
        ));
    }
    validate(&nb).map_err(|es| format!("invalid notebook {tid}: {}", es.join("; ")))?;
    Ok(Some(nb))
}

/// Relative file path a cell id can point at, if any. `file:X` -> X;
/// `symbol:P::N` / `test:P::N` -> the owning file P. Opaque handles
/// resolve through the snapshot side map first.
fn target_rel(snap: &physis_query::Snapshot, id: &str) -> Option<String> {
    if let Some(rel) = snap.opaque_path_of(id) {
        return Some(rel.to_string());
    }
    if let Some(rel) = id.strip_prefix("file:") {
        return Some(rel.to_string());
    }
    id.strip_prefix("symbol:")
        .or_else(|| id.strip_prefix("test:"))
        .and_then(|key| key.split_once("::").map(|(path, _)| path.to_string()))
}

pub(crate) fn dispatch(
    rt: &mut Runtime,
    root: &std::path::Path,
    name: &str,
    args: &Value,
) -> ToolOutcome {
    match name {
        "physis.notebook.list" => list(root, args),
        "physis.notebook.resume" => resume(rt, root, args),
        _ => unreachable!("dispatch called without handles()"),
    }
}

fn list(root: &std::path::Path, args: &Value) -> ToolOutcome {
    let offset = n(args, "offset", 0);
    let limit = n(args, "limit", 20).min(200);
    let dir = physis_store::StorePaths::for_tree(root).notebooks_dir();
    let mut all: Vec<(String, usize, Option<String>, Option<String>)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Some(file) = e.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            if !file.ends_with(".json") {
                continue;
            }
            let id = file.trim_end_matches(".json");
            match strict_load(root, id) {
                Ok(Some(nb)) => all.push((id.to_string(), nb.cells.len(), nb.updated_at, None)),
                Ok(None) => all.push((id.to_string(), 0, None, None)),
                Err(msg) => all.push((id.to_string(), 0, None, Some(msg))),
            }
        }
    }
    let (page, meta) = paginate(
        all.into_iter()
            .map(|(id, cells, updated_at, corrupt)| {
                let mut row = json!({"id": id, "cells": cells});
                if let Some(u) = updated_at {
                    row["updated_at"] = json!(u);
                }
                if let Some(m) = corrupt {
                    row["corrupt"] = json!(m);
                }
                row
            })
            .collect(),
        offset,
        limit,
    );
    let display: Vec<String> = page
        .iter()
        .map(|r| {
            let id = r["id"].as_str().unwrap_or("");
            let cells = r["cells"].as_u64().unwrap_or(0);
            let at = r["updated_at"].as_str().unwrap_or("-");
            match r.get("corrupt") {
                Some(m) => format!("{id} — CORRUPT: {m}"),
                None => format!("{id} — {cells} cells, updated {at}"),
            }
        })
        .collect();
    rows_tool(json!({"meta": meta}), page, display)
}

fn resume(rt: &Runtime, root: &std::path::Path, args: &Value) -> ToolOutcome {
    let id = if args
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("default")
        .trim()
        .is_empty()
    {
        "default".to_string()
    } else {
        s(args, "id")
    };
    let budget = n(args, "budget", DEFAULT_BUDGET).min(MAX_BUDGET);
    let nb = match strict_load(root, &id) {
        Ok(Some(nb)) => nb,
        Ok(None) => {
            return ToolOutcome::err_code(
                ErrorCode::NotFound,
                format!("notebook not found: {id}"),
                Some("call physis.notebook.list to see saved notebooks"),
            );
        }
        Err(m) => {
            return ToolOutcome::err_code(
                ErrorCode::InvalidNotebook,
                m,
                Some("call physis.notebook.list to see which cells are usable"),
            );
        }
    };
    let mut rows: Vec<Value> = Vec::new();
    let mut used = 0usize;
    let mut omitted = 0usize;
    for (i, cell) in nb.cells.iter().enumerate() {
        use physis_notebook::Cell;
        let mut row = json!({"index": i});
        let mut body_text = String::new();
        match cell {
            Cell::Note { text, .. } => {
                row["kind"] = json!("note");
                body_text = text.clone();
            }
            Cell::Ask {
                question,
                cite,
                answer,
                model_reply,
            } => {
                row["kind"] = json!("ask");
                row["question"] = json!(question);
                if !cite.is_empty() {
                    row["cite"] = json!(cite);
                }
                row["answer"] = json!(answer);
                if let Some(m) = model_reply {
                    row["model_reply"] = json!(m);
                }
                body_text = answer.clone();
            }
            Cell::Step { program, note } => {
                row["kind"] = json!("step");
                row["program"] = json!(program);
                if let Some(n) = note {
                    row["note"] = json!(n);
                }
                body_text = program.clone();
            }
            Cell::Goal {
                text,
                target,
                scope,
            } => {
                row["kind"] = json!("goal");
                if let Some(t) = target {
                    row["target"] = json!(t);
                }
                if let Some(sc) = scope {
                    row["scope"] = json!(sc);
                }
                body_text = text.clone();
            }
            Cell::Ref { id, note, observed } => {
                row["kind"] = json!("ref");
                row["id"] = json!(id);
                row["state"] = json!(ref_state(rt, observed.as_deref(), id));
                row["baseline"] = json!(observed.is_some());
                if let Some(note_text) = note {
                    row["note"] = json!(note_text);
                }
                if let Some(rel) = target_rel(&rt.snap, id) {
                    if let Ok((_, bytes, truncated)) =
                        crate::tools::read_confined(root, &rel, MAX_BYTES_PER_FILE)
                    {
                        body_text = String::from_utf8_lossy(&bytes).into_owned();
                        if truncated {
                            row["truncated"] = json!(true);
                        }
                    }
                }
            }
        }
        let tokens = physis_query::budget::count_tokens(&body_text);
        if used + tokens <= budget {
            if !body_text.is_empty() {
                row["body"] = json!(body_text);
                row["tokens"] = json!(tokens);
                used += tokens;
            }
        } else {
            omitted += 1;
            row["body_omitted"] = json!(true);
        }
        rows.push(row);
    }
    let structured = json!({
        "id": nb.id,
        "updated_at": nb.updated_at,
        "revision": rt.snap.revision,
        "budget": budget,
        "tokens_used": used,
        "cells_omitted": omitted,
        "rows": rows,
        "count": rows.len(),
    });
    let display: Vec<String> = rows
        .iter()
        .map(|r| {
            let kind = r["kind"].as_str().unwrap_or("");
            match r.get("state").map(|v| v.as_str().unwrap_or("")) {
                Some(state) => {
                    let baseline = r.get("baseline").and_then(|b| b.as_bool()).unwrap_or(false);
                    let id = r["id"].as_str().unwrap_or("");
                    format!(
                        "#{} {kind} {id} [{state}{}]",
                        r["index"].as_u64().unwrap_or(0),
                        if baseline { ", baseline" } else { "" }
                    )
                }
                None => format!(
                    "#{} {kind} ({} chars)",
                    r["index"].as_u64().unwrap_or(0),
                    r["body"].as_str().map(|b| b.chars().count()).unwrap_or(0)
                ),
            }
        })
        .collect();
    ToolOutcome::ok(structured, display.join("\n"))
}
