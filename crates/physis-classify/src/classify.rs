//! Turn text into a cell, or say why it cannot.
//!
//! The mechanism is deliberately boring: embed the text, cosine against every
//! entry's haystack, take the best entry, and report the cell its domain and
//! mapped mode name. What makes it a classifier rather than a lookup with a
//! score is the three ways it declines:
//!
//! | condition | answer |
//! |---|---|
//! | the embedder is not semantic (random projection) | [`Outcome::Degraded`] |
//! | the text is empty | [`Outcome::Unknown`] |
//! | the best score is below [`FLOOR`] | [`Outcome::Unknown`] |
//!
//! The first one is the important one in this deployment: `physis-projection`
//! falls back to a random-projection embedder when no model is reachable, and a
//! random projection has no notion of meaning. Reporting "unknown" is true;
//! reporting the argmax cell would be a confident number with nothing behind it.

use physis_projection::embed::{cosine, Embed};

use crate::{Cell, Corpus};

/// Minimum cosine for a cell to be claimed. Chosen, not derived: with a
/// semantic embedder, unrelated business text sits well under 0.35 and a
/// matched domain's own hints sit well above it. It is one constant so it can
/// be moved in one place when someone measures a better one.
pub const FLOOR: f32 = 0.35;

/// One scored entry, for the ranked list a caller shows when it wants to know
/// why a cell won.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Scored {
    pub name: String,
    pub domain: String,
    pub mode: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    /// A cell was claimed, with the score that justified it.
    Classified {
        cell: Cell,
        score: f32,
        /// Best entries, descending. Bounded by the caller's `max`.
        entries: Vec<Scored>,
    },
    /// The text could not be placed: too weak, or nothing to place.
    Unknown { reason: String },
    /// The embedder in use cannot measure meaning, so no score is offered.
    Degraded { reason: String },
}

impl Outcome {
    pub fn cell(&self) -> Option<&Cell> {
        match self {
            Outcome::Classified { cell, .. } => Some(cell),
            _ => None,
        }
    }
}

/// Embed every entry once. `prepare` is separate from `classify` because the
/// corpus is 968 entries and the text is one line: paying 968 embeddings per
/// request would make the route unusable, and caching them inside `classify`
/// would hide a cost that belongs to the caller's lifetime.
pub struct Prepared {
    vectors: Vec<Vec<f32>>,
    dim: usize,
}

impl Prepared {
    pub fn new(corpus: &Corpus, embedder: &dyn Embed) -> Self {
        let texts: Vec<String> = (0..corpus.entries.len())
            .map(|i| corpus.haystack(i))
            .collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let vectors = embedder.embed_batch(&refs);
        let dim = embedder.dimension();
        Self { vectors, dim }
    }

    /// The vector prepared for corpus entry `i`. Exposed so the recursive pass
    /// in [`crate::refine`] reuses the same embeddings instead of re-paying for
    /// them on every pass.
    pub fn vector(&self, i: usize) -> &[f32] {
        &self.vectors[i]
    }

    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// Classify one text against the prepared corpus. `max` bounds the ranked
    /// list; it does not change which cell wins.
    pub fn classify(
        &self,
        corpus: &Corpus,
        embedder: &dyn Embed,
        semantic: bool,
        text: &str,
        max: usize,
    ) -> Outcome {
        if !semantic {
            return Outcome::Degraded {
                reason: "the embedder in use is not semantic (random projection): it cannot \
                         measure similarity, so no cell is claimed"
                    .into(),
            };
        }
        if text.trim().is_empty() {
            return Outcome::Unknown {
                reason: "empty text".into(),
            };
        }
        if self.dim != embedder.dimension() {
            return Outcome::Degraded {
                reason: format!(
                    "embedder dimension {} does not match the prepared corpus ({})",
                    embedder.dimension(),
                    self.dim
                ),
            };
        }

        let q = embedder.embed(text);
        let mut scored: Vec<(usize, f32)> = self
            .vectors
            .iter()
            .enumerate()
            .map(|(i, v)| (i, cosine(&q, v)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let best = scored.first().map(|(i, s)| (i, *s));
        let Some((best_i, best_score)) = best else {
            return Outcome::Unknown {
                reason: "the corpus is empty".into(),
            };
        };
        if best_score < FLOOR {
            return Outcome::Unknown {
                reason: format!("best score {best_score:.3} is under the floor {FLOOR:.2}"),
            };
        }

        let entry = &corpus.entries[*best_i];
        let entries = scored
            .iter()
            .take(max.max(1))
            .map(|(i, s)| {
                let e = &corpus.entries[*i];
                Scored {
                    name: e.name.clone(),
                    domain: e.domain.clone(),
                    mode: e.mode.clone(),
                    score: *s,
                }
            })
            .collect();

        Outcome::Classified {
            cell: Cell {
                domain: entry.domain.clone(),
                mode: entry.mode.clone(),
            },
            score: best_score,
            entries,
        }
    }
}

/// One-shot convenience: prepare and classify. Fine for a CLI or a test; a
/// server holds the [`Prepared`] for the life of the process.
pub fn classify(
    corpus: &Corpus,
    embedder: &dyn Embed,
    semantic: bool,
    text: &str,
    max: usize,
) -> Outcome {
    // A degraded embedder is decided before paying for 968 embeddings.
    if !semantic {
        return Outcome::Degraded {
            reason: "the embedder in use is not semantic (random projection): it cannot measure \
                     similarity, so no cell is claimed"
                .into(),
        };
    }
    Prepared::new(corpus, embedder).classify(corpus, embedder, semantic, text, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_projection::embed::RandomProjectionEmbedder;

    /// A deterministic "semantic" stand-in: it places a text by keyword, so the
    /// tests can assert a cell without downloading a model. It is only valid
    /// where the test says `semantic: true`, and that flag is the caller's
    /// claim, not the embedder's.
    struct KeywordEmbedder {
        words: Vec<&'static str>,
    }

    impl Embed for KeywordEmbedder {
        fn embed(&self, text: &str) -> Vec<f32> {
            let lower = text.to_lowercase();
            self.words
                .iter()
                .map(|w| if lower.contains(w) { 1.0 } else { 0.0 })
                .collect()
        }
        fn dimension(&self) -> usize {
            self.words.len()
        }
    }

    fn corpus() -> Corpus {
        Corpus::from_documents(&[
            r#"{"domains":[
                {"name":"Strength Training","domain":"HEAL","mode":"REST","hints":["lifting","workout","gym"]},
                {"name":"Task Management","domain":"FABRICATE","mode":"CREATE","hints":["todo","backlog","kanban"]}
            ]}"#,
        ])
        .expect("parses")
    }

    fn keywords() -> KeywordEmbedder {
        KeywordEmbedder {
            words: vec!["lifting", "workout", "gym", "todo", "backlog", "kanban"],
        }
    }

    #[test]
    fn a_matching_text_lands_in_its_cell() {
        let c = corpus();
        let e = keywords();
        let out = classify(&c, &e, true, "my backlog is a mess", 3);
        let cell = out.cell().expect("classified");
        assert_eq!(cell.domain, "FABRICATE");
        assert_eq!(cell.mode, "CREATE");
    }

    #[test]
    fn a_degraded_embedder_claims_no_cell() {
        let c = corpus();
        let e = RandomProjectionEmbedder::new(8);
        let out = classify(&c, &e, false, "my backlog is a mess", 3);
        match out {
            Outcome::Degraded { reason } => assert!(reason.contains("random projection")),
            other => panic!("expected Degraded, got {other:?}"),
        }
    }

    #[test]
    fn weak_match_and_empty_text_are_unknown_not_least_bad() {
        let c = corpus();
        let e = keywords();
        match classify(&c, &e, true, "the weather in Zurich", 3) {
            Outcome::Unknown { reason } => assert!(reason.contains("under the floor"), "{reason}"),
            other => panic!("expected Unknown, got {other:?}"),
        }
        match classify(&c, &e, true, "   ", 3) {
            Outcome::Unknown { reason } => assert!(reason.contains("empty")),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn the_ranked_list_is_bounded_and_the_cell_is_not() {
        let c = corpus();
        let e = keywords();
        match classify(&c, &e, true, "workout and backlog", 1) {
            Outcome::Classified { entries, .. } => assert_eq!(entries.len(), 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_shipped_corpus_is_classifiable_with_a_semantic_embedder() {
        // The real corpus, a keyboard embedder over the words in a real entry's
        // hints: it proves the wiring on 968 entries, not the model.
        let c = crate::corpus::embedded();
        let words: Vec<&'static str> = vec!["kanban", "backlog", "pomodoro", "invoice"];
        let e = KeywordEmbedder { words };
        let out = classify(c, &e, true, "kanban board with a backlog", 5);
        assert!(out.cell().is_some(), "{out:?}");
    }
}
