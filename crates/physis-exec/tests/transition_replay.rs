use physis_exec::world::{record_transition_receipt, replay_transition_receipt};
use physis_kernel::{Action, ProofStatus, Transition, TransitionState, Verdict};
use physis_store::{load_observations, StorePaths};
use serde_json::json;

#[test]
fn source_bound_receipt_rejects_stale_source() {
    use physis_exec::world::{record_source_transition_receipt, replay_source_transition_receipt};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("lib.rs");
    std::fs::write(&source, "pub fn f(x: u8) -> u8 { x }").unwrap();
    let transition = Transition::new(
        "source",
        TransitionState::new("s", json!({})),
        Action::new("identity", vec![]),
        vec![],
    );
    let receipt =
        record_source_transition_receipt(dir.path(), &transition, "state unchanged", &source)
            .unwrap();
    assert!(!receipt.source_revision.is_empty());
    let (observations, _) = load_observations(&StorePaths::for_tree(dir.path()).observations());
    let body = &observations.last().unwrap().body;
    assert!(replay_transition_receipt(body, &receipt.id()).is_err());
    assert!(replay_source_transition_receipt(body, &receipt.id(), &source).is_ok());
    std::fs::write(&source, "pub fn f(x: u8) -> u8 { x.wrapping_add(1) }").unwrap();
    assert!(replay_source_transition_receipt(body, &receipt.id(), &source).is_err());
    std::fs::remove_file(&source).unwrap();
    assert!(replay_source_transition_receipt(body, &receipt.id(), &source).is_err());
    let outside = tempfile::NamedTempFile::new().unwrap();
    assert!(record_source_transition_receipt(
        dir.path(),
        &transition,
        "state unchanged",
        outside.path()
    )
    .is_err());
}

#[test]
fn receipt_round_trip_and_tampering() {
    let dir = tempfile::tempdir().unwrap();
    let transition = Transition::new(
        "t",
        TransitionState::new("s", json!({"value": 1})),
        Action::new("identity", vec![]),
        vec![],
    );
    let receipt =
        record_transition_receipt(dir.path(), &transition, "state unchanged", "none").unwrap();
    let (observations, truncated) =
        load_observations(&StorePaths::for_tree(dir.path()).observations());
    assert!(!truncated);
    let body = &observations.last().unwrap().body;
    let replayed = replay_transition_receipt(body, &receipt.id()).unwrap();
    assert_eq!(replayed.verdict, Verdict::Inconclusive);
    assert_eq!(
        replayed.verification.proof_status,
        ProofStatus::Unverifiable
    );
    let mut altered: serde_json::Value = serde_json::from_str(body).unwrap();
    altered["transition"]["current_state"]["payload"]["value"] = json!(2);
    assert!(replay_transition_receipt(&altered.to_string(), &receipt.id()).is_err());
    assert!(replay_transition_receipt(body, "wrong-id").is_err());
    let mut altered: serde_json::Value = serde_json::from_str(body).unwrap();
    altered["expected_postcondition"] = json!("different postcondition");
    assert!(replay_transition_receipt(&altered.to_string(), &receipt.id()).is_err());
    let mut altered: serde_json::Value = serde_json::from_str(body).unwrap();
    altered["receipt"]["verdict"] = json!("Pass");
    assert!(replay_transition_receipt(&altered.to_string(), &receipt.id()).is_err());
}
