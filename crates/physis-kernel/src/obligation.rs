//! Proof obligations generated from constraints and observations.
//!
//! Obligations are claims awaiting verification. Their status must be derived
//! from actual checker output; no status is fabricated here.

use serde::{Deserialize, Serialize};

use crate::receipt::ProofStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationKind {
    Invariant,
    BehavioralEquivalence,
    TransitionAdmissibility,
    SourceIntegrity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Obligation {
    pub id: String,
    pub statement: String,
    pub kind: ObligationKind,
    pub assumptions: Vec<String>,
    pub checker: String,
    pub status: ProofStatus,
}

impl Obligation {
    pub fn new(
        id: impl Into<String>,
        statement: impl Into<String>,
        kind: ObligationKind,
        checker: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            statement: statement.into(),
            kind,
            assumptions: Vec::new(),
            checker: checker.into(),
            status: ProofStatus::Unverifiable,
        }
    }

    pub fn with_assumption(mut self, assumption: impl Into<String>) -> Self {
        self.assumptions.push(assumption.into());
        self
    }

    pub fn with_status(mut self, status: ProofStatus) -> Self {
        self.status = status;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obligation_defaults_to_unverifiable() {
        let obligation = Obligation::new(
            "o1",
            "identity transition preserves state",
            ObligationKind::TransitionAdmissibility,
            "physis-transition-checker",
        );
        assert_eq!(obligation.status, ProofStatus::Unverifiable);
    }

    #[test]
    fn obligation_round_trips_through_json() {
        let obligation = Obligation::new("o2", "x == x", ObligationKind::Invariant, "none")
            .with_assumption("input is finite")
            .with_status(ProofStatus::Observed);
        let json = serde_json::to_string(&obligation).unwrap();
        let decoded: Obligation = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, obligation);
    }
}
