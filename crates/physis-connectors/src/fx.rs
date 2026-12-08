//! The ECB foreign-exchange adapter via Frankfurter (`api.frankfurter.dev`,
//! the canonical domain — the older `.app` host redirects here). No auth,
//! ECB-backed reference rates.
//!
//! Identity: the currency *pair* is the subject (`ext:ecb-fx:{base}:{quote}`);
//! each fetch appends one dated row per quoted currency. A rate is a dated
//! fact — the date comes from the source (`date` field), never from the
//! fetch clock, so a historical query and a live query produce rows that
//! disagree only when the source disagrees with itself.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "ecb-fx";
pub const LAYER: &str = "fx";
/// Live-verified 2026-11-15 (the `.app` host 301s to this one).
pub const DEFAULT_URL: &str = "https://api.frankfurter.dev/v1/latest?base={base}&symbols={symbols}";

/// One parsed rate.
#[derive(Debug, Clone, PartialEq)]
pub struct FxRate {
    /// The source's own date for the rate (YYYY-MM-DD).
    pub date: String,
    pub base: String,
    pub quote: String,
    pub rate: f64,
}

/// Parse a Frankfurter response into one rate per quoted currency.
/// A missing or non-numeric rate is a counted refusal, not a zero.
pub fn parse_rates(json: &str) -> Result<(Vec<FxRate>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let date = root
        .get("date")
        .and_then(Value::as_str)
        .ok_or("response `date` is missing")?
        .to_string();
    let base = root
        .get("base")
        .and_then(Value::as_str)
        .ok_or("response `base` is missing")?
        .to_string();
    let rates = root
        .get("rates")
        .and_then(Value::as_object)
        .ok_or("response `rates` is missing or not an object")?;
    let mut out = Vec::with_capacity(rates.len());
    let mut refused = 0usize;
    for (quote, value) in rates {
        match value.as_f64() {
            Some(rate) => out.push(FxRate {
                date: date.clone(),
                base: base.clone(),
                quote: quote.clone(),
                rate,
            }),
            None => refused += 1,
        }
    }
    Ok((out, refused))
}

/// One observation row per rate; the pair is the subject, the props carry
/// the dated value.
pub fn to_rows(
    rates: &[FxRate],
    next_seq: u64,
    at: DateTime<Utc>,
    produced_by: &str,
) -> Vec<Observation> {
    rates
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut obs = Observation::new(
                format!("connector:{PROVIDER}"),
                format!("ext:{PROVIDER}:{LAYER}:{}:{}", r.base, r.quote),
            );
            obs.at = at;
            obs.seq = next_seq.saturating_add(i as u64);
            obs.produced_by = Some(produced_by.to_string());
            // Human-readable label prop for the fold: without it the
            // entity's label is the bare pair ("EUR:USD") and no rate
            // question can find it semantically (measured, world demo
            // 2026-12-08).
            obs.props = [
                (
                    "label",
                    format!("{}/{} = {} ({})", r.base, r.quote, r.rate, r.date),
                ),
                ("date", r.date.clone()),
                ("rate", format!("{}", r.rate)),
                ("base", r.base.clone()),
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

    const FIXTURE: &str =
        r#"{"amount":1.0,"base":"EUR","date":"2026-11-10","rates":{"CHF":0.9203,"USD":1.1214}}"#;

    #[test]
    fn parses_one_rate_per_quote_with_the_source_date() {
        let (rates, refused) = parse_rates(FIXTURE).unwrap();
        assert_eq!(refused, 0);
        assert_eq!(rates.len(), 2);
        assert_eq!(rates[0].date, "2026-11-10");
        assert_eq!(rates[0].base, "EUR");
        let usd = rates.iter().find(|r| r.quote == "USD").unwrap();
        assert_eq!(usd.rate, 1.1214);
    }

    #[test]
    fn non_numeric_rate_is_counted_not_zeroed() {
        let bad = FIXTURE.replace("1.1214", "null");
        let (rates, refused) = parse_rates(&bad).unwrap();
        assert_eq!(rates.len(), 1);
        assert_eq!(refused, 1);
    }

    #[test]
    fn rows_are_pair_keyed_with_sequential_seqs() {
        let (rates, _) = parse_rates(FIXTURE).unwrap();
        let rows = to_rows(&rates, 10, Utc::now(), "test");
        assert_eq!(rows[0].subject, "ext:ecb-fx:fx:EUR:CHF");
        assert_eq!(rows[1].subject, "ext:ecb-fx:fx:EUR:USD");
        assert_eq!(rows[0].seq, 10);
        assert_eq!(rows[1].seq, 11);
        assert_eq!(rows[1].props["rate"], "1.1214");
        assert_eq!(rows[1].props["date"], "2026-11-10");
    }
}
