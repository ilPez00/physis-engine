use physis_kernel::epistemic::{EpistemicClaim, EpistemicStatus, VerificationState};

#[test]
fn reference_strings_do_not_verify_or_refute_claims() {
    let supported = EpistemicClaim::from_refs(
        "claim:x",
        "X",
        vec!["source:1".into()],
        vec!["missing".into()],
        vec![],
    );
    assert_eq!(supported.verification_state, VerificationState::Unverified);
    assert!(
        supported.claim_dependencies.is_empty(),
        "provenance is not a claim dependency"
    );
    let disputed = EpistemicClaim::from_refs(
        "claim:x",
        "X",
        vec![],
        vec![],
        vec!["counterexample:unverified".into()],
    );
    assert_eq!(disputed.observation_status, EpistemicStatus::Refuted);
    assert_eq!(disputed.verification_state, VerificationState::Refuted);
}
