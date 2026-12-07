//! chronos — the temporal machine.
//!
//! Perceive timestamped events; reduce to **rhythms** (a recurring label with a
//! period), never to single events. Elaborate by predicting the next instance
//! and flagging the rhythm that is about to slip.
//!
//! The noise is the event that does not recur: one occurrence is not a rhythm.

use chrono::{DateTime, Duration, Utc};
use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One observed event: a label and when it happened.
#[derive(Debug, Clone)]
pub struct TimedEvent {
    pub label: String,
    pub at: DateTime<Utc>,
}

/// A detected recurrence: a label that repeats on an (estimated) period.
#[derive(Debug, Clone, PartialEq)]
pub struct Rhythm {
    pub label: String,
    /// Median inter-arrival, in days.
    pub period_days: f64,
    pub count: usize,
    pub last: DateTime<Utc>,
    pub next_due: DateTime<Utc>,
    /// `[0, 1]`: regularity (1 − coefficient of variation) scaled by evidence.
    pub confidence: f32,
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// Reduce events to rhythms. A label needs ≥ 3 occurrences (≥ 2 intervals).
/// Confidence = regularity × evidence, evidence saturating at ~5 occurrences.
pub fn detect_rhythms(events: &[TimedEvent]) -> Vec<Rhythm> {
    use std::collections::HashMap;
    let mut by_label: HashMap<&str, Vec<DateTime<Utc>>> = HashMap::new();
    for e in events {
        by_label.entry(&e.label).or_default().push(e.at);
    }

    let mut rhythms = Vec::new();
    for (label, mut times) in by_label {
        if times.len() < 3 {
            continue;
        }
        times.sort();
        let intervals: Vec<f64> = times
            .windows(2)
            .map(|w| (w[1] - w[0]).num_seconds() as f64 / 86_400.0)
            .filter(|d| *d > 0.0)
            .collect();
        if intervals.len() < 2 {
            continue;
        }
        let period = median(intervals.clone());
        if period <= 0.0 {
            continue;
        }
        let mean = intervals.iter().sum::<f64>() / intervals.len() as f64;
        let var =
            intervals.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / intervals.len() as f64;
        let cv = if mean > 0.0 { var.sqrt() / mean } else { 1.0 };
        let regularity = (1.0 - cv).clamp(0.0, 1.0);
        let evidence = (times.len() as f64 / 5.0).min(1.0);
        let last = *times.last().expect("non-empty");
        let next_due = last + Duration::seconds((period * 86_400.0) as i64);
        rhythms.push(Rhythm {
            label: label.to_string(),
            period_days: period,
            count: times.len(),
            last,
            next_due,
            confidence: (regularity * evidence) as f32,
        });
    }
    rhythms.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rhythms
}

/// Rhythms whose next occurrence falls within `[now, now + horizon_days]`.
pub fn upcoming(rhythms: &[Rhythm], now: DateTime<Utc>, horizon_days: i64) -> Vec<&Rhythm> {
    let horizon = now + Duration::days(horizon_days);
    rhythms
        .iter()
        .filter(|r| r.next_due >= now && r.next_due <= horizon)
        .collect()
}

/// Rhythms overdue past `tolerance` × their period — the slip, before it breaks.
pub fn slipping(rhythms: &[Rhythm], now: DateTime<Utc>, tolerance: f64) -> Vec<&Rhythm> {
    rhythms
        .iter()
        .filter(|r| {
            let grace = Duration::seconds((r.period_days * tolerance * 86_400.0) as i64);
            now > r.next_due + grace
        })
        .collect()
}

/// One observation per rhythm. A rhythm that is keeping time is coherent; a
/// slipping one is not — confidence scores the rhythm, the slip overrules it.
pub fn observations(rhythms: &[Rhythm], now: DateTime<Utc>, tolerance: f64) -> Vec<Observation> {
    let late: std::collections::HashSet<&str> = slipping(rhythms, now, tolerance)
        .iter()
        .map(|r| r.label.as_str())
        .collect();
    rhythms
        .iter()
        .map(|r| {
            let coherence: Coherence = if late.contains(r.label.as_str()) {
                -1
            } else {
                1
            };
            primitive(
                "chronos",
                "rhythm",
                &r.label,
                coherence,
                format!(
                    "{} every {:.1}d ×{} (confidence {:.2}{})",
                    r.label,
                    r.period_days,
                    r.count,
                    r.confidence,
                    if late.contains(r.label.as_str()) {
                        ", slipping"
                    } else {
                        ""
                    }
                ),
            )
        })
        .collect()
}

/// Elaborate: mean confidence over the rhythms, minus half a point per slip.
pub fn reduce(rhythms: &[Rhythm], now: DateTime<Utc>, tolerance: f64) -> f32 {
    if rhythms.is_empty() {
        return 0.0;
    }
    let mean = rhythms.iter().map(|r| r.confidence).sum::<f32>() / rhythms.len() as f32;
    mean - slipping(rhythms, now, tolerance).len() as f32 * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(label: &str, day: i64) -> TimedEvent {
        TimedEvent {
            label: label.into(),
            at: DateTime::<Utc>::from_timestamp(day * 86_400, 0).unwrap(),
        }
    }

    #[test]
    fn a_weekly_event_is_a_rhythm_and_a_one_off_is_not() {
        let mut events: Vec<TimedEvent> = (0..5).map(|i| ev("standup", i * 7)).collect();
        events.push(ev("offsite", 100));
        let rhythms = detect_rhythms(&events);
        assert_eq!(rhythms.len(), 1);
        assert_eq!(rhythms[0].label, "standup");
        assert!((rhythms[0].period_days - 7.0).abs() < 1e-9);
        assert!(rhythms[0].confidence > 0.9, "perfectly regular");
    }

    #[test]
    fn a_missed_beat_slips() {
        let events: Vec<TimedEvent> = (0..5).map(|i| ev("standup", i * 7)).collect();
        let rhythms = detect_rhythms(&events);
        let now = DateTime::<Utc>::from_timestamp(40 * 86_400, 0).unwrap(); // 12d late
        assert_eq!(slipping(&rhythms, now, 0.5).len(), 1);
        assert_eq!(
            observations(&rhythms, now, 0.5)[0].get("coherence"),
            Some("-1")
        );
        let on_time = DateTime::<Utc>::from_timestamp(29 * 86_400, 0).unwrap();
        assert!(slipping(&rhythms, on_time, 0.5).is_empty());
    }
}
