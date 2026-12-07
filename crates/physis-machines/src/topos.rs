//! topos — the spatial machine. The lived-space twin of [`crate::chronos`]:
//! chronos eats the *time* of events, topos eats the *place*.
//!
//! Perceive geo-tagged waypoints; reduce to **places** — a clustered region
//! visited at least `min_visits` times. Elaborate by flagging the place that
//! has gone quiet before it is lost.
//!
//! The noise is the one-off coordinate: a single fix is a point, not a place.

use chrono::{DateTime, Duration, Utc};
use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One observed location, optionally labelled and timestamped.
#[derive(Debug, Clone)]
pub struct Waypoint {
    pub lat: f64,
    pub lng: f64,
    pub label: Option<String>,
    pub at: Option<DateTime<Utc>>,
}

/// A recurring location: the running centroid of its visits.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub lat: f64,
    pub lng: f64,
    /// Most frequent non-empty label among the visits, if any.
    pub label: Option<String>,
    pub visits: usize,
    pub last: Option<DateTime<Utc>>,
    pub radius_km: f64,
}

/// Great-circle distance in kilometres.
pub fn haversine_km(a_lat: f64, a_lng: f64, b_lat: f64, b_lng: f64) -> f64 {
    const R: f64 = 6371.0;
    let (la1, la2) = (a_lat.to_radians(), b_lat.to_radians());
    let dla = (b_lat - a_lat).to_radians();
    let dlo = (b_lng - a_lng).to_radians();
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().asin()
}

struct Cluster {
    lat: f64,
    lng: f64,
    visits: usize,
    last: Option<DateTime<Utc>>,
    labels: std::collections::HashMap<String, usize>,
}

/// Reduce waypoints to places. Single greedy pass: a point joins the first
/// cluster within `radius_km` (centroid updated as a running mean), else starts
/// one. Clusters under `min_visits` are rejected as noise.
pub fn detect_places(waypoints: &[Waypoint], radius_km: f64, min_visits: usize) -> Vec<Place> {
    let mut clusters: Vec<Cluster> = Vec::new();
    for w in waypoints {
        match clusters
            .iter_mut()
            .find(|c| haversine_km(c.lat, c.lng, w.lat, w.lng) <= radius_km)
        {
            Some(c) => {
                let n = c.visits as f64;
                c.lat = (c.lat * n + w.lat) / (n + 1.0);
                c.lng = (c.lng * n + w.lng) / (n + 1.0);
                c.visits += 1;
                if let Some(at) = w.at {
                    c.last = Some(c.last.map_or(at, |l| l.max(at)));
                }
                if let Some(lbl) = w.label.as_ref().filter(|l| !l.is_empty()) {
                    *c.labels.entry(lbl.clone()).or_default() += 1;
                }
            }
            None => clusters.push(Cluster {
                lat: w.lat,
                lng: w.lng,
                visits: 1,
                last: w.at,
                labels: w
                    .label
                    .as_ref()
                    .filter(|l| !l.is_empty())
                    .map(|l| std::iter::once((l.clone(), 1usize)).collect())
                    .unwrap_or_default(),
            }),
        }
    }

    let mut places: Vec<Place> = clusters
        .into_iter()
        .filter(|c| c.visits >= min_visits)
        .map(|c| Place {
            lat: c.lat,
            lng: c.lng,
            label: c.labels.into_iter().max_by_key(|(_, n)| *n).map(|(l, _)| l),
            visits: c.visits,
            last: c.last,
            radius_km,
        })
        .collect();
    places.sort_by_key(|b| std::cmp::Reverse(b.visits));
    places
}

/// Places not visited for `stale_days` — the fading regions.
pub fn fading(places: &[Place], now: DateTime<Utc>, stale_days: i64) -> Vec<&Place> {
    let cutoff = now - Duration::days(stale_days);
    places
        .iter()
        .filter(|p| matches!(p.last, Some(last) if last < cutoff))
        .collect()
}

fn name(p: &Place) -> String {
    p.label
        .clone()
        .unwrap_or_else(|| format!("{:.4},{:.4}", p.lat, p.lng))
}

/// One observation per place. A place still visited is coherent; a fading one
/// is the loss the machine exists to surface.
pub fn observations(places: &[Place], now: DateTime<Utc>, stale_days: i64) -> Vec<Observation> {
    let stale: std::collections::HashSet<String> = fading(places, now, stale_days)
        .iter()
        .map(|p| name(p))
        .collect();
    places
        .iter()
        .map(|p| {
            let n = name(p);
            let coherence: Coherence = if stale.contains(&n) { -1 } else { 1 };
            primitive(
                "topos",
                "place",
                &n,
                coherence,
                format!(
                    "place: {} ({} visits{})",
                    n,
                    p.visits,
                    if stale.contains(&n) { ", fading" } else { "" }
                ),
            )
        })
        .collect()
}

/// Elaborate: mean per-place coherence, fading places counted against.
pub fn reduce(places: &[Place], now: DateTime<Utc>, stale_days: i64) -> f32 {
    crate::mean_coherence(places.iter().map(|p| {
        if fading(std::slice::from_ref(p), now, stale_days).is_empty() {
            1
        } else {
            -1
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wp(lat: f64, lng: f64) -> Waypoint {
        Waypoint {
            lat,
            lng,
            label: None,
            at: None,
        }
    }

    #[test]
    fn nearby_visits_cluster_and_singletons_are_rejected() {
        let wps = vec![
            wp(45.4642, 9.1900),
            wp(45.4643, 9.1901),
            wp(45.4641, 9.1899),
            wp(48.8566, 2.3522), // Paris, one visit
        ];
        let places = detect_places(&wps, 0.5, 2);
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].visits, 3);
    }

    #[test]
    fn a_place_that_stops_being_visited_fades() {
        let now = Utc::now();
        let old = now - Duration::days(40);
        let wps: Vec<Waypoint> = (0..3)
            .map(|_| Waypoint {
                lat: 45.0,
                lng: 9.0,
                label: Some("gym".into()),
                at: Some(old),
            })
            .collect();
        let places = detect_places(&wps, 0.5, 2);
        assert_eq!(fading(&places, now, 30).len(), 1);
        assert!(fading(&places, now, 60).is_empty());
        assert_eq!(
            observations(&places, now, 30)[0].get("coherence"),
            Some("-1")
        );
        assert_eq!(reduce(&places, now, 60), 1.0);
    }
}
