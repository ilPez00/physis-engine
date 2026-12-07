//! Edge-expiry forecasting (emergence.md: "edges predict their own breakage
//! by aging — temporal validity means an edge approaching expiry without
//! renewal is a forecast you didn't write"). A contract near term, a cert
//! near expiry, a dependency unpinned since the last release, an access
//! grant without a review date: the timestamps are the model.
//!
//! Honesty rules: an edge with no temporal bounds is not forecast to expire
//! — absence of a deadline is reported as its own class, never dressed up
//! as a prediction; an already-expired edge is reported as expired, not as
//! "approaching"; the horizon is the caller's, stated in every row.

use crate::engine::Snapshot;
use chrono::{DateTime, Utc};
use serde::Serialize;

/// What the timestamps say about one edge's future.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExpiryForecast {
    pub source: String,
    pub predicate: String,
    pub target: String,
    /// `expired` (past `valid_until`), `approaching` (within the horizon),
    /// or `no-expiry` (asserted without a deadline — the review-date gap).
    pub class: &'static str,
    /// When the edge stops being valid, when it has a deadline.
    pub valid_until: Option<DateTime<Utc>>,
    /// Days from `now` until expiry; negative when already expired.
    pub days_remaining: Option<i64>,
}

/// Forecast every edge's expiry as of `now`, within `horizon_days` for the
/// `approaching` class. Undated edges are listed last as `no-expiry` — the
/// review-date gap. Expired edges are listed first: a past expiry on a
/// still-asserted edge is the loudest finding.
pub fn expiry_forecast(
    snap: &Snapshot,
    now: DateTime<Utc>,
    horizon_days: i64,
) -> Vec<ExpiryForecast> {
    let mut out = Vec::new();
    for e in &snap.edges {
        let t = &e.temporal;
        let class = if t.expired_at.is_some() {
            // Tombstoned by a later observation: the edge is already known
            // dead — history, not a forecast.
            continue;
        } else if let Some(until) = t.valid_until {
            let days = (until - now).num_days();
            if days < 0 {
                "expired"
            } else if days <= horizon_days {
                "approaching"
            } else {
                continue;
            }
        } else {
            "no-expiry"
        };
        out.push(ExpiryForecast {
            source: e.source.0.clone(),
            predicate: e.predicate.as_str().to_string(),
            target: e.target.0.clone(),
            class,
            valid_until: t.valid_until,
            days_remaining: t.valid_until.map(|u| (u - now).num_days()),
        });
    }
    let rank = |c: &str| match c {
        "expired" => 0,
        "approaching" => 1,
        _ => 2,
    };
    out.sort_by(|a, b| {
        rank(a.class)
            .cmp(&rank(b.class))
            .then(a.days_remaining.cmp(&b.days_remaining))
            .then(a.source.cmp(&b.source))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

    fn rel(
        source: &str,
        target: &str,
        until: Option<DateTime<Utc>>,
        expired_at: Option<DateTime<Utc>>,
    ) -> Relation {
        Relation {
            source: EntityId(source.into()),
            predicate: RelationType::DependsOn,
            target: EntityId(target.into()),
            confidence: 0.9,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity {
                valid_from: None,
                valid_until: until,
                trigger: None,
                expired_at,
            },
        }
    }

    const NOW: chrono::DateTime<Utc> = match chrono::DateTime::from_timestamp(1_800_000_000, 0) {
        Some(t) => t,
        None => unreachable!(),
    };

    fn days_from(days: i64) -> DateTime<Utc> {
        NOW + chrono::Duration::days(days)
    }

    #[test]
    fn undated_edges_are_the_review_date_gap_not_silence() {
        let s = Snapshot {
            edges: vec![rel("file:a", "file:b", None, None)],
            ..Default::default()
        };
        let f = expiry_forecast(&s, NOW, 30);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].class, "no-expiry");
        assert_eq!(f[0].days_remaining, None);
    }

    #[test]
    fn expired_first_then_approaching_then_undated() {
        let s = Snapshot {
            edges: vec![
                rel("file:c", "file:d", Some(days_from(10)), None),
                rel("file:e", "file:f", Some(days_from(-5)), None),
                rel("file:g", "file:h", None, None),
                rel("file:a", "file:b", Some(days_from(3)), None),
            ],
            ..Default::default()
        };
        let f = expiry_forecast(&s, NOW, 30);
        assert_eq!(
            f[0].class, "expired",
            "a past expiry on a live edge is loudest"
        );
        assert_eq!(f[0].days_remaining, Some(-5));
        assert_eq!(f[1].class, "approaching");
        assert_eq!(f[1].days_remaining, Some(3), "sooner approaching first");
        assert_eq!(f[2].class, "approaching");
        assert_eq!(
            f[3].class, "no-expiry",
            "the review-date gap, honestly labelled"
        );
    }

    #[test]
    fn beyond_the_horizon_is_not_a_forecast() {
        let s = Snapshot {
            edges: vec![rel("file:a", "file:b", Some(days_from(400)), None)],
            ..Default::default()
        };
        assert!(expiry_forecast(&s, NOW, 30).is_empty());
    }

    #[test]
    fn tombstoned_edges_are_history_not_forecast() {
        let s = Snapshot {
            edges: vec![rel(
                "file:a",
                "file:b",
                Some(days_from(-10)),
                Some(days_from(-9)),
            )],
            ..Default::default()
        };
        assert!(expiry_forecast(&s, NOW, 30).is_empty());
    }
}
