//! Claims as edges: give a casefile's conclusions a place in the world.
//!
//! A casefile records claims ("Italy GDP 2025 = … USD", source S-WB-API-001)
//! and the observations it rests on. Without an edge, no retraction can ever
//! say a claim was lost: `RETRACTION-FINDING.md` measured exactly that
//! (`affected=0`). This module is the pure function that turns a casefile into
//! derived [`Relation`]s — `claim:<id> DERIVED_FROM <observation subject>` with
//! the observation's seq as the only justification.
//!
//! Rules, in the spirit of the rest of the tree:
//! - a claim is linked only when its geography, period, indicator **and
//!   reported value** all match an observation that exists in the snapshot;
//!   ambiguity (two candidate observations) is a skip, not a guess;
//! - two observation families answer: a WorldBank macro subject
//!   (`ext:worldbank:macro:<geo>:<indicator>`) and a Comext trade observation
//!   whose props carry reporter/partner/product/flow/indicator/period. A trade
//!   claim's geography is a flow (`IT -> US`), which no macro subject can name;
//! - the justification is the observation seq — never a synthesis;
//! - every skip is counted with its reason, so a reader sees the gap instead of
//!   an implied completeness.

use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

use crate::engine::Snapshot;

/// Outcome of turning a casefile into edges.
#[derive(Debug, Clone, Default)]
pub struct ClaimEdgeReport {
    pub edges: Vec<Relation>,
    pub claims_seen: usize,
    pub claims_linked: usize,
    /// (claim id, why it was skipped)
    pub skipped: Vec<(String, String)>,
}

/// Candidate indicator codes a claim's text names inside parentheses, in text
/// order.
///
/// A trade claim reads "Italy exports (flow 2) … (VALUE_IN_EUROS)." — two
/// parenthesised tokens of which only the second is a code. Taking the first
/// group unconditionally (the earlier rule) reported every such claim as
/// codeless, so this returns all plausible codes and lets the snapshot decide.
/// A token qualifies when it is at least six characters of uppercase letters,
/// digits, '.' or '_' and contains a '.' or '_': "(flow 2)" and "(US)" do not.
fn indicator_candidates(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(')') else { break };
        let code = after[..close].trim();
        let looks_like_code = code.len() >= 6
            && code
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '.' || c == '_')
            && (code.contains('.') || code.contains('_'));
        if looks_like_code && !out.iter().any(|c| c == code) {
            out.push(code.to_string());
        }
        rest = &after[close + 1..];
    }
    out
}

/// Geography written as a directed trade flow, e.g. `IT -> US`.
fn trade_dims(geography: &str) -> Option<(&str, &str)> {
    let (reporter, partner) = geography.split_once("->")?;
    let (reporter, partner) = (reporter.trim(), partner.trim());
    (!reporter.is_empty() && !partner.is_empty()).then_some((reporter, partner))
}

/// The HS heading a claim names, as digits (`8481 (context …)` → `8481`).
fn hs_digits(hs: &str) -> Option<String> {
    let digits: String = hs.chars().take_while(|c| c.is_ascii_digit()).collect();
    (digits.len() >= 4).then_some(digits)
}

/// Observations whose WorldBank macro subject names this country and indicator
/// for this period.
fn macro_hits(snap: &Snapshot, geography: &str, period: &str, indicator: &str) -> Vec<u64> {
    let needle = format!(":macro:{geography}:{indicator}");
    snap.observations
        .iter()
        .filter(|o| o.subject.contains(&needle))
        .filter(|o| {
            let p = &o.props;
            p.get("period").is_some_and(|v| v == period)
                || (p.get("period").is_none() && o.body.contains(period))
        })
        .map(|o| o.seq)
        .collect()
}

/// Observations whose Comext props name this flow, product, indicator and
/// period. Every dimension must match; a missing prop is a non-match.
fn comext_hits(
    snap: &Snapshot,
    reporter: &str,
    partner: &str,
    product: &str,
    period: &str,
    indicator: &str,
) -> Vec<u64> {
    snap.observations
        .iter()
        .filter(|o| o.subject.contains(":comext:"))
        .filter(|o| {
            let p = &o.props;
            p.get("reporter").is_some_and(|v| v == reporter)
                && p.get("partner").is_some_and(|v| v == partner)
                && p.get("product").is_some_and(|v| v == product)
                && p.get("period").is_some_and(|v| v == period)
                && p.get("indicator").is_some_and(|v| v == indicator)
        })
        .map(|o| o.seq)
        .collect()
}

/// A claim may state a value the observation must corroborate. A value that is
/// absent on either side is not checked — absence is not disagreement.
fn value_agrees(
    claim_value: Option<f64>,
    props: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let claim_value = claim_value?;
    let raw = props.get("value")?;
    let Ok(observed) = raw.parse::<f64>() else {
        return Some(format!("observation value `{raw}` is not a number"));
    };
    let tolerance = 1e-9 * claim_value.abs().max(1.0);
    ((observed - claim_value).abs() > tolerance)
        .then(|| format!("observation reports {raw} but the claim states {claim_value}"))
}

/// Turn a casefile JSON document into derived claim edges against `snap`.
pub fn claims_as_edges(casefile_json: &str, snap: &Snapshot) -> Result<ClaimEdgeReport, String> {
    let doc: serde_json::Value =
        serde_json::from_str(casefile_json).map_err(|e| format!("casefile is not JSON: {e}"))?;
    let claims = doc
        .get("claims")
        .and_then(|c| c.as_array())
        .ok_or_else(|| "casefile has no claims array".to_string())?;

    let mut report = ClaimEdgeReport::default();
    for claim in claims {
        report.claims_seen += 1;
        let id = claim.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let text = claim.get("claim").and_then(|v| v.as_str()).unwrap_or("");
        let geography = claim
            .get("geography")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let period = claim.get("period").and_then(|v| v.as_str()).unwrap_or("");
        if geography.is_empty() || period.is_empty() {
            report.skipped.push((
                id.to_string(),
                "claim names no geography/period".to_string(),
            ));
            continue;
        }
        // A multi-year derived metric rests on several observations, not one;
        // naming any single seq would overstate what the claim rests on. Checked
        // before the indicator scan: a CAGR states no code, and "no code" would
        // hide the real reason it cannot link.
        if period.contains('-') || claim.get("value").is_some_and(|v| v.is_object()) {
            report.skipped.push((
                id.to_string(),
                format!(
                    "derived metric over period `{period}`: no single observation justifies it"
                ),
            ));
            continue;
        }
        let candidates = indicator_candidates(text);
        if candidates.is_empty() {
            report.skipped.push((
                id.to_string(),
                "claim text names no indicator code in parentheses".to_string(),
            ));
            continue;
        }
        let hs = claim.get("hs").and_then(|v| v.as_str()).unwrap_or("");
        let claim_value = claim.get("value").and_then(|v| v.as_f64());
        let mut hits: Vec<u64> = Vec::new();
        let mut tried: Vec<String> = Vec::new();
        for indicator in &candidates {
            let found = match trade_dims(geography).zip(hs_digits(hs)) {
                Some(((reporter, partner), product)) => {
                    tried.push(format!(
                        "comext {reporter}->{partner}/HS{product} {indicator} {period}"
                    ));
                    comext_hits(snap, reporter, partner, &product, period, indicator)
                }
                None => {
                    tried.push(format!("{geography}/{indicator}/{period}"));
                    macro_hits(snap, geography, period, indicator)
                }
            };
            hits.extend(found);
        }
        hits.sort_unstable();
        hits.dedup();
        let seq = match hits.as_slice() {
            [seq] => *seq,
            [] => {
                report.skipped.push((
                    id.to_string(),
                    format!("no observation matches {}", tried.join(" or ")),
                ));
                continue;
            }
            many => {
                report.skipped.push((
                    id.to_string(),
                    format!(
                        "{} observations match {}: ambiguous, refusing to pick one",
                        many.len(),
                        tried.join(" or ")
                    ),
                ));
                continue;
            }
        };
        // Matching dims can still be the wrong row when the casefile's value
        // disagrees: that is a contradiction to report, not a link to make.
        if let Some(obs) = snap.observations.iter().find(|o| o.seq == seq) {
            if let Some(why) = value_agrees(claim_value, &obs.props) {
                report.skipped.push((
                    id.to_string(),
                    format!("seq {seq} matches the dims but {why}"),
                ));
                continue;
            }
        }
        let subject = snap
            .observations
            .iter()
            .find(|o| o.seq == seq)
            .map(|o| o.subject.clone())
            .unwrap_or_default();
        report.edges.push(Relation {
            source: EntityId(format!("claim:{id}")),
            predicate: RelationType::DerivedFrom,
            target: EntityId(subject.clone()),
            confidence: 1.0,
            provenance: vec![seq],
            derivation: Some(format!(
                "casefile claim {id} rests on observation seq {seq}"
            )),
            temporal: TemporalValidity::permanent(),
        });
        report.claims_linked += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::Observation;

    fn snap_with(rows: &[(u64, &str, &str, &str)]) -> Snapshot {
        let mut obs = Vec::new();
        for (seq, country, indicator, period) in rows {
            let mut o = Observation::new(
                "connector:worldbank",
                format!("ext:worldbank:macro:{country}:{indicator}"),
            );
            o.seq = *seq;
            o.props.insert("country".into(), country.to_string());
            o.props.insert("indicator".into(), indicator.to_string());
            o.props.insert("period".into(), period.to_string());
            obs.push(o);
        }
        crate::engine::build_snapshot(&obs, None, None)
    }

    fn casefile(claims: &str) -> String {
        format!(r#"{{"claims":[{claims}]}}"#)
    }

    #[test]
    fn a_claim_linking_to_exactly_one_observation_becomes_a_derived_edge() {
        let snap = snap_with(&[(7, "DEU", "NY.GDP.MKTP.CD", "2025")]);
        let doc = casefile(
            r#"{"id":"C3","claim":"Germany GDP (NY.GDP.MKTP.CD) 2025","geography":"DEU","period":"2025"}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_seen, 1);
        assert_eq!(rep.claims_linked, 1);
        assert!(rep.skipped.is_empty());
        let edge = &rep.edges[0];
        assert_eq!(edge.source.0, "claim:C3");
        assert_eq!(edge.predicate, RelationType::DerivedFrom);
        assert!(
            edge.derivation.is_some(),
            "a linked claim is a derived edge"
        );
        assert_eq!(
            edge.provenance,
            vec![7],
            "the justification is the observation seq"
        );
    }

    #[test]
    fn a_claim_with_no_matching_observation_is_skipped_with_its_reason() {
        let snap = snap_with(&[(7, "DEU", "NY.GDP.MKTP.CD", "2025")]);
        let doc = casefile(
            r#"{"id":"C9","claim":"France GDP (NY.GDP.MKTP.CD) 2025","geography":"FRA","period":"2025"}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        assert_eq!(rep.skipped.len(), 1);
        assert_eq!(rep.skipped[0].0, "C9");
        assert!(rep.skipped[0].1.contains("no observation matches"));
    }

    #[test]
    fn ambiguity_is_refused_not_guessed() {
        let snap = snap_with(&[
            (7, "DEU", "NY.GDP.MKTP.CD", "2025"),
            (9, "DEU", "NY.GDP.MKTP.CD", "2025"),
        ]);
        let doc = casefile(
            r#"{"id":"C3","claim":"Germany GDP (NY.GDP.MKTP.CD) 2025","geography":"DEU","period":"2025"}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        assert!(rep.skipped[0].1.contains("ambiguous"));
    }

    #[test]
    fn a_claim_without_an_indicator_code_is_skipped() {
        let snap = snap_with(&[(7, "DEU", "NY.GDP.MKTP.CD", "2025")]);
        let doc = casefile(
            r#"{"id":"C1","claim":"Italy looks promising","geography":"ITA","period":"2025"}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        assert!(rep.skipped[0].1.contains("no indicator code"));
    }

    fn snap_with_comext(rows: &[(u64, &str, &str, &str, &str)]) -> Snapshot {
        // (seq, reporter, partner, period, value)
        let mut obs = Vec::new();
        for (seq, reporter, partner, period, value) in rows {
            let mut o = Observation::new(
                "eurostat:comext-ds045409",
                format!("ext:eurostat:comext:{reporter}:{partner}:HS8481:VALUE_IN_EUROS"),
            );
            o.seq = *seq;
            o.props.insert("dataset".into(), "DS-045409".into());
            o.props.insert("reporter".into(), reporter.to_string());
            o.props.insert("partner".into(), partner.to_string());
            o.props.insert("product".into(), "8481".into());
            o.props.insert("flow".into(), "2".into());
            o.props.insert("indicator".into(), "VALUE_IN_EUROS".into());
            o.props.insert("period".into(), period.to_string());
            o.props.insert("value".into(), value.to_string());
            obs.push(o);
        }
        crate::engine::build_snapshot(&obs, None, None)
    }

    /// A Comext trade claim names its flow in the first parenthesised token and
    /// its indicator in the second; it must link through the observation's
    /// dims *and* corroborate the value.
    #[test]
    fn a_comext_trade_claim_links_through_its_dims_and_value() {
        let snap = snap_with_comext(&[(47, "IT", "US", "2022", "859322210")]);
        let doc = casefile(
            r#"{"id":"C9","claim":"Italy exports (flow 2) of HS 8481 to United States (US) in 2022: 859,322,210 EUR (VALUE_IN_EUROS).","geography":"IT -> US","period":"2022","hs":"8481","value":859322210}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 1, "skipped: {:?}", rep.skipped);
        assert!(rep.skipped.is_empty());
        assert_eq!(rep.edges[0].source.0, "claim:C9");
        assert_eq!(rep.edges[0].provenance, vec![47]);
        assert!(rep.edges[0].target.0.contains(":comext:IT:US:HS8481"));
    }

    /// The dims are not enough: an observation that matches every dimension but
    /// reports a different value is a contradiction, and a contradiction is
    /// never turned into a justification.
    #[test]
    fn a_comext_claim_whose_value_disagrees_is_skipped_not_linked() {
        let snap = snap_with_comext(&[(47, "IT", "US", "2022", "859322210")]);
        let doc = casefile(
            r#"{"id":"C9","claim":"Italy exports (flow 2) of HS 8481 to United States (US) in 2022: 1 EUR (VALUE_IN_EUROS).","geography":"IT -> US","period":"2022","hs":"8481","value":1}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        assert_eq!(rep.skipped.len(), 1);
        let why = &rep.skipped[0].1;
        assert!(
            why.contains("matches the dims but") && why.contains("states 1"),
            "the skip must name the contradiction: {why}"
        );
    }

    /// A CAGR over four years rests on four observations; linking it to one
    /// would claim a precision the casefile does not have.
    #[test]
    fn a_multi_year_derived_metric_is_skipped_rather_than_resting_on_one_year() {
        let snap = snap_with_comext(&[(47, "IT", "US", "2022", "859322210")]);
        let doc = casefile(
            r#"{"id":"C21","claim":"Italy HS 8481 exports to United States (US): CAGR 2022-2025 +13.75% (VALUE_IN_EUROS).","geography":"IT -> US","period":"2022-2025","hs":"8481","value":{"2025_eur":961176595}}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        let why = &rep.skipped[0].1;
        assert!(
            why.contains("no single observation"),
            "the skip must say why a range cannot link: {why}"
        );
    }

    /// Two observations with the same dims (a revision, say) are an ambiguity:
    /// the report says so instead of picking the first.
    #[test]
    fn two_comext_rows_with_the_same_dims_are_ambiguous_not_picked() {
        let snap = snap_with_comext(&[
            (47, "IT", "US", "2022", "859322210"),
            (52, "IT", "US", "2022", "859322210"),
        ]);
        let doc = casefile(
            r#"{"id":"C9","claim":"Italy exports (flow 2) of HS 8481 to United States (US) in 2022: 859,322,210 EUR (VALUE_IN_EUROS).","geography":"IT -> US","period":"2022","hs":"8481","value":859322210}"#,
        );
        let rep = claims_as_edges(&doc, &snap).expect("parses");
        assert_eq!(rep.claims_linked, 0);
        assert!(rep.skipped[0].1.contains("ambiguous"));
    }
}
