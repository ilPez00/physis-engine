//! Per-domain calibration (emergence.md: "predicted-vs-observed, tracked
//! per domain, gives you a trustworthy number for where the system is
//! reliable and where it fabricates... it lets you tell an operator 'good
//! to 0.4°C on weather, useless on supplier renewals' instead of a blanket
//! confidence").
//!
//! Every projection outcome lands append-only in the store's calibration
//! ledger; `calibrate` aggregates per domain. Honesty rules: the domain is
//! the subject's kind prefix — a naming convention, stated as such, not a
//! learned classifier; unverifiable outcomes count in the denominator of
//! trust (they are recorded, never dropped); a domain with no scored
//! outcomes has no hit rate — absent, not zero.

use physis_store::log::StorePaths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

/// One projection outcome, as the world scored it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    /// UTC timestamp, RFC 3339.
    pub at: String,
    /// The projected subject, e.g. `fx:ECB/EURUSD:rate`.
    pub subject: String,
    /// The domain: the subject's kind prefix (before the first `:`). A
    /// naming convention, not a classifier.
    pub domain: String,
    pub predicted: f64,
    pub measured: f64,
    /// Tolerance the verdict was scored against (percent).
    pub tolerance_pct: f64,
    /// `hit` | `miss` | `unverifiable`.
    pub verdict: String,
    /// Relative error |measured-predicted| / max(|predicted|, epsilon),
    /// when the outcome was scored.
    pub rel_error: Option<f64>,
}

fn ledger_path(paths: &StorePaths) -> PathBuf {
    paths.root.join("calibration.jsonl")
}

/// The domain of a subject: its kind prefix. `fx:ECB/EURUSD:rate` → `fx`.
/// Subjects without a prefix are honest about it: domain `unprefixed`.
pub fn domain_of(subject: &str) -> String {
    match subject.split(':').next() {
        Some(d) if !d.is_empty() && subject.contains(':') => d.to_string(),
        _ => "unprefixed".to_string(),
    }
}

/// Append one outcome. Append-only: the ledger is the evidence.
pub fn log_outcome(paths: &StorePaths, o: &Outcome) -> std::io::Result<()> {
    std::fs::create_dir_all(&paths.root)?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ledger_path(paths))?;
    let mut line = serde_json::to_string(o).expect("Outcome serializes");
    line.push('\n');
    f.write_all(line.as_bytes())
}

/// Load every recorded outcome, oldest first.
pub fn load_outcomes(paths: &StorePaths) -> Vec<Outcome> {
    let Ok(text) = std::fs::read_to_string(ledger_path(paths)) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// One domain's earned reliability number.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainCalibration {
    pub domain: String,
    /// Every recorded outcome, including unverifiable ones — they count.
    pub outcomes: usize,
    pub hits: usize,
    pub misses: usize,
    pub unverifiable: usize,
    /// hits / (hits + misses); `None` when nothing was ever scored. A
    /// domain with no scored outcomes has no hit rate — absent, not zero.
    pub hit_rate: Option<f64>,
    /// Mean relative error over scored outcomes.
    pub mean_abs_rel_error: Option<f64>,
}

/// Aggregate the ledger per domain, worst hit rate first (the operator
/// reads the failure surface top-down); unscored domains last, by name.
pub fn calibrate(events: &[Outcome]) -> Vec<DomainCalibration> {
    let mut by_domain: BTreeMap<String, Vec<&Outcome>> = BTreeMap::new();
    for e in events {
        by_domain.entry(e.domain.clone()).or_default().push(e);
    }
    let mut out: Vec<DomainCalibration> = by_domain
        .into_iter()
        .map(|(domain, evs)| {
            let hits = evs.iter().filter(|e| e.verdict == "hit").count();
            let misses = evs.iter().filter(|e| e.verdict == "miss").count();
            let unverifiable = evs.iter().filter(|e| e.verdict == "unverifiable").count();
            let scored = evs.iter().filter_map(|e| e.rel_error).collect::<Vec<_>>();
            let n = scored.len();
            DomainCalibration {
                domain,
                outcomes: evs.len(),
                hits,
                misses,
                unverifiable,
                hit_rate: if hits + misses > 0 {
                    Some(hits as f64 / (hits + misses) as f64)
                } else {
                    None
                },
                mean_abs_rel_error: if n > 0 {
                    Some(scored.iter().sum::<f64>() / n as f64)
                } else {
                    None
                },
            }
        })
        .collect();
    out.sort_by(|a, b| {
        a.hit_rate
            .unwrap_or(2.0)
            .total_cmp(&b.hit_rate.unwrap_or(2.0))
            .then(a.domain.cmp(&b.domain))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(subject: &str, verdict: &str, rel_error: Option<f64>) -> Outcome {
        Outcome {
            at: "2026-11-16T10:00:00Z".into(),
            subject: subject.into(),
            domain: domain_of(subject),
            predicted: 10.0,
            measured: 10.1,
            tolerance_pct: 5.0,
            verdict: verdict.into(),
            rel_error,
        }
    }

    #[test]
    fn domain_is_the_kind_prefix_and_unprefixed_is_honest() {
        assert_eq!(domain_of("fx:ECB/EURUSD:rate"), "fx");
        assert_eq!(domain_of("weather:station-3:temp"), "weather");
        assert_eq!(domain_of("no-prefix-here"), "unprefixed");
        assert_eq!(domain_of(":empty"), "unprefixed");
    }

    #[test]
    fn unverifiable_counts_in_the_denominator_of_trust() {
        let events = vec![
            o("weather:a:temp", "hit", Some(0.01)),
            o("weather:a:temp", "unverifiable", None),
            o("weather:a:temp", "unverifiable", None),
        ];
        let c = &calibrate(&events)[0];
        assert_eq!(c.outcomes, 3);
        assert_eq!(c.unverifiable, 2);
        assert_eq!(
            c.hit_rate,
            Some(1.0),
            "scored 1/1; unverifiables recorded, not dropped"
        );
        assert_eq!(c.mean_abs_rel_error, Some(0.01));
    }

    #[test]
    fn a_domain_with_no_scored_outcomes_has_no_hit_rate() {
        let events = vec![o("supplier:acme:renewal", "unverifiable", None)];
        let c = &calibrate(&events)[0];
        assert_eq!(c.hit_rate, None, "absent, not zero");
        assert_eq!(c.mean_abs_rel_error, None);
    }

    #[test]
    fn worst_hit_rate_first_unscored_last() {
        let events = vec![
            o("good:1:x", "hit", Some(0.01)),
            o("good:2:x", "hit", Some(0.02)),
            o("bad:1:x", "miss", Some(0.5)),
            o("unscored:1:x", "unverifiable", None),
        ];
        let c = calibrate(&events);
        assert_eq!(c[0].domain, "bad");
        assert_eq!(c[1].domain, "good");
        assert_eq!(c[2].domain, "unscored");
    }

    #[test]
    fn the_ledger_is_append_only_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths {
            root: dir.path().to_path_buf(),
        };
        log_outcome(&paths, &o("fx:a:rate", "hit", Some(0.001))).unwrap();
        log_outcome(&paths, &o("fx:b:rate", "miss", Some(0.2))).unwrap();
        let loaded = load_outcomes(&paths);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].verdict, "miss");
    }
}
