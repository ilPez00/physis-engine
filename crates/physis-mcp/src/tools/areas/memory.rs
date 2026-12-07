//! What the system remembers and recalls: observations, history, prediction.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use physis_config::env::Env;
use physis_kernel::Observation;
use serde_json::json;
use serde_json::Value;

use super::super::{n, observation_rows, rows_to_values, rows_tool, s};
use crate::schema::{ErrorCode, ToolOutcome};

/// Whether a row may be shown to a caller with this clearance rank.
///
/// Unclassified rows stay visible (the log predates `class`). A classified row
/// is shown only to callers at or above its class, and a caller that names no
/// clearance is treated as `internal`: measured over real HTTP, "absent means
/// unfiltered" returned every `restricted` company row to an anonymous caller,
/// which makes classification decorative. Imported company rows are
/// `restricted` at intake, so they are withheld by default.
///
/// Takes the folded class rank of the object, not the label on the row: a copy
/// of a classified record inherits its class (`physis_query::class_ranks`), and
/// an unrecognized label stays `u8::MAX`, which no caller reaches.
pub(crate) fn clearance_allows(class: Option<u8>, caller: Option<u8>) -> bool {
    class.is_none_or(|class| class <= caller.unwrap_or(1))
}

fn rank_of(level: &str) -> u8 {
    match level.to_ascii_lowercase().as_str() {
        "public" => 0,
        "internal" => 1,
        "restricted" => 2,
        "secret" => 3,
        _ => 1,
    }
}

/// MC03b polling defaults for `physis.changes`. The ceiling is deliberately
/// wider than the commercial surface's 200: this tool is also the research
/// path, and an explicit large read should stay one argument away.
const DEFAULT_CHANGES_ROWS: u64 = 20;
const MAX_CHANGES_LIMIT: u64 = 5000;
const SUBJECT_CAP: usize = 256;
const DEFAULT_BODY_CAP: usize = 2000;
const MIN_BODY_CAP: u64 = 100;
const MAX_BODY_CAP: u64 = 4096;

/// Cut `s` to at most `max` bytes without splitting a character, reporting
/// whether anything was removed so a cut is always visible to the caller.
fn cap_utf8(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_owned(), false);
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    (s[..cut].to_owned(), true)
}

/// The one executor for MCP terminal effects: gate, confine, run, log the fact.
///
/// The gate is `PHYSIS_ALLOW_TERMINAL=1` and it stays first. Confinement is the
/// same bubblewrap sandbox the CLI uses — a missing sandbox, a failed namespace
/// setup or a refused secret-mask scan is a typed refusal. There is no
/// unconfined fallback on this path, and no retry without the sandbox.
fn terminal_run(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    args: &Value,
    env: &dyn Env,
    bwrap: &std::path::Path,
) -> ToolOutcome {
    // Gated, loopback-only developer terminal: argv, no shell unless the
    // caller asks for `bash -lc`. Requires PHYSIS_ALLOW_TERMINAL=1 *and* the
    // sandbox; every command is logged as run:<argv> with its exit code, never
    // its output.
    if env.get_or("PHYSIS_ALLOW_TERMINAL", "") != "1" {
        return ToolOutcome::err_code(
            ErrorCode::Refused,
            "terminal disabled: restart the engine with PHYSIS_ALLOW_TERMINAL=1 (loopback only)",
            Some("execution is additionally bubblewrap-confined; both the opt-in and the sandbox are required"),
        );
    }
    let cmd: Vec<String> = args
        .get("cmd")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if cmd.is_empty() || cmd[0].trim().is_empty() {
        return ToolOutcome::err("cmd is required: an argv array, e.g. [\"git\", \"status\"]");
    }
    let timeout = args
        .get("timeout_s")
        .and_then(|v| v.as_u64())
        .unwrap_or(20)
        .clamp(1, 120);
    // Declared post-conditions are parsed BEFORE the command runs, so a
    // malformed spec refuses with no side effect. The command itself runs
    // outside `physis-act`, so a false postcondition is reported after the
    // fact, never prevented — the same limit `physis act check` states.
    let specs = |key: &str| -> Vec<String> {
        args.get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let predicates = match physis_act::verifier::predicates_from_specs(
        &specs("expect_present"),
        &specs("expect_absent"),
        &specs("expect_content"),
        &specs("expect_count"),
    ) {
        Ok(predicates) => predicates,
        Err(error) => {
            return ToolOutcome::err_code(
                ErrorCode::InvalidArgument,
                format!("invalid postcondition: {error}"),
                Some(
                    "expect_content takes PATH=TEXT; expect_count takes PATH=N or PATH~SUBSTR=N. Nothing was run.",
                ),
            )
        }
    };
    // One executor, one guarantee: the command either runs inside the
    // bubblewrap sandbox or it does not run at all.
    let outcome = match physis_runtime::run_confined_at(
        root,
        &cmd,
        std::time::Duration::from_secs(timeout),
        bwrap,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            return ToolOutcome::err_code(
                ErrorCode::Refused,
                format!(
                    "refused: terminal execution requires bubblewrap confinement and it is unavailable ({error}). There is no unconfined fallback."
                ),
                Some(
                    "install bubblewrap at /usr/bin/bwrap; this engine never runs the command unconfined",
                ),
            );
        }
    };
    let code = outcome.exit_code.unwrap_or(-1);
    let timed_out = outcome.timed_out;
    // A truncated stream is withheld whole rather than returned half-read, the
    // same rule the CLI path applies before recording anything.
    let withheld = "[output truncated and withheld]";
    let stdout = if outcome.stdout_truncated {
        withheld.to_string()
    } else {
        outcome.stdout
    };
    let stderr = if outcome.stderr_truncated {
        withheld.to_string()
    } else {
        outcome.stderr
    };
    let paths = physis_store::StorePaths::for_tree(root);
    let argv = cmd.join(" ");
    let obs = Observation::new("mcp", format!("run:{argv}"))
        .with_body(format!(
            "exit={code} timed_out={timed_out} argv={}",
            argv.replace(' ', "_")
        ))
        .prop("kind", "run".to_string())
        .prop("class", "internal".to_string())
        .prop("confined", "bubblewrap".to_string());
    if let Ok(saved) = physis_store::append_observation(&paths, obs) {
        std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .push(saved);
    }
    let mut structured = json!({"argv": cmd, "exit": code, "timed_out": timed_out,
        "confined": "bubblewrap", "stdout": stdout, "stderr": stderr});
    let mut text = format!("exit {code}{}", if timed_out { " (timed out)" } else { "" });
    let mut is_error = false;
    if !predicates.is_empty() {
        let engine = physis_act::ActEngine::new(root);
        let outcomes: Vec<_> = predicates
            .iter()
            .map(|predicate| engine.evaluate(predicate))
            .collect();
        let verdict = physis_act::ActEngine::verdict_for(&outcomes);
        structured["postcondition"] = json!({
            "verdict": verdict.as_str(),
            "checks": outcomes
                .iter()
                .map(|o| json!({
                    "predicate": o.predicate.describe(),
                    "verdict": o.verdict.as_str(),
                    "detail": o.detail,
                }))
                .collect::<Vec<_>>(),
        });
        // The command ran; a broken contract is still not a success.
        is_error = verdict != physis_act::verifier::Verdict::Pass;
        text.push_str(&format!("; postcondition {}", verdict.as_str()));
    }
    ToolOutcome {
        structured,
        text,
        is_error,
        notification: None,
    }
}

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.changes" => {
            let since = args.get("since_seq").and_then(|v| v.as_u64()).unwrap_or(0);
            // `limit` is a hint, and a hint that silently disagrees with the
            // caller is worse than no hint. It used to fall through
            // `as_u64()` — which yields `None` for every float, string, null
            // and negative — straight to the default, so asking for 2^64
            // returned 200 rows and reported nothing wrong. Reject instead.
            let limit = match args.get("limit") {
                None => DEFAULT_CHANGES_ROWS as usize,
                Some(v) => match v.as_u64() {
                    Some(n) if (1..=MAX_CHANGES_LIMIT).contains(&n) => n as usize,
                    _ => {
                        return ToolOutcome::err_code(
                            ErrorCode::InvalidArgument,
                            "limit must be an integer between 1 and 5000",
                            Some("omit limit for the default of 20"),
                        )
                    }
                },
            };
            let include_bodies = args
                .get("include_bodies")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Machine-readable props (min/max/unit/ref …) on request: the log
            // is the only truth, so a consumer that needs the declared values
            // must be able to read them without re-parsing prose bodies.
            let include_props = args
                .get("include_props")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // As-of reads: `until_seq` bounds the window's top so a caller can
            // ask what was true at a past moment. History is append-only; a
            // late correction appears only as a newer row, never as an edit.
            let until_seq = args
                .get("until_seq")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::MAX);
            let body_cap = args
                .get("body_cap")
                .and_then(|v| v.as_u64())
                .map(|n| n.clamp(MIN_BODY_CAP, MAX_BODY_CAP) as usize)
                .unwrap_or(DEFAULT_BODY_CAP);
            let source_filter = s(args, "source");
            // In a partial world even unclassified rows are withheld: a
            // scanner may have copied classified source content into them.
            let clearance_filter = args.get("clearance").and_then(|c| c.as_str());
            let partial_world = crate::transport::partial_world();
            let mut clr_rank = clearance_filter.map(rank_of);
            if let Some((_, rank)) = crate::transport::current_actor() {
                clr_rank = Some(clr_rank.map_or(rank, |requested| requested.min(rank)));
            }
            let mut withheld_by_clearance = 0usize;
            // `since_seq` is a resume position and stays inclusive, exactly as the
            // cursor has always been documented. Duplicate `seq` values are
            // handled by never cutting a page inside a run of them (below), not
            // by changing what the cursor means — a caller that resumes at
            // `next_seq` must not re-read the row it just read.
            let matching: Vec<&Observation> = rt
                .snap
                .observations
                .iter()
                .filter(|o| o.seq >= since && o.seq <= until_seq)
                .filter(|o| {
                    // Authority comes from the object's folded class, not from
                    // the label on this copy: a row that copied a restricted
                    // record inherits it (see `physis_query::class_ranks`).
                    let class = rt.snap.class_of(&o.subject);
                    let keep = if partial_world {
                        // A partial world shows only what declares a class at
                        // or below the caller; no declared class is withheld.
                        class
                            .zip(clr_rank)
                            .is_some_and(|(class, rank)| class <= rank)
                    } else {
                        clearance_allows(class, clr_rank)
                    };
                    let source_matches = source_filter.is_empty() || o.source.0 == source_filter;
                    // Don't turn the aggregate withheld count into a source lookup.
                    if !keep && (partial_world || source_matches) {
                        withheld_by_clearance += 1;
                    }
                    keep && source_matches
                })
                .collect();
            // Never split a run of rows that share a seq. Legacy and merged logs
            // carry duplicates; cutting a page in the middle of one and then
            // resuming at `last + 1` steps over the rest of the run and loses
            // those rows for good. So `limit` bounds the page loosely and a run
            // is always returned whole.
            let mut end = limit.min(matching.len());
            if end < matching.len() {
                let boundary = matching[end - 1].seq;
                while end < matching.len() && matching[end].seq == boundary {
                    end += 1;
                }
            }
            let page: Vec<&Observation> = matching[..end].to_vec();
            let rows: Vec<Value> = page
                .iter()
                .map(|o| {
                    // The subject is capped even in summary mode: "everything
                    // since seq" with unbounded subjects is how a summary page
                    // becomes a context problem again.
                    let (subject, subject_cut) = cap_utf8(&o.subject, SUBJECT_CAP);
                    let mut row = json!({
                        "seq": o.seq,
                        "at": o.at.to_rfc3339(),
                        "source": o.source.0,
                        "subject": subject,
                        "produced_by": o.produced_by,
                    });
                    if let Some(c) = o.props.get("class") {
                        row["class"] = json!(c);
                    }
                    if let Some(r) = o.props.get("ref") {
                        row["ref"] = json!(r);
                    }
                    for key in [
                        "supersedes",
                        "field",
                        "as_of",
                        "method",
                        "precision",
                        "quote",
                    ] {
                        if let Some(v) = o.props.get(key) {
                            row[key] = json!(v);
                        }
                    }
                    if include_props {
                        row["props"] = json!(o.props.clone());
                    }
                    if subject_cut {
                        row["subject_bytes"] = json!(o.subject.len());
                        row["subject_truncated"] = json!(true);
                    }
                    if include_bodies {
                        if o.body.len() <= body_cap {
                            row["body"] = json!(o.body);
                        } else {
                            let (body, _) = cap_utf8(&o.body, body_cap);
                            row["body"] = json!(body);
                            row["body_bytes"] = json!(o.body.len());
                            row["truncated"] = json!(true);
                        }
                    }
                    row
                })
                .collect();
            let display = rows
                .iter()
                .map(|r| {
                    format!(
                        "#{} [{}] {}",
                        r["seq"].as_u64().unwrap_or(0),
                        r["source"].as_str().unwrap_or(""),
                        r["subject"].as_str().unwrap_or("")
                    )
                })
                .collect();
            // The next cursor is the seq to resume from, so polling is exact
            // rather than offset-guessing. It is safe even though a run of
            // duplicate seqs can be returned whole: the page above never ends
            // inside a run, so `last + 1` never steps over one.
            let next_seq = page.last().map(|o| o.seq + 1).unwrap_or(since);
            let matching_len = matching.len();
            let has_more = matching_len > page.len();
            // Optional read audit: a query that withheld rows leaves a receipt
            // (who asked is the actor field of the machine, which is exactly why
            // this is evidence and not access control). Off by default so
            // polling agents do not fill the log; PHYSIS_AUDIT=1 turns it on.
            let audit_enabled =
                !partial_world && physis_config::env::system().get_or("PHYSIS_AUDIT", "") == "1";
            let visible_highest_seq = matching.last().map(|o| o.seq);
            let mut audit_seq: Option<u64> = None;
            if audit_enabled && withheld_by_clearance > 0 {
                let (audit_actor, actor_rank) =
                    crate::transport::current_actor().unwrap_or(("anonymous".to_string(), 0));
                let obs = Observation::new(
                    "read",
                    format!("read:{}", clearance_filter.unwrap_or("none")),
                )
                .with_body(format!(
                    "actor={} actor_rank={} source={} since_seq={} until_seq={} withheld={}",
                    audit_actor.replace(' ', "_"),
                    actor_rank,
                    if source_filter.is_empty() {
                        "all"
                    } else {
                        &source_filter
                    },
                    since,
                    if until_seq == u64::MAX { 0 } else { until_seq },
                    withheld_by_clearance
                ))
                .prop("kind", "read".to_string())
                .prop("class", "internal".to_string());
                let paths = physis_store::StorePaths::for_tree(root);
                if let Ok(saved) = physis_store::append_observation(&paths, obs) {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    audit_seq = Some(saved.seq);
                }
            }
            let mut o = rows_tool(
                json!({
                    "since_seq": since,
                    "until_seq": until_seq,
                    "next_seq": next_seq,
                    "has_more": has_more,
                    "matching": matching_len,
                    "withheld_by_clearance": withheld_by_clearance,
                    "audit_enabled": audit_enabled,
                    "audit_seq": audit_seq,
                    "highest_seq": if partial_world { visible_highest_seq } else { rt.snap.observations.last().map(|o| o.seq) },
                    "note": "observations are recorded facts, not certified truth",
                }),
                rows,
                display,
            );
            if partial_world {
                o.structured["partial_world"] = json!(true);
            } else {
                o.structured["revision"] =
                    json!(rt.snap.revision.as_deref().unwrap_or("uncommitted"));
            }
            o.structured["changes"] = o.structured["rows"].clone();
            o
        }

        "physis.pipelines" => {
            // Ingestion pipeline registry derived from the log itself: what
            // sources fed this world, how much, when last, who produced it.
            // Counts are observations, not truth — the note says so.
            use std::collections::{BTreeMap, BTreeSet};
            // (rows, bytes, last_seq, last_day, sources, producers)
            type SourceStats = (usize, u64, u64, String, BTreeSet<String>, BTreeSet<String>);
            let mut m: BTreeMap<String, SourceStats> = BTreeMap::new();
            for o in &rt.snap.observations {
                let e = m.entry(o.source.0.clone()).or_insert_with(|| {
                    (
                        0,
                        o.seq,
                        o.seq,
                        String::new(),
                        BTreeSet::new(),
                        BTreeSet::new(),
                    )
                });
                e.0 += 1;
                e.1 = e.1.min(o.seq);
                e.2 = e.2.max(o.seq);
                e.3 = o.at.to_rfc3339();
                if let Some(p) = &o.produced_by {
                    e.4.insert(p.clone());
                }
                if let Some(c) = o.props.get("class") {
                    e.5.insert(c.clone());
                }
            }
            // Latest expectation per source (append-only: newer wins).
            let mut expectations: BTreeMap<String, (f64, Option<String>)> = BTreeMap::new();
            for o in &rt.snap.observations {
                if let Some(src) = o.subject.strip_prefix("pipeline-expect:") {
                    let mut cad = None;
                    let mut owner = None;
                    for t in o.body.split_whitespace() {
                        if let Some(v) = t.strip_prefix("cadence_h=") {
                            cad = v.parse::<f64>().ok();
                        } else if let Some(v) = t.strip_prefix("owner=") {
                            owner = Some(v.to_string());
                        }
                    }
                    if let Some(c) = cad {
                        expectations.insert(src.to_string(), (c, owner));
                    }
                }
            }
            let rows: Vec<Value> = m
                .iter()
                .map(|(source, (n, first, last, last_at, producers, classes))| {
                    // Expectations are world data too: a `pipeline-expect:`
                    // observation names the cadence and owner. The stale verdict
                    // is derived here, so a UI cannot quietly disagree with the
                    // engine about whether a source is late.
                    let exp = expectations.get(source.as_str());
                    let parsed = chrono::DateTime::parse_from_rfc3339(last_at).ok();
                    let age_h = parsed.map(|d| {
                        let age =
                            chrono::Utc::now().signed_duration_since(d.with_timezone(&chrono::Utc));
                        (age.num_minutes() as f64) / 60.0
                    });
                    let stale = match (exp, age_h) {
                        (Some((cad, _)), Some(a)) => Some(a > *cad),
                        _ => None,
                    };
                    json!({
                        "source": source,
                        "observations": n,
                        "first_seq": first,
                        "last_seq": last,
                        "last_at": last_at,
                        "age_h": age_h,
                        "producers": producers,
                        "classes": classes,
                        "expected_cadence_h": exp.map(|e| e.0),
                        "owner": exp.and_then(|e| e.1.clone()),
                        "stale": stale,
                    })
                })
                .collect();
            let text = rows
                .iter()
                .map(|r| {
                    format!(
                        "{}: {} obs · seq {}..{} · last {}",
                        r["source"].as_str().unwrap_or(""),
                        r["observations"],
                        r["first_seq"],
                        r["last_seq"],
                        r["last_at"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>();
            let mut o = rows_tool(
                json!({
                    "sources": m.len(),
                    "observations": rt.snap.observations.len(),
                    "highest_seq": rt.snap.observations.last().map(|o| o.seq),
                    "note": "counts are the append-only log, not certified truth",
                }),
                rows,
                text,
            );
            o.structured["pipelines"] = o.structured["rows"].clone();
            o
        }

        "physis.task.plan" => {
            // Append-only task planning: every call writes a task:<id> row;
            // the latest row per id is the current state (status/assignee/...).
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let status = args
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() && status.is_empty() {
                return ToolOutcome::err("pass text (create) or status (update)");
            }
            if !status.is_empty() && !["open", "done", "blocked"].contains(&status.as_str()) {
                return ToolOutcome::err("status must be open|done|blocked");
            }
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    format!("t{ms}")
                });
            let mut body = format!("id={id}");
            for key in ["assignee", "store", "text", "status"] {
                if let Some(v) = args.get(key).and_then(|v| v.as_str()) {
                    let v = v.trim().replace(' ', "_");
                    if !v.is_empty() {
                        body.push_str(&format!(" {key}={v}"));
                    }
                }
            }
            if let Some(due) = args.get("due_days").and_then(|v| v.as_u64()) {
                body.push_str(&format!(" due_days={due}"));
            }
            let obs = Observation::new("mcp", format!("task:{id}"))
                .with_body(body)
                .prop("kind", "task".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "id": id, "status": if status.is_empty() { "open" } else { status.as_str() }}),
                        format!("#{} task {id} recorded", saved.seq),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.document.ingest" => {
            // Text documents enter the log as ordinary observations. The
            // body is bounded: a document is ingested, not pasted whole.
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() || text.is_empty() {
                return ToolOutcome::err("name and text are required");
            }
            let capped: String = text.chars().take(16_000).collect();
            let mut obs = Observation::new("mcp", format!("doc:{name}"))
                .with_body(capped.clone())
                .prop("kind", "document".to_string())
                .prop("class", "internal".to_string())
                .prop("bytes", capped.len().to_string());
            if let Some(tag) = args
                .get("tag")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
            {
                obs = obs.prop("tag", tag.trim().to_string());
            }
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "name": name, "bytes": capped.len(), "truncated": text.chars().count() > 16_000}),
                        format!(
                            "#{} document {name} ingested ({} bytes)",
                            saved.seq,
                            capped.len()
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.sanctions.ingest" => {
            // Paste-to-log ingest for OpenSanctions-style CSV rows: one listed
            // entity per row, kind mapped from the schema column. Duplicates are
            // re-observed, never merged; the log stays append-only.
            let csv = s(args, "csv");
            let dataset = args
                .get("dataset")
                .and_then(|v| v.as_str())
                .unwrap_or("opensanctions")
                .to_string();
            if csv.trim().is_empty() {
                return ToolOutcome::err("csv is required");
            }
            let parse_csv_line = |line: &str, delim: char| -> Vec<String> {
                let mut out = Vec::new();
                let mut cur = String::new();
                let mut quoted = false;
                let mut chars = line.chars().peekable();
                while let Some(c) = chars.next() {
                    match c {
                        '"' if quoted => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                cur.push('"');
                            } else {
                                quoted = false;
                            }
                        }
                        '"' => quoted = true,
                        c if c == delim && !quoted => out.push(std::mem::take(&mut cur)),
                        c => cur.push(c),
                    }
                }
                out.push(cur);
                out
            };
            let mut delim = ',';
            let header_line = csv.lines().next().unwrap_or("");
            if header_line.matches(';').count() > header_line.matches(',').count() {
                delim = ';';
            }
            let mut lines = csv.lines().collect::<Vec<_>>();
            if !header_line.to_lowercase().contains("name")
                && !header_line.to_lowercase().contains("schema")
            {
                // no header: synthesize one
                return ToolOutcome::err(
                    "csv must include a header row with at least id, name and schema columns",
                );
            }
            let header = parse_csv_line(lines.remove(0), delim);
            let col = |names: &[&str]| -> Option<usize> {
                header.iter().position(|h| {
                    let h = h.trim().to_lowercase();
                    names.iter().any(|n| h.contains(n))
                })
            };
            let c_id = col(&["id"]);
            let c_name = col(&["name"]);
            let c_schema = col(&["schema"]);
            if c_id.is_none() || c_name.is_none() || c_schema.is_none() {
                return ToolOutcome::err("header must contain id, name and schema columns");
            }
            let (c_id, c_name, c_schema) = (c_id.unwrap(), c_name.unwrap(), c_schema.unwrap());
            let c_countries = col(&["countr"]);
            let c_topics = col(&["topic"]);
            let mut entities = 0usize;
            let mut sanctions = 0usize;
            let mut skipped = 0usize;
            let paths = physis_store::StorePaths::for_tree(root);
            let mut observations: Vec<Observation> = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let row = parse_csv_line(line, delim);
                let cell = |idx: usize| -> String {
                    row.get(idx)
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default()
                };
                let id = cell(c_id);
                let sch = cell(c_schema).to_lowercase();
                let name = cell(c_name);
                if id.is_empty() {
                    skipped += 1;
                    continue;
                }
                let countries = c_countries
                    .map(cell)
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "—".into());
                let topics = c_topics
                    .map(cell)
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "—".into());
                let kind_row = match sch.as_str() {
                    "person" => "person".to_string(),
                    "organization" | "legalentity" | "company" => "org".to_string(),
                    "vessel" => "vessel".to_string(),
                    "aircraft" => "aircraft".to_string(),
                    "sanction" => "sanction".to_string(),
                    "" => {
                        skipped += 1;
                        continue;
                    }
                    other => other.to_string(),
                };
                let parts: Vec<&str> = sch.split_whitespace().collect();
                let _ = parts;
                let _ = i;
                if kind_row == "sanction" {
                    sanctions += 1;
                    let entity_col = col(&["entity"]);
                    let entity_id = entity_col
                        .map(cell)
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| "none".into());
                    let program = topics.clone();
                    observations.push(
                        Observation::new("sanctions", format!("sanction:{id}"))
                            .with_body(format!(
                                "entity:{} program:{}",
                                entity_id.replace(' ', "_"),
                                program.replace(' ', "_")
                            ))
                            .prop("kind", "sanction".to_string())
                            .prop("class", "public".to_string())
                            .prop("dataset", dataset.clone()),
                    );
                } else {
                    entities += 1;
                    observations.push(
                        Observation::new("sanctions", format!("entity:{id}"))
                            .with_body(format!(
                                "name:{} kind:{} countries:{} topics:{}",
                                name.replace(' ', "_"),
                                kind_row,
                                countries.replace(' ', "_"),
                                topics.replace(' ', "_")
                            ))
                            .prop("kind", kind_row.clone())
                            .prop("class", "public".to_string())
                            .prop("name", name.clone())
                            .prop("dataset", dataset.clone()),
                    );
                }
            }
            match physis_store::append_observations(&paths, observations).map(|s| s.len()) {
                Ok(written) => ToolOutcome::ok(json!({"written": written, "entities": entities,
                    "sanctions": sanctions, "skipped": skipped, "dataset": dataset}),
                    format!("ingested: {} listed row(s) from {dataset} ({} entities, {} sanctions, {} skipped)", written, entities, sanctions, skipped)),
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.act_verify" => {
            // Plan vs actual in one world: a plan:<id> row is compared with
            // effective values (typed corrections count). Missing store values
            // are unverifiable, never under — a bad planner is not a free win.
            let plan = s(args, "plan").trim().to_string();
            let id = if plan.starts_with("plan:") {
                plan
            } else {
                format!("plan:{plan}")
            };
            let tol_pct = args
                .get("tolerance_pct")
                .and_then(|v| v.as_f64())
                .unwrap_or(5.0);
            let mut expected_visits = None;
            let mut expected_opportunity = None;
            let mut stops: Vec<String> = Vec::new();
            for o in &rt.snap.observations {
                if o.subject == id {
                    for t in o.body.split_whitespace() {
                        if let Some(v) = t.strip_prefix("expected_visits=") {
                            expected_visits = v.parse::<usize>().ok();
                        } else if let Some(v) = t.strip_prefix("expected_opportunity=") {
                            expected_opportunity = v.parse::<f64>().ok();
                        } else if let Some(v) = t.strip_prefix("stops=") {
                            stops = v
                                .split(',')
                                .filter(|x| !x.is_empty())
                                .map(String::from)
                                .collect();
                        }
                    }
                    break;
                }
            }
            let (Some(expected_visits), Some(expected_opportunity)) =
                (expected_visits, expected_opportunity)
            else {
                return ToolOutcome::err(format!(
                    "plan {id} lacks expected_visits/expected_opportunity rows"
                ));
            };
            let mut blockers: Vec<String> = Vec::new();
            let mut actual_visits = 0usize;
            let mut actual_opportunity = 0.0f64;
            for stop in &stops {
                let ev = rt.effective_values(stop, None);
                let get = |f: &'static str| {
                    ev.fields
                        .iter()
                        .find(|x| x.field == f)
                        .and_then(|x| x.value.parse::<f64>().ok())
                };
                let (visit, sales, potential) = (
                    get("last_visit_days"),
                    get("sales_90d"),
                    get("potential_90d"),
                );
                match (visit, sales, potential) {
                    (Some(v), Some(s), Some(p)) => {
                        if v <= 7.0 {
                            actual_visits += 1;
                        }
                        actual_opportunity += (p - s).max(0.0);
                    }
                    _ => blockers.push(format!("{} has no verifiable values", stop)),
                }
            }
            let tol = (tol_pct / 100.0) * expected_opportunity.abs().max(1.0);
            let verdict = if !blockers.is_empty() {
                "unverifiable"
            } else if actual_visits < expected_visits {
                "under"
            } else if actual_visits > expected_visits {
                "over"
            } else if (actual_opportunity - expected_opportunity).abs() <= tol {
                "met"
            } else if actual_opportunity < expected_opportunity {
                "under"
            } else {
                "over"
            };
            let obs = Observation::new("mcp", format!("plan-verdict:{id}"))
                .with_body(format!(
                    "verdict={verdict} expected_visits={expected_visits} actual_visits={actual_visits} expected_opportunity={expected_opportunity:.2} actual_opportunity={actual_opportunity:.2} tolerance={tol:.2}"
                ))
                .prop("kind", "plan-verdict".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(root);
            let seq = physis_store::append_observation(&paths, obs)
                .map(|s| s.seq)
                .unwrap_or(0);
            ToolOutcome::ok(json!({"plan": id, "verdict": verdict,
                "expected_visits": expected_visits, "actual_visits": actual_visits,
                "expected_opportunity": expected_opportunity, "actual_opportunity": actual_opportunity,
                "tolerance": tol, "missing": blockers, "seq": seq}),
                format!("PLAN {id} — {verdict} (expected {expected_visits}/{:.2}, actual {actual_visits}/{:.2})", expected_opportunity, actual_opportunity))
        }

        "physis.event.put" => {
            // Dated event with a subject: the ingredient attribution needs.
            // `at` is the event's real time; seq stays append order.
            let subject = s(args, "subject").trim().to_string();
            let kind = args
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("event")
                .trim()
                .to_string();
            let text = s(args, "text");
            let at = args
                .get("at")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if subject.is_empty() || text.trim().is_empty() {
                return ToolOutcome::err("subject and text are required");
            }
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let mut obs = Observation::new("mcp", format!("event:{ms}"))
                .with_body(format!(
                    "{} kind={}",
                    text.replace(' ', "_"),
                    kind.replace(' ', "_")
                ))
                .prop("kind", "event".to_string())
                .prop("class", "internal".to_string())
                .prop("event_subject", subject.clone())
                .prop("event_kind", kind.clone());
            if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&at) {
                obs.at = parsed.with_timezone(&chrono::Utc);
            } else if let Ok(date) = chrono::NaiveDate::parse_from_str(&at, "%Y-%m-%d") {
                if let Some(dt) = date.and_hms_opt(12, 0, 0) {
                    obs.at = chrono::DateTime::from_naive_utc_and_offset(dt, chrono::Utc);
                }
            }
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "subject": subject, "kind": kind,
                        "at": saved.at.to_rfc3339()}),
                        format!("#{} event {kind} for {subject}", saved.seq),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.series.put" => {
            // Time series row: one observation per (series subject, period).
            // `at` may be backdated (real event time); `seq` stays append order.
            let subject = s(args, "subject").trim().to_string();
            let period = s(args, "period").trim().to_string();
            let kpi = args
                .get("kpi")
                .and_then(|v| v.as_str())
                .unwrap_or("value")
                .trim()
                .to_string();
            let value = args.get("value").and_then(|v| v.as_f64());
            let as_of = args
                .get("at")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let source = args
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("ingest")
                .trim()
                .to_string();
            let (Some(value), false) = (value, subject.is_empty() || period.is_empty()) else {
                return ToolOutcome::err("subject, period and value are required");
            };
            let mut obs = Observation::new("series", format!("series:{subject}:{period}"))
                .with_body(format!(
                    "value={value}{}",
                    if as_of.is_empty() {
                        String::new()
                    } else {
                        format!(" as_of={as_of}")
                    }
                ))
                .prop("kind", "series".to_string())
                .prop("class", "internal".to_string())
                .prop("kpi", kpi.clone())
                .prop("period", period.clone())
                .prop("series_subject", subject.clone())
                .prop("source_note", source);
            if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&as_of) {
                obs.at = parsed.with_timezone(&chrono::Utc);
            } else if let Ok(date) = chrono::NaiveDate::parse_from_str(&as_of, "%Y-%m-%d") {
                if let Some(dt) = date.and_hms_opt(12, 0, 0) {
                    obs.at = chrono::DateTime::from_naive_utc_and_offset(dt, chrono::Utc);
                }
            }
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "subject": subject, "period": period,
                        "kpi": kpi, "value": value, "at": saved.at.to_rfc3339()}),
                        format!("#{} {subject} {period} {kpi}={value}", saved.seq),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.operator.put" => {
            // Domain operator vocabulary: preconditions are declared once, the
            // preview evaluates them against effective values. No shell, no
            // hidden defaults — the operator is a row.
            let name = s(args, "name").trim().to_string();
            let subject = s(args, "subject").trim().to_string();
            let preconditions: Vec<String> = args
                .get("preconditions")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if name.is_empty() || subject.is_empty() {
                return ToolOutcome::err("name and subject are required");
            }
            let cost_eur = args.get("cost_eur").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let lead_days = args.get("lead_days").and_then(|v| v.as_u64()).unwrap_or(0);
            let authority = args
                .get("authority")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let reversible = args
                .get("reversible")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let description = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .replace(' ', "_");
            let effects: Vec<String> = args
                .get("effects")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|x| x.trim().replace(' ', "")))
                        .collect()
                })
                .unwrap_or_default();
            let body = format!(
                "subject={subject} preconditions={} effects={} cost_eur={cost_eur} lead_days={lead_days} authority={} reversible={reversible} description={description}",
                preconditions.iter().map(|c| c.replace(' ', "")).collect::<Vec<_>>().join(";"),
                effects.join(";"),
                if authority.is_empty() { "none" } else { &authority }
            );
            let obs = Observation::new("mcp", format!("operator:{name}"))
                .with_body(body)
                .prop("kind", "operator".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "operator": name, "subject": subject,
                        "preconditions": preconditions, "effects": effects, "cost_eur": cost_eur, "lead_days": lead_days}),
                        format!(
                            "#{} operator {name} declared ({} precondition(s))",
                            saved.seq,
                            preconditions.len()
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.goal.set" => {
            // Goals are observations like everything else: goal:<kpi>:<subject>
            // with target/floor. Scoring is a derivation (physis.score), so a
            // changed target is a new row, never an edit.
            let subject = s(args, "subject").trim().to_string();
            let kpi = args
                .get("kpi")
                .and_then(|v| v.as_str())
                .unwrap_or("sales_90d")
                .trim()
                .to_string();
            let target = args.get("target").and_then(|v| v.as_f64());
            let floor = args.get("floor").and_then(|v| v.as_f64());
            let period = args
                .get("period")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let Some(target) = target else {
                return ToolOutcome::err("target is required (number, in the kpi's unit)");
            };
            if subject.is_empty() || kpi.is_empty() {
                return ToolOutcome::err("subject and kpi are required");
            }
            if target <= 0.0 {
                return ToolOutcome::err("target must be > 0");
            }
            let floor = floor.unwrap_or(target * 0.9);
            if floor < 0.0 || floor > target {
                return ToolOutcome::err("floor must be between 0 and target");
            }
            let body = format!(
                "target={target} floor={floor}{}",
                if period.is_empty() {
                    String::new()
                } else {
                    format!(" period={period}")
                }
            );
            let obs = Observation::new("mcp", format!("goal:{kpi}:{subject}"))
                .with_body(body)
                .prop("kind", "goal".to_string())
                .prop("class", "internal".to_string())
                .prop("kpi", kpi.clone());
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "subject": subject, "kpi": kpi,
                        "target": target, "floor": floor}),
                        format!(
                            "#{} goal {kpi}={target} (floor {floor}) for {subject}",
                            saved.seq
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.actor.manage" => {
            // Actor tokens live in .physis-next/actors.json (mode 600). Add,
            // rotate and remove without editing the file by hand; list masks
            // tokens. A generated token is returned exactly once.
            let op = s(args, "op");
            let actor = args
                .get("actor")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let clearance = args
                .get("clearance")
                .and_then(|v| v.as_str())
                .unwrap_or("internal")
                .to_string();
            if !["public", "internal", "restricted", "secret"].contains(&clearance.as_str()) {
                return ToolOutcome::err("clearance must be public|internal|restricted|secret");
            }
            let path = root.join(".physis-next").join("actors.json");
            let mut map: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let token_from_urandom = || -> Option<String> {
                use std::io::Read;
                let mut buf = [0u8; 16];
                std::fs::File::open("/dev/urandom")
                    .ok()?
                    .read_exact(&mut buf)
                    .ok()?;
                Some(buf.iter().map(|b| format!("{b:02x}")).collect())
            };
            let masked = |t: &str| {
                if t.len() <= 6 {
                    "••••".to_string()
                } else {
                    format!("{}…{}", &t[..4], &t[t.len() - 2..])
                }
            };
            match op.as_str() {
                "list" => {
                    let rows: Vec<Value> = map.iter().map(|(tok, v)| {
                        json!({"actor": v.get("actor").and_then(|a| a.as_str()).unwrap_or("?"),
                            "clearance": v.get("clearance").and_then(|a| a.as_str()).unwrap_or("internal"),
                            "token": masked(tok)})
                    }).collect();
                    ToolOutcome::ok(
                        json!({"actors": rows, "file": path.display().to_string()}),
                        format!("{} actor token(s)", rows.len()),
                    )
                }
                "add" | "rotate" => {
                    if actor.is_empty() {
                        return ToolOutcome::err("actor is required");
                    }
                    let token = args
                        .get("token")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(token_from_urandom)
                        .unwrap_or_else(|| format!("tok-{actor}"));
                    if op == "rotate" {
                        map.retain(|_, v| {
                            v.get("actor").and_then(|a| a.as_str()) != Some(actor.as_str())
                        });
                    }
                    map.insert(
                        token.clone(),
                        json!({"actor": actor, "clearance": clearance}),
                    );
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if let Err(e) = std::fs::write(
                        &path,
                        serde_json::to_string_pretty(&map).unwrap_or_default(),
                    ) {
                        return ToolOutcome::err(format!("write failed: {e}"));
                    }
                    let _ = std::fs::set_permissions(
                        &path,
                        std::os::unix::fs::PermissionsExt::from_mode(0o600),
                    );
                    ToolOutcome::ok(
                        json!({"op": op, "actor": actor, "clearance": clearance,
                        "token": token, "file": path.display().to_string(),
                        "note": "the token is shown once; the engine reads this file at startup"}),
                        format!("{op}: token for {actor} (shown once)"),
                    )
                }
                "remove" => {
                    if actor.is_empty() {
                        return ToolOutcome::err("actor is required");
                    }
                    let before = map.len();
                    map.retain(|_, v| {
                        v.get("actor").and_then(|a| a.as_str()) != Some(actor.as_str())
                    });
                    if map.len() == before {
                        return ToolOutcome::err(format!("no token for actor {actor}"));
                    }
                    if let Err(e) = std::fs::write(
                        &path,
                        serde_json::to_string_pretty(&map).unwrap_or_default(),
                    ) {
                        return ToolOutcome::err(format!("write failed: {e}"));
                    }
                    let _ = std::fs::set_permissions(
                        &path,
                        std::os::unix::fs::PermissionsExt::from_mode(0o600),
                    );
                    ToolOutcome::ok(
                        json!({"op": "remove", "actor": actor, "remaining": map.len()}),
                        format!("removed {actor}"),
                    )
                }
                _ => ToolOutcome::err("op must be list|add|rotate|remove"),
            }
        }

        "physis.settings.set" => {
            // Local settings file (never the log): API keys and provider
            // details are secrets; observations are forever. Values are never
            // echoed back — the answer names the key, not the bytes.
            let key = s(args, "key").trim().to_string();
            let value = match args.get("value") {
                Some(Value::String(v)) => v.clone(),
                Some(v) => v.to_string(),
                None => return ToolOutcome::err("value is required"),
            };
            if key.is_empty()
                || key.len() > 80
                || !key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            {
                return ToolOutcome::err("key must be 1..80 chars of [a-z0-9._-]");
            }
            let path = root.join(".physis-next").join("settings.json");
            let mut map: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            map.insert(key.clone(), Value::String(value));
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let write = std::fs::write(
                &path,
                serde_json::to_string_pretty(&map).unwrap_or_default(),
            );
            let _ = std::fs::set_permissions(
                &path,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            );
            match write {
                Ok(_) => ToolOutcome::ok(
                    json!({"key": key, "saved": true, "file": path.display().to_string(),
                    "note": "stored outside the observation log; secrets are never returned"}),
                    format!("{key} saved"),
                ),
                Err(e) => ToolOutcome::err(format!("settings write failed: {e}")),
            }
        }

        "physis.cache_economics" => {
            // Cache economics from W1 context receipts: runs, hits, hit rate,
            // selected tokens and the saved tokens the cache reported. All token
            // numbers are heuristic estimates, labelled as such.
            let mut runs = 0usize;
            let mut hits = 0usize;
            let mut selected_tokens = 0u64;
            let mut saved_tokens = 0u64;
            let mut invalidated = 0usize;
            for o in &rt.snap.observations {
                if o.props
                    .get("kind")
                    .map(|k| k == "context-receipt")
                    .unwrap_or(false)
                {
                    runs += 1;
                    let mut kv = std::collections::BTreeMap::new();
                    for t in o.body.split_whitespace() {
                        if let Some((k, v)) = t.split_once('=') {
                            kv.insert(k, v);
                        }
                    }
                    if kv.get("cache_hit") == Some(&"true") {
                        hits += 1;
                    }
                    if let Some(v) = kv
                        .get("selected_tokens")
                        .and_then(|v| v.parse::<u64>().ok())
                    {
                        selected_tokens += v;
                    }
                    if let Some(v) = kv.get("saved_tokens").and_then(|v| v.parse::<u64>().ok()) {
                        saved_tokens += v;
                    }
                    if kv.get("invalidated").map(|v| *v != "none").unwrap_or(false) {
                        invalidated += 1;
                    }
                }
            }
            let hit_rate = if runs > 0 {
                hits as f64 / runs as f64
            } else {
                0.0
            };
            ToolOutcome::ok(json!({"receipts": runs, "cache_hits": hits,
                "hit_rate": hit_rate, "selected_tokens": selected_tokens,
                "saved_tokens": saved_tokens, "invalidated": invalidated,
                "note": "token numbers are heuristic estimates from compile receipts, not provider billing"}),
                format!("CACHE — {runs} receipt(s), {hits} hit(s) ({:.0}%), ~{} selected tok, ~{} saved tok, {} invalidated",
                    hit_rate * 100.0, selected_tokens, saved_tokens, invalidated))
        }

        "physis.learning" => {
            // W2 telemetry without pretending: count the evidence rows the
            // deterministic loop already writes. Promotion stays a separate,
            // explicit act; this is the ledger of what exists.
            let mut transitions = 0usize;
            let mut transition_outcomes: std::collections::BTreeMap<String, usize> =
                Default::default();
            let mut runs = 0usize;
            let mut verdicts: std::collections::BTreeMap<String, usize> = Default::default();
            let mut receipts = 0usize;
            let mut negative = 0usize;
            for o in &rt.snap.observations {
                if o.subject.starts_with("transition:") {
                    transitions += 1;
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&o.body) {
                        let outcome = v
                            .get("outcome")
                            .and_then(|x| x.as_str())
                            .unwrap_or("unknown");
                        *transition_outcomes.entry(outcome.to_string()).or_insert(0) += 1;
                    }
                }
                if o.subject.starts_with("run:") {
                    runs += 1;
                }
                if o.subject.starts_with("plan-verdict:") {
                    let v = o
                        .body
                        .split_whitespace()
                        .find_map(|t| t.strip_prefix("verdict="))
                        .unwrap_or("unknown")
                        .to_string();
                    if v == "met" {
                    } else {
                        negative += 1;
                    }
                    *verdicts.entry(v).or_insert(0) += 1;
                }
                if o.props
                    .get("kind")
                    .map(|k| k == "context-receipt")
                    .unwrap_or(false)
                {
                    receipts += 1;
                }
            }
            ToolOutcome::ok(json!({"transitions": transitions,
                "transition_outcomes": transition_outcomes, "runs": runs,
                "plan_verdicts": verdicts, "negative_verdicts": negative,
                "context_receipts": receipts,
                "note": "counts are observations; no promotion or inference happened here"}),
                format!("LEARNING — {transitions} transition row(s), {runs} run(s), {} verdict(s) ({} not met), {receipts} context receipt(s)",
                    verdicts.values().sum::<usize>(), negative))
        }

        "physis.confidence" => {
            // Item 9: what kind of number is this. Aggregate the worst declared
            // method/precision over the rows for a subject; missing props are
            // `unknown`, never assumed exact.
            let subject = s(args, "subject");
            if subject.trim().is_empty() {
                return ToolOutcome::err("subject is required");
            }
            let method_rank = |m: &str| match m {
                "measured" => 0,
                "reported" => 1,
                "modelled" => 2,
                "negotiated" => 3,
                "estimate" => 4,
                _ => 5,
            };
            let precision_rank = |p: &str| match p {
                "exact" => 0,
                "band" => 1,
                "rounded" => 2,
                _ => 3,
            };
            let mut worst_method: Option<String> = None;
            let mut worst_precision: Option<String> = None;
            let mut as_of: Option<String> = None;
            let mut unit: Option<String> = None;
            let mut basis: Option<String> = None;
            for o in &rt.snap.observations {
                if o.subject != subject {
                    continue;
                }
                if let Some(m) = o.props.get("method") {
                    if m != "unknown"
                        && worst_method
                            .as_ref()
                            .map(|w| method_rank(m) > method_rank(w))
                            .unwrap_or(true)
                    {
                        worst_method = Some(m.clone());
                    }
                }
                if let Some(p) = o.props.get("precision") {
                    if p != "unknown"
                        && worst_precision
                            .as_ref()
                            .map(|w| precision_rank(p) > precision_rank(w))
                            .unwrap_or(true)
                    {
                        worst_precision = Some(p.clone());
                    }
                }
                if as_of.is_none() {
                    if let Some(a) = o.props.get("as_of") {
                        if a != "none" {
                            as_of = Some(a.clone());
                        }
                    }
                }
                if unit.is_none() {
                    unit = o.props.get("unit").cloned();
                }
                if basis.is_none() {
                    basis = o.props.get("basis").cloned();
                }
            }
            let method = worst_method.unwrap_or_else(|| "unknown".into());
            let precision = worst_precision.unwrap_or_else(|| "unknown".into());
            let tier = match (method.as_str(), precision.as_str()) {
                ("measured", "exact") => "high",
                ("reported", "exact") => "medium",
                ("measured", _) | ("reported", "band") => "medium",
                ("estimate", _) | (_, "rounded") | ("unknown", _) => "low",
                _ => "low",
            };
            ToolOutcome::ok(
                json!({"subject": subject, "method": method,
                "precision": precision, "as_of": as_of, "unit": unit, "basis": basis, "tier": tier}),
                format!(
                    "{subject}: method={method} precision={precision} as_of={} tier={tier}",
                    as_of.unwrap_or_else(|| "unknown".into())
                ),
            )
        }

        "physis.settings.get" => {
            let path = root.join(".physis-next").join("settings.json");
            let map: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let secret = |k: &str| {
                let k = k.to_ascii_lowercase();
                k.contains("key")
                    || k.contains("token")
                    || k.contains("secret")
                    || k.contains("password")
                    || k.contains("url")
            };
            let rows: Vec<Value> = map
                .iter()
                .map(|(k, v)| {
                    let shown = if secret(k) {
                        "•••• (set)".to_string()
                    } else {
                        v.as_str().unwrap_or("").to_string()
                    };
                    json!({"key": k, "value": shown, "secret": secret(k)})
                })
                .collect();
            ToolOutcome::ok(
                json!({"settings": rows, "file": path.display().to_string()}),
                format!("{} setting(s)", rows.len()),
            )
        }

        "physis.link.assert" => {
            // Asserted link, not a folded relation: the engine's vocabulary is
            // closed, so a user-created edge is recorded as its own row and
            // drawn as dashed by the UI. No false typed-graph claim.
            let from = s(args, "from").trim().to_string();
            let to = s(args, "to").trim().to_string();
            let label = s(args, "label").trim().to_string();
            let quote = args
                .get("quote")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(|q| q.chars().take(240).collect::<String>());
            if from.is_empty() || to.is_empty() {
                return ToolOutcome::err("from and to are required");
            }
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let obs = Observation::new("mcp", format!("link:{ms}"))
                .with_body(format!(
                    "from={} to={} label={}",
                    from.replace(' ', "_"),
                    to.replace(' ', "_"),
                    if label.is_empty() {
                        "associated".to_string()
                    } else {
                        label.replace(' ', "_")
                    }
                ))
                .prop("kind", "link".to_string())
                .prop("class", "internal".to_string());
            let obs = if let Some(q) = &quote {
                obs.prop("quote", q.clone())
            } else {
                obs
            };
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "from": from, "to": to,
                        "note": "asserted link (drawn dashed), not a folded relation"}),
                        format!("#{} link {} → {}", saved.seq, from, to),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.harness.list" => {
            let probe_versions = args.get("probe").and_then(|v| v.as_bool()).unwrap_or(false);
            let probes = [
                "bash", "git", "cargo", "node", "npm", "opencode", "hermes", "cline", "claude",
                "codex", "python3",
            ];
            let mut rows: Vec<Value> = probes
                .iter()
                .map(|b| {
                    let found = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(format!("command -v {b}"))
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
                    json!({"harness": b, "path": found, "available": found.is_some(),
                        "modalities": ["text"], "version": Value::Null,
                        "version_probed": false})
                })
                .collect();
            // Delegation targets from the registry: declared capabilities are
            // what the registry says, not a probe. `probe: true` runs
            // `<bin> --version` (bounded) and records the answer, so a fork is
            // verified or reported unverified instead of assumed.
            for (id, bin, found, caps) in physis_registry::available_adapters() {
                let path = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(format!("command -v {bin}"))
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
                let version = if probe_versions && found {
                    physis_agent::run_bounded(bin, &["--version".to_string()], 3)
                        .ok()
                        .and_then(|(status, lines)| {
                            (status.ends_with(":0")).then(|| {
                                lines
                                    .iter()
                                    .find(|l| !l.trim().is_empty())
                                    .cloned()
                                    .unwrap_or_default()
                            })
                        })
                } else {
                    None
                };
                rows.push(json!({
                    "harness": format!("adapter:{id}"),
                    "path": path,
                    "available": found,
                    "capabilities": caps,
                    "modalities": ["text"],
                    "version": version,
                    "version_probed": probe_versions,
                }));
            }
            let text = rows
                .iter()
                .map(|r| {
                    format!(
                        "{} {}{}",
                        r["harness"].as_str().unwrap_or(""),
                        if r["available"].as_bool().unwrap_or(false) {
                            "available"
                        } else {
                            "missing"
                        },
                        r["version"]
                            .as_str()
                            .map(|v| format!(" ({})", v.chars().take(60).collect::<String>()))
                            .unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            ToolOutcome::ok(json!({"harnesses": rows}), text)
        }

        "physis.terminal.run" => terminal_run(
            rt,
            root,
            args,
            &physis_config::env::system(),
            std::path::Path::new(physis_runtime::BWRAP),
        ),

        "physis.ontology.edit" => {
            // Arbitrary ontology surgery, world-scoped: edit
            // <world>/.physis/ontology.json (the file Runtime::ontology()
            // loads). Validation runs before the write; a schema that does not
            // pass its own checks is refused instead of half-saved.
            let op = s(args, "op");
            let id = s(args, "id").trim().to_string();
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() || name.is_empty() {
                return ToolOutcome::err("id and name are required");
            }
            let path = root.join(".physis").join("ontology.json");
            let base = physis_ontology::Ontology::load_or_default(path.clone());
            let next = match op.as_str() {
                "add_entity" => {
                    let props: Vec<String> = args
                        .get("props")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["id".into()]);
                    base.entity(&id, &name, props, "entity").finalize()
                }
                "add_relation" => {
                    let from = s(args, "from");
                    let to = s(args, "to");
                    if from.is_empty() || to.is_empty() {
                        return ToolOutcome::err("add_relation requires from and to kinds");
                    }
                    base.relation(&id, &name, &from, &to, "n").finalize()
                }
                _ => return ToolOutcome::err("op must be add_entity or add_relation"),
            };
            let problems = next.problems();
            if !problems.is_empty() {
                return ToolOutcome::err(format!(
                    "refused: the edited schema has {} problem(s): {:?}",
                    problems.len(),
                    problems.iter().take(3).collect::<Vec<_>>()
                ));
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let text = serde_json::to_string_pretty(&next).unwrap_or_default();
            match std::fs::write(&path, text) {
                Ok(_) => ToolOutcome::ok(
                    json!({"id": id, "op": op, "entities": next.entities.len(),
                        "relations": next.relations.len(), "file": path.display().to_string(),
                        "note": "world ontology written; folded edges remain kernel-gated — this vocabulary governs checks/export, not edge derivation"}),
                    format!(
                        "ontology {op}: {id} saved ({} entities, {} relations)",
                        next.entities.len(),
                        next.relations.len()
                    ),
                ),
                Err(e) => ToolOutcome::err(format!("write failed: {e}")),
            }
        }

        "physis.ontology.proposals" => {
            // Vocabulary from usage: group asserted links by (verb, kinds) and
            // propose the relation only after the same claim repeats. The diff
            // is shown before anything is written; promotion itself stays an
            // explicit act (physis.ontology.promote), and its evidence is the
            // link seqs that justified it.
            let min_count = args
                .get("min_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .clamp(2, 10);
            // (verb, from_kind, to_kind) -> seqs + sample endpoints
            // (verb, from_kind, to_kind) -> seqs + sample endpoints
            type RelationGroup = (Vec<u64>, String, String);
            let mut groups: std::collections::BTreeMap<(String, String, String), RelationGroup> =
                std::collections::BTreeMap::new();
            for o in &rt.snap.observations {
                if !o.subject.starts_with("link:") {
                    continue;
                }
                if o.props.get("kind").map(|k| k != "link").unwrap_or(true) {
                    continue;
                }
                let mut from = String::new();
                let mut to = String::new();
                let mut label = String::new();
                for t in o.body.split_whitespace() {
                    if let Some(v) = t.strip_prefix("from=") {
                        from = v.to_string();
                    } else if let Some(v) = t.strip_prefix("to=") {
                        to = v.to_string();
                    } else if let Some(v) = t.strip_prefix("label=") {
                        label = v.replace('_', " ");
                    }
                }
                let kind = |id: &str| {
                    id.split_once(':')
                        .map(|(k, _)| k.to_string())
                        .unwrap_or_default()
                };
                let (fk, tk) = (kind(&from), kind(&to));
                if fk.is_empty() || tk.is_empty() {
                    continue;
                }
                let verb = label.trim().to_ascii_uppercase().replace([' ', '-'], "_");
                let verb = if verb.is_empty() {
                    "ASSOCIATED".to_string()
                } else {
                    verb
                };
                groups
                    .entry((verb, fk, tk))
                    .or_insert_with(|| (Vec::new(), from.clone(), to.clone()))
                    .0
                    .push(o.seq);
            }
            let path = root.join(".physis").join("ontology.json");
            let base = physis_ontology::Ontology::load_or_default(path.clone());
            let resolve = |kind: &str| -> Option<String> {
                base.entities
                    .keys()
                    .find(|id| {
                        id.as_str() == kind
                            || id.split_once(':').map(|(_, k)| k == kind).unwrap_or(false)
                    })
                    .cloned()
            };
            let mut proposals: Vec<Value> = Vec::new();
            for ((verb, fk, tk), (mut evidence, from, to)) in groups {
                evidence.sort_unstable();
                if evidence.len() < min_count as usize {
                    continue;
                }
                let rid = format!("world:{verb}");
                let exists = base.relations.keys().any(|k| k == &rid);
                let (fe, te) = (resolve(&fk), resolve(&tk));
                let (status, diff) = if exists {
                    ("already", format!("= relation {rid} already declared"))
                } else if fe.is_none() || te.is_none() {
                    (
                        "blocked",
                        format!(
                            "+ relation {rid}: refused — kind {} or {} not declared (add_entity first)",
                            fk, tk
                        ),
                    )
                } else {
                    let next = base
                        .clone()
                        .relation(
                            &rid,
                            &verb,
                            fe.as_deref().unwrap_or(""),
                            te.as_deref().unwrap_or(""),
                            "n",
                        )
                        .finalize();
                    let problems = next.problems();
                    if problems.is_empty() {
                        (
                            "ready",
                            format!(
                                "+ relation {rid} ({verb}) {} -> {} [n]  evidence {} link(s)",
                                fe.as_deref().unwrap_or(""),
                                te.as_deref().unwrap_or(""),
                                evidence.len()
                            ),
                        )
                    } else {
                        (
                            "blocked",
                            format!("+ relation {rid}: refused — {} problem(s)", problems.len()),
                        )
                    }
                };
                proposals.push(json!({
                    "verb": verb,
                    "relation": rid,
                    "from_kind": fk,
                    "to_kind": tk,
                    "count": evidence.len(),
                    "evidence": evidence,
                    "sample": {"from": from, "to": to},
                    "status": status,
                    "diff": diff,
                }));
            }
            proposals.sort_by(|a, b| b["count"].as_u64().cmp(&a["count"].as_u64()));
            let text = proposals
                .iter()
                .map(|p| {
                    format!(
                        "[{}] {} {}× {}",
                        p["status"].as_str().unwrap_or(""),
                        p["relation"].as_str().unwrap_or(""),
                        p["count"],
                        p["diff"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            ToolOutcome::ok(
                json!({"proposals": proposals, "min_count": min_count,
                "note": "proposals are derived from repeated asserted links; promotion writes the relation and records the evidence seqs"}),
                if text.is_empty() {
                    "no proposals: no label has repeated enough times".to_string()
                } else {
                    text
                },
            )
        }

        "physis.ontology.promote" => {
            // The "next genius move": promote an asserted link into declared
            // vocabulary. This refuses unless both endpoint kinds exist in the
            // world ontology — a relation may not dangle. The act itself is
            // recorded, so vocabulary growth is audit-able like everything else.
            let from = s(args, "from").trim().to_string();
            let to = s(args, "to").trim().to_string();
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| "associated".to_string());
            if from.is_empty() || to.is_empty() {
                return ToolOutcome::err("from and to are required");
            }
            let kind_of = |id: &str| id.split_once(':').map(|(k, _)| k.to_string());
            let (Some(from_kind), Some(to_kind)) = (kind_of(&from), kind_of(&to)) else {
                return ToolOutcome::err("ids must be <kind>:<key>");
            };
            let path = root.join(".physis").join("ontology.json");
            if !path.exists() {
                return ToolOutcome::err(
                    "no world ontology yet: declare the endpoint kinds first (physis.ontology.edit add_entity)",
                );
            }
            let base = physis_ontology::Ontology::load_or_default(path.clone());
            // Resolve a bare kind ("store") to the declared entity id
            // ("dist:store"), because relations reference entity ids.
            let resolve = |kind: &str| -> Option<String> {
                base.entities
                    .keys()
                    .find(|id| {
                        id.as_str() == kind
                            || id.split_once(':').map(|(_, k)| k == kind).unwrap_or(false)
                    })
                    .cloned()
            };
            let (Some(from_entity), Some(to_entity)) = (resolve(&from_kind), resolve(&to_kind))
            else {
                return ToolOutcome::err(format!(
                    "cannot promote: {} or {} kind is not declared in the world ontology",
                    from_kind, to_kind
                ));
            };
            let evidence: Vec<u64> = args
                .get("evidence")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_u64()).collect())
                .unwrap_or_default();
            let verb = label.to_ascii_uppercase().replace([' ', '-'], "_");
            let rid = format!("world:{verb}");
            let next = base
                .relation(&rid, &verb, &from_entity, &to_entity, "n")
                .finalize();
            let problems = next.problems();
            if !problems.is_empty() {
                return ToolOutcome::err(format!(
                    "refused: {} problem(s): {:?}",
                    problems.len(),
                    problems.iter().take(3).collect::<Vec<_>>()
                ));
            }
            let text = serde_json::to_string_pretty(&next).unwrap_or_default();
            if let Err(e) = std::fs::write(&path, text) {
                return ToolOutcome::err(format!("write failed: {e}"));
            }
            // Evidence row: vocabulary changes are observations like any other.
            let obs = Observation::new("mcp", format!("ontology-change:{rid}"))
                .with_body(format!(
                    "op=promote relation={} from={} to={} asserted={}->{} label={} evidence={}",
                    rid,
                    from_entity,
                    to_entity,
                    from,
                    to,
                    label.replace(' ', "_"),
                    evidence
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                ))
                .prop("kind", "ontology-change".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(root);
            let seq = physis_store::append_observation(&paths, obs)
                .map(|s| s.seq)
                .unwrap_or(0);
            ToolOutcome::ok(
                json!({"relation": rid, "verb": verb, "from": from_kind, "to": to_kind,
                    "evidence": evidence, "count": evidence.len(),
                    "seq": seq, "file": path.display().to_string(),
                    "note": "vocabulary promoted and recorded; folded edge derivation still gated by the kernel"}),
                format!("promoted {from} → {to} as {rid} (recorded #{seq})"),
            )
        }

        "physis.operator.sequence" => {
            // Feasibility chain: evaluate operators in the given order against
            // effective values. No effect simulation yet (stated in the note),
            // so a later step cannot pretend an earlier operator changed state.
            let names: Vec<String> = args
                .get("names")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if names.is_empty() {
                return ToolOutcome::err("names[] is required (operator names in order)");
            }
            let record = args
                .get("record")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut steps: Vec<Value> = Vec::new();
            let mut overall = "feasible";
            let mut scratch: std::collections::BTreeMap<
                String,
                std::collections::BTreeMap<String, f64>,
            > = Default::default();
            for name in &names {
                let mut row = None;
                for o in &rt.snap.observations {
                    if o.subject == format!("operator:{name}") {
                        row = Some(o);
                    }
                }
                let Some(row) = row else {
                    steps.push(json!({"operator": name, "verdict": "unknown"}));
                    overall = "blocked";
                    continue;
                };
                let mut subject = String::new();
                let mut pre_raw = String::new();
                let mut effects_raw = String::new();
                for t in row.body.split_whitespace() {
                    if let Some(v) = t.strip_prefix("subject=") {
                        subject = v.to_string();
                    } else if let Some(v) = t.strip_prefix("preconditions=") {
                        pre_raw = v.to_string();
                    } else if let Some(v) = t.strip_prefix("effects=") {
                        effects_raw = v.to_string();
                    }
                }
                let base = scratch.entry(subject.clone()).or_insert_with(|| {
                    rt.effective_values(&subject, None)
                        .fields
                        .iter()
                        .filter_map(|f| f.value.parse::<f64>().ok().map(|v| (f.field.clone(), v)))
                        .collect()
                });
                let mut blockers: Vec<String> = Vec::new();
                let mut missing: Vec<String> = Vec::new();
                for cond in pre_raw.split(';').filter(|c| !c.is_empty()) {
                    let parsed = if let Some((f, rest)) = cond.split_once(">=") {
                        Some((f, ">=", rest))
                    } else if let Some((f, rest)) = cond.split_once("<=") {
                        Some((f, "<=", rest))
                    } else if let Some((f, rest)) = cond.split_once("==") {
                        Some((f, "==", rest))
                    } else if let Some((f, rest)) = cond.split_once('>') {
                        Some((f, ">", rest))
                    } else if let Some((f, rest)) = cond.split_once('<') {
                        Some((f, "<", rest))
                    } else {
                        None
                    };
                    let Some((field, op, expected)) = parsed else {
                        blockers.push(format!("malformed: {cond}"));
                        continue;
                    };
                    let Some(actual) = base.get(field).copied() else {
                        missing.push(field.to_string());
                        continue;
                    };
                    let ok = match expected.parse::<f64>() {
                        Ok(e) => match op {
                            ">=" => actual >= e,
                            "<=" => actual <= e,
                            ">" => actual > e,
                            "<" => actual < e,
                            "==" => (actual - e).abs() < 1e-9,
                            _ => false,
                        },
                        Err(_) => false,
                    };
                    if !ok {
                        blockers.push(format!("{field}={actual} violates {op} {expected}"));
                    }
                }
                let verdict = if !blockers.is_empty() {
                    "blocked"
                } else if !missing.is_empty() {
                    "unverifiable"
                } else {
                    "feasible"
                };
                if verdict == "feasible" {
                    // Apply declared predicted effects to the scratch state so a
                    // later step sees the world this plan would create.
                    for eff in effects_raw.split(';').filter(|e| !e.is_empty()) {
                        if let Some((field, delta)) = eff.split_once(':') {
                            if let Ok(d) = delta.parse::<f64>() {
                                *base.entry(field.to_string()).or_insert(0.0) += d;
                            }
                        }
                    }
                }
                if verdict == "blocked" {
                    overall = "blocked";
                } else if verdict == "unverifiable" && overall == "feasible" {
                    overall = "unverifiable";
                }
                steps.push(
                    json!({"operator": name, "subject": subject, "verdict": verdict,
                    "blockers": blockers, "missing": missing}),
                );
            }
            let text = format!(
                "OPERATOR SEQUENCE — {overall}\n{}",
                steps
                    .iter()
                    .map(|s| format!(
                        "  {} {} {}",
                        s["operator"].as_str().unwrap_or(""),
                        s["verdict"].as_str().unwrap_or(""),
                        s["blockers"]
                            .as_array()
                            .map(|a| a
                                .iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join("; "))
                            .unwrap_or_default()
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            let mut recorded = json!(null);
            if record {
                let ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let id = format!("plan-sequence:{ms}");
                let obs = Observation::new("mcp", id.clone())
                    .with_body(format!(
                        "sequence={} overall={} steps={} solver=sequence-v1",
                        names.join(","),
                        overall,
                        steps
                            .iter()
                            .map(|s| format!(
                                "{}:{}",
                                s["operator"].as_str().unwrap_or(""),
                                s["verdict"].as_str().unwrap_or("")
                            ))
                            .collect::<Vec<_>>()
                            .join(",")
                    ))
                    .prop("kind", "plan".to_string())
                    .prop("class", "internal".to_string());
                let paths = physis_store::StorePaths::for_tree(root);
                if let Ok(saved) = physis_store::append_observation(&paths, obs) {
                    recorded = json!({"id": id, "seq": saved.seq});
                }
            }
            ToolOutcome::ok(
                json!({"overall": overall, "steps": steps, "recorded": recorded,
                "note": "predicted-state effects applied in order from declared effects; the world is not mutated"}),
                text,
            )
        }

        "physis.operator.preview" => {
            // Feasibility, not prediction: evaluate declared preconditions
            // against effective values; a missing field is `unverifiable`, never
            // a pass. Returns cost/lead/authority/reversibility with the plan.
            let name = s(args, "name");
            if name.trim().is_empty() {
                return ToolOutcome::err("name is required");
            }
            let mut row = None;
            for o in &rt.snap.observations {
                if o.subject == format!("operator:{name}") {
                    row = Some(o);
                }
            }
            let Some(row) = row else {
                return ToolOutcome::err(format!("unknown operator: {name}"));
            };
            let mut subject = String::new();
            let mut pre_raw = String::new();
            let mut cost = 0.0;
            let mut lead = 0u64;
            let mut authority = String::new();
            let mut reversible = true;
            for t in row.body.split_whitespace() {
                if let Some(v) = t.strip_prefix("subject=") {
                    subject = v.to_string();
                } else if let Some(v) = t.strip_prefix("preconditions=") {
                    pre_raw = v.to_string();
                } else if let Some(v) = t.strip_prefix("cost_eur=") {
                    cost = v.parse::<f64>().unwrap_or(0.0);
                } else if let Some(v) = t.strip_prefix("lead_days=") {
                    lead = v.parse::<u64>().unwrap_or(0);
                } else if let Some(v) = t.strip_prefix("authority=") {
                    authority = v.to_string();
                } else if let Some(v) = t.strip_prefix("reversible=") {
                    reversible = v == "true";
                }
            }
            let ev = rt.effective_values(&subject, None);
            let value_of = |field: &str| {
                ev.fields
                    .iter()
                    .find(|f| f.field == field)
                    .map(|f| f.value.clone())
            };
            let mut blockers: Vec<String> = Vec::new();
            let mut unverifiable: Vec<String> = Vec::new();
            for cond in pre_raw.split(';').filter(|c| !c.is_empty()) {
                let (field, op, expected) = if let Some((f, rest)) = cond.split_once(">=") {
                    (f, ">=", rest)
                } else if let Some((f, rest)) = cond.split_once("<=") {
                    (f, "<=", rest)
                } else if let Some((f, rest)) = cond.split_once("==") {
                    (f, "==", rest)
                } else if let Some((f, rest)) = cond.split_once('>') {
                    (f, ">", rest)
                } else if let Some((f, rest)) = cond.split_once('<') {
                    (f, "<", rest)
                } else {
                    blockers.push(format!("malformed precondition: {cond}"));
                    continue;
                };
                let Some(actual) = value_of(field) else {
                    unverifiable.push(format!("{field} missing"));
                    continue;
                };
                let ok = match (actual.parse::<f64>(), expected.parse::<f64>()) {
                    (Ok(a), Ok(e)) => match op {
                        ">=" => a >= e,
                        "<=" => a <= e,
                        ">" => a > e,
                        "<" => a < e,
                        "==" => (a - e).abs() < 1e-9,
                        _ => {
                            blockers.push(format!("unknown operator {op}"));
                            false
                        }
                    },
                    _ => match op {
                        "==" => actual == expected,
                        _ => {
                            blockers.push(format!("non-numeric comparison: {cond}"));
                            false
                        }
                    },
                };
                if !ok {
                    blockers.push(format!("{field}={actual} violates {op} {expected}"));
                }
            }
            let verdict = if !blockers.is_empty() {
                "blocked"
            } else if !unverifiable.is_empty() {
                "unverifiable"
            } else {
                "feasible"
            };
            let text = format!(
                "OPERATOR {name} on {subject} — {verdict}\n  cost €{cost:.2} · lead {lead}d · authority {} · reversible {reversible}\n{}",
                if authority.is_empty() || authority == "none" { "—".to_string() } else { authority.clone() },
                if blockers.is_empty() && unverifiable.is_empty() { "  all preconditions hold".to_string() }
                else {
                    blockers.iter().map(|b| format!("  blocked: {b}")).chain(unverifiable.iter().map(|u| format!("  unverifiable: {u}"))).collect::<Vec<_>>().join("\n")
                }
            );
            ToolOutcome::ok(
                json!({"operator": name, "subject": subject, "verdict": verdict,
                "blockers": blockers, "unverifiable": unverifiable, "cost_eur": cost,
                "lead_days": lead, "authority": authority, "reversible": reversible}),
                text,
            )
        }

        "physis.pipeline.enforce" => {
            // Contract → task: a source past its expectation raises one open
            // task per source (idempotent: an already-open task is skipped).
            // The task is a normal append-only row, so delegation and closure
            // work exactly like hand-made tasks.
            use std::collections::BTreeMap;
            let mut expect: BTreeMap<String, f64> = BTreeMap::new();
            let mut last_at: BTreeMap<String, String> = BTreeMap::new();
            let mut latest_task: BTreeMap<String, String> = BTreeMap::new();
            for o in &rt.snap.observations {
                if let Some(src) = o.subject.strip_prefix("pipeline-expect:") {
                    for t in o.body.split_whitespace() {
                        if let Some(v) = t.strip_prefix("cadence_h=") {
                            if let Ok(c) = v.parse::<f64>() {
                                expect.insert(src.to_string(), c);
                            }
                        }
                    }
                }
                if let Some(id) = o.subject.strip_prefix("task:") {
                    if id.starts_with("stale-") {
                        for t in o.body.split_whitespace() {
                            if let Some(v) = t.strip_prefix("status=") {
                                latest_task.insert(id.replace([':', ' '], "-"), v.to_string());
                            }
                        }
                    }
                }
                let src = o.source.0.clone();
                last_at.insert(src, o.at.to_rfc3339());
            }
            let mut created: Vec<Value> = Vec::new();
            let mut skipped: Vec<String> = Vec::new();
            for (source, cad) in &expect {
                let Some(at) = last_at.get(source) else {
                    continue;
                };
                let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(at) else {
                    continue;
                };
                let age =
                    chrono::Utc::now().signed_duration_since(parsed.with_timezone(&chrono::Utc));
                let age_h = (age.num_minutes() as f64) / 60.0;
                if age_h <= *cad {
                    continue;
                }
                let task_id = format!("stale-{}", source.replace([':', ' '], "-"));
                if latest_task
                    .get(&task_id)
                    .map(|s| s == "open")
                    .unwrap_or(false)
                {
                    skipped.push(source.clone());
                    continue;
                }
                let body = format!(
                    "id={task_id} text=source_{source}_late_({age_h:.1}h_vs_{cad}h) store=none status=open due_days=1"
                );
                let obs = Observation::new("mcp", format!("task:{task_id}"))
                    .with_body(body)
                    .prop("kind", "task".to_string())
                    .prop("class", "internal".to_string());
                let paths = physis_store::StorePaths::for_tree(root);
                match physis_store::append_observation(&paths, obs) {
                    Ok(saved) => {
                        std::sync::Arc::make_mut(&mut rt.snap)
                            .observations
                            .push(saved.clone());
                        created.push(json!({"source": source, "task": task_id, "seq": saved.seq,
                            "age_h": (age_h * 10.0).round() / 10.0, "cadence_h": cad}));
                    }
                    Err(e) => return ToolOutcome::err(format!("task append failed: {e}")),
                }
            }
            ToolOutcome::ok(
                json!({"created": created, "skipped_open": skipped,
                    "note": "one open task per late source; close it with physis.task.plan status=done"}),
                format!(
                    "{} task(s) raised, {} already open",
                    created.len(),
                    skipped.len()
                ),
            )
        }

        "physis.pipeline.expect" => {
            // Record (append-only) the contract a source is held to. The
            // verdict stays derived: `physis.pipelines` compares the newest
            // expectation with the newest observation of that source.
            let source = s(args, "source");
            let cadence = args.get("cadence_h").and_then(|v| v.as_f64());
            let owner = args
                .get("owner")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let Some(cad) = cadence else {
                return ToolOutcome::err("cadence_h is required (hours, > 0)");
            };
            if source.trim().is_empty() {
                return ToolOutcome::err("source is required");
            }
            if !cad.is_finite() || cad <= 0.0 {
                return ToolOutcome::err("cadence_h must be > 0");
            }
            let body = format!(
                "cadence_h={cad} owner={}",
                if owner.is_empty() { "none" } else { &owner }
            );
            let obs = Observation::new("mcp", format!("pipeline-expect:{source}"))
                .with_body(body)
                .prop("kind", "pipeline-expect".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(root);
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({"seq": saved.seq, "source": source, "cadence_h": cad,
                            "owner": if owner.is_empty() { Value::Null } else { json!(owner) },
                            "note": "expectation recorded; physis.pipelines derives the stale verdict"}),
                        format!(
                            "expectation recorded at #{} for {source}: every {cad} h",
                            saved.seq
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }

        "physis.history" => {
            let rows = observation_rows(rt, &s(args, "query"), n(args, "limit", 10));
            let display = rows
                .iter()
                .map(|r| format!("#{} [{}] {}", r.seq, r.source, r.subject))
                .collect::<Vec<_>>();
            let mut o = rows_tool(
                json!({"query": s(args, "query"),
                    "note": "reported observations, not certified truth"}),
                rows_to_values(&rows),
                display,
            );
            // `observations` keeps the historical key; `rows` is the shared
            // list contract other tools now honor.
            o.structured["observations"] = o.structured["rows"].clone();
            o
        }

        "physis.recall" => {
            let query = s(args, "query");
            let limit = n(args, "limit", 50);
            let verify = args
                .get("verify")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let max_age_days = args.get("max_age_days").and_then(|v| v.as_u64());
            let explicit = args.get("semantic").and_then(|v| v.as_bool());
            // Encoder on by default: an absent flag auto-selects the semantic
            // leg when the runtime embedder can answer it, degrading to
            // lexical otherwise; the JSON reports what actually ranked.
            let effective = explicit.unwrap_or(true) && rt.semantic_recall_available();
            if explicit == Some(true) && !rt.semantic_recall_available() {
                return ToolOutcome::err(format!(
                    "semantic recall unavailable: embedder `{}`; build with --features semantic (or unset PHYSIS_EMBEDDER=rp) and set PHYSIS_EMBEDDER=ollama PHYSIS_EMBED_MODEL=nomic-embed-text:latest",
                    rt.embedder_label()
                ));
            }
            let history = args
                .get("history")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let as_of = args.get("as_of").and_then(|v| v.as_u64());
            let page = rt.recall_page(&physis_runtime::RecallSpec {
                query,
                limit,
                verify,
                max_age_days,
                semantic: effective,
                include_superseded: history,
                as_of,
            });
            let text = if page.rows.is_empty() {
                "no remembered outcomes match".to_string()
            } else {
                page.rows
                    .iter()
                    .map(|r| {
                        format!(
                            "#{} {} {} · {}{}{}{}",
                            r.seq,
                            r.outcome,
                            r.actor,
                            r.text,
                            if r.stale.is_empty() {
                                String::new()
                            } else {
                                format!(" · STALE {}", r.stale.join(","))
                            },
                            if r.superseded_by.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    " · SUPERSEDED by {}",
                                    r.superseded_by
                                        .iter()
                                        .map(|s| format!("#{s}"))
                                        .collect::<Vec<_>>()
                                        .join(",")
                                )
                            },
                            if r.conflicts_with.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    " · CONFLICT with {}",
                                    r.conflicts_with
                                        .iter()
                                        .map(|s| format!("#{s}"))
                                        .collect::<Vec<_>>()
                                        .join(",")
                                )
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            ToolOutcome::ok(
                serde_json::json!({
                    "notes": page.rows,
                    "embedder": rt.embedder_label(),
                    "semantic": effective,
                    "history": history,
                    "as_of": page.as_of,
                    "head_seq": page.head_seq,
                    "superseded_hidden": page.superseded_hidden,
                    "conflicted_rows": page.conflicted_rows,
                    "rule": "current state by default: a note with a successor is history, and competing successors are both returned with conflicts_with — never resolved by recency",
                }),
                text,
            )
        }
        "physis.note_conflicts" => {
            let limit =
                n(args, "limit", physis_runtime::note_conflicts::DEFAULT_LIMIT).clamp(1, 2000);
            let report = rt.note_conflicts(limit);
            let text = if report.pairs.is_empty() {
                format!("no candidate note conflicts in {} note(s)", report.scanned)
            } else {
                report
                    .pairs
                    .iter()
                    .map(|p| format!("#{} ↔ #{} · {} · {}", p.a, p.b, p.hint, p.detail))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            ToolOutcome::ok(
                json!({
                    "pairs": report.pairs,
                    "scanned": report.scanned,
                    "truncated": report.truncated,
                    "rule": "deterministic value/unit/negation/modality/antonym signals over notes sharing rare subject words; candidates for a person, not proof of contradiction",
                }),
                text,
            )
        }
        "physis.remember" => {
            let text_in = s(args, "text");
            let actor = s(args, "actor");
            let outcome = s(args, "outcome");
            let allowed = ["success", "failure", "inconclusive", "unverified"];
            if !allowed.contains(&outcome.as_str()) {
                return ToolOutcome::err(format!(
                    "outcome must be one of {}; recorded success is reported evidence, not certified truth",
                    allowed.join(", ")));
            }
            if text_in.trim().is_empty() || actor.trim().is_empty() {
                return ToolOutcome::err("text and actor are required");
            }
            // WO-9: optional structured payloads. All are optional; with none
            // supplied the behavior below is byte-identical to the original
            // three-argument contract (same subject, same body, same shape).
            let transition = args.get("transition").filter(|v| v.is_object());
            if let Some(t) = transition {
                for key in ["action", "state_before", "state_after", "outcome"] {
                    if !t.get(key).map(|v| v.is_string()).unwrap_or(false) {
                        return ToolOutcome::err(format!(
                            "transition.{key} is required and must be a string"
                        ));
                    }
                }
            }
            let invariant = args.get("invariant").filter(|v| v.is_string());
            let trace = args.get("trace").filter(|v| v.is_object());
            // Optional attribution: a correction names the object it is about.
            // The reference is recorded, never resolved into a rewrite — the
            // past stays as it was observed.
            let subject_ref = args
                .get("subject")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // Optional explicit supersession: a correction can name the seq it
            // replaces. The old row stays in the log (history is append-only);
            // the pointer is what lets a consumer build "value at T / now".
            let supersedes = args.get("supersedes").and_then(|v| v.as_u64());
            if let Some(prev) = supersedes {
                // A revision names a recorded note. A dangling pointer cannot
                // be folded later, so it is refused before anything is written.
                let target = rt.snap.observations.iter().find(|o| o.seq == prev);
                match target {
                    Some(o) if o.subject.starts_with("note:") => {}
                    Some(_) => {
                        return ToolOutcome::err(format!(
                            "supersedes #{prev} names an observation that is not a note"
                        ))
                    }
                    None => {
                        return ToolOutcome::err(format!(
                            "supersedes #{prev} is not a recorded observation"
                        ))
                    }
                }
            }
            // Optional typed fields: a correction can set declared store fields
            // (set:<key> props). Free-text stays the note; typed sets are what
            // an as-of read can reconstruct values from.
            let mut typed: Vec<(String, String)> = Vec::new();
            if let Some(obj) = args.get("fields").and_then(|v| v.as_object()) {
                if subject_ref.is_none() {
                    return ToolOutcome::err(
                        "fields requires subject: a typed correction names its object",
                    );
                }
                for (k, v) in obj {
                    if !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        return ToolOutcome::err(format!("invalid field name: {k}"));
                    }
                    let val = match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => return ToolOutcome::err("fields values must be scalars"),
                    };
                    typed.push((k.clone(), val));
                }
            }
            let paths = physis_store::StorePaths::for_tree(root);
            let mut obs = Observation::new("mcp", format!("note:{actor}:{outcome}"))
                .with_body(text_in.clone())
                .by(format!("mcp:{actor}"));
            if let Some(subj) = subject_ref {
                obs = obs
                    .prop("ref", subj.to_string())
                    .prop("kind", "correction".to_string());
            }
            if let Some(prev) = supersedes {
                obs = obs.prop("supersedes", prev.to_string());
            }
            for (k, val) in &typed {
                obs = obs.prop(format!("set:{k}"), val.clone());
            }
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    let mut structured = json!({"seq": saved.seq, "at": saved.at.to_rfc3339(),
                        "actor": actor, "outcome": outcome,
                        "certified": false,
                        "rule": "recorded success is reported evidence, not automatically certified truth"});
                    if let Some(subj) = subject_ref {
                        structured["subject"] = json!(subj);
                    }
                    if let Some(prev) = supersedes {
                        structured["supersedes"] = json!(prev);
                        // Competing revisions are preserved, not refused: the
                        // second writer may have evidence the first lacked.
                        // The conflict is visible here and in recall.
                        let rivals: Vec<u64> = rt
                            .snap
                            .observations
                            .iter()
                            .filter(|o| o.seq != saved.seq && o.subject.starts_with("note:"))
                            .filter(|o| {
                                o.props
                                    .get("supersedes")
                                    .and_then(|s| s.trim().parse::<u64>().ok())
                                    == Some(prev)
                            })
                            .map(|o| o.seq)
                            .collect();
                        if !rivals.is_empty() {
                            structured["supersedes_conflict"] = json!(rivals);
                        }
                    }
                    if !typed.is_empty() {
                        structured["fields"] = json!(typed
                            .iter()
                            .cloned()
                            .collect::<std::collections::BTreeMap<String, String>>(
                        ));
                    }
                    let mut extra: Vec<String> = Vec::new();

                    // The transition observation is what the deterministic
                    // TransitionCacheEngine reads (it scans `transition:<action>`
                    // and `run:<argv>` subjects), so a recorded success becomes
                    // immediately visible to Tier-0 without a restart.
                    if let Some(t) = transition {
                        let action = t["action"].as_str().unwrap_or_default();
                        let body = serde_json::to_string(&json!({
                            "action": action,
                            "state_before": t["state_before"],
                            "state_after": t["state_after"],
                            "outcome": t["outcome"],
                            "actor": actor,
                        }))
                        .unwrap_or_default();
                        let tobs = Observation::new("mcp", format!("transition:{action}"))
                            .with_body(body)
                            .by(format!("mcp:{actor}"));
                        match physis_store::append_observation(&paths, tobs) {
                            Ok(tsaved) => {
                                std::sync::Arc::make_mut(&mut rt.snap)
                                    .observations
                                    .push(tsaved.clone());
                                structured["transition_seq"] = json!(tsaved.seq);
                                structured["transition_action"] = json!(action);
                                extra.push(format!("transition:{} #{}", action, tsaved.seq));
                            }
                            Err(e) => {
                                return ToolOutcome::err(format!(
                                    "note recorded at #{} but transition append failed: {e}",
                                    saved.seq
                                ))
                            }
                        }
                    }
                    if let Some(inv) = invariant {
                        let inv = inv.as_str().unwrap_or_default();
                        if !inv.trim().is_empty() {
                            let iobs = Observation::new("mcp", format!("invariant:{inv}"))
                                .with_body(format!("actor={actor} outcome={outcome}"))
                                .by(format!("mcp:{actor}"));
                            match physis_store::append_observation(&paths, iobs) {
                                Ok(isaved) => {
                                    std::sync::Arc::make_mut(&mut rt.snap)
                                        .observations
                                        .push(isaved.clone());
                                    structured["invariant_seq"] = json!(isaved.seq);
                                    extra.push(format!("invariant #{}", isaved.seq));
                                }
                                Err(e) => {
                                    return ToolOutcome::err(format!(
                                        "invariant append failed: {e}"
                                    ))
                                }
                            }
                        }
                    }
                    if let Some(tr) = trace {
                        let tseq = format!("decision:{}", saved.seq);
                        let body = serde_json::to_string(tr).unwrap_or_default();
                        let dobs = Observation::new("mcp", tseq.clone())
                            .with_body(body)
                            .by(format!("mcp:{actor}"));
                        match physis_store::append_observation(&paths, dobs) {
                            Ok(dsaved) => {
                                std::sync::Arc::make_mut(&mut rt.snap)
                                    .observations
                                    .push(dsaved.clone());
                                structured["trace_seq"] = json!(dsaved.seq);
                                extra.push(format!("trace #{}", dsaved.seq));
                            }
                            Err(e) => return ToolOutcome::err(format!("trace append failed: {e}")),
                        }
                    }
                    if !extra.is_empty() {
                        structured["extra_observations"] = json!(extra);
                    }
                    let mut text = format!("recorded observation #{}", saved.seq);
                    if let Some(a) = structured["transition_action"].as_str() {
                        text.push_str(&format!(" · transition {a}"));
                    }
                    if structured.get("supersedes_conflict").is_some() {
                        text.push_str(" · CONFLICT: the predecessor already has another successor; both are kept and recall marks them conflicted");
                    }
                    ToolOutcome::ok(structured, text)
                }
                Err(e) => ToolOutcome::err(format!("store append failed: {e}")),
            }
        }

        "physis.predict" => {
            let argv: Vec<String> = args["argv"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let key = format!("run:{}", argv.join(" "));
            let runs: Vec<&Observation> = rt
                .snap
                .observations
                .iter()
                .filter(|o| o.subject == key)
                .collect();
            let total = runs.len();
            let failures = runs
                .iter()
                .filter(|o| o.body.contains("exit:") && !o.body.contains("exit:0"))
                .count();
            let structured = json!({
                "argv": argv, "prior_runs": total, "reported_failures": failures,
                "reported_failure_rate": if total > 0 { json!(failures as f64 / total as f64) } else { Value::Null },
                "certified": false,
                "note": if total == 0 { "no prior runs recorded for this command" } else { "rates are reported evidence from the observation log" },
            });
            ToolOutcome::ok(
                structured.clone(),
                format!("{key}: {total} prior runs, {failures} reported failures"),
            )
        }
        "physis.memory.retire" | "physis.memory.purge" => {
            let seq = match args.get("seq").and_then(|v| v.as_u64()) {
                Some(n) => n,
                None => return ToolOutcome::err("seq is required and must be an integer"),
            };
            let retired = name == "physis.memory.retire";
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            match rt.snap.observations.iter().find(|o| o.seq == seq) {
                Some(o) if o.subject.starts_with("note:") => {}
                Some(_) => return ToolOutcome::err(format!("seq #{seq} is not a remembered note")),
                None => {
                    return ToolOutcome::err(format!("seq #{seq} is not a recorded observation"))
                }
            }
            let kind = if retired {
                "memory-retire"
            } else {
                "memory-purge"
            };
            let paths = physis_store::StorePaths::for_tree(root);
            let obs = Observation::new("mcp", format!("{kind}:{seq}"))
                .with_body(reason)
                .by("mcp:operator")
                .prop("target", seq.to_string());
            match physis_store::append_observation(&paths, obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    let structured = json!({
                        "seq": saved.seq,
                        "target": seq,
                        "retired": retired,
                        "purged": !retired,
                        "certified": false,
                        "rule": if retired {
                            "retired notes stop being current but remain in the append-only log; history recall still returns them"
                        } else {
                            "purged notes are hidden even from history recall; the observation bytes are not deleted"
                        }
                    });
                    ToolOutcome::ok(
                        structured,
                        format!(
                            "{} note #{seq} as #{}",
                            if retired { "retired" } else { "purged" },
                            saved.seq
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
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
        "physis.actor.manage"
            | "physis.act_verify"
            | "physis.changes"
            | "physis.document.ingest"
            | "physis.sanctions.ingest"
            | "physis.event.put"
            | "physis.goal.set"
            | "physis.operator.put"
            | "physis.operator.preview"
            | "physis.operator.sequence"
            | "physis.series.put"
            | "physis.history"
            | "physis.pipeline.enforce"
            | "physis.pipeline.expect"
            | "physis.link.assert"
            | "physis.harness.list"
            | "physis.ontology.edit"
            | "physis.ontology.proposals"
            | "physis.ontology.promote"
            | "physis.pipelines"
            | "physis.cache_economics"
            | "physis.confidence"
            | "physis.learning"
            | "physis.settings.get"
            | "physis.terminal.run"
            | "physis.settings.set"
            | "physis.task.plan"
            | "physis.predict"
            | "physis.recall"
            | "physis.note_conflicts"
            | "physis.remember"
            | "physis.memory.retire"
            | "physis.memory.purge"
    )
}

#[cfg(test)]
mod clearance_tests {
    use super::clearance_allows;

    #[test]
    fn imported_company_rows_are_withheld_below_restricted() {
        assert!(
            !clearance_allows(Some(2), Some(1)),
            "an internal caller must not see a company row"
        );
        assert!(
            !clearance_allows(Some(2), Some(0)),
            "a public caller must not see a company row"
        );
        assert!(clearance_allows(Some(2), Some(2)));
        assert!(clearance_allows(Some(2), Some(3)));
    }

    #[test]
    fn unclassified_rows_stay_visible_but_absent_clearance_is_internal() {
        assert!(
            clearance_allows(None, Some(0)),
            "legacy rows without a class stay visible"
        );
        assert!(
            !clearance_allows(Some(2), None),
            "an anonymous caller must not receive restricted rows by default"
        );
        assert!(!clearance_allows(Some(3), None));
        assert!(clearance_allows(Some(1), None));
        assert!(!clearance_allows(Some(3), Some(2)));
        assert!(
            !clearance_allows(Some(u8::MAX), Some(3)),
            "an unrecognized class must withhold from every caller"
        );
    }
}

/// The MCP terminal executor's guarantees, pinned. The process environment is
/// injected rather than mutated, so these need no lock and cannot leak a
/// `PHYSIS_ALLOW_TERMINAL` into a sibling test.
#[cfg(all(test, target_os = "linux"))]
mod terminal_tests {
    use super::*;
    use physis_config::env::MapEnv;
    use std::path::{Path, PathBuf};

    struct Ws(PathBuf);

    impl Ws {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("physis-mcp-terminal-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Ws {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn server(ws: &Ws) -> crate::protocol::Server {
        crate::protocol::Server::load(ws.path()).expect("runtime loads an empty world")
    }

    fn gate(on: bool) -> MapEnv {
        if on {
            MapEnv::new().with("PHYSIS_ALLOW_TERMINAL", "1")
        } else {
            MapEnv::new()
        }
    }

    fn bwrap() -> &'static Path {
        Path::new(physis_runtime::BWRAP)
    }

    fn run(
        s: &mut crate::protocol::Server,
        ws: &Ws,
        args: Value,
        on: bool,
        sandbox: &Path,
    ) -> ToolOutcome {
        terminal_run(&mut s.rt, ws.path(), &args, &gate(on), sandbox)
    }

    /// Test 1: unchanged behaviour, pinned. The opt-in is still required, it is
    /// still checked first, and a call refused there runs and logs nothing.
    #[test]
    fn the_opt_in_gate_comes_first_and_says_how_to_enable_it() {
        let ws = Ws::new();
        let mut s = server(&ws);
        let before = s.rt.snap.observations.len();
        let out = run(&mut s, &ws, json!({"cmd": ["true"]}), false, bwrap());
        assert!(out.is_error, "{}", out.text);
        assert_eq!(out.structured["code"], "refused", "{}", out.text);
        assert!(
            out.text.contains("PHYSIS_ALLOW_TERMINAL=1"),
            "the refusal must name the flag: {}",
            out.text
        );
        assert_eq!(
            s.rt.snap.observations.len(),
            before,
            "a call refused at the gate runs nothing and logs nothing"
        );
    }

    /// Test 2: the gap's whole point. With the gate open but no sandbox, the
    /// command must not run — the marker is the witness for a fallback that
    /// would have created it.
    #[test]
    fn without_a_sandbox_the_command_is_refused_and_never_runs_unconfined() {
        let ws = Ws::new();
        let mut s = server(&ws);
        let marker = ws.path().join("spawned");
        let args = json!({"cmd": ["touch", marker.display().to_string()]});
        let out = run(&mut s, &ws, args, true, Path::new("/nonexistent/bwrap"));
        assert!(out.is_error, "{}", out.text);
        assert_eq!(out.structured["code"], "refused", "{}", out.text);
        assert!(
            out.text.contains("confinement"),
            "the refusal must name confinement: {}",
            out.text
        );
        assert!(
            out.text.contains("no unconfined fallback"),
            "the refusal must say there is no fallback: {}",
            out.text
        );
        assert!(
            !marker.exists(),
            "an unconfined fallback would have run touch and created {}",
            marker.display()
        );
    }

    /// Test 3: the confined run itself — exit code, argv-shaped log, and the
    /// `confined` field a caller can assert on.
    #[test]
    fn a_confined_command_runs_and_is_logged_by_argv_with_its_exit() {
        assert!(
            bwrap().is_file(),
            "this host must have {}",
            physis_runtime::BWRAP
        );
        let ws = Ws::new();
        let mut s = server(&ws);
        let out = run(&mut s, &ws, json!({"cmd": ["true"]}), true, bwrap());
        assert!(!out.is_error, "{}", out.text);
        assert_eq!(out.structured["exit"], 0, "{}", out.text);
        assert_eq!(out.structured["confined"], "bubblewrap");
        let logged =
            s.rt.snap
                .observations
                .last()
                .expect("the run is logged as an observation");
        assert_eq!(logged.subject, "run:true", "argv, not output");
        assert_eq!(
            logged.props.get("confined").map(String::as_str),
            Some("bubblewrap")
        );
        assert!(
            logged.body.contains("exit=0"),
            "the log carries the exit code: {}",
            logged.body
        );
    }

    /// Test 4: the caller gets the output it asked for; the durable log never
    /// does. The marker is 16 `A`s that appear expanded only in stdout.
    #[test]
    fn command_output_reaches_the_caller_but_never_the_observation_log() {
        assert!(
            bwrap().is_file(),
            "this host must have {}",
            physis_runtime::BWRAP
        );
        let ws = Ws::new();
        let mut s = server(&ws);
        let marker = "A".repeat(16);
        let args = json!({"cmd": ["python3", "-c", "print('A'*16)"]});
        let out = run(&mut s, &ws, args, true, bwrap());
        assert!(!out.is_error, "{}", out.text);
        assert!(
            out.structured["stdout"]
                .as_str()
                .unwrap_or("")
                .contains(&marker),
            "the caller asked for the output and gets it: {}",
            out.structured
        );
        let logged = s.rt.snap.observations.last().expect("logged");
        assert!(
            !logged.body.contains(&marker) && !logged.subject.contains(&marker),
            "the command's output leaked into the log: {} / {}",
            logged.subject,
            logged.body
        );
    }

    /// Test 5: a declared postcondition is checked against the world the
    /// command left, and reported in the same response.
    #[test]
    fn a_declared_postcondition_is_checked_after_the_run() {
        assert!(
            bwrap().is_file(),
            "this host must have {}",
            physis_runtime::BWRAP
        );
        let ws = Ws::new();
        let mut s = server(&ws);
        let args = json!({
            "cmd": ["python3", "-c", "open('made.txt','w').write('hi')"],
            "expect_present": ["made.txt"],
            "expect_content": ["made.txt=hi"],
        });
        let out = run(&mut s, &ws, args, true, bwrap());
        assert!(!out.is_error, "{}", out.text);
        assert_eq!(out.structured["exit"], 0, "{}", out.text);
        assert_eq!(
            out.structured["postcondition"]["verdict"], "PASS",
            "{}",
            out.structured
        );
        let checks = out.structured["postcondition"]["checks"]
            .as_array()
            .expect("checks is an array");
        assert_eq!(checks.len(), 2, "{}", out.structured);
        assert!(out.text.contains("postcondition PASS"), "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(ws.path().join("made.txt")).unwrap(),
            "hi"
        );
    }

    /// Test 6: the run happened, the contract did not hold — the response says
    /// both, and it is an error, not a success with a footnote.
    #[test]
    fn a_false_postcondition_is_an_error_after_the_run_not_a_silent_pass() {
        assert!(
            bwrap().is_file(),
            "this host must have {}",
            physis_runtime::BWRAP
        );
        let ws = Ws::new();
        let mut s = server(&ws);
        let args = json!({
            "cmd": ["true"],
            "expect_present": ["never-created.txt"],
        });
        let out = run(&mut s, &ws, args, true, bwrap());
        assert!(out.is_error, "{}", out.text);
        assert_eq!(out.structured["exit"], 0, "the command did exit 0");
        assert_eq!(
            out.structured["postcondition"]["verdict"], "FAIL",
            "{}",
            out.structured
        );
        assert!(out.text.contains("postcondition FAIL"), "{}", out.text);
    }

    /// Test 7: a malformed spec refuses before the command runs. The marker is
    /// the witness that nothing was spawned.
    #[test]
    fn a_malformed_postcondition_refuses_before_the_command_runs() {
        let ws = Ws::new();
        let mut s = server(&ws);
        let marker = ws.path().join("spawned");
        let args = json!({
            "cmd": ["touch", marker.display().to_string()],
            "expect_count": ["log.txt=not-a-number"],
        });
        let out = run(&mut s, &ws, args, true, bwrap());
        assert!(out.is_error, "{}", out.text);
        assert_eq!(out.structured["code"], "invalid_argument", "{}", out.text);
        assert!(
            out.text.contains("Nothing was run"),
            "the refusal must say nothing ran: {}",
            out.text
        );
        assert!(
            !marker.exists(),
            "a malformed postcondition must not run the command: {}",
            marker.display()
        );
    }
}
