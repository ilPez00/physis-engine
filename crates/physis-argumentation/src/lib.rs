//! Defeasible deliberation over ASPIC+ theories.
//!
//! A Physis-shaped wrapper around the MIT-licensed pure-Rust ASPIC+ engine
//! (`pickaxe-rs`):
//!
//! - [`Theory`] — an ASPIC+ theory built from string formulas.
//! - [`evaluate`] — run the full pipeline under a chosen [`Semantics`].
//! - [`argue`] — query one conclusion's status.
//! - [`why_not`] — name the attacking arguments and the attack kind.
//! - [`what_changes_if`] — bounded counterfactual over one change.
//! - [`Receipt`] — observed engine output, never a Physis fact.
//!
//! Bounds: no canonical store, no world writes, no activation wiring, no model
//! calls (the crate has no model handle).

pub mod argue;
pub mod delta;
pub mod error;
pub mod evaluate;
pub mod receipt;
pub mod theory;
pub mod verdict;
pub mod why_not;
pub mod world;

pub use argue::{argue, ArgueResult};
pub use delta::{what_changes_if, Change, Delta, DeltaConclusion};
pub use error::{Refusal, RefusalCause};
pub use evaluate::evaluate;
pub use receipt::{EvidenceKind, Receipt};
pub use theory::{
    ContrarinessPair, ContrarinessRelation, DefeasibleRule, Premise, PremiseKind, RulePreference,
    StrictRule, Theory,
};
pub use verdict::{
    ArgumentStatus, AttackKind, AttackVerdict, AttackingArgument, CauseType, ConclusionStatus,
    DefeatVerdict, ExtensionVerdict, Label, Semantics, Verdict, WhyNot,
};
pub use why_not::why_not;
pub use world::{
    theory_from_relations, theory_from_relations_bounded, EntityArgue, EntityWhyNot,
    GroundedTheory, GroundingRefusal, GroundingSkip, SupportingRelation, DEFAULT_MAX_RELATIONS,
};
