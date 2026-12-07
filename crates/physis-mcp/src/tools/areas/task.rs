//! Worktree tasks and their verification reports.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;

use super::super::{rows_tool, s};
use crate::schema::ToolOutcome;

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // Traces and recorded failures are the same area (they are what a task
    // leaves behind), but they only read, so they take the runtime by shared
    // reference rather than through the mutating entry point below.
    if handles_trace_and_fixture(name) {
        return trace_and_fixture(rt, root, name, args);
    }
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.task.list" => {
            let wt = root.join("worktrees");
            let mut rows = Vec::new();
            if wt.exists() {
                if let Ok(entries) = wt.read_dir() {
                    for e in entries.filter_map(|x| x.ok()) {
                        let p = e.path().join("task.json");
                        if p.exists() {
                            if let Ok(t) = serde_json::from_str::<physis_task::Task>(
                                &std::fs::read_to_string(&p).unwrap_or_default(),
                            ) {
                                rows.push(json!({"id":t.id,"goal":t.goal,"affected":t.affected_entities.len(),"expected_tests":t.expected_tests.len()}));
                            }
                        }
                    }
                }
            }
            let display = rows
                .iter()
                .map(|r| {
                    format!(
                        "{}: {}",
                        r["id"].as_str().unwrap_or("?"),
                        r["goal"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>();
            rows_tool(json!({"root": wt.display().to_string()}), rows, display)
        }

        "physis.task.get" => {
            let id = s(args, "task_id");
            let p = root.join("worktrees").join(&id).join("task.json");
            match std::fs::read_to_string(&p) {
                Ok(body) => match serde_json::from_str::<physis_task::Task>(&body) {
                    Ok(t) => ToolOutcome::ok(
                        serde_json::to_value(&t).unwrap_or_default(),
                        format!("{}: {}", t.id, t.goal),
                    ),
                    Err(e) => ToolOutcome::err(format!("malformed task.json for {id}: {e}")),
                },
                Err(_) => ToolOutcome::err(format!("no such task: {id}")),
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
        "physis.task.get" | "physis.task.list" | "physis.trace" | "physis.fixture"
    )
}

// ── execution traces and recorded failures ───────────────────────────────────

pub(crate) fn trace_and_fixture(
    rt: &physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> ToolOutcome {
    match name {
        "physis.trace" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                let limit = args["limit"]
                    .as_u64()
                    .map(|v| v as usize)
                    .unwrap_or(20)
                    .clamp(1, 200);
                let failed = args["failed"].as_bool().unwrap_or(false);
                let mut traces = physis_cognition::trace::traces_in(&rt.snap.observations);
                if failed {
                    traces.retain(verdict_failed);
                }
                traces.reverse();
                traces.truncate(limit);
                let rows: Vec<serde_json::Value> = traces
                    .iter()
                    .map(|t| {
                        json!({
                            "id": t.id,
                            "name": t.name,
                            "duration_ms": t.duration_ms,
                            "spans": t.spans.len(),
                            "output": t.output,
                            "scores": t.scores.iter().map(score_row).collect::<Vec<_>>(),
                            "revision": t.revision,
                        })
                    })
                    .collect();
                let display: Vec<String> = traces
                    .iter()
                    .map(|t| {
                        format!(
                            "trace:{} {} {}ms {} spans {}{}",
                            t.id,
                            t.name,
                            t.duration_ms,
                            t.spans.len(),
                            t.output,
                            t.revision
                                .as_ref()
                                .map(|r| format!(" rev={r}"))
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                rows_tool(json!({"root": root.display().to_string()}), rows, display)
            } else {
                match physis_cognition::trace::find_trace(&rt.snap.observations, &id) {
                    Some(t) => ToolOutcome::ok(
                        serde_json::to_value(&t).unwrap_or_default(),
                        render_trace(&t),
                    ),
                    None => ToolOutcome::err(format!("no trace `{id}` in this world")),
                }
            }
        }
        "physis.fixture" => {
            let id = s(args, "id");
            let cases = physis_task::fixture::cases(&rt.snap.observations);
            if id.trim().is_empty() {
                let limit = args["limit"]
                    .as_u64()
                    .map(|v| v as usize)
                    .unwrap_or(20)
                    .clamp(1, 200);
                let target = s(args, "target");
                let mut cases = cases;
                if !target.trim().is_empty() {
                    cases.retain(|c| c.fixture.constraint.target == target);
                }
                cases.sort_by_key(|c| c.fixture.recorded_ms);
                cases.reverse();
                cases.truncate(limit);
                let rows: Vec<serde_json::Value> = cases
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.fixture.id,
                            "intent": c.fixture.constraint.intent,
                            "target": c.fixture.constraint.target,
                            "expected_verdict": c.fixture.expected_verdict,
                            "expected_check": c.fixture.expected_check,
                            "revision": c.fixture.revision,
                            "trace_id": c.fixture.trace_id,
                            "times": c.times,
                        })
                    })
                    .collect();
                let display: Vec<String> = cases
                    .iter()
                    .map(|c| {
                        format!(
                            "fixture:{} x{} {:?}/{} {}",
                            c.fixture.id,
                            c.times,
                            c.fixture.expected_verdict,
                            if c.fixture.expected_check.is_empty() {
                                "-"
                            } else {
                                &c.fixture.expected_check
                            },
                            c.fixture.constraint.target
                        )
                    })
                    .collect();
                rows_tool(
                    json!({"root": root.display().to_string(),
                           "note": "replay is a mutating operator action (`physis fixture replay <id>`); it is not exposed over MCP"}),
                    rows,
                    display,
                )
            } else {
                match cases.into_iter().find(|c| c.fixture.id == id.trim_start_matches("fixture:")) {
                    Some(c) => ToolOutcome::ok(
                        json!({"fixture": serde_json::to_value(&c.fixture).unwrap_or_default(),
                               "times": c.times}),
                        format!(
                            "fixture:{} x{} expected {:?}/{}  act: {}\n  replay (operator, CLI): physis fixture replay {}",
                            c.fixture.id,
                            c.times,
                            c.fixture.expected_verdict,
                            if c.fixture.expected_check.is_empty() {
                                "-"
                            } else {
                                &c.fixture.expected_check
                            },
                            c.fixture.constraint.execute.join(" "),
                            c.fixture.id
                        ),
                    ),
                    None => ToolOutcome::err(format!("no fixture `{id}` in this world")),
                }
            }
        }
        _ => unreachable!("trace_and_fixture called without handles()"),
    }
}

/// A trace is "failed" when a verification score said so or a span carries an
/// error. Nothing is inferred from a verdict field, because a trace has none:
/// the score is where the verdict lives.
fn verdict_failed(t: &physis_cognition::TraceRecord) -> bool {
    t.scores.iter().any(|s| s.value == 0.0) || t.spans.iter().any(|s| s.error.is_some())
}

fn score_row(s: &physis_cognition::FeedbackScore) -> serde_json::Value {
    json!({"name": s.name, "value": s.value, "kind": s.kind, "label": s.label, "source": s.source, "reason": s.reason})
}

fn render_trace(t: &physis_cognition::TraceRecord) -> String {
    let mut o = format!(
        "trace:{} {} {}ms {} spans{}",
        t.id,
        t.name,
        t.duration_ms,
        t.spans.len(),
        t.revision
            .as_ref()
            .map(|r| format!(" rev={r}"))
            .unwrap_or_default()
    );
    if !t.output.is_empty() {
        o.push_str(&format!("\n  output: {}", t.output));
    }
    for s in &t.scores {
        o.push_str(&format!(
            "\n  score {}: {} ({}){}  [{}] {}",
            s.name,
            s.value,
            s.kind.as_str(),
            s.label
                .as_ref()
                .map(|l| format!(" {l}"))
                .unwrap_or_default(),
            s.source,
            s.reason
        ));
    }
    for span in &t.spans {
        o.push_str(&format!(
            "\n  [{}] {} {}ms  {}",
            span.kind.as_str(),
            span.name,
            span.duration_ms,
            span.output
        ));
        for s in &span.scores {
            o.push_str(&format!(
                "\n    score {}: {}{} [{}]",
                s.name,
                s.value,
                s.label
                    .as_ref()
                    .map(|l| format!(" {l}"))
                    .unwrap_or_default(),
                s.source
            ));
        }
    }
    o
}

pub(crate) fn handles_trace_and_fixture(name: &str) -> bool {
    matches!(name, "physis.trace" | "physis.fixture")
}

pub fn trace_and_fixture_definitions() -> Vec<super::super::ToolDef> {
    use super::super::ToolDef;
    use crate::schema::Access;
    vec![
        ToolDef {
            name: "physis.trace",
            description: "one execution as a typed record: nested spans, timing, errors and the scores that measured it. No `id` lists the newest (`limit`, `failed`); `id` renders that trace with its ladder. Written by `decide` and every `solve`, so this is the evidence behind a verdict.",
            access: Access::ReadOnly,
            schema: json!({"type":"object","properties":{
                "id":{"type":"string"},
                "limit":{"type":"integer","minimum":1,"maximum":200,"default":20},
                "failed":{"type":"boolean","default":false}},
                "required":[]}),
            area: super::super::area_of("physis.trace"),
        },
        ToolDef {
            name: "physis.fixture",
            description: "recorded failures as replayable cases: the act and ladder a run stated, and the verdict the ladder derived. No `id` lists them newest-first (`limit`, `target`); `id` shows one recipe and how often it recurred. Replaying is a mutating operator action and stays on the CLI.",
            access: Access::ReadOnly,
            schema: json!({"type":"object","properties":{
                "id":{"type":"string"},
                "limit":{"type":"integer","minimum":1,"maximum":200,"default":20},
                "target":{"type":"string"}},
                "required":[]}),
            area: super::super::area_of("physis.fixture"),
        },
    ]
}
