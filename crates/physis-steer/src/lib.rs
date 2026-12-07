//! `physis_steer` — typed steering over the world model (Spaceship-transfer
//! prototype, 2026-11-17 directive).
//!
//! The design is [`docs/plans/2026-11-17-steering-ir-design.md`]; the
//! reverse-engineering that motivates it is
//! [`docs/plans/2026-11-17-spaceship-steering-research.md`].
//!
//! Three properties carry the whole honesty story, by construction:
//!
//! 1. **Steering is plain data.** A [`SteeringIntent`] is edited field by
//!    field (GUI drag, CLI flag, JSON patch). No LLM is involved in reading
//!    or writing it.
//! 2. **A branch is a pure counterfactual refold.** [`branch::build_branch`]
//!    filters the canonical observation set, appends clearly-labelled
//!    `steer:hypothesis` rows, and re-folds under the same ontology — the
//!    same move `physis_query::whatif` makes. The canonical log and store are
//!    never written; there is nothing to revert because nothing was changed.
//! 3. **Every verdict cites its receipt.** Constraints pass or fail with the
//!    edge/diff/invariant that decided them; objective scores are labelled
//!    proxies, never presented as semantic judgements.

pub mod branch;
pub mod evaluate;
pub mod intent;

pub use branch::build_branch;
pub use evaluate::{evaluate, Candidate, SteerReport, MAX_CANDIDATES};
pub use intent::{
    BudgetKind, Constraint, Hypothetical, Objective, ObjectiveDimension, Pin, SteeringIntent,
};
