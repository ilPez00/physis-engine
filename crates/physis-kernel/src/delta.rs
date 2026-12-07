//! Delta: the change between two states. Additions, removals, mutations.
//!
//! Salvage provenance: `physis-core src/delta_engine.rs` (MutationOp,
//! OntologyMutation, shadow-frame isolation). The propagation wave stays in
//! research; the kernel keeps only the change shape.
//! Receipt: `migrations/receipts/delta.yaml`.

use serde::{Deserialize, Serialize};

use crate::event::RevisionId;
use crate::fact::Fact;
use crate::relation::Relation;

/// One atomic change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Mutation {
    FactAdded { fact: Fact },
    FactRemoved { key: String },
    RelationAdded { relation: Relation },
    RelationRemoved { key: String },
}

/// A complete change against a base revision. Applied in order; never
/// mutates history — it creates the next revision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Delta {
    pub base_revision: Option<RevisionId>,
    pub mutations: Vec<Mutation>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
    pub fn len(&self) -> usize {
        self.mutations.len()
    }
}
