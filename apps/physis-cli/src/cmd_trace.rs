//! `physis trace` — read the typed execution traces back out of the log.
//!
//! A trace is an ordinary observation (`trace:<id>`) plus one per span
//! (`span:<id>`), so this reads the same append-only log every other verb
//! reads. Nothing here recomputes or synthesises: a score shown is a score a
//! step actually recorded, with the source that recorded it.

use std::path::PathBuf;

use std::path::Path;

use physis_cognition::{
    find_causal, CausalActionRecord, FeedbackScore, SpanRecord, TraceRecord, Verification,
};
use physis_config::env::Env;

use crate::render::emit;

#[derive(clap::Subcommand)]
pub enum TraceCmd {
    /// List execution traces, newest first.
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only traces carrying a failed verification score.
        #[arg(long, default_value_t = false)]
        failed: bool,
    },
    /// Show one trace with its spans and scores.
    Show {
        /// The trace id, with or without the `trace:` prefix.
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Time-scaled view of a trace: offset, duration and a bar per span,
    /// indented by depth. `show` is the tree; this is the timing lens.
    Timeline {
        /// The trace id, with or without the `trace:` prefix.
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Bar width in characters.
        #[arg(long, default_value_t = 40)]
        width: usize,
    },
    /// Why a causal action record acted: the grounds and the choice, with the
    /// cited evidence resolved to the observations it names.
    Why {
        /// The causal record id, with or without the `causal:` prefix.
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// What a causal action record actually changed: the measured effect and
    /// the verifier's verdict, never the agent's narration.
    Effects {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Check an action's replay preconditions against the live tree. Prints
    /// one MATCH/MISMATCH line per pin and exits 1 on any mismatch. Executes
    /// nothing: replay here is a precondition report, and irreversible
    /// operations require explicit reauthorization whatever the pins say.
    Replay {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Compare two causal action records proposition by proposition.
    Compare {
        id1: String,
        id2: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn cmd_trace(cmd: TraceCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        TraceCmd::List {
            path,
            limit,
            failed,
        } => {
            let mut traces = load_traces(&path);
            if failed {
                traces.retain(verdict_failed);
            }
            traces.reverse(); // newest first
            traces.truncate(limit);
            let text = if traces.is_empty() {
                "no traces recorded (a trace is written when sys1_trace_log is on, or by `solve`)\n"
                    .to_string()
            } else {
                traces.iter().map(render_row).collect::<String>()
            };
            emit(json, &traces, &text);
        }
        TraceCmd::Show { id, path } => {
            let id = id.strip_prefix("trace:").unwrap_or(&id).to_string();
            let Some(trace) = load_traces(&path).into_iter().find(|t| t.id == id) else {
                anyhow::bail!("no trace `{id}` in {}", path.display());
            };
            let text = render_trace(&trace);
            emit(json, &trace, &text);
        }
        TraceCmd::Timeline { id, path, width } => {
            let id = id.strip_prefix("trace:").unwrap_or(&id).to_string();
            let Some(trace) = load_traces(&path).into_iter().find(|t| t.id == id) else {
                anyhow::bail!("no trace `{id}` in {}", path.display());
            };
            let lines = timeline_lines(&trace, width);
            let text = lines.join("\n");
            emit(
                json,
                &serde_json::json!({
                    "id": trace.id,
                    "spans": trace.spans.len(),
                    "width": width,
                    "lines": lines,
                }),
                &text,
            );
        }
        TraceCmd::Why { id, path } => {
            let record = load_causal(&path, &id)?;
            let observations = load_observations(&path);
            let evidence: Vec<String> = record
                .because
                .iter()
                .map(|cite| resolve_citation(cite, &observations))
                .collect();
            let value = why_json(&record, &evidence);
            let text = why_text(&record, &evidence);
            emit(json, &value, &text);
        }
        TraceCmd::Effects { id, path } => {
            let record = load_causal(&path, &id)?;
            let value = serde_json::json!({
                "id": record.id,
                "world_after": record.world_after,
                "actual_delta": record.actual_delta,
                "verification": record.verification,
                "replay": record.replay,
            });
            let text = format!(
                "EFFECTS {}\n  world_after: {}\n  actual_delta: {}\n  verification: {}\n  replay: {}\n  downstream: `physis why file:<path>` on any path the cited receipt's lineage recorded",
                record.id,
                record.world_after.as_deref().unwrap_or("(not pinned)"),
                record.actual_delta.as_deref().unwrap_or("(none recorded)"),
                serde_json::to_string(&record.verification).unwrap_or_default(),
                record.replay.as_deref().unwrap_or("(not reproduced)"),
            );
            emit(json, &value, &text);
        }
        TraceCmd::Replay { id, path } => {
            let record = load_causal(&path, &id)?;
            let mut mismatches: Vec<String> = Vec::new();
            let mut lines: Vec<String> = Vec::new();
            let check = |name: &str,
                         ok: bool,
                         detail: &str,
                         lines: &mut Vec<String>,
                         mismatches: &mut Vec<String>| {
                let state = if ok { "MATCH" } else { "MISMATCH" };
                lines.push(format!("  {state}  {name}: {detail}"));
                if !ok {
                    mismatches.push(name.to_string());
                }
            };
            check(
                "tool:physis",
                record.tool_versions.get("physis").map(String::as_str)
                    == Some(env!("CARGO_PKG_VERSION")),
                record
                    .tool_versions
                    .get("physis")
                    .map(String::as_str)
                    .unwrap_or("(not pinned)"),
                &mut lines,
                &mut mismatches,
            );
            check(
                "world_before",
                record.world_before.is_some(),
                record.world_before.as_deref().unwrap_or("(not pinned)"),
                &mut lines,
                &mut mismatches,
            );
            check(
                "env_fingerprint",
                record.env_fingerprint.is_some(),
                record.env_fingerprint.as_deref().unwrap_or("(not pinned)"),
                &mut lines,
                &mut mismatches,
            );
            if let Some(fixture) = &record.replay {
                lines.push(format!("  MATCH   replay: already reproduced by {fixture}"));
            }
            lines.push(
                "  NOTE    this command executes nothing; irreversible operations \
                 require explicit reauthorization regardless of the pins"
                    .to_string(),
            );
            let text = format!("REPLAY {}\n{}", record.id, lines.join("\n"));
            let value = serde_json::json!({
                "id": record.id,
                "lines": lines,
                "mismatches": mismatches,
                "executable": mismatches.is_empty(),
            });
            emit(json, &value, &text);
            if !mismatches.is_empty() {
                std::process::exit(1);
            }
        }
        TraceCmd::Compare { id1, id2, path } => {
            let a = load_causal(&path, &id1)?;
            let b = load_causal(&path, &id2)?;
            let row = |name: &str, va: String, vb: String| format!("  {name:<14} {va:<38} | {vb}");
            let ver = |v: &Verification| serde_json::to_string(v).unwrap_or_default();
            let text = format!(
                "COMPARE {} vs {}\n{}\n{}\n{}\n{}\n{}\n{}",
                a.id,
                b.id,
                row("goal", a.goal.clone(), b.goal.clone()),
                row("chosen", a.chosen_action.clone(), b.chosen_action.clone()),
                row(
                    "alternatives",
                    a.alternatives.len().to_string(),
                    b.alternatives.len().to_string()
                ),
                row(
                    "expected",
                    a.expected_effect.clone().unwrap_or_else(|| "-".into()),
                    b.expected_effect.clone().unwrap_or_else(|| "-".into())
                ),
                row(
                    "delta",
                    a.actual_delta.clone().unwrap_or_else(|| "-".into()),
                    b.actual_delta.clone().unwrap_or_else(|| "-".into())
                ),
                row("verification", ver(&a.verification), ver(&b.verification))
            );
            let value = serde_json::json!({
                "left": a,
                "right": b,
            });
            emit(json, &value, &text);
        }
    }
    Ok(())
}

/// The causal record for `id`, prefix optional, or a refusal that names the
/// tree it was looked up in.
fn load_causal(tree: &std::path::Path, id: &str) -> anyhow::Result<CausalActionRecord> {
    let observations = load_observations(tree);
    find_causal(&observations, id)
        .ok_or_else(|| anyhow::anyhow!("no causal record `{id}` in {}", tree.display()))
}

fn load_observations(tree: &std::path::Path) -> Vec<physis_kernel::Observation> {
    let paths = physis_store::StorePaths::for_tree(tree);
    physis_store::load_observations(&paths.observations()).0
}

/// Newest causal record ids in this tree, for a follow view.
///
/// These are the worktree's records. Nothing here claims one belongs to a
/// session: `CausalActionRecord` carries no session id, so pairing them would
/// be invention. The caller prints the `trace why` command instead.
pub(crate) fn recent_causal_records(
    tree: &std::path::Path,
    limit: usize,
) -> Vec<CausalActionRecord> {
    let paths = physis_store::StorePaths::for_tree(tree);
    let path = paths.observations();
    let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) else {
        return Vec::new();
    };

    // The log is append-only, so the newest records are at the tail. Start
    // small; a sparse log (this repo's is ~600 MB with causal rows ~70 MB
    // back) widens once, bounded.
    // shortcut: records older than the widest window are not shown. A store
    // index would remove the limit.
    let mut best = Vec::new();
    for window_mib in [4u64, 80u64] {
        let window = window_mib * 1024 * 1024;
        let records = scan_tail(&path, len, window, limit);
        if records.len() >= limit {
            return records;
        }
        if records.len() > best.len() {
            best = records;
        }
        if window >= len {
            break;
        }
    }
    best
}

/// Ids whose record declares this exact session (`AOE_INSTANCE_ID`).
/// A record without a session id is never attributed to one.
pub(crate) fn bound_causal_ids(
    records: &[CausalActionRecord],
    session_id: &str,
    limit: usize,
) -> Vec<String> {
    records
        .iter()
        .filter(|r| r.session_id.as_deref() == Some(session_id))
        .take(limit)
        .map(|r| r.id.clone())
        .collect()
}

/// Ids whose record declares this exact AOS goal (`AOS_GOAL_ID`).
pub(crate) fn bound_goal_ids(
    records: &[CausalActionRecord],
    goal_id: &str,
    limit: usize,
) -> Vec<String> {
    records
        .iter()
        .filter(|r| r.goal_id.as_deref() == Some(goal_id))
        .take(limit)
        .map(|r| r.id.clone())
        .collect()
}

fn scan_tail(
    path: &std::path::Path,
    len: u64,
    window: u64,
    limit: usize,
) -> Vec<CausalActionRecord> {
    use std::io::{Read, Seek, SeekFrom};

    let start = len.saturating_sub(window);
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    // A non-zero start can land mid-line; drop the partial first line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let observations: Vec<physis_kernel::Observation> = lines
        .into_iter()
        .filter(|line| line.contains("causal:"))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let mut records = physis_cognition::causal_records_in(&observations);
    records.sort_by_key(|r| r.at_ms);
    records.into_iter().rev().take(limit).collect()
}

/// Resolve one `because` citation to the evidence it names. `observation:<seq>`
/// entries resolve to the logged row's subject and first body line; anything
/// else (constraint ids, fixture ids) is shown as cited, not invented.
fn resolve_citation(cite: &str, observations: &[physis_kernel::Observation]) -> String {
    let Some(seq) = cite
        .strip_prefix("observation:")
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return format!("{cite} (cited, not resolved here)");
    };
    match observations.iter().find(|o| o.seq == seq) {
        Some(o) => {
            let first = o.body.lines().next().unwrap_or("");
            let first = if first.len() > 80 {
                format!("{}…", &first[..80])
            } else {
                first.to_string()
            };
            format!("observation:{seq} {} — {first}", o.subject)
        }
        None => format!("observation:{seq} (not in this log)"),
    }
}

/// Every `trace:<id>` observation in the tree's store, oldest first, plus the
/// spans appended after it. A span row whose root is absent is not invented
/// here — the trace row is the authority for its own tree.
fn load_traces(tree: &std::path::Path) -> Vec<TraceRecord> {
    let paths = physis_store::StorePaths::for_tree(tree);
    let (observations, _) = physis_store::load_observations(&paths.observations());
    physis_cognition::trace::traces_in(&observations)
}

// ── causal action records (Slice 2) ─────────────────────────────────────────
//
// `physis act` assembles a `CausalActionRecord` around every committed action:
// intention and choice before acting, the measured effect and the verifier's
// verdict after. Fields act cannot honestly fill stay empty rather than
// guessed — see docs/plans/2026-11-14-causal-action-records.md.

/// The chosen-action string for an act invocation: the op and its non-empty
/// arguments. A `--content` payload is never copied into the record — its
/// byte length is stated instead, so the record stays bounded.
pub fn act_chosen(op: &str, a: &str, b: &str, content_len: Option<usize>) -> String {
    let mut parts: Vec<String> = ["act".to_string(), op.to_string()]
        .into_iter()
        .chain(
            [a, b]
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
        )
        .collect();
    if let Some(n) = content_len {
        parts.push(format!("--content({n} bytes)"));
    }
    parts.join(" ")
}

/// Worker identity tags from the environment the action ran in.
///
/// `AOE_INSTANCE_ID` is AoE's session id (set on the tmux session);
/// `AOS_GOAL_ID`/`AOS_TASK_ID` are the AOS worker tags. A blank value is
/// absent, never a tag named "".
#[derive(Debug, Default)]
pub struct WorkerTags {
    pub session_id: Option<String>,
    pub goal_id: Option<String>,
    pub task_id: Option<String>,
}

fn env_tag(get: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn worker_tags() -> WorkerTags {
    worker_tags_from(|name| physis_config::env::system().get(name))
}

fn worker_tags_from(get: impl Fn(&str) -> Option<String>) -> WorkerTags {
    WorkerTags {
        session_id: env_tag(&get, "AOE_INSTANCE_ID").or_else(|| env_tag(&get, "PHYSIS_SESSION_ID")),
        goal_id: env_tag(&get, "AOS_GOAL_ID"),
        task_id: env_tag(&get, "AOS_TASK_ID"),
    }
}

/// Assemble the causal record for one committed act run.
///
/// `verified` is the act verifier's own verdict, never the agent's
/// self-report; `false` means the world did not match the plan, which is a
/// failed verification, not a hidden one.
pub fn causal_record_for_act(
    id: String,
    goal: String,
    chosen_action: String,
    expected_effect: Option<String>,
    transaction_id: String,
    verified: bool,
    actor: Option<String>,
) -> CausalActionRecord {
    causal_record_for_act_pinned(
        id,
        goal,
        chosen_action,
        expected_effect,
        transaction_id,
        verified,
        actor,
        None,
    )
}

/// Like [`causal_record_for_act`] but pins the observed world revision when known.
/// `because`/`alternatives` remain honest-empty unless a caller can cite them.
#[allow(clippy::too_many_arguments)] // eight fields mirror the record one-to-one; a struct would hide the mapping
pub fn causal_record_for_act_pinned(
    id: String,
    goal: String,
    chosen_action: String,
    expected_effect: Option<String>,
    transaction_id: String,
    verified: bool,
    actor: Option<String>,
    world_before: Option<String>,
) -> CausalActionRecord {
    let tags = worker_tags();
    CausalActionRecord {
        id,
        goal,
        world_before,
        because: Vec::new(), // honest-empty: act does not cite observations yet
        chosen_action,
        actor,
        session_id: tags.session_id,
        goal_id: tags.goal_id,
        task_id: tags.task_id,
        alternatives: Vec::new(), // honest-empty until the router reports
        expected_effect,
        world_after: None,
        actual_delta: Some(format!("transaction:{transaction_id}")),
        verification: if verified {
            Verification::Passed
        } else {
            Verification::Failed
        },
        replay: None,
        tool_versions: [("physis".to_string(), env!("CARGO_PKG_VERSION").to_string())].into(),
        model_id: None,
        prompt_digest: None,
        capability_grants: Vec::new(),
        env_fingerprint: None,

        matched_predicate: None,
        evidence_seqs: Vec::new(),
        reflex_id: None,
        reflex_version: None,
        authorization: None,
        interrupted: None,
        executed_action: None,
        latency_ms: None,
        model_calls: None,
        at_ms: physis_cognition::now_ms(),
    }
}

/// Best-effort world revision pin for audit records (event-log revision when available).
pub fn pinned_world_revision(root: &Path) -> Option<String> {
    let paths = physis_store::StorePaths::for_tree(root);
    let (events, _) = physis_store::load_events(&paths.events());
    if events.is_empty() {
        None
    } else {
        Some(physis_store::revision_for(&events).id.0)
    }
}

/// The loop's final row: the reason it stopped is the goal, and the
/// verification stays the honest default — a stop is not a verification, and
/// a record that claims one would be a lie the audit trail cannot catch.
pub fn causal_record_for_loop_stop(id: String, reason: String) -> CausalActionRecord {
    let tags = worker_tags();
    CausalActionRecord {
        id,
        goal: reason,
        world_before: None,
        because: Vec::new(),
        chosen_action: "loop-stop".to_string(),
        actor: None,
        session_id: tags.session_id,
        goal_id: tags.goal_id,
        task_id: tags.task_id,
        alternatives: Vec::new(),
        expected_effect: None,
        world_after: None,
        actual_delta: None,
        verification: Verification::Unverified,
        replay: None,
        tool_versions: [("physis".to_string(), env!("CARGO_PKG_VERSION").to_string())].into(),
        model_id: None,
        prompt_digest: None,
        capability_grants: Vec::new(),
        env_fingerprint: None,

        matched_predicate: None,
        evidence_seqs: Vec::new(),
        reflex_id: None,
        reflex_version: None,
        authorization: None,
        interrupted: None,
        executed_action: None,
        latency_ms: None,
        model_calls: None,
        at_ms: physis_cognition::now_ms(),
    }
}

/// Append the act run's causal record to the tree's log.
///
/// A committed mutation must not be reported as fully audited if its causal
/// record cannot be persisted: the caller surfaces failure after commit.
pub fn append_causal_act(root: &Path, record: &CausalActionRecord) -> anyhow::Result<()> {
    let paths = physis_store::StorePaths::for_tree(root);
    let observations = record.to_observations();
    // append atomically when the store supports it; fall back to sequential append
    // (single record => one observation in current shape, but be explicit).
    for obs in observations {
        physis_store::append_observation(&paths, obs)
            .map_err(|e| anyhow::anyhow!("causal audit append failed for {}: {e}", record.id))?;
    }
    Ok(())
}

/// The trace carries the verdict as a score, not as a status field — so
/// "failed" means a score some verification step wrote said so.
fn verdict_failed(t: &TraceRecord) -> bool {
    t.scores.iter().any(|s| s.value == 0.0) || t.spans.iter().any(|s| s.error.is_some())
}

fn render_row(t: &TraceRecord) -> String {
    let scores: Vec<String> = t
        .scores
        .iter()
        .map(|s| {
            format!(
                "{}={}",
                s.name,
                s.label.clone().unwrap_or(s.value.to_string())
            )
        })
        .collect();
    format!(
        "trace:{}  {}  {}ms  {} spans  {}{}\n",
        t.id,
        t.name,
        t.duration_ms,
        t.spans.len(),
        if scores.is_empty() {
            String::new()
        } else {
            format!("{}  ", scores.join(" "))
        },
        t.revision
            .as_ref()
            .map(|r| format!("rev={r}"))
            .unwrap_or_default(),
    )
}

fn render_trace(t: &TraceRecord) -> String {
    let mut o = String::new();
    o.push_str(&render_row(t));
    if !t.input.is_empty() {
        o.push_str(&format!("  input:  {}\n", one_line(&t.input)));
    }
    if !t.output.is_empty() {
        o.push_str(&format!("  output: {}\n", one_line(&t.output)));
    }
    if let Some(e) = &t.error {
        o.push_str(&format!(
            "  error:  {} — {}\n",
            e.kind,
            one_line(&e.message)
        ));
    }
    for s in &t.scores {
        o.push_str(&format!("  score   {}\n", render_score(s)));
    }
    if !t.spans.is_empty() {
        o.push_str("  spans:\n");
        for span in ordered(t) {
            let depth = depth_of(t, span);
            let pad = "    ".to_string() + &"  ".repeat(depth);
            o.push_str(&format!(
                "{pad}[{}] {}  {}ms  {}{}\n",
                span.kind.as_str(),
                span.name,
                span.duration_ms,
                one_line(&span.output),
                span.error
                    .as_ref()
                    .map(|e| format!("  error: {} — {}", e.kind, one_line(&e.message)))
                    .unwrap_or_default(),
            ));
            for s in &span.scores {
                o.push_str(&format!("{pad}  score {}\n", render_score(s)));
            }
        }
    }
    o
}

fn render_score(s: &FeedbackScore) -> String {
    format!(
        "{}: {} ({}){}  [{}] {}",
        s.name,
        s.value,
        s.kind.as_str(),
        s.label
            .as_ref()
            .map(|l| format!(" {l}"))
            .unwrap_or_default(),
        s.source,
        one_line(&s.reason),
    )
}

/// Spans in the order they opened, so the tree reads top-down.
fn ordered(t: &TraceRecord) -> Vec<&SpanRecord> {
    let mut out: Vec<&SpanRecord> = t.spans.iter().collect();
    out.sort_by_key(|s| s.started_at_ms);
    out
}

/// Nesting depth, walked through `parent_span_id` rather than guessed from the
/// order spans appear — the parent is a stored fact.
/// Timing lens: one line per span, ordered by start, indented by depth.
/// The bar is proportional to duration against the trace's wall span; a
/// zero-width span still gets one character so it is visible.
fn timeline_lines(trace: &TraceRecord, width: usize) -> Vec<String> {
    let spans = ordered(trace);
    let min = spans.iter().map(|s| s.started_at_ms).min().unwrap_or(0);
    let max_end = spans
        .iter()
        .map(|s| s.started_at_ms + s.duration_ms as u128)
        .max()
        .unwrap_or(min);
    let total = (max_end - min).max(1);
    let bar_width = width.max(10);

    let mut out = vec![format!(
        "TIMELINE trace:{}  total={}ms  spans={}",
        trace.id,
        total,
        spans.len()
    )];
    if spans.is_empty() {
        out.push("  (no spans)".to_string());
        return out;
    }
    for span in spans {
        let depth = depth_of(trace, span);
        let offset = span.started_at_ms.saturating_sub(min);
        let bar = ((span.duration_ms as u128 * bar_width as u128) / total).max(1) as usize;
        let err = span
            .error
            .as_ref()
            .map(|e| format!(" !{}", e.kind))
            .unwrap_or_default();
        out.push(format!(
            "  {}{} +{}ms {}ms {}{}",
            "  ".repeat(depth),
            span.name,
            offset,
            span.duration_ms,
            "█".repeat(bar),
            err,
        ));
    }
    out
}

fn depth_of(t: &TraceRecord, span: &SpanRecord) -> usize {
    let mut depth = 0;
    let mut cursor = span.parent_span_id.as_deref();
    while let Some(parent) = cursor {
        if depth >= t.spans.len() {
            break; // a cycle can only come from a hand-edited log; stop, do not hang
        }
        depth += 1;
        cursor = t
            .spans
            .iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.parent_span_id.as_deref());
    }
    depth
}

fn one_line(s: &str) -> String {
    let s = s.trim();
    let s: String = s.chars().take(200).collect();
    if s.contains('\n') {
        s.replace('\n', " ⏎ ")
    } else {
        s
    }
}

/// The `trace why` JSON: recorded fields only; an absent field is null, never
/// a default that reads as a measurement.
fn why_json(record: &CausalActionRecord, evidence: &[String]) -> serde_json::Value {
    serde_json::json!({
        "id": record.id,
        "goal": record.goal,
        "world_before": record.world_before,
        "because": record.because,
        "evidence": evidence,
        "chosen_action": record.chosen_action,
        "actor": record.actor,
        "session_id": record.session_id,
        "goal_id": record.goal_id,
        "task_id": record.task_id,
        "alternatives": record.alternatives,
        "expected_effect": record.expected_effect,
        "matched_predicate": record.matched_predicate,
        "evidence_seqs": record.evidence_seqs,
        "reflex_id": record.reflex_id,
        "reflex_version": record.reflex_version,
        "authorization": record.authorization,
        "interrupted": record.interrupted,
        "executed_action": record.executed_action,
        "verification": format!("{:?}", record.verification),
        "latency_ms": record.latency_ms,
        "model_calls": record.model_calls,
    })
}

/// The `trace why` text: every line says what was recorded, or "not recorded".
/// No line is synthesised, and an uncited action still says so.
fn why_text(record: &CausalActionRecord, evidence: &[String]) -> String {
    let grounds = if evidence.is_empty() {
        "    (none cited — an uncited action is a claim, not a proof)".to_string()
    } else {
        evidence
            .iter()
            .map(|e| format!("    - {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let or_unrecorded = |v: &Option<String>| v.clone().unwrap_or_else(|| "(not recorded)".into());
    format!(
        "WHY {id}\n  goal: {goal}\n  world_before: {before}\n  chosen: {chosen}\n  executed: {executed}\n  actor: {actor}\n  session_id: {session}\n  goal_id: {goal_id}\n  task_id: {task_id}\n  alternatives: {alternatives}\n  expected: {expected}\n  matched_predicate: {matched}\n  reflex: {reflex}\n  authorization: {auth}\n  interrupted: {interrupted}\n  verification: {verification:?}\n  latency_ms: {latency}\n  model_calls: {calls}\n  grounds:\n{grounds}",
        id = record.id,
        goal = record.goal,
        before = record.world_before.as_deref().unwrap_or("(not pinned)"),
        chosen = record.chosen_action,
        executed = or_unrecorded(&record.executed_action),
        actor = record.actor.as_deref().unwrap_or("(not declared)"),
        session = record.session_id.as_deref().unwrap_or("(not declared)"),
        goal_id = or_unrecorded(&record.goal_id),
        task_id = or_unrecorded(&record.task_id),
        alternatives = if record.alternatives.is_empty() {
            "(none recorded)".to_string()
        } else {
            record.alternatives.join(", ")
        },
        expected = record.expected_effect.as_deref().unwrap_or("(none recorded)"),
        matched = or_unrecorded(&record.matched_predicate),
        reflex = match (&record.reflex_id, record.reflex_version) {
            (Some(id), Some(v)) => format!("{id} v{v}"),
            (Some(id), None) => id.clone(),
            _ => "(not recorded)".to_string(),
        },
        auth = or_unrecorded(&record.authorization),
        interrupted = or_unrecorded(&record.interrupted),
        verification = record.verification,
        latency = record.latency_ms.map(|v| v.to_string()).unwrap_or_else(|| "(not recorded)".into()),
        calls = record.model_calls.map(|v| v.to_string()).unwrap_or_else(|| "(not recorded)".into()),
        grounds = grounds,
    )
}

#[cfg(test)]
mod causal_tests {
    use super::*;
    use physis_cognition::Verification;

    #[test]
    fn chosen_action_drops_empty_args_and_never_copies_content() {
        assert_eq!(act_chosen("write", "a.txt", "", None), "act write a.txt");
        assert_eq!(
            act_chosen("write", "", "", Some(1234)),
            "act write --content(1234 bytes)"
        );
        assert_eq!(act_chosen("undo", "", "", None), "act undo");
    }

    #[test]
    fn timeline_renders_offsets_and_depth() {
        let trace: TraceRecord = serde_json::from_value(serde_json::json!({
            "id": "t0",
            "name": "run",
            "started_at_ms": 1000,
            "duration_ms": 120,
            "spans": [
                {"id":"a","trace_id":"t0","name":"root","kind":"tool","started_at_ms":1000,"duration_ms":120},
                {"id":"b","trace_id":"t0","parent_span_id":"a","name":"child","kind":"verify","started_at_ms":1010,"duration_ms":40}
            ]
        }))
        .expect("trace fixture");
        let lines = timeline_lines(&trace, 40);
        assert!(lines[0].contains("total=120ms"), "{lines:?}");
        assert!(lines[1].contains("root +0ms 120ms"), "{lines:?}");
        assert!(lines[2].contains("  child +10ms 40ms"), "{lines:?}");
        assert!(lines[2].contains('█'), "{lines:?}");
    }

    #[test]
    fn recent_causal_ids_are_newest_first_and_capped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = physis_store::StorePaths::for_tree(dir.path());
        std::fs::create_dir_all(paths.observations().parent().expect("parent")).expect("mkdir");
        for id in ["c0", "c1", "c2"] {
            let record = causal_record_for_loop_stop(id.to_string(), "stop".to_string());
            for obs in record.to_observations() {
                physis_store::append_observation(&paths, obs).expect("append");
            }
        }
        let ids: Vec<String> = recent_causal_records(dir.path(), 2)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], "c2");
    }

    #[test]
    fn worker_tags_read_the_documented_env_names() {
        let tags = worker_tags_from(|name| match name {
            "AOE_INSTANCE_ID" => Some("s1".into()),
            "AOS_GOAL_ID" => Some("g1".into()),
            "AOS_TASK_ID" => Some("  ".into()),
            _ => None,
        });
        assert_eq!(tags.session_id.as_deref(), Some("s1"));
        assert_eq!(tags.goal_id.as_deref(), Some("g1"));
        assert_eq!(tags.task_id, None, "a blank value is not a tag");
    }

    #[test]
    fn bound_causal_ids_only_matches_a_declared_session() {
        let mut bound = causal_record_for_loop_stop("a".into(), "x".into());
        bound.session_id = Some("s1".into());
        let other = causal_record_for_loop_stop("b".into(), "x".into());
        assert_eq!(
            bound_causal_ids(&[bound, other], "s1", 5),
            vec!["a".to_string()]
        );
        assert!(bound_causal_ids(&[], "s1", 5).is_empty());
    }

    #[test]
    fn bound_goal_ids_only_matches_a_declared_goal() {
        let mut bound = causal_record_for_loop_stop("a".into(), "x".into());
        bound.goal_id = Some("g1".into());
        let other = causal_record_for_loop_stop("b".into(), "x".into());
        assert_eq!(
            bound_goal_ids(&[bound, other], "g1", 5),
            vec!["a".to_string()]
        );
        assert!(bound_goal_ids(&[], "g1", 5).is_empty());
    }

    #[test]
    fn trace_why_prints_recorded_reflex_evidence() {
        let mut r = causal_record_for_act(
            "act-t3".into(),
            "goal".into(),
            "act test".into(),
            None,
            "t3".into(),
            true,
            None,
        );
        r.matched_predicate = Some("ResolveSymbol:alpha".into());
        r.evidence_seqs = vec![0, 7];
        r.reflex_id = Some("ResolveSymbol:alpha:v7".into());
        r.reflex_version = Some(2);
        r.authorization = Some("shield: allow".into());
        r.model_calls = Some(0);
        r.session_id = Some("s1".into());
        r.goal_id = Some("g1".into());
        r.task_id = Some("t1".into());
        let text = why_text(&r, &["observation:0".to_string()]);
        assert!(
            text.contains("matched_predicate: ResolveSymbol:alpha"),
            "{text}"
        );
        assert!(text.contains("ResolveSymbol:alpha:v7 v2"), "{text}");
        assert!(text.contains("model_calls: 0"), "{text}");
        assert!(text.contains("authorization: shield: allow"), "{text}");
        assert!(text.contains("session_id: s1"), "{text}");
        assert!(text.contains("goal_id: g1"), "{text}");
        assert!(text.contains("task_id: t1"), "{text}");
    }

    #[test]
    fn trace_why_says_not_recorded_for_absent_fields() {
        let r = causal_record_for_act(
            "act-t4".into(),
            "goal".into(),
            "act test".into(),
            None,
            "t4".into(),
            true,
            None,
        );
        let text = why_text(&r, &[]);
        assert!(text.contains("matched_predicate: (not recorded)"), "{text}");
        assert!(text.contains("model_calls: (not recorded)"), "{text}");
        assert!(text.contains("interrupted: (not recorded)"), "{text}");
        assert!(text.contains("none cited"), "{text}");
    }

    #[test]
    fn the_verifier_verdict_becomes_the_verification_not_the_agents_mood() {
        let r = causal_record_for_act(
            "act-t1".into(),
            "goal".into(),
            "act write a.txt".into(),
            None,
            "t1".into(),
            true,
            None,
        );
        assert!(matches!(r.verification, Verification::Passed));
        assert_eq!(r.actual_delta.as_deref(), Some("transaction:t1"));
        let bad = causal_record_for_act(
            "act-t2".into(),
            "goal".into(),
            "act write a.txt".into(),
            None,
            "t2".into(),
            false,
            None,
        );
        assert!(matches!(bad.verification, Verification::Failed));
    }

    #[test]
    fn an_act_run_leaves_a_causal_row_the_reader_finds() {
        let dir = tempfile::tempdir().unwrap();
        let record = causal_record_for_act(
            "act-t9".into(),
            "keep the fixture present".into(),
            "act write fixture.txt".into(),
            Some("expect-present fixture.txt".into()),
            "t9".into(),
            true,
            None,
        );
        append_causal_act(dir.path(), &record).unwrap();
        let observations = load_observations(dir.path());
        let back = find_causal(&observations, "act-t9").expect("the row is in the log");
        assert_eq!(back, record);
        // The effect field cites the receipt it came from.
        assert_eq!(back.actual_delta.as_deref(), Some("transaction:t9"));
    }

    #[test]
    fn citations_resolve_to_log_rows_or_say_so() {
        use physis_kernel::Observation;
        let mut with_seq = vec![Observation::new("test", "file:x").with_body("the reason")];
        with_seq[0].seq = 17;
        assert_eq!(
            resolve_citation("observation:17", &with_seq),
            "observation:17 file:x — the reason"
        );
        assert_eq!(
            resolve_citation("observation:99", &with_seq),
            "observation:99 (not in this log)"
        );
        assert_eq!(
            resolve_citation("constraint:9", &with_seq),
            "constraint:9 (cited, not resolved here)"
        );
    }
}
