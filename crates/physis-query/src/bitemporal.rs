//! Bitemporality — the XTDB steal (emergence.md: "You have append-only but
//! not valid-time vs transaction-time separation. Without both, 'what did
//! we believe on the 3rd' is ambiguous between 'what was true' and 'what
//! we had ingested.'").
//!
//! The two legs already exist in the store: transaction time is the log
//! `seq` (chosen by which snapshot the caller folds), valid time is
//! `TemporalValidity` on relations. This module joins them: it takes a
//! snapshot that is already a transaction-time cut and filters its edges
//! by validity at a valid-time cut. It never folds, never invents times,
//! and never merges undated edges into the valid count silently.

use crate::engine::Snapshot;
use chrono::{DateTime, Utc};
use serde::Serialize;

/// One bitemporal read: a transaction-time cut (the snapshot) × a
/// valid-time cut (the instant).
#[derive(Debug, Clone, Serialize)]
pub struct BitemporalView {
    /// The transaction-time cut this view was built from: the highest
    /// observation seq present in the snapshot. A snapshot with no
    /// observations reports 0 — that is the honest floor, not "now".
    pub tx_seq: u64,
    /// The valid-time cut, echoed back so the report is self-describing.
    pub valid_at: DateTime<Utc>,
    /// Edges inside their validity window at the valid-time cut.
    pub edges_valid: usize,
    /// Edges excluded by valid_from/valid_until/expired_at.
    pub edges_outside: usize,
    /// Edges with no temporal bounds. Treated as always-valid for this
    /// read, but counted separately: an undated edge is an assumption,
    /// not a fact, and the report says so rather than folding it in.
    pub edges_undated: usize,
    /// Distinct entities touched by edges valid at the cut.
    pub entities_touched: usize,
}

/// Read a snapshot (a transaction-time cut) at a valid-time instant.
pub fn bitemporal_view(snap: &Snapshot, valid_at: DateTime<Utc>) -> BitemporalView {
    let tx_seq = snap.observations.last().map(|o| o.seq).unwrap_or(0);
    let mut edges_valid = 0usize;
    let mut edges_outside = 0usize;
    let mut edges_undated = 0usize;
    let mut touched = std::collections::BTreeSet::new();
    for e in &snap.edges {
        let t = &e.temporal;
        if t.valid_from.is_none() && t.valid_until.is_none() && t.expired_at.is_none() {
            edges_undated += 1;
            touched.insert(e.source.0.clone());
            touched.insert(e.target.0.clone());
            continue;
        }
        if t.is_valid_at(valid_at) {
            edges_valid += 1;
            touched.insert(e.source.0.clone());
            touched.insert(e.target.0.clone());
        } else {
            edges_outside += 1;
        }
    }
    BitemporalView {
        tx_seq,
        valid_at,
        edges_valid,
        edges_outside,
        edges_undated,
        entities_touched: touched.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use chrono::TimeZone;
    use physis_kernel::{
        EntityId, Observation, ObservationSource, Relation, RelationType, TemporalValidity,
    };

    fn utc(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    fn obs(seq: u64) -> Observation {
        Observation {
            seq,
            at: utc(2026, 1, 1),
            duration_ms: None,
            source: ObservationSource("fs".into()),
            subject: "file:a".into(),
            body: String::new(),
            produced_by: None,
            props: Default::default(),
        }
    }

    fn rel(temporal: TemporalValidity) -> Relation {
        Relation {
            source: EntityId("file:a".into()),
            predicate: RelationType::Defines,
            target: EntityId("file:b".into()),
            confidence: 0.9,
            provenance: vec![1],
            derivation: None,
            temporal,
        }
    }

    fn snap(observations: Vec<Observation>, edges: Vec<Relation>) -> Snapshot {
        let mut s = Snapshot {
            observations,
            edges,
            ..Default::default()
        };
        s.entities.insert(
            "file:a".into(),
            Entity {
                id: EntityId("file:a".into()),
                kind: "file".into(),
                label: "a".into(),
                evidence: vec![1],
            },
        );
        s
    }

    #[test]
    fn tx_seq_is_the_highest_observation_seq_not_now() {
        let s = snap(vec![obs(3), obs(9)], vec![]);
        assert_eq!(bitemporal_view(&s, utc(2026, 6, 1)).tx_seq, 9);
    }

    #[test]
    fn an_empty_snapshot_reports_the_honest_floor() {
        let s = snap(vec![], vec![]);
        let v = bitemporal_view(&s, utc(2026, 6, 1));
        assert_eq!(v.tx_seq, 0);
        assert_eq!(v.edges_valid, 0);
        assert_eq!(v.entities_touched, 0);
    }

    #[test]
    fn undated_edges_count_as_undated_not_valid() {
        let s = snap(vec![obs(1)], vec![rel(TemporalValidity::permanent())]);
        let v = bitemporal_view(&s, utc(2026, 6, 1));
        assert_eq!(v.edges_undated, 1);
        assert_eq!(v.edges_valid, 0);
        assert_eq!(v.entities_touched, 2, "undated edges still touch entities");
    }

    #[test]
    fn valid_from_in_the_future_excludes_the_edge() {
        let t = TemporalValidity {
            valid_from: Some(utc(2026, 7, 1)),
            valid_until: None,
            trigger: None,
            expired_at: None,
        };
        let s = snap(vec![obs(1)], vec![rel(t)]);
        let v = bitemporal_view(&s, utc(2026, 6, 1));
        assert_eq!(v.edges_outside, 1);
        assert_eq!(v.edges_valid, 0);
        let v2 = bitemporal_view(&s, utc(2026, 8, 1));
        assert_eq!(v2.edges_valid, 1);
    }

    #[test]
    fn expired_at_in_the_past_excludes_the_edge() {
        let t = TemporalValidity {
            valid_from: None,
            valid_until: None,
            trigger: None,
            expired_at: Some(utc(2026, 3, 1)),
        };
        let s = snap(vec![obs(1)], vec![rel(t)]);
        let before = bitemporal_view(&s, utc(2026, 2, 1));
        assert_eq!(before.edges_valid, 1);
        let after = bitemporal_view(&s, utc(2026, 4, 1));
        assert_eq!(after.edges_outside, 1);
    }

    #[test]
    fn the_same_snapshot_at_two_valid_times_gives_two_answers() {
        // the whole point: one tx cut, two valid cuts, two different worlds
        let t = TemporalValidity {
            valid_from: Some(utc(2026, 5, 1)),
            valid_until: Some(utc(2026, 7, 1)),
            trigger: None,
            expired_at: None,
        };
        let s = snap(vec![obs(1)], vec![rel(t)]);
        let may = bitemporal_view(&s, utc(2026, 5, 15));
        let sep = bitemporal_view(&s, utc(2026, 9, 15));
        assert_eq!(may.tx_seq, sep.tx_seq, "same transaction-time cut");
        assert_eq!(may.edges_valid, 1);
        assert_eq!(sep.edges_outside, 1);
    }
}
