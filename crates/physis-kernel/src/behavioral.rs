//! Restricted behavioral comparison for transition outcomes.
//!
//! This compares only the explicitly modeled outcomes of two transitions.
//! It never claims equivalence for unmodeled or unknown behavior.

use serde::{Deserialize, Serialize};

use crate::receipt::ProofStatus;
use crate::transition::Transition;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehavioralStatus {
    Equivalent,
    Different,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehavioralComparison {
    pub status: BehavioralStatus,
    pub reason: String,
}

pub fn compare_transitions(a: &Transition, b: &Transition) -> BehavioralComparison {
    let oa = a.admissible_outcomes();
    let ob = b.admissible_outcomes();
    if oa.is_unmodeled() || ob.is_unmodeled() {
        return BehavioralComparison {
            status: BehavioralStatus::Unknown,
            reason: "at least one transition is unmodeled or unknown".into(),
        };
    }
    BehavioralComparison {
        status: BehavioralStatus::Unknown,
        reason: "synthetic transitions do not establish program behavior".into(),
    }
}

/// Map a behavioral comparison to a proof status for receipt reporting.
pub fn behavioral_proof_status(comparison: &BehavioralComparison) -> ProofStatus {
    match comparison.status {
        BehavioralStatus::Equivalent | BehavioralStatus::Different | BehavioralStatus::Unknown => {
            ProofStatus::Unverifiable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transition::{Action, TransitionState};
    use serde_json::json;

    fn state() -> TransitionState {
        TransitionState::new("s0", json!({"value": 1}))
    }

    #[test]
    fn different_states_are_not_proved_equivalent() {
        let a = Transition::new("a", state(), Action::new("identity", vec![]), vec![]);
        let b = Transition::new(
            "b",
            TransitionState::new("s0", json!({"value": 2})),
            Action::new("identity", vec![]),
            vec![],
        );
        assert_eq!(
            compare_transitions(&a, &b).status,
            BehavioralStatus::Unknown
        );
    }

    #[test]
    fn fabricated_comparison_cannot_create_proof() {
        let comparison = BehavioralComparison {
            status: BehavioralStatus::Equivalent,
            reason: "unverified".into(),
        };
        assert_ne!(behavioral_proof_status(&comparison), ProofStatus::Proved);
    }

    #[test]
    fn identical_synthetic_transitions_are_unknown() {
        let a = Transition::new("a", state(), Action::new("identity", vec![]), vec![]);
        let b = Transition::new("b", state(), Action::new("identity", vec![]), vec![]);
        let result = compare_transitions(&a, &b);
        assert_eq!(result.status, BehavioralStatus::Unknown);
    }

    #[test]
    fn different_synthetic_action_counts_are_unknown() {
        let a = Transition::new("a", state(), Action::new("identity", vec![]), vec![]);
        let b = Transition::new("b", state(), Action::new("nondet", vec![]), vec![]);
        let result = compare_transitions(&a, &b);
        assert_eq!(result.status, BehavioralStatus::Unknown);
    }

    #[test]
    fn unmodeled_transition_is_unknown() {
        let a = Transition::new("a", state(), Action::new("identity", vec![]), vec![]);
        let b = Transition::new(
            "b",
            state(),
            Action::new("delete-everything", vec![]),
            vec![],
        );
        let result = compare_transitions(&a, &b);
        assert_eq!(result.status, BehavioralStatus::Unknown);
    }

    #[test]
    fn behavioral_status_maps_to_proof_status() {
        let comparison = BehavioralComparison {
            status: BehavioralStatus::Equivalent,
            reason: "ok".into(),
        };
        assert_eq!(
            behavioral_proof_status(&comparison),
            ProofStatus::Unverifiable
        );
    }
}
