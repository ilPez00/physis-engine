//! Dependency-aware caching of the *retrieval* step.
//!
//! Reused machinery: [`physis_search::SemanticCache`] (similarity-threshold
//! lookup + dependency invalidation) and [`physis_projection::HashEmbed`]
//! (offline lexical embedder, labelled `hash` / `semantic: false` — no model
//! is pretended).
//!
//! What is cached, and what deliberately is not:
//! - **cached**: `normalized question → primitive ids` (the retrieval step),
//!   with one dependency per returned primitive carrying its content hash plus
//!   one dependency on the whole-corpus fingerprint.
//! - **not cached**: composed answers. Composition is pure string assembly
//!   over primitive payloads, and caching big generated answers is exactly the
//!   thing the design forbids.
//! - **not needed**: a primitive payload store. `Primitive::content_hash()`
//!   makes identical content identical bytes, so "unchanged primitive" is
//!   decided by hash comparison rather than by regenerating anything.
//!
//! `world_fingerprint` is a constant here: the interview world *is* the corpus,
//! and the corpus is already a declared dependency. Passing the corpus hash as
//! the world fingerprint would collapse the informative `Invalidated` case
//! into a plain miss.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use physis_projection::{Embed, HashEmbed};
use physis_search::{CachedComputation, Fingerprint, Lookup, SemanticCache};
use serde::{Deserialize, Serialize};

use crate::corpus::Corpus;

/// Constant world fingerprint for interview cache entries (see module docs).
const STATIC_WORLD: &str = "interview-world";
/// Similarity threshold for a hit. High on purpose: normalization already
/// collapses trivial wording differences, so only near-identical questions
/// should reuse an entry.
pub const DEFAULT_THRESHOLD: f32 = 0.92;
/// Override the cache directory (tests, per-checkout caches).
pub const CACHE_DIR_ENV: &str = "PHYSIS_INTERVIEW_CACHE_DIR";
/// Embedding dimension for the lexical embedder.
const EMBED_DIM: usize = 256;

/// The retrieval result that gets memoized: primitive ids plus the content
/// hash each id had when the entry was written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalMemo {
    pub ids: Vec<String>,
    pub primitive_hashes: BTreeMap<String, String>,
}

/// Lookup outcome. Mirrors [`Lookup`] but carries the memo, not a raw string.
#[derive(Debug, Clone, PartialEq)]
pub enum CacheOutcome {
    /// Similar question, every dependency unchanged.
    Hit {
        memo: RetrievalMemo,
        similarity: f32,
    },
    /// Similar question, but the corpus moved underneath it.
    Invalidated {
        changed: Vec<String>,
        similarity: f32,
    },
    /// Nothing similar on file.
    Miss,
}

impl CacheOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            CacheOutcome::Hit { .. } => "hit",
            CacheOutcome::Invalidated { .. } => "invalidated",
            CacheOutcome::Miss => "miss",
        }
    }
    pub fn memo(&self) -> Option<&RetrievalMemo> {
        match self {
            CacheOutcome::Hit { memo, .. } => Some(memo),
            _ => None,
        }
    }
}

/// On-disk, dependency-validated retrieval memo.
pub struct InterviewCache {
    cache: SemanticCache,
    embed: HashEmbed,
}

impl InterviewCache {
    /// Open (or create on first write) the cache under `dir`.
    pub fn open(dir: &Path) -> Self {
        Self {
            cache: SemanticCache::new(dir, DEFAULT_THRESHOLD),
            embed: HashEmbed { dim: EMBED_DIM },
        }
    }

    /// Open the cache for a tree root, honouring [`CACHE_DIR_ENV`].
    pub fn open_for_tree(root: &Path) -> Self {
        Self::open(&cache_dir(root))
    }

    fn deps(&self, corpus: &Corpus) -> Vec<Fingerprint> {
        // One dependency: the corpus content address. `SemanticCache` requires
        // the lookup to present the same dependency set that was stored, so the
        // dependency must be derivable *before* the answer is known. The
        // per-primitive hashes live in the memo payload instead (see
        // `memo_fresh`), which keeps unchanged primitives provably unchanged
        // without making them a lookup precondition.
        vec![Fingerprint::new("corpus", corpus.fingerprint())]
    }

    /// Look up a normalized question. An entry whose dependency drifted is
    /// *invalidated*, never served.
    pub fn lookup(&self, corpus: &Corpus, normalized_q: &str) -> CacheOutcome {
        let deps = self.deps(corpus);
        match self.cache.lookup(
            normalized_q,
            &self.embed.embed(normalized_q),
            &deps,
            STATIC_WORLD,
            "hash",
            false,
        ) {
            Lookup::Hit { entry, similarity } => match parse_memo(&entry.result) {
                Some(memo) => CacheOutcome::Hit { memo, similarity },
                None => CacheOutcome::Miss,
            },
            Lookup::Invalidated {
                changed,
                similarity,
                ..
            } => CacheOutcome::Invalidated {
                changed,
                similarity,
            },
            Lookup::Miss => CacheOutcome::Miss,
        }
    }

    /// Write a retrieval memo for a normalized question.
    pub fn store(&self, corpus: &Corpus, normalized_q: &str, memo: &RetrievalMemo) -> Result<()> {
        let deps = self.deps(corpus);
        let entry = CachedComputation {
            id: CachedComputation::id_of(normalized_q, &deps),
            query_text: normalized_q.to_string(),
            query_embedding: self.embed.embed(normalized_q),
            result: serde_json::to_string(memo)?,
            created_at: chrono::Utc::now(),
            world_fingerprint: STATIC_WORLD.to_string(),
            dependencies: deps,
            embedder_label: "hash".to_string(),
            embedder_semantic: false,
        };
        self.cache.put(entry)
    }

    /// Build a memo for a set of ids against the current corpus.
    pub fn memo_for(corpus: &Corpus, ids: &[String]) -> RetrievalMemo {
        let mut memo = RetrievalMemo {
            ids: ids.to_vec(),
            primitive_hashes: BTreeMap::new(),
        };
        for id in ids {
            if let Some(p) = corpus.by_id(id) {
                memo.primitive_hashes.insert(id.clone(), p.content_hash());
            }
        }
        memo
    }
}

/// Ids whose content moved since a memo was written (or that disappeared).
/// Empty means every remembered primitive is byte-identical, so nothing needs
/// re-rendering or re-embedding — the whole point of the content hash.
pub fn memo_stale_ids(corpus: &Corpus, memo: &RetrievalMemo) -> Vec<String> {
    let mut stale: Vec<String> = Vec::new();
    for id in &memo.ids {
        let now = corpus.by_id(id).map(|p| p.content_hash());
        match (memo.primitive_hashes.get(id), now) {
            (Some(then), Some(now)) if then == &now => {}
            _ => stale.push(id.clone()),
        }
    }
    stale
}

fn parse_memo(result: &str) -> Option<RetrievalMemo> {
    serde_json::from_str(result).ok()
}

/// Cache directory for a tree root (env override wins).
pub fn cache_dir(root: &Path) -> PathBuf {
    cache_dir_with(root, &physis_config::env::system())
}

/// As [`cache_dir`], with the override supplied by the caller.
pub fn cache_dir_with(root: &Path, env: &dyn physis_config::env::Env) -> PathBuf {
    match env.get(CACHE_DIR_ENV) {
        Some(dir) => PathBuf::from(dir),
        None => physis_store::StorePaths::for_tree_with(root, env).interview_cache(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::test_support::temp_corpus;

    const A: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the controller own the ReplicaSets.
";
    const B: &str = "\
id: rust.tokio-semaphore
kind: rust
title: tokio Semaphore
invariant: A Semaphore bounds how many tasks hold a permit at once.
answer_30s: Acquire a permit before the bounded resource, drop it after.
";

    fn setup() -> (tempfile::TempDir, tempfile::TempDir) {
        (
            temp_corpus(&[("k8s/deployment.prim", A), ("rust/sem.prim", B)]),
            tempfile::tempdir().unwrap(),
        )
    }

    #[test]
    fn stored_memo_is_a_hit_for_the_same_question_and_corpus() {
        let (corpus_dir, cache_root) = setup();
        let corpus = Corpus::load(corpus_dir.path()).unwrap();
        let cache = InterviewCache::open(cache_root.path());
        let q = crate::retrieve::normalize("How does Deployment converge replicas?");
        let memo = InterviewCache::memo_for(&corpus, &["k8s.deployment".to_string()]);
        cache.store(&corpus, &q, &memo).unwrap();

        match cache.lookup(&corpus, &q) {
            CacheOutcome::Hit {
                memo: got,
                similarity,
            } => {
                assert_eq!(got.ids, memo.ids);
                assert!(similarity > 0.9, "similarity {similarity}");
            }
            other => panic!("expected Hit, got {other:?}"),
        }
    }

    #[test]
    fn editing_the_cached_primitive_invalidates_instead_of_serving_stale() {
        let (corpus_dir, cache_root) = setup();
        let corpus = Corpus::load(corpus_dir.path()).unwrap();
        let cache = InterviewCache::open(cache_root.path());
        let q = crate::retrieve::normalize("how does a deployment converge replicas");
        let memo = InterviewCache::memo_for(&corpus, &["k8s.deployment".to_string()]);
        cache.store(&corpus, &q, &memo).unwrap();

        std::fs::write(
            corpus_dir.path().join("k8s/deployment.prim"),
            format!("{A}tags: controllers\n"),
        )
        .unwrap();
        let corpus2 = Corpus::load(corpus_dir.path()).unwrap();
        assert_ne!(corpus.fingerprint(), corpus2.fingerprint());
        match cache.lookup(&corpus2, &q) {
            CacheOutcome::Invalidated { changed, .. } => {
                // Coarse dependency: the corpus address moved.
                assert_eq!(changed, vec!["corpus".to_string()], "{changed:?}");
                // Fine dependency: the memo itself names what moved, which is
                // what lets unchanged primitives skip re-rendering.
                assert_eq!(
                    memo_stale_ids(&corpus2, &memo),
                    vec!["k8s.deployment".to_string()]
                );
                assert!(
                    memo_stale_ids(&corpus, &memo).is_empty(),
                    "unchanged corpus is fresh"
                );
            }
            other => panic!("expected Invalidated, got {other:?}"),
        }
    }

    #[test]
    fn a_different_question_misses() {
        let (corpus_dir, cache_root) = setup();
        let corpus = Corpus::load(corpus_dir.path()).unwrap();
        let cache = InterviewCache::open(cache_root.path());
        let q = crate::retrieve::normalize("deployment converge replicas");
        cache
            .store(
                &corpus,
                &q,
                &InterviewCache::memo_for(&corpus, &["k8s.deployment".into()]),
            )
            .unwrap();
        let other = crate::retrieve::normalize("semaphore permit bound async tasks");
        assert_eq!(cache.lookup(&corpus, &other), CacheOutcome::Miss);
    }

    #[test]
    fn cold_cache_is_a_miss_not_an_error() {
        let (corpus_dir, cache_root) = setup();
        let corpus = Corpus::load(corpus_dir.path()).unwrap();
        let cache = InterviewCache::open(&cache_root.path().join("never-written"));
        assert_eq!(cache.lookup(&corpus, "deployment"), CacheOutcome::Miss);
    }
}
