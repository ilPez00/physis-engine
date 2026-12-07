//! Typed transition semantics for observed world actions.
//!
//! A transition is an explicit, replayable description of one admissible
//! step: current state, action, environment, and all outcomes Physis can
//! currently justify. Unknown behavior is represented as an outcome, never
//! silently folded into success.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::obligation::Obligation;
use crate::receipt::ProofStatus;

/// Canonical state payload for a transition. JSON is used so the kernel can
/// carry arbitrary observed state without inventing a competing ontology.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionState {
    pub id: String,
    pub payload: Value,
}

impl TransitionState {
    pub fn new(id: impl Into<String>, payload: Value) -> Self {
        Self {
            id: id.into(),
            payload,
        }
    }

    pub fn unchanged(&self) -> Self {
        self.clone()
    }
}

/// One concrete world action proposed or observed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub name: String,
    pub args: Vec<String>,
}

impl Action {
    pub fn new(name: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            name: name.into(),
            args,
        }
    }
}

/// Assumption about the environment under which an outcome is admissible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentAssumption {
    pub key: String,
    pub value: String,
}

/// One admissible outcome of a transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionOutcome {
    pub state: TransitionState,
    pub events: Vec<String>,
    pub preconditions: Vec<String>,
    pub postconditions: Vec<String>,
    pub assumptions: Vec<EnvironmentAssumption>,
    /// Alternative outcome ids when this outcome is one branch of a
    /// nondeterministic transition.
    pub alternatives: Vec<String>,
    /// Explicit description of behavior Physis cannot currently model.
    pub unsupported: Option<String>,
}

impl TransitionOutcome {
    pub fn new(state: TransitionState) -> Self {
        Self {
            state,
            events: Vec::new(),
            preconditions: Vec::new(),
            postconditions: Vec::new(),
            assumptions: Vec::new(),
            alternatives: Vec::new(),
            unsupported: None,
        }
    }

    pub fn with_event(mut self, event: impl Into<String>) -> Self {
        self.events.push(event.into());
        self
    }

    pub fn with_precondition(mut self, condition: impl Into<String>) -> Self {
        self.preconditions.push(condition.into());
        self
    }

    pub fn with_postcondition(mut self, condition: impl Into<String>) -> Self {
        self.postconditions.push(condition.into());
        self
    }

    pub fn with_assumption(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.assumptions.push(EnvironmentAssumption {
            key: key.into(),
            value: value.into(),
        });
        self
    }

    pub fn with_alternative(mut self, id: impl Into<String>) -> Self {
        self.alternatives.push(id.into());
        self
    }

    pub fn unmodeled(mut self, reason: impl Into<String>) -> Self {
        self.unsupported = Some(reason.into());
        self
    }

    pub fn is_unmodeled(&self) -> bool {
        self.unsupported.is_some()
    }
}

/// All outcomes currently admissible for a transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissibleOutcomes {
    pub transition_id: String,
    pub outcomes: Vec<TransitionOutcome>,
    /// True when Physis cannot enumerate the full admissible set.
    pub unknown: bool,
}

impl AdmissibleOutcomes {
    pub fn new(transition_id: impl Into<String>, outcomes: Vec<TransitionOutcome>) -> Self {
        Self {
            transition_id: transition_id.into(),
            outcomes,
            unknown: false,
        }
    }

    pub fn with_unknown(mut self) -> Self {
        self.unknown = true;
        self
    }

    pub fn is_unmodeled(&self) -> bool {
        self.unknown || self.outcomes.iter().any(TransitionOutcome::is_unmodeled)
    }
}

/// A transition request. Evaluation is deterministic and restricted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub id: String,
    pub current_state: TransitionState,
    pub action: Action,
    pub environment: Vec<EnvironmentAssumption>,
}

impl Transition {
    pub fn new(
        id: impl Into<String>,
        current_state: TransitionState,
        action: Action,
        environment: Vec<EnvironmentAssumption>,
    ) -> Self {
        Self {
            id: id.into(),
            current_state,
            action,
            environment,
        }
    }

    /// Evaluate the restricted action set.
    ///
    /// This is intentionally small. It models only behavior Physis can justify.
    /// Anything else becomes an explicit unmodeled outcome.
    pub fn admissible_outcomes(&self) -> AdmissibleOutcomes {
        match self.action.name.as_str() {
            "identity" => {
                let mut outcome = TransitionOutcome::new(self.current_state.clone());
                outcome = outcome.with_postcondition("state unchanged");
                for assumption in &self.environment {
                    outcome =
                        outcome.with_assumption(assumption.key.clone(), assumption.value.clone());
                }
                AdmissibleOutcomes::new(self.id.clone(), vec![outcome])
            }
            "nondet" => {
                let mut first = TransitionOutcome::new(TransitionState::new(
                    format!("{}:a", self.current_state.id),
                    self.current_state.payload.clone(),
                ));
                first = first.with_alternative("b");
                let mut second = TransitionOutcome::new(TransitionState::new(
                    format!("{}:b", self.current_state.id),
                    self.current_state.payload.clone(),
                ));
                second = second.with_alternative("a");
                AdmissibleOutcomes::new(self.id.clone(), vec![first, second])
            }
            "unmodeled" => {
                let outcome = TransitionOutcome::new(self.current_state.clone())
                    .unmodeled("action is outside the currently modeled transition set");
                AdmissibleOutcomes::new(self.id.clone(), vec![outcome]).with_unknown()
            }
            _ => {
                let outcome = TransitionOutcome::new(self.current_state.clone())
                    .unmodeled(format!("unknown action {:?}", self.action.name));
                AdmissibleOutcomes::new(self.id.clone(), vec![outcome]).with_unknown()
            }
        }
    }
}

/// Report unsupported transitions without claiming a formal proof.
pub fn check_admissibility(
    transition: &Transition,
    expected_postcondition: &str,
) -> (ProofStatus, String) {
    let outcomes = transition.admissible_outcomes();
    if outcomes.is_unmodeled() {
        return (
            ProofStatus::Unmodeled,
            "transition contains unmodeled or unknown behavior".into(),
        );
    }
    (
        ProofStatus::Unverifiable,
        format!("no formal checker for postcondition {expected_postcondition:?}"),
    )
}

/// Build an obligation whose status is derived by the restricted checker.
pub fn transition_obligation(
    transition: &Transition,
    expected_postcondition: &str,
    checker: &str,
) -> Obligation {
    let (status, _reason) = check_admissibility(transition, expected_postcondition);
    Obligation::new(
        format!("transition:{}", transition.id),
        format!(
            "all admissible outcomes of {} satisfy {}",
            transition.id, expected_postcondition
        ),
        crate::obligation::ObligationKind::TransitionAdmissibility,
        checker,
    )
    .with_status(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> TransitionState {
        TransitionState::new("s0", json!({"value": 1}))
    }

    #[test]
    fn identity_has_one_outcome_and_preserves_state() {
        let transition = Transition::new("t1", state(), Action::new("identity", vec![]), vec![]);
        let outcomes = transition.admissible_outcomes();
        assert_eq!(outcomes.outcomes.len(), 1);
        assert_eq!(outcomes.outcomes[0].state, state());
        assert!(!outcomes.is_unmodeled());
    }

    #[test]
    fn nondet_has_multiple_outcomes() {
        let transition = Transition::new("t2", state(), Action::new("nondet", vec![]), vec![]);
        let outcomes = transition.admissible_outcomes();
        assert_eq!(outcomes.outcomes.len(), 2);
        assert!(outcomes.outcomes[0].alternatives.contains(&"b".to_string()));
    }

    #[test]
    fn unknown_action_is_explicitly_unmodeled() {
        let transition = Transition::new(
            "t3",
            state(),
            Action::new("delete-everything", vec![]),
            vec![],
        );
        let outcomes = transition.admissible_outcomes();
        assert!(outcomes.is_unmodeled());
        assert!(outcomes.outcomes[0].unsupported.is_some());
        assert!(outcomes.unknown);
    }

    #[test]
    fn identity_has_no_formal_proof() {
        let transition = Transition::new("t5", state(), Action::new("identity", vec![]), vec![]);
        let (status, _) = check_admissibility(&transition, "state unchanged");
        assert_eq!(status, ProofStatus::Unverifiable);
    }

    #[test]
    fn unknown_postcondition_is_not_refuted() {
        let transition = Transition::new("t6", state(), Action::new("identity", vec![]), vec![]);
        let (status, _) = check_admissibility(&transition, "impossible");
        assert_eq!(status, ProofStatus::Unverifiable);
    }

    #[test]
    fn checker_does_not_prove_unmodeled_transition() {
        let transition = Transition::new(
            "t7",
            state(),
            Action::new("delete-everything", vec![]),
            vec![],
        );
        let (status, _) = check_admissibility(&transition, "state unchanged");
        assert_eq!(status, ProofStatus::Unmodeled);
    }

    #[test]
    fn transition_obligation_derives_status() {
        let transition = Transition::new("t8", state(), Action::new("identity", vec![]), vec![]);
        let obligation =
            transition_obligation(&transition, "state unchanged", "restricted-checker");
        assert_eq!(obligation.status, ProofStatus::Unverifiable);
    }

    #[test]
    fn transition_round_trips_through_json() {
        let transition = Transition::new(
            "t4",
            state(),
            Action::new("identity", vec!["x".into()]),
            vec![EnvironmentAssumption {
                key: "os".into(),
                value: "linux".into(),
            }],
        );
        let json = serde_json::to_string(&transition).unwrap();
        let decoded: Transition = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, transition);
    }
}
