//! Bounded counterfactual: change one part of the theory and report what
//! changed in the verdict.

use crate::argue::status_in;
use crate::error::Refusal;
use crate::evaluate::evaluate;
use crate::theory::{ContrarinessRelation, PremiseKind, Theory};
use crate::verdict::{ConclusionStatus, Semantics};
use serde::{Deserialize, Serialize};

/// A bounded change to an ASPIC+ theory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    AddPremise {
        formula: String,
        kind: PremiseKind,
    },
    RemovePremise {
        formula: String,
    },
    AddStrictRule {
        id: String,
        antecedents: Vec<String>,
        consequent: String,
    },
    RemoveStrictRule {
        id: String,
    },
    AddDefeasibleRule {
        id: String,
        antecedents: Vec<String>,
        consequent: String,
        name: Option<String>,
    },
    RemoveDefeasibleRule {
        id: String,
    },
    AddContrariness {
        target: String,
        attacker: String,
        relation: ContrarinessRelation,
    },
    RemoveContrariness {
        target: String,
        attacker: String,
    },
    AddRulePreference {
        superior: String,
        inferior: String,
    },
    RemoveRulePreference {
        superior: String,
        inferior: String,
    },
    FlipClassicalNegation,
}

/// One conclusion whose status changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaConclusion {
    pub conclusion: String,
    pub before: ConclusionStatus,
    pub after: ConclusionStatus,
}

/// Result of applying a [`Change`]. Acceptance is derived, never a fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub changes: Change,
    /// Conclusions accepted before but not after.
    pub lost_accepted: Vec<DeltaConclusion>,
    /// Conclusions not accepted before but accepted after.
    pub gained_accepted: Vec<DeltaConclusion>,
    /// Other status transitions (rejected <-> undecided, etc.).
    pub status_changed: Vec<DeltaConclusion>,
}

impl Delta {
    pub fn changed(&self) -> bool {
        !self.lost_accepted.is_empty()
            || !self.gained_accepted.is_empty()
            || !self.status_changed.is_empty()
    }
}

fn apply(theory: &Theory, change: &Change) -> Theory {
    let mut next = theory.clone();
    match change {
        Change::AddPremise { formula, kind } => next.premises.push(crate::theory::Premise {
            formula: formula.clone(),
            kind: *kind,
        }),
        Change::RemovePremise { formula } => {
            next.premises.retain(|p| p.formula != *formula);
        }
        Change::AddStrictRule {
            id,
            antecedents,
            consequent,
        } => next.strict_rules.push(crate::theory::StrictRule {
            id: id.clone(),
            antecedents: antecedents.clone(),
            consequent: consequent.clone(),
        }),
        Change::RemoveStrictRule { id } => next.strict_rules.retain(|r| r.id != *id),
        Change::AddDefeasibleRule {
            id,
            antecedents,
            consequent,
            name,
        } => next.defeasible_rules.push(crate::theory::DefeasibleRule {
            id: id.clone(),
            antecedents: antecedents.clone(),
            consequent: consequent.clone(),
            name: name.clone(),
        }),
        Change::RemoveDefeasibleRule { id } => next.defeasible_rules.retain(|r| r.id != *id),
        Change::AddContrariness {
            target,
            attacker,
            relation,
        } => next.contrariness.push(crate::theory::ContrarinessPair {
            target: target.clone(),
            attacker: attacker.clone(),
            relation: *relation,
        }),
        Change::RemoveContrariness { target, attacker } => next
            .contrariness
            .retain(|c| !(c.target == *target && c.attacker == *attacker)),
        Change::AddRulePreference { superior, inferior } => {
            next.rule_preferences.push(crate::theory::RulePreference {
                superior: superior.clone(),
                inferior: inferior.clone(),
            })
        }
        Change::RemoveRulePreference { superior, inferior } => next
            .rule_preferences
            .retain(|p| !(p.superior == *superior && p.inferior == *inferior)),
        Change::FlipClassicalNegation => {
            next.classical_negation = !next.classical_negation;
        }
    }
    next
}

/// Apply `change` to `theory`, evaluate both sides under grounded semantics,
/// and report only the verdict transitions.
pub fn what_changes_if(theory: &Theory, change: Change) -> Result<Delta, Refusal> {
    let before = evaluate(theory, Semantics::Grounded)?;
    let changed = apply(theory, &change);
    let after = evaluate(&changed, Semantics::Grounded)?;

    let mut conclusions: Vec<String> = theory.all_conclusions().into_iter().collect();
    conclusions.extend(changed.all_conclusions());
    conclusions.sort();
    conclusions.dedup();

    let mut lost_accepted = Vec::new();
    let mut gained_accepted = Vec::new();
    let mut status_changed = Vec::new();
    for conclusion in conclusions {
        let before_status = status_in(&before, &conclusion);
        let after_status = status_in(&after, &conclusion);
        if before_status == after_status {
            continue;
        }
        let item = DeltaConclusion {
            conclusion,
            before: before_status,
            after: after_status,
        };
        match (before_status, after_status) {
            (ConclusionStatus::Accepted, _) => lost_accepted.push(item),
            (_, ConclusionStatus::Accepted) => gained_accepted.push(item),
            _ => status_changed.push(item),
        }
    }
    Ok(Delta {
        changes: change,
        lost_accepted,
        gained_accepted,
        status_changed,
    })
}
