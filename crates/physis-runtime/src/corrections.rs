//! Human correction proposals in the existing append-only observation log.
//! They are assertions, not machine observations or applied classification rules.

use anyhow::{bail, Context};
use physis_kernel::{
    epistemic::{CorrectionAction, UserEvidence},
    Observation,
};
use serde::{Deserialize, Serialize};

use crate::Runtime;

const SOURCE: &str = "human-correction";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectionRequest {
    pub target: String,
    pub action: CorrectionAction,
    pub corrected_category: Option<String>,
    pub reviewer: String,
    pub user_evidence: Vec<UserEvidence>,
    /// Observation sequence of the correction being withdrawn.
    pub supersedes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanCorrection {
    pub seq: u64,
    pub at: String,
    pub request: CorrectionRequest,
    /// No evaluator currently applies these assertions to classification.
    pub applied: bool,
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn parse_rows(observations: &[Observation], target: &str) -> anyhow::Result<Vec<HumanCorrection>> {
    observations
        .iter()
        .filter(|o| o.source.0 == SOURCE && o.subject == target)
        .map(|o| {
            let request: CorrectionRequest =
                serde_json::from_str(&o.body).context("invalid correction record")?;
            anyhow::ensure!(
                request.target == o.subject,
                "correction target does not match observation"
            );
            Ok(HumanCorrection {
                seq: o.seq,
                at: o.at.to_rfc3339(),
                request,
                applied: false,
            })
        })
        .collect()
}

impl Runtime {
    /// Records a human assertion, not an automatic change to classifier state.
    pub fn record_correction(
        &self,
        request: &CorrectionRequest,
    ) -> anyhow::Result<HumanCorrection> {
        anyhow::ensure!(
            valid_text(&request.target, 1024) && self.snap.entities.contains_key(&request.target),
            "target must be an observed entity"
        );
        anyhow::ensure!(
            request.reviewer.starts_with("human:") && valid_text(&request.reviewer, 128),
            "reviewer must be a bounded human identifier"
        );
        anyhow::ensure!(
            request.user_evidence.len() <= 20,
            "too many evidence entries"
        );
        for evidence in &request.user_evidence {
            anyhow::ensure!(
                valid_text(&evidence.source, 512)
                    && valid_text(&evidence.claim, 2000)
                    && evidence.confidence.is_finite()
                    && (0.0..=1.0).contains(&evidence.confidence),
                "invalid human evidence"
            );
        }
        if let Some(category) = &request.corrected_category {
            anyhow::ensure!(valid_text(category, 256), "invalid category");
        }
        if request.action == CorrectionAction::ProposeCorrectedCategory {
            anyhow::ensure!(
                request.corrected_category.is_some(),
                "corrected category is required"
            );
        } else {
            anyhow::ensure!(
                request.corrected_category.is_none(),
                "category is only valid for a proposed correction"
            );
        }
        if request.action == CorrectionAction::Rollback {
            anyhow::ensure!(
                request.supersedes.is_some(),
                "rollback requires a correction sequence"
            );
        } else {
            anyhow::ensure!(
                request.supersedes.is_none(),
                "supersedes is only valid for a rollback"
            );
        }
        let body = serde_json::to_string(request)?;
        let observation = Observation::new(SOURCE, &request.target)
            .with_body(body)
            .by(&request.reviewer);
        let saved = physis_store::append_observation_if(&self.paths, observation, |existing| {
            if let Some(seq) = request.supersedes {
                let rows = parse_rows(existing, &request.target)?;
                let original = rows
                    .iter()
                    .find(|r| r.seq == seq)
                    .context("rollback target not found for this object")?;
                if original.request.action == CorrectionAction::Rollback
                    || rows.iter().any(|r| r.request.supersedes == Some(seq))
                {
                    bail!("correction already rolled back or target is a rollback");
                }
            }
            Ok(true)
        })?
        .context("correction append rejected")?;
        Ok(HumanCorrection {
            seq: saved.seq,
            at: saved.at.to_rfc3339(),
            request: request.clone(),
            applied: false,
        })
    }

    /// Read canonical correction assertions; a torn observation log is an error.
    pub fn corrections(&self, target: &str) -> anyhow::Result<Vec<HumanCorrection>> {
        let (observations, truncated) = physis_store::load_observations(&self.paths.observations());
        anyhow::ensure!(
            !truncated,
            "observation log truncated; correction history incomplete"
        );
        parse_rows(&observations, target)
    }
}
