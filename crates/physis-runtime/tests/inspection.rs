use physis_discover::DiscoverConfig;
use physis_runtime::Runtime;

#[test]
fn canonical_write_is_inspectable_through_its_real_action_receipt() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn before() {}\n").unwrap();
    let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
    let write = rt
        .write_object("file:src/lib.rs", "pub fn after() {}\n")
        .unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let inspection = rt.inspect_object("file:src/lib.rs", 20).unwrap();
    assert!(inspection.exists);
    assert!(!inspection.observations.is_empty());
    let action = inspection
        .actions
        .iter()
        .find(|a| Some(&a.id) == write.action_id.as_ref())
        .expect("actual persisted Act receipt");
    assert!(action.verified);
    assert!(action
        .affected_objects
        .contains(&"file:src/lib.rs".to_string()));
    assert!(
        inspection.recorded_justifications.is_empty(),
        "a write description is not a recorded reason"
    );
    assert!(rt
        .inspect_object("file:unknown", 20)
        .unwrap()
        .actions
        .is_empty());
}

#[test]
fn inspection_limit_and_unknown_history_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let inspection = rt.inspect_object("file:unknown", 0).unwrap();
    assert!(!inspection.exists);
    assert!(inspection.events.is_empty());
    assert!(inspection.observations.is_empty());
    assert!(inspection.actions.is_empty());
}

#[test]
fn native_hypothesis_support_does_not_become_verification() {
    let mut hypothesis = physis_reasoning::Hypothesis::new("test claim", vec![]);
    hypothesis.ontology_refs.push("domain:example".into());
    hypothesis.add_supporting_evidence(physis_reasoning::Evidence::supports("fixture", "claim"));
    let inspection = physis_runtime::inspection::inspect_hypothesis(&hypothesis);
    assert_eq!(
        inspection.verification_state,
        physis_kernel::epistemic::VerificationState::Unverified
    );
    assert!(inspection.claim_dependencies.is_empty());
    assert_eq!(inspection.supporting_evidence_refs, ["fixture"]);
}

#[test]
fn human_rejection_does_not_claim_empirical_refutation() {
    let mut hypothesis = physis_reasoning::Hypothesis::new("test claim", vec![]);
    hypothesis.status = physis_reasoning::HypothesisStatus::Failed;
    let inspection = physis_runtime::inspection::inspect_hypothesis(&hypothesis);
    assert_ne!(
        inspection.verification_state,
        physis_kernel::epistemic::VerificationState::Refuted
    );
    assert_ne!(
        inspection.observation_status,
        physis_kernel::epistemic::EpistemicStatus::Refuted
    );
}
