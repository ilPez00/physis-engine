//! An explicit, stack-shaped execution trace under construction.
//!
//! Opik keeps the open-span stack in a `contextvar` so a decorator can nest
//! without threading state through every call. Physis threads it instead:
//! `Runtime` is shared between surfaces, and hidden global state would let two
//! runs on one host attribute each other's spans. The stack is a value the
//! caller owns and passes down — the same discipline as everything else here.
//!
//! The builder never fails a run. An unfinished span, a score with nothing
//! open to attach to, or an `end` on an empty stack is a bug in the caller,
//! not a reason to abandon the work being traced.

use physis_cognition::trace::now_ms;
use physis_cognition::{ErrorInfo, FeedbackScore, SpanKind, SpanRecord, TraceRecord};

use crate::Runtime;

/// One trace being built. `finish` moves it into a [`TraceRecord`].
pub struct TraceContext {
    trace: TraceRecord,
    /// Open spans, innermost last. `open.last()` is the current span.
    open: Vec<SpanRecord>,
    /// Spans whose `end` was called, in the order they closed.
    finished: Vec<SpanRecord>,
    counter: u64,
}

impl TraceContext {
    /// Open a trace. `input` is what was asked for, in the caller's words.
    pub fn start(name: impl Into<String>, input: impl Into<String>) -> Self {
        let started_at_ms = now_ms();
        let name = name.into();
        Self {
            trace: TraceRecord {
                id: span_id(&name, started_at_ms, 0),
                name,
                started_at_ms,
                duration_ms: 0,
                revision: None,
                decision_seq: None,
                input: input.into(),
                output: String::new(),
                error: None,
                scores: Vec::new(),
                spans: Vec::new(),
            },
            open: Vec::new(),
            finished: Vec::new(),
            counter: 1,
        }
    }

    pub fn trace_id(&self) -> &str {
        &self.trace.id
    }

    /// Open a span nested under the innermost open span, or under the trace
    /// when nothing is open. Returns the span id.
    pub fn begin(
        &mut self,
        kind: SpanKind,
        name: impl Into<String>,
        input: impl Into<String>,
    ) -> String {
        let started_at_ms = now_ms();
        let name = name.into();
        let id = span_id(&name, started_at_ms, self.counter);
        self.counter += 1;
        let parent_span_id = self.open.last().map(|s| s.id.clone());
        self.open.push(SpanRecord {
            id: id.clone(),
            trace_id: self.trace.id.clone(),
            parent_span_id,
            name,
            kind,
            started_at_ms,
            duration_ms: 0,
            input: input.into(),
            output: String::new(),
            error: None,
            usage: Default::default(),
            scores: Vec::new(),
        });
        id
    }

    /// Close the innermost span with its result. No-op when nothing is open.
    pub fn end(&mut self, output: impl Into<String>) {
        let Some(mut span) = self.open.pop() else {
            return;
        };
        span.duration_ms = now_ms().saturating_sub(span.started_at_ms) as u64;
        span.output = output.into();
        self.finished.push(span);
    }

    /// Close the innermost span as a failure. The error travels on the span
    /// *and* on the trace, so a reader of either one sees it.
    pub fn fail(&mut self, error: ErrorInfo) {
        if let Some(mut span) = self.open.pop() {
            span.duration_ms = now_ms().saturating_sub(span.started_at_ms) as u64;
            span.error = Some(error.clone());
            self.finished.push(span);
        }
        self.trace.error = Some(error);
    }

    /// Attach a score to the innermost open span, or to the trace when nothing
    /// is open.
    pub fn score(&mut self, score: FeedbackScore) {
        match self.open.last_mut() {
            Some(span) => span.scores.push(score),
            None => self.trace.scores.push(score),
        }
    }

    /// Attach measured cost to the innermost open span. No-op when nothing is
    /// open: cost belongs to a step, and the trace as a whole is not a step.
    pub fn usage(&mut self, usage: physis_cognition::Usage) {
        if let Some(span) = self.open.last_mut() {
            span.usage = usage;
        }
    }

    /// The `decision:<seq>` observation this run produced, so acceptance can
    /// pair with the trace instead of guessing from log order.
    pub fn set_decision_seq(&mut self, seq: u64) {
        self.trace.decision_seq = Some(seq);
    }

    /// The world revision this run observed.
    pub fn set_revision(&mut self, revision: impl Into<String>) {
        self.trace.revision = Some(revision.into());
    }

    /// The trace's own result line (the spans carry theirs).
    pub fn set_output(&mut self, output: impl Into<String>) {
        self.trace.output = output.into();
    }

    /// Close the trace. Any span still open at this point is closed here with
    /// an empty output rather than dropped: work that ran without saying how
    /// it ended should still appear.
    pub fn finish(mut self) -> TraceRecord {
        while !self.open.is_empty() {
            self.end("");
        }
        self.trace.duration_ms = now_ms().saturating_sub(self.trace.started_at_ms) as u64;
        self.trace.spans = self.finished;
        self.trace
    }
}

/// A span id: `<name>-<millis>-<n>-<process>`. Time and a per-trace counter
/// keep two spans of the same name distinct; the pid keeps two processes
/// that started on the same millisecond distinct. Not random, so an id is
/// reproducible from the trace that carries it.
fn span_id(name: &str, at_ms: u128, n: u64) -> String {
    let slug: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("{slug}-{at_ms}-{n}-{}", std::process::id())
}

impl Runtime {
    /// Persist a finished trace into this tree's log: one `trace:<id>`
    /// observation and one `span:<id>` per span.
    ///
    /// Best-effort for the same reason `decide`'s `decision:<seq>` write is: a
    /// trace that cannot be appended must not fail the run it describes. The
    /// caller can tell nothing was written by looking for the subject.
    pub fn record_trace(&self, trace: &TraceRecord) {
        record_trace_at_paths(&self.paths, trace);
    }
}

/// The same write, for a caller that has a tree but no open [`Runtime`] — a
/// `solve` run writes its trace into the root store, not the worktree's.
pub fn record_trace_at(tree: &std::path::Path, trace: &TraceRecord) {
    record_trace_at_paths(&physis_store::StorePaths::for_tree(tree), trace);
}

fn record_trace_at_paths(paths: &physis_store::StorePaths, trace: &TraceRecord) {
    for obs in trace.to_observations() {
        let _ = physis_store::append_observation(paths, obs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_cognition::FeedbackScore;

    #[test]
    fn a_child_span_names_the_open_span_as_its_parent() {
        let mut tr = TraceContext::start("solve", "fix the test");
        let outer = tr.begin(SpanKind::Act, "act", "cargo test");
        let inner = tr.begin(SpanKind::Verify, "ladder", "cargo test");
        tr.end("1 check");
        tr.end("status=completed");
        let trace = tr.finish();
        assert_eq!(trace.spans.len(), 2);
        let by_id = |id: &str| trace.spans.iter().find(|s| s.id == id).unwrap();
        assert_eq!(
            by_id(&outer).parent_span_id,
            None,
            "outer is a child of the trace"
        );
        assert_eq!(
            by_id(&inner).parent_span_id.as_deref(),
            Some(outer.as_str()),
            "the inner span nests under the span that was open when it began"
        );
    }

    #[test]
    fn a_score_lands_on_the_open_span_not_on_the_trace() {
        let mut tr = TraceContext::start("solve", "x");
        tr.begin(SpanKind::Verify, "ladder", "cargo test");
        tr.score(FeedbackScore::verified("check:test", false, "exit 1"));
        tr.end("1 check");
        tr.score(FeedbackScore::verified(
            "verified-task-success",
            false,
            "Failed",
        ));
        let trace = tr.finish();
        assert_eq!(trace.spans[0].scores.len(), 1);
        assert_eq!(trace.spans[0].scores[0].name, "check:test");
        assert_eq!(
            trace.scores.len(),
            1,
            "the trace-level score stayed on the trace"
        );
        assert_eq!(trace.scores[0].name, "verified-task-success");
    }

    #[test]
    fn ending_nothing_is_a_no_op_not_a_panic() {
        let mut tr = TraceContext::start("solve", "x");
        tr.end("stray");
        tr.fail(ErrorInfo::new("solve:stray", "no span was open"));
        let trace = tr.finish();
        assert!(trace.spans.is_empty());
        assert_eq!(
            trace.error.as_ref().map(|e| e.kind.as_str()),
            Some("solve:stray"),
            "a failure with no open span still lands on the trace"
        );
    }

    #[test]
    fn a_span_left_open_is_closed_by_finish_rather_than_lost() {
        let mut tr = TraceContext::start("solve", "x");
        tr.begin(SpanKind::Act, "act", "cargo test");
        let trace = tr.finish();
        assert_eq!(trace.spans.len(), 1, "unfinished work still appears");
        assert_eq!(trace.spans[0].output, "");
    }

    #[test]
    fn a_failure_marks_the_span_and_the_trace() {
        let mut tr = TraceContext::start("solve", "x");
        tr.begin(SpanKind::Act, "act", "cargo test");
        tr.fail(ErrorInfo::new("solve:spawn-failed", "no such binary"));
        let trace = tr.finish();
        assert_eq!(
            trace.spans[0].error.as_ref().unwrap().kind,
            "solve:spawn-failed"
        );
        assert_eq!(trace.error.as_ref().unwrap().kind, "solve:spawn-failed");
    }
}
