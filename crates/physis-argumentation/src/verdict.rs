//! Verdict types returned by `evaluate`, `argue`, `why_not` and
//! `what_changes_if`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Dung semantics supported by the underlying ASPIC+ engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Semantics {
    /// Grounded semantics — unique, skeptical, always computable.
    Grounded,
    /// Preferred semantics — maximal admissible sets.
    Preferred,
    /// Stable semantics — preferred sets that also attack everything outside.
    Stable,
    /// Complete semantics — fixpoints of the characteristic function.
    Complete,
    /// Semi-stable semantics.
    SemiStable,
    /// Ideal semantics.
    Ideal,
    /// Eager semantics.
    Eager,
    /// Admissible semantics.
    Admissible,
}

impl Semantics {
    pub(crate) fn to_pickaxe(self) -> pickaxe_rs::framework::semantics::Semantics {
        use pickaxe_rs::framework::semantics::Semantics as PSem;
        match self {
            Semantics::Grounded => PSem::Grounded,
            Semantics::Preferred => PSem::Preferred,
            Semantics::Stable => PSem::Stable,
            Semantics::Complete => PSem::Complete,
            Semantics::SemiStable => PSem::SemiStable,
            Semantics::Ideal => PSem::Ideal,
            Semantics::Eager => PSem::Eager,
            Semantics::Admissible => PSem::Admissible,
        }
    }
}

/// Three-valued label assigned to an argument in a labelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Label {
    /// The argument is accepted (in the extension).
    In,
    /// The argument is rejected (defeated by an accepted argument).
    Out,
    /// The argument is neither accepted nor rejected.
    Undec,
}

/// Kind of attack between arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttackKind {
    /// Rebut: attacks the conclusion of a defeasible top rule of a sub-argument.
    Rebut { target_sub: String, contrary: bool },
    /// Undermine: attacks an ordinary premise of the target argument.
    Undermine {
        target_premise: String,
        contrary: bool,
    },
    /// Undercut: attacks the name of a defeasible rule used in the target.
    Undercut { target_sub: String, rule_id: String },
}

/// Information about an attack or defeat in the verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttackVerdict {
    pub attacker_conclusion: String,
    pub target_conclusion: String,
    pub kind: AttackKind,
}

/// A defeat is an attack that survived the preference check.
pub type DefeatVerdict = AttackVerdict;

/// Per-extension verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionVerdict {
    /// Conclusions of arguments labelled In.
    pub accepted: BTreeSet<String>,
    /// Conclusions of arguments labelled Out.
    pub rejected: BTreeSet<String>,
    /// Conclusions of arguments labelled Undec.
    pub undecided: BTreeSet<String>,
    /// The raw argument IDs in this extension (for traceability).
    pub argument_ids: BTreeSet<String>,
}

/// Conclusion status returned by `argue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConclusionStatus {
    /// The conclusion is accepted (labelled In in the grounded extension).
    Accepted,
    /// The conclusion is rejected (labelled Out in the grounded extension).
    Rejected,
    /// The conclusion is undecided (labelled Undec in the grounded extension).
    Undecided,
    /// No argument derives this conclusion in the theory.
    NotDerived,
}

impl ConclusionStatus {
    pub fn is_accepted(self) -> bool {
        matches!(self, ConclusionStatus::Accepted)
    }
}

/// Status of a specific argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentStatus {
    pub argument_id: String,
    pub conclusion: String,
    pub label: Label,
}

/// Full evaluation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// Semantics used for evaluation.
    pub semantics: Semantics,
    /// Per-extension conclusion sets.
    pub extensions: Vec<ExtensionVerdict>,
    /// All raw attacks identified (before preference filtering).
    pub attacks: Vec<AttackVerdict>,
    /// Attacks from an accepted argument to a rejected one.
    pub defeats: Vec<DefeatVerdict>,
    /// Evidence receipt distinguishing observed vs. supported.
    pub receipt: crate::receipt::Receipt,
}

impl Verdict {
    /// Conclusions accepted by every extension computed (sceptical view when
    /// more than one extension exists).
    pub fn accepted(&self) -> BTreeSet<String> {
        let mut it = self.extensions.iter();
        let Some(first) = it.next() else {
            return BTreeSet::new();
        };
        let mut out = first.accepted.clone();
        for ext in it {
            out = out.intersection(&ext.accepted).cloned().collect();
        }
        out
    }
}

/// Cause type for `why_not` explanations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CauseType {
    /// Attacked by a rebut.
    Rebut { attacking_conclusion: String },
    /// Attacked by an undermine.
    Undermine { attacking_conclusion: String },
    /// Attacked by an undercut.
    Undercut {
        attacking_conclusion: String,
        rule_id: String,
    },
    /// No argument derives this conclusion.
    NotDerived,
    /// The conclusion is actually accepted.
    Accepted,
    /// The conclusion is not accepted but no attacking argument is In.
    Undecided,
}

/// Explanation of why a conclusion is not accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhyNot {
    pub conclusion: String,
    pub cause: CauseType,
    /// The arguments that attack the target conclusion's arguments.
    pub attacking_arguments: Vec<AttackingArgument>,
}

/// One attacking argument in a `WhyNot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttackingArgument {
    pub argument_id: String,
    pub conclusion: String,
    pub attack_kind: AttackKind,
}
