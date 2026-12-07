//! Voice transcripts and category assertions in the canonical observation log.
use anyhow::{bail, ensure};
use physis_kernel::Observation;

use crate::Runtime;

impl Runtime {
    pub fn record_voice_transcript(&self, text: &str) -> anyhow::Result<u64> {
        ensure!(
            !text.trim().is_empty() && text.len() <= 8192,
            "transcript must contain 1–8192 bytes"
        );
        let obs = Observation::new("voice", "transcript")
            .with_body(text)
            .by("voice:transcript");
        Ok(physis_store::append_observation(&self.paths, obs)?.seq)
    }

    pub fn set_voice_category(&self, id: u64, category: &str, source: &str) -> anyhow::Result<u64> {
        ensure!(
            !category.trim().is_empty()
                && category.len() <= 128
                && !category.chars().any(char::is_control),
            "invalid category"
        );
        ensure!(
            matches!(source, "human" | "model"),
            "invalid category source"
        );
        let (observations, truncated) = physis_store::load_observations(&self.paths.observations());
        ensure!(!truncated, "observation log has a torn tail");
        if !observations
            .iter()
            .any(|o| o.seq == id && o.source.0 == "voice" && o.subject == "transcript")
        {
            bail!("voice transcript not found");
        }
        let body = serde_json::json!({"category":category,"source":source}).to_string();
        let obs = Observation::new("voice-category", id.to_string())
            .with_body(body)
            .by(format!("voice-category:{source}"));
        Ok(physis_store::append_observation(&self.paths, obs)?.seq)
    }
}
