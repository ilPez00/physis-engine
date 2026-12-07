//! The NOAA Space Weather Prediction Center adapter (`services.swpc.noaa.gov`,
//! no auth). Space weather drives HF-propagation and infrastructure risk:
//! the Kp index is the geomagnetic activity measure the ham-radio line and
//! grid-risk `attribute` chains both consume.
//!
//! Identity: the *product* is the subject (`ext:swpc:space:{product}`);
//! each fetch appends one row per sample the product window carries, keyed
//! by the source's own `time_tag`. The feed returns a rolling window, so
//! row-level dedupe against the existing log is what prevents churn —
//! samples already recorded are counted, not re-appended.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "swpc";
pub const LAYER: &str = "space";
/// Live-verified 2026-11-15: 3-hourly planetary K-index, rolling window.
pub const DEFAULT_URL: &str = "https://services.swpc.noaa.gov/products/noaa-planetary-k-index.json";
pub const DEFAULT_PRODUCT: &str = "noaa-planetary-k-index";

/// One parsed sample.
#[derive(Debug, Clone, PartialEq)]
pub struct KpSample {
    pub time_tag: String,
    pub kp: f64,
    /// Running a-index, when the product carries it.
    pub a_running: Option<f64>,
}

/// Parse the product array. A sample without a numeric Kp is a counted
/// refusal, never a zero.
pub fn parse_kp(json: &str) -> Result<(Vec<KpSample>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rows = root.as_array().ok_or("not a SWPC product array")?;
    let mut out = Vec::with_capacity(rows.len());
    let mut refused = 0usize;
    for row in rows {
        let time_tag = row
            .get("time_tag")
            .and_then(Value::as_str)
            .ok_or("a sample has no time_tag")?;
        match row.get("Kp").and_then(Value::as_f64) {
            Some(kp) => out.push(KpSample {
                time_tag: time_tag.to_string(),
                kp,
                a_running: row.get("a_running").and_then(Value::as_f64),
            }),
            None => refused += 1,
        }
    }
    Ok((out, refused))
}

/// The dedupe key: subject plus the sample's own time tag.
pub fn content_key(subject: &str, time_tag: &str) -> String {
    format!("{subject}|{time_tag}")
}

/// Build rows for the samples the log does not already hold.
pub fn to_rows(
    samples: &[KpSample],
    product: &str,
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if let Some(tag) = o.props.get("time_tag") {
            held.insert(content_key(&o.subject, tag));
        }
    }
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut seq = next_seq_hint(existing);
    for s in samples {
        let subject = format!("ext:{PROVIDER}:{LAYER}:{product}");
        if !held.insert(content_key(&subject, &s.time_tag)) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        obs.props = [
            ("time_tag", s.time_tag.clone()),
            ("kp", format!("{}", s.kp)),
            (
                "a_running",
                s.a_running.map_or_else(String::new, |a| format!("{a}")),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        rows.push(obs);
    }
    (rows, already)
}

fn next_seq_hint(existing: &[Observation]) -> u64 {
    existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"[
        {"time_tag":"2026-11-08T00:00:00","Kp":5.00,"a_running":48,"station_count":8},
        {"time_tag":"2026-11-08T03:00:00","Kp":3.33,"a_running":18,"station_count":8},
        {"time_tag":"2026-11-08T06:00:00","Kp":null,"station_count":7}
    ]"#;

    #[test]
    fn parses_samples_and_counts_null_kp() {
        let (samples, refused) = parse_kp(FIXTURE).unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(refused, 1);
        assert_eq!(samples[0].kp, 5.0);
        assert_eq!(samples[0].a_running, Some(48.0));
    }

    #[test]
    fn dedupe_skips_samples_the_log_already_holds() {
        let (samples, _) = parse_kp(FIXTURE).unwrap();
        let at = Utc::now();
        let (first, already0) = to_rows(&samples, DEFAULT_PRODUCT, &[], at, "test");
        assert_eq!(already0, 0);
        assert_eq!(first.len(), 2);
        // Simulate the log holding one of them: rebuild from first run's rows.
        let (second, already1) = to_rows(&samples, DEFAULT_PRODUCT, &first, at, "test");
        assert_eq!(already1, 2, "both samples are now already-present");
        assert!(second.is_empty());
    }

    #[test]
    fn rows_are_product_keyed_with_the_source_time() {
        let (samples, _) = parse_kp(FIXTURE).unwrap();
        let (rows, _) = to_rows(&samples, DEFAULT_PRODUCT, &[], Utc::now(), "test");
        assert_eq!(rows[0].subject, "ext:swpc:space:noaa-planetary-k-index");
        assert_eq!(rows[0].props["time_tag"], "2026-11-08T00:00:00");
        assert_eq!(rows[0].props["kp"], "5");
    }
}
