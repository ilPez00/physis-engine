//! Invariant discovery: a certified pattern becomes a stored invariant only
//! after it survives a holdout backtest.
//!
//! The gate is the point. `detect` summarises the series it was given, so
//! promoting that summary to "this is how the world behaves" without testing
//! it on unseen data would be circular. `physis_reasoning::backtest` splits the
//! series positionally (oldest in-sample, tail held out) and requires the
//! certified property — a numeric band or a closed tag set — to hold there.
//!
//! Storage is the observation log, not a new file: an invariant is a claim
//! about observed behaviour, and this system already has exactly one
//! append-only place claims live. Re-running discovery with an identical body
//! writes nothing (`unchanged`); a changed body appends a new version, which is
//! how every other versioned thing here behaves.
//!
//! An invariant is *evidence*, never an assertion the runtime enforces. Kernel
//! invariants (`physis_agent::invariants`) stay separate: those are gates that
//! pass or fail, these are claims that passed a test.

use physis_kernel::Observation;
use serde::Serialize;

use crate::Runtime;

/// Observation source for discovered invariants.
pub const INVARIANT_SOURCE: &str = "invariant";

/// Result of one discovery pass: the denominator and the per-series decisions.
#[derive(Debug, Clone, Serialize)]
pub struct InvariantReport {
    /// Distinct `(entity, predicate)` series examined. Always shown with the
    /// number that passed: "1 of 40" is a different claim from "1 of 1".
    pub tested: usize,
    pub candidates: Vec<InvariantCandidate>,
    /// Series whose holdout backtest passed (`k` in "k of n").
    pub passed: usize,
}

/// One discovery attempt, with the backtest that decided it.
#[derive(Debug, Clone, Serialize)]
pub struct InvariantCandidate {
    /// `<entity>|<predicate>` — the pattern key, also the observation subject.
    pub key: String,
    /// Absent for a series refused before it became a pattern.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern_id: Option<String>,
    /// `accepted` | `rejected` | `unchanged`
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Present only for a certified pattern; a refused series never got here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backtest: Option<physis_reasoning::Backtest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Body of a stored invariant. Stable text so identical discoveries compare
/// byte-for-byte; the backtest numbers ride along because a claim without its
/// test is a rumour.
pub fn invariant_body(
    pattern: &physis_reasoning::CertifiedPattern,
    backtest: &physis_reasoning::Backtest,
    series_tested: usize,
) -> String {
    format!(
        "{}\nbacktest: {} (in-sample {}, holdout {}, series tested {})",
        pattern.body, backtest.reason, backtest.in_sample, backtest.holdout, series_tested
    )
}

impl Runtime {
    /// Discover invariants from certified patterns, gated on a holdout test.
    ///
    /// Only `passed` backtests append an observation. A pattern whose holdout
    /// falsifies it is reported as `rejected` with the failing values; a raw
    /// series is `unsupported` (there is no invariant to test). Nothing is
    /// written for either.
    pub fn discover_invariants(
        &mut self,
        support: usize,
        min_holdout: usize,
        actor: &str,
    ) -> anyhow::Result<InvariantReport> {
        let (events, _) = physis_store::load_events(&self.paths.events());
        // Windowed: selection and fit see only the head of each series, so the
        // stored claim is not a summary of the data that validated it.
        let report = physis_reasoning::detect_windowed(&events, support.max(1), min_holdout.max(1));
        let tested = report.tested;
        let passed = report.certified.len();
        // Read the log, not the folded snapshot: the snapshot predates anything
        // this process appends, so it would make a second pass duplicate rows.
        let (observations, _) = physis_store::load_observations(&self.paths.observations());
        let mut existing: Vec<(String, String)> = observations
            .iter()
            .filter(|o| o.source.0 == INVARIANT_SOURCE)
            .map(|o| (o.subject.clone(), o.body.clone()))
            .collect();
        let mut out = Vec::new();
        for pattern in &report.certified {
            // The denominator enters the tolerance: a tail that passes alone
            // must fit far closer once many series were examined.
            // The windowed pass already required this; recomputing gives the
            // numbers the receipt quotes.
            let backtest =
                physis_reasoning::backtest_in_family(pattern, &events, min_holdout, tested);
            if !backtest.passed {
                // Unreachable through `detect_windowed`; kept so a future
                // caller cannot promote an unpassed series by skipping it.
                out.push(InvariantCandidate {
                    key: pattern.key.clone(),
                    pattern_id: Some(pattern.id.clone()),
                    status: "rejected".into(),
                    seq: None,
                    reason: Some(backtest.reason.clone()),
                    backtest: Some(backtest),
                });
                continue;
            }
            let body = invariant_body(pattern, &backtest, tested);
            if existing
                .iter()
                .any(|(subject, seen)| subject == &pattern.key && seen == &body)
            {
                out.push(InvariantCandidate {
                    key: pattern.key.clone(),
                    pattern_id: Some(pattern.id.clone()),
                    status: "unchanged".into(),
                    seq: None,
                    reason: None,
                    backtest: Some(backtest),
                });
                continue;
            }
            let mut obs = Observation::new(INVARIANT_SOURCE, pattern.key.clone())
                .with_body(body.clone())
                .by(actor);
            obs.props.insert("pattern_id".into(), pattern.id.clone());
            obs.props
                .insert("value_kind".into(), format!("{:?}", pattern.value_kind));
            obs.props
                .insert("in_sample".into(), backtest.in_sample.to_string());
            obs.props
                .insert("holdout".into(), backtest.holdout.to_string());
            obs.props.insert("series_tested".into(), tested.to_string());
            obs.props
                .insert("confidence".into(), format!("{:.3}", pattern.confidence));
            // The accepted interval/set is stored with the claim so a later
            // check re-evaluates against *this* band, not a refit.
            if let Some(band) = backtest.band {
                obs.props.insert("band_low".into(), band.low.to_string());
                obs.props.insert("band_high".into(), band.high.to_string());
            }
            if !backtest.tags.is_empty() {
                obs.props.insert("tags".into(), backtest.tags.join("|"));
            }
            let stored = physis_store::append_observation(&self.paths, obs)?;
            existing.push((pattern.key.clone(), body));
            out.push(InvariantCandidate {
                key: pattern.key.clone(),
                pattern_id: Some(pattern.id.clone()),
                status: "accepted".into(),
                seq: Some(stored.seq),
                reason: None,
                backtest: Some(backtest),
            });
        }
        // Every series the windowed pass refused, with the reason it gave.
        for cand in &report.candidates {
            let Some(reason) = cand.reason.clone() else {
                continue;
            };
            out.push(InvariantCandidate {
                key: cand.key.clone(),
                pattern_id: None,
                status: "rejected".into(),
                seq: None,
                backtest: None,
                reason: Some(reason),
            });
        }
        Ok(InvariantReport {
            tested,
            passed,
            candidates: out,
        })
    }

    /// Stored invariants, oldest first, as `(seq, subject, body, actor)`.
    ///
    /// Reads the log, not the folded snapshot: a snapshot is built at load, so
    /// it cannot see an invariant this process just appended.
    pub fn stored_invariants(&self) -> Vec<(u64, String, String, String)> {
        let (observations, _) = physis_store::load_observations(&self.paths.observations());
        observations
            .iter()
            .filter(|o| o.source.0 == INVARIANT_SOURCE)
            .map(|o| {
                (
                    o.seq,
                    o.subject.clone(),
                    o.body.clone(),
                    o.produced_by.clone().unwrap_or_default(),
                )
            })
            .collect()
    }
}

/// One stored invariant re-evaluated against the current log.
#[derive(Debug, Clone, Serialize)]
pub struct InvariantCheckItem {
    pub key: String,
    /// Observation seq of the stored claim (the newest row for this subject).
    pub claim_seq: u64,
    /// `pass` | `fail` | `unverifiable`
    pub status: String,
    pub detail: String,
    /// Event seqs of observed values that violate the stored claim.
    pub citations: Vec<u64>,
}

/// Result of checking every stored invariant.
#[derive(Debug, Clone, Serialize)]
pub struct InvariantCheckReport {
    pub checked: usize,
    pub passed: usize,
    pub failed: usize,
    pub unverifiable: usize,
    /// Claims an operator explicitly withdrew. Skipped, never counted as pass:
    /// a withdrawn claim is neither true nor false, it is retired.
    pub withdrawn: usize,
    pub items: Vec<InvariantCheckItem>,
}

impl Runtime {
    /// Check stored invariants through the loaded world's paths.
    ///
    /// Prefer [`check_at_root`] in a surface: this pays for `Runtime::load`
    /// without using the snapshot.
    pub fn check_invariants(&self) -> anyhow::Result<InvariantCheckReport> {
        check_at(&self.paths)
    }

    /// Emit the structural ratios that make this world self-observable.
    ///
    /// Every invariant feature up to now had no feedstock: `detect` reads
    /// `FactAdded` series, and this repository's event log only held delegate
    /// deltas. Counts are the wrong feed anyway — they only grow, and a growing
    /// series is never an invariant. Ratios are: call density per entity,
    /// symbols per file, tests per symbol, observations per entity.
    ///
    /// Callers pass `&self` after a fold, so these describe the world as just
    /// observed. Zero denominators skip the ratio instead of emitting `inf`,
    /// which no gate should ever see.
    pub fn record_world_metrics(&self) -> anyhow::Result<usize> {
        use physis_kernel::{ActorId, Delta, EntityId, Event, Fact, Mutation};

        let entities = self.snap.entities.len();
        let edges = self.snap.edges.len();
        let observations = self.snap.observations.len();
        let count_kind = |kind: &str| {
            self.snap
                .entities
                .values()
                .filter(|e| e.kind == kind)
                .count()
        };
        let files = count_kind("file");
        let symbols = count_kind("symbol");
        let tests = count_kind("test");

        // Per-package metrics (design: docs/plans/2026-11-09-per-package-metrics.md).
        // A whole-repo ratio is diluted by non-code mass (docs/recovery/**,
        // adapters/, fixtures), so a real code change moves it by ~0.001. Measure
        // the thing that moves: ratios per package (path prefix crates/<pkg>/ or
        // apps/<pkg>/), for packages large enough (>= 20 files) to not be noise.
        // Subject is `crate:<pkg>` so the series key becomes
        // `crate:<pkg>|<metric>` — one series per package per metric.
        let mut package_counts: std::collections::BTreeMap<String, (usize, usize, usize)> =
            std::collections::BTreeMap::new();
        for e in self.snap.entities.values() {
            let id = &e.id.0;
            let path = id.split_once(':').map(|x| x.1).unwrap_or(id);
            let pkg = if let Some(rest) = path.strip_prefix("crates/") {
                rest.split('/').next().map(|n| n.to_string())
            } else if let Some(rest) = path.strip_prefix("apps/") {
                rest.split('/').next().map(|n| n.to_string())
            } else {
                None
            };
            if let Some(pkg) = pkg {
                let entry = package_counts.entry(pkg).or_insert((0, 0, 0));
                match e.kind.as_str() {
                    "file" => entry.0 += 1,
                    "symbol" => entry.1 += 1,
                    "test" => entry.2 += 1,
                    _ => {}
                }
            }
        }

        let mut series: Vec<(String, String, f32)> = Vec::new();
        let mut push =
            |subject: &str, predicate: &'static str, numerator: usize, denominator: usize| {
                if denominator > 0 {
                    series.push((
                        subject.to_string(),
                        predicate.to_string(),
                        numerator as f32 / denominator as f32,
                    ));
                }
            };
        push("world", "edges_per_entity", edges, entities);
        push("world", "symbols_per_file", symbols, files);
        push("world", "tests_per_symbol", tests, symbols);
        push("world", "observations_per_entity", observations, entities);

        // Per-package series (>= 20 files).
        for (pkg, (pf, ps, pt)) in &package_counts {
            if *pf < 20 {
                continue;
            }
            let subject = format!("crate:{}", pkg);
            push(&subject, "symbols_per_file", *ps, *pf);
            push(&subject, "tests_per_symbol", *pt, *ps);
        }
        if series.is_empty() {
            return Ok(0);
        }

        let events: Vec<Event> = series
            .into_iter()
            .map(|(subject, predicate, value)| Event {
                seq: 0,
                at: chrono::Utc::now(),
                actor: ActorId("watcher:metrics".into()),
                cause: "observe".into(),
                delta: Delta {
                    base_revision: None,
                    mutations: vec![Mutation::FactAdded {
                        fact: Fact {
                            subject: EntityId(subject),
                            predicate,
                            object: format!("{value:.3}"),
                            confidence: 1.0,
                            derived_from: Vec::new(),
                            method: Some("world-metrics".into()),
                        },
                    }],
                },
                evidence: Vec::new(),
                provenance: None,
            })
            .collect();
        Ok(physis_store::append_events(&self.paths, events)?.len())
    }

    /// Retire a stored invariant by appending a withdrawal row.
    ///
    /// Append-only, same as `primitive retire`: the claim stays in history, the
    /// newest row for the subject says `withdrawn` with the operator's reason,
    /// and [`Runtime::check_invariants`] skips it afterwards. This exists
    /// because a gate you cannot clear without editing history is a gate people
    /// turn off: a claim that can never hold again must be *retirable*, and the
    /// retraction is itself recorded.
    pub fn withdraw_invariant(&self, key: &str, note: &str, actor: &str) -> anyhow::Result<u64> {
        let (observations, _) = physis_store::load_observations(&self.paths.observations());
        let newest = observations
            .iter()
            .filter(|o| o.source.0 == INVARIANT_SOURCE && o.subject == key)
            .max_by_key(|o| o.seq);
        match newest {
            None => anyhow::bail!("no stored invariant for `{key}`"),
            Some(row) if row.props.get("status").map(String::as_str) == Some("withdrawn") => {
                anyhow::bail!("invariant `{key}` is already withdrawn (seq {})", row.seq)
            }
            Some(_) => {}
        }
        let mut obs = Observation::new(INVARIANT_SOURCE, key)
            .with_body(format!("withdrawn: {note}"))
            .by(actor);
        obs.props.insert("status".into(), "withdrawn".into());
        let stored = physis_store::append_observation(&self.paths, obs)?;
        Ok(stored.seq)
    }
}

/// Re-evaluate every stored invariant against the logs, without folding a world.
///
/// The check reads two append-only logs; the snapshot is not an input. A surface
/// that only wants the verdict must use this instead of `Runtime::load` — on
/// this repo the fold costs ~20 s and the check needs none of it.
pub fn check_at(paths: &physis_store::StorePaths) -> anyhow::Result<InvariantCheckReport> {
    use physis_kernel::Mutation;

    let (observations, _) = physis_store::load_observations(&paths.observations());
    let mut claims: std::collections::BTreeMap<&str, &Observation> =
        std::collections::BTreeMap::new();
    for obs in &observations {
        if obs.source.0 == INVARIANT_SOURCE {
            claims.insert(&obs.subject, obs);
        }
    }
    // Nothing stored: skip the event scan. A world with no claims has no check
    // to run, and on a 1.4 M-row log that scan is not free.
    if claims.is_empty() {
        return Ok(InvariantCheckReport {
            checked: 0,
            passed: 0,
            failed: 0,
            unverifiable: 0,
            withdrawn: 0,
            items: Vec::new(),
        });
    }

    let (events, _) = physis_store::load_events(&paths.events());
    let mut series: std::collections::BTreeMap<String, Vec<(u64, String)>> =
        std::collections::BTreeMap::new();
    for ev in &events {
        for m in &ev.delta.mutations {
            if let Mutation::FactAdded { fact } = m {
                series
                    .entry(format!("{}|{}", fact.subject.0, fact.predicate))
                    .or_default()
                    .push((ev.seq, fact.object.clone()));
            }
        }
    }

    let mut items = Vec::new();
    for (key, claim) in &claims {
        let low = claim
            .props
            .get("band_low")
            .and_then(|v| v.parse::<f32>().ok());
        let high = claim
            .props
            .get("band_high")
            .and_then(|v| v.parse::<f32>().ok());
        let tags: Option<Vec<&str>> = claim.props.get("tags").map(|v| v.split('|').collect());
        let values = series.get(*key);
        if claim.props.get("status").map(String::as_str) == Some("withdrawn") {
            items.push(InvariantCheckItem {
                key: (*key).to_string(),
                claim_seq: claim.seq,
                status: "withdrawn".to_string(),
                detail: claim.body.clone(),
                citations: Vec::new(),
            });
            continue;
        }
        let item = |status: &str, detail: String, citations: Vec<u64>| InvariantCheckItem {
            key: (*key).to_string(),
            claim_seq: claim.seq,
            status: status.to_string(),
            detail,
            citations,
        };
        let result = match (low, high, tags, values) {
            (_, _, _, None) => item(
                "unverifiable",
                "no observations for this series".to_string(),
                Vec::new(),
            ),
            (Some(low), Some(high), _, Some(values)) => {
                let mut citations: Vec<u64> = Vec::new();
                let mut outside = 0usize;
                for (seq, raw) in values {
                    let ok = raw
                        .trim_end_matches('%')
                        .parse::<f32>()
                        .map(|v| v >= low && v <= high)
                        .unwrap_or(false);
                    if !ok {
                        outside += 1;
                        if citations.len() < 4 {
                            citations.push(*seq);
                        }
                    }
                }
                if outside == 0 {
                    item(
                        "pass",
                        format!(
                            "{} value(s) inside the stored band {low:.2}–{high:.2}",
                            values.len()
                        ),
                        Vec::new(),
                    )
                } else {
                    item(
                        "fail",
                        format!(
                            "{outside} of {} value(s) outside the stored band {low:.2}–{high:.2}",
                            values.len()
                        ),
                        citations,
                    )
                }
            }
            (_, _, Some(tags), Some(values)) => {
                let mut citations: Vec<u64> = Vec::new();
                let mut outside = 0usize;
                for (seq, raw) in values {
                    if !tags.contains(&raw.as_str()) {
                        outside += 1;
                        if citations.len() < 4 {
                            citations.push(*seq);
                        }
                    }
                }
                if outside == 0 {
                    item(
                        "pass",
                        format!("{} value(s) in the stored tag set", values.len()),
                        Vec::new(),
                    )
                } else {
                    item(
                        "fail",
                        format!(
                            "{outside} of {} value(s) outside the stored tag set",
                            values.len()
                        ),
                        citations,
                    )
                }
            }
            _ => item(
                "unverifiable",
                "stored claim has no band (pre-windowed row)".to_string(),
                Vec::new(),
            ),
        };
        items.push(result);
    }

    let passed = items.iter().filter(|i| i.status == "pass").count();
    let failed = items.iter().filter(|i| i.status == "fail").count();
    let unverifiable = items.iter().filter(|i| i.status == "unverifiable").count();
    let withdrawn = items.iter().filter(|i| i.status == "withdrawn").count();
    Ok(InvariantCheckReport {
        checked: items.len(),
        passed,
        failed,
        unverifiable,
        withdrawn,
        items,
    })
}

/// As [`check_at`], for a world root — the entry point a surface calls.
pub fn check_at_root(root: &std::path::Path) -> anyhow::Result<InvariantCheckReport> {
    check_at(&physis_store::StorePaths::for_tree(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{ActorId, Delta, EntityId, Event, Fact, Mutation};
    use physis_store::{append_events, StorePaths};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p =
            std::env::temp_dir().join(format!("physis-inv-{}-{}-{}", tag, std::process::id(), id));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn cpu_event(seq: u64, v: f32) -> Event {
        Event {
            seq,
            at: chrono::Utc::now(),
            actor: ActorId("test:t".into()),
            cause: "observe".into(),
            delta: Delta {
                base_revision: None,
                mutations: vec![Mutation::FactAdded {
                    fact: Fact {
                        subject: EntityId("service:collibri".into()),
                        predicate: "cpu".into(),
                        object: format!("{}%", v),
                        confidence: 0.9,
                        derived_from: vec![seq],
                        method: None,
                    },
                }],
            },
            evidence: vec![],
            provenance: None,
        }
    }

    fn seed(path: &Path, values: &[f32]) {
        let paths = StorePaths::for_tree(path);
        paths.ensure().unwrap();
        let events: Vec<Event> = values
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        append_events(&paths, events).unwrap();
    }

    #[test]
    fn a_passing_pattern_is_stored_once_and_reported_unchanged_after() {
        let root = temp_root("accept");
        seed(&root, &[10.0, 10.2, 10.1, 10.3, 10.2]);
        let mut rt = Runtime::load(&root).unwrap();
        let first = rt.discover_invariants(3, 1, "test").unwrap();
        assert_eq!(first.tested, 1, "{first:?}");
        assert_eq!(first.passed, 1, "{first:?}");
        let accepted: Vec<_> = first
            .candidates
            .iter()
            .filter(|c| c.status == "accepted")
            .collect();
        assert_eq!(accepted.len(), 1, "{first:?}");
        assert!(accepted[0].seq.is_some());
        assert!(accepted[0].backtest.as_ref().is_some_and(|b| b.passed));
        let stored = rt.stored_invariants();
        assert_eq!(stored.len(), 1, "{stored:?}");
        assert_eq!(stored[0].1, "service:collibri|cpu");
        assert!(stored[0].2.contains("backtest:"), "{}", stored[0].2);

        let second = rt.discover_invariants(3, 1, "test").unwrap();
        assert_eq!(second.candidates[0].status, "unchanged", "{second:?}");
        assert!(second.candidates[0].seq.is_none());
        assert_eq!(rt.stored_invariants().len(), 1, "no duplicate appends");
    }

    #[test]
    fn a_pattern_the_holdout_falsifies_is_rejected_and_writes_nothing() {
        let root = temp_root("reject");
        // Fit window has real variation (so no degenerate band) and the tail
        // leaves it: the refusal must be the holdout's, not a width artefact.
        seed(&root, &[10.0, 10.2, 10.1, 10.9]);
        let mut rt = Runtime::load(&root).unwrap();
        let results = rt.discover_invariants(2, 1, "test").unwrap();
        assert_eq!(results.candidates.len(), 1, "{results:?}");
        assert_eq!(results.candidates[0].status, "rejected", "{results:?}");
        assert!(results.candidates[0].seq.is_none());
        assert!(results.candidates[0]
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("falsify"));
        assert!(rt.stored_invariants().is_empty(), "nothing may be written");
    }

    #[test]
    fn a_stored_claim_breaks_when_a_value_leaves_its_band() {
        let root = temp_root("check");
        seed(&root, &[10.0, 10.2, 10.1, 10.3, 10.2]);
        let mut rt = Runtime::load(&root).unwrap();
        rt.discover_invariants(3, 1, "test").unwrap();
        assert_eq!(rt.stored_invariants().len(), 1);

        let first = rt.check_invariants().unwrap();
        assert_eq!((first.checked, first.passed), (1, 1), "{first:?}");
        assert!(first.items[0].detail.contains("stored band"), "{first:?}");

        // A later observation leaves the band. The claim must break, and the
        // failing row must be cited rather than just counted.
        let paths = StorePaths::for_tree(&root);
        // The append path assigns the next seq, so read it back instead of
        // assuming one.
        let violating = append_events(&paths, vec![cpu_event(0, 99.0)]).unwrap();
        let seq = violating[0].seq;
        let second = rt.check_invariants().unwrap();
        assert_eq!((second.checked, second.failed), (1, 1), "{second:?}");
        assert_eq!(second.items[0].citations, vec![seq], "{second:?}");
    }

    #[test]
    fn world_metrics_feed_discovery_and_check_end_to_end() {
        let root = temp_root("metrics");
        let paths = StorePaths::for_tree(&root);
        paths.ensure().unwrap();
        let seed_obs = |source: &str, subject: &str, body: &str| {
            physis_store::append_observation(
                &paths,
                physis_kernel::Observation::new(source, subject).with_body(body),
            )
            .unwrap();
        };
        seed_obs("fs", "file:src/lib.rs", "fingerprint=aa");
        seed_obs("fs", "file:src/main.rs", "fingerprint=bb");
        seed_obs("rust", "src/lib.rs#3:fn f", "function f");
        seed_obs("rust", "src/lib.rs#9:fn g", "function g");
        seed_obs("rust", "rel|CALLS|src/lib.rs::f|g", "");

        let mut written = 0;
        // Ratios must move between passes, or the claims are exact equalities
        // (refused by the degenerate-band guard). Each pass re-folds after a
        // real change to the world.
        written += Runtime::load(&root)
            .unwrap()
            .record_world_metrics()
            .unwrap();
        for batch in 0..2 {
            for i in 0..3 {
                seed_obs(
                    "rust",
                    &format!("src/lib.rs#{}:fn grow{batch}{i}", 100 + batch * 10 + i),
                    "function",
                );
            }
            written += Runtime::load(&root)
                .unwrap()
                .record_world_metrics()
                .unwrap();
        }
        assert_eq!(written, 12, "four ratios per pass, three passes");

        // The feed is a real series: one subject, several samples.
        let mut rt = Runtime::load(&root).unwrap();
        let report = rt.discover_invariants(1, 1, "test").unwrap();
        let world: Vec<_> = report
            .candidates
            .iter()
            .filter(|c| c.key.starts_with("world|"))
            .collect();
        assert!(
            !world.is_empty(),
            "world metrics must reach discovery: {report:?}"
        );
        assert!(
            report.passed >= 1,
            "at least one varying ratio must certify: {report:?}"
        );
        assert_eq!(rt.check_invariants().unwrap().failed, 0);

        // The world changes shape sharply; a ratio leaves its stored band and
        // the claim breaks.
        for i in 0..50 {
            seed_obs("rust", &format!("src/lib.rs#{i}:fn extra{i}"), "function");
        }
        // Metrics come from a fold, so the fold must be reloaded — recording
        // from the stale snapshot would just repeat the old ratios.
        let changed = Runtime::load(&root).unwrap();
        changed.record_world_metrics().unwrap();
        let check = changed.check_invariants().unwrap();
        assert!(
            check.failed > 0,
            "a changed world must break a ratio claim: {check:?}"
        );
    }

    #[test]
    fn a_broken_claim_can_be_withdrawn_and_the_gate_clears() {
        let root = temp_root("withdraw");
        seed(&root, &[10.0, 10.2, 10.1, 10.3, 10.2]);
        let mut rt = Runtime::load(&root).unwrap();
        rt.discover_invariants(3, 1, "test").unwrap();
        let paths = StorePaths::for_tree(&root);
        append_events(&paths, vec![cpu_event(0, 99.0)]).unwrap();
        assert_eq!(rt.check_invariants().unwrap().failed, 1);

        let seq = rt
            .withdraw_invariant("service:collibri|cpu", "sensor recalibrated", "test")
            .unwrap();
        let after = rt.check_invariants().unwrap();
        assert_eq!(
            (after.failed, after.withdrawn, after.passed),
            (0, 1, 0),
            "{after:?}"
        );
        assert_eq!(after.items[0].claim_seq, seq, "newest row wins: {after:?}");
        assert!(after.items[0].detail.contains("sensor recalibrated"));

        // Withdrawing twice is refused; history keeps the first reason only.
        assert!(rt
            .withdraw_invariant("service:collibri|cpu", "again", "test")
            .is_err());
        // An unknown key writes nothing.
        assert!(rt.withdraw_invariant("nope|nope", "-", "test").is_err());
    }

    #[test]
    fn a_claim_without_structured_props_is_unverifiable_not_passing() {
        let root = temp_root("check-legacy");
        let paths = StorePaths::for_tree(&root);
        paths.ensure().unwrap();
        // A row written before bands were stored, or by another producer.
        physis_store::append_observation(
            &paths,
            Observation::new(INVARIANT_SOURCE, "service:collibri|cpu")
                .with_body("legacy claim with no band"),
        )
        .unwrap();
        let rt = Runtime::load(&root).unwrap();
        let report = rt.check_invariants().unwrap();
        assert_eq!((report.checked, report.unverifiable), (1, 1), "{report:?}");
        assert_eq!(report.items[0].status, "unverifiable");
    }

    #[test]
    fn an_unverifiable_pattern_is_not_a_pass() {
        let root = temp_root("noholdout");
        seed(&root, &[10.0, 10.1]);
        let mut rt = Runtime::load(&root).unwrap();
        let results = rt.discover_invariants(2, 2, "test").unwrap();
        assert_eq!(results.candidates.len(), 1, "{results:?}");
        assert_eq!(results.candidates[0].status, "rejected", "{results:?}");
        assert!(
            results.candidates[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("not enough"),
            "{}",
            results.candidates[0].reason.as_deref().unwrap_or("")
        );
        assert!(rt.stored_invariants().is_empty());
    }
}
