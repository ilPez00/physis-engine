//! K1 gate: a frozen trace set folds to a stable IR, deterministically.
//!
//! The fixture is real producer output, frozen 2026-12-04: the bigstore
//! store's own `llm-ask` row plus the trace-bound, trace-error and
//! trace-boundary scratch stores' rows (truncated, transport-error). If the
//! digest pin below fails, the IR changed shape — update the pin deliberately
//! and say what changed, exactly like the MCP catalogue pin.

use physis_runtime::llm_decompile::{fold, Io, OpActor, Outcome};
use physis_runtime::llm_trace;

const FROZEN: &str = include_str!("fixtures/llm-traces-frozen-2026-12-04.jsonl");

fn load_frozen() -> Vec<llm_trace::LlmTrace> {
    let rows: Vec<llm_trace::LlmTrace> = FROZEN
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("fixture row parses"))
        .collect();
    assert!(!rows.is_empty(), "the frozen fixture is empty");
    rows
}

#[test]
fn the_frozen_set_folds_deterministically() {
    let rows = load_frozen();
    let a = fold(&rows);
    let b = fold(&rows);
    assert_eq!(a, b, "two folds of the same rows differ");
    assert_eq!(
        a.to_canonical_json(),
        b.to_canonical_json(),
        "canonical JSON is not byte-stable"
    );
    // And the fold does not depend on the order the rows arrive in.
    let mut reversed = rows.clone();
    reversed.reverse();
    assert_eq!(fold(&reversed), a, "row order changed the IR");
}

#[test]
fn the_frozen_set_folds_to_the_pinned_ir() {
    let graph = fold(&load_frozen());
    // Pinned 2026-12-04 against the frozen fixture (5 real producer rows:
    // the bigstore llm-ask row, one trace-bound truncated row, two
    // trace-error transport failures, one trace-boundary truncated row).
    // Deliberate updates only: name what changed in the IR when you move
    // this.
    assert_eq!(
        graph.digest(),
        "1f78a9d7c672cc7761d1528438e9a323747ac6ff341f55b90270f97324bf7631",
        "the operation IR changed shape — re-pin deliberately and record why"
    );
}

#[test]
fn every_step_carries_typed_fields_and_an_evidence_pointer() {
    let graph = fold(&load_frozen());
    let rows = load_frozen();
    assert_eq!(graph.steps.len(), 5, "one step per frozen row");
    for step in &graph.steps {
        // Evidence pointer: the seq exists in the source rows and the
        // timestamp is the row's own.
        let row = rows
            .iter()
            .find(|r| r.seq == step.evidence.seq && r.at == step.evidence.at);
        assert!(row.is_some(), "evidence pointer does not resolve to a row");
        // Input is always a Prompt with the row's own digest.
        match &step.input {
            Io::Prompt { digest, bytes } => {
                let r = row.unwrap();
                assert_eq!(digest, &r.prompt_digest);
                assert_eq!(*bytes, r.prompt_bytes);
            }
            other => panic!("input is not a Prompt: {other:?}"),
        }
    }
    // The bigstore row is the ask surface on ollama with a reply.
    let ask = graph
        .steps
        .iter()
        .find(|s| s.actor == OpActor::Ask)
        .expect("the frozen set has an llm-ask row");
    assert_eq!(ask.backend.provider, "ollama");
    assert_eq!(ask.backend.model.as_deref(), Some("gemma4:e2b"));
    assert_eq!(ask.outcome, Outcome::Reply);
    assert_eq!(ask.latency_ms, 12158);
    // The error rows type as Failed outputs with the typed outcome.
    let failed: Vec<_> = graph
        .steps
        .iter()
        .filter(|s| s.outcome == Outcome::TransportError)
        .collect();
    assert_eq!(failed.len(), 2, "two transport-error rows are frozen");
    assert!(failed.iter().all(|s| s.output == Io::Failed));
    // The truncated rows type as truncated replies.
    let truncated: Vec<_> = graph
        .steps
        .iter()
        .filter(|s| {
            matches!(
                &s.output,
                Io::Reply {
                    truncated: true,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(truncated.len(), 2, "two truncated rows are frozen");
}

#[test]
fn the_shapes_fold_is_consistent_with_the_steps() {
    let graph = fold(&load_frozen());
    let total: usize = graph.shapes.iter().map(|s| s.count).sum();
    assert_eq!(total, graph.steps.len(), "shapes must partition the steps");
    for shape in &graph.shapes {
        assert!(shape.first_seq <= shape.last_seq);
        assert!(shape.count >= 1);
    }
}
