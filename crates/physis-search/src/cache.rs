//! Dependency-aware semantic cache.
//!
//! Stolen mechanism (concept only; implementation original — see
//! research/redis_inspiration.md): RedisVL's *similarity-threshold cache* +
//! *TTL invalidation*. The Physis twist is the dependency validator:
//! semantic similarity is **not** epistemic validity. A cache hit is only
//! honored when every declared dependency is unchanged; otherwise the entry
//! is invalidated and recomputed. Dependencies are the things a deterministic
//! computation actually depends on, never "the model said something once".
//!
//! Cache entry shape (from the spec):
//! ```text
//! query_embedding, query_text, result, created_at, dependencies,
//! world_fingerprint
//! ```
//! `world_fingerprint` is a coarse content address of the world state (e.g.
//! the store revision id). If it drifts, no entry can be a hit — cheaper
//! than checking every dep. It is supplied by the caller (Runtime exposes
//! `revision`) rather than read from a global, so tests stay hermetic.
//!
//! Inspirations (research-only, no code copied):
//! - RedisVL (MIT) — cosine similarity threshold + invalidation semantics.
//! - Original reimplementation here; similarity uses `physis_projection::embed::cosine`
//!   (same honesty gate the context engine uses).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use physis_projection::embed::cosine;
use serde::{Deserialize, Serialize};

/// One deterministic thing a cached computation depends on. Validity is
/// re-checked at lookup time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub kind: String,
    pub value: String,
}

impl Fingerprint {
    pub fn new(kind: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            value: value.into(),
        }
    }
}

/// A cached computation: query + result + the deps that make it valid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedComputation {
    pub id: String,
    pub query_text: String,
    pub query_embedding: Vec<f32>,
    pub result: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub world_fingerprint: String,
    pub dependencies: Vec<Fingerprint>,
    pub embedder_label: String,
    pub embedder_semantic: bool,
}

impl CachedComputation {
    pub fn id_of(query: &str, deps: &[Fingerprint]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(query.as_bytes());
        h.update([0u8]);
        for d in deps {
            h.update(d.kind.as_bytes());
            h.update([0u8]);
            h.update(d.value.as_bytes());
            h.update([0u8]);
        }
        format!("{:x}", h.finalize())
    }
}

/// Outcome of a lookup.
#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    /// Semantically similar + all deps unchanged → reuse.
    Hit {
        entry: CachedComputation,
        similarity: f32,
    },
    /// Semantically similar but a dep changed → must recompute.
    Invalidated {
        stale: CachedComputation,
        similarity: f32,
        changed: Vec<String>,
    },
    /// No similar entry.
    Miss,
}

/// On-disk dependency-aware semantic cache.
pub struct SemanticCache {
    root: PathBuf,
    threshold: f32,
}

impl SemanticCache {
    pub fn new(root: &Path, threshold: f32) -> Self {
        Self {
            root: root.to_path_buf(),
            threshold: threshold.clamp(0.0, 1.0),
        }
    }
    fn file(&self) -> PathBuf {
        self.root.join("semantic_cache.jsonl")
    }

    pub fn put(&self, entry: CachedComputation) -> Result<()> {
        if let Some(dir) = self.file().parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file())?;
        use std::io::Write;
        writeln!(f, "{}", serde_json::to_string(&entry)?)?;
        Ok(())
    }

    /// `world` is the current world fingerprint (caller-supplied).
    pub fn lookup(
        &self,
        query_text: &str,
        query_embedding: &[f32],
        deps_now: &[Fingerprint],
        world: &str,
        embedder_label: &str,
        embedder_semantic: bool,
    ) -> Lookup {
        let entries = self.load_valid(deps_now, world);
        let mut best: Option<(CachedComputation, f32)> = None;
        for e in entries {
            let s = cosine(query_embedding, &e.query_embedding);
            if s >= self.threshold && best.as_ref().map(|b| s > b.1).unwrap_or(true) {
                best = Some((e, s));
            }
        }
        if let Some((entry, sim)) = best {
            return Lookup::Hit {
                entry: CachedComputation {
                    query_embedding: query_embedding.to_vec(),
                    query_text: query_text.into(),
                    embedder_label: embedder_label.to_string(),
                    embedder_semantic,
                    ..entry
                },
                similarity: sim,
            };
        }
        // classify invalidated vs miss against the full log
        if let Some((stale, sim, changed)) = closest_invalidated(
            &self.file(),
            query_embedding,
            self.threshold,
            deps_now,
            world,
        ) {
            return Lookup::Invalidated {
                stale,
                similarity: sim,
                changed,
            };
        }
        Lookup::Miss
    }

    fn load_valid(&self, deps_now: &[Fingerprint], world: &str) -> Vec<CachedComputation> {
        let Ok(b) = std::fs::read_to_string(self.file()) else {
            return Vec::new();
        };
        b.lines()
            .filter_map(|l| {
                let Ok(e) = serde_json::from_str::<CachedComputation>(l.trim()) else {
                    return None;
                };
                if e.world_fingerprint != world {
                    return None;
                }
                if !deps_match(&e.dependencies, deps_now) {
                    return None;
                }
                Some(e)
            })
            .collect()
    }
}

fn deps_match(deps_then: &[Fingerprint], deps_now: &[Fingerprint]) -> bool {
    if deps_then.len() != deps_now.len() {
        return false;
    }
    let a: BTreeMap<&str, &str> = deps_then
        .iter()
        .map(|d| (d.kind.as_str(), d.value.as_str()))
        .collect();
    let b: BTreeMap<&str, &str> = deps_now
        .iter()
        .map(|d| (d.kind.as_str(), d.value.as_str()))
        .collect();
    a == b
}

fn load_all(path: &Path) -> Vec<CachedComputation> {
    let Ok(b) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    b.lines()
        .filter_map(|l| serde_json::from_str::<CachedComputation>(l.trim()).ok())
        .collect()
}

fn closest_invalidated(
    path: &Path,
    q: &[f32],
    threshold: f32,
    deps_now: &[Fingerprint],
    world: &str,
) -> Option<(CachedComputation, f32, Vec<String>)> {
    let mut best: Option<(CachedComputation, f32, Vec<String>)> = None;
    for e in load_all(path) {
        if e.world_fingerprint != world {
            continue;
        }
        if deps_match(&e.dependencies, deps_now) {
            continue;
        }
        let s = cosine(q, &e.query_embedding);
        if s >= threshold {
            let changed: Vec<String> = deps_now
                .iter()
                .filter_map(|d| {
                    e.dependencies
                        .iter()
                        .find(|ed| ed.kind == d.kind)
                        .filter(|ed| ed.value != d.value)
                        .map(|_| d.kind.clone())
                })
                .collect();
            if best.as_ref().map(|b| s > b.1).unwrap_or(true) {
                best = Some((e, s, changed));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_projection::Embed;

    struct FixedEmbed;
    impl Embed for FixedEmbed {
        fn embed(&self, _t: &str) -> Vec<f32> {
            vec![1.0_f32, 0.0, 0.0]
        }
        fn dimension(&self) -> usize {
            3
        }
    }

    fn entry(q: &str, text: &str, deps: Vec<Fingerprint>, world: &str) -> CachedComputation {
        CachedComputation {
            id: CachedComputation::id_of(q, &deps),
            query_text: q.into(),
            query_embedding: FixedEmbed.embed(q),
            result: text.into(),
            created_at: chrono::Utc::now(),
            world_fingerprint: world.into(),
            dependencies: deps,
            embedder_label: "hash".to_string(),
            embedder_semantic: false,
        }
    }
    fn deps(commit: &str, rev: &str) -> Vec<Fingerprint> {
        vec![
            Fingerprint::new("repo_commit", commit),
            Fingerprint::new("store_revision", rev),
        ]
    }

    #[allow(unused_mut)]
    #[test]
    fn similar_query_unchanged_deps_hits() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SemanticCache::new(dir.path(), 0.8);
        cache
            .put(entry(
                "physis tests pass",
                "yes, green at rev-1",
                deps("abc", "rev-1"),
                "rev-1",
            ))
            .unwrap();
        let r = cache.lookup(
            "physis tests pass",
            &FixedEmbed.embed("physis tests pass"),
            &deps("abc", "rev-1"),
            "rev-1",
            "hash",
            false,
        );
        match r {
            Lookup::Hit { entry, .. } => assert_eq!(entry.result, "yes, green at rev-1"),
            other => panic!("expected Hit, got {other:?}"),
        }
    }

    #[test]
    fn similar_query_changed_dependency_invalidates() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SemanticCache::new(dir.path(), 0.8);
        cache
            .put(entry(
                "physis tests pass",
                "green",
                deps("abc", "rev-1"),
                "rev-1",
            ))
            .unwrap();
        let r = cache.lookup(
            "physis tests pass",
            &FixedEmbed.embed("physis tests pass"),
            &deps("abc2", "rev-1"),
            "rev-1",
            "hash",
            false,
        );
        match r {
            Lookup::Invalidated { changed, .. } => assert_eq!(changed, vec!["repo_commit"]),
            other => panic!("expected Invalidated, got {other:?}"),
        }
    }

    #[test]
    fn unrelated_query_misses() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SemanticCache::new(dir.path(), 0.8);
        cache
            .put(entry(
                "physis tests pass",
                "green",
                deps("abc", "rev-1"),
                "rev-1",
            ))
            .unwrap();
        let emb: Vec<f32> = vec![0.0, 1.0, 0.0];
        let r = cache.lookup(
            "totally different query",
            &emb,
            &deps("abc", "rev-1"),
            "rev-1",
            "hash",
            false,
        );
        assert_eq!(r, Lookup::Miss);
    }

    #[test]
    fn world_fingerprint_drift_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SemanticCache::new(dir.path(), 0.8);
        cache
            .put(entry("q", "r", deps("abc", "rev-1"), "rev-1"))
            .unwrap();
        let r = cache.lookup(
            "q",
            &FixedEmbed.embed("q"),
            &deps("abc", "rev-1"),
            "rev-2",
            "hash",
            false,
        );
        assert_eq!(r, Lookup::Miss);
    }

    /// Spine Experiment C: cache distinguishes semantic equivalence from
    /// epistemic validity — unchanged deps = hit, one changed dep = invalidate.
    #[test]
    fn bench_redis_experiment_c_dependency_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SemanticCache::new(dir.path(), 0.8);
        cache
            .put(entry(
                "physis tests pass",
                "yes, green at rev-1",
                deps("abc", "rev-1"),
                "rev-1",
            ))
            .unwrap();

        // identical query + identical deps
        let hit1 = cache.lookup(
            "physis tests pass",
            &FixedEmbed.embed("physis tests pass"),
            &deps("abc", "rev-1"),
            "rev-1",
            "hash",
            false,
        );
        // identical query + one dep changed
        let inv1 = cache.lookup(
            "physis tests pass",
            &FixedEmbed.embed("physis tests pass"),
            &deps("abc2", "rev-1"),
            "rev-1",
            "hash",
            false,
        );
        // unrelated query
        let miss1 = cache.lookup(
            "totally different",
            &[0.0, 1.0, 0.0],
            &deps("abc", "rev-1"),
            "rev-1",
            "hash",
            false,
        );

        let (hits, invalidated, misses) = match (&hit1, &inv1, &miss1) {
            (Lookup::Hit { .. }, Lookup::Invalidated { .. }, Lookup::Miss) => (1, 1, 1),
            _ => {
                eprintln!("SPINE-C hit=false invalidated=false miss=false");
                panic!("experiment arms failed: {hit1:?} {inv1:?} {miss1:?}")
            }
        };
        eprintln!("SPINE-C hits={hits} invalidated={invalidated} misses={misses}");
    }
}
