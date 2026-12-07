//! State digest + timestamp helpers for [`DecisionTrace`], and the typed
//! execution trace.
//!
//! The trace types adapt Opik's `ObservationData` / `TraceData` / `SpanData`
//! (`comet-ml/opik`, Apache-2.0) — the data model only. Opik ships traces to
//! ClickHouse over HTTP; here a trace is a set of append-only observations in
//! the tree's own log, so a trace is evidence in the same world a decision
//! reads from and there is no second store to drift.
//!
//! Two laws carried over, one added:
//!
//! - *carried*: a span names its parent explicitly (`trace_id` +
//!   `parent_span_id`), so nesting is a stored fact, never inferred from the
//!   order two rows happen to sit in the log.
//! - *carried*: a failed step records `ErrorInfo` rather than a bare string, so
//!   "which failure" is answerable without re-reading prose.
//! - *added*: every [`FeedbackScore`] names who asserts it (`source`), so a
//!   verification pass and an operator opinion can never collapse into the
//!   same number.

use serde::{Deserialize, Serialize};

use crate::State;
use physis_kernel::{stable_id, Observation};

/// Deterministic digest of a [`State`] — description + refs + serialised
/// metrics — folded into a short stable hash via [`physis_kernel::stable_id`].
/// Equivalent states collapse to the same digest so traces are
/// cache-addressable across cascade runs.
pub fn state_digest(state: &State) -> String {
    let metrics = serde_json::to_string(&state.metrics).unwrap_or_default();
    let refs = state.refs.join("\x00");
    stable_id(&[&state.description, &refs, &metrics])
}

/// Wall-clock millis since `UNIX_EPOCH`, as a string label for
/// [`DecisionTrace::at`].
pub fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Wall-clock millis since `UNIX_EPOCH`, as a number. Same clock as [`now`],
/// but arithmetic-friendly: trace durations are differences of these.
pub fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// ═══════════════════════════════════════════════════════════════════════════════
// Typed execution trace

/// What kind of step a span is. A closed set on purpose: `Tool` and `Delegate`
/// exist so a future act/delegation span does not need a new variant, and an
/// unrecognised step is a modelling gap, not a new string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanKind {
    /// The escalation cascade picked an option.
    Decide,
    /// Context was compiled / a dossier was opened.
    Compile,
    /// Something ran and changed, or tried to change, the world.
    Act,
    /// A check was run against the result.
    Verify,
    /// Work was handed to another process or harness.
    Delegate,
    /// A bounded tool was called.
    Tool,
}

impl SpanKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SpanKind::Decide => "decide",
            SpanKind::Compile => "compile",
            SpanKind::Act => "act",
            SpanKind::Verify => "verify",
            SpanKind::Delegate => "delegate",
            SpanKind::Tool => "tool",
        }
    }
}

/// How to read [`FeedbackScore::value`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreKind {
    Numeric,
    /// `1.0` passed, `0.0` did not — and `label` says which way.
    Boolean,
    /// `value` orders the categories; `label` names the category.
    Categorical,
}

impl ScoreKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ScoreKind::Numeric => "numeric",
            ScoreKind::Boolean => "boolean",
            ScoreKind::Categorical => "categorical",
        }
    }
}

/// A failure, as a value. Opik carries a Python traceback string; a Rust
/// engine has no such thing, so the *raiser* names the kind and the message is
/// what it said. A trace never reconstructs a kind from a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Who raised it and what class, e.g. `"solve:spawn-failed"`.
    pub kind: String,
    pub message: String,
}

impl ErrorInfo {
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }
}

/// Measured cost. Every field is `None` when nothing measured it — absent is
/// not zero, and a deterministic step has no tokens at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
}

/// One measured judgement about a trace or span, with its provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackScore {
    /// What is being scored, e.g. `check:test` or `verified-task-success`.
    pub name: String,
    /// The number. Booleans store `1.0`/`0.0` and say so in `kind`.
    pub value: f64,
    pub kind: ScoreKind,
    /// The category, when `kind` is `Categorical`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Why this number. Never empty for a verification score.
    pub reason: String,
    /// Who asserts it: `verification`, `operator`, or `metric:<name>`.
    pub source: String,
}

impl FeedbackScore {
    /// A score derived from running a check. `passed == false` is a `0.0` with
    /// the failing label, never a silently dropped entry.
    pub fn verified(name: impl Into<String>, passed: bool, reason: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: if passed { 1.0 } else { 0.0 },
            kind: ScoreKind::Boolean,
            label: Some(if passed { "pass".into() } else { "fail".into() }),
            reason: reason.into(),
            source: "verification".into(),
        }
    }

    /// A check verdict that has three outcomes, not two. `unverifiable` scores
    /// `0.0` — it is not a pass — but its label keeps it distinct from a
    /// failure, so a missing tool never reads as a broken change.
    pub fn checked(name: impl Into<String>, label: &str, reason: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: if label == "passed" { 1.0 } else { 0.0 },
            kind: ScoreKind::Categorical,
            label: Some(label.to_string()),
            reason: reason.into(),
            source: "verification".into(),
        }
    }
}

/// One step inside a trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanRecord {
    pub id: String,
    pub trace_id: String,
    /// The span this one nested under, if any. Absent = a child of the trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    pub name: String,
    pub kind: SpanKind,
    /// Epoch millis when the span opened (same clock as [`now_ms`]).
    pub started_at_ms: u128,
    pub duration_ms: u64,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub scores: Vec<FeedbackScore>,
}

/// One execution: what was asked, what happened in what order, and what
/// measured it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceRecord {
    pub id: String,
    pub name: String,
    pub started_at_ms: u128,
    pub duration_ms: u64,
    /// The world revision the run observed, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The `decision:<seq>` observation this trace produced, when it produced
    /// one. This is what lets acceptance pair with the trace instead of
    /// guessing from log order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_seq: Option<u64>,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    #[serde(default)]
    pub scores: Vec<FeedbackScore>,
    #[serde(default)]
    pub spans: Vec<SpanRecord>,
}

impl TraceRecord {
    /// The append-only form of this trace: one `trace:<id>` observation, then
    /// one `span:<id>` per span.
    ///
    /// The root goes first so a reader that stops early still has the trace,
    /// and each span body repeats `trace_id` so a span read on its own is
    /// still placeable. The trace body also carries the spans, so a single
    /// `trace:` row is self-contained; the `span:` rows are what a caller
    /// queries when it wants one step rather than the whole run.
    pub fn to_observations(&self) -> Vec<Observation> {
        let mut out = Vec::with_capacity(1 + self.spans.len());
        out.push(
            Observation::new("trace", format!("trace:{}", self.id))
                .with_body(serde_json::to_string(self).unwrap_or_default())
                .lasting(self.duration_ms)
                .by("physis:trace"),
        );
        for span in &self.spans {
            out.push(
                Observation::new("span", format!("span:{}", span.id))
                    .with_body(serde_json::to_string(span).unwrap_or_default())
                    .lasting(span.duration_ms)
                    .by("physis:trace"),
            );
        }
        out
    }

    /// The `trace:` subject this record is stored under.
    pub fn subject(&self) -> String {
        format!("trace:{}", self.id)
    }
}

// ── reading them back ────────────────────────────────────────────────────────
//
// Pure functions over an observation slice: no IO, no store handle, so the CLI,
// the MCP server and the tests all read a log the same way and a change to
// "what counts as a trace" happens once.

/// Every trace in `observations`, oldest first (log order).
///
/// Rows whose body does not parse are skipped rather than failing the read: a
/// truncated or hand-edited log loses one trace, not the whole view.
pub fn traces_in(observations: &[Observation]) -> Vec<TraceRecord> {
    observations
        .iter()
        .filter(|o| o.subject.starts_with("trace:"))
        .filter_map(|o| serde_json::from_str::<TraceRecord>(&o.body).ok())
        .collect()
}

/// The newest trace for `id`. The `trace:` prefix is optional so a caller can
/// pass the id it read from a log row or the bare id it got from a user.
pub fn find_trace(observations: &[Observation], id: &str) -> Option<TraceRecord> {
    let id = id.strip_prefix("trace:").unwrap_or(id);
    traces_in(observations).into_iter().find(|t| t.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn digest_changes_with_description() {
        let base = State {
            description: "a".into(),
            refs: Vec::new(),
            metrics: BTreeMap::new(),
        };
        let diff = State {
            description: "b".into(),
            refs: Vec::new(),
            metrics: BTreeMap::new(),
        };
        assert_ne!(state_digest(&base), state_digest(&diff));
    }

    #[test]
    fn digest_changes_with_refs() {
        let a = State {
            description: "a".into(),
            refs: vec!["x".into()],
            metrics: BTreeMap::new(),
        };
        let b = State {
            description: "a".into(),
            refs: vec!["y".into()],
            metrics: BTreeMap::new(),
        };
        assert_ne!(state_digest(&a), state_digest(&b));
    }

    fn sample_trace() -> TraceRecord {
        TraceRecord {
            id: "t1".into(),
            name: "solve".into(),
            started_at_ms: 1000,
            duration_ms: 42,
            revision: Some("seq:7".into()),
            decision_seq: Some(3),
            input: "fix the test".into(),
            output: "verdict=Failed".into(),
            error: None,
            scores: vec![FeedbackScore::verified(
                "verified-task-success",
                false,
                "verdict=Failed",
            )],
            spans: vec![SpanRecord {
                id: "s1".into(),
                trace_id: "t1".into(),
                parent_span_id: None,
                name: "ladder".into(),
                kind: SpanKind::Verify,
                started_at_ms: 1010,
                duration_ms: 20,
                input: "cargo test".into(),
                output: "1 check".into(),
                error: None,
                usage: Usage::default(),
                scores: vec![FeedbackScore::checked("check:test", "failed", "exit 1")],
            }],
        }
    }

    #[test]
    fn trace_round_trips_through_json() {
        let t = sample_trace();
        let back: TraceRecord = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn observations_put_the_root_first_and_name_their_parents() {
        let obs = sample_trace().to_observations();
        assert_eq!(obs.len(), 2, "one trace row + one span row");
        assert_eq!(obs[0].subject, "trace:t1");
        assert_eq!(obs[1].subject, "span:s1");
        // The root row is self-contained: it carries the span it nests.
        let root: TraceRecord = serde_json::from_str(&obs[0].body).unwrap();
        assert_eq!(root.spans.len(), 1);
        assert_eq!(obs[0].duration_ms, Some(42));
        // And the span row is placeable on its own.
        let span: SpanRecord = serde_json::from_str(&obs[1].body).unwrap();
        assert_eq!(span.trace_id, "t1");
    }

    #[test]
    fn an_unverifiable_check_is_not_scored_as_a_pass_or_a_failure() {
        let s = FeedbackScore::checked("check:lint", "unverifiable", "clippy not installed");
        assert_eq!(s.value, 0.0, "unverifiable is not a pass");
        assert_eq!(s.kind, ScoreKind::Categorical);
        assert_eq!(s.label.as_deref(), Some("unverifiable"));
        assert_ne!(
            s.label.as_deref(),
            Some("fail"),
            "a missing tool must not read as a broken change"
        );
    }

    #[test]
    fn reading_back_ignores_rows_that_are_not_traces_or_do_not_parse() {
        let t = sample_trace();
        let mut obs = t.to_observations();
        obs.push(Observation::new("runtime", "decision:7").with_body("{\"not\":\"a trace\"}"));
        obs.push(Observation::new("trace", "trace:broken").with_body("{truncated"));
        let found = traces_in(&obs);
        assert_eq!(found.len(), 1, "one real trace, the rest skipped");
        assert_eq!(found[0].id, "t1");
        assert_eq!(find_trace(&obs, "t1").map(|f| f.id), Some("t1".into()));
        assert_eq!(
            find_trace(&obs, "trace:t1").map(|f| f.id),
            Some("t1".into()),
            "the prefix is optional"
        );
        assert!(find_trace(&obs, "nope").is_none());
    }

    #[test]
    fn usage_serialises_absence_rather_than_zero() {
        let json = serde_json::to_string(&Usage::default()).unwrap();
        assert_eq!(json, "{}", "nothing measured writes no token fields");
    }
}
