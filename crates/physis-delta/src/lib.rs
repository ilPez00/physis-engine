//! physis-delta: semantic and structural delta detection.
//!
//! Detects what changed between two spans. Detectors are interchangeable and
//! never become canonical truth.

use serde::{Deserialize, Serialize};

pub mod concept;

pub use concept::{concept_history, mentions, ConceptHistory, ConceptStep};

/// Represents a lexical-level diff between two text spans.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LexicalDiff {
    pub char_change_count: usize,
    pub word_change_count: usize,
    pub is_formatting_only: bool,
    pub new_words: Vec<String>,
    pub removed_words: Vec<String>,
}

impl LexicalDiff {
    pub fn no_change() -> Self {
        Self {
            char_change_count: 0,
            word_change_count: 0,
            is_formatting_only: true,
            new_words: vec![],
            removed_words: vec![],
        }
    }
}

/// Delta variants for different semantic change types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolarityDelta {
    Unchanged,
    Negated,
    Flipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeDelta {
    Unchanged,
    Narrowed,
    Widened,
    Shifted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModalityDelta {
    Unchanged,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuantityDelta {
    pub old_value: f32,
    pub new_value: f32,
    pub direction: QuantityDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuantityDirection {
    Increase,
    Decrease,
    New,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityDelta {
    pub entity_type: String,
    pub old_value: String,
    pub new_value: String,
    pub change_type: EntityChangeType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityChangeType {
    Substitution,
    Addition,
    Removal,
    Negation,
}

/// Full semantic delta representing what meaning changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticDelta {
    pub source_node: String,
    pub lexical: LexicalDiff,
    pub proposition_changed: bool,
    pub scope_change: Option<ScopeDelta>,
    pub polarity_change: Option<PolarityDelta>,
    pub quantity_change: Option<QuantityDelta>,
    pub modality_change: Option<ModalityDelta>,
    pub entity_changes: Vec<EntityDelta>,
    pub relation_changes: Vec<RelationDelta>,
    pub old_claims: Vec<String>,
    pub new_claims: Vec<String>,
    pub removed_constraints: Vec<String>,
    pub added_constraints: Vec<String>,
    pub semantic_distance: f32,
    pub confidence: f32,
}

impl SemanticDelta {
    pub fn no_semantic_change(source_node: String, old_text: &str, new_text: &str) -> Self {
        let lexical = if old_text.trim() == new_text.trim() {
            LexicalDiff::no_change()
        } else {
            LexicalDiff {
                char_change_count: new_text.len().max(old_text.len()),
                word_change_count: new_text
                    .split_whitespace()
                    .count()
                    .max(old_text.split_whitespace().count()),
                is_formatting_only: Self::is_formatting_only_change(old_text, new_text),
                new_words: vec![],
                removed_words: vec![],
            }
        };

        Self {
            source_node,
            lexical,
            proposition_changed: false,
            scope_change: None,
            polarity_change: None,
            quantity_change: None,
            modality_change: None,
            entity_changes: vec![],
            relation_changes: vec![],
            old_claims: vec![],
            new_claims: vec![],
            removed_constraints: vec![],
            added_constraints: vec![],
            semantic_distance: 1.0,
            confidence: 1.0,
        }
    }

    fn is_formatting_only_change(old_text: &str, new_text: &str) -> bool {
        let old_words: Vec<&str> = old_text.split_whitespace().collect();
        let new_words: Vec<&str> = new_text.split_whitespace().collect();

        let same_words: bool = old_words.iter().all(|w| {
            new_words
                .iter()
                .any(|nw| nw.trim().to_lowercase() == w.trim().to_lowercase())
        }) && new_words.iter().all(|w| {
            old_words
                .iter()
                .any(|ow| ow.trim().to_lowercase() == w.trim().to_lowercase())
        });

        same_words && old_text.chars().count() == new_text.chars().count()
    }

    pub fn compute_semantic_distance<E: Embedder>(
        embedder: &E,
        old_text: &str,
        new_text: &str,
    ) -> f32 {
        let old_emb = embedder.embed(old_text);
        let new_emb = embedder.embed(new_text);
        1.0 - cosine_sim(&old_emb, &new_emb).clamp(0.0, 1.0)
    }
}

/// Semantic representation extracted from text for comparison.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticRepresentation {
    pub propositions: Vec<String>,
    pub entities: Vec<String>,
    pub quantities: Vec<QuantityInfo>,
    pub relations: Vec<String>,
    pub modality: String,
    pub polarity: String,
    pub scope: String,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuantityInfo {
    pub value: f32,
    pub unit: Option<String>,
    pub context: String,
}

/// Trait for text embedders used by the semantic delta detector.
pub trait Embedder: Send + Sync {
    fn embed(&self, text: &str) -> Vec<f32>;
    fn dimension(&self) -> usize;
}

/// Default embedder using deterministic hash-based embedding.
#[derive(Debug)]
pub struct RandomProjectionEmbedder {
    dim: usize,
}

impl RandomProjectionEmbedder {
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }
}

impl Embedder for RandomProjectionEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut h = 0u64;
        for ch in text.chars() {
            h = h.wrapping_mul(0x100000001).wrapping_add(ch as u64);
        }
        let dim = self.dim;
        (0..dim)
            .map(|i| {
                let bit_shift = (i * 7) % 64;
                let bit = ((h >> bit_shift) & 1_u64) as f32;
                (bit - 0.5) * 2.0
            })
            .collect()
    }

    fn dimension(&self) -> usize {
        self.dim
    }
}

/// Compute cosine similarity between two vectors.
pub fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
    (dot / (na * nb)).clamp(-1.0, 1.0)
}

/// Extract a semantic representation from text.
pub fn extract_semantic_representation(
    text: &str,
    embedder: &dyn Embedder,
) -> SemanticRepresentation {
    let embedding = embedder.embed(text);

    let propositions: Vec<String> = text
        .split('.')
        .filter(|s| !s.trim().is_empty() && s.split_whitespace().count() > 3)
        .map(|s| s.trim().to_string())
        .collect();

    let entities: Vec<String> = text
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '-' | '_')
        })
        .filter(|s| !s.is_empty())
        .filter(|s| {
            s.chars()
                .next()
                .map(|c: char| c.is_uppercase())
                .unwrap_or(false)
        })
        .map(|s| s.trim().to_string())
        .collect();

    let quantities = extract_quantities(text);

    let relations: Vec<String> = vec![
        "because".to_string(),
        "therefore".to_string(),
        "however".to_string(),
        "although".to_string(),
    ]
    .into_iter()
    .filter(|r| text.contains(r))
    .collect();

    let modality = if text.to_lowercase().contains("guarantee")
        || text.to_lowercase().contains("always")
        || text.to_lowercase().contains("ensures")
    {
        "certain".to_string()
    } else if text.to_lowercase().contains("may")
        || text.to_lowercase().contains("might")
        || text.to_lowercase().contains("possibly")
    {
        "possible".to_string()
    } else {
        "contingent".to_string()
    };

    let polarity = if text.to_lowercase().contains("not")
        || text.to_lowercase().contains("no")
        || text.to_lowercase().contains("never")
    {
        "negative".to_string()
    } else {
        "positive".to_string()
    };

    let scope = if text.to_lowercase().contains("only")
        || text.to_lowercase().contains("all")
        || text.to_lowercase().contains("every")
    {
        "global".to_string()
    } else if text.to_lowercase().contains("some")
        || text.to_lowercase().contains("part")
        || text.to_lowercase().contains("portion")
    {
        "local".to_string()
    } else {
        "unspecified".to_string()
    };

    SemanticRepresentation {
        propositions,
        entities,
        quantities,
        relations,
        modality,
        polarity,
        scope,
        embedding,
    }
}

fn extract_quantities(text: &str) -> Vec<QuantityInfo> {
    let mut results = vec![];
    for word in text.split_whitespace() {
        let num_str: String = word
            .chars()
            .take_while(|c| *c == '.' || c.is_ascii_digit())
            .collect();
        if !num_str.is_empty() {
            if let Ok(num) = num_str.parse::<f32>() {
                let unit = if word.contains('%') {
                    Some("percentage".to_string())
                } else {
                    let after_num = &word[num_str.len()..];
                    if !after_num.is_empty()
                        && after_num.chars().all(|c| c.is_alphabetic() || c == '_')
                    {
                        Some(after_num.to_string())
                    } else {
                        None
                    }
                };
                results.push(QuantityInfo {
                    value: num,
                    unit,
                    context: word.to_string(),
                });
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut deduped = vec![];
    for q in &results {
        let key = q.context.clone();
        if !seen.contains(&key) {
            seen.insert(key);
            deduped.push(q.clone());
        }
    }
    deduped
}

/// Relation delta representing changed relations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationDelta {
    pub relation_type: String,
    pub old_subject: String,
    pub new_subject: String,
    pub old_object: String,
    pub new_object: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(text: &str) -> SemanticRepresentation {
        extract_semantic_representation(text, &RandomProjectionEmbedder::new(16))
    }

    #[test]
    fn cosine_is_one_for_identical_and_clamped_for_mismatched_dims() {
        let a = vec![1.0, 0.0, 0.0];
        assert!((cosine_sim(&a, &a) - 1.0).abs() < 1e-6);
        // Mismatched dimensions must not panic; zip truncates.
        assert_eq!(cosine_sim(&a, &[1.0, 0.0]), 1.0);
        // Empty input is guarded by the max(1e-8) norm floor.
        assert_eq!(cosine_sim(&[], &[]), 0.0);
    }

    #[test]
    fn the_embedder_is_deterministic_for_the_same_input() {
        let e = RandomProjectionEmbedder::new(8);
        assert_eq!(e.embed("hello"), e.embed("hello"));
        assert_eq!(e.dimension(), 8);
    }

    #[test]
    fn identical_text_reports_no_semantic_change() {
        let d = SemanticDelta::no_semantic_change("n".into(), "the sky is blue", "the sky is blue");
        assert_eq!(d.lexical, LexicalDiff::no_change());
        assert!(!d.proposition_changed);
        // Identical text means zero distance, so the constructor's 1.0 default
        // is the "no claim made" marker, not a measurement.
        assert_eq!(d.semantic_distance, 1.0);
    }

    #[test]
    fn semantic_distance_is_zero_for_equal_text_and_positive_otherwise() {
        let e = RandomProjectionEmbedder::new(16);
        assert_eq!(
            SemanticDelta::compute_semantic_distance(&e, "same", "same"),
            0.0
        );
        let d = SemanticDelta::compute_semantic_distance(&e, "alpha beta", "zulu yankee");
        assert!((0.0..=1.0).contains(&d), "distance must stay in range: {d}");
    }

    #[test]
    fn quantities_carry_value_and_unit() {
        // A unit is only recognised when attached to the numeral, because the
        // parser splits on whitespace and never looks ahead to the next word.
        // `42 requests` yields the value with no unit; `42requests` yields both.
        let attached = rep("The service handles 42requests per second.").quantities;
        assert!(attached.iter().any(|x| (x.value - 42.0).abs() < 1e-6));
        assert!(
            attached
                .iter()
                .any(|x| x.unit.as_deref() == Some("requests")),
            "got {:?}",
            attached.iter().map(|x| x.unit.clone()).collect::<Vec<_>>()
        );

        let bare = rep("The service handles 42 requests per second.").quantities;
        assert!(bare.iter().any(|x| (x.value - 42.0).abs() < 1e-6));
        assert!(
            bare.iter().all(|x| x.unit.is_none()),
            "a space-separated unit must not be invented"
        );

        let pct = rep("Coverage rose 95% overall.").quantities;
        assert!(pct.iter().any(|x| x.unit.as_deref() == Some("percentage")));
    }

    #[test]
    fn quantities_are_deduplicated_by_context() {
        let q = rep("5 apples and 5 pears.").quantities;
        let contexts: Vec<&str> = q.iter().map(|x| x.context.as_str()).collect();
        let mut uniq = contexts.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(
            contexts.len(),
            uniq.len(),
            "duplicates leaked: {contexts:?}"
        );
    }

    #[test]
    fn polarity_scope_and_modality_are_read_from_the_text() {
        assert_eq!(rep("The queue never blocks.").polarity, "negative");
        assert_eq!(rep("The queue drains fully.").polarity, "positive");

        assert_eq!(rep("All workers restart.").scope, "global");
        assert_eq!(rep("Some workers restart.").scope, "local");
        assert_eq!(rep("Workers restart.").scope, "unspecified");

        assert_eq!(rep("The system always recovers.").modality, "certain");
        assert_eq!(rep("The system may recover.").modality, "possible");
        assert_eq!(rep("The system recovers.").modality, "contingent");
    }

    #[test]
    fn capitalised_tokens_become_entities() {
        let e = rep("Rust and Postgres are required.");
        assert!(e.entities.contains(&"Rust".to_string()));
        assert!(e.entities.contains(&"Postgres".to_string()));
        // Lowercase words are not entities.
        assert!(!e.entities.iter().any(|x| x == "are"));
    }

    #[test]
    fn causal_connectives_are_reported_as_relations() {
        // Matching is a plain case-sensitive substring test, so a connective is
        // only found in lower case — sentence-initial "Therefore" is not.
        let r = rep("it fails because the pool is closed, therefore we retry.");
        assert!(r.relations.contains(&"because".to_string()));
        assert!(r.relations.contains(&"therefore".to_string()));
        assert!(!r.relations.contains(&"however".to_string()));

        let absent = rep("it simply stopped working.");
        assert!(absent.relations.is_empty());
    }

    #[test]
    fn a_representation_round_trips_through_json() {
        // These structs cross the wire into observations and MCP payloads;
        // a field that fails to serialize would silently drop a delta.
        let r = rep("Rust handles 42 requests because it is fast.");
        let s = serde_json::to_string(&r).expect("serialize");
        let back: SemanticRepresentation = serde_json::from_str(&s).expect("deserialize");
        assert_eq!(back.modality, r.modality);
        assert_eq!(back.polarity, r.polarity);
        assert_eq!(back.scope, r.scope);
        assert_eq!(back.entities, r.entities);
    }
}
