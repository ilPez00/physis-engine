//! Evidence receipt attached to every verdict.
//!
//! The receipt keeps the three epistemic categories apart: a raw engine
//! extension is *observed*, not a Physis fact; a conclusion is *supported*
//! only when the argumentation result is recorded as evidence; acceptance is a
//! derived status and never permission to act.

use serde::{Deserialize, Serialize};

/// What kind of evidence produced the numbers in a receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidenceKind {
    /// A raw ASPIC+ engine result over a theory.
    Observed,
    /// A conclusion derived from the observed result and recorded as evidence.
    Supported,
}

/// A small, serialisable receipt for one evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    /// Engine and version that produced the result.
    pub engine: String,
    /// Arguments constructed.
    pub arguments: usize,
    /// Attacks identified before preferences.
    pub attacks: usize,
    /// Extensions computed.
    pub extensions: usize,
    /// Epistemic kind of this result.
    pub evidence: EvidenceKind,
    /// Generative model calls. Always zero: this crate has no model handle.
    pub model_calls: u32,
    /// Human-readable scope/limit.
    pub note: String,
}

impl Receipt {
    pub(crate) fn observed(arguments: usize, attacks: usize, extensions: usize) -> Self {
        Self {
            engine: "pickaxe-rs 0.1 (ASPIC+, classical pipeline)".to_string(),
            arguments,
            attacks,
            extensions,
            evidence: EvidenceKind::Observed,
            model_calls: 0,
            note: "Synthetic theory evaluation; an extension is not a Physis fact.".to_string(),
        }
    }
}
