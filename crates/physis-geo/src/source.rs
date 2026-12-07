//! Source parsers: turn one provider's JSON into [`GeoObservation`] values.
//!
//! Parsing is pure and separated from fetching on purpose. A parser can be
//! tested against a captured payload, so the gate never depends on the network
//! and a schema change shows up as a failing fixture rather than as an empty map.
//!
//! Nothing here interprets a feed beyond its own fields: an object with no
//! coordinates is skipped and counted, never placed at 0,0.

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

use crate::GeoObservation;

/// What one payload produced, including what it refused to place.
#[derive(Debug, Clone, PartialEq)]
pub struct Ingested {
    pub objects: Vec<GeoObservation>,
    /// Features present in the payload that could not become an object.
    pub skipped: usize,
}

/// One authorized World Monitor export row. Raw fields stay available as evidence,
/// not automatically asserted facts. Nothing here fetches or writes anything.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldMonitorEvent {
    pub report: GeoObservation,
    pub source_url: String,
    pub upstream_source: String,
    pub raw: Value,
}

/// Parse a saved `/api/bootstrap?tier=fast&public=1` response.
///
/// At most 4 MiB / 500 rows; malformed rows refuse the whole page before import.
/// `now_secs` is the caller's clock. Event age is NOT upstream refresh age: the
/// public bootstrap carries no source-health clock, so consumers must show unknown.
pub fn parse_worldmonitor(json: &str, now_secs: i64) -> Result<Vec<WorldMonitorEvent>, String> {
    if json.len() > 4 * 1024 * 1024 {
        return Err("World Monitor page exceeds 4 MiB".into());
    }
    if Utc.timestamp_opt(now_secs, 0).single().is_none() {
        return Err("invalid caller timestamp".into());
    }
    let root: Value = serde_json::from_str(json).map_err(|_| "invalid World Monitor JSON")?;
    if let Some(missing) = root.get("missing") {
        let missing = missing
            .as_array()
            .ok_or("invalid World Monitor missing-layer list")?;
        if missing
            .iter()
            .any(|value| value.as_str() == Some("earthquakes"))
        {
            return Err("World Monitor earthquake layer is unavailable".into());
        }
    }
    let rows = root
        .pointer("/data/earthquakes/earthquakes")
        .and_then(Value::as_array)
        .ok_or("World Monitor earthquake array is missing")?;
    if rows.len() > 500 {
        return Err("World Monitor earthquake page exceeds 500 rows".into());
    }
    let mut out = Vec::<WorldMonitorEvent>::with_capacity(rows.len());
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    for (index, row) in rows.iter().enumerate() {
        let invalid = || format!("invalid World Monitor earthquake row {}", index + 1);
        let id = row.get("id").and_then(Value::as_str).ok_or_else(invalid)?;
        let upstream = row
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        crate::bridge::subject_key(upstream, "quakes", id).map_err(|_| invalid())?;
        let lat = row
            .pointer("/location/latitude")
            .and_then(Value::as_f64)
            .ok_or_else(invalid)?;
        let lon = row
            .pointer("/location/longitude")
            .and_then(Value::as_f64)
            .ok_or_else(invalid)?;
        let ms = row
            .get("occurredAt")
            .and_then(Value::as_i64)
            .ok_or_else(invalid)?;
        let time = Utc.timestamp_millis_opt(ms).single().ok_or_else(invalid)?;
        let source_url = row
            .get("sourceUrl")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let authority = source_url
            .strip_prefix("https://")
            .and_then(|url| url.split(['/', '?', '#']).next())
            .ok_or_else(invalid)?;
        if authority.is_empty()
            || authority.contains('@')
            || source_url.len() > 2048
            || source_url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid());
        }
        let magnitude = match row.get("magnitude") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_f64()
                    .filter(|m| m.is_finite())
                    .ok_or_else(invalid)?,
            ),
        };
        let place = match row.get("place") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or_else(invalid)?),
        };
        let report = GeoObservation {
            id: format!("{upstream}:{id}"),
            layer: "quakes".into(),
            lat,
            lon,
            seq: 0, // The store assigns evidence sequence; source JSON never does.
            observed_at: time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            freshness_secs: ((now_secs as i128) - (time.timestamp() as i128)).max(0) as u64,
            label: match (magnitude, place) {
                (Some(m), Some(place)) => Some(format!("M{m:.1} {place}")),
                (Some(m), None) => Some(format!("M{m:.1}")),
                (None, Some(place)) => Some(place.into()),
                (None, None) => None,
            },
        };
        crate::bridge::canonical_subject("worldmonitor-public", &report).map_err(|_| invalid())?;
        let event = WorldMonitorEvent {
            report,
            source_url: source_url.into(),
            upstream_source: upstream.into(),
            raw: row.clone(),
        };
        if let Some(previous) = seen.get(&event.report.id) {
            if out[*previous] != event {
                return Err(format!(
                    "conflicting World Monitor identity at row {}",
                    index + 1
                ));
            }
        } else {
            seen.insert(event.report.id.clone(), out.len());
            out.push(event);
        }
    }
    Ok(out)
}

/// USGS earthquake summary feed (`FeatureCollection` of points).
///
/// `seq` is the log position this fetch is recorded at; every object in one
/// payload shares it, because they were observed together. `now_secs` is the
/// caller's clock — the parser never reads one.
pub fn parse_usgs(json: &str, seq: u64, now_secs: i64) -> Result<Ingested, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let features = root
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| "not a FeatureCollection: no `features` array".to_string())?;

    let mut objects = Vec::new();
    let mut skipped = 0usize;
    for feature in features {
        let Some(id) = feature.get("id").and_then(Value::as_str) else {
            skipped += 1;
            continue;
        };
        let geometry = feature.get("geometry");
        let is_point = geometry
            .and_then(|g| g.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Point");
        let coords = geometry
            .and_then(|g| g.get("coordinates"))
            .and_then(Value::as_array);
        let (Some(coords), true) = (coords, is_point) else {
            skipped += 1;
            continue;
        };
        let (Some(lon), Some(lat)) = (
            coords.first().and_then(Value::as_f64),
            coords.get(1).and_then(Value::as_f64),
        ) else {
            skipped += 1;
            continue;
        };
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            skipped += 1;
            continue;
        }
        let props = feature.get("properties");
        let magnitude = props.and_then(|p| p.get("mag")).and_then(Value::as_f64);
        let place = props
            .and_then(|p| p.get("place"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let event_ms = props.and_then(|p| p.get("time")).and_then(Value::as_i64);
        let observed_at = event_ms
            .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
            .unwrap_or_else(|| {
                Utc.timestamp_opt(now_secs, 0).single().map_or_else(
                    || "unknown".to_string(),
                    |t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                )
            });
        let freshness_secs = event_ms
            .map(|ms| ((now_secs as i128) - (ms as i128 / 1000)).max(0) as u64)
            .unwrap_or(0);

        objects.push(GeoObservation {
            // The feed's own event id, so the same quake is the same object on
            // every poll; the magnitude is a property, never part of identity.
            id: format!("usgs:{id}"),
            layer: "quakes".to_string(),
            lat,
            lon,
            seq,
            observed_at,
            freshness_secs,
            label: match (magnitude, place) {
                (Some(m), Some(p)) => Some(format!("M{m:.1} {p}")),
                (Some(m), None) => Some(format!("M{m:.1}")),
                (None, Some(p)) => Some(p),
                (None, None) => None,
            },
        });
    }
    Ok(Ingested { objects, skipped })
}

/// Timestamps as the feed writes them, for callers that need one without chrono.
pub fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD_MONITOR: &str = r#"{"data":{"earthquakes":{"earthquakes":[
        {"id":"same","source":"usgs","place":"Fixture coast","magnitude":4.5,
         "location":{"latitude":35.6,"longitude":139.7},"occurredAt":1762776000000,
         "sourceUrl":"https://earthquake.usgs.gov/earthquakes/eventpage/same"},
        {"id":"same","source":"nrcan","place":"Fixture inland","magnitude":3.1,
         "location":{"latitude":45.2,"longitude":-75.6},"occurredAt":1762776060000,
         "sourceUrl":"https://earthquakescanada.nrcan.gc.ca/event/same"}
    ]}},"missing":[]}"#;

    #[test]
    fn worldmonitor_saved_export_retains_upstream_ids_and_citations() {
        let rows = parse_worldmonitor(WORLD_MONITOR, 1_762_776_600).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].report.id, "usgs:same");
        assert_eq!(rows[1].report.id, "nrcan:same");
        assert_eq!(rows[0].report.layer, "quakes");
        assert_eq!((rows[0].report.lat, rows[0].report.lon), (35.6, 139.7));
        assert_eq!(rows[0].report.observed_at, "2025-11-10T12:00:00Z");
        assert_eq!(
            rows[0].report.freshness_secs, 600,
            "event age, not provider refresh age"
        );
        assert_eq!(
            rows[0].source_url,
            "https://earthquake.usgs.gov/earthquakes/eventpage/same"
        );
        assert_eq!(rows[0].upstream_source, "usgs");
        let revised =
            parse_worldmonitor(&WORLD_MONITOR.replace("4.5", "5.0"), 1_762_777_000).unwrap();
        assert_eq!(rows[0].report.id, revised[0].report.id);
        assert_ne!(rows[0].report.label, revised[0].report.label);
    }

    #[test]
    fn worldmonitor_missing_layer_or_malformed_row_is_not_empty_success() {
        assert!(parse_worldmonitor(r#"{"data":{},"missing":["earthquakes"]}"#, 0).is_err());
        assert!(parse_worldmonitor(&WORLD_MONITOR.replace("35.6", "135.6"), 0).is_err());
        assert!(parse_worldmonitor(&WORLD_MONITOR.replace("1762776000000", "null"), 0).is_err());
        assert!(
            parse_worldmonitor(&WORLD_MONITOR.replace("\"id\":\"same\"", "\"id\":\"\""), 0)
                .is_err()
        );
        assert!(parse_worldmonitor(
            &WORLD_MONITOR.replace("\"sourceUrl\"", "\"missingSourceUrl\""),
            0
        )
        .is_err());
        assert!(parse_worldmonitor("not JSON", 0).is_err());
        let empty = r#"{"data":{"earthquakes":{"earthquakes":[]}},"missing":[]}"#;
        assert!(parse_worldmonitor(empty, 0).unwrap().is_empty());
    }

    #[test]
    fn worldmonitor_bounds_duplicates_and_untrusted_citation_urls() {
        assert!(parse_worldmonitor(&" ".repeat(4 * 1024 * 1024 + 1), 0)
            .unwrap_err()
            .contains("4 MiB"));
        let mut page: Value = serde_json::from_str(WORLD_MONITOR).unwrap();
        let first = page["data"]["earthquakes"]["earthquakes"][0].clone();
        let rows = page["data"]["earthquakes"]["earthquakes"]
            .as_array_mut()
            .unwrap();
        rows.push(first.clone());
        assert_eq!(parse_worldmonitor(&page.to_string(), 0).unwrap().len(), 2);
        page["data"]["earthquakes"]["earthquakes"][2]["depthKm"] = serde_json::json!(99);
        assert!(parse_worldmonitor(&page.to_string(), 0)
            .unwrap_err()
            .contains("conflicting"));
        page["data"]["earthquakes"]["earthquakes"] = serde_json::json!(vec![first; 501]);
        assert!(parse_worldmonitor(&page.to_string(), 0)
            .unwrap_err()
            .contains("500"));
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://user:password@example.org/event",
        ] {
            let mut page: Value = serde_json::from_str(WORLD_MONITOR).unwrap();
            page["data"]["earthquakes"]["earthquakes"][0]["sourceUrl"] = serde_json::json!(url);
            assert!(parse_worldmonitor(&page.to_string(), 0).is_err());
        }
    }

    const PAYLOAD: &str = r#"{
      "type": "FeatureCollection",
      "features": [
        {"type":"Feature","id":"us7000abcd",
         "properties":{"mag":5.1,"place":"10 km S of Nowhere","time":1762776000000},
         "geometry":{"type":"Point","coordinates":[139.7,35.6,40.0]}},
        {"type":"Feature","id":"us7000abce",
         "properties":{"mag":2.0,"place":"Somewhere","time":1762776060000},
         "geometry":{"type":"Point","coordinates":[-118.2,34.1,8.0]}},
        {"type":"Feature","id":"us7000nocd",
         "properties":{"mag":3.0,"place":"No geometry","time":1762776060000}},
        {"type":"Feature","id":"us7000line",
         "properties":{"mag":3.0,"place":"A line","time":1762776060000},
         "geometry":{"type":"LineString","coordinates":[[0,0],[1,1]]}},
        {"type":"Feature",
         "properties":{"mag":4.0,"place":"No id","time":1762776060000},
         "geometry":{"type":"Point","coordinates":[10.0,10.0,5.0]}},
        {"type":"Feature","id":"us7000pole",
         "properties":{"mag":4.0,"place":"Off the globe","time":1762776060000},
         "geometry":{"type":"Point","coordinates":[0.0,120.0,5.0]}}
      ]
    }"#;

    #[test]
    fn places_points_and_counts_what_it_cannot_place() {
        let now = 1_762_776_600;
        let ingested = parse_usgs(PAYLOAD, 42, now).unwrap();
        assert_eq!(ingested.objects.len(), 2, "two valid points");
        assert_eq!(
            ingested.skipped, 4,
            "no geometry, a line, no id, bad latitude"
        );

        let first = &ingested.objects[0];
        assert_eq!(first.id, "usgs:us7000abcd");
        assert_eq!(first.layer, "quakes");
        assert_eq!((first.lat, first.lon), (35.6, 139.7));
        assert_eq!(first.seq, 42);
        assert_eq!(first.observed_at, "2025-11-10T12:00:00Z");
        assert_eq!(first.freshness_secs, 600);
        assert_eq!(first.label.as_deref(), Some("M5.1 10 km S of Nowhere"));
    }

    #[test]
    fn identity_comes_from_the_feed_id_not_the_magnitude() {
        let first = parse_usgs(PAYLOAD, 1, 1_762_776_600).unwrap();
        let revised = PAYLOAD.replace("\"mag\":5.1", "\"mag\":5.4");
        let second = parse_usgs(&revised, 2, 1_762_776_600).unwrap();
        assert_eq!(first.objects[0].id, second.objects[0].id);
        assert_ne!(first.objects[0].label, second.objects[0].label);
    }

    #[test]
    fn usgs_preserves_feed_milliseconds() {
        let payload = PAYLOAD.replace("1762776000000", "1762776000020");
        let parsed = parse_usgs(&payload, 1, 1_762_776_600).unwrap();
        assert_eq!(parsed.objects[0].observed_at, "2025-11-10T12:00:00.020Z");
        assert_eq!(parsed.objects[0].freshness_secs, 600);
    }

    #[test]
    fn a_future_event_time_does_not_produce_negative_freshness() {
        let payload = PAYLOAD.replace("1762776000000", "176277600000000");
        let ingested = parse_usgs(&payload, 1, 1_762_776_600).unwrap();
        assert_eq!(ingested.objects[0].freshness_secs, 0);
    }

    #[test]
    fn a_payload_that_is_not_a_feature_collection_is_refused() {
        let error = parse_usgs("{\"type\":\"Feature\"}", 1, 0).unwrap_err();
        assert!(error.contains("FeatureCollection"), "{error}");
        assert!(parse_usgs("not json", 1, 0).is_err());
    }

    #[test]
    fn an_empty_collection_is_valid_and_names_no_objects() {
        let ingested = parse_usgs("{\"features\":[]}", 7, 0).unwrap();
        assert!(ingested.objects.is_empty());
        assert_eq!(ingested.skipped, 0);
    }
}
