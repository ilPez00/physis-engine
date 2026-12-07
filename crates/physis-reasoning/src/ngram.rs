//! The corpus's own language model: a word n-gram table, no weights, no network.
//!
//! Built from text already on hand, it answers one question: *how ordinary is
//! this span for this corpus?* That is a fluency floor, used to prefer a
//! sentence the corpus could have written over fragment noise, and it is also
//! the honest claim — when no model is reachable, this is what scored the
//! candidate, and the number is explainable because it counts words.
//!
//! It is not a correctness check. A fluent falsehood scores high here; that is
//! what [`crate::grounding`] is for.

use std::collections::HashMap;

use crate::grounding::tokens;

/// The unobserved floor. A span with no evidence is scored here, once — not
/// penalised repeatedly, and not silently treated as fine.
pub const FLOOR: f32 = -6.0;

/// Word-level unigram/bigram/trigram counts over a corpus.
#[derive(Debug, Clone, Default)]
pub struct NgramTable {
    uni: HashMap<String, u32>,
    bi: HashMap<(String, String), u32>,
    tri: HashMap<(String, String, String), u32>,
    total_words: u64,
}

impl NgramTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one document into the tables.
    pub fn push(&mut self, text: &str) {
        let toks = tokens(text);
        for (i, t) in toks.iter().enumerate() {
            *self.uni.entry(t.clone()).or_insert(0) += 1;
            self.total_words += 1;
            if i + 1 < toks.len() {
                *self.bi.entry((t.clone(), toks[i + 1].clone())).or_insert(0) += 1;
            }
            if i + 2 < toks.len() {
                *self
                    .tri
                    .entry((t.clone(), toks[i + 1].clone(), toks[i + 2].clone()))
                    .or_insert(0) += 1;
            }
        }
    }

    /// Mean trigram log-probability under the corpus, add-one smoothed. Higher
    /// means more ordinary for this corpus.
    pub fn mean_logprob(&self, text: &str) -> f32 {
        let toks = tokens(text);
        if toks.len() < 3 || self.total_words == 0 {
            return FLOOR;
        }
        let vocab = self.uni.len() as f32;
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for w in toks.windows(3) {
            let c_tri = *self
                .tri
                .get(&(w[0].clone(), w[1].clone(), w[2].clone()))
                .unwrap_or(&0) as f32;
            let c_bi = *self.bi.get(&(w[0].clone(), w[1].clone())).unwrap_or(&0) as f32;
            sum += ((c_tri + 1.0) / (c_bi + vocab)).ln();
            n += 1;
        }
        if n == 0 {
            FLOOR
        } else {
            sum / n as f32
        }
    }

    /// Distinct n-grams held — the "this is all it knows" number.
    pub fn size(&self) -> usize {
        self.uni.len() + self.bi.len() + self.tri.len()
    }

    pub fn words(&self) -> u64 {
        self.total_words
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORPUS: &str = "the supplier invoiced the plant for goods. the supplier \
                          invoiced the plant again. goods arrived at the plant.";

    #[test]
    fn a_span_the_corpus_actually_contains_scores_above_the_floor() {
        let mut t = NgramTable::new();
        t.push(CORPUS);
        let seen = t.mean_logprob("the supplier invoiced the plant");
        let unseen = t.mean_logprob("zurich merger approved by board");
        assert!(seen > FLOOR, "{seen}");
        assert!(seen > unseen, "seen {seen} should beat unseen {unseen}");
    }

    #[test]
    fn an_empty_table_says_nothing_rather_than_scoring() {
        let t = NgramTable::new();
        assert_eq!(t.mean_logprob("the supplier invoiced"), FLOOR);
        assert_eq!(t.size(), 0);
        assert_eq!(t.words(), 0);
    }

    #[test]
    fn counts_are_case_and_punctuation_folded() {
        let mut a = NgramTable::new();
        a.push("Acme SpA, invoiced!");
        let mut b = NgramTable::new();
        b.push("acme spa invoiced");
        assert_eq!(a.words(), b.words());
        assert_eq!(a.size(), b.size());
    }
}
