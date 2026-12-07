//! The World Bank macro-indicator adapter (`api.worldbank.org/v2`, no auth).
//! Annual country indicators — GDP, inflation, population, energy use.
//!
//! Identity: the *series* is the subject (`ext:worldbank:{country}:{indicator}`);
//! each fetch appends one row per data point the response carries, with the
//! source's own year in the props. A `null` value in the response is a
//! counted refusal ("no data for that year"), never a zero and never a
//! guessed interpolation.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "worldbank";
pub const LAYER: &str = "macro";
pub const DEFAULT_URL: &str =
    "https://api.worldbank.org/v2/country/{country}/indicator/{indicator}?format=json&per_page={per_page}";

/// One parsed data point.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroPoint {
    pub country_iso3: String,
    pub indicator: String,
    /// The source's own period label (a year, as the source writes it).
    pub period: String,
    pub value: f64,
}

/// Parse a World Bank v2 response: `[meta, data]`, data rows carry
/// `indicator.id`, `countryiso3code`, `date`, `value` (nullable).
pub fn parse_series(json: &str) -> Result<(Vec<MacroPoint>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rows = root
        .get(1)
        .and_then(Value::as_array)
        .ok_or("not a World Bank v2 response: no data array at index 1")?;
    let mut out = Vec::with_capacity(rows.len());
    let mut refused = 0usize;
    for row in rows {
        let indicator = row
            .pointer("/indicator/id")
            .and_then(Value::as_str)
            .ok_or("a data row has no indicator.id")?;
        let country = row
            .get("countryiso3code")
            .and_then(Value::as_str)
            .ok_or("a data row has no countryiso3code")?;
        let period = row
            .get("date")
            .and_then(Value::as_str)
            .ok_or("a data row has no date")?;
        match row.get("value").and_then(Value::as_f64) {
            Some(value) => out.push(MacroPoint {
                country_iso3: country.to_string(),
                indicator: indicator.to_string(),
                period: period.to_string(),
                value,
            }),
            None => refused += 1,
        }
    }
    Ok((out, refused))
}

/// One observation row per data point; the series is the subject.
pub fn to_rows(
    points: &[MacroPoint],
    next_seq: u64,
    at: DateTime<Utc>,
    produced_by: &str,
) -> Vec<Observation> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut obs = Observation::new(
                format!("connector:{PROVIDER}"),
                format!("ext:{PROVIDER}:{LAYER}:{}:{}", p.country_iso3, p.indicator),
            );
            obs.at = at;
            obs.seq = next_seq.saturating_add(i as u64);
            obs.produced_by = Some(produced_by.to_string());
            obs.props = [
                ("period", p.period.clone()),
                ("value", format!("{}", p.value)),
                ("indicator", p.indicator.clone()),
                ("country", p.country_iso3.clone()),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            obs
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"[
        {"page":1,"pages":33,"per_page":2,"total":66,"lastupdated":"2026-11-11"},
        [
            {"indicator":{"id":"FP.CPI.TOTL.ZG","value":"Inflation, consumer prices (annual %)"},
             "country":{"id":"IT","value":"Italy"},"countryiso3code":"ITA",
             "date":"2025","value":1.5316735709312,"decimal":1},
            {"indicator":{"id":"FP.CPI.TOTL.ZG","value":"Inflation, consumer prices (annual %)"},
             "country":{"id":"IT","value":"Italy"},"countryiso3code":"ITA",
             "date":"2024","value":null,"decimal":1}
        ]
    ]"#;

    #[test]
    fn parses_dated_points_and_counts_nulls() {
        let (points, refused) = parse_series(FIXTURE).unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(refused, 1, "a null value is a counted refusal");
        assert_eq!(points[0].period, "2025");
        assert_eq!(points[0].country_iso3, "ITA");
        assert_eq!(points[0].indicator, "FP.CPI.TOTL.ZG");
    }

    #[test]
    fn rows_are_series_keyed() {
        let (points, _) = parse_series(FIXTURE).unwrap();
        let rows = to_rows(&points, 3, Utc::now(), "test");
        assert_eq!(rows[0].subject, "ext:worldbank:macro:ITA:FP.CPI.TOTL.ZG");
        assert_eq!(rows[0].props["period"], "2025");
        assert_eq!(rows[0].seq, 3);
    }

    #[test]
    fn non_v2_payload_is_refused_by_name() {
        let err = parse_series("[1,2]").unwrap_err();
        assert!(err.contains("data array"), "{err}");
    }
}
