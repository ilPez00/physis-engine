//! The acceptance test for the trace layer: a real `solve` run whose check
//! fails must leave behind a typed trace in which the failure is a score with
//! a label, not a sentence someone has to re-read.

use std::path::Path;
use std::process::Command;

use physis_task::solve::{solve, CheckSpec, SolveRequest};

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "physis-test")
        .env("GIT_AUTHOR_EMAIL", "test@invalid")
        .env("GIT_COMMITTER_NAME", "physis-test")
        .env("GIT_COMMITTER_EMAIL", "test@invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo_with_one_commit() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
    git(dir.path(), &["add", "a.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "seed"]);
    dir
}

fn run_with_check(check: &[&str]) -> (tempfile::TempDir, physis_task::solve::SolveReport) {
    let dir = repo_with_one_commit();
    let (rt, _) = physis_runtime::Runtime::observe(dir.path(), &Default::default()).unwrap();
    let engine = physis_query::QueryEngine::new(&rt.snap);
    let report = solve(
        SolveRequest {
            root: dir.path().to_path_buf(),
            intent: "make the check pass".into(),
            target: "a.txt".into(),
            desired_state: "check passes".into(),
            execute: vec!["sh".into(), "-c".into(), "echo more >> a.txt".into()],
            checks: check.iter().map(|c| CheckSpec::parse(c).unwrap()).collect(),
            editor: Vec::new(),
            attempts: 1,
            budget: 200,
            timeout_secs: 30,
            record_fixture: true,
        },
        &engine,
    )
    .unwrap();
    (dir, report)
}

#[test]
fn a_failing_solve_leaves_a_trace_scoring_the_check_that_failed() {
    let (dir, report) = run_with_check(&["false"]);

    assert_eq!(
        report.outcome.verdict,
        physis_task::Verdict::Failed,
        "a red check must not be recorded as success"
    );

    let paths = physis_store::StorePaths::for_tree(dir.path());
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let trace_obs = obs
        .iter()
        .find(|o| o.subject == format!("trace:{}", report.trace_id))
        .expect("the run must cite a trace that exists in the log");
    let trace: physis_cognition::TraceRecord = serde_json::from_str(&trace_obs.body).unwrap();

    let failed_check = trace
        .spans
        .iter()
        .flat_map(|s| &s.scores)
        .find(|s| s.name.starts_with("check:"))
        .expect("the ladder's verdict must be a score on a span");
    assert_eq!(failed_check.kind, physis_cognition::ScoreKind::Categorical);
    assert_eq!(failed_check.label.as_deref(), Some("failed"));
    assert_eq!(failed_check.value, 0.0);

    let verdict = trace
        .scores
        .iter()
        .find(|s| s.name == "verified-task-success")
        .expect("the derived verdict is a score on the trace");
    assert_eq!(verdict.value, 0.0);
    assert_eq!(verdict.source, "verification");

    let ladder = trace
        .spans
        .iter()
        .find(|s| s.kind == physis_cognition::SpanKind::Verify)
        .expect("the ladder is its own span");
    assert!(
        ladder.scores.iter().all(|s| s.value == 0.0),
        "a failing rung is never scored as a pass"
    );
}

#[test]
fn a_passing_solve_scores_the_check_and_the_verdict_as_passes() {
    let (dir, report) = run_with_check(&["true"]);
    assert_eq!(report.outcome.verdict, physis_task::Verdict::Success);

    let paths = physis_store::StorePaths::for_tree(dir.path());
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let trace: physis_cognition::TraceRecord = obs
        .iter()
        .find(|o| o.subject == format!("trace:{}", report.trace_id))
        .and_then(|o| serde_json::from_str(&o.body).ok())
        .expect("a trace");

    assert_eq!(
        trace
            .scores
            .iter()
            .find(|s| s.name == "verified-task-success")
            .map(|s| s.value),
        Some(1.0)
    );
}

#[test]
fn an_unverifiable_check_is_labelled_apart_from_a_failed_one() {
    // A check that cannot start (no such binary) must not be scored as a
    // failure of the change.
    let (dir, report) = run_with_check(&["physis-no-such-binary --version"]);
    assert_eq!(
        report.checks[0].status,
        physis_task::CheckStatus::Unverifiable
    );

    let paths = physis_store::StorePaths::for_tree(dir.path());
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let trace: physis_cognition::TraceRecord = obs
        .iter()
        .find(|o| o.subject == format!("trace:{}", report.trace_id))
        .and_then(|o| serde_json::from_str(&o.body).ok())
        .expect("a trace");

    let labels: Vec<&str> = trace
        .spans
        .iter()
        .flat_map(|s| &s.scores)
        .filter_map(|s| s.label.as_deref())
        .collect();
    assert!(
        labels.contains(&"unverifiable"),
        "a missing tool says so: {labels:?}"
    );
    assert!(
        !labels.contains(&"failed"),
        "and it is not blamed on the change"
    );
}
