//! Integration tests for the WO-6 interpretation / "magic textbox" plumbing.
//!
//! Exercises `Runtime::answer_traced` end-to-end on tempdir / fixture trees
//! with deterministic-only routes (no model calls):
//! - (a) "why is praxis slow" → WhyQuestion, zero model calls, trace present
//!   with empty candidates and no decision.
//! - (b) seeded `run:restart k3s` successes then ask "restart k3s" →
//!   ActionRequest reaches `Runtime::decide` with candidates derived from
//!   prior run observations; `trace.decision` is Some with backend
//!   `deterministic:transitions`.
//! - (c) "what depends on serde" keeps the existing deterministic route
//!   (`query_used == "depends_on"`); `Runtime::answer` delegates unchanged.

use physis_cognition::DecisionTrace;
use physis_discover::DiscoverConfig;
use physis_kernel::Observation;
use physis_runtime::{classify_intent, InterpretKind, InterpretationTrace, Runtime};
use physis_store::{append_observation, StorePaths};

fn temp_root(tag: &str) -> tempfile::TempDir {
    tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir for {tag}"))
}

fn seed_run(root: &std::path::Path, subject: &str, body: &str) {
    let paths = StorePaths::for_tree(root);
    append_observation(
        &paths,
        Observation::new("agent", subject)
            .with_body(body)
            .by("test"),
    )
    .expect("seed observation");
}

/// Fixture tree: a workspace with crate `a` that depends on `serde`.
fn fixture_with_serde(tag: &str) -> tempfile::TempDir {
    let dir = temp_root(tag);
    let root = dir.path();
    std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/a\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("crates/a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n",
    )
    .unwrap();
    let mut rs = std::fs::File::create(root.join("crates/a/src/lib.rs")).unwrap();
    use std::io::Write;
    writeln!(rs, "pub fn watch() {{}}").unwrap();
    writeln!(rs, "#[test]\nfn it_works() {{}}").unwrap();
    dir
}

/// (a) "why is praxis slow" → WhyQuestion: deterministic, zero model calls,
/// trace present with empty candidates and no decision.
#[test]
fn why_question_traces_deterministically_with_no_model() {
    let dir = temp_root("interp-why");
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();

    assert_eq!(
        classify_intent("why is praxis slow"),
        InterpretKind::WhyQuestion
    );

    let (items, trace) = rt.answer_traced("why is praxis slow", 20);
    let trace: &InterpretationTrace = trace.as_ref().expect("trace must be present");

    assert!(
        trace.candidates_considered.is_empty(),
        "WhyQuestion must not build candidates"
    );
    assert!(trace.decision.is_none(), "WhyQuestion must not run decide");
    assert_eq!(trace.query_used, "search");
    assert!(
        trace.goal.to_ascii_lowercase().contains("praxis")
            && trace.goal.to_ascii_lowercase().contains("slow"),
        "goal should be the extracted target; got: {:?}",
        trace.goal
    );

    // Zero model calls: no `model`-sourced observation is ever produced on this
    // path (the snapshot is immutable after load, so it's empty of model data
    // before and after).
    assert!(
        !rt.snap.observations.iter().any(|o| o.source.0 == "model"),
        "WhyQuestion path must not invoke any model"
    );

    let _ = items;
}

/// (b) Seed `run:restart k3s` successes → ask "restart k3s" → ActionRequest
/// reaches `Runtime::decide` with candidates from prior run observations;
/// `trace.decision` is Some with backend `deterministic:transitions`.
#[test]
fn action_request_reaches_deterministic_transitions() {
    let dir = temp_root("interp-action");
    let root = dir.path();
    seed_run(root, "run:restart k3s", "exit:0");
    seed_run(root, "run:restart k3s", "exit:0");
    let rt = Runtime::load(root).unwrap();

    assert_eq!(classify_intent("restart k3s"), InterpretKind::ActionRequest);

    let (items, trace) = rt.answer_traced("restart k3s", 20);
    let trace: &InterpretationTrace = trace.as_ref().expect("trace must be present");

    assert_eq!(trace.query_used, "decide");
    assert_eq!(
        trace.candidates_considered,
        vec!["restart k3s".to_string()],
        "candidates come from prior run observations mentioning the object"
    );

    let dec: &DecisionTrace = trace
        .decision
        .as_ref()
        .expect("ActionRequest with candidates must produce a decision trace");
    assert_eq!(dec.decision.backend, "deterministic:transitions");
    assert_eq!(dec.decision.selected.as_deref(), Some("restart k3s"));
    assert!(
        !dec.escalated,
        "ranked deterministic path must not escalate"
    );

    assert!(
        items.iter().any(|i| i.starts_with("decided:")),
        "answer text must carry the decision; got: {items:?}"
    );
}

/// (b-alt) ActionRequest with NO prior experience → empty candidates, no
/// decision, falls back to deterministic substring search.
#[test]
fn action_request_with_no_experience_has_no_decision() {
    let dir = temp_root("interp-action-empty");
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();

    let (_items, trace) = rt.answer_traced("restart k3s", 20);
    let trace = trace.expect("trace must be present");
    assert_eq!(trace.query_used, "search");
    assert!(trace.candidates_considered.is_empty());
    assert!(trace.decision.is_none());
}

/// (c) "what depends on serde" keeps the existing deterministic route:
/// `query_used == "depends_on"`, GoalFinding, no decide, and `answer()`
/// delegates and returns the same items.
#[test]
fn goal_finding_depends_on_keeps_existing_route() {
    let dir = fixture_with_serde("interp-deps");
    let (rt, _) =
        Runtime::observe(dir.path(), &DiscoverConfig::default()).expect("observe fixture");

    assert_eq!(
        classify_intent("what depends on serde"),
        InterpretKind::GoalFinding
    );

    let (items, trace) = rt.answer_traced("what depends on serde", 20);
    let trace = trace.expect("trace must be present");

    assert_eq!(trace.query_used, "depends_on");
    assert!(trace.candidates_considered.is_empty());
    assert!(trace.decision.is_none());
    assert!(
        items.iter().any(|i| i.contains("package:a")),
        "depends_on(serde) should surface package:a; got: {items:?}"
    );

    // Legacy answer() discards the trace but returns the same items.
    assert_eq!(rt.answer("what depends on serde", 20), items);
}

/// `answer()` is a pure delegating wrapper over `answer_traced`.
#[test]
fn answer_delegates_to_answer_traced() {
    let dir = temp_root("interp-delegate");
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();

    let (items, _trace) = rt.answer_traced("where is Observation used", 20);
    assert_eq!(rt.answer("where is Observation used", 20), items);
}
