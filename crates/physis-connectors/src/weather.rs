//! The Open-Meteo weather adapter: the first plain-source (non-geo)
//! ingestion. A weather reading is not a moving object — the *location* is
//! the subject and each fetch appends a dated reading row with typed props.
//!
//! Identity: the requested coordinates rounded to 4 decimals (~11 m). The
//! source has no station ids for forecast points; it returns the resolved
//! grid cell, so two nearby requests may share a cell — that is the
//! source's resolution, recorded here as the identity, not guessed away.
//!
//! Props schema: the plain twin of the bridge's `canonical_subject` check —
//! the emitter refuses a row whose prop keys are not exactly the declared
//! set, so a consumer can check every prop a row claims to carry.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "open-meteo";
pub const LAYER: &str = "weather";
/// Live-verified 2026-11-15: current conditions with a units block.
pub const DEFAULT_URL: &str =
    "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,wind_speed_10m";

/// The declared prop keys. Exactly these, no more, no less.
pub const PROP_KEYS: &[&str] = &[
    "label",
    "temperature_2m",
    "wind_speed_10m",
    "units_temperature",
    "units_wind",
    "observed_at",
    "source_latitude",
    "source_longitude",
];

/// The stable native id for a requested location.
pub fn location_key(lat: f64, lon: f64) -> String {
    format!("{lat:.4},{lon:.4}")
}

pub fn url_for(lat: f64, lon: f64) -> String {
    DEFAULT_URL
        .replace("{lat}", &format!("{lat}"))
        .replace("{lon}", &format!("{lon}"))
}

/// One parsed reading, before it becomes a row.
#[derive(Debug, Clone, PartialEq)]
pub struct WeatherReading {
    pub temperature_2m: f64,
    pub wind_speed_10m: f64,
    pub units_temperature: String,
    pub units_wind: String,
    /// The source's own timestamp for the reading (ISO 8601).
    pub observed_at: String,
    /// The grid cell the source resolved, verbatim — evidence, not identity.
    pub source_latitude: f64,
    pub source_longitude: f64,
}

/// Parse a current-conditions response. Refusals name the problem; a
/// non-numeric reading is a refusal, never a zero.
pub fn parse_current(json: &str) -> Result<WeatherReading, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let current = root
        .get("current")
        .ok_or("no `current` object in the response")?;
    let temp = current
        .get("temperature_2m")
        .and_then(Value::as_f64)
        .ok_or("current.temperature_2m is missing or not a number")?;
    let wind = current
        .get("wind_speed_10m")
        .and_then(Value::as_f64)
        .ok_or("current.wind_speed_10m is missing or not a number")?;
    let units = root
        .get("current_units")
        .ok_or("no `current_units` object in the response")?;
    let unit_temp = units
        .get("temperature_2m")
        .and_then(Value::as_str)
        .ok_or("current_units.temperature_2m is missing")?;
    let unit_wind = units
        .get("wind_speed_10m")
        .and_then(Value::as_str)
        .ok_or("current_units.wind_speed_10m is missing")?;
    let time = current
        .get("time")
        .and_then(Value::as_str)
        .ok_or("current.time is missing")?;
    let lat = root
        .get("latitude")
        .and_then(Value::as_f64)
        .ok_or("response latitude is missing")?;
    let lon = root
        .get("longitude")
        .and_then(Value::as_f64)
        .ok_or("response longitude is missing")?;
    Ok(WeatherReading {
        temperature_2m: temp,
        wind_speed_10m: wind,
        units_temperature: unit_temp.to_string(),
        units_wind: unit_wind.to_string(),
        observed_at: time.to_string(),
        source_latitude: lat,
        source_longitude: lon,
    })
}

/// Build the observation row. Exactly one row per reading; props carry the
/// declared keys and nothing else.
pub fn to_row(
    reading: &WeatherReading,
    lat: f64,
    lon: f64,
    next_seq: u64,
    at: DateTime<Utc>,
    produced_by: &str,
) -> Observation {
    let mut obs = Observation::new(
        format!("connector:{PROVIDER}"),
        format!("ext:{PROVIDER}:{LAYER}:{}", location_key(lat, lon)),
    );
    obs.at = at;
    obs.seq = next_seq;
    obs.produced_by = Some(produced_by.to_string());
    // A human-readable label prop: the fold turns it into the entity's
    // label, and the semantic search lane sweeps labels — without it the
    // entity's label is the bare coordinate key ("37.5000,15.0000") and
    // no weather question can find the reading (measured on the world
    // demo 2026-12-08).
    obs.props = [
        (
            "label",
            format!(
                "weather at {:.4},{:.4}: {} {} , {} {} , observed {}",
                reading.source_latitude,
                reading.source_longitude,
                reading.temperature_2m,
                reading.units_temperature,
                reading.wind_speed_10m,
                reading.units_wind,
                reading.observed_at
            ),
        ),
        ("temperature_2m", format!("{}", reading.temperature_2m)),
        ("wind_speed_10m", format!("{}", reading.wind_speed_10m)),
        ("units_temperature", reading.units_temperature.clone()),
        ("units_wind", reading.units_wind.clone()),
        ("observed_at", reading.observed_at.clone()),
        ("source_latitude", format!("{}", reading.source_latitude)),
        ("source_longitude", format!("{}", reading.source_longitude)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    obs
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"latitude":45.449047,"longitude":10.974912,
        "current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"°C","wind_speed_10m":"km/h"},
        "current":{"time":"2026-11-15T08:30","temperature_2m":9.1,"wind_speed_10m":6.2}}"#;

    #[test]
    fn parses_the_live_shape() {
        let r = parse_current(FIXTURE).unwrap();
        assert_eq!(r.temperature_2m, 9.1);
        assert_eq!(r.units_temperature, "°C");
        assert_eq!(r.observed_at, "2026-11-15T08:30");
    }

    #[test]
    fn the_row_carries_a_readable_label_prop() {
        let r = parse_current(FIXTURE).unwrap();
        let row = to_row(&r, 45.449, 10.9749, 0, Utc::now(), "test");
        let label = row.props.get("label").expect("label prop");
        assert!(label.contains("9.1 °C"), "{label}");
        assert!(label.contains("6.2 km/h"), "{label}");
        assert!(label.contains("observed 2026-11-15T08:30"), "{label}");
    }

    #[test]
    fn non_numeric_reading_is_a_refusal_not_a_zero() {
        let bad = FIXTURE.replace("9.1", "null");
        let err = parse_current(&bad).unwrap_err();
        assert!(err.contains("temperature_2m"), "{err}");
    }

    #[test]
    fn identity_is_the_requested_location_stable_across_calls() {
        assert_eq!(location_key(45.44, 10.99), location_key(45.44, 10.99));
        assert_eq!(location_key(45.44, 10.99), "45.4400,10.9900");
    }

    #[test]
    fn row_props_are_exactly_the_declared_schema() {
        let r = parse_current(FIXTURE).unwrap();
        let row = to_row(&r, 45.44, 10.99, 5, Utc::now(), "test");
        assert_eq!(row.subject, "ext:open-meteo:weather:45.4400,10.9900");
        let keys: Vec<&str> = row.props.keys().map(String::as_str).collect();
        let mut expected = PROP_KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(keys, expected, "props must be exactly the declared set");
        assert_eq!(row.props["temperature_2m"], "9.1");
    }
}
