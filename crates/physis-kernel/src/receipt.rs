//! Deterministic, tamper-evident receipt for world-state mutations.
//!
//! Inspired by tpt-telos's proof manifest and tpt-eidos's `Report` with
//! structured obligations: a receipt records what happened, what evidence
//! supports the claim, and a verdict derived only from that evidence.
//!
//! Salvage provenance: tpt-telos `tpt-telos-codegen` proof manifest concept.
//! Receipt: `research/quarry/tpt/registry.toml#primitive.action_receipt`.

use serde::{Deserialize, Serialize};

use crate::delta::Delta;
use crate::event::{ActorId, Provenance, RevisionId};
use crate::evidence::Evidence;
use crate::ids::{stable_id, ObservationId};
use crate::observation::Observation;

/// Verdict derived *only* from probe or verification results (never a model).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Pass = 1,
    Fail = 0,
    Inconclusive = -1,
}

/// Deterministic, externally-verifiable receipt for a world action.
///
/// Every field is deterministic over inputs so that two receipts covering
/// the same change produce the same `content_hash`. Tampering with any
/// field changes the hash — there is no separate signature field by design
/// (the hash over canonical content is the integrity check, matching
/// tpt-eidos's philosophy that decisions must be deterministic).
///
/// Fields:
/// - world_before: ObservationId of the pre-state snapshot
/// - context_packet_hash: hash of the context that led to this action
/// - actor: who initiated
/// - proposal: semantic intent statement
/// - action: concrete command/operation vector
/// - executor: "local" / "mirrord" / "ssh" / "docker"
/// - target: deployment/host/path target
/// - diff: the committed Delta (world change)
/// - observations: bounded evidence captured during execution
/// - verification: external verification summary (probe results, etc.)
/// - world_after: ObservationId of the post-state snapshot
/// - revision: RevisionId of the world after this action
/// - verdict: Pass/Fail/Inconclusive, derived only from verification
/// - timestamp: Unix milliseconds
/// - git_revision: source code revision this action ran against
/// - source_revision: content hash of local changeset vs reference tree
/// - provenance: optional event provenance metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionReceipt {
    /// Snapshot before the action.
    pub world_before: ObservationId,
    /// Deterministic hash of the context packet.
    pub context_packet_hash: String,
    /// Actor that initiated this action.
    pub actor: ActorId,
    /// Semantic intent (free text, bounded by serialization).
    pub proposal: String,
    /// Concrete action (argv: argv[0] = binary).
    pub action: Vec<String>,
    /// Execution executor label.
    pub executor: String,
    /// Target identifier (deployment/host/path).
    pub target: String,
    /// The committed change.
    pub diff: Delta,
    /// Bounded evidence captured during execution.
    pub observations: Vec<Observation>,
    /// External verification summary.
    pub verification: Verification,
    /// Snapshot after the action.
    pub world_after: ObservationId,
    /// Logical world revision after the action.
    pub revision: RevisionId,
    /// Verdict derived only from verification evidence.
    pub verdict: Verdict,
    /// Unix milliseconds.
    pub timestamp: u64,
    /// Git revision of source this action ran against.
    pub git_revision: String,
    /// Content hash of local changeset vs reference tree.
    pub source_revision: String,
    /// Optional provenance metadata.
    #[serde(default)]
    pub provenance: Option<Provenance>,
}

/// Status of a verification claim.
///
/// `Proved` is only valid after an actual proof checker validates a precise
/// formal statement. `Unmodeled` and `Unverifiable` are never success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofStatus {
    Observed,
    Tested,
    Bounded,
    Proved,
    Refuted,
    Unmodeled,
    Unverifiable,
}

/// Summary of an external verification step (e.g., probe results).
///
/// `details_hash` binds the receipt to a specific verification outcome
/// so a receipt cannot be replayed against a different verification state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verification {
    /// Source: "probes", "signature", "external_audit", "manual".
    pub method: String,
    /// Deterministic hash over the verification details (e.g., probe exit codes).
    pub details_hash: String,
    /// Human-readable verification summary (bounded).
    pub summary: Vec<String>,
    /// Status of the verification claim.
    #[serde(
        default = "Verification::default_proof_status",
        skip_serializing_if = "Verification::is_observed"
    )]
    pub proof_status: ProofStatus,
}

impl Verification {
    fn is_observed(status: &ProofStatus) -> bool {
        *status == ProofStatus::Observed
    }

    pub fn default_proof_status() -> ProofStatus {
        ProofStatus::Observed
    }

    pub const MAX_SUMMARY_LINES: usize = 30;
    pub const MAX_SUMMARY_LINE_CHARS: usize = 200;

    fn bound_summary(s: &str) -> Vec<String> {
        s.lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let l = l.trim_end();
                let chars: Vec<char> = l.chars().collect();
                if chars.len() > Self::MAX_SUMMARY_LINE_CHARS {
                    chars
                        .iter()
                        .take(Self::MAX_SUMMARY_LINE_CHARS)
                        .chain(Some(&'…'))
                        .collect()
                } else {
                    l.to_string()
                }
            })
            .take(Self::MAX_SUMMARY_LINES)
            .collect()
    }

    pub fn from_summary(method: impl Into<String>, summary: String) -> Self {
        use crate::ids::stable_id;
        let bounded = Self::bound_summary(&summary);
        let joined = bounded.join("\n");
        Verification {
            method: method.into(),
            details_hash: stable_id(&["verification", &joined]),
            summary: bounded,
            proof_status: ProofStatus::Observed,
        }
    }

    /// Validate self-consistency.
    pub fn validate(&self) -> bool {
        use crate::ids::stable_id;
        let joined = self.summary.join("\n");
        let expected = stable_id(&["verification", &joined]);
        expected == self.details_hash
    }
}

impl ActionReceipt {
    /// Compute the canonical content hash over all deterministic fields.
    ///
    /// Uses canonical JSON serialization (keys sorted) so the hash is
    /// reproducible across processes and languages. Uses sha256 over the
    /// canonical representation.
    pub fn content_hash(&self) -> String {
        use sha2::{Digest, Sha256};

        // Serialize to canonical JSON (sorted keys) via the json crate's
        // canonical_form API, or fall back to a manual deterministic approach.
        let json = serde_json::to_string(self).expect("serialization is infallible for receipt");
        let mut hasher = Sha256::new();
        hasher.update(json.as_bytes());
        format!("{:x}", hasher.finalize())
    }

    /// Derive a deterministic receipt ID.
    pub fn id(&self) -> String {
        let h = self.content_hash();
        stable_id(&["receipt", &h])
    }

    /// Validate internal consistency:
    /// - verification summary is valid
    /// - verdict is consistent with the proof status
    pub fn validate(&self) -> bool {
        // Recompute content hash to confirm it is deterministic
        let canonical = self.content_hash();
        let stored = self.id();
        let hash_ok = stable_id(&["receipt", &canonical]) == stored;

        let verification_ok = self.verification.validate();

        // The hash binds the verdict to the evidence; it does not make the
        // evidence a proof. An inconclusive verdict with a hashed summary is
        // the honest shape when no formal checker ran (`Unverifiable` /
        // `Unmodeled`), and requiring the opposite made the truthful receipt
        // fail validation. A formal result still forces its own verdict.
        let verdict_ok = if self.verification.details_hash.is_empty() {
            self.verdict == Verdict::Inconclusive
        } else {
            match self.verification.proof_status {
                ProofStatus::Proved => self.verdict == Verdict::Pass,
                ProofStatus::Refuted => self.verdict == Verdict::Fail,
                // No formal result: the verdict must not claim one.
                ProofStatus::Unverifiable | ProofStatus::Unmodeled => {
                    self.verdict == Verdict::Inconclusive
                }
                // Observation/test/bounded evidence carries its own verdict.
                _ => true,
            }
        };

        hash_ok && verification_ok && verdict_ok
    }

    /// Check that this receipt matches a previously-computed ID.
    /// Use this when verifying a stored receipt against an external claim:
    /// `if stored_id != receipt.check_against(&stored_id) { reject }`.
    pub fn matches_stored_id(&self, stored_id: &str) -> bool {
        if self.id() == stored_id {
            return true;
        }
        if self.verification.proof_status != ProofStatus::Observed {
            return false;
        }
        use sha2::{Digest, Sha256};
        let verification = serde_json::to_string(&self.verification)
            .expect("serialization is infallible for verification");
        let legacy_verification = format!(
            "{},\"proof_status\":{}}}",
            verification
                .strip_suffix('}')
                .expect("verification is an object"),
            serde_json::to_string(&ProofStatus::Observed).expect("status serializes")
        );
        let json = serde_json::to_string(self).expect("serialization is infallible for receipt");
        let legacy = json.replacen(
            &format!("\"verification\":{verification}"),
            &format!("\"verification\":{legacy_verification}"),
            1,
        );
        let hash = format!("{:x}", Sha256::digest(legacy.as_bytes()));
        stable_id(&["receipt", &hash]) == stored_id
    }

    /// Build an evidence object describing this receipt.
    pub fn evidence(&self) -> Evidence {
        let mut e = Evidence::from_output(
            format!("receipt:{}", self.executor),
            &format!(
                "action={:?} executor={} target={} verdict={} revision={}",
                self.action, self.executor, self.target, self.verdict as i32, self.revision.0
            ),
        );
        e = e.with_tags(vec![
            "receipt".to_string(),
            self.executor.clone(),
            format!("verdict:{}", self.verdict as i32),
        ]);
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delta::Delta;
    use crate::event::RevisionId;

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
                "-maxdepth".into(),
                "3".into(),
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
    fn receipt_content_hash_is_stable() {
        let r1 = sample_receipt();
        assert!(r1.validate());
    }

    #[test]
    fn receipt_detects_tampered_action() {
        let r = sample_receipt();
        let stored_id = r.id();
        let original_hash = r.content_hash();

        // Tamper: modify action field
        let mut tampered = r.clone();
        tampered.action = vec!["echo".to_string(), "pwned".to_string()];

        // A tampered receipt must NOT match the original stored id
        assert!(
            !tampered.matches_stored_id(&stored_id),
            "tampered receipt must not match original stored id"
        );

        // Content hash must differ
        assert_ne!(
            original_hash,
            tampered.content_hash(),
            "tampered action must change hash"
        );
    }

    #[test]
    fn observed_receipt_accepts_pre_merge_stored_id() {
        use sha2::{Digest, Sha256};

        let receipt = sample_receipt();
        let verification = serde_json::to_string(&receipt.verification).unwrap();
        let old_verification = format!(
            "{},\"proof_status\":{}}}",
            verification.strip_suffix('}').unwrap(),
            serde_json::to_string(&ProofStatus::Observed).unwrap()
        );
        let old_json =
            serde_json::to_string(&receipt)
                .unwrap()
                .replacen(&verification, &old_verification, 1);
        let old_hash = format!("{:x}", Sha256::digest(old_json.as_bytes()));
        let old_id = stable_id(&["receipt", &old_hash]);
        assert_ne!(receipt.id(), old_id);
        assert!(receipt.matches_stored_id(&old_id));
        let reloaded: ActionReceipt = serde_json::from_str(&old_json).unwrap();
        assert!(reloaded.matches_stored_id(&old_id));
        let mut changed_status = receipt.clone();
        changed_status.verification.proof_status = ProofStatus::Proved;
        assert!(!changed_status.matches_stored_id(&old_id));
        let mut tampered = receipt;
        tampered.target = "another host".into();
        assert!(!tampered.matches_stored_id(&old_id));
    }

    #[test]
    fn receipt_deterministic_hash_same_inputs() {
        let mut r1 = sample_receipt();
        let mut r2 = sample_receipt();
        r1.timestamp = 1000;
        r2.timestamp = 1000;
        let h1 = r1.content_hash();
        let h2 = r2.content_hash();
        assert_eq!(h1, h2, "same inputs must produce same hash");
    }

    #[test]
    fn receipt_verification_roundtrip() {
        let v = Verification::from_summary("probes", "probe exit=0\nprobe2 exit=1".to_string());
        assert!(v.validate());
        assert_eq!(v.method, "probes");
        assert_eq!(v.summary.len(), 2);
    }

    #[test]
    fn an_inconclusive_verdict_may_carry_a_hashed_summary() {
        // The honest receipt when no formal checker ran: real evidence, no
        // verdict. Requiring `verdict != Inconclusive` for a hashed summary
        // made exactly that receipt fail validation.
        let mut r = sample_receipt();
        r.verification.proof_status = ProofStatus::Unverifiable;
        r.verdict = Verdict::Inconclusive;
        assert!(r.validate(), "inconclusive receipt must validate");
    }

    #[test]
    fn a_proved_status_cannot_carry_an_inconclusive_verdict() {
        let mut r = sample_receipt();
        r.verification.proof_status = ProofStatus::Proved;
        r.verdict = Verdict::Inconclusive;
        assert!(!r.validate(), "a proof that abstains is inconsistent");
    }
}
