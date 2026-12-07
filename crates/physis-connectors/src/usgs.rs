//! The USGS earthquake adapter: the first end-to-end ingestion, built to
//! prove the pipeline with zero new parsing — `physis_geo::source::parse_usgs`
//! already exists and is fixture-tested. This module adds identity
//! validation, observation-row construction, and the receipt.
//!
//! Subject shape: the engine derives `geo:{provider}:{layer}:{native_id}`
//! from the provider and the report's own id (`bridge::canonical_subject`),
//! and `parse_usgs` sets `id = "usgs:{event_id}"` — so the subject is
//! `geo:usgs:quakes:usgs:{event_id}`. The doubled prefix is what the
//! existing machinery produces; consistency with the engine's derivation
//! matters more than aesthetics.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use physis_geo::source::parse_usgs;
use physis_geo::GeoObservation;
use physis_kernel::Observation;

pub const PROVIDER: &str = "usgs";
pub const LAYER: &str = "quakes";
/// USGS 1-day GeoJSON summary feed (live-verified 2026-11-15: FeatureCollection,
/// ~140 KB, well under the 4 MiB ceiling).
pub const DEFAULT_URL: &str =
    "https://earthquake.usgs.gov/earthquakes/feed/v1.0/summary/all_day.geojson";

/// What parsing produced, before emission decisions.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCounts {
    pub parsed: usize,
    pub skipped_by_parser: usize,
    pub refused_identity: usize,
}

/// Parse a USGS GeoJSON payload and build observation rows.
///
/// `next_seq` is the sequence the store will assign to the first appended
/// row; each row's `GeoObservation.seq` is set to the sequence its carrying
/// row will actually get, so the body never claims a sequence it does not
/// have. Identity is re-validated through the bridge even though the parser
/// already checked coordinates: the engine re-validates on read, and the
/// emitter refusing here means a bad row never reaches the log.
pub fn to_rows(
    payload: &str,
    next_seq: u64,
    now: DateTime<Utc>,
    produced_by: &str,
) -> Result<(Vec<Observation>, ParsedCounts), String> {
    let now_secs = now.timestamp();
    let ingested = parse_usgs(payload, 0, now_secs)?;
    let mut counts = ParsedCounts {
        parsed: ingested.objects.len(),
        skipped_by_parser: ingested.skipped,
        refused_identity: 0,
    };
    let mut rows = Vec::with_capacity(ingested.objects.len());
    for (i, mut obj) in ingested.objects.into_iter().enumerate() {
        obj.seq = next_seq.saturating_add(i as u64);
        let subject = match physis_geo::bridge::canonical_subject(PROVIDER, &obj) {
            Ok(s) => s,
            Err(_) => {
                counts.refused_identity += 1;
                continue;
            }
        };
        let body = serde_json::to_string(&obj)
            .map_err(|e| format!("cannot serialize GeoObservation: {e}"))?;
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.body = body;
        obs.produced_by = Some(produced_by.to_string());
        rows.push(obs);
    }
    Ok((rows, counts))
}

/// Refusal buckets for the receipt, from the parse counts.
pub fn refusal_map(counts: &ParsedCounts) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    if counts.skipped_by_parser > 0 {
        m.insert("skipped-by-parser".to_string(), counts.skipped_by_parser);
    }
    if counts.refused_identity > 0 {
        m.insert("identity-invalid".to_string(), counts.refused_identity);
    }
    m
}

/// Serialize a GeoObservation the way the engine's read path expects it
/// (used by tests to build fixtures without a network).
pub fn body_of(obj: &GeoObservation) -> String {
    serde_json::to_string(obj).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        // Minimal real-shaped FeatureCollection: one good event, one without
        // an id, one with a non-Point geometry.
        r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","id":"us6001abc","geometry":{"type":"Point","coordinates":[12.35,45.67,10.0]},
             "properties":{"mag":4.2,"place":"10 km NE of Verona","time":1700000000000}},
            {"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0,1.0]},"properties":{}},
            {"type":"Feature","id":"us6001def","geometry":{"type":"LineString","coordinates":[[1,2],[3,4]]},"properties":{}}
        ]}"#
        .to_string()
    }

    #[test]
    fn rows_carry_engine_derivable_subjects_and_matching_seqs() {
        let now = Utc::now();
        let (rows, counts) = to_rows(&fixture(), 41, now, "test").unwrap();
        assert_eq!(counts.parsed, 1, "only the Point event parses");
        assert_eq!(counts.skipped_by_parser, 2);
        assert_eq!(counts.refused_identity, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "geo:usgs:quakes:usgs:us6001abc");
        assert_eq!(rows[0].seq, 0, "rows carry the placeholder until appended");
        let body: GeoObservation = serde_json::from_str(&rows[0].body).unwrap();
        assert_eq!(body.id, "usgs:us6001abc");
        assert_eq!(body.layer, "quakes");
        assert_eq!(body.lat, 45.67);
        assert_eq!(body.lon, 12.35);
        // The engine derives the same subject from the body — the invariant
        // that makes ingestion and query agree.
        assert_eq!(
            physis_geo::bridge::canonical_subject(PROVIDER, &body).unwrap(),
            rows[0].subject
        );
    }

    #[test]
    fn seqs_are_assigned_from_next_seq_in_order() {
        let now = Utc::now();
        let two_good = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","id":"a","geometry":{"type":"Point","coordinates":[1.0,2.0,1.0]},"properties":{}},
            {"type":"Feature","id":"b","geometry":{"type":"Point","coordinates":[3.0,4.0,1.0]},"properties":{}}
        ]}"#;
        let (rows, _) = to_rows(two_good, 7, now, "test").unwrap();
        assert_eq!(rows.len(), 2);
        let b0: GeoObservation = serde_json::from_str(&rows[0].body).unwrap();
        let b1: GeoObservation = serde_json::from_str(&rows[1].body).unwrap();
        assert_eq!(b0.seq, 7);
        assert_eq!(b1.seq, 8);
    }

    #[test]
    fn malformed_payload_refuses_the_whole_run() {
        let err = to_rows("not json", 0, Utc::now(), "test").unwrap_err();
        assert!(
            err.contains("invalid JSON") || err.contains("invalid"),
            "{err}"
        );
    }

    #[test]
    fn refusal_map_omits_zero_buckets() {
        let now = Utc::now();
        let (_, counts) = to_rows(&fixture(), 0, now, "test").unwrap();
        let m = refusal_map(&counts);
        assert_eq!(m.get("skipped-by-parser"), Some(&2));
        assert!(
            !m.contains_key("identity-invalid"),
            "zero buckets stay absent"
        );
    }
}
