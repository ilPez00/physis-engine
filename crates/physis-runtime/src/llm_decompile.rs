//! K1 — the analytic decompiler's first half: `llm trace` rows → a typed
//! operation graph, with no LLM on the path.
//!
//! [`crate::llm_trace::LlmTrace`] records one model round-trip as a flat row.
//! This module folds rows into a typed graph of observed steps — each step
//! carries a typed actor, a parsed backend, typed input/output, a typed
//! outcome, and an evidence pointer back to the exact row (`seq` + the row's
//! own timestamp). The fold is deterministic: same rows in, byte-identical IR
//! out, always. The graph part is honest about what a log can support: steps
//! are ordered, and recurring shapes (same actor + provider + outcome) are
//! folded into counts — the recurring shapes are what K2 compiles.
//!
//! Nothing here calls a model, guesses at prompt bodies (only digests exist),
//! or reinterprets a redaction. A transport failure is a step whose output is
//! [`Io::Failed`], because a failed call is also something that happened.

use crate::llm_trace::LlmTrace;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

/// Who asked, typed from the free-form `actor` string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum OpActor {
    /// The `physis ask` / one-shot surface.
    Ask,
    /// The chat surface.
    Chat,
    /// A test.
    Test,
    /// Anything else, verbatim — an unknown actor is data, not an error.
    Other(String),
}

impl OpActor {
    fn parse(actor: &str) -> Self {
        match actor {
            "llm-ask" | "ask" => Self::Ask,
            "chat" => Self::Chat,
            "test" => Self::Test,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Provider and model, parsed from the resolver label (`ollama:gemma4:e2b`).
/// A label with no `:` is provider-only and the model is absent — that is
/// what the row says, not a parse failure.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Backend {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Backend {
    fn parse(label: &str) -> Self {
        match label.split_once(':') {
            Some((provider, model)) => Self {
                provider: provider.to_string(),
                model: Some(model.to_string()),
            },
            None => Self {
                provider: label.to_string(),
                model: None,
            },
        }
    }
}

/// The outcome, typed. An unknown outcome string is kept verbatim: the fold
/// must not silently reclassify a row it does not recognize.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum Outcome {
    Reply,
    TransportError,
    Unavailable,
    Other(String),
}

impl Outcome {
    fn parse(outcome: &str) -> Self {
        match outcome {
            "reply" => Self::Reply,
            "transport-error" => Self::TransportError,
            "unavailable" => Self::Unavailable,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Typed input or output of a step. The prompt body never exists in a trace
/// (only its digest), so there is nothing here to leak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum Io {
    /// Bytes sent, with their sha256 (the row's own `prompt_digest`).
    Prompt { bytes: usize, digest: String },
    /// Bytes received, with their sha256 computed here, and whether the
    /// reply was cut at the trace bound.
    Reply {
        bytes: usize,
        digest: String,
        truncated: bool,
    },
    /// A transport failure: the call happened, nothing came back.
    Failed,
}

/// Pointer back to the exact source row: its `seq` in the trace log and the
/// timestamp the producer stamped. This is what makes every claim in the IR
/// checkable against the log it was folded from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Evidence {
    pub seq: u64,
    pub at: String,
}

/// One observed step: one model round-trip, decompiled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpStep {
    pub evidence: Evidence,
    pub actor: OpActor,
    pub backend: Backend,
    pub input: Io,
    pub output: Io,
    pub outcome: Outcome,
    pub latency_ms: u64,
}

/// A recurring shape: the same actor calling the same provider with the same
/// outcome, folded into one row with a count and the seq range it spans.
/// Sorted deterministically; this is the seam K2 compiles against.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct OpShape {
    pub actor: OpActor,
    pub provider: String,
    pub outcome: Outcome,
    pub count: usize,
    pub first_seq: u64,
    pub last_seq: u64,
}

/// The decompiled operation graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpGraph {
    /// Every step, ordered by `evidence.seq` (ties broken by `at`, which the
    /// producer stamps monotonically; the tiebreak keeps the fold total).
    pub steps: Vec<OpStep>,
    /// Recurring shapes, sorted by (actor, provider, outcome).
    pub shapes: Vec<OpShape>,
}

impl OpGraph {
    /// Canonical JSON, field order fixed by the struct declarations. Two
    /// folds of the same rows produce byte-identical output — that is the
    /// stability the K1 gate pins.
    pub fn to_canonical_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// sha256 of the canonical JSON, for pins and receipts.
    pub fn digest(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.to_canonical_json().as_bytes());
        format!("{:x}", h.finalize())
    }
}

/// Fold trace rows into the typed operation graph. Deterministic: the output
/// depends only on the row set, never on iteration order, time, or locale.
pub fn fold(traces: &[LlmTrace]) -> OpGraph {
    let mut rows: Vec<&LlmTrace> = traces.iter().collect();
    rows.sort_by(|a, b| (a.seq, &a.at).cmp(&(b.seq, &b.at)));

    let steps: Vec<OpStep> = rows
        .iter()
        .map(|t| OpStep {
            evidence: Evidence {
                seq: t.seq,
                at: t.at.clone(),
            },
            actor: OpActor::parse(&t.actor),
            backend: Backend::parse(&t.backend),
            input: Io::Prompt {
                bytes: t.prompt_bytes,
                digest: t.prompt_digest.clone(),
            },
            output: match t.outcome.as_str() {
                "reply" => Io::Reply {
                    bytes: t.reply_bytes,
                    digest: t.reply_digest(),
                    truncated: t.truncated,
                },
                _ => Io::Failed,
            },
            outcome: Outcome::parse(&t.outcome),
            latency_ms: t.latency_ms,
        })
        .collect();

    // Recurring shapes: key = (actor, provider, outcome); rows are already in
    // seq order, so first/last fall out of the walk.
    let mut order: Vec<(OpActor, String, Outcome)> = Vec::new();
    let mut acc: std::collections::HashMap<(OpActor, String, Outcome), (usize, u64, u64)> =
        std::collections::HashMap::new();
    for t in &rows {
        let key = (
            OpActor::parse(&t.actor),
            Backend::parse(&t.backend).provider,
            Outcome::parse(&t.outcome),
        );
        let e = acc.entry(key.clone()).or_insert((0, t.seq, t.seq));
        e.0 += 1;
        e.1 = e.1.min(t.seq);
        e.2 = e.2.max(t.seq);
        if !order.contains(&key) {
            order.push(key);
        }
    }
    let mut shapes: Vec<OpShape> = order
        .into_iter()
        .map(|key| {
            let (count, first_seq, last_seq) = acc[&key];
            OpShape {
                actor: key.0,
                provider: key.1,
                outcome: key.2,
                count,
                first_seq,
                last_seq,
            }
        })
        .collect();
    shapes.sort();

    OpGraph { steps, shapes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: u64, actor: &str, backend: &str, outcome: &str, reply: &str) -> LlmTrace {
        LlmTrace {
            seq,
            at: format!("2026-12-04T09:00:{:02}.000000000+00:00", seq),
            actor: actor.into(),
            backend: backend.into(),
            prompt_digest: crate::llm_trace::digest(&format!("prompt-{seq}")),
            prompt_bytes: 10 + seq as usize,
            reply: reply.into(),
            reply_bytes: reply.len(),
            truncated: false,
            outcome: outcome.into(),
            latency_ms: 100 + seq,
        }
    }

    #[test]
    fn the_fold_is_deterministic_regardless_of_input_order() {
        let mut a = vec![
            row(2, "chat", "ollama:m1", "reply", "ok"),
            row(1, "llm-ask", "ollama:m1", "reply", "hi"),
            row(3, "test", "stub:m", "transport-error", ""),
        ];
        let graph_a = fold(&a);
        a.reverse();
        let graph_b = fold(&a);
        assert_eq!(graph_a, graph_b, "same rows, different order, same IR");
        assert_eq!(graph_a.to_canonical_json(), graph_b.to_canonical_json());
        // Steps are seq-ordered whatever the input order was.
        let seqs: Vec<u64> = graph_a.steps.iter().map(|s| s.evidence.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }

    #[test]
    fn every_field_is_typed_and_the_evidence_points_at_the_row() {
        let g = fold(&[row(7, "llm-ask", "ollama:gemma4:e2b", "reply", "ok")]);
        let s = &g.steps[0];
        assert_eq!(
            s.evidence,
            Evidence {
                seq: 7,
                at: "2026-12-04T09:00:07.000000000+00:00".into()
            }
        );
        assert_eq!(s.actor, OpActor::Ask);
        assert_eq!(
            s.backend,
            Backend {
                provider: "ollama".into(),
                model: Some("gemma4:e2b".into())
            }
        );
        match &s.input {
            Io::Prompt { bytes, digest } => {
                assert_eq!(*bytes, 17);
                assert_eq!(digest, &crate::llm_trace::digest("prompt-7"));
            }
            other => panic!("input should be a Prompt, got {other:?}"),
        }
        match &s.output {
            Io::Reply { truncated, .. } => assert!(!truncated),
            other => panic!("output should be a Reply, got {other:?}"),
        }
        assert_eq!(s.outcome, Outcome::Reply);
    }

    #[test]
    fn a_transport_failure_is_a_step_whose_output_failed() {
        let g = fold(&[row(1, "test", "stub:m", "transport-error", "")]);
        assert_eq!(g.steps[0].output, Io::Failed);
        assert_eq!(g.steps[0].outcome, Outcome::TransportError);
    }

    #[test]
    fn an_unknown_actor_or_outcome_is_kept_verbatim_not_reclassified() {
        let g = fold(&[row(1, "night-shift", "fake", "weird-outcome", "x")]);
        assert_eq!(g.steps[0].actor, OpActor::Other("night-shift".into()));
        assert_eq!(g.steps[0].outcome, Outcome::Other("weird-outcome".into()));
        // A provider-only backend label parses without a model.
        assert_eq!(
            g.steps[0].backend,
            Backend {
                provider: "fake".into(),
                model: None
            }
        );
    }

    #[test]
    fn recurring_shapes_fold_with_counts_and_seq_spans() {
        let g = fold(&[
            row(1, "llm-ask", "ollama:m1", "reply", "a"),
            row(2, "llm-ask", "ollama:m1", "reply", "b"),
            row(3, "chat", "ollama:m1", "reply", "c"),
            row(4, "llm-ask", "ollama:m1", "transport-error", ""),
        ]);
        assert_eq!(g.shapes.len(), 3, "ask/reply, chat/reply, ask/error");
        let ask_reply = g
            .shapes
            .iter()
            .find(|s| s.actor == OpActor::Ask && s.outcome == Outcome::Reply)
            .expect("ask+reply shape");
        assert_eq!(ask_reply.count, 2);
        assert_eq!((ask_reply.first_seq, ask_reply.last_seq), (1, 2));
        // Shapes are sorted by (actor, provider, outcome): Ask before Chat,
        // Reply before TransportError within Ask.
        assert!(g.shapes[0].actor == OpActor::Ask && g.shapes[0].outcome == Outcome::Reply);
        assert!(
            g.shapes[1].actor == OpActor::Ask && g.shapes[1].outcome == Outcome::TransportError
        );
        assert!(g.shapes[2].actor == OpActor::Chat);
    }

    #[test]
    fn the_digest_is_stable_across_folds() {
        let rows = vec![
            row(1, "llm-ask", "ollama:m1", "reply", "a"),
            row(2, "chat", "stub:m", "transport-error", ""),
        ];
        assert_eq!(fold(&rows).digest(), fold(&rows).digest());
    }
}
