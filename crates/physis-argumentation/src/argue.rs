//! Single-conclusion query: is this conclusion accepted, rejected, undecided,
//! or not derived at all?

use crate::error::Refusal;
use crate::evaluate::evaluate;
use crate::theory::Theory;
use crate::verdict::{ConclusionStatus, Semantics, Verdict};

/// The result of [`argue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgueResult {
    pub conclusion: String,
    pub status: ConclusionStatus,
    pub verdict: Verdict,
}

impl ArgueResult {
    pub fn is_accepted(&self) -> bool {
        self.status.is_accepted()
    }
}

/// Ask whether `conclusion` is accepted under grounded semantics.
///
/// A missing argument is `NotDerived`, never `Rejected`: the theory did not
/// derive it at all. A present but defeated argument is `Rejected`; an
/// argument that is neither in nor out is `Undecided`.
pub fn argue(theory: &Theory, conclusion: &str) -> Result<ArgueResult, Refusal> {
    let verdict = evaluate(theory, Semantics::Grounded)?;
    let status = status_in(&verdict, conclusion);
    Ok(ArgueResult {
        conclusion: conclusion.to_string(),
        status,
        verdict,
    })
}

pub(crate) fn status_in(verdict: &Verdict, conclusion: &str) -> ConclusionStatus {
    let accept = verdict
        .extensions
        .iter()
        .all(|e| e.accepted.contains(conclusion));
    if accept
        && verdict
            .extensions
            .iter()
            .any(|e| e.accepted.contains(conclusion))
    {
        return ConclusionStatus::Accepted;
    }
    if verdict
        .extensions
        .iter()
        .any(|e| e.rejected.contains(conclusion))
    {
        return ConclusionStatus::Rejected;
    }
    if verdict
        .extensions
        .iter()
        .any(|e| e.undecided.contains(conclusion))
    {
        return ConclusionStatus::Undecided;
    }
    ConclusionStatus::NotDerived
}
