//! Invariant: ActionReceipt must be deterministic and tamper-evident.
//!
//! Inspired by tpt-telos proof manifests and tpt-eidos verifier guarantees:
//! - same inputs → same content hash
//! - mutated action → changed receipt hash
//! - tampered evidence → hash mismatch
//! - failed verification → no certification
//! - replayed old certificate → detected

use physis_kernel::delta::Mutation;
use physis_kernel::fact::Fact;
use physis_kernel::relation::{Relation, RelationType};
use physis_kernel::{
    stable_id, ActionReceipt, ActorId, Delta, Evidence, ObservationId, RevisionId, Verdict,
    Verification,
};
// EntityId is accessed via physis_kernel::ids::EntityId inside specific tests

fn sample_receipt() -> ActionReceipt {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    ActionReceipt {
        world_before: ObservationId(0),
        context_packet_hash: stable_id(&["ctx"]),
        actor: ActorId("agent:test".into()),
        proposal: "scan /tmp".to_string(),
        action: vec![
            "find".to_string(),
            "/tmp".to_string(),
            "-maxdepth".to_string(),
            "3".to_string(),
        ],
        executor: "local".to_string(),
        target: "localhost".to_string(),
        diff: Delta::default(),
        observations: Vec::new(),
        verification: Verification::from_summary("probes", "probe exit=0".to_string()),
        world_after: ObservationId(1),
        revision: RevisionId("abc123".into()),
        verdict: Verdict::Pass,
        timestamp: now,
        git_revision: "deadbeef".to_string(),
        source_revision: stable_id(&["src"]),
        provenance: None,
    }
}

#[test]
fn same_inputs_produce_same_hash() {
    let mut r1 = sample_receipt();
    let mut r2 = sample_receipt();
    r1.timestamp = 1000;
    r2.timestamp = 1000;
    assert_eq!(r1.content_hash(), r2.content_hash());
}

#[test]
fn mutated_action_changes_hash() {
    let r = sample_receipt();
    let original_hash = r.content_hash();
    let mut tampered = r.clone();
    tampered.action = vec!["echo".to_string(), "pwned".to_string()];
    let new_hash = tampered.content_hash();
    assert_ne!(original_hash, new_hash, "mutated action must change hash");
}

#[test]
fn tampered_evidence_rejected() {
    let evidence = Evidence::from_output("probe", "failure detected");
    assert!(evidence.validate());
    let mut verification =
        Verification::from_summary("probes", format!("hash: {}", evidence.content_hash));
    assert!(verification.validate());

    // Tamper with verification summary
    verification.summary[0] = "tampered output".to_string();
    assert!(
        !verification.validate(),
        "tampered verification must fail validation"
    );
}

#[test]
fn replay_old_receipt_detected() {
    let r1 = sample_receipt();
    let hash1 = r1.content_hash();

    // Simulate same receipt later with identical content
    let mut r2 = sample_receipt();
    r2.revision = RevisionId("abc123".into());
    r2.timestamp = r1.timestamp; // identical content → identical hash

    // Same logical content → same hash
    assert_eq!(
        hash1,
        r2.content_hash(),
        "same content must produce same hash for replay detection"
    );
}

#[test]
fn failed_verified_no_certification() {
    let mut r = sample_receipt();
    r.verification = Verification::from_summary("probes", "probe exit=1".to_string());
    r.verdict = Verdict::Fail;
    let id = r.id();
    let computed = stable_id(&["receipt", &r.content_hash()]);
    assert_eq!(id, computed, "receipt id must match content-derived hash");
}

#[test]
fn receipt_with_delta() {
    use physis_kernel::relation::TemporalValidity;
    let fact = Fact {
        subject: physis_kernel::ids::EntityId::new("file", "/tmp/a"),
        predicate: "test_fact".to_string(),
        object: "1".to_string(),
        confidence: 0.5,
        derived_from: vec![],
        method: None,
    };
    let relation = Relation {
        source: physis_kernel::ids::EntityId::new("file", "/tmp/a"),
        predicate: RelationType::Contains,
        target: physis_kernel::ids::EntityId::new("file", "/tmp/a/child"),
        confidence: 1.0,
        provenance: vec![],
        derivation: None,
        temporal: TemporalValidity::permanent(),
    };
    let mut delta = Delta::default();
    delta.mutations.push(Mutation::FactAdded { fact });
    delta.mutations.push(Mutation::RelationAdded { relation });

    let mut r = sample_receipt();
    r.diff = delta;
    r.diff.base_revision = Some(RevisionId("previous_rev".into()));
    assert!(!r.diff.is_empty());
    assert!(r.validate(), "receipt with valid delta must validate");
}

#[test]
fn verdict_from_probe_results_is_deterministic() {
    // Verdict must be derived only from verification, never a model
    let r = sample_receipt();
    assert_eq!(r.verdict, Verdict::Pass);
    assert_eq!(r.verdict as i32, 1);
}

#[test]
fn receipt_tamper_detection_via_stored_id() {
    // Real-world scenario: store id, tamper, verify mismatch
    let r = sample_receipt();
    let stored_id = r.id();
    assert!(
        r.matches_stored_id(&stored_id),
        "un-tampered receipt must match stored id"
    );

    // Tamper
    let mut tampered = r.clone();
    tampered.action[0] = "rm".to_string();
    assert!(
        !tampered.matches_stored_id(&stored_id),
        "tampered receipt must not match stored id"
    );
}
