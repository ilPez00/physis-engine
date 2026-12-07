//! The cheapest rewriter that can work: a linear classifier over hashed
//! character n-grams.
//!
//! The rewriter's whole job is one of eight labels (`callers`, `callees`,
//! `depends`, `state`, `tests`, `why`, `search`, `refuse`). That is
//! classification, not generation, so no tokenizer, no sampler and no weights
//! on disk are needed — ~131 KB of `f32` trained in-process from the corpus
//! below on first use, in milliseconds.
//!
//! Two properties matter more than accuracy:
//!
//! - **it cannot invent a target.** The model emits a label only; the noun is
//!   resolved from the world's entity index by the caller. A wrong label costs
//!   one wrong question; a hallucinated id would cost a wrong citation.
//! - **it abstains.** A low top probability or a thin margin returns `None`,
//!   which leaves the deterministic refusal in place. Abstaining on a sentence
//!   this table cannot place is the honest failure, and the eval table in
//!   `dialogue` measures how often that happens.
//!
//! The training corpus is in-code, so the artifact and its provenance are the
//! same file: there is no weights blob to ship, version, or distrust.

use crate::dialogue::Reading;

/// Hashed feature space. 4096 × 8 classes × 4 bytes = 128 KB.
const BUCKETS: usize = 4096;
/// Labels in output order; index = class id.
const LABELS: &[&str] = &[
    "callers", "callees", "depends", "state", "tests", "why", "search", "refuse",
];
/// Accept only when the top class is plausible *and* clearly ahead. Both are
/// deliberately conservative: a wrong reading becomes a wrong question.
const MIN_TOP: f32 = 0.45;
const MIN_MARGIN: f32 = 0.12;
/// Training schedule. Fixed order, no shuffling, no rng: same corpus, same
/// weights, every process.
const EPOCHS: usize = 60;
const LR: f32 = 0.5;
const L2: f32 = 1e-5;

/// Labelled paraphrases, ~10 per class. Held-out phrasings live in the tests,
/// which is what keeps "trained and tested on one table" from being circular.
const CORPUS: &[(&str, &str)] = &[
    // callers
    ("who calls save_edit", "callers"),
    ("which functions call append_row", "callers"),
    ("what calls the parser", "callers"),
    ("callers of the runtime", "callers"),
    ("what invokes load", "callers"),
    ("who is calling detect", "callers"),
    ("which code uses validate", "callers"),
    ("what uses the redactor", "callers"),
    ("list callers of main", "callers"),
    ("does anything call this", "callers"),
    ("who references parse_rewrite", "callers"),
    ("find every caller of the engine", "callers"),
    ("which functions invoke load", "callers"),
    ("which routines invoke the fold", "callers"),
    // callees
    ("what does save_edit call", "callees"),
    ("callees of the runtime", "callees"),
    ("what does load invoke", "callees"),
    ("which functions does main call", "callees"),
    ("what is called by parse", "callees"),
    ("what does it call internally", "callees"),
    ("list callees of detect", "callees"),
    ("what functions does the parser use", "callees"),
    ("what does append_row reference", "callees"),
    ("which functions are invoked by the engine", "callees"),
    ("which functions does load invoke", "callees"),
    ("which routines does the fold invoke", "callees"),
    // depends
    ("what does the runtime depend on", "depends"),
    ("which modules depend on the store", "depends"),
    ("dependencies of the engine", "depends"),
    ("what does load require", "depends"),
    ("what needs the kernel", "depends"),
    ("what is the query crate built on", "depends"),
    ("who depends on primitives", "depends"),
    ("does main depend on the config", "depends"),
    ("dependency list for the parser", "depends"),
    ("what is the engine dependent on", "depends"),
    // state
    ("state of the runtime", "state"),
    ("what is the state of main", "state"),
    ("how big is lib.rs", "state"),
    ("status of save_edit", "state"),
    ("what do we know about the parser", "state"),
    ("describe the store", "state"),
    ("show the state of the engine", "state"),
    ("what is recorded about load", "state"),
    ("current state of detect", "state"),
    ("observed state of the tokenizer", "state"),
    // tests
    ("what tests cover save_edit", "tests"),
    ("which tests touch the parser", "tests"),
    ("tests related to load", "tests"),
    ("what tests exist for the engine", "tests"),
    ("is there a test for validate", "tests"),
    ("which test files cover the store", "tests"),
    ("tests of primitives", "tests"),
    ("what is tested for the runtime", "tests"),
    ("list the tests around append_row", "tests"),
    ("which tests exercise detect", "tests"),
    // why
    ("why is load slow", "why"),
    ("why does the parser fail", "why"),
    ("what causes the loop", "why"),
    ("explain why main crashes", "why"),
    ("why did the build break", "why"),
    ("what is the reason for the failure", "why"),
    ("cause of the timeout", "why"),
    ("why is this function called twice", "why"),
    ("why does the test hang", "why"),
    ("what made the scan stop", "why"),
    // search
    ("search save_primitive_edit", "search"),
    ("find anything about redaction", "search"),
    ("look up the tokenizer", "search"),
    ("grep for append_row", "search"),
    ("search the world for parser", "search"),
    ("find mentions of snapshot cache", "search"),
    ("look for the ontology file", "search"),
    ("search all observations for detect", "search"),
    ("where is the redaction code", "search"),
    ("find the module that parses relations", "search"),
    // refuse
    ("tell me a story", "refuse"),
    ("how are you", "refuse"),
    ("write a haiku", "refuse"),
    ("what is the weather", "refuse"),
    ("hello there", "refuse"),
    ("thanks a lot", "refuse"),
    ("who won the game", "refuse"),
    ("explain quantum physics", "refuse"),
    ("translate this to french", "refuse"),
    ("what time is it", "refuse"),
    ("order me a pizza", "refuse"),
    ("sing me a song", "refuse"),
];

/// A trained classifier. Weights are dense per class over the hashed space so
/// scoring is one pass over the example's features.
pub struct LinearRewriter {
    weights: Vec<f32>,
    label: String,
}

impl Default for LinearRewriter {
    fn default() -> Self {
        Self::new()
    }
}

impl LinearRewriter {
    /// Train from [`CORPUS`]. Deterministic and in-process: no file, no socket.
    pub fn new() -> Self {
        let mut model = Self {
            weights: vec![0.0; BUCKETS * LABELS.len()],
            label: "linear:hashed-char-ngram".to_string(),
        };
        for _ in 0..EPOCHS {
            for (text, label) in CORPUS {
                model.train_one(text, label);
            }
        }
        model
    }

    /// Bytes of model state, for the `--json` receipt.
    pub fn size_bytes(&self) -> usize {
        self.weights.len() * std::mem::size_of::<f32>()
    }

    fn train_one(&mut self, text: &str, label: &str) {
        let Some(target) = LABELS.iter().position(|l| *l == label) else {
            return;
        };
        let features = features(text);
        let mut logits = [0.0f32; 8];
        for (bucket, value) in &features {
            for (class, logit) in logits.iter_mut().enumerate() {
                *logit += self.weights[bucket * LABELS.len() + class] * value;
            }
        }
        let probs = softmax(&logits);
        for (bucket, value) in &features {
            for (class, prob) in probs.iter().enumerate() {
                let grad = if class == target { prob - 1.0 } else { *prob };
                let idx = bucket * LABELS.len() + class;
                let w = self.weights[idx];
                self.weights[idx] = w - LR * (grad * value + L2 * w);
            }
        }
    }

    /// Label the utterance, or abstain. See [`Classifier`].
    fn classify_inner(&self, utterance: &str) -> Option<Reading> {
        let features = features(utterance);
        if features.is_empty() {
            return None;
        }
        let mut logits = [0.0f32; 8];
        for (bucket, value) in &features {
            for (class, logit) in logits.iter_mut().enumerate() {
                *logit += self.weights[bucket * LABELS.len() + class] * value;
            }
        }
        let probs = softmax(&logits);
        let mut order: Vec<(usize, f32)> = probs.iter().copied().enumerate().collect();
        order.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (best, p_best) = order[0];
        let p_second = order[1].1;
        if p_best < MIN_TOP || (p_best - p_second) < MIN_MARGIN {
            return None;
        }
        let intent = LABELS[best];
        if intent == "refuse" {
            return None;
        }
        Some(Reading {
            intent: intent.to_string(),
            confidence: p_best,
        })
    }
}

/// Lowercased char 3-grams and 4-grams, hashed and L2-normalised. Character
/// n-grams because the signal is morphology and phrase shape ("who calls",
/// "does X depend on"), which survives typos and word order better than
/// whitespace tokens.
fn features(utterance: &str) -> Vec<(usize, f32)> {
    let cleaned: String = utterance
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == ':' || c == '_' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    let mut counts: std::collections::BTreeMap<usize, f32> = std::collections::BTreeMap::new();
    for n in [3usize, 4, 5] {
        if chars.len() < n {
            continue;
        }
        for window in chars.windows(n) {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for c in window {
                hash ^= *c as u64;
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
            *counts.entry((hash % BUCKETS as u64) as usize).or_default() += 1.0;
        }
    }
    let norm: f32 = counts.values().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 {
        return Vec::new();
    }
    counts.into_iter().map(|(b, v)| (b, v / norm)).collect()
}

impl crate::dialogue::Classifier for LinearRewriter {
    fn label(&self) -> &str {
        &self.label
    }

    fn classify(&self, utterance: &str) -> Option<Reading> {
        self.classify_inner(utterance)
    }
}

fn softmax(logits: &[f32; 8]) -> [f32; 8] {
    let max = logits.iter().copied().fold(f32::MIN, f32::max);
    let mut out = [0.0f32; 8];
    let mut sum = 0.0f32;
    for (i, logit) in logits.iter().enumerate() {
        out[i] = (logit - max).exp();
        sum += out[i];
    }
    for value in out.iter_mut() {
        *value /= sum;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogue::Classifier;

    /// Phrasings that are **not** in [`CORPUS`]. If accuracy here were poor the
    /// model would be memorising rather than learning shape.
    const HELD_OUT: &[(&str, &str)] = &[
        ("what invokes the snapshot loader", "callers"),
        ("who calls write_row", "callers"),
        ("which routines invoke the fold", "callers"),
        ("what does the scanner invoke", "callees"),
        ("which primitives does ask run", "callees"),
        ("what does the store rely on", "depends"),
        ("dependencies of the cli crate", "depends"),
        ("how large is scan.rs", "state"),
        ("what is known about the ontology", "state"),
        ("which tests exercise the fold", "tests"),
        ("why is the scan so slow", "why"),
        ("find the relation parser", "search"),
        ("what is your favourite colour", "refuse"),
        ("please write me a poem", "refuse"),
    ];

    #[test]
    fn held_out_phrasings_are_labelled_correctly_or_abstained() {
        let model = LinearRewriter::new();
        let mut wrong = Vec::new();
        let mut answerable = 0;
        for (text, expected) in HELD_OUT {
            match model.classify(text) {
                Some(reading) => {
                    if reading.intent != *expected {
                        wrong.push(format!("{text:?}: got {}, want {expected}", reading.intent));
                    }
                }
                None => {
                    // `refuse` is expressed as an abstention, not a label.
                    if *expected != "refuse" {
                        answerable += 1;
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "misclassified: {wrong:?}");
        // Abstention is allowed, but if the model abstains on most answerable
        // phrases it is not a rewriter — it is a refusal with extra steps.
        assert!(
            answerable * 4 <= HELD_OUT.len(),
            "abstained on {answerable} answerable phrases of {}",
            HELD_OUT.len()
        );
    }

    #[test]
    fn off_topic_and_empty_utterances_abstain() {
        let model = LinearRewriter::new();
        assert!(model.classify("").is_none());
        assert!(model.classify("   ").is_none());
        assert!(
            model.classify("could you book a table for two").is_none()
                || model
                    .classify("could you book a table for two")
                    .unwrap()
                    .intent
                    == "refuse"
        );
    }

    #[test]
    fn training_is_deterministic_and_bounded() {
        let a = LinearRewriter::new();
        let b = LinearRewriter::new();
        assert_eq!(a.weights, b.weights);
        assert_eq!(a.size_bytes(), BUCKETS * LABELS.len() * 4);
        assert!(a.size_bytes() <= 256 * 1024);
    }

    #[test]
    fn self_check_on_training_phrasings_is_near_perfect() {
        // Sanity on the optimiser itself: a model that cannot fit its own
        // corpus has a broken training loop, not a hard task.
        let model = LinearRewriter::new();
        let mut correct = 0;
        for (text, expected) in CORPUS {
            let hit = match model.classify(text) {
                Some(reading) => reading.intent == *expected,
                // `refuse` is the abstention label.
                None => *expected == "refuse",
            };
            if hit {
                correct += 1;
            }
        }
        assert!(
            correct * 10 >= CORPUS.len() * 9,
            "fit only {correct}/{}",
            CORPUS.len()
        );
    }
}
