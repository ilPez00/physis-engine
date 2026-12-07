use pickaxe_rs::error::{AspicError, SerialError};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Refusal returned by `evaluate` when the theory is invalid or the pipeline
/// fails. Every refusal names its cause; an empty `None` is never returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// The theory could not be converted into a valid ASPIC+ system.
    InvalidTheory { cause: RefusalCause },
    /// The pipeline failed during evaluation.
    EvaluationFailed { cause: RefusalCause },
}

/// Named cause for a refusal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefusalCause {
    /// A premise kind or contrariness relation was not understood.
    InvalidTheory { detail: String },
    /// Grounding or argument construction failed.
    GroundingFailed { error: String },
    /// Solver failed (e.g. SAT backend).
    SolverFailed { error: String },
    /// Any other pipeline error.
    PipelineError { error: String },
}

impl Refusal {
    pub fn cause(&self) -> &RefusalCause {
        match self {
            Refusal::InvalidTheory { cause } => cause,
            Refusal::EvaluationFailed { cause } => cause,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::InvalidTheory { cause } => write!(f, "invalid theory: {cause}"),
            Refusal::EvaluationFailed { cause } => write!(f, "evaluation failed: {cause}"),
        }
    }
}

impl std::error::Error for Refusal {}

impl fmt::Display for RefusalCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RefusalCause::InvalidTheory { detail } => write!(f, "{detail}"),
            RefusalCause::GroundingFailed { error } => write!(f, "grounding failed: {error}"),
            RefusalCause::SolverFailed { error } => write!(f, "solver failed: {error}"),
            RefusalCause::PipelineError { error } => write!(f, "pipeline error: {error}"),
        }
    }
}

impl From<SerialError> for RefusalCause {
    fn from(e: SerialError) -> Self {
        RefusalCause::InvalidTheory {
            detail: e.to_string(),
        }
    }
}

impl From<AspicError> for RefusalCause {
    fn from(e: AspicError) -> Self {
        let text = e.to_string();
        if text.to_ascii_lowercase().contains("solver") {
            RefusalCause::SolverFailed { error: text }
        } else if text.to_ascii_lowercase().contains("ground") {
            RefusalCause::GroundingFailed { error: text }
        } else {
            RefusalCause::PipelineError { error: text }
        }
    }
}
