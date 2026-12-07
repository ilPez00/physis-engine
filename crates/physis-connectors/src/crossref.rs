//! The Crossref adapter (`api.crossref.org`, no auth; the polite pool is a
//! named User-Agent with a mailto). Scholarly works metadata: 188M works,
//! DOIs as source-native identity.
//!
//! Identity: the DOI is the subject (`ext:crossref:{doi}`); a work already
//! in the log is deduped by subject, so re-running a query appends only new
//! works.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "crossref";
pub const LAYER: &str = "works";
/// Live-verified 2026-11-15 (188,767,911 total works).
pub const DEFAULT_URL: &str = "https://api.crossref.org/works?rows={rows}&query={query}";

/// One parsed work.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    pub doi: String,
    pub title: String,
    /// The source's issued date, first part (year) when present.
    pub year: Option<String>,
    pub container: Option<String>,
}

/// Parse a works list. A work without a DOI cannot be identified — counted
/// refusal, never a generated id.
pub fn parse_works(json: &str) -> Result<(Vec<Work>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let items = root
        .pointer("/message/items")
        .and_then(Value::as_array)
        .ok_or("not a Crossref works response: no message.items")?;
    let mut out = Vec::with_capacity(items.len());
    let mut refused = 0usize;
    for item in items {
        let Some(doi) = item.get("DOI").and_then(Value::as_str) else {
            refused += 1;
            continue;
        };
        let title = item
            .pointer("/title/0")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let year = item
            .pointer("/issued/date-parts/0/0")
            .and_then(Value::as_i64)
            .map(|y| y.to_string());
        let container = item
            .pointer("/container-title/0")
            .and_then(Value::as_str)
            .map(str::to_string);
        out.push(Work {
            doi: doi.to_string(),
            title,
            year,
            container,
        });
    }
    Ok((out, refused))
}

/// Build rows for works the log does not already hold (dedupe by subject).
pub fn to_rows(
    works: &[Work],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let held: std::collections::BTreeSet<&str> =
        existing.iter().map(|o| o.subject.as_str()).collect();
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut seq = existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0);
    for w in works {
        let subject = format!("ext:{PROVIDER}:{LAYER}:{}", w.doi);
        if held.contains(subject.as_str()) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = vec![
            ("title".to_string(), w.title.clone()),
            ("doi".to_string(), w.doi.to_uppercase()),
        ];
        if let Some(y) = &w.year {
            props.push(("year".to_string(), y.clone()));
        }
        if let Some(c) = &w.container {
            props.push(("container".to_string(), c.clone()));
        }
        obs.props = props.into_iter().collect();
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"status":"ok","message":{
        "total-results":188767911,
        "items":[
            {"DOI":"10.1038/s41586-026-0001-x","title":["A real work"],
             "issued":{"date-parts":[[2026,3,1]]},"container-title":["Nature"]},
            {"title":["no doi here"]}
        ]}}"#;

    #[test]
    fn parses_works_and_counts_doi_less_items() {
        let (works, refused) = parse_works(FIXTURE).unwrap();
        assert_eq!(works.len(), 1);
        assert_eq!(refused, 1);
        assert_eq!(works[0].doi, "10.1038/s41586-026-0001-x");
        assert_eq!(works[0].year, Some("2026".to_string()));
    }

    #[test]
    fn dedupe_by_subject() {
        let (works, _) = parse_works(FIXTURE).unwrap();
        let at = Utc::now();
        let (first, _already0) = to_rows(&works, &[], at, "test");
        assert_eq!(first.len(), 1);
        assert_eq!(
            first[0].subject,
            "ext:crossref:works:10.1038/s41586-026-0001-x"
        );
        let (second, already1) = to_rows(&works, &first, at, "test");
        assert!(second.is_empty());
        assert_eq!(already1, 1);
    }
}
