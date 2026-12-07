use physis_reasoning::{
    CoherenceProfile, Contradiction, ContradictionParty, Evidence, Hypothesis, HypothesisStatus,
    Prediction, ResolutionStatus,
};

#[test]
fn a_hypothesis_is_created_with_candidate_status() {
    let h = Hypothesis::new("test statement", vec![0.1, 0.2]);
    assert_eq!(h.status, HypothesisStatus::Candidate);
    assert!(h.supporting_evidence.is_empty());
    assert!(h.contradicting_evidence.is_empty());
    assert!(h.predictions.is_empty());
}

#[test]
fn adding_supporting_evidence_moves_status_to_supported() {
    let mut h = Hypothesis::new("test", vec![]);
    h.add_supporting_evidence(Evidence::supports("src", "claim"));
    assert_eq!(h.status, HypothesisStatus::Supported);
    assert_eq!(h.supporting_evidence.len(), 1);
    assert_eq!(h.supporting_evidence[0].source, "src");
}

#[test]
fn adding_contradicting_evidence_moves_status_to_contradicted() {
    let mut h = Hypothesis::new("test", vec![]);
    h.add_contradicting_evidence(Evidence::contradicts("src", "claim"));
    assert_eq!(h.status, HypothesisStatus::Contradicted);
    assert_eq!(h.contradicting_evidence.len(), 1);
}

#[test]
fn retract_evidence_from_source_removes_it() {
    let mut h = Hypothesis::new("test", vec![]);
    h.add_supporting_evidence(Evidence::supports("src1", "claim1"));
    h.add_supporting_evidence(Evidence::supports("src2", "claim2"));
    assert_eq!(h.supporting_evidence.len(), 2);
    let removed = h.retract_evidence("src1");
    assert_eq!(removed, 1);
    assert_eq!(h.supporting_evidence.len(), 1);
    assert_eq!(h.supporting_evidence[0].source, "src2");
}

#[test]
fn record_prediction_adds_to_list() {
    let mut h = Hypothesis::new("test", vec![]);
    let pred = Prediction::new("predict this");
    h.add_prediction(pred);
    assert_eq!(h.predictions.len(), 1);
    assert!(h.predictions[0].statement == "predict this");
}

#[test]
fn resolve_prediction_updates_correct_and_calls_recompute_fitness() {
    let mut h = Hypothesis::new("test", vec![]);
    h.add_prediction(Prediction::new("p"));
    let before = h.fitness;
    assert!(h.resolve_prediction(0, "result", true));
    assert!(h.predictions[0].correct == Some(true));
    assert!(h.fitness >= before);
}

#[test]
fn contradiction_creates_unique_id_and_status_open() {
    let cp1 = ContradictionParty::new("claim A", "src A");
    let cp2 = ContradictionParty::new("claim B", "src B");
    let c = Contradiction::new(cp1, cp2);
    assert_eq!(c.resolution, ResolutionStatus::Open);
    assert!(!c.id.is_empty());
}

#[test]
fn coherence_profile_default_score_half() {
    let profile = CoherenceProfile::new();
    assert_eq!(profile.semantic, 0.5);
    assert_eq!(profile.logical, 0.5);
    assert_eq!(profile.composite(), 0.5);
}

#[test]
fn coherence_profile_set_updates_field() {
    let mut profile = CoherenceProfile::new();
    profile.set("semantic", 0.9, 1.0);
    assert_eq!(profile.semantic, 0.9);
    profile.set("logical", 0.2, 1.0);
    assert_eq!(profile.logical, 0.2);
    profile.set("unknown", 0.3, 1.0); // should do nothing
    assert_eq!(profile.semantic, 0.9);
}

#[test]
fn hypothesis_status_as_str() {
    assert_eq!(HypothesisStatus::Candidate.as_str(), "candidate");
    assert_eq!(HypothesisStatus::Supported.as_str(), "supported");
    assert_eq!(HypothesisStatus::Contradicted.as_str(), "contradicted");
    assert_eq!(HypothesisStatus::Confirmed.as_str(), "confirmed");
    assert_eq!(HypothesisStatus::Inert.as_str(), "inert");
    assert_eq!(HypothesisStatus::Failed.as_str(), "failed");
    assert_eq!(HypothesisStatus::Superseded.as_str(), "superseded");
    assert_eq!(HypothesisStatus::Isolated.as_str(), "isolated");
    assert_eq!(HypothesisStatus::Certified.as_str(), "certified");
}

#[test]
fn set_status_transitions_and_records_revision() {
    let mut h = Hypothesis::new("test", vec![]);
    // Authority-driven transition: candidate -> certified.
    let before = h.revised_at;
    h.set_status(HypothesisStatus::Certified, "mcp:physis.hypothesis.accept");
    assert_eq!(h.status, HypothesisStatus::Certified);
    assert_eq!(h.revision_history.len(), 2, "initial + this transition");
    let rev = &h.revision_history[1];
    assert_eq!(rev.previous_status, HypothesisStatus::Candidate);
    assert_eq!(rev.new_status, HypothesisStatus::Certified);
    assert_eq!(rev.trigger.as_deref(), Some("mcp:physis.hypothesis.accept"));
    assert!(h.revised_at >= before, "revised_at advances");
    // Evidence is preserved across status changes.
    h.add_supporting_evidence(Evidence::supports("src", "claim"));
    h.set_status(HypothesisStatus::Failed, "mcp:physis.hypothesis.reject");
    assert_eq!(h.status, HypothesisStatus::Failed);
    assert_eq!(h.revision_history.len(), 4);
    assert_eq!(h.supporting_evidence.len(), 1);
    // Serialize round-trips via the lowercase as_str form (get/list consistency).
    let v = serde_json::to_value(&h).unwrap();
    assert_eq!(v["status"], "failed");
}
