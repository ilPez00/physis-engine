//! Invariants: predicates over a materialized snapshot. Small, honest,
//! and machine-checkable: PASS, FAIL with evidence, or UNKNOWN.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One invariant: an id, a scope, and a human-readable predicate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invariant {
    pub id: String,
    pub scope: String,
    pub predicate: String,
}

/// Outcome of checking the built-in invariant suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvariantReport {
    pub id: String,
    pub status: String,
    pub detail: String,
}

/// Measured seq-identity over a snapshot's observations: how many seqs name
/// more than one subject, how many rows are involved, and the colliding seq
/// range. `None` means the world is clean — there is nothing to report.
///
/// A seq that repeats with the *same* subject is a re-observation and is
/// fine; the defect class is one seq naming different subjects, because seq
/// is the provenance key pins, suppressions and justifications cite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeqCollisionReport {
    /// Distinct seqs that appear with more than one subject.
    pub colliding_seqs: usize,
    /// Total rows carrying a colliding seq (>= colliding_seqs).
    pub colliding_rows: usize,
    /// Lowest and highest colliding seq, for bounding the damaged range.
    pub min_seq: u64,
    pub max_seq: u64,
}

pub fn seq_collisions(rows: impl Iterator<Item = (u64, String)>) -> Option<SeqCollisionReport> {
    // seq -> subject -> row count.
    let mut by_seq: BTreeMap<u64, BTreeMap<String, usize>> = BTreeMap::new();
    for (seq, subject) in rows {
        *by_seq.entry(seq).or_default().entry(subject).or_insert(0) += 1;
    }
    let mut colliding_seqs = 0usize;
    let mut colliding_rows = 0usize;
    let mut min_seq = None;
    let mut max_seq = None;
    for (seq, subjects) in &by_seq {
        if subjects.len() > 1 {
            colliding_seqs += 1;
            colliding_rows += subjects.values().sum::<usize>();
            if min_seq.is_none() {
                min_seq = Some(*seq);
            }
            max_seq = Some(*seq);
        }
    }
    Some(SeqCollisionReport {
        colliding_seqs,
        colliding_rows,
        min_seq: min_seq?,
        max_seq: max_seq?,
    })
}

/// The kernel-level suite. Runtimes evaluate these against their snapshot.
pub fn evaluate_invariants(
    obs_monotonic: bool,
    obs_detail: &str,
    replay_deterministic: Option<bool>,
    seq_identity: Option<&SeqCollisionReport>,
) -> Vec<InvariantReport> {
    let mut reports = vec![
        InvariantReport {
            id: "append-only-history".into(),
            status: if obs_monotonic {
                "PASS".into()
            } else {
                "FAIL".into()
            },
            detail: obs_detail.to_string(),
        },
        InvariantReport {
            id: "deterministic-replay".into(),
            status: match replay_deterministic {
                Some(true) => "PASS".into(),
                Some(false) => "FAIL".into(),
                None => "UNKNOWN".into(),
            },
            detail: "replay the event log twice; snapshots must be identical".to_string(),
        },
    ];
    reports.push(InvariantReport {
        id: "seq-identity".into(),
        status: match seq_identity {
            None => "PASS".into(),
            Some(_) => "FAIL".into(),
        },
        detail: match seq_identity {
            None => "every observation seq names at most one subject".to_string(),
            Some(c) => format!(
                "seq is not a unique identity in this world: {} seqs name \
                 multiple subjects across {} rows (range {}..={}); provenance \
                 by seq alone is ambiguous below {} — see \
                 docs/plans/2026-11-17-seq-identity-defect.md",
                c.colliding_seqs, c.colliding_rows, c.min_seq, c.max_seq, c.max_seq
            ),
        },
    });
    reports
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(pairs: &[(u64, &str)]) -> Vec<(u64, String)> {
        pairs.iter().map(|(s, x)| (*s, x.to_string())).collect()
    }

    #[test]
    fn clean_world_has_no_collision_report() {
        let r = seq_collisions(rows(&[(0, "file:a"), (1, "file:b"), (1, "file:b")]).into_iter());
        assert!(
            r.is_none(),
            "same-subject re-observation is not a collision"
        );
    }

    #[test]
    fn collision_report_counts_seqs_and_rows_and_bounds_the_range() {
        let r = seq_collisions(
            rows(&[
                (0, "file:a"),
                (1, "file:a"),
                (1, "file:b"),
                (1, "file:c"),
                (5, "file:x"),
                (5, "file:y"),
            ])
            .into_iter(),
        )
        .expect("two colliding seqs");
        assert_eq!(r.colliding_seqs, 2);
        assert_eq!(r.colliding_rows, 5, "3 rows at seq 1 + 2 rows at seq 5");
        assert_eq!(r.min_seq, 1);
        assert_eq!(r.max_seq, 5);
    }

    #[test]
    fn seq_identity_invariant_fails_with_a_counted_detail() {
        let c = seq_collisions(rows(&[(1, "a"), (1, "b")]).into_iter()).unwrap();
        let reports = evaluate_invariants(true, "ok", Some(true), Some(&c));
        let seq_inv = reports.iter().find(|r| r.id == "seq-identity").unwrap();
        assert_eq!(seq_inv.status, "FAIL");
        assert!(seq_inv.detail.contains("1 seqs name"));
        assert!(seq_inv.detail.contains("2 rows"));
        // A clean world passes without a report.
        let reports = evaluate_invariants(true, "ok", Some(true), None);
        let seq_inv = reports.iter().find(|r| r.id == "seq-identity").unwrap();
        assert_eq!(seq_inv.status, "PASS");
    }
}
