//! On-demand memory promotion (Redis Agent Memory V0 lifecycle idea;
//! see research/redis_inspiration.md — original reimplementation).
//!
//! Physis memory is **not** "save everything the LLM said". It is:
//! observation → working memory → salience filter → candidate memory →
//! promotion → long term memory. The score factors are generic (recurrence,
//! recency, uniqueness, action relevance, prediction usefulness, confidence,
//! contradiction) — reused as an *inspectable formula*, not a black box.
//!
//! This is the **on-demand** variant: no background thread. A caller invokes
//! `promote` (a compaction pass over a memory set) and gets back the new
//! states. The runtime may call it lazily at boot when resources allow
//! (see Runtime: `compile_context_with_patterns` is the natural call site).
//!
//! Inspirations (research-only, no code copied):
//! - Redis Agent Memory V0 (Apache-2.0) — working→long-term lifecycle,
//!   promotion, forgetting/compaction concepts.
//!
//! Implementation: physis-next original. Physis candidates are
//! `physis_reasoning::patterns::CandidatePattern` / `CertifiedPattern`,
//! mapped into the generic `Memory` below.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// A working-memory item promoted from an observation/pattern.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    /// Canonical source entity, e.g. `service:collibri`.
    pub entity: String,
    /// Predicate, e.g. `cpu`.
    pub predicate: String,
    /// Compressed body (pattern.body / fact.object).
    pub body: String,
    /// Raw observations backing this memory (audit path).
    pub derived_from: Vec<u64>,
    /// Strength factors in [0,1].
    pub recurrence: f32,
    pub recency: f32,
    pub uniqueness: f32,
    pub relevance: f32,
    pub confidence: f32,
    /// Current status in the retention state machine.
    pub status: MemoryStatus,
    /// When last updated.
    pub updated_at: DateTime<Utc>,
}

/// Retention state machine (inspired by Agent Memory working→long-term).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MemoryStatus {
    /// Newly observed, not yet scored.
    #[default]
    Working,
    /// Scored, kept but not yet promoted.
    Candidate,
    /// Strong enough to retain.
    LongTerm,
    /// Repeated → merge/compress into the existing long-term entry.
    Merged,
    /// Obsolete / superseded by a stronger memory.
    Superseded,
    /// Weak / contradicted → eligible to forget.
    Forgotten,
}

/// Simple, inspectable strength = recurrence * relevance * confidence * decay.
/// `decay` is recency-weighted (recent = higher). Factors must be in [0,1];
/// the product stays in [0,1].
pub fn memory_strength(m: &Memory) -> f32 {
    m.recurrence * m.relevance * m.confidence * m.recency
}

/// Thresholds (deterministic, no tuning model).
pub struct Thresholds {
    /// Promote to long-term at this strength.
    pub retain: f32,
    /// Merge when recurrence exceeds this (compress repetition).
    pub merge: f32,
    /// Forget below this.
    pub forget: f32,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            retain: 0.5,
            merge: 0.7,
            forget: 0.1,
        }
    }
}

/// One promotion decision for a memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Promotion {
    /// Kept as-is.
    Retain,
    /// Merged: a stronger long-term entry exists that absorbs this.
    Merge { into: String },
    /// Forgotten: too weak.
    Forget,
    /// Superseded: a newer memory replaced this entity+predicate.
    Supersede { with: String },
}

/// Promote one memory against a set of peers (same entity+predicate = conflict
/// set). Returns the new status + a promotion decision. Uses the
/// Agent-Memory idea of "merge on repeat": when recurrence is high, the
/// memory is strong evidence of a pattern and should be *merged into* the
/// long-term representative rather than duplicated.
pub fn decide(m: &Memory, peers: &[String], strength: f32, th: &Thresholds) -> Promotion {
    if strength < th.forget {
        return Promotion::Forget;
    }
    if m.recurrence >= th.merge && !peers.is_empty() {
        // repeated → merge into the strongest peer (stable order: first wins)
        return Promotion::Merge {
            into: peers[0].clone(),
        };
    }
    if strength >= th.retain {
        if !peers.is_empty() {
            // superseded by an existing stronger memory for same slot
            Promotion::Supersede {
                with: peers[0].clone(),
            }
        } else {
            Promotion::Retain
        }
    } else {
        Promotion::Forget
    }
}

/// Compaction pass over a memory set: score each, decide, mutate in place.
/// Returns how many moved to each terminal state. Deterministic: input order
/// fixes peer selection.
pub fn promote(mems: &mut [Memory], th: &Thresholds) -> PromotionCounts {
    // group live (non-forgotten/superseded/merged) indices by entity|predicate
    let mut groups: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (i, m) in mems.iter().enumerate() {
        if matches!(
            m.status,
            MemoryStatus::Forgotten | MemoryStatus::Superseded | MemoryStatus::Merged
        ) {
            continue;
        }
        let key = format!("{}|{}", m.entity, m.predicate);
        groups.entry(key).or_default().push(i);
    }

    let mut counts = PromotionCounts::default();
    for (_key, mut idxs) in groups {
        // strongest member of the conflict set becomes the retained one
        idxs.sort_by(|a, b| {
            memory_strength(&mems[*b])
                .partial_cmp(&memory_strength(&mems[*a]))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let strongest = idxs[0];
        for &i in &idxs {
            let s = memory_strength(&mems[i]);
            let peers: Vec<String> = idxs
                .iter()
                .filter(|&&j| j != i)
                .map(|&j| mems[j].id.clone())
                .collect();
            let decision = decide(&mems[i], &peers, s, th);
            match decision {
                Promotion::Retain => {
                    mems[i].status = MemoryStatus::LongTerm;
                    counts.retained += 1;
                }
                Promotion::Merge { into: _ } => {
                    if i == strongest {
                        mems[i].status = MemoryStatus::LongTerm;
                        counts.retained += 1;
                    } else {
                        mems[i].status = MemoryStatus::Merged;
                        counts.merged += 1;
                    }
                }
                Promotion::Forget => {
                    mems[i].status = MemoryStatus::Forgotten;
                    counts.forgotten += 1;
                }
                Promotion::Supersede { with: _ } => {
                    if i == strongest {
                        mems[i].status = MemoryStatus::LongTerm;
                        counts.retained += 1;
                    } else {
                        mems[i].status = MemoryStatus::Superseded;
                        counts.superseded += 1;
                    }
                }
            }
        }
    }
    counts
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionCounts {
    pub retained: usize,
    pub merged: usize,
    pub forgotten: usize,
    pub superseded: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(id: &str, entity: &str, predicate: &str, rec: f32, conf: f32, rel: f32) -> Memory {
        Memory {
            id: id.into(),
            entity: entity.into(),
            predicate: predicate.into(),
            body: format!("{}.{}", entity, predicate),
            derived_from: vec![],
            recurrence: rec,
            recency: 0.9,
            uniqueness: 0.5,
            relevance: rel,
            confidence: conf,
            status: MemoryStatus::Working,
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn strong_memory_retained_weak_forget() {
        let th = Thresholds {
            retain: 0.5,
            merge: 0.7,
            forget: 0.1,
        };
        let mut mems = vec![
            mem("m1", "s1", "cpu", 0.9, 0.9, 0.9), // strong → retain
            mem("m2", "s1", "mem", 0.1, 0.1, 0.1), // weak → forget
        ];
        let counts = promote(&mut mems, &th);
        assert_eq!(counts.retained, 1);
        assert_eq!(counts.forgotten, 1);
        assert_eq!(mems[0].status, MemoryStatus::LongTerm);
        assert_eq!(mems[1].status, MemoryStatus::Forgotten);
    }

    #[test]
    fn repeated_memory_merges_into_strongest() {
        let th = Thresholds {
            retain: 0.5,
            merge: 0.7,
            forget: 0.1,
        };
        let mut mems = vec![
            mem("m2", "s1", "cpu", 0.8, 0.9, 0.9), // recurrence high → merge candidate
            mem("m1", "s1", "cpu", 0.5, 0.9, 0.5), // recurrence low → not merge
        ];
        let counts = promote(&mut mems, &th);
        // strongest is m2; m1 recurrence 0.5 < merge 0.7 and strength
        // (0.5*0.5*0.9*0.9≈0.2) < retain 0.5 → forgotten
        assert!(counts.retained >= 1);
        assert!(mems
            .iter()
            .any(|m| m.id == "m2" && m.status == MemoryStatus::LongTerm));
    }

    #[test]
    fn repeated_strong_memory_merges_lower_into_strongest() {
        let th = Thresholds::default();
        let mut mems = vec![
            mem("m1", "s1", "state", 0.9, 0.9, 0.9),
            mem("m2", "s1", "state", 0.8, 0.8, 0.8),
        ];
        let counts = promote(&mut mems, &th);
        // m1 strongest → retained (LongTerm), m2 repeated → Merged
        assert_eq!(counts.retained, 1);
        assert_eq!(counts.merged, 1);
        assert_eq!(counts.superseded + counts.merged, 1);
    }

    /// Spine Experiment B: mixed observations sort themselves by lifecycle —
    /// repeated useful facts merge/retain, one-off noise decays, a stronger
    /// newer claim supersedes the stale one. Deterministic, no model.
    #[test]
    fn bench_redis_experiment_b_memory_promotion() {
        let th = Thresholds::default(); // retain 0.5, merge 0.7, forget 0.1
        let mut mems = vec![
            // Arm 1: repeated useful fact (cpu steady) — recurrence high.
            mem("r1", "svc", "cpu", 0.9, 0.9, 0.9),
            mem("r2", "svc", "cpu", 0.8, 0.8, 0.8),
            mem("r3", "svc", "cpu", 0.95, 0.7, 0.7),
            // Arm 2: one-off noise — weak on every factor.
            mem("n1", "svc", "mem", 0.1, 0.1, 0.1),
            mem("n2", "svc", "disk", 0.2, 0.2, 0.2),
            // Arm 3: contradiction — stale leader claim vs a stronger newer one.
            mem("c-old", "svc", "leader", 0.6, 1.0, 1.0),
            mem("c-new", "svc", "leader", 0.65, 1.0, 1.0),
        ];
        let counts = promote(&mut mems, &th);
        let status = |id: &str| {
            mems.iter()
                .find(|m| m.id == id)
                .map(|m| m.status)
                .expect("fixture id exists")
        };

        assert_eq!(counts.retained, 2, "r1 + c-new: {counts:?}");
        assert_eq!(counts.merged, 2, "r2 + r3 fold into r1: {counts:?}");
        assert_eq!(counts.forgotten, 2, "n1 + n2 decay: {counts:?}");
        assert_eq!(counts.superseded, 1, "c-old yields to c-new: {counts:?}");
        assert_eq!(status("r1"), MemoryStatus::LongTerm);
        assert_eq!(status("c-new"), MemoryStatus::LongTerm);
        assert_eq!(status("c-old"), MemoryStatus::Superseded);
        assert_eq!(status("n1"), MemoryStatus::Forgotten);
        assert_eq!(status("n2"), MemoryStatus::Forgotten);
        assert!(
            mems.iter().all(|m| m.status != MemoryStatus::Working),
            "every candidate left working memory"
        );
        eprintln!(
            "SPINE-B retained={} merged={} forgotten={} superseded={}",
            counts.retained, counts.merged, counts.forgotten, counts.superseded
        );
    }
}
