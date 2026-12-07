//! The PubMed adapter (NCBI E-utilities, no auth at the polite 3 req/s
//! tier). Citation search: a query returns PMIDs, the source-native ids.
//!
//! Identity: the PMID is the subject (`ext:pubmed:{pmid}`); dedupe by
//! subject, so re-running a query appends only new citations. The query
//! term is recorded in the props — the row carries how it was found.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "pubmed";
pub const LAYER: &str = "citations";
pub const DEFAULT_URL: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esearch.fcgi?db=pubmed&retmode=json&retmax={retmax}&term={term}";

/// One parsed search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Citation {
    pub pmid: String,
    pub term: String,
    pub count: u64,
}

/// Parse an esearch JSON response (`retmode=json`). The idlist is the
/// result; the count is the total the query matched.
pub fn parse_search(json: &str, term: &str) -> Result<Vec<Citation>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let result = root
        .get("esearchresult")
        .ok_or("not an esearch JSON response")?;
    let count = result
        .get("count")
        .and_then(Value::as_str)
        .and_then(|c| c.parse::<u64>().ok())
        .ok_or("esearchresult.count is missing or not numeric")?;
    let ids = result
        .get("idlist")
        .and_then(Value::as_array)
        .ok_or("esearchresult.idlist is missing")?;
    Ok(ids
        .iter()
        .filter_map(|v| v.as_str())
        .map(|pmid| Citation {
            pmid: pmid.to_string(),
            term: term.to_string(),
            count,
        })
        .collect())
}

/// Build rows for citations the log does not already hold (dedupe by
/// subject; the PMID is the identity).
pub fn to_rows(
    citations: &[Citation],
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
    for c in citations {
        let subject = format!("ext:{PROVIDER}:{LAYER}:{}", c.pmid);
        if held.contains(subject.as_str()) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        obs.props = [
            ("term", c.term.clone()),
            ("query_count", format!("{}", c.count)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"esearchresult":{"count":"25256","idlist":["39654617","39650000"]}}"#;

    #[test]
    fn parses_ids_and_the_query_count() {
        let hits = parse_search(FIXTURE, "sepsis").unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].pmid, "39654617");
        assert_eq!(hits[0].count, 25256);
        assert_eq!(hits[0].term, "sepsis");
    }

    #[test]
    fn dedupe_by_pmid() {
        let hits = parse_search(FIXTURE, "sepsis").unwrap();
        let at = Utc::now();
        let (first, _already0) = to_rows(&hits, &[], at, "test");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].subject, "ext:pubmed:citations:39654617");
        let (second, already1) = to_rows(&hits, &first, at, "test");
        assert!(second.is_empty());
        assert_eq!(already1, 2);
    }
}
