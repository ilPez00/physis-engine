//! The GDACS disaster-alert adapter (`www.gdacs.org/gdacsapi`, no auth) —
//! global disasters (earthquakes, cyclones, floods, wildfires) as GeoJSON.
//!
//! Identity: the source's own `eventid` (`geo:gdacs:events:{eventid}`),
//! exactly the bridge rule. Events persist in the feed and get updated, so
//! the dedupe key is subject + event time + label (the label carries the
//! magnitude/severity; a real update produces a new key, an unchanged event
//! is counted as already-present). `freshness_secs` is deliberately NOT in
//! the key: it changes every fetch by construction.
//!
//! Source conventions verified live (2026-11-15): `fromdate` carries no UTC
//! offset suffix — GDACS documents event times as UTC, so the adapter
//! normalizes `...T09:26:13` to `...T09:26:13Z` to satisfy the bridge's
//! RFC3339 rule, and records that convention here rather than silently
//! trusting it. The display name lives in `name` (`eventname` is empty).
//! Each event also carries a Polygon feature (the effect area): a Polygon
//! has no single position, so it is counted under its own refusal reason,
//! never coerced to a point.

use chrono::{DateTime, Utc};
use physis_geo::GeoObservation;
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "gdacs";
pub const LAYER: &str = "events";
/// Live-verified 2026-11-15 (EQ list returns a FeatureCollection).
pub const DEFAULT_URL: &str =
    "https://www.gdacs.org/gdacsapi/api/events/geteventlist/MAP?eventtype={eventtype}";

/// One parsed event, before identity validation.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub eventid: String,
    pub eventtype: String,
    pub lat: f64,
    pub lon: f64,
    /// The source's event time (ISO-ish, as carried by `fromdate`).
    pub fromdate: Option<String>,
    pub label: Option<String>,
}

/// Parse an event list. Returns (events, no-id-or-non-point count,
/// polygon count). Refusals are counted, never fatal: a Polygon feature
/// (the effect area) must not take the epicenter Points down with it.
pub fn parse_events(json: &str) -> Result<(Vec<Event>, usize, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let features = root
        .get("features")
        .and_then(Value::as_array)
        .ok_or("not a FeatureCollection: no `features` array")?;
    let mut out = Vec::with_capacity(features.len());
    let mut refused = 0usize;
    let mut refused_polygon = 0usize;
    for f in features {
        let Some(id) = f
            .pointer("/properties/eventid")
            .and_then(Value::as_i64)
            .map(|i| i.to_string())
            .or_else(|| {
                f.pointer("/properties/eventid")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        else {
            refused += 1;
            continue;
        };
        let eventtype = f
            .pointer("/properties/eventtype")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN")
            .to_string();
        if f.pointer("/geometry/type").and_then(Value::as_str) == Some("Polygon") {
            refused_polygon += 1;
            continue;
        }
        let (Some(coords), true) = (
            f.pointer("/geometry/coordinates").and_then(Value::as_array),
            f.pointer("/geometry/type").and_then(Value::as_str) == Some("Point"),
        ) else {
            refused += 1;
            continue;
        };
        let (Some(lon), Some(lat)) = (
            coords.first().and_then(Value::as_f64),
            coords.get(1).and_then(Value::as_f64),
        ) else {
            refused += 1;
            continue;
        };
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            refused += 1;
            continue;
        }
        out.push(Event {
            eventid: id,
            eventtype,
            lat,
            lon,
            fromdate: f
                .pointer("/properties/fromdate")
                .and_then(Value::as_str)
                .map(str::to_string),
            label: f
                .pointer("/properties/name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    f.pointer("/properties/eventname")
                        .and_then(Value::as_str)
                        .filter(|n| !n.is_empty())
                })
                .map(str::to_string),
        });
    }
    Ok((out, refused, refused_polygon))
}

/// Normalize a GDACS timestamp to RFC3339: the source writes UTC times
/// without an offset suffix. A timestamp that cannot be parsed as naive
/// UTC is refused, never passed through or guessed.
pub fn normalize_timestamp(raw: &str) -> Result<String, String> {
    if chrono::DateTime::parse_from_rfc3339(raw).is_ok() {
        return Ok(raw.to_string());
    }
    let naive = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S")
        .map_err(|e| format!("cannot parse GDACS timestamp {raw:?}: {e}"))?;
    Ok(format!("{}Z", naive.format("%Y-%m-%dT%H:%M:%S")))
}

/// The dedupe key: subject + event time + label.
pub fn content_key(subject: &str, fromdate: &str, label: &str) -> String {
    format!("{subject}|{fromdate}|{label}")
}

/// Build rows for events the log does not already hold, through the bridge.
/// The GeoObservation body carries the seq its carrying row will get.
/// Returns (rows, already_present, refused_identity).
pub fn to_rows(
    events: &[Event],
    existing: &[Observation],
    now: DateTime<Utc>,
    produced_by: &str,
) -> Result<(Vec<Observation>, usize, usize), String> {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if o.subject.starts_with(&format!("geo:{PROVIDER}:")) {
            if let Ok(body) = serde_json::from_str::<GeoObservation>(&o.body) {
                held.insert(content_key(
                    &o.subject,
                    &body.observed_at,
                    body.label.as_deref().unwrap_or(""),
                ));
            }
        }
    }
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut refused_identity = 0usize;
    let mut seq = existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0);
    for e in events {
        // The source's event time is the observed_at; it is normalized to
        // RFC3339 here (GDACS writes UTC without an offset suffix), and a
        // timestamp that cannot be normalized is a counted refusal — never
        // "unknown" passed through to the bridge.
        let observed_at = match &e.fromdate {
            Some(raw) => match normalize_timestamp(raw) {
                Ok(t) => t,
                Err(_) => {
                    refused_identity += 1;
                    continue;
                }
            },
            None => {
                refused_identity += 1;
                continue;
            }
        };
        let obj = GeoObservation {
            id: format!("{PROVIDER}:{}", e.eventid),
            layer: LAYER.to_string(),
            lat: e.lat,
            lon: e.lon,
            seq: 0,
            observed_at,
            freshness_secs: 0,
            label: e.label.clone(),
        };
        let subject = match physis_geo::bridge::canonical_subject(PROVIDER, &obj) {
            Ok(s) => s,
            Err(_) => {
                refused_identity += 1;
                continue;
            }
        };
        let key = content_key(
            &subject,
            &obj.observed_at,
            obj.label.as_deref().unwrap_or(""),
        );
        if held.contains(&key) {
            already += 1;
            continue;
        }
        held.insert(key);
        let mut obj = obj;
        obj.seq = seq;
        let body = serde_json::to_string(&obj)
            .map_err(|e| format!("cannot serialize GeoObservation: {e}"))?;
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = now;
        obs.seq = seq;
        seq += 1;
        obs.body = body;
        obs.produced_by = Some(produced_by.to_string());
        rows.push(obs);
    }
    Ok((rows, already, refused_identity))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","bbox":[-42.6,30.1,-42.6,30.1],
         "geometry":{"type":"Point","coordinates":[-42.6346,30.122]},
         "properties":{"eventtype":"EQ","eventid":12345,"eventname":"M 5.1 Atlantic",
                       "fromdate":"2026-11-15T06:12:00Z"}},
        {"type":"Feature","geometry":{"type":"Point","coordinates":[0.0,0.0]},
         "properties":{"eventname":"no id"}}
    ]}"#;

    #[test]
    fn parses_events_and_counts_id_less_features() {
        let (events, refused, polygons) = parse_events(FIXTURE).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(refused, 1);
        assert_eq!(polygons, 0);
        assert_eq!(events[0].eventid, "12345");
        assert_eq!(events[0].lat, 30.122);
    }

    #[test]
    fn polygon_features_are_refused_with_their_own_reason() {
        let with_polygon = format!(
            "{{\"type\":\"FeatureCollection\",\"features\":[{},{},{}]}}",
            r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{"eventid":1,"fromdate":"2026-11-15T05:15:02"}}"#,
            r#"{"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[1.0,2.0],[2.0,3.0],[1.0,2.0]]]},"properties":{"eventid":1,"fromdate":"2026-11-15T05:15:02"}}"#,
            r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[3.0,4.0]},"properties":{"eventid":2,"fromdate":"2026-11-15T05:15:02"}}"#
        );
        let (events, refused, polygons) = parse_events(&with_polygon).unwrap();
        assert_eq!(polygons, 1, "the polygon is counted under its own reason");
        assert_eq!(events.len(), 2, "the Points survive the polygon");
        assert_eq!(refused, 0);
    }

    #[test]
    fn gdacs_timestamps_are_normalized_to_rfc3339() {
        assert_eq!(
            normalize_timestamp("2026-11-14T09:26:13").unwrap(),
            "2026-11-14T09:26:13Z"
        );
        assert_eq!(
            normalize_timestamp("2026-11-14T09:26:13Z").unwrap(),
            "2026-11-14T09:26:13Z"
        );
        assert!(normalize_timestamp("not-a-time").is_err());
    }

    #[test]
    fn rows_are_bridge_valid_and_deduped_by_event_identity() {
        let (events, _, _) = parse_events(FIXTURE).unwrap();
        let now = Utc::now();
        let (first, already0, refused_id) = to_rows(&events, &[], now, "test").unwrap();
        assert_eq!(already0, 0);
        assert_eq!(refused_id, 0);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].subject, "geo:gdacs:events:gdacs:12345");
        let body: GeoObservation = serde_json::from_str(&first[0].body).unwrap();
        assert_eq!(
            physis_geo::bridge::canonical_subject(PROVIDER, &body).unwrap(),
            first[0].subject,
            "the engine must derive the same subject from the body"
        );
        let (second, already1, _) = to_rows(&events, &first, now, "test").unwrap();
        assert!(second.is_empty());
        assert_eq!(already1, 1);
    }
}

#[cfg(test)]
mod live_regression {
    use super::*;
    /// The exact shape the live 2026-11-15 feed returned, which refused all
    /// four Points as identity-refused while the fixture test passed.
    const LIVE: &str = r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[-177.8215,-19.5554]},"properties":{"eventtype":"EQ","eventid":1577445,"episodeid":1746718,"eventname":"","glide":"","name":"Earthquake in Fiji","fromdate":"2026-11-15T05:15:02"}}"#;

    #[test]
    fn the_live_feature_becomes_a_row() {
        let fc = format!(r#"{{"type":"FeatureCollection","features":[{LIVE}]}}"#);
        let (events, refused, polygons) = parse_events(&fc).unwrap();
        assert_eq!(polygons, 0);
        assert_eq!(refused, 0);
        assert_eq!(events.len(), 1);
        let (rows, already, refused_identity) = to_rows(&events, &[], Utc::now(), "test").unwrap();
        assert_eq!(refused_identity, 0, "the live feature must not be refused");
        assert_eq!(already, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "geo:gdacs:events:gdacs:1577445");
    }
}
