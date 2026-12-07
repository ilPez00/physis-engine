//! Crystallization end-to-end: an accepted outcome compiles a quarantined
//! rule; explicit activation lets it replay; replay evidence accumulates from
//! accepted and failed outcomes; measured failure demotes it.
//!
//! The rule under test is the thesis: a trace is never compiled without an
//! accepted outcome, never activated automatically, and never trusted after
//! measurement says it fails.

use physis_cognition::{OptionCandidate, State};
use physis_kernel::Observation;
use physis_runtime::Runtime;
use physis_store::{append_observation, StorePaths};

fn root(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir for {tag}"));
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    let cfg = physis_config::RuntimeConfig::path_for(dir.path());
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, r#"{"sys1_trace_log":true}"#).unwrap();
    dir
}

fn seed(root: &std::path::Path, subject: &str, body: &str) {
    append_observation(
        &StorePaths::for_tree(root),
        Observation::new("agent", subject)
            .with_body(body)
            .by("test"),
    )
    .expect("seed observation");
}

fn task_outcome(root: &std::path::Path, task: &str, verdict: &str) {
    seed(
        root,
        &format!("task-outcome:{task}"),
        &serde_json::json!({
            "task": task,
            "verdict": verdict,
            "revision": "seq:1",
            "changed_subjects": ["file:crates/a/src/lib.rs"],
        })
        .to_string(),
    );
}

fn state(desc: &str) -> State {
    State {
        description: desc.into(),
        refs: vec!["machine:pansa".into()],
        metrics: Default::default(),
    }
}

fn options() -> Vec<OptionCandidate> {
    vec![
        OptionCandidate {
            id: "restart k3s".into(),
            semantic_description: "restart the k3s service".into(),
            tags: vec![],
        },
        OptionCandidate {
            id: "rollback k3s".into(),
            semantic_description: "roll back the k3s release".into(),
            tags: vec![],
        },
    ]
}

fn reload(root: &std::path::Path) -> Runtime {
    let mut rt = Runtime::load(root).unwrap();
    rt.reload_config();
    rt
}

/// Step 1: a decision with no accepted outcome compiles nothing.
#[test]
fn no_accepted_outcome_no_rule() {
    let dir = root("crystal-no-accept");
    let r = dir.path();
    seed(r, "run:restart k3s", "exit:0");
    seed(r, "run:restart k3s", "exit:0");
    let rt = reload(r);
    let trace = rt.decide(state("service(k3s)=down"), options());
    assert_eq!(trace.decision.selected.as_deref(), Some("restart k3s"));

    assert!(rt.confirm_compiled_rules(0.9).is_empty());
    assert!(rt.accepted_outcomes().is_empty());
}

/// Step 2: accepted outcome → quarantined rule → explicit activation → replay.
#[test]
fn accepted_outcome_compiles_then_explicit_activation_replays() {
    let dir = root("crystal-full");
    let r = dir.path();
    seed(r, "run:restart k3s", "exit:0");
    seed(r, "run:restart k3s", "exit:0");

    let rt = reload(r);
    let first = rt.decide(state("service(k3s)=down"), options());
    assert_eq!(first.decision.selected.as_deref(), Some("restart k3s"));
    assert_eq!(first.decision.backend, "deterministic:transitions");

    // A check that ran and passed is the acceptance.
    task_outcome(r, "task-1", "Success");
    let rt = reload(r);
    assert_eq!(rt.accepted_outcomes().len(), 1);
    let rules = rt.confirm_compiled_rules(0.9);
    assert_eq!(rules.len(), 1, "accepted trace compiles");
    assert_eq!(rules[0].rule.pattern, "k3s");
    assert!(!rules[0].validated, "compilation never activates");

    // Un-promoted rule must not fire: the transition cache still serves it.
    let rt = reload(r);
    let before = rt.decide(state("service(k3s)=down"), options());
    assert_eq!(
        before.decision.backend, "deterministic:transitions",
        "quarantine must not replay"
    );

    // Explicit activation. The decision is the human's, not the machine's.
    assert!(rt.activate_compiled_rule("k3s").unwrap());
    let rt = reload(r);
    let replayed = rt.decide(state("service(k3s)=down"), options());
    assert_eq!(
        replayed.decision.backend, "compiled:k3s",
        "an activated rule replays even before it has evidence"
    );
    assert_eq!(replayed.decision.selected.as_deref(), Some("restart k3s"));

    // Accepted replay evidence accumulates on the rule.
    task_outcome(r, "task-2", "Success");
    let rt = reload(r);
    rt.record_accepted_outcomes().unwrap();
    assert_eq!(rt.record_rule_evidence().unwrap(), 1);
    let rt = reload(r);
    let rules = rt.compiled_rules();
    let rule = rules.iter().find(|x| x.rule.pattern == "k3s").unwrap();
    assert_eq!((rule.replays, rule.successes), (1, 1));
    // Idempotent: the same decision is not counted twice.
    assert_eq!(rt.record_rule_evidence().unwrap(), 0);
}

/// Step 3: measured failure demotes an activated rule.
#[test]
fn measured_failure_stops_replay() {
    let dir = root("crystal-demote");
    let r = dir.path();
    seed(r, "run:restart k3s", "exit:0");
    seed(r, "run:restart k3s", "exit:0");

    let rt = reload(r);
    let _ = rt.decide(state("service(k3s)=down"), options());
    task_outcome(r, "task-1", "Success");
    let rt = reload(r);
    rt.confirm_compiled_rules(0.9);
    let rt = reload(r);
    assert!(rt.activate_compiled_rule("k3s").unwrap());

    // Two failed outcomes served by the compiled rule.
    let rt = reload(r);
    let _ = rt.decide(state("service(k3s)=down"), options());
    task_outcome(r, "task-2", "Failed");
    let rt = reload(r);
    let _ = rt.decide(state("service(k3s)=down"), options());
    task_outcome(r, "task-3", "Failed");
    let rt = reload(r);
    rt.record_accepted_outcomes().unwrap();
    assert_eq!(rt.record_rule_evidence().unwrap(), 2);

    let rt = reload(r);
    let rules = rt.compiled_rules();
    let rule = rules.iter().find(|x| x.rule.pattern == "k3s").unwrap();
    assert_eq!((rule.replays, rule.successes), (2, 0));
    assert_eq!(rule.success_rate(), 0.0);

    // min_replays = 2 by default, min_rate = 0.8: the rule is demoted.
    let after = rt.decide(state("service(k3s)=down"), options());
    assert_ne!(
        after.decision.backend, "compiled:k3s",
        "a rule measured below the floor must stop firing"
    );
}

/// The 10-task experiment: ten distinct operational tasks are decided by the
/// measured transition cache once each, accepted, compiled, activated, and
/// then replayed ten times. The replayed pass must cost zero escalation and
/// zero generated operations — the whole point of crystallization.
#[test]
fn ten_tasks_crystallize_then_replay_without_escalation() {
    let dir = root("crystal-ten");
    let r = dir.path();
    let tasks: Vec<(&str, &str)> = (0..10)
        .map(|i| {
            let id = match i {
                0 => "restart k3s",
                1 => "restart nginx",
                2 => "restart postgres",
                3 => "rotate logs",
                4 => "renew certificates",
                5 => "prune images",
                6 => "vacuum database",
                7 => "flush cache",
                8 => "restart worker",
                _ => "restart redis",
            };
            (
                id,
                match i {
                    0 => "k3s",
                    1 => "nginx",
                    2 => "postgres",
                    3 => "logs",
                    4 => "certificates",
                    5 => "images",
                    6 => "database",
                    7 => "cache",
                    8 => "worker",
                    _ => "redis",
                },
            )
        })
        .collect();

    // Phase 1 — each task decided by prior measured experience, then accepted.
    let mut first_pass = Vec::new();
    for (i, (action, _)) in tasks.iter().enumerate() {
        seed(r, &format!("run:{action}"), "exit:0");
        seed(r, &format!("run:{action}"), "exit:0");
        let rt = reload(r);
        let opts = vec![
            OptionCandidate {
                id: action.to_string(),
                semantic_description: (*action).into(),
                tags: vec![],
            },
            OptionCandidate {
                id: format!("noop:{i}"),
                semantic_description: "do nothing".into(),
                tags: vec![],
            },
        ];
        let trace = rt.decide(state(&format!("service={action}")), opts);
        assert_eq!(
            trace.decision.selected.as_deref(),
            Some(*action),
            "task {i}: backend={} escalated={} candidates={:?}",
            trace.decision.backend,
            trace.escalated,
            trace.candidates.clone()
        );
        first_pass.push(trace.decision.backend.clone());
        task_outcome(r, &format!("task-{i}"), "Success");
    }
    assert!(
        first_pass.iter().all(|b| b == "deterministic:transitions"),
        "first pass is served by measured experience: {first_pass:?}"
    );

    // Phase 2 — accept, compile, and explicitly activate every rule.
    let rt = reload(r);
    rt.record_accepted_outcomes().unwrap();
    let compiled = rt.confirm_compiled_rules(0.9);
    assert_eq!(compiled.len(), 10, "every accepted task crystallizes");
    let rt = reload(r);
    for (_, pattern) in &tasks {
        assert!(
            rt.activate_compiled_rule(pattern).unwrap(),
            "activate {pattern}"
        );
    }

    // Phase 3 — replay the same ten tasks. Each must be served by its rule.
    let rt = reload(r);
    let mut replayed = Vec::new();
    for (i, (action, pattern)) in tasks.iter().enumerate() {
        let opts = vec![
            OptionCandidate {
                id: action.to_string(),
                semantic_description: (*action).into(),
                tags: vec![],
            },
            OptionCandidate {
                id: format!("noop:{i}"),
                semantic_description: "do nothing".into(),
                tags: vec![],
            },
        ];
        let trace = rt.decide(state(&format!("service={action}")), opts);
        assert_eq!(
            trace.decision.selected.as_deref(),
            Some(*action),
            "task {i}: backend={} escalated={} candidates={:?}",
            trace.decision.backend,
            trace.escalated,
            trace.candidates.clone()
        );
        assert_eq!(
            trace.decision.backend,
            format!("compiled:{pattern}"),
            "task {i} must replay its own rule"
        );
        assert!(!trace.escalated, "a replayed task never escalates");
        replayed.push(trace.decision.backend.clone());
    }

    let snap = rt.cognition_snapshot();
    assert_eq!(snap.escalations, 0, "no escalation in the replayed pass");
    assert_eq!(
        snap.compiled_hits, 10,
        "every replayed decision is served by a compiled rule"
    );
    assert_eq!(
        snap.by_backend.get("compiled:k3s"),
        Some(&1),
        "{:?}",
        snap.by_backend
    );

    println!(
        "crystallization: {} tasks, first pass transitions={}, replay compiled={}, compiled_hits={}, escalations={}",
        tasks.len(),
        first_pass.len(),
        replayed.len(),
        snap.compiled_hits,
        snap.escalations
    );
}
