//! Fact: an explicit assertion derived from observations. Never canonical
//! by itself — it cites the observation seqs it came from.

use serde::{Deserialize, Serialize};

use crate::ids::EntityId;

/// subject —predicate→ object, with confidence and observation citations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub subject: EntityId,
    pub predicate: String,
    pub object: String,
    /// 0.0–1.0. A fact never claims truth; confidence is the derivation's.
    pub confidence: f32,
    /// Observation seqs this was derived from. Empty = asserted, not derived.
    #[serde(default)]
    pub derived_from: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

impl Fact {
    /// Compute the confidence for a fact from its derivation provenance.
    ///
    /// Mirrors `Relation::confidence_from`: asserted and directly-observed
    /// facts score 1.0; a derived fact takes the weakest-link confidence of
    /// its parent facts, decayed (0.55) and clamped into [0.0, 0.7].
    ///
    /// Empty `derived_from` = asserted, not derived → 1.0.
    /// Non-empty `derived_from` with no derivation method → observed → 1.0.
    /// Non-empty `derived_from` with a `method` → derived → decayed.
    pub fn confidence_from(
        _derived_from: &[u64],
        method: Option<&str>,
        parent_confidences: Option<&[f32]>,
    ) -> f32 {
        if method.is_none() {
            // Asserted or directly observed: full confidence.
            return 1.0;
        }
        // Derived: weakest-link of parent confidences, decayed and clamped.
        let min_parent = match parent_confidences {
            Some(parents) if !parents.is_empty() => {
                parents.iter().cloned().fold(f32::MAX, f32::min)
            }
            _ => 1.0,
        };
        (0.55 * min_parent).clamp(0.0, 0.7)
    }

    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.subject.0, self.predicate, self.object)
    }
}
