//! Validated persistence envelope. The store assigns sequence numbers, not organs.
use crate::{infer, verify_proof, Analysis, Inference, MAX_RESPONSE_BYTES};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageRecord {
    pub analysis: Analysis,
    pub inference: Option<Inference>,
}

impl LanguageRecord {
    pub fn validate(&self) -> Result<(), String> {
        self.analysis.validate()?;
        if let Some(result) = &self.inference {
            if result.analysis != self.analysis || result.grounded {
                return Err("inference source or grounding claim is invalid".into());
            }
            if result != &infer(&self.analysis, result.step_limit)? {
                return Err("inference differs from bounded recomputation".into());
            }
            for (index, proof) in result.proofs.iter().enumerate() {
                verify_proof(&self.analysis, &result.proofs[..index], proof)?;
            }
        }
        Ok(())
    }

    pub fn decode(body: &str) -> Result<Self, String> {
        if body.len() > MAX_RESPONSE_BYTES {
            return Err("language record exceeds byte budget".into());
        }
        let record: Self =
            serde_json::from_str(body).map_err(|e| format!("invalid language record: {e}"))?;
        record.validate()?;
        Ok(record)
    }

    pub fn encode(&self) -> Result<String, String> {
        self.validate()?;
        let body = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err("language record exceeds byte budget".into());
        }
        Ok(body)
    }

    pub fn render(&self) -> String {
        match &self.inference {
            Some(result) => result.render(),
            None => self.analysis.render(),
        }
    }
}
