//! The SEC EDGAR XBRL adapter (`data.sec.gov`, no auth, named User-Agent
//! required). One company concept (CIK + us-gaap tag) per fetch; each fact
//! is a dated, accession-cited row.
//!
//! Identity: the concept is the subject (`ext:sec-edgar:{cik}:{tag}`); each
//! row is one reported fact with its period, form and accession number in
//! the props — the citation that makes the number checkable at the source.
//! A fact missing its period end or value is a counted refusal, never a
//! zero and never dropped silently.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "sec-edgar";
pub const LAYER: &str = "company";
pub const DEFAULT_URL: &str =
    "https://data.sec.gov/api/xbrl/companyconcept/{cik}/us-gaap/{tag}.json";

/// The 10-digit zero-padded CIK the API paths require.
pub fn cik_path_id(cik: u64) -> String {
    format!("CIK{cik:010}")
}

pub fn url_for(cik: u64, tag: &str) -> String {
    DEFAULT_URL
        .replace("{cik}", &cik_path_id(cik))
        .replace("{tag}", tag)
}

/// One parsed fact.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub cik: u64,
    pub tag: String,
    /// The unit key the source filed the values under (e.g. `USD`).
    pub unit: String,
    pub start: Option<String>,
    pub end: String,
    pub val: i64,
    pub form: String,
    pub accn: String,
    pub filed: String,
}

/// Parse a companyconcept response. Refusals are counted per reason; a row
/// missing `end` or a numeric `val` cannot become a fact.
pub fn parse_concept(json: &str) -> Result<(Vec<Fact>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let cik = root
        .get("cik")
        .and_then(Value::as_u64)
        .ok_or("response `cik` is missing")?;
    let tag = root
        .get("tag")
        .and_then(Value::as_str)
        .ok_or("response `tag` is missing")?
        .to_string();
    let units = root
        .get("units")
        .and_then(Value::as_object)
        .ok_or("response `units` is missing or not an object")?;
    let mut out = Vec::new();
    let mut refused = 0usize;
    for (unit, rows) in units {
        let Some(rows) = rows.as_array() else {
            refused += 1;
            continue;
        };
        for row in rows {
            let end = row.get("end").and_then(Value::as_str);
            let val = row.get("val").and_then(Value::as_i64);
            let (Some(end), Some(val)) = (end, val) else {
                refused += 1;
                continue;
            };
            out.push(Fact {
                cik,
                tag: tag.clone(),
                unit: unit.clone(),
                start: row.get("start").and_then(Value::as_str).map(str::to_string),
                end: end.to_string(),
                val,
                form: row
                    .get("form")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                accn: row
                    .get("accn")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                filed: row
                    .get("filed")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
            });
        }
    }
    Ok((out, refused))
}

/// One observation row per fact; the concept is the subject, the props cite
/// the filing.
pub fn to_rows(
    facts: &[Fact],
    next_seq: u64,
    at: DateTime<Utc>,
    produced_by: &str,
) -> Vec<Observation> {
    facts
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut obs = Observation::new(
                format!("connector:{PROVIDER}"),
                format!("ext:{PROVIDER}:{LAYER}:{}:{}", f.cik, f.tag),
            );
            obs.at = at;
            obs.seq = next_seq.saturating_add(i as u64);
            obs.produced_by = Some(produced_by.to_string());
            let mut props = vec![
                ("end".to_string(), f.end.clone()),
                ("val".to_string(), format!("{}", f.val)),
                ("unit".to_string(), f.unit.clone()),
                ("form".to_string(), f.form.clone()),
                ("accn".to_string(), f.accn.clone()),
                ("filed".to_string(), f.filed.clone()),
            ];
            if let Some(start) = &f.start {
                props.push(("start".to_string(), start.clone()));
            }
            obs.props = props.into_iter().collect();
            obs
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"cik":320193,"taxonomy":"us-gaap","tag":"Revenues","label":"Revenues",
        "units":{"USD":[
            {"start":"2015-09-27","end":"2016-09-24","val":215639000000,"fy":2018,"fp":"FY",
             "form":"10-K","accn":"0000320193-18-000145","filed":"2018-11-16"},
            {"end":"2016-09-24","val":null,"form":"10-K"}
        ]}}"#;

    #[test]
    fn parses_facts_and_counts_incomplete_rows() {
        let (facts, refused) = parse_concept(FIXTURE).unwrap();
        assert_eq!(refused, 1, "the null-valued row is a counted refusal");
        assert_eq!(facts.len(), 1);
        let f = &facts[0];
        assert_eq!(f.cik, 320193);
        assert_eq!(f.tag, "Revenues");
        assert_eq!(f.unit, "USD");
        assert_eq!(f.val, 215_639_000_000);
        assert_eq!(f.accn, "0000320193-18-000145");
    }

    #[test]
    fn cik_is_zero_padded_to_ten() {
        assert_eq!(cik_path_id(320193), "CIK0000320193");
    }

    #[test]
    fn rows_are_concept_keyed_and_cite_the_filing() {
        let (facts, _) = parse_concept(FIXTURE).unwrap();
        let rows = to_rows(&facts, 2, Utc::now(), "test");
        assert_eq!(rows[0].subject, "ext:sec-edgar:company:320193:Revenues");
        assert_eq!(rows[0].props["val"], "215639000000");
        assert_eq!(rows[0].props["form"], "10-K");
        assert_eq!(rows[0].props["start"], "2015-09-27");
        assert_eq!(rows[0].seq, 2);
    }

    #[test]
    fn missing_units_is_refused_by_name() {
        let err = parse_concept(r#"{"cik":1,"tag":"X"}"#).unwrap_err();
        assert!(err.contains("units"), "{err}");
    }
}
