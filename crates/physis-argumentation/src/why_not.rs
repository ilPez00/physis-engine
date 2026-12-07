//! Why-not explanations: name the attacking argument and the attack type.

use crate::error::Refusal;
use crate::evaluate::evaluate;
use crate::theory::Theory;
use crate::verdict::{
    AttackKind, AttackingArgument, CauseType, ConclusionStatus, Semantics, Verdict, WhyNot,
};

fn status_in(verdict: &Verdict, conclusion: &str) -> ConclusionStatus {
    crate::argue::status_in(verdict, conclusion)
}

/// Explain why `conclusion` is not accepted. If it is accepted, the cause is
/// [`CauseType::Accepted`]; if no argument derives it, `NotDerived`.
pub fn why_not(theory: &Theory, conclusion: &str) -> Result<WhyNot, Refusal> {
    let verdict = evaluate(theory, Semantics::Grounded)?;
    Ok(why_not_in(&verdict, conclusion))
}

/// The explanation for one conclusion read out of an already-computed verdict.
///
/// Split out so a caller that evaluates once can answer many conclusions
/// without re-running the pipeline; evaluation dominates the cost.
pub(crate) fn why_not_in(verdict: &Verdict, conclusion: &str) -> WhyNot {
    let status = status_in(verdict, conclusion);
    match status {
        ConclusionStatus::Accepted => WhyNot {
            conclusion: conclusion.to_string(),
            cause: CauseType::Accepted,
            attacking_arguments: Vec::new(),
        },
        ConclusionStatus::NotDerived => WhyNot {
            conclusion: conclusion.to_string(),
            cause: CauseType::NotDerived,
            attacking_arguments: Vec::new(),
        },
        ConclusionStatus::Rejected | ConclusionStatus::Undecided => {
            let mut attacking = Vec::new();
            for (idx, attack) in verdict.attacks.iter().enumerate() {
                if attack.target_conclusion == conclusion {
                    attacking.push(AttackingArgument {
                        argument_id: format!("attack:{idx}"),
                        conclusion: attack.attacker_conclusion.clone(),
                        attack_kind: attack.kind.clone(),
                    });
                }
            }
            let cause = attacking
                .first()
                .map(|a| CauseType::from_attack_kind(&a.attack_kind, &a.conclusion))
                .unwrap_or(CauseType::Undecided);
            WhyNot {
                conclusion: conclusion.to_string(),
                cause,
                attacking_arguments: attacking,
            }
        }
    }
}

impl CauseType {
    fn from_attack_kind(kind: &AttackKind, attacker: &str) -> CauseType {
        match kind {
            AttackKind::Rebut { .. } => CauseType::Rebut {
                attacking_conclusion: attacker.to_string(),
            },
            AttackKind::Undermine { .. } => CauseType::Undermine {
                attacking_conclusion: attacker.to_string(),
            },
            AttackKind::Undercut { rule_id, .. } => CauseType::Undercut {
                attacking_conclusion: attacker.to_string(),
                rule_id: rule_id.clone(),
            },
        }
    }
}
