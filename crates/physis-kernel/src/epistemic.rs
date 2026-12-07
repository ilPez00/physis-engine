//! Epistemic inspector + correction adapter (M3 — PROMETHEUS).
//!
//! Recovers useful mechanics from Pro `quality.rs` / `ported/quality.rs`
//! (QualityTracker). Produces inspectable, evidence-backed claim objects and
//! proposed human corrections, separate from machine observations.
//! These values are not a persistent event stream or a verification engine.

use serde::{Deserialize, Serialize};

/// Evidence-backed claim status mapped to actual engine semantics.
/// Local interpretations, not universal truth values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EpistemicStatus {
    Observed,
    Inferred,
    Verified,
    Refuted,
    Unknown,
    Stale,
}

impl EpistemicStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Observed => "OBSERVED",
            Self::Inferred => "INFERRED",
            Self::Verified => "VERIFIED",
            Self::Refuted => "REFUTED",
            Self::Unknown => "UNKNOWN",
            Self::Stale => "STALE",
        }
    }
}

/// Proposed correction payload. Persistence/replay belongs to the runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectionEvent {
    pub claim_target: String,
    pub corrected_category: Option<String>,
    pub action: CorrectionAction,
    pub user_evidence: Vec<UserEvidence>,
    pub claim_revision: Option<String>,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
    pub reviewer: String,
    /// Replay only when explicitly set; default false prevents silent promotion.
    pub rules_replayed: bool,
    pub supersedes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CorrectionAction {
    Confirm,
    Reject,
    Uncertain,
    ProposeCorrectedCategory,
    Rollback,
}

impl CorrectionAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Confirm => "CONFIRM",
            Self::Reject => "REJECT",
            Self::Uncertain => "UNCERTAIN",
            Self::ProposeCorrectedCategory => "PROPOSE_CORRECTION",
            Self::Rollback => "ROLLBACK",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserEvidence {
    pub source: String,
    pub claim: String,
    pub confidence: f32,
    pub contradicts: bool,
}

/// Inspectable claim combining a proposition with its evidence mapping.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpistemicClaim {
    pub claim_id: String,
    pub proposition: String,
    pub provenance_refs: Vec<String>,
    pub supporting_evidence_refs: Vec<String>,
    pub contradictory_evidence_refs: Vec<String>,
    pub observation_status: EpistemicStatus,
    pub source_revision: Option<String>,
    pub verification_state: VerificationState,
    pub claim_dependencies: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerificationState {
    Unverified,
    Verified,
    Refuted,
    Stale,
    Uncertain,
}

impl EpistemicClaim {
    /// Build an inspectable claim from string references (no reasoning dependency).
    /// Evidence refs are strings pointing to canonical observations/revisions.
    pub fn from_refs(
        claim_id: &str,
        proposition: &str,
        provenance_refs: Vec<String>,
        supporting_refs: Vec<String>,
        contradictory_refs: Vec<String>,
    ) -> Self {
        // Contradictory evidence means the claim is refuted by its recorded
        // evidence set (disputed/corroborated must not collapse to the same state).
        // Supporting refs alone remain inferred/unverified until independently checked.
        let status = if !contradictory_refs.is_empty() {
            EpistemicStatus::Refuted
        } else if supporting_refs.is_empty() {
            EpistemicStatus::Unknown
        } else {
            EpistemicStatus::Inferred
        };
        let verification = if !contradictory_refs.is_empty() {
            VerificationState::Refuted
        } else {
            VerificationState::Unverified
        };
        Self {
            claim_id: claim_id.to_string(),
            proposition: proposition.to_string(),
            provenance_refs,
            supporting_evidence_refs: supporting_refs,
            contradictory_evidence_refs: contradictory_refs,
            observation_status: status,
            source_revision: None,
            verification_state: verification,
            claim_dependencies: Vec::new(),
        }
    }

    pub fn verification_state_label(&self) -> &'static str {
        match self.verification_state {
            VerificationState::Unverified => "UNVERIFIED",
            VerificationState::Verified => "VERIFIED",
            VerificationState::Refuted => "REFUTED",
            VerificationState::Stale => "STALE",
            VerificationState::Uncertain => "UNCERTAIN",
        }
    }

    /// Inspect evidence backing: quote the shortest decisive reference lines.
    pub fn inspect_evidence(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.supporting_evidence_refs {
            out.push(format!(
                "SUPPORT ref:{} (status: {}, rev: {:?})",
                s,
                self.observation_status.label(),
                self.source_revision
            ));
        }
        for c in &self.contradictory_evidence_refs {
            out.push(format!(
                "CONTRADICTION ref:{} (status: {}, rev: {:?})",
                c,
                self.verification_state_label(),
                self.source_revision
            ));
        }
        if out.is_empty() {
            out.push(format!(
                "NO EVIDENCE (status: {}, unknown history stays unknown)",
                EpistemicStatus::Unknown.label()
            ));
        }
        out
    }

    /// Challenge produces a versioned correction event; does not modify claim.
    pub fn challenge(
        &self,
        reviewer: &str,
        action: CorrectionAction,
        proposed_category: Option<String>,
        user_evidence: Vec<UserEvidence>,
    ) -> CorrectionEvent {
        CorrectionEvent {
            claim_target: self.claim_id.clone(),
            corrected_category: proposed_category,
            action,
            user_evidence,
            claim_revision: self.source_revision.clone(),
            recorded_at: chrono::Utc::now(),
            reviewer: reviewer.to_string(),
            rules_replayed: false,
            supersedes: None,
        }
    }
}

/// A caller-controlled flag is not evidence of a replay. Fail closed until
/// a canonical evaluator supplies a persisted outcome.
pub fn replay_correction(
    _event: &CorrectionEvent,
    _claim_target: &str,
) -> Result<(), &'static str> {
    Err("correction replay requires the canonical runtime evaluator")
}

/// Separate machine observations (reference strings) from human assertions (events).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EvidenceSeparation {
    pub machine_evidence_refs: Vec<String>,
    pub human_corrections: Vec<CorrectionEvent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M3 acceptance: claim shows status labels; correction event separate;
    /// replay does not corrupt unrelated observations.
    #[test]
    fn epistemic_inspect_and_correction_separation() {
        let claim = EpistemicClaim::from_refs(
            "hyp:test",
            "classification A",
            vec!["rev:1".into()],
            vec!["fixture.doc".into()],
            Vec::new(),
        );
        assert_eq!(claim.observation_status, EpistemicStatus::Inferred);
        assert!(!claim.inspect_evidence().is_empty());
        assert!(claim.inspect_evidence()[0].contains("SUPPORT"));

        let correction = claim.challenge(
            "human:reviewer",
            CorrectionAction::Uncertain,
            Some("alternative:B".into()),
            vec![UserEvidence {
                source: "manual_review".into(),
                claim: "doubt A".into(),
                confidence: 0.6,
                contradicts: true,
            }],
        );
        assert!(!correction.rules_replayed); // never silently promoted
        assert!(replay_correction(&correction, "hyp:test").is_err());
        assert!(replay_correction(&correction, "hyp:other").is_err());
    }

    /// Unknown history stays unknown; no fabricated status.
    #[test]
    fn unknown_history_remains_unknown() {
        let claim = EpistemicClaim::from_refs(
            "hyp:unknown",
            "unverified claim",
            Vec::new(),
            Vec::new(), // no supporting evidence
            Vec::new(),
        );
        assert_eq!(claim.observation_status, EpistemicStatus::Unknown);
        assert!(claim.inspect_evidence()[0].contains("NO EVIDENCE"));
    }

    /// Human correction with rollback option remains versioned.
    #[test]
    fn rollback_correction_versioned() {
        let claim = EpistemicClaim::from_refs("hyp:X", "X", vec![], vec!["e1".into()], vec![]);
        let rollback = claim.challenge("human:g", CorrectionAction::Rollback, None, Vec::new());
        assert_eq!(rollback.action, CorrectionAction::Rollback);
        assert!(!rollback.rules_replayed);
    }

    #[test]
    fn contradictory_evidence_marks_refuted() {
        let claim = EpistemicClaim::from_refs(
            "hyp:disputed",
            "contested claim",
            vec!["rev:1".into()],
            vec!["support".into()],
            vec!["counter".into()],
        );
        assert_eq!(claim.observation_status, EpistemicStatus::Refuted);
        assert_eq!(claim.verification_state, VerificationState::Refuted);
        assert!(claim
            .inspect_evidence()
            .iter()
            .any(|l| l.contains("CONTRADICTION")));
    }
}
