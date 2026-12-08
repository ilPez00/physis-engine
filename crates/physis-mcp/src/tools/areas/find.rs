//! Retrieval and navigation: resolve a name to a canonical id, compile bounded context, read source, traverse relations.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;
use serde_json::Value;

use super::super::{n, read_confined, rows_tool, rows_tool_strings, s, search_structured};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.explore" => {
            let query = s(args, "query");
            let focus = args
                .get("focus")
                .and_then(|f| f.as_str())
                .map(str::to_string);
            let budget = n(args, "budget", 1600);
            let flag = |k: &str| args.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
            let exclude: Vec<String> = args
                .get("exclude")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let cfg = physis_search::ExploreConfig {
                budget,
                include_source: flag("include_source"),
                include_flow: flag("include_flow"),
                include_impact: flag("include_impact"),
                exclude_prefixes: exclude,
                ..Default::default()
            };
            let engine = rt.engine();
            let packet = physis_search::explore(&rt.snap, &engine, &query, focus.as_deref(), &cfg);
            let text = physis_search::render_packet(&packet);
            ToolOutcome::ok(serde_json::to_value(&packet).unwrap_or_default(), text)
        }

        "physis.search" | "physis.find" => {
            let (q, limit) = if name == "physis.search" {
                (s(args, "q"), n(args, "limit", 20))
            } else {
                (s(args, "query"), n(args, "limit", 10))
            };
            let kinds: Vec<String> = args
                .get("kinds")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let resp = search_structured(rt, &q, limit, &kinds);
            let text = super::super::search_text(&q, &resp.hits);
            ToolOutcome::ok(serde_json::to_value(&resp).unwrap_or_default(), text)
        }

        "physis.route" => {
            // Deterministic visit-route heuristic over distribution store
            // observations. HEURISTIC, not optimal; the plan says so.
            let rep = s(args, "rep");
            let max_stops = n(args, "max_stops", 8);
            let raw = args
                .get("hq")
                .and_then(|v| v.as_str())
                .unwrap_or("45.561,12.235");
            let mut it = raw.split(',');
            let hq = match (
                it.next().and_then(|v| v.trim().parse::<f64>().ok()),
                it.next().and_then(|v| v.trim().parse::<f64>().ok()),
            ) {
                (Some(a), Some(b)) => (a, b),
                _ => return ToolOutcome::err("hq must be \"lat,lon\" (e.g. 45.561,12.235)"),
            };
            let day_start = args
                .get("day_start")
                .and_then(|v| v.as_str())
                .and_then(physis_runtime::parse_hhmm)
                .unwrap_or(8 * 60);
            let day_end = args
                .get("day_end")
                .and_then(|v| v.as_str())
                .and_then(physis_runtime::parse_hhmm)
                .unwrap_or(18 * 60);
            if day_end <= day_start {
                return ToolOutcome::err("day_end must be after day_start");
            }
            let default_service = args
                .get("service_min")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(5, 480) as u32)
                .unwrap_or(30);
            let cfg = physis_runtime::RouteConfig {
                day_start,
                day_end,
                default_service,
                ..Default::default()
            };
            let record = args
                .get("record")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let plan = physis_runtime::plan_route_with(&rt.snap, &rep, max_stops, hq, &cfg);
            let mut recorded: Option<(String, u64)> = None;
            if record {
                let ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let id = format!("plan:{ms}");
                let stops = plan
                    .stops
                    .iter()
                    .map(|s| s.id.clone())
                    .collect::<Vec<_>>()
                    .join(",");
                let expected_opportunity: f64 = plan.stops.iter().map(|s| s.opportunity).sum();
                let obs = physis_kernel::Observation::new("mcp", id.clone())
                    .with_body(format!(
                        "objective=opportunity constraints=day_{:02}:{:02}-{:02}:{:02}_service_{}_solver=route_v2 expected_visits={} expected_opportunity={:.2} stops={} day_start={:02}:{:02} day_end={:02}:{:02}",
                        cfg.day_start / 60, cfg.day_start % 60, cfg.day_end / 60, cfg.day_end % 60, cfg.default_service,
                        plan.stops.len(), expected_opportunity, stops,
                        cfg.day_start / 60, cfg.day_start % 60, cfg.day_end / 60, cfg.day_end % 60
                    ))
                    .prop("kind", "plan".to_string())
                    .prop("class", "internal".to_string());
                let paths = physis_store::StorePaths::for_tree(root);
                if let Ok(saved) = physis_store::append_observation(&paths, obs) {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    recorded = Some((id, saved.seq));
                }
            }
            let text = format!(
                "ROUTE rep={} · {} candidates · {} stops · {:.1} km · ~{:.2} h · day {}–{} · {} min used · {} late · {} unplaced{}\n{}",
                plan.rep,
                plan.considered,
                plan.stops.len(),
                plan.total_km,
                plan.drive_hours,
                plan.day_start,
                plan.day_end,
                plan.used_minutes,
                plan.late_stops,
                plan.unplaced,
                if let Some((id, seq)) = &recorded { format!(" · recorded {id} (#{seq})") } else { String::new() },
                plan.note
            );
            let mut value = serde_json::to_value(&plan).unwrap_or_default();
            if let (Some((id, seq)), Some(obj)) = (&recorded, value.as_object_mut()) {
                obj.insert("plan_id".to_string(), json!(id));
                obj.insert("plan_seq".to_string(), json!(seq));
            } else if let Some(obj) = value.as_object_mut() {
                obj.insert("plan_id".to_string(), json!(null));
                obj.insert("plan_seq".to_string(), json!(null));
            } else if !record {
            }
            let _ = record;
            ToolOutcome::ok(value, text)
        }

        "physis.accuracy" => {
            // Calibration over recorded plan verdicts: a planner that is never
            // scored stays bad invisibly.
            let since = args.get("since_seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
            for o in &rt.snap.observations {
                if o.seq < since || !o.subject.starts_with("plan-verdict:") {
                    continue;
                }
                let verdict = o
                    .body
                    .split_whitespace()
                    .find_map(|t| t.strip_prefix("verdict="))
                    .unwrap_or("unknown")
                    .to_string();
                *counts.entry(verdict).or_insert(0) += 1;
            }
            let scored: usize = ["met", "under", "over"]
                .iter()
                .filter_map(|k| counts.get(*k).copied())
                .sum();
            let met = counts.get("met").copied().unwrap_or(0);
            let unverifiable = counts.get("unverifiable").copied().unwrap_or(0);
            let rate = if scored > 0 {
                Some(met as f64 / scored as f64)
            } else {
                None
            };
            let text = format!(
                "ACCURACY — {scored} scored, {unverifiable} unverifiable · met rate {}",
                rate.map(|r| format!("{:.1}%", r * 100.0))
                    .unwrap_or_else(|| "INCONCLUSIVE".to_string())
            );
            ToolOutcome::ok(
                json!({"counts": counts, "scored": scored,
                "unverifiable": unverifiable, "met_rate": rate}),
                text,
            )
        }

        "physis.attribution" => {
            // Attribution, not storytelling: a drop in a subject's series is
            // explained only by dated events on that subject inside the window;
            // no events means `unattributed`, never a guessed cause.
            let subject = s(args, "subject");
            let lag_days = args.get("lag_days").and_then(|v| v.as_u64()).unwrap_or(30);
            if subject.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            let mut series: Vec<(String, f64, Option<chrono::DateTime<chrono::Utc>>)> = rt
                .snap
                .observations
                .iter()
                .filter(|o| {
                    o.props
                        .get("series_subject")
                        .map(|s| s == &subject)
                        .unwrap_or(false)
                })
                .filter_map(|o| {
                    let mut value = None;
                    let mut as_of = None;
                    for t in o.body.split_whitespace() {
                        if let Some(v) = t.strip_prefix("value=") {
                            value = v.parse::<f64>().ok();
                        } else if let Some(v) = t.strip_prefix("as_of=") {
                            as_of = chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                                .ok()
                                .and_then(|d| d.and_hms_opt(12, 0, 0))
                                .map(|dt| {
                                    chrono::DateTime::from_naive_utc_and_offset(dt, chrono::Utc)
                                });
                        }
                    }
                    let period = o.props.get("period")?.clone();
                    Some((period, value?, as_of.or(Some(o.at))))
                })
                .collect();
            series.sort_by(|a, b| a.0.cmp(&b.0));
            if series.len() < 2 {
                return ToolOutcome::ok(
                    json!({"subject": subject, "verdict": "insufficient-history"}),
                    "insufficient-history: need at least two periods".to_string(),
                );
            }
            let last = series.last().unwrap();
            let prev = &series[series.len() - 2];
            let delta = last.1 - prev.1;
            let anchor = last.2.unwrap_or_else(chrono::Utc::now);
            let lag = chrono::Duration::days(lag_days as i64);
            let mut events: Vec<Value> = Vec::new();
            for o in &rt.snap.observations {
                if o.props
                    .get("event_subject")
                    .map(|s| s == &subject)
                    .unwrap_or(false)
                    && o.at >= anchor - lag
                    && o.at <= anchor + lag
                {
                    events.push(json!({"seq": o.seq, "at": o.at.to_rfc3339(),
                        "kind": o.props.get("event_kind"),
                        "text": o.body.replace('_', " ")}));
                }
            }
            let verdict = if delta >= 0.0 {
                "no-drop"
            } else if events.is_empty() {
                "unattributed"
            } else {
                "attributed"
            };
            let text = format!(
                "ATTRIBUTION {subject} — {verdict}\n  last {} {} -> {} (Δ{:+.2}) in window ±{}d\n{}",
                prev.0, prev.1, last.1, delta, lag_days,
                if events.is_empty() { "  no dated events for this subject".to_string() }
                else { events.iter().map(|e| format!("  #{} [{}] {}", e["seq"], e["kind"].as_str().unwrap_or(""), e["text"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n") }
            );
            ToolOutcome::ok(
                json!({"subject": subject, "verdict": verdict, "delta": delta,
                "window": [prev.0, last.0], "events": events}),
                text,
            )
        }

        "physis.series" => {
            // Series from rows: values per period in period order, with deltas.
            // Below 8 periods the answer is `insufficient-history`, not a
            // scaled guess.
            let subject = s(args, "subject");
            let window = args
                .get("window")
                .and_then(|v| v.as_u64())
                .unwrap_or(13)
                .clamp(1, 260) as usize;
            // One read path with the CLI: `physis_runtime::read_series`, so a
            // prefix read and its floor cannot mean two different things here
            // and on the command line.
            let prefix = args
                .get("prefix")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let min_periods = match physis_runtime::validate_floor(
                args.get("min_periods")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(physis_runtime::series::DEFAULT_FLOOR as u64)
                    as usize,
            ) {
                Ok(n) => n,
                Err(e) => return ToolOutcome::err(e),
            };
            if subject.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            let all = physis_runtime::read_series(&rt.snap.observations, &subject, prefix);
            let total = all.len();
            let rows = &all[all.len().saturating_sub(window)..];
            let (insufficient, status) = physis_runtime::floor_status(total, min_periods);
            let mut out: Vec<Value> = Vec::new();
            let mut prev: Option<f64> = None;
            for p in rows {
                let value = p.value;
                let delta = prev.map(|q| value - q);
                let pct = prev.and_then(|q| {
                    if q != 0.0 {
                        Some((value - q) / q * 100.0)
                    } else {
                        None
                    }
                });
                out.push(json!({"period": p.period, "value": value, "delta": delta,
                    "delta_pct": pct, "as_of": p.as_of, "source": p.source}));
                prev = Some(value);
            }
            let text = if out.is_empty() {
                format!("no series rows for {subject}")
            } else {
                let mut t = format!("SERIES {subject} — {status}\n");
                for r in &out {
                    t.push_str(&format!(
                        "  {}  {}{}\n",
                        r["period"].as_str().unwrap_or(""),
                        r["value"].as_f64().unwrap_or(0.0),
                        r["delta"]
                            .as_f64()
                            .map(|d| format!("  Δ{d:+.2}"))
                            .unwrap_or_default()
                    ));
                }
                t
            };
            ToolOutcome::ok(
                json!({"subject": subject, "series": out, "periods": total,
                "mode": if prefix { "prefix" } else { "series" },
                "min_periods": min_periods,
                "status": if insufficient { "insufficient-history" } else { "ok" }}),
                text,
            )
        }

        "physis.impact" => {
            // Host/code impact chain: BFS over derived edges from the subject,
            // depth-bounded, deterministic order. Edge kinds govern the walk,
            // so an unknown predicate cannot invent influence.
            let subject = s(args, "subject");
            let depth = args
                .get("depth")
                .and_then(|v| v.as_u64())
                .unwrap_or(3)
                .clamp(1, 5) as usize;
            if subject.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            if crate::transport::above_actor_clearance(rt, &subject) {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {subject}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                );
            }
            let nodes = new_nodes(&rt.snap, depth, &subject);
            // Impact is a walk, so the withheld objects and every edge that
            // reaches them are dropped before the chain is built — filtering the
            // answer would still disclose the ids and the hop counts.
            let nodes: Vec<_> = nodes
                .into_iter()
                .filter(|(id, _, _)| !crate::transport::above_actor_clearance(rt, id))
                .collect();
            let chain: Vec<Value> = nodes
                .iter()
                .map(|(id, hops, pred)| json!({"id": id, "hops": hops, "via": pred}))
                .collect();
            let text = if chain.is_empty() {
                format!("{subject}: no downstream edges observed — empty is an honest answer")
            } else {
                [
                    format!("IMPACT {subject} ({} hop path(s))", chain.len()),
                    chain
                        .iter()
                        .map(|r| {
                            format!(
                                "  {} {} {}",
                                r["hops"],
                                r["id"].as_str().unwrap_or(""),
                                r["via"].as_str().unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ]
                .join("\n")
            };
            ToolOutcome::ok(
                json!({"subject": subject, "depth": depth, "chain": chain}),
                text,
            )
        }

        "physis.score" => {
            // The judgement layer: actual vs target vs floor per goal, with a
            // missing actual reported as `unknown`, never `missed`. Actuals
            // come from effective values, so corrections count.
            let mut goals: std::collections::BTreeMap<String, (String, f64, f64)> =
                Default::default();
            for o in &rt.snap.observations {
                let Some(rest) = o.subject.strip_prefix("goal:") else {
                    continue;
                };
                let Some((kpi, subject)) = rest.split_once(':') else {
                    continue;
                };
                let mut target = None;
                let mut floor = None;
                for t in o.body.split_whitespace() {
                    if let Some(v) = t.strip_prefix("target=") {
                        target = v.parse::<f64>().ok();
                    } else if let Some(v) = t.strip_prefix("floor=") {
                        floor = v.parse::<f64>().ok();
                    }
                }
                if let Some(target) = target {
                    let floor = floor.unwrap_or(target * 0.9);
                    goals.insert(
                        format!("{kpi}:{subject}"),
                        (subject.to_string(), target, floor),
                    );
                }
            }
            let mut rows: Vec<Value> = Vec::new();
            let mut counts = std::collections::BTreeMap::new();
            for (kpi, (subject, target, floor)) in &goals {
                let ev = rt.effective_values(subject, None);
                let actual = ev
                    .fields
                    .iter()
                    .find(|f| f.field == *kpi || f.field == "sales_90d")
                    .and_then(|f| f.value.parse::<f64>().ok());
                let (status, ratio) = match actual {
                    None => ("unknown", None),
                    Some(a) => {
                        let r = a / target;
                        let status = if r >= 1.0 {
                            "met"
                        } else if a >= *floor {
                            "at-risk"
                        } else {
                            "missed"
                        };
                        (status, Some(r))
                    }
                };
                *counts.entry(status.to_string()).or_insert(0u32) += 1;
                rows.push(json!({"kpi": kpi, "subject": subject, "target": target,
                    "floor": floor, "actual": actual, "ratio": ratio, "status": status}));
            }
            let text = if rows.is_empty() {
                "no goals — set one with physis.goal.set".to_string()
            } else {
                rows.iter()
                    .map(|r| {
                        format!(
                            "{} {}: actual {} / target {} -> {}",
                            r["status"].as_str().unwrap_or(""),
                            r["subject"].as_str().unwrap_or(""),
                            r["actual"]
                                .as_f64()
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "—".into()),
                            r["target"],
                            r["status"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
            };
            ToolOutcome::ok(json!({"goals": rows, "counts": counts}), text)
        }

        "physis.subject" => {
            let id = s(args, "subject");
            if id.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            // Authority is decided before the log is walked, and the answer is
            // the one a missing id gives: a shorter row list would still prove
            // that rows exist, and a distinct error would name the reason.
            if crate::transport::above_actor_clearance(rt, &id) {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {id}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                );
            }
            let until = args
                .get("until_seq")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::MAX);
            let mut rows: Vec<Value> = Vec::new();
            let mut superseded_by: std::collections::BTreeMap<u64, u64> = Default::default();
            for o in &rt.snap.observations {
                if let Some(prev) = o
                    .props
                    .get("supersedes")
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    superseded_by.insert(prev, o.seq);
                }
            }
            for o in &rt.snap.observations {
                if o.subject != id && o.props.get("ref").map(|r| r != &id).unwrap_or(true) {
                    continue;
                }
                if o.seq > until {
                    continue;
                }
                rows.push(
                    json!({"seq": o.seq, "at": o.at.to_rfc3339(), "source": o.source.0,
                    "subject": o.subject, "body": o.body,
                    "kind": o.props.get("kind"),
                    "superseded_by": superseded_by.get(&o.seq)}),
                );
                if rows.len()
                    >= args
                        .get("limit")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(50)
                        .clamp(1, 500) as usize
                {
                    break;
                }
            }
            let text = if rows.is_empty() {
                format!("{id}: no rows")
            } else {
                format!("{id}: {} row(s)", rows.len())
            };
            ToolOutcome::ok(json!({"subject": id, "bound": until, "rows": rows}), text)
        }

        "physis.values" => {
            // Effective declared fields for any subject: base body + typed
            // corrections newer than it, with per-field provenance. The same
            // mechanism as the CLI `physis values`, exposed to every surface.
            let subject = s(args, "subject");
            if subject.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            // A below-world actor is told nothing about a withheld subject: the
            // answer must not distinguish "classified" from "absent", because
            // either way the caller learns that the field exists.
            if crate::transport::above_actor_clearance(rt, &subject) {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {subject}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                );
            }
            let until = args.get("until_seq").and_then(|v| v.as_u64());
            let ev = rt.effective_values(&subject, until);
            let text = match ev.base_seq {
                None => format!("{subject}: no base observation"),
                Some(bs) => {
                    let mut t = format!(
                        "VALUES {subject} — base #{bs}, {} correction(s)\n",
                        ev.corrections
                    );
                    for f in &ev.fields {
                        t.push_str(&format!(
                            "  {}={} (seq {}{})\n",
                            f.field,
                            f.value,
                            f.seq,
                            if f.overridden { ", overridden" } else { "" }
                        ));
                    }
                    t
                }
            };
            ToolOutcome::ok(serde_json::to_value(&ev).unwrap_or_default(), text)
        }

        "physis.as_of" => {
            // Bitemporal question: rebuild the world from the log prefix and
            // answer there. Read-only; the live snapshot is restored.
            let question = s(args, "question");
            let until_seq = args.get("until_seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let limit = n(args, "limit", 10);
            if question.trim().is_empty() {
                return ToolOutcome::err("question is required");
            }
            if until_seq == 0 {
                return ToolOutcome::err("until_seq must be >= 1");
            }
            let items = rt.answer_as_of(until_seq, &question, limit);
            ToolOutcome::ok(
                json!({"question": question, "until_seq": until_seq, "results": items}),
                if items.is_empty() {
                    "no results at that sequence".to_string()
                } else {
                    items.join("\n")
                },
            )
        }

        "physis.context" | "physis.pack" => {
            let target = s(args, "target");
            let budget = n(args, "budget", 800);
            let resolve_dispatch = args
                .get("resolve_dispatch")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // One resolution gate, shared with `physis.context.set`: proceed
            // only for a live, visible object; name the target in the refusal.
            if let Some(refusal) = context_target_refusal(rt, &target) {
                return refusal;
            }
            let packet = if resolve_dispatch {
                rt.context_dispatch(&target, budget)
            } else {
                rt.context(&target, budget)
            };
            let mut packet = packet;
            hide_withheld_sections(rt, &mut packet);
            let show = |items: &[String]| {
                if items.is_empty() {
                    "none recorded (absence of evidence, not evidence of absence)".to_string()
                } else {
                    items.join(", ")
                }
            };
            let text = format!(
                "OBJECT {}\nDEPENDS ON\n{}\nUSED BY\n{}\nRELEVANT FILES\n{}\ntokens {}/{}",
                packet.object,
                show(&packet.depends_on),
                show(&packet.used_by),
                show(&packet.relevant_files),
                packet.tokens,
                packet.budget
            );
            ToolOutcome::ok(serde_json::to_value(&packet).unwrap_or_default(), text)
        }

        "physis.context.set" => {
            let raw: Vec<String> = args["objects"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            // A set, not a list: the same id twice is one object. Exact
            // duplicates are caught here; aliases of one object are caught
            // below by their canonical identity.
            let mut exact = std::collections::HashSet::new();
            let raw: Vec<String> = raw
                .into_iter()
                .filter(|o| exact.insert(o.clone()))
                .collect();
            if raw.len() < 2 {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!(
                        "physis.context.set needs at least two objects (got {}) — use \
                         physis.context for one",
                        raw.len()
                    ),
                    Some("pass objects: [id, id, ...] with canonical ids"),
                );
            }
            // A dead or withheld id refuses the whole set and names itself: a
            // set compiled around a silently dropped object would answer a
            // question nobody asked. Two spellings of one object are one
            // object, not two packets: keep the first spelling (so the packet
            // still records `resolved_from`) under one canonical identity.
            let mut identities = std::collections::HashSet::new();
            let mut objects: Vec<(String, String)> = Vec::new();
            for target in &raw {
                if let Some(refusal) = context_target_refusal(rt, target) {
                    return refusal;
                }
                let identity = context_identity(rt, target);
                if identities.insert(identity.clone()) {
                    objects.push((identity, target.clone()));
                }
            }
            if objects.len() < 2 {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!(
                        "physis.context.set needs at least two objects (got {} distinct \
                         from {} ids) — use physis.context for one",
                        objects.len(),
                        raw.len()
                    ),
                    Some("pass objects: [id, id, ...]; spellings of one object are one object"),
                );
            }
            let budget = n(args, "budget", 800);
            // The budget is hard. A set below the packet floor cannot be
            // compiled without either empty packets or spending more than the
            // caller asked for, so it is refused with both numbers.
            let cap = physis_query::aggregate::max_objects(budget);
            if objects.len() > cap {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!(
                        "physis.context.set: {} objects need at least {} tokens at the {} \
                         token packet floor; budget {budget} covers at most {cap}. Raise the \
                         budget or shrink the set.",
                        objects.len(),
                        objects.len() * physis_query::aggregate::PACKET_FLOOR,
                        physis_query::aggregate::PACKET_FLOOR
                    ),
                    Some("budget is a hard cap; the set is refused rather than over budget"),
                );
            }
            let resolve_dispatch = args
                .get("resolve_dispatch")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let per = physis_query::aggregate::per_object_budget(budget, objects.len());
            let mut packets = Vec::with_capacity(objects.len());
            for (_, spelling) in &objects {
                let mut packet = if resolve_dispatch {
                    rt.context_dispatch(spelling, per)
                } else {
                    rt.context(spelling, per)
                };
                hide_withheld_sections(rt, &mut packet);
                packets.push(packet);
            }
            let tokens_total: usize = packets.iter().map(|p| p.tokens).sum();
            let truncated = packets.iter().any(|p| p.truncated);
            let aggregate =
                physis_query::aggregate::aggregate_lines(&packets, Some(rt.snap.as_ref()));
            let mut text = format!(
                "SET {} objects · {tokens_total}/{budget} tokens ({per} per object){}\n",
                objects.len(),
                if truncated { " · truncated" } else { "" }
            );
            for line in &aggregate {
                text.push_str(line);
                text.push('\n');
            }
            for p in &packets {
                text.push_str(&format!(
                    "{} · {}/{} tokens · depends_on {} · used_by {}\n",
                    p.object,
                    p.tokens,
                    p.budget,
                    p.depends_on.len(),
                    p.used_by.len()
                ));
            }
            // The answer lists the ids the packets actually carry, in packet
            // order: `objects[i]` must name `packets[i]`. The dedupe
            // identities above are for noticing aliases, not for echoing — a
            // tail-resolved spelling compiles a packet under its resolved
            // path, and echoing the identity would mis-pair the two lists.
            let objects: Vec<String> = packets.iter().map(|p| p.object.clone()).collect();
            ToolOutcome::ok(
                json!({
                    "objects": objects,
                    "budget": budget,
                    "per_object_budget": per,
                    "tokens_total": tokens_total,
                    "truncated": truncated,
                    "aggregate": aggregate,
                    "packets": packets,
                }),
                text,
            )
        }

        "physis.context_stats" => {
            use physis_runtime::GgufTokenizer;
            let query = s(args, "query");
            let budget = n(args, "budget", 1600);
            let focus = args
                .get("focus")
                .and_then(|f| f.as_str())
                .map(str::to_string);
            let clearance = args
                .get("clearance")
                .and_then(|c| c.as_str())
                .map(str::to_string);
            if let Some(c) = &clearance {
                if !physis_search::valid_clearance(c) {
                    return ToolOutcome::err(format!(
                        "clearance must be one of {} (got `{c}`)",
                        physis_search::CLEARANCE_LEVELS.join("|")
                    ));
                }
            }
            let tokenizer = args
                .get("tokenizer")
                .and_then(|t| t.as_str())
                .map(str::to_string);
            let cc = rt.compile_context_with_clearance(&query, budget, focus.as_deref(), clearance);
            let receipt = if args
                .get("record_receipt")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                rt.write_context_receipt(&cc)
                    .map(|o| json!({"id": o.subject.clone(), "seq": o.seq}))
                    .unwrap_or(json!(null))
            } else {
                json!(null)
            };
            let st = &cc.stats;
            let mut text = format!(
                "QUERY {}\nselected {}/{} tok of budget {} · reduction {:.1}% · strategies {}\nselected: {} objects · dropped: {} tok · truncated: {}",
                cc.query, st.selected_tokens, st.budget, st.budget,
                st.reduction_pct * 100.0, st.strategies.join("+"),
                st.selected_objects, st.dropped_tokens, st.truncated);
            let mut value = serde_json::to_value(&cc).unwrap_or_default();
            if receipt != json!(null) {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("context_receipt".to_string(), receipt.clone());
                }
            }
            // Cache-stable prefix: canonical id order, append-only history,
            // no clock/query before the volatile suffix. Persistent per
            // session, so turn N+1 starts where turn N ended and a provider
            // prompt cache can reuse the overlap instead of re-prefilling.
            if args
                .get("cache_stable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let session = args
                    .get("session")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                let include_prompt = args
                    .get("include_prompt")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let now = format!(
                    "unix:{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                );
                let adv = match rt.advance_session_prefix(session, &cc, &now, &query) {
                    Ok(adv) => adv,
                    Err(e) => return ToolOutcome::err(format!("session prefix: {e}")),
                };
                text.push_str(&format!(
                    "\nCACHE_STABLE session={} generation={} prefix_hash={} prompt_bytes={} prefix_bytes={} volatile_bytes={} shared_with_previous={} reuse_ratio={:.3} lines_added={} first_turn={} world_changed={} cap_reached={}",
                    adv.session, adv.generation, adv.prefix_hash, adv.prompt_bytes,
                    adv.prefix_bytes, adv.volatile_bytes, adv.shared_bytes_with_previous,
                    adv.reuse_ratio, adv.lines_added, adv.first_turn, adv.world_changed,
                    adv.cap_reached
                ));
                if include_prompt {
                    text.push_str("\nPROMPT\n");
                    text.push_str(&adv.prompt);
                }
                if let Some(obj) = value.as_object_mut() {
                    let mut cs = serde_json::json!({
                        "session": adv.session,
                        "generation": adv.generation,
                        "prefix_hash": adv.prefix_hash,
                        "prompt_bytes": adv.prompt_bytes,
                        "prefix_bytes": adv.prefix_bytes,
                        "volatile_bytes": adv.volatile_bytes,
                        "shared_bytes_with_previous": adv.shared_bytes_with_previous,
                        "reuse_ratio": adv.reuse_ratio,
                        "lines_added": adv.lines_added,
                        "first_turn": adv.first_turn,
                        "world_changed": adv.world_changed,
                        "cap_reached": adv.cap_reached,
                        "note": "reuse_ratio is a byte accounting of the prompt, not a provider cache-hit rate",
                    });
                    if include_prompt {
                        cs["prompt"] = serde_json::json!(adv.prompt);
                    }
                    obj.insert("cache_stable".to_string(), cs);
                }
            }
            if let Some(spec) = tokenizer.as_deref() {
                // impossibLLM L1 parity: exact target-tokenizer accounting
                // over the resolved GGUF, never replacing the heuristic. The
                // counted unit is this tool's own returned text (named in
                // the response), because that is what an agent receives.
                // Env reads go through the Env provider (Law 7/8): this MCP
                // arm is the entrypoint, so it owns Env::system().
                let env = physis_config::env::system();
                match physis_runtime::resolve_tokenizer(&env, spec)
                    .and_then(|path| GgufTokenizer::open(&path).map(|t| (path, t)))
                {
                    Ok((path, t)) => {
                        let exact = t.count(&text);
                        text.push_str(&format!(
                            "\nTOKENIZERS {} exact_tokens={} (unit: this text output) | {} | file {}",
                            t.id(), exact, t.engine(), path.display()));
                        if let Some(obj) = value.as_object_mut() {
                            obj.insert(
                                "tokenizer".to_string(),
                                serde_json::json!({
                                    "id": t.id(),
                                    "file": path.display().to_string(),
                                    "engine": t.engine(),
                                    "exact_tokens_of_text": exact,
                                    "unit": "this tool's text output",
                                }),
                            );
                        }
                    }
                    Err(e) => {
                        text.push_str(&format!("\nTOKENIZERS {spec}: unavailable ({e})"));
                        if let Some(obj) = value.as_object_mut() {
                            obj.insert(
                                "tokenizer".to_string(),
                                serde_json::json!({ "unavailable": e.to_string() }),
                            );
                        }
                    }
                }
            }
            ToolOutcome::ok(value, text)
        }

        "physis.opaque.mint" => match opaque_mint(
            &rt.snap,
            &s(args, "entity"),
            args.get("salt").and_then(|v| v.as_str()).unwrap_or(""),
        ) {
            Ok(v) => ToolOutcome::ok(v.clone(), format!("handle {v}")),
            Err(e) => ToolOutcome::err(e),
        },
        "physis.opaque.resolve" => match opaque_resolve(&rt.snap, &s(args, "handle")) {
            Ok(v) => ToolOutcome::ok(v.clone(), format!("resolved {v}")),
            Err(e) => ToolOutcome::err(e),
        },
        "physis.opaque.inspect" => match opaque_inspect(&rt.snap, &s(args, "id")) {
            Ok(v) => ToolOutcome::ok(v.clone(), format!("inspected {v}")),
            Err(e) => ToolOutcome::err(e),
        },

        "physis.read" => {
            // Accept either a workspace-relative path or a canonical
            // `file:<rel>` id. Agents naturally carry the id they got from
            // `physis.object.list`, and forcing a manual prefix-strip was a
            // silent, confusing failure.
            let raw_path = s(args, "path");
            let rel = rt
                .snap
                .opaque_path_of(&raw_path)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    raw_path
                        .strip_prefix("file:")
                        .unwrap_or(&raw_path)
                        .trim_start_matches("./")
                        .to_string()
                });
            // A line window: without it an agent reaching the back of a large
            // file had to re-read the head and discard ~90% every time.
            let offset = args
                .get("offset")
                .and_then(|v| v.as_u64())
                .map(|v| v.saturating_sub(1)); // 1-indexed like every editor tool
            let line_limit = args.get("limit").and_then(|v| v.as_u64());
            let max_bytes = n(args, "max_bytes", 32768);
            match read_confined(root, &rel, max_bytes) {
                Ok((resolved, bytes, byte_truncated)) => {
                    let full = String::from_utf8_lossy(&bytes).into_owned();
                    let (content, window) = match (offset, line_limit) {
                        (None, None) => (full.clone(), None),
                        _ => {
                            let start = offset.unwrap_or(0) as usize;
                            let all: Vec<&str> = full.lines().collect();
                            let end = line_limit
                                .map(|l| (start + l as usize).min(all.len()))
                                .unwrap_or(all.len());
                            let slice = if start < all.len() {
                                &all[start..end.max(start).min(all.len())]
                            } else {
                                &[][..]
                            };
                            (
                                slice.join("\n"),
                                Some(json!({
                                    "offset": start + 1,
                                    "returned_lines": slice.len(),
                                    "total_lines": all.len(),
                                })),
                            )
                        }
                    };
                    let truncated = byte_truncated
                        || window
                            .as_ref()
                            .and_then(|w| {
                                let returned = w["returned_lines"].as_u64()?;
                                let total = w["total_lines"].as_u64()?;
                                Some(returned < total)
                            })
                            .unwrap_or(false);
                    // Digest-guarded read, taken from tokensave's `if_digest`:
                    // an agent that already has this content passes the digest
                    // back and gets "unchanged" instead of the body. The digest
                    // covers the returned window plus the file length, so an
                    // append or a change inside the window both move it; a
                    // change past `max_bytes` is caught when it changes length.
                    let file_len = std::fs::metadata(&resolved)
                        .map(|m| m.len())
                        .unwrap_or(bytes.len() as u64);
                    let digest = physis_kernel::stable_id(&[&rel, &file_len.to_string(), &content]);
                    let if_digest = s(args, "if_digest");
                    let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                    if !force && !if_digest.trim().is_empty() && if_digest.trim() == digest {
                        return ToolOutcome::ok(
                            json!({
                                "path": rel,
                                "resolved": resolved.display().to_string(),
                                "bytes": file_len,
                                "digest": digest,
                                "unchanged": true,
                            }),
                            format!("{rel} unchanged since digest {digest}"),
                        );
                    }
                    let mut structured = json!({
                        "path": rel, "resolved": resolved.display().to_string(),
                        "bytes": bytes.len(), "truncated": truncated, "content": content,
                        "digest": digest,
                    });
                    if let Some(w) = &window {
                        structured["window"] = w.clone();
                    }
                    if truncated {
                        // Tell the caller exactly how to continue rather than
                        // leaving it to guess.
                        let next_offset = match &window {
                            Some(w) => {
                                w["offset"].as_u64().unwrap_or(1)
                                    + w["returned_lines"].as_u64().unwrap_or(0)
                            }
                            None => full.lines().count() as u64 + 1,
                        };
                        let msg = if window.is_some() {
                            format!("call again with offset={next_offset} to read the next lines")
                        } else {
                            format!(
                                "call again with offset={next_offset} for a line window, or raise max_bytes"
                            )
                        };
                        structured["continuation"] = json!(msg);
                    }
                    let text = format!(
                        "{} ({} bytes{}{})",
                        rel,
                        bytes.len(),
                        if truncated { ", truncated" } else { "" },
                        window
                            .as_ref()
                            .map(|w| format!(
                                ", lines {}-{} of {}",
                                w["offset"],
                                w["offset"].as_u64().unwrap_or(1)
                                    + w["returned_lines"].as_u64().unwrap_or(0).saturating_sub(1),
                                w["total_lines"]
                            ))
                            .unwrap_or_default()
                    );
                    ToolOutcome::ok(structured, text)
                }
                Err(e) => {
                    match super::super::read_from_blob(rt, &rel) {
                        super::super::BlobRead::Restored {
                            bytes,
                            last_seen_seq,
                        } => {
                            // The live file is gone; the store's blob archive
                            // holds the body retained at observe time. Serve it
                            // labelled — same shape as a live read plus the
                            // restoration facts, so callers can tell.
                            let full_len = bytes.len();
                            let truncated = full_len > max_bytes;
                            let shown = &bytes[..full_len.min(max_bytes)];
                            let content = String::from_utf8_lossy(shown).into_owned();
                            let digest =
                                physis_kernel::stable_id(&[&rel, &full_len.to_string(), &content]);
                            let structured = json!({
                                "path": rel,
                                "resolved": "<blob archive>",
                                "bytes": full_len,
                                "truncated": truncated,
                                "content": content,
                                "digest": digest,
                                "restored_from_blob": true,
                                "last_seen_seq": last_seen_seq,
                            });
                            ToolOutcome::ok(
                            structured,
                            format!(
                                "{rel} restored from blob (file deleted, last seen seq {last_seen_seq}, {} bytes{})",
                                full_len,
                                if truncated { ", truncated" } else { "" }
                            ),
                        )
                        }
                        super::super::BlobRead::NotRetained {
                            fnv_hex,
                            last_seen_seq,
                        } => {
                            let retained = if fnv_hex.is_empty() {
                                "content not retained (no fingerprint in the fs row)".to_string()
                            } else {
                                format!("content not retained (fnv {fnv_hex}, blob absent)")
                            };
                            ToolOutcome::err_code(
                            ErrorCode::Refused,
                            format!("read rejected: {e}; {retained} (last seen seq {last_seen_seq})"),
                            Some("pass a workspace-relative path (or a `file:<rel>` id)"),
                        )
                        }
                        super::super::BlobRead::Unknown => ToolOutcome::err_code(
                            ErrorCode::Refused,
                            format!("read rejected: {e}"),
                            Some("pass a workspace-relative path (or a `file:<rel>` id)"),
                        ),
                    }
                }
            }
        }

        "physis.dependencies" => {
            let target = s(args, "target");
            // Depth is what makes this answer "what is downstream of this
            // change" instead of "what imports this file". The bound keeps the
            // result a packet; truncation is reported, never implied.
            let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let granularity = s(args, "granularity");
            // Same decision as `impact`: a withheld subject answers like a
            // missing one, and the walk below drops withheld dependents rather
            // than reporting ids the caller cannot read.
            if crate::transport::above_actor_clearance(rt, &target) {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no object {target}"),
                    Some("use physis.search or physis.object.list to find the canonical id"),
                );
            }
            if depth > 1 {
                let max_nodes = args
                    .get("max_nodes")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize)
                    .unwrap_or(50);
                // A package question walks in the package domain: the walk
                // itself collapses each hop to its owning package, so
                // `max_nodes` counts packages and a bounded answer cannot be
                // "the first N importing files", which sit in an arbitrary
                // subset of packages.
                let gran = if granularity == "package" {
                    physis_query::WalkGranularity::Package
                } else {
                    physis_query::WalkGranularity::File
                };
                let (mut hits, mut truncated) = rt
                    .engine()
                    .dependents_depth_g(&target, depth, max_nodes, gran);
                // The graph records files; "which crates" is a package
                // question. Rolling up here is what turns a nine-file list
                // into the nine-crate answer the caller asked for.
                //
                // When the walk already answered in the package domain this
                // block is a pass-through: an already-package id is untouched,
                // the same guard that once stopped the workspace-root
                // collapse.
                if granularity == "package" {
                    let engine = rt.engine();
                    let mut seen: std::collections::BTreeSet<String> = Default::default();
                    let mut rolled: Vec<(String, u32)> = Vec::new();
                    for (id, hop) in hits.drain(..) {
                        // A package/dep id is already at package granularity.
                        // Rolling it up again sent it through `package_of`,
                        // where the workspace root package (empty directory
                        // prefix) matched everything and collapsed six
                        // dependents into one.
                        let already_package = id.starts_with("package:") || id.starts_with("dep:");
                        let key = if already_package {
                            id.clone()
                        } else {
                            engine.package_of(&id).unwrap_or_else(|| id.clone())
                        };
                        if seen.insert(key.clone()) {
                            rolled.push((key, hop));
                        }
                        if rolled.len() >= max_nodes {
                            truncated = true;
                            break;
                        }
                    }
                    rolled.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
                    hits = rolled;
                }
                // A dependent the caller cannot read is not a dependent it can
                // count: the walk is filtered, not the rendered answer.
                hits.retain(|(id, _)| !crate::transport::above_actor_clearance(rt, id));
                let rows: Vec<serde_json::Value> = hits
                    .iter()
                    .map(|(id, hop)| json!({"target": target, "dependent": id, "hop": hop}))
                    .collect();
                let display: Vec<String> = hits
                    .iter()
                    .map(|(id, hop)| {
                        format!("{}{id}", "  ".repeat((*hop as usize).saturating_sub(1)))
                    })
                    .collect();
                let mut out = rows_tool(
                    json!({
                        "target": target,
                        "depth": depth,
                        "truncated": truncated,
                        "count": hits.len(),
                    }),
                    rows,
                    display,
                );
                if truncated {
                    out.structured["note"] = json!(format!(
                        "stopped at max_nodes={max_nodes}; raise it or lower depth for a complete walk"
                    ));
                }
                return out;
            }
            let items: Vec<String> = rt
                .engine()
                .depends_on(&target)
                .into_iter()
                .filter(|id| !crate::transport::above_actor_clearance(rt, id))
                .collect();
            let resolution = rt.engine().resolve(&target);
            let mut out =
                rows_tool_strings(json!({"target": target,"resolution": resolution}), items);
            if resolution == physis_query::Resolution::Unresolved {
                out.structured["note"] =
                    json!("target is not an observed object; dependency is UNKNOWN");
                out.text = format!("unresolved target: {target}. Dependency is UNKNOWN; verify the id with physis.search.");
            }
            out
        }

        "physis.federate" => {
            let target = s(args, "target");
            let predicate = s(args, "predicate");
            let Some(pred) = physis_kernel::RelationType::parse(&predicate) else {
                return ToolOutcome::err(format!("unknown predicate: {predicate}"));
            };
            let Some(list) = args.get("roots").and_then(|v| v.as_array()) else {
                return ToolOutcome::err("roots must be an array of directories");
            };
            let roots: Vec<std::path::PathBuf> = list
                .iter()
                .filter_map(|v| v.as_str())
                .map(|p| {
                    let path = std::path::Path::new(p);
                    if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        root.join(path)
                    }
                })
                .collect();
            if roots.len() < 2 {
                return ToolOutcome::err("federate needs at least two roots");
            }
            let cfg = physis_discover::DiscoverConfig::default();
            let snap = match physis_runtime::observe_roots(&roots, &cfg) {
                Ok(snap) => snap,
                Err(error) => return ToolOutcome::err(format!("observe roots failed: {error}")),
            };
            let engine = physis_query::QueryEngine::new(&snap);
            let (incoming, outgoing) = engine.neighbors_oriented(&target, pred);
            let count = incoming.len() + outgoing.len();
            let text = format!(
                "{count} edge(s) for {target} --{predicate}-- across {} root(s)",
                roots.len()
            );
            ToolOutcome::ok(
                json!({
                    "target": target, "edge": predicate, "roots": roots.len(),
                    "count": count, "incoming": incoming, "outgoing": outgoing,
                }),
                text,
            )
        }
        "physis.navigate" => {
            let r = physis_agent::navigate(rt, &s(args, "target"));
            rows_tool_strings(json!({"target": s(args,"target")}), r.items)
        }

        "physis.explain" => {
            // WO-6: surface the interpretation trace the runtime already
            // produces via `answer_traced`. `verbose` is accepted for
            // compatibility; the trace is returned whenever available.
            let verbose = args
                .get("verbose")
                .map(|v| v.as_bool().unwrap_or(false))
                .unwrap_or(false);
            let question = s(args, "question");
            let (items, trace) = rt.answer_traced(&question, 20);
            let tokens: usize = items.iter().map(|x| physis_query::count_tokens(x)).sum();
            let mut o = rows_tool_strings(
                json!({"question": question,
                       "backend": "deterministic:pattern-match",
                       "verbose": verbose,
                       "tokens": tokens}),
                items,
            );
            o.structured["interpretation_trace"] = match trace {
                Some(t) => serde_json::json!({"available": true, "trace": t}),
                None => {
                    serde_json::json!({"available": false, "reason": "no interpretation trace produced"})
                }
            };
            o
        }

        "physis.tests_for" => {
            let r = physis_agent::tests_for(rt, &s(args, "target"));
            rows_tool_strings(json!({"target": s(args,"target")}), r.items)
        }

        "physis.nav.query" => {
            let query = s(args, "query");
            let limit = n(args, "limit", 10);
            // find -> for each hit, its incident edges: "what surrounds this".
            let search = search_structured(rt, &query, limit, &[]);
            let mut places: Vec<Value> = Vec::new();
            for h in &search.hits {
                let rels: Vec<Value> = rt.snap.edges.iter()
                    .filter(|r| r.source.0 == h.object_id || r.target.0 == h.object_id)
                    .take(12)
                    .map(|r| json!({"row": format!("{} --{}--> {}", r.source.0, r.predicate.as_str(), r.target.0),
                        "direction": if r.source.0 == h.object_id { "outgoing" } else { "incoming" }}))
                    .collect();
                places.push(json!({"object_id": h.object_id, "score": h.score, "surrounds": rels}));
            }
            let structured = json!({"query": query, "method": search.method,
                "representation": search.representation, "places": places});
            let text = places
                .iter()
                .map(|p| {
                    let id = p["object_id"].as_str().unwrap_or("");
                    let surr = p["surrounds"].as_array().map(|a| a.len()).unwrap_or(0);
                    format!("{id}: {surr} incident edge(s)")
                })
                .collect::<Vec<_>>()
                .join("\n");
            ToolOutcome::ok(structured, text)
        }
        "physis.rerank" => {
            let query = s(args, "query");
            let candidates: Vec<String> = args
                .get("candidates")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if candidates.is_empty() {
                return ToolOutcome::err("candidates array must not be empty");
            }
            // Embed the reranker so a binary built in a worktree (or installed
            // outside the repo) still has the script. The remote side has the
            // model; the local side has the code.
            let script = include_str!("../../../../../scripts/rerank.py");
            let script = script.split("\nif __name__").next().unwrap_or(script);
            let out = std::process::Command::new("ssh")
                .args([
                    "omo",
                    "source ~/miniconda/etc/profile.d/conda.sh && conda activate base && python3 -",
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn();
            match out {
                Err(_) => ToolOutcome::err(
                    "rerank requires ssh access to omo (sentence-transformers not installed locally)",
                ),
                Ok(mut child) => {
                    use std::io::Write;
                    let payload = serde_json::json!({ "query": query, "candidates": candidates });
                    let payload_json = serde_json::to_string(&payload).unwrap();
                    let payload_literal = serde_json::to_string(&payload_json).unwrap();
                    let program = format!(
                        "{script}\nimport io, sys, json\nsys.stdin = io.StringIO({payload_literal})\nmain()\n"
                    );
                    child
                        .stdin
                        .take()
                        .unwrap()
                        .write_all(program.as_bytes())
                        .unwrap();
                    let output = child.wait_with_output().unwrap();
                    if output.status.success() {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        match serde_json::from_str::<Vec<serde_json::Value>>(&stdout) {
                            Ok(ranked) => {
                                let text = ranked
                                    .iter()
                                    .map(|r| {
                                        let c = r["candidate"].as_str().unwrap_or("");
                                        let sc = r["score"].as_f64().unwrap_or(0.0);
                                        format!("{sc:.4}  {c}")
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ToolOutcome::ok(
                                    serde_json::json!({ "ranked": ranked }),
                                    text,
                                )
                            }
                            Err(_) => ToolOutcome::err("rerank: invalid JSON response"),
                        }
                    } else {
                        ToolOutcome::err(format!(
                            "rerank failed: {}",
                            String::from_utf8_lossy(&output.stderr)
                        ))
                    }
                }
            }
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Refuse a context target the caller cannot address: withheld, ambiguous or
/// absent. The refusal names the target; `None` means the object is live and
/// visible. Shared by `physis.context` and `physis.context.set`.
fn context_target_refusal(rt: &physis_runtime::Runtime, target: &str) -> Option<ToolOutcome> {
    if crate::transport::above_actor_clearance(rt, target) {
        return Some(ToolOutcome::err_code(
            ErrorCode::NotFound,
            format!("unresolved context target `{target}`: the world has no such object"),
            Some("resolve the id first (physis.search / physis.object.list)"),
        ));
    }
    match rt.engine().resolve_context_target(target) {
        physis_query::TargetResolution::Observed(_)
        | physis_query::TargetResolution::Resolved { .. } => None,
        physis_query::TargetResolution::Ambiguous(matches) => Some(ToolOutcome::err(format!(
            "unresolved context target `{target}`: the tail matches several files \
             ({}) — spell the target the way the world carries it. Resolve the id \
             first (`physis.search` / `physis.object.list`).",
            matches.join(", ")
        ))),
        physis_query::TargetResolution::Absent => Some(ToolOutcome::err(format!(
            "unresolved context target `{target}`: the world has no such object, so \
             nothing can be said about its neighbourhood. Resolve the id first \
             (`physis.search` / `physis.object.list`); a wrong kind prefix is the \
             usual cause."
        ))),
    }
}

/// The canonical identity a context target names, used only to notice two
/// spellings of one object in a set. The packet is still compiled from the
/// spelling the caller gave, so `resolved_from` survives.
fn context_identity(rt: &physis_runtime::Runtime, target: &str) -> String {
    if rt.snap.entities.contains_key(target) {
        return target.to_string();
    }
    match rt.engine().resolve_context_target(target) {
        // `to` is the file path the tail resolved to, without its kind prefix.
        physis_query::TargetResolution::Resolved { to, .. } => format!("file:{to}"),
        _ => match rt.engine().find(target).as_slice() {
            [one] => one.id.0.clone(),
            // Several matches or none: the identity stays the spelling; a set
            // must not silently collapse fuzzy targets.
            _ => target.to_string(),
        },
    }
}

/// The entity ids one packet row names. Relation rows are
/// `"{source} --PREDICATE--> {target}"` (some with a ` (note)` suffix); other
/// rows are either one id or free text (git bodies), whose id-shaped tokens
/// are the only part that can be attributed. Returns no ids for a row that
/// names none, which leaves it visible — this filter removes rows it can
/// prove name a withheld object, it does not guess.
fn row_ids(row: &str) -> Vec<&str> {
    if let Some((source, rest)) = row.split_once(" --") {
        // A `[via package …]` annotation is not part of the source id; left
        // attached, no id lookup ever matches and the row reads as clean.
        let source = source.split(" [via package ").next().unwrap_or(source);
        let target = rest
            .split_once("--> ")
            .map(|(_, target)| target)
            .unwrap_or(rest);
        let target = target.split(" (").next().unwrap_or(target);
        return vec![source, target];
    }
    if row.contains(':') {
        return vec![row];
    }
    row.split_whitespace().filter(|t| t.contains(':')).collect()
}

/// A packet is a set of id lists, so every section is filtered the same way as
/// one graph read: a section naming a withheld object is that object's
/// existence. Applied to the packet, not to the answer. Rows are compared by
/// the ids they name (see [`row_ids`]), because a relation row is not an id
/// itself — the first version filtered whole rows, which no id ever matched.
fn hide_withheld_sections(rt: &physis_runtime::Runtime, packet: &mut physis_query::ContextPacket) {
    let visible = |rows: Vec<String>| {
        rows.into_iter()
            .filter(|row| {
                !row_ids(row)
                    .into_iter()
                    .any(|id| crate::transport::above_actor_clearance(rt, id))
            })
            .collect::<Vec<_>>()
    };
    packet.defined_in = visible(std::mem::take(&mut packet.defined_in));
    packet.depends_on = visible(std::mem::take(&mut packet.depends_on));
    packet.used_by = visible(std::mem::take(&mut packet.used_by));
    packet.related_tests = visible(std::mem::take(&mut packet.related_tests));
    packet.recent_changes = visible(std::mem::take(&mut packet.recent_changes));
    packet.changed_in = visible(std::mem::take(&mut packet.changed_in));
    // relevant_files rows are bare paths (`EntityId::key`), not full ids, and
    // the class table is keyed by full id: ask about `file:{path}` or the
    // filter never fires on this section.
    packet.relevant_files = std::mem::take(&mut packet.relevant_files)
        .into_iter()
        .filter(|path| !crate::transport::above_actor_clearance(rt, &format!("file:{path}")))
        .collect();
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.as_of"
            | "physis.context"
            | "physis.context.set"
            | "physis.context_stats"
            | "physis.dependencies"
            | "physis.explain"
            | "physis.explore"
            | "physis.find"
            | "physis.nav.query"
            | "physis.federate"
            | "physis.navigate"
            | "physis.pack"
            | "physis.read"
            | "physis.rerank"
            | "physis.route"
            | "physis.search"
            | "physis.tests_for"
            | "physis.values"
            | "physis.subject"
            | "physis.score"
            | "physis.series"
            | "physis.attribution"
            | "physis.accuracy"
            | "physis.impact"
    )
}

/// Resolve a denotation or live id to the live entity key (exact,
/// else the entity whose original it is — boundary resolution,
/// same rule as claim endpoints).
fn live_id_for(snap: &physis_query::Snapshot, needle: &str) -> Option<String> {
    if snap.entities.contains_key(needle) {
        return Some(needle.to_string());
    }
    snap.entities
        .keys()
        .find(|k| snap.original_id(k) == needle)
        .cloned()
}

/// `physis.opaque.mint`: derive the handle for a held entity.
/// Unknown entities refuse — minting must not invent denotations.
pub(crate) fn opaque_mint(
    snap: &physis_query::Snapshot,
    entity: &str,
    salt: &str,
) -> Result<Value, String> {
    let live = live_id_for(snap, entity)
        .ok_or_else(|| format!("unknown entity (not held by this world): {entity}"))?;
    let handle = physis_kernel::opaque::handle_of(snap.original_id(&live), salt);
    Ok(json!({ "handle": handle, "entity": live, "salt": salt }))
}

/// `physis.opaque.resolve`: handle → original id. Side-map first,
/// then canonical scan; collisions refuse rather than guess.
pub(crate) fn opaque_resolve(snap: &physis_query::Snapshot, handle: &str) -> Result<Value, String> {
    if let Some(orig) = snap.opaque_ids.get(handle) {
        return Ok(json!({ "handle": handle, "id": orig }));
    }
    let mut originals: Vec<&str> = Vec::new();
    for k in snap.entities.keys() {
        let orig = snap.original_id(k);
        if physis_kernel::opaque::handle_of(orig, "") == handle && !originals.contains(&orig) {
            originals.push(orig);
        }
    }
    match originals.len() {
        0 => Err(format!("unknown handle: {handle}")),
        1 => Ok(json!({ "handle": handle, "id": originals[0] })),
        _ => Err(format!(
            "ambiguous handle {handle}: {} entities collide",
            originals.len()
        )),
    }
}

/// `physis.opaque.inspect`: kind + predicate counts + seq range.
/// Structure only: the JSON carries the live id the caller already
/// supplied (or its handle), never a denotation for handle inputs.
pub(crate) fn opaque_inspect(snap: &physis_query::Snapshot, id: &str) -> Result<Value, String> {
    let live = live_id_for(snap, id)
        .ok_or_else(|| format!("unknown id (not held by this world): {id}"))?;
    let ent = &snap.entities[&live];
    let mut out: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut inn: std::collections::BTreeMap<&str, usize> = Default::default();
    for e in &snap.edges {
        if e.source.0 == live {
            *out.entry(e.predicate.as_str()).or_default() += 1;
        }
        if e.target.0 == live {
            *inn.entry(e.predicate.as_str()).or_default() += 1;
        }
    }
    let mut seq_min: Option<u64> = None;
    let mut seq_max: Option<u64> = None;
    for o in &snap.observations {
        if o.subject == live {
            seq_min = Some(seq_min.map_or(o.seq, |m| m.min(o.seq)));
            seq_max = Some(seq_max.map_or(o.seq, |m| m.max(o.seq)));
        }
    }
    Ok(json!({
        "id": live, "kind": ent.kind, "out": out, "in": inn,
        "seq_min": seq_min, "seq_max": seq_max,
    }))
}

/// BFS over derived snapshot edges from `subject`: the fastest honest answer
/// to "if this breaks, what is downstream". Deterministic (scan + BTreeSet).
pub fn new_nodes(
    snap: &physis_query::Snapshot,
    depth: usize,
    subject: &str,
) -> Vec<(String, usize, String)> {
    let mut adj: std::collections::BTreeMap<&str, Vec<(&str, &str)>> = Default::default();
    for e in &snap.edges {
        adj.entry(&e.source.0)
            .or_default()
            .push((e.target.0.as_str(), e.predicate.as_str()));
    }
    let mut chain = Vec::new();
    let mut seen = std::collections::BTreeSet::from([subject]);
    let mut frontier = vec![subject];
    for hop in 1..=depth {
        let mut next = Vec::new();
        for cur in &frontier {
            if let Some(edges) = adj.get(cur) {
                for (target, pred) in edges {
                    if seen.insert(*target) {
                        chain.push(((*target).to_string(), hop, (*pred).to_string()));
                        next.push(*target);
                    }
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    chain
}

#[cfg(test)]
mod new_nodes_tests {
    use super::*;

    #[test]
    fn bfs_walks_downstream_edges_deterministically() {
        // b derives from a; c derives from b; plus a→c (same depth); empty a→a self-edge.
        let snap = physis_query::Snapshot {
            edges: vec![
                physis_kernel::Relation {
                    source: physis_kernel::EntityId("a".to_string()),
                    predicate: physis_kernel::RelationType::Calls,
                    target: physis_kernel::EntityId("b".to_string()),
                    confidence: 1.0,
                    provenance: vec![1],
                    derivation: None,
                    temporal: physis_kernel::TemporalValidity::permanent(),
                },
                physis_kernel::Relation {
                    source: physis_kernel::EntityId("b".to_string()),
                    predicate: physis_kernel::RelationType::Calls,
                    target: physis_kernel::EntityId("c".to_string()),
                    confidence: 1.0,
                    provenance: vec![1],
                    derivation: None,
                    temporal: physis_kernel::TemporalValidity::permanent(),
                },
            ],
            ..Default::default()
        };
        let nodes = new_nodes(&snap, 3, "a");
        // Walks downstream only (never back to "a").
        for (id, _, _) in &nodes {
            assert!(id == "b" || id == "c");
        }
        assert!(!nodes.is_empty());
    }

    #[test]
    fn clearance_rows_are_compared_by_the_ids_they_name() {
        assert_eq!(
            row_ids("file:a.rs --DEPENDS_ON--> symbol:src/b.rs::go"),
            vec!["file:a.rs", "symbol:src/b.rs::go"]
        );
        assert_eq!(
            row_ids(
                "symbol:src/a.rs::f --MAY_CALL--> symbol:src/b.rs::g (dispatch: receiver unnamed)"
            ),
            vec!["symbol:src/a.rs::f", "symbol:src/b.rs::g"]
        );
        assert_eq!(row_ids("symbol:src/a.rs::f"), vec!["symbol:src/a.rs::f"]);
        // Git bodies are free text: no id to attribute, so the row stays.
        assert_eq!(row_ids("abcdef12 fix the thing"), Vec::<&str>::new());
    }

    #[test]
    fn empty_snapshot_yields_empty_chain() {
        let snap = physis_query::Snapshot::default();
        assert!(new_nodes(&snap, 3, "nope:x").is_empty());
    }

    fn opaque_fixture() -> physis_query::Snapshot {
        use physis_kernel::EntityId;
        use physis_query::Entity;
        let mut snap = physis_query::Snapshot::default();
        for (kind, path) in [("symbol", "src/a.py::run"), ("symbol", "src/b.py::helper")] {
            let id = EntityId::new(kind, path);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: path.into(),
                    evidence: Vec::new(),
                },
            );
        }
        snap.edges.push(physis_kernel::Relation {
            source: EntityId::new("symbol", "src/a.py::run"),
            predicate: physis_kernel::RelationType::Calls,
            target: EntityId::new("symbol", "src/b.py::helper"),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
        snap.apply_opaque("");
        snap
    }

    #[test]
    fn opaque_mint_resolve_inspect_roundtrip_under_renaming() {
        let snap = opaque_fixture();
        // Mint by canonical denotation resolves to the live handle.
        let minted = opaque_mint(&snap, "symbol:src/b.py::helper", "").unwrap();
        let handle = minted["handle"].as_str().unwrap().to_string();
        assert!(handle.starts_with("Ω-"), "{minted}");
        // Resolve maps back to the original denotation.
        let resolved = opaque_resolve(&snap, &handle).unwrap();
        assert_eq!(resolved["id"], "symbol:src/b.py::helper");
        // Inspect by handle: structure only, no denotation leaks.
        let inspected = opaque_inspect(&snap, &handle).unwrap();
        let text = serde_json::to_string(&inspected).unwrap();
        assert!(!text.contains("helper"), "inspect leaked name: {text}");
        assert_eq!(inspected["kind"], "symbol");
        assert_eq!(inspected["in"]["CALLS"], 1);
        // Unknowns refuse.
        assert!(opaque_mint(&snap, "symbol:nope.py::x", "").is_err());
        assert!(opaque_resolve(&snap, "Ω-000000000000").is_err());
        assert!(opaque_inspect(&snap, "Ω-000000000000").is_err());
    }
}
