//! physis-kernel: the smallest thing Physis cannot lose.
//!
//! Identity, observation, facts, relations, deltas, events, revisions,
//! invariants. No IO, no models, no UI. Everything else is a
//! projection built above.

// The README is the crate's documentation AND its test. Including it here
// turns every snippet into a doctest, so a snippet that names a variant
// that does not exist fails the build instead of shipping to crates.io.
// That is not hypothetical: physis-language 1.8.1 shipped a README naming
// `SourceLanguage::English`, and the variant is `En`. Nothing compiled the
// README, so nothing caught it.
#![doc = include_str!("../README.md")]

pub mod attention;
pub mod behavioral;
pub mod capability;
pub mod compression;
pub mod delta;
pub mod epistemic;
pub mod event;
pub mod evidence;
pub mod fact;
pub mod ids;
pub mod invariant;
pub mod lineage;
pub mod obligation;
pub mod observation;
pub mod opaque;
pub mod receipt;
pub mod relation;
pub mod transition;

pub use behavioral::{
    behavioral_proof_status, compare_transitions, BehavioralComparison, BehavioralStatus,
};
pub use capability::{Capability, ExecutorError, ExecutorSelection, RouteDecision};
pub use delta::{Delta, Mutation};
pub use event::{ActorId, Event, Provenance, Revision, RevisionId};
pub use evidence::{Evidence, MAX_EVIDENCE_LINES, MAX_EVIDENCE_LINE_CHARS};
pub use fact::Fact;
pub use ids::{stable_id, EntityId, EventId, ObservationId};
pub use invariant::{
    evaluate_invariants, seq_collisions, Invariant, InvariantReport, SeqCollisionReport,
};
pub use obligation::{Obligation, ObligationKind};
pub use observation::{Observation, ObservationSource};
pub use receipt::{ActionReceipt, ProofStatus, Verdict, Verification};
pub use relation::{Relation, RelationType, TemporalValidity};
pub use transition::{
    check_admissibility, transition_obligation, Action, AdmissibleOutcomes, EnvironmentAssumption,
    Transition, TransitionOutcome, TransitionState,
};
