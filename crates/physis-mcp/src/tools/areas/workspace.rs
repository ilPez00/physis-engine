//! Self-description: capabilities, health, modules, configuration, and conventions.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use std::path::PathBuf;

use physis_config::env::Env;
use physis_registry::ModuleStatus;
use serde_json::json;
use serde_json::Value;

use super::super::{
    areas, n, read_confined, rel_of, rows_to_values, rows_tool, rows_tool_strings, s, tool_json,
    tools, tools_in_area, tools_with_mode,
};
use crate::schema::ToolOutcome;

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.inspect" => {
            let a = rt.architecture();
            let structured = serde_json::to_value(&a).unwrap_or_default();
            let text = format!(
                "packages {} modules {} symbols {} tests {} entities {} relations {}",
                a.packages.len(),
                a.modules,
                a.symbols,
                a.tests,
                a.entities,
                a.relations
            );
            ToolOutcome::ok(structured, text)
        }

        "physis.capabilities" => {
            let a = rt.architecture();
            let adapters: Vec<Value> = physis_registry::available_adapters()
                .into_iter()
                .map(|(id, bin, ok, caps)| {
                    json!({
                    "id": id, "bin": bin, "available": ok, "capabilities": caps})
                })
                .collect();
            let structured = json!({
                "protocol": crate::protocol::PROTOCOL_VERSION,
                "workspace": {"root": root.display().to_string(),
                    "observations": rt.snap.observations.len(),
                    "entities": rt.snap.entities.len(), "relations": rt.snap.edges.len(),
                    "revision": rt.snap.revision},
                "architecture": {"packages": a.packages.len(), "modules": a.modules,
                    "symbols": a.symbols, "tests": a.tests},
                "tools": tools().iter().map(|t| json!({"name": t.name, "access": t.access.as_str()}))
                    .collect::<Vec<_>>(),
                "adapters": adapters,
                // What the host can *verify*, as opposed to what it can call.
                // Two verbs in the workspace check a declared postcondition:
                // `physis act verify` (op + predicates, sandboxed before
                // commit) and `physis act check` (predicates only, report-only,
                // for a process's world effect). These are the operations the
                // first covers and the predicate shapes both check. A tool in
                // the list above that is absent here is checkable only by
                // trying it — the measurement is
                // research/loops/results/2026-12-02-self-description-measure/.
                "action": {
                    "ops": physis_act::capabilities(),
                    "predicate_shapes": physis_act::verifier::Predicate::shapes(),
                },
            });
            ToolOutcome::ok(
                structured.clone(),
                format!(
                    "physis mcp {} — {} tools, {} observations, {} entities",
                    crate::protocol::PROTOCOL_VERSION,
                    tools().len(),
                    rt.snap.observations.len(),
                    rt.snap.entities.len()
                ),
            )
        }

        "physis.health" => crate::health::health_report(rt, root),

        "physis.control.status" => {
            let tail = args.get("tail").and_then(|v| v.as_u64()).unwrap_or(12) as usize;
            let status = physis_control::build_status(root, tail);
            let structured = serde_json::to_value(&status).unwrap_or_default();
            let blocked = if status.blockers.is_empty() {
                "none".to_string()
            } else {
                status.blockers.join(", ")
            };
            let text = format!(
                "queue {} · {} PASS · {} FAIL · {} UNVERIFIABLE · blocked {}",
                status.queue.total,
                status.verdicts.pass,
                status.verdicts.fail,
                status.verdicts.unverifiable,
                blocked
            );
            ToolOutcome::ok(structured, text)
        }

        "physis.control.fleet" => {
            let fleet = physis_control::build_fleet(root);
            let structured = serde_json::to_value(&fleet).unwrap_or_default();
            ToolOutcome::ok(structured, format!("{} card(s)", fleet.rows.len()))
        }

        "physis.control.lab" => {
            let tail = args.get("tail").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let lab = physis_control::lab::read_lab(root, tail);
            let structured = serde_json::to_value(&lab).unwrap_or_default();
            ToolOutcome::ok(
                structured,
                format!(
                    "{} finding(s): {} pass · {} fail",
                    lab.findings_total, lab.findings_pass, lab.findings_fail
                ),
            )
        }

        "physis.control.brief" => {
            let brief = physis_control::brief::build(root, "aoe");
            let text = format!(
                "queue {} · {} pass · {} fail · {} unverifiable · next: {}",
                brief.status.queue.total,
                brief.status.verdicts.pass,
                brief.status.verdicts.fail,
                brief.status.verdicts.unverifiable,
                brief.next
            );
            ToolOutcome::ok(serde_json::to_value(&brief).unwrap_or_default(), text)
        }

        "physis.control.cues" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let cues = if let Some(needle) = args.get("failure").and_then(|v| v.as_str()) {
                physis_control::cues::failure(root, needle, limit)
            } else if let Some(file) = args.get("file").and_then(|v| v.as_str()) {
                physis_control::cues::path(root, file, limit)
            } else if args
                .get("release")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                physis_control::cues::release(root, limit)
            } else {
                physis_control::cues::resume(root, limit)
            };
            let text = cues
                .iter()
                .map(|cue| format!("[{}] {}: {}", cue.kind, cue.id, cue.text))
                .collect::<Vec<_>>()
                .join("\n");
            ToolOutcome::ok(serde_json::to_value(&cues).unwrap_or_default(), text)
        }

        "physis.control.explain" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.trim().is_empty() {
                return ToolOutcome::err("id is required: the card to explain");
            }
            let ex = match args.get("against").and_then(|v| v.as_str()) {
                Some(receipt) if !receipt.trim().is_empty() => {
                    physis_control::explain::explain_against(
                        root,
                        id,
                        std::path::Path::new(receipt.trim()),
                    )
                }
                _ => physis_control::explain::explain(root, id),
            };
            let text = format!(
                "{} · queue {} · verdict {}{} · next: {}",
                ex.id,
                ex.queue_status.as_deref().unwrap_or("(none)"),
                ex.verdict,
                ex.why
                    .as_deref()
                    .map(|why| format!(" — {why}"))
                    .unwrap_or_default(),
                ex.next
            );
            ToolOutcome::ok(serde_json::to_value(&ex).unwrap_or_default(), text)
        }

        "physis.control.check" => {
            let status = physis_control::build_status(root, 8);
            let lab = physis_control::lab::read_lab(root, 0);
            let aoe = physis_control::aoe::read_aoe_sessions(std::path::Path::new("aoe"));
            let aos = physis_control::aos::read_aos(&physis_control::aos::default_root(
                &physis_config::env::system(),
            ));
            let structured = json!({
                "root": root.display().to_string(),
                "queue_total": status.queue.total,
                "verdicts": status.verdicts,
                "blockers": status.blockers.len(),
                "events": status.events.len(),
                "lab_findings": lab.findings_total,
                "lab_pass": lab.findings_pass,
                "lab_fail": lab.findings_fail,
                "aoe_installed": aoe.installed,
                "aoe_error": aoe.error,
                "aoe_sessions": aoe.sessions.len(),
                "aos_available": aos.available,
                "aos_goals": aos.goals.len(),
            });
            ToolOutcome::ok(
                structured,
                format!(
                    "queue {} · lab {} ({} pass / {} fail) · aoe {} · aos {}",
                    status.queue.total,
                    lab.findings_total,
                    lab.findings_pass,
                    lab.findings_fail,
                    if aoe.installed { "ok" } else { "absent" },
                    if aos.available { "ok" } else { "absent" },
                ),
            )
        }

        "physis.usage" => crate::ledger::usage_outcome(None, root),

        "physis.modules" => {
            let r = physis_agent::modules(rt);
            rows_tool_strings(json!({"modules": r.items}), r.items)
        }

        "physis.invariants" => {
            let reports = physis_agent::invariants(rt);
            let structured = serde_json::to_value(&reports).unwrap_or_default();
            let text = reports
                .iter()
                .map(|r| format!("{} {:?}", r.id, r.status))
                .collect::<Vec<_>>()
                .join("\n");
            ToolOutcome::ok(structured, text)
        }

        "physis.observe" => {
            // The one asymmetry this surface had: it could read a world and write
            // objects into it, but not scan a tree into one. `Runtime::observe` is
            // the same call the CLI makes, including the re-observe.
            //
            // Session-root policy: the configured root is immutable. An omitted
            // path, `.` and a canonical-equivalent of the root are accepted; any
            // other target (escape or unsupported descendant re-rooting) is
            // refused explicitly rather than silently re-rooting the session's
            // canonical ids and store.
            let target = {
                let p = s(args, "path");
                if p.is_empty() || p == "." {
                    root.to_path_buf()
                } else {
                    let joined = root.join(&p);
                    match (
                        std::fs::canonicalize(&joined),
                        std::fs::canonicalize(root),
                    ) {
                        (Ok(c), Ok(rc)) if c == rc => root.to_path_buf(),
                        _ => {
                            return ToolOutcome::err(format!(
                                "session root is immutable; refusing to observe {p}: only the configured root is a valid scan target"
                            ))
                        }
                    }
                }
            };
            // `max_files` is honored, not echoed: a non-positive or
            // non-representable cap is an argument error, never a silent
            // default. The default itself is DiscoverConfig's.
            let mut cfg = physis_discover::DiscoverConfig::default();
            let applied_cap;
            match args["max_files"].as_u64() {
                Some(0) => {
                    return ToolOutcome::err(
                        "max_files must be a positive integer (0 would observe nothing; omit it for the default cap)",
                    )
                }
                Some(v) => match usize::try_from(v) {
                    Ok(cap) => {
                        cfg.max_files = cap;
                        applied_cap = cap;
                    }
                    Err(_) => {
                        return ToolOutcome::err(format!(
                            "max_files {v} does not fit this platform's usize"
                        ))
                    }
                },
                None => applied_cap = cfg.max_files,
            }
            let (next_rt, found) = match physis_runtime::Runtime::observe(&target, &cfg) {
                Ok(pair) => pair,
                Err(e) => return ToolOutcome::err(format!("observe failed: {e}")),
            };
            // Refresh the session's world: without this the append-only log
            // gained observations but every later call in this process answered
            // from the stale snapshot.
            *rt = next_rt;
            let structured = json!({
                "path": target.display().to_string(),
                "files": found.files,
                "dirs": found.dirs,
                "observations": found.observations.len(),
                "truncated": found.truncated,
                "max_files": applied_cap,
            });
            let text = format!(
                "observed {} files, {} dirs, {} observations (truncated: {})",
                found.files,
                found.dirs,
                found.observations.len(),
                found.truncated
            );
            ToolOutcome::ok(structured, text)
        }

        "physis.config.set" => {
            let key = s(args, "key");
            let value = n(args, "value", 0);
            let cfg_path = physis_config::RuntimeConfig::path_for(root);
            let mut cfg = physis_config::RuntimeConfig::load(Some(&cfg_path));
            if let Err(e) = cfg.set(&key, &value.to_string()) {
                return ToolOutcome::err(e);
            }
            let baseline = physis_config::RuntimeConfig::default();
            match cfg.save_dirty(&cfg_path, &baseline) {
                Ok(changed) if changed.is_empty() => ToolOutcome::ok(
                    json!({"key":key,"value":value,"saved":false,"note":"value matched default; no write"}),
                    "unchanged (matches default)".into(),
                ),
                Ok(changed) => ToolOutcome::ok(
                    json!({"key":key,"value":value,"saved":true,"persisted_keys":changed}),
                    format!("{key} set to {value}"),
                ),
                Err(e) => ToolOutcome::err(format!("config save failed: {e}")),
            }
        }

        "physis.tools.list" => {
            let live: std::collections::HashSet<String> =
                tools().into_iter().map(|t| t.name.to_string()).collect();
            let modules: Vec<Value> = rt
                .registry()
                .modules()
                .map(|m| {
                    let tool_count = m
                        .actions
                        .iter()
                        .filter(|a| live.contains(&format!("physis.{}.{}", m.id, a)))
                        .count();
                    json!({
                        "id": m.id,
                        "name": m.name,
                        "category": m.category,
                        "status": match m.status {
                        ModuleStatus::Available => "available",
                        ModuleStatus::Experimental => "experimental",
                        ModuleStatus::Legacy => "legacy",
                        ModuleStatus::Disabled => "disabled",
                        ModuleStatus::Degraded => "degraded",
                        ModuleStatus::Blocked => "blocked",
                        ModuleStatus::Research => "research",
                        ModuleStatus::UnknownAndIgnored => "unknown",
                    },
                        "capabilities": m.capabilities,
                        "lenses": m.lenses,
                        "actions": m.actions,
                        "object_kinds": m.object_kinds,
                        "live_mcp_tools": tool_count,
                        "quarry": m.quarry,
                        "commit": m.commit,
                    })
                })
                .collect();
            let display = modules
                .iter()
                .map(|m| {
                    format!(
                        "{} [{}] {} ({} caps, {} actions)",
                        m["id"].as_str().unwrap_or("?"),
                        m["status"].as_str().unwrap_or("?"),
                        m["name"].as_str().unwrap_or("?"),
                        m["capabilities"].as_array().map(|a| a.len()).unwrap_or(0),
                        m["actions"].as_array().map(|a| a.len()).unwrap_or(0)
                    )
                })
                .collect();
            rows_tool(
                json!({"live_tools": live.len(),
                "note":"capabilities/lenses/actions from registry (read-only surface); mutations not exposed via actions list"}),
                modules,
                display,
            )
        }

        "physis.describe" => {
            let name = s(args, "name");
            let area = s(args, "area");
            if !name.is_empty() {
                let Some(t) = tools().into_iter().find(|t| t.name == name) else {
                    return ToolOutcome::err(format!(
                        "no tool {name}; call physis.describe with no arguments to list the areas"
                    ));
                };
                return ToolOutcome::ok(
                    tool_json(&t),
                    format!("{} [{}] — {}", t.name, t.area, t.description),
                );
            }
            if !area.is_empty() {
                let in_area = tools_in_area(&area);
                if in_area.is_empty() {
                    return ToolOutcome::err(format!(
                        "no area {area}; known areas: {}",
                        areas().join(", ")
                    ));
                }
                let display = in_area
                    .iter()
                    .map(|t| format!("{} [{}] {}", t.name, t.access.as_str(), t.description))
                    .collect::<Vec<_>>();
                return rows_tool(
                    json!({"area": area, "surface": format!("area:{area}")}),
                    in_area.iter().map(tool_json).collect(),
                    display,
                );
            }
            // No args: the area index, with counts, so an agent can pick one.
            let all = tools();
            let rows: Vec<Value> = areas()
                .into_iter()
                .map(|a| {
                    let in_area = all.iter().filter(|t| t.area == a).count();
                    json!({"area": a, "tools": in_area, "surface": format!("area:{a}")})
                })
                .collect();
            let display = rows
                .iter()
                .map(|r| {
                    format!(
                        "{} — {} tools (PHYSIS_MCP_SURFACE=area:{})",
                        r["area"].as_str().unwrap_or(""),
                        r["tools"].as_u64().unwrap_or(0),
                        r["area"].as_str().unwrap_or("")
                    )
                })
                .collect();
            rows_tool(
                json!({"total_tools": all.len(),
                    "note": "page in one area with physis.describe {area}, or set PHYSIS_MCP_SURFACE=area:<name>"}),
                rows,
                display,
            )
        }

        "physis.conventions" => {
            let name = s(args, "name");
            let max_bytes = n(args, "max_bytes", 8192);
            let mut files: Vec<(String, PathBuf)> = vec![
                ("AGENTS.md".into(), root.join("AGENTS.md")),
                ("justfile".into(), root.join("justfile")),
                ("CLAUDE.md".into(), root.join("CLAUDE.md")),
                (".mcp.json".into(), root.join(".mcp.json")),
                ("CONTRIBUTING.md".into(), root.join("CONTRIBUTING.md")),
                (
                    ".physis-capabilities".into(),
                    root.join(".physis-capabilities"),
                ),
            ];
            files.push((
                ".physis/config.json".into(),
                physis_config::RuntimeConfig::path_for(root),
            ));
            if !name.is_empty() {
                files.retain(|(n, _)| n == &name);
                if files.is_empty() {
                    return ToolOutcome::err(format!("no convention file named {name}"));
                }
            }
            let mut out: Vec<Value> = Vec::new();
            let mut display: Vec<String> = Vec::new();
            for (label, path) in files {
                let rel = rel_of(root, &path);
                let Ok((p, bytes, truncated)) = read_confined(root, &rel, max_bytes) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&bytes).into_owned();
                out.push(json!({
                    "name": label,
                    "path": p.strip_prefix(root).unwrap_or(&p).display().to_string(),
                    "bytes": bytes.len(),
                    "truncated": truncated,
                    "content": text,
                }));
                display.push(format!(
                    "{} ({}{} bytes)",
                    label,
                    bytes.len(),
                    if truncated { "+" } else { "" }
                ));
            }
            if out.is_empty() {
                return ToolOutcome::err(
                    "no convention files discovered at the workspace root (AGENTS.md, justfile, CLAUDE.md, .mcp.json)",
                );
            }
            rows_tool(
                json!({"note": "convention files as they exist on disk; not certified as authoritative"}),
                out,
                display,
            )
        }

        "physis.diagnose" => {
            let output = s(args, "output");
            if output.trim().is_empty() {
                return ToolOutcome::err("output is required (raw compiler or test output)");
            }
            let diags = crate::diagnose::parse(&output, root);
            let count = diags.len();
            let display = diags
                .iter()
                .map(|d| {
                    format!(
                        "{}:{}:{}: {} [{}]",
                        d.file.as_deref().unwrap_or("?"),
                        d.line.unwrap_or(0),
                        d.column.unwrap_or(0),
                        d.message,
                        d.code.as_deref().unwrap_or("-")
                    )
                })
                .collect::<Vec<_>>();
            let by_severity = diags.iter().fold(
                std::collections::BTreeMap::new(),
                |mut m: std::collections::BTreeMap<String, usize>, d| {
                    *m.entry(d.severity.clone()).or_insert(0) += 1;
                    m
                },
            );
            let mut o = rows_tool(
                json!({"severity_counts": by_severity,
                    "note": "parsed from supplied output; a parse miss is reported, never silently dropped"}),
                rows_to_values(&diags),
                display,
            );
            o.structured["diagnostics"] = o.structured["rows"].clone();
            o.structured["count"] = json!(count);
            o
        }

        "physis.guide" => {
            // The routing table is the actual token-saving mechanism: it tells
            // the model which tool to reach for, so it does not spend a
            // round-trip choosing between a native tool and a physis one that
            // does the same thing.
            let task = s(args, "task");
            let surface = physis_config::env::system().get_or("PHYSIS_MCP_SURFACE", "");
            let active = tools_with_mode(&surface);
            let active_names: Vec<&str> = active.iter().map(|t| t.name).collect();
            let rows: Vec<Value> = vec![
                json!({"need":"read a file / list a directory","use":"the client's own read_file / read_directory",
                      "physis_tool": Value::Null,
                      "why":"MEASURED: on copy-structure tasks physis cost more tokens than grep+read and was no better (research/copystruct). Reading is not what physis is for."}),
                json!({"need":"find text matching a pattern","use":"the client's own grep / glob",
                      "physis_tool": Value::Null,
                      "why":"ripgrep-backed and faster; physis search is not a text matcher"}),
                json!({"need":"turn a name into a canonical id","use":"physis.search",
                      "physis_tool":"physis.search",
                      "why":"returns `symbol:path::name` / `file:path` — the handle every graph tool needs; grep returns text and cannot mint it"}),
                json!({"need":"understand a whole subsystem in one call","use":"physis.explore",
                      "physis_tool":"physis.explore",
                      "why":"one bounded packet: retrieval + sources + flow + impact + receipts"}),
                json!({"need":"who calls / imports this","use":"physis.object.relations",
                      "physis_tool":"physis.object.relations",
                      "why":"structural CALLS/IMPORTS edges, not text matches"}),
                json!({"need":"blast radius of a change; which tests guard it","use":"physis.delta.affected",
                      "physis_tool":"physis.delta.affected",
                      "why":"returns certain callers (paged: page {total, returned, truncated, next_offset}) + labelled MAY_CALL candidates + related_tests + invariants_at_risk from the CALLS graph. LIMIT (measured, research/impact): same-file, cross-file, imported, inherent-impl and uniquely-resolvable trait calls resolve; absent rather than guessed: receivers needing data-flow analysis (field-access chains, match bindings, generic instantiation), macros, `dyn` dispatch, and a trait method with several impls"}),
                json!({"need":"what changed since X","use":"physis.changes",
                      "physis_tool":"physis.changes",
                      "why":"observation-log delta with a resumable cursor"}),
                json!({"need":"project conventions, gates, commands","use":"physis.conventions",
                      "physis_tool":"physis.conventions",
                      "why":"AGENTS.md / justfile discovered, not guessed"}),
                json!({"need":"explain a compile or test failure","use":"physis.diagnose",
                      "physis_tool":"physis.diagnose",
                      "why":"raw output -> structured diagnostics mapped to graph objects"}),
                json!({"need":"choose between options from prior experience","use":"physis.decide",
                      "physis_tool":"physis.decide",
                      "why":"deterministic selection over recorded transitions; no model"}),
                json!({"need":"reach a capability not on this surface","use":"physis.describe",
                      "physis_tool":"physis.describe",
                      "why":"page in one area instead of loading the whole catalogue"}),
            ];
            let display = rows
                .iter()
                .map(|r| {
                    format!(
                        "{:<42} -> {}",
                        r["need"].as_str().unwrap_or(""),
                        r["use"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>();
            let mut o = rows_tool(
                json!({
                    "task": task,
                    "surface": if surface.is_empty() { "full".into() } else { surface.clone() },
                    "active_tools": active_names.len(),
                    "note": "physis earns its cost on ids, structure, impact and memory — not on reading text",
                }),
                rows,
                display,
            );
            if !task.trim().is_empty() {
                o.structured["asked"] = json!(task);
            }
            o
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
        "physis.observe"
            | "physis.capabilities"
            | "physis.config.set"
            | "physis.conventions"
            | "physis.describe"
            | "physis.diagnose"
            | "physis.guide"
            | "physis.health"
            | "physis.usage"
            | "physis.inspect"
            | "physis.invariants"
            | "physis.modules"
            | "physis.control.status"
            | "physis.control.fleet"
            | "physis.control.lab"
            | "physis.control.brief"
            | "physis.control.check"
            | "physis.control.cues"
            | "physis.control.explain"
            | "physis.tools.list"
    )
}
