//! Integration tests for `Runtime::decide` (WO-5).
//!
//! Exercises the deterministic escalation cascade end-to-end:
//! - (a) empty store → cascade escalates, selects nothing
//! - (b) seeded `run:<argv>` success observations → deterministic ranking path

use physis_cognition::{DecisionTrace, OptionCandidate, State};
use physis_kernel::Observation;
use physis_runtime::Runtime;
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

fn make_options() -> Vec<OptionCandidate> {
    vec![
        OptionCandidate {
            id: "restart k3s".into(),
            semantic_description: "restart k3s".into(),
            tags: vec![],
        },
        OptionCandidate {
            id: "redeploy k3s".into(),
            semantic_description: "redeploy k3s".into(),
            tags: vec![],
        },
    ]
}

fn make_state(desc: &str) -> State {
    let metrics = std::collections::BTreeMap::new();
    State {
        description: desc.into(),
        refs: vec!["entity:k3s".into()],
        metrics,
    }
}

/// (a) Empty store → cascade has no prior experience → escalates, selected None.
#[test]
fn decide_abstains_on_empty_store() {
    let dir = temp_root("decide-abstain");
    // Prime the store directory so `append_observation` and `load` find it.
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();

    let rt = Runtime::load(dir.path()).unwrap();
    let trace: DecisionTrace = rt.decide(make_state("service(k3s)=down"), make_options());

    assert!(trace.escalated, "empty store must escalate");
    assert!(
        trace.decision.selected.is_none(),
        "must abstain (selected None), got: {:?}",
        trace.decision.selected
    );
    // The trace keeps the engine's provenance even on abstain: candidates and
    // their (zero) probabilities stay visible, per the §19 legibility rule.
    assert_eq!(trace.decision.backend, "deterministic:transitions");
    assert_eq!(trace.candidates.len(), make_options().len());
}

/// (b) Seed `run:restart k3s` success observations → reload → decide ranks
/// the winner with backend `deterministic:transitions`.
#[test]
fn decide_ranks_seeded_run_observations() {
    let dir = temp_root("decide-seeded");
    let root = dir.path();
    // Two successful runs for "restart k3s" (exit:0 = success, mirroring
    // physis.predict's format). No failures, no competing action — so the
    // normalised probability is 1.0, clearing the default 0.90 accept.
    seed_run(root, "run:restart k3s", "exit:0");
    seed_run(root, "run:restart k3s", "exit:0");

    // Reload to pick up the seeded observations into the snapshot.
    let rt = Runtime::load(root).unwrap();

    let trace: DecisionTrace = rt.decide(
        make_state("service(k3s)=running, ssh_latency=4300ms"),
        make_options(),
    );

    assert!(
        !trace.escalated,
        "deterministic ranked path must not escalate: {:?}",
        trace
    );
    assert_eq!(
        trace.decision.selected.as_deref(),
        Some("restart k3s"),
        "winner must be the most-succeeded action"
    );
    assert_eq!(
        trace.decision.backend, "deterministic:transitions",
        "backend must be the deterministic transition cache"
    );

    // Telemetry counters should reflect the decision.
    let snap = rt.cognition_snapshot();
    assert_eq!(snap.decisions, 1);
    assert_eq!(
        snap.by_backend.get("deterministic:transitions"),
        Some(&1),
        "backend count: {:?}",
        snap.by_backend
    );
    assert_eq!(snap.deterministic_ops, 1);
    assert_eq!(snap.escalations, 0);
    assert_eq!(snap.generated_ops, 0);
}

// impossibLLM L2: with `lang_backend = tiny` but the provider explicitly
// OFF, the T3 engine is absent, the tier status renders `T3–`, and the
// decide path is byte-identical to the pre-rescope behaviour (offline
// identity, Law 19/charter). The env mutation is confined to this test; no
// other test in this binary reads PHYSIS_LLM.
#[test]
fn tiny_lang_backend_without_provider_keeps_the_cascade_deterministic() {
    std::env::set_var("PHYSIS_LLM", "off");
    let dir = temp_root("decide-t3-off");
    let root = dir.path();
    let cfg_path = physis_config::RuntimeConfig::path_for(root);
    std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    std::fs::write(
        &cfg_path,
        r#"{"lang_backend":"tiny","sys1_accept":0.9,"sys1_escalate":0.6}"#,
    )
    .unwrap();

    let rt = Runtime::load(root).unwrap();
    let status = rt.cascade_tier_status();
    // feature-on with the provider off, or feature-off entirely: T3 renders
    // as absent in both cases, which is the point of the honest tier.
    assert!(status.contains("T3–"), "status: {status}");

    seed_run(root, "run:restart k3s", "exit:0");
    seed_run(root, "run:restart k3s", "exit:0");
    let rt = Runtime::load(root).unwrap();
    let trace = rt.decide(make_state("svc=down"), make_options());
    assert!(!trace.escalated);
    assert!(
        trace.decision.backend.starts_with("deterministic:"),
        "provider-off tiny config must not produce a lang backend: {:?}",
        trace.decision.backend
    );
    let snap = rt.cognition_snapshot();
    assert_eq!(snap.generated_ops, 0);
    std::env::remove_var("PHYSIS_LLM");
}

/// (c) reload_config swaps the accept threshold without reloading the store.
#[test]
fn decide_config_threshold_change_without_restart() {
    let dir = temp_root("decide-cfg");
    let root = dir.path();

    // Seed one success for each option so normalised confidence = 0.5
    // (1 success each → 0.5 / 0.5). This sits between the two accept
    // thresholds we test below.
    seed_run(root, "run:restart k3s", "exit:0");
    seed_run(root, "run:redeploy k3s", "exit:0");

    // Write a config with a very high accept (0.999) so the decision escalates.
    let cfg_path = physis_config::RuntimeConfig::path_for(root);
    std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    std::fs::write(&cfg_path, r#"{"sys1_accept":0.999,"sys1_escalate":0.0}"#).unwrap();

    let mut rt = Runtime::load(root).unwrap();
    // Initial load picks up the config.
    assert!((rt.config.sys1_accept - 0.999).abs() < 1e-6);

    let trace = rt.decide(make_state("svc=down"), make_options());
    // 0.5 < 0.999 → cascade accept not met → escalated.
    assert!(trace.escalated, "should escalate with accept=0.999");

    // Reload config with a lower accept that 0.5 clears.
    std::fs::write(&cfg_path, r#"{"sys1_accept":0.4,"sys1_escalate":0.0}"#).unwrap();
    rt.reload_config();
    assert!((rt.config.sys1_accept - 0.4).abs() < 1e-6);

    let trace2 = rt.decide(make_state("svc=down"), make_options());
    // 0.5 >= 0.4 → accepted.
    assert!(!trace2.escalated, "should not escalate with accept=0.4");
    assert_eq!(trace2.decision.selected.as_deref(), Some("restart k3s"));
}
