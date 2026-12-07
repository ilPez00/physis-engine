//! The openFDA adapter (`api.fda.gov`, no auth, 240 req/min per IP without
//! a key) — structured drug labeling. The hospital line's public reference
//! data: what a labeled drug says, never who takes it.
//!
//! Identity: the label's `set_id` (`ext:openfda:drug:{set_id}`). Labels
//! are versioned by the source's own `effective_time` (YYYYMMDD), which is
//! the dedupe key component — a new label version is a new row, the same
//! version is already-present.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "openfda";
pub const LAYER: &str = "drug";
/// Live-verified 2026-11-15 (aspirin search returns labeled results).
pub const DEFAULT_URL: &str = "https://api.fda.gov/drug/label.json?limit={limit}&search={search}";

/// One parsed label.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub set_id: String,
    pub effective_time: String,
    pub brand_name: Option<String>,
    pub generic_name: Option<String>,
    pub manufacturer_name: Option<String>,
}

/// Parse a label search response. A result without a set_id cannot be
/// identified — counted refusal, never a generated id.
pub fn parse_labels(json: &str) -> Result<(Vec<Label>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let results = root
        .get("results")
        .and_then(Value::as_array)
        .ok_or("not an openFDA response: no `results` array")?;
    let mut out = Vec::with_capacity(results.len());
    let mut refused = 0usize;
    for r in results {
        let Some(set_id) = r.get("set_id").and_then(Value::as_str) else {
            refused += 1;
            continue;
        };
        let first = |field: &str| {
            r.pointer(&format!("/openfda/{field}/0"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        out.push(Label {
            set_id: set_id.to_string(),
            effective_time: r
                .get("effective_time")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            brand_name: first("brand_name"),
            generic_name: first("generic_name"),
            manufacturer_name: first("manufacturer_name"),
        });
    }
    Ok((out, refused))
}

/// The dedupe key: subject + the label's own version (effective_time).
pub fn content_key(subject: &str, effective_time: &str) -> String {
    format!("{subject}|{effective_time}")
}

/// Build rows for labels the log does not already hold.
pub fn to_rows(
    labels: &[Label],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if let Some(version) = o.props.get("effective_time") {
            held.insert(content_key(&o.subject, version));
        }
    }
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut seq = existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0);
    for l in labels {
        let subject = format!("ext:{PROVIDER}:{LAYER}:{}", l.set_id);
        if !held.insert(content_key(&subject, &l.effective_time)) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = vec![("effective_time".to_string(), l.effective_time.clone())];
        if let Some(b) = &l.brand_name {
            props.push(("brand_name".to_string(), b.clone()));
        }
        if let Some(g) = &l.generic_name {
            props.push(("generic_name".to_string(), g.clone()));
        }
        if let Some(m) = &l.manufacturer_name {
            props.push(("manufacturer_name".to_string(), m.clone()));
        }
        obs.props = props.into_iter().collect();
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"meta":{"results":{"total":3}},
        "results":[
            {"set_id":"0b6912c4-5c8b-4e35-b3cf-11e2aaeb6d2b","effective_time":"20260301",
             "openfda":{"brand_name":["ASPIRIN"],"generic_name":["ASPIRIN"],
                        "manufacturer_name":["BAYER"]}},
            {"set_id":"x","effective_time":"20260101"},
            {"effective_time":"20260101"}
        ]}"#;

    #[test]
    fn parses_labels_and_counts_set_id_less_results() {
        let (labels, refused) = parse_labels(FIXTURE).unwrap();
        assert_eq!(labels.len(), 2);
        assert_eq!(refused, 1);
        assert_eq!(labels[0].brand_name, Some("ASPIRIN".to_string()));
        assert_eq!(labels[0].effective_time, "20260301");
    }

    #[test]
    fn dedupe_is_per_label_version() {
        let (labels, _) = parse_labels(FIXTURE).unwrap();
        let at = Utc::now();
        let (first, already0) = to_rows(&labels, &[], at, "test");
        assert_eq!(already0, 0);
        assert_eq!(
            first[0].subject,
            "ext:openfda:drug:0b6912c4-5c8b-4e35-b3cf-11e2aaeb6d2b"
        );
        // A new label version of the same set_id is a NEW row.
        let mut updated = labels[0].clone();
        updated.effective_time = "20260601".to_string();
        let (second, already1) = to_rows(&[updated], &first, at, "test");
        assert_eq!(second.len(), 1, "a new version is a new row");
        assert_eq!(already1, 0);
        // The same version is already-present.
        let (_, already2) = to_rows(&labels, &first, at, "test");
        assert_eq!(already2, 2);
    }
}
