//! Heuristic token counter + fixed-budget section packer.
//!
//! Salvage provenance: `physis-core@3a7321a src/rag.rs` (`count_tokens`,
//! `HeuristicTokenizer`, greedy pack to `token_budget`). Dependency-free
//! subword-ish estimate: whitespace words, long words spill, punctuation
//! costs one. Mirrors BPE over-tokenization well enough for budgeting.
//!
//! NAMING LAW: [`count_tokens`] is a **heuristic**. Any result derived from
//! it must be labelled `heuristic_tokens` or "heuristic estimate", never
//! "tokens". [`RepresentationCost`] carries the real-tokenizer counts
//! separately, and an empty map means "no tokenizer was available here" —
//! it must never be read as agreement with the heuristic.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Estimate token count (minimum 1). Heuristic — see module docs.
pub fn count_tokens(text: &str) -> usize {
    let mut n = 0usize;
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                n += tokenize_word(&word);
                word.clear();
            }
        } else if c.is_alphanumeric() {
            word.push(c);
        } else {
            if !word.is_empty() {
                n += tokenize_word(&word);
                word.clear();
            }
            n += 1;
        }
    }
    if !word.is_empty() {
        n += tokenize_word(&word);
    }
    n.max(1)
}

fn tokenize_word(w: &str) -> usize {
    1 + (w.chars().count().saturating_sub(6)) / 4
}

/// Multi-unit representation cost. One sample of a representation text,
/// measured in every unit Physis can actually produce.
///
/// `heuristic_tokens` comes from [`count_tokens`] and is always available.
/// `tokenizer_counts` is filled only by callers that have a real tokenizer
/// locally (e.g. the `experiments/emendation` Python harness re-tokenizing
/// the exact strings this struct was measured on). `unavailable_tokenizers`
/// records what was attempted and missing, so an empty map cannot be
/// misread as "everything agreed with the heuristic".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepresentationCost {
    pub bytes: usize,
    pub chars: usize,
    pub heuristic_tokens: usize,
    pub tokenizer_counts: BTreeMap<String, usize>,
    pub unavailable_tokenizers: Vec<String>,
}

impl RepresentationCost {
    /// Measure the units that never need an external tool. Tokenizer counts
    /// stay empty; only a harness with the tokenizer may fill them.
    pub fn measure(text: &str) -> Self {
        Self {
            bytes: text.len(),
            chars: text.chars().count(),
            heuristic_tokens: count_tokens(text),
            tokenizer_counts: BTreeMap::new(),
            unavailable_tokenizers: Vec::new(),
        }
    }

    /// Attach a real tokenizer count. The caller is responsible for having
    /// actually run that tokenizer on the same text.
    pub fn with_tokenizer_count(mut self, id: impl Into<String>, count: usize) -> Self {
        self.tokenizer_counts.insert(id.into(), count);
        self
    }

    /// Record a tokenizer that was attempted and could not be loaded.
    pub fn with_unavailable(mut self, id: impl Into<String>) -> Self {
        self.unavailable_tokenizers.push(id.into());
        self
    }

    /// Ratio of one representation's cost to another's, in a chosen unit.
    /// Returns `None` when the denominator is zero or the unit is absent, so
    /// a missing tokenizer can never render as an infinite ratio.
    pub fn ratio(&self, other: &Self, unit: &str) -> Option<f64> {
        let (a, b) = (self.unit(unit)?, other.unit(unit)?);
        if b == 0 {
            return None;
        }
        Some(a as f64 / b as f64)
    }

    fn unit(&self, unit: &str) -> Option<usize> {
        match unit {
            "bytes" => Some(self.bytes),
            "chars" => Some(self.chars),
            "heuristic_tokens" => Some(self.heuristic_tokens),
            other => self.tokenizer_counts.get(other).copied(),
        }
    }
}

/// Greedily pack `(title, body)` sections into `budget` tokens. Always keeps
/// the first section (the answer header); drops or truncates the rest and
/// says so via the returned `truncated` flag.
pub fn pack_sections(
    sections: &[(String, String)],
    budget: usize,
) -> (Vec<(String, String)>, bool) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;
    for (i, (title, body)) in sections.iter().enumerate() {
        let cost = count_tokens(title) + count_tokens(body) + 2;
        if i == 0 || used + cost <= budget {
            used += cost;
            kept.push((title.clone(), body.clone()));
        } else {
            truncated = true;
        }
    }
    (kept, truncated)
}
