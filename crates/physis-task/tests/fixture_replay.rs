//! The failure → fixture → replay loop, on a real repository.
//!
//! Steps 5, 8 and 9 of the brief live here: a failed run is materialised as a
//! replayable case (5), the replay is a subsequent comparable task driven
//! entirely by stored evidence (8), and what it establishes is reported rather
//! than assumed (9).

use std::path::Path;
use std::process::Command;

use physis_task::fixture::{replay, Fixture};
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

/// A repo whose check fails until the act copies `good.txt` over `a.txt`.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("a.txt"), "broken\n").unwrap();
    std::fs::write(dir.path().join("good.txt"), "fixed\n").unwrap();
    std::fs::write(
        dir.path().join("check.sh"),
        "#!/usr/bin/env bash\ngrep -q fixed a.txt\n",
    )
    .unwrap();
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "seed"]);
    dir
}

fn engine_of(root: &Path) -> physis_runtime::Runtime {
    physis_runtime::Runtime::observe(root, &Default::default())
        .unwrap()
        .0
}

fn run(root: &Path, act: &[&str], record_fixture: bool) -> physis_task::solve::SolveReport {
    let rt = engine_of(root);
    let engine = physis_query::QueryEngine::new(&rt.snap);
    solve(
        SolveRequest {
            root: root.to_path_buf(),
            intent: "make the check pass".into(),
            target: "a.txt".into(),
            desired_state: "a.txt contains fixed".into(),
            execute: act.iter().map(|s| s.to_string()).collect(),
            checks: vec![CheckSpec::parse("bash check.sh").unwrap()],
            editor: Vec::new(),
            attempts: 1,
            budget: 200,
            timeout_secs: 30,
            record_fixture,
        },
        &engine,
    )
    .unwrap()
}

fn fixtures(root: &Path) -> Vec<Fixture> {
    let paths = physis_store::StorePaths::for_tree(root);
    let (obs, _) = physis_store::load_observations(&paths.observations());
    obs.iter()
        .filter(|o| o.subject.starts_with("fixture:"))
        .filter_map(|o| serde_json::from_str::<Fixture>(&o.body).ok())
        .collect()
}

#[test]
fn a_failed_run_leaves_a_fixture_carrying_the_recipe_and_the_derived_verdict() {
    let dir = repo();
    let report = run(dir.path(), &["true"], true);

    assert_eq!(report.outcome.verdict, physis_task::Verdict::Failed);
    let id = report
        .fixture_id
        .clone()
        .expect("a failed run records a case");
    let all = fixtures(dir.path());
    assert_eq!(all.len(), 1, "one failure, one case");
    let f = &all[0];
    assert_eq!(f.id, id);
    assert_eq!(f.expected_verdict, physis_task::Verdict::Failed);
    assert_eq!(f.expected_check, "failed", "the label the ladder derived");
    assert_eq!(f.constraint.target, "a.txt");
    assert_eq!(f.constraint.execute, vec!["true".to_string()]);
    assert_eq!(f.checks().len(), 1, "the ladder travels with the case");
    assert_eq!(f.trace_id, report.trace_id, "the case cites its own trace");
}

#[test]
fn a_successful_run_leaves_no_fixture() {
    let dir = repo();
    let report = run(dir.path(), &["cp", "good.txt", "a.txt"], true);
    assert_eq!(report.outcome.verdict, physis_task::Verdict::Success);
    assert!(report.fixture_id.is_none());
    assert!(
        fixtures(dir.path()).is_empty(),
        "a success has nothing to regress against"
    );
}

#[test]
fn replaying_a_recorded_failure_reproduces_it_from_the_stored_evidence_alone() {
    let dir = repo();
    let recorded = run(dir.path(), &["true"], true);
    let f = fixtures(dir.path()).pop().expect("a recorded case");

    // Nothing is passed in but the fixture and the tree: the replay rebuilds
    // the act and the ladder from the stored recipe.
    let rt = engine_of(dir.path());
    let engine = physis_query::QueryEngine::new(&rt.snap);
    let out = replay(&f, dir.path(), &engine).unwrap();

    assert!(
        out.reproduced(),
        "the same act against the same ladder must fail the same way: {:?} vs {:?}",
        out.expected_verdict,
        out.actual_verdict
    );
    assert_eq!(out.actual_check, "failed");
    assert_eq!(out.expected_verdict, recorded.outcome.verdict);
    assert_ne!(
        out.trace_id, recorded.trace_id,
        "the replay is its own evidence"
    );

    // A replay must not mint a copy of the case it is replaying.
    assert_eq!(
        fixtures(dir.path()).len(),
        1,
        "replaying does not record a second fixture"
    );
}

#[test]
fn a_case_that_stops_failing_reports_not_reproduced_rather_than_success() {
    let dir = repo();
    run(dir.path(), &["true"], true);
    let f = fixtures(dir.path()).pop().expect("a recorded case");

    // Change the world the case was recorded against: the check now passes on
    // its own, so the recorded failure must not silently read as reproduced.
    git(dir.path(), &["checkout", "-q", "--", "."]);
    std::fs::write(dir.path().join("a.txt"), "fixed\n").unwrap();
    git(dir.path(), &["commit", "-q", "-am", "world moved"]);

    let rt = engine_of(dir.path());
    let engine = physis_query::QueryEngine::new(&rt.snap);
    let out = replay(&f, dir.path(), &engine).unwrap();
    assert!(!out.reproduced());
    assert_eq!(out.label(), "NOT REPRODUCED");
}

#[test]
fn the_same_recipe_keeps_one_address_across_runs() {
    let dir = repo();
    let a = run(dir.path(), &["true"], true).fixture_id.unwrap();
    let b = run(dir.path(), &["true"], true).fixture_id.unwrap();
    assert_eq!(a, b, "the same act and ladder is the same case");
    assert_eq!(
        fixtures(dir.path()).len(),
        2,
        "each failure is its own record"
    );
}
