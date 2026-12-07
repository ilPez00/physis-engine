//! The evaluation adapter: Physis `Theory` -> pickaxe-rs ASPIC+ pipeline ->
//! a serialisable [`Verdict`].

use crate::error::{Refusal, RefusalCause};
use crate::receipt::Receipt;
use crate::theory::Theory;
use crate::verdict::{
    AttackKind, AttackVerdict, DefeatVerdict, ExtensionVerdict, Label, Semantics, Verdict,
};
use pickaxe_rs::framework::argument::ArgumentId;
use pickaxe_rs::framework::attack::AttackKind as PickaxeAttackKind;
use pickaxe_rs::framework::semantics::Label as PickaxeLabel;
use pickaxe_rs::io::simple::build_system;
use pickaxe_rs::pipeline::config::{build_ordering, PreferenceMode};
use pickaxe_rs::pipeline::AspicPipeline;
use std::collections::BTreeSet;

fn attack_kind(
    kind: &PickaxeAttackKind,
    store: &pickaxe_rs::framework::argument_store::ArgumentStore,
) -> AttackKind {
    let conclusion = |id: ArgumentId| {
        store
            .get(id)
            .map(|a| a.conclusion().to_string())
            .unwrap_or_else(|| format!("arg:{}", id.0))
    };
    match kind {
        PickaxeAttackKind::Rebut {
            target_sub,
            contrary,
        } => AttackKind::Rebut {
            target_sub: conclusion(*target_sub),
            contrary: *contrary,
        },
        PickaxeAttackKind::Undermine {
            target_premise,
            contrary,
        } => AttackKind::Undermine {
            target_premise: conclusion(*target_premise),
            contrary: *contrary,
        },
        PickaxeAttackKind::Undercut {
            target_sub,
            rule_id,
        } => AttackKind::Undercut {
            target_sub: conclusion(*target_sub),
            rule_id: rule_id.0.clone(),
        },
    }
}

fn label_of(label: PickaxeLabel) -> Label {
    match label {
        PickaxeLabel::In => Label::In,
        PickaxeLabel::Out => Label::Out,
        PickaxeLabel::Undec => Label::Undec,
    }
}

/// Run the full ASPIC+ pipeline over `theory` under `semantics`.
///
/// The pipeline is pure: it constructs arguments, identifies attacks, applies
/// the declared rule preferences (last-link elitist) and computes extensions.
/// It writes nothing to the canonical world and has no model handle.
pub fn evaluate(theory: &Theory, semantics: Semantics) -> Result<Verdict, Refusal> {
    let simple = theory.to_pickaxe();
    let (system, _warnings) = build_system(&simple).map_err(|e| Refusal::InvalidTheory {
        cause: RefusalCause::from(e),
    })?;
    let ordering = build_ordering(&PreferenceMode::LastLinkElitist, &simple.rule_preferences);
    let pipeline = AspicPipeline::classical(system, ordering);
    let result =
        pipeline
            .evaluate(semantics.to_pickaxe())
            .map_err(|e| Refusal::EvaluationFailed {
                cause: RefusalCause::from(e),
            })?;

    let mut extensions = Vec::with_capacity(result.extensions.len());
    for (idx, ext) in result.extensions.iter().enumerate() {
        let mut accepted = BTreeSet::new();
        let mut rejected = BTreeSet::new();
        let mut undecided = BTreeSet::new();
        for (id, arg) in result.store.all_arguments() {
            let conclusion = arg.conclusion().to_string();
            let label = result
                .labellings
                .get(idx)
                .map(|l| label_of(l.label_of(id)))
                .unwrap_or(if ext.contains(&id) {
                    Label::In
                } else {
                    Label::Undec
                });
            match label {
                Label::In => accepted.insert(conclusion),
                Label::Out => rejected.insert(conclusion),
                Label::Undec => undecided.insert(conclusion),
            };
        }
        extensions.push(ExtensionVerdict {
            accepted,
            rejected,
            undecided,
            argument_ids: ext.iter().map(|id| format!("arg:{}", id.0)).collect(),
        });
    }

    let mut attacks = Vec::with_capacity(result.attacks.len());
    for attack in &result.attacks {
        let attacker = result
            .store
            .get(attack.attacker)
            .map(|a| a.conclusion().to_string())
            .unwrap_or_else(|| format!("arg:{}", attack.attacker.0));
        let target = result
            .store
            .get(attack.target)
            .map(|a| a.conclusion().to_string())
            .unwrap_or_else(|| format!("arg:{}", attack.target.0));
        attacks.push(AttackVerdict {
            attacker_conclusion: attacker,
            target_conclusion: target,
            kind: attack_kind(&attack.kind, &result.store),
        });
    }

    let mut defeats: Vec<DefeatVerdict> = Vec::new();
    if let Some(labelling) = result.labellings.first() {
        for attack in &result.attacks {
            let attacker_label = label_of(labelling.label_of(attack.attacker));
            let target_label = label_of(labelling.label_of(attack.target));
            if attacker_label == Label::In && target_label == Label::Out {
                let attacker = result
                    .store
                    .get(attack.attacker)
                    .map(|a| a.conclusion().to_string())
                    .unwrap_or_else(|| format!("arg:{}", attack.attacker.0));
                let target = result
                    .store
                    .get(attack.target)
                    .map(|a| a.conclusion().to_string())
                    .unwrap_or_else(|| format!("arg:{}", attack.target.0));
                defeats.push(DefeatVerdict {
                    attacker_conclusion: attacker,
                    target_conclusion: target,
                    kind: attack_kind(&attack.kind, &result.store),
                });
            }
        }
    }

    let receipt = Receipt::observed(result.store.len(), attacks.len(), extensions.len());
    Ok(Verdict {
        semantics,
        extensions,
        attacks,
        defeats,
        receipt,
    })
}
