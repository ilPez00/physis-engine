use physis_kernel::epistemic::{CorrectionAction, UserEvidence};
use physis_runtime::corrections::{CorrectionRequest, HumanCorrection};
use physis_runtime::Runtime;

#[test]
fn human_corrections_persist_in_observation_log_and_rollback_is_a_new_event() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "pub fn f() {}\n").unwrap();
    let (rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let request = CorrectionRequest {
        target: "file:a.rs".into(),
        action: CorrectionAction::ProposeCorrectedCategory,
        corrected_category: Some("document".into()),
        reviewer: "human:test".into(),
        user_evidence: vec![UserEvidence {
            source: "manual".into(),
            claim: "reviewed".into(),
            confidence: 0.5,
            contradicts: false,
        }],
        supersedes: None,
    };
    let first = rt.record_correction(&request).unwrap();
    let rollback = CorrectionRequest {
        action: CorrectionAction::Rollback,
        corrected_category: None,
        supersedes: Some(first.seq),
        ..request
    };
    let second = rt.record_correction(&rollback).unwrap();
    assert!(second.seq > first.seq);
    let rt = Runtime::load(dir.path()).unwrap();
    let history: Vec<HumanCorrection> = rt.corrections("file:a.rs").unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].seq, first.seq);
    assert_eq!(history[1].request.supersedes, Some(first.seq));
    assert!(
        !history[0].applied && !history[1].applied,
        "assertions are not silently promoted"
    );
}

#[test]
fn rejects_forged_rollbacks_and_invalid_evidence() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "hello").unwrap();
    let (rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let mut request = CorrectionRequest {
        target: "file:a.rs".into(),
        action: CorrectionAction::Rollback,
        corrected_category: None,
        reviewer: "human:test".into(),
        user_evidence: vec![],
        supersedes: Some(99),
    };
    assert!(rt.record_correction(&request).is_err());
    request.action = CorrectionAction::Confirm;
    request.supersedes = None;
    request.user_evidence.push(UserEvidence {
        source: "x".into(),
        claim: "bad".into(),
        confidence: f32::NAN,
        contradicts: false,
    });
    assert!(rt.record_correction(&request).is_err());
    assert!(rt.corrections("file:a.rs").unwrap().is_empty());
}
