//! Trajectory → CertifiedPattern detector.
//!
//! Concept: repeatedly observed facts about one entity+predicate collapse into
//! a "compressed" pattern that survives multiple observations — the Redis Agent
//! Memory idea of *repeated structure becomes an invariant*, reimplemented as
//! plain statistics so it is deterministic and inspectable (no LLM).
//!
//! Relationship to kernel `Invariant` (src/invariant.rs): kernel invariants are
//! *assertion* predicates the runtime checks (PASS/FAIL/UNKNOWN — build gates,
//! append-only history, deterministic replay). A `CertifiedPattern` is a
//! *statistical* generalization over observed facts. They are deliberately
//! different types to avoid the naming collision flagged by the architecture
//! audit. The pipeline is:
//!
//! ```text
//! events ──FactAdded mutations──► per (entity,predicate) series
//!         ──repetition + tightness──► CandidatePattern
//!         ──support threshold──────► CertifiedPattern
//! ```
//!
//! Inspirations (research-only, no source copied):
//! - Redis Agent Memory V0 (Apache-2.0) — working→long-term lifecycle & the
//!   idea that repeated structure deserves compression. We reuse the *concept*,
//!   not the code; Physis memory is observation-derived, not chat summaries.
//! - Redis Iris architecture (proprietary; architecture only) —
//!   `entities + fields + relations → bounded retrieval ops`. The bounded op
//!   here is the pattern body (`service:pansa.cpu nominal range 10–15%`),
//!   emitted as a `Fact`-derivable observation so the context engine and HUD
//!   can surface it.
//!
//! Implementation: physis-next original.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use physis_kernel::{Delta, Event, Fact, Mutation};
use serde::{Deserialize, Serialize};

/// Candidate statistical generalization over a fact series.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CandidatePattern {
    /// `<entity>|<predicate>` grouping key.
    pub key: String,
    /// Entity id (e.g. `service:collibri`).
    pub entity: String,
    /// Predicate (e.g. `cpu`).
    pub predicate: String,
    /// Distinct observed values (raw, preserved for drill-down).
    pub samples: Vec<String>,
    /// Observation seqs this candidate is built from.
    pub derived_from: Vec<u64>,
    /// Why a windowed pass refused to certify it. `None` from plain `detect`,
    /// which only reports below-threshold series and never judges them.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A pattern that survived the support threshold — the compressed
/// representation the rest of Physis (context engine, HUD, cache) consumes.
/// Replaces raw repeated events so they don't auto-enter LLM context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CertifiedPattern {
    /// Stable content-addressed id for caching + HUD addressing.
    pub id: String,
    /// `<entity>|<predicate>` — never a display string.
    pub key: String,
    pub entity: String,
    pub predicate: String,
    /// Human-readable compressed body, e.g.
    /// `service:collibri.cpu nominal range 10–15% (n=14)`.
    pub body: String,
    /// Value class the compression assumed.
    pub value_kind: ValueKind,
    /// Distribution summary for numeric series.
    pub numeric: Option<NumericSummary>,
    /// Observation seqs backing this pattern (audit).
    pub derived_from: Vec<u64>,
    /// Confidence = min(1, n / (n+2)) — needs more than 3 samples for >0.6.
    pub confidence: f32,
    /// When certified, so decay/invalidate logic has a clock.
    pub certified_at: DateTime<Utc>,
}

/// How a pattern's values are shaped.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum ValueKind {
    Numeric {
        min: f32,
        max: f32,
        mean: f32,
        std: f32,
    },
    Tag,
    Raw,
}

/// Compact distribution kept for numeric patterns only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NumericSummary {
    pub min: f32,
    pub max: f32,
    pub mean: f32,
    pub std: f32,
    pub n: usize,
}

impl CertifiedPattern {
    fn confidence_from(n: usize) -> f32 {
        (n as f32) / (n as f32 + 2.0)
    }
}

/// Result of running `detect` — candidates that survived the support filter.
/// Returned so callers can choose: emit as observations, persist, or feed the
/// context engine. `candidates` are below threshold (for HUD "why nothing").
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PatternReport {
    /// Distinct `(entity, predicate)` series that were examined. This is the
    /// **denominator**: `certified.len() of tested` is the selection a reader
    /// must see, because a band that survives on 1 series out of 40 is a much
    /// weaker claim than 1 out of 1.
    #[serde(default)]
    pub tested: usize,
    pub certified: Vec<CertifiedPattern>,
    pub candidates: Vec<CandidatePattern>,
}

/// Scan an event log for repeated structure.
///
/// `support_threshold` = distinct observations needed before a series is
/// *certified* (not just candidate). Numeric series also require a bounded
/// coefficient of variation (std/mean ≤ 0.15) to qualify as a range pattern;
/// otherwise the values stay raw and are not compressed — a narrow window
/// around a stable mean is the signal, not a loose spread.
///
/// This function *selects and summarises*; every value it summarises is also
/// the data it selected from. Use [`detect_windowed`] when the summary is going
/// to be presented as a claim about the world.
pub fn detect(events: &[Event], support_threshold: usize) -> PatternReport {
    let groups = group_by_series(events);
    let mut certified = Vec::new();
    let mut candidates = Vec::new();
    for (key, samples) in groups {
        let Some((entity, predicate)) = key.split_once('|') else {
            continue;
        };
        let distinct = distinct_values(&samples);
        let derived_from: Vec<u64> = samples.iter().map(|(seq, _)| *seq).collect();
        candidates.push(candidate(
            &key,
            entity,
            predicate,
            &distinct,
            derived_from.clone(),
            None,
        ));
        if distinct.len() < support_threshold {
            continue;
        }
        if let Some(pattern) = pattern_from_values(&key, entity, predicate, &distinct, derived_from)
        {
            certified.push(pattern);
        }
    }
    PatternReport {
        tested: candidates.len(),
        certified,
        candidates,
    }
}

/// Scan an event log with a **fit window and a holdout window**.
///
/// This is the honest version of [`detect`] for anything that will be *stored*
/// as a claim. Each series is split positionally (oldest `n - holdout`
/// values fit, tail held out), and:
///
/// - the support threshold and the value classification are evaluated on the
///   **fit window only**, so selection cannot see the values it will be
///   validated on;
/// - the body (`nominal range …` / tag set) is rendered from the fit window;
/// - the holdout must pass [`backtest_in_family`], whose tolerance shrinks with
///   the number of series examined ([`family_band`]).
///
/// A series that fails any step stays a candidate with a `reason`, so the
/// caller can report "k of n" and *why* the rest were refused instead of
/// silently returning fewer rows.
pub fn detect_windowed(
    events: &[Event],
    support_threshold: usize,
    min_holdout: usize,
) -> PatternReport {
    let groups = group_by_series(events);
    let tested = groups.len();
    let mut certified = Vec::new();
    let mut candidates = Vec::new();
    for (key, mut samples) in groups {
        let Some((entity, predicate)) = key.split_once('|') else {
            continue;
        };
        samples.sort_by_key(|(seq, _)| *seq);
        let distinct = distinct_values(&samples);
        let derived_from: Vec<u64> = samples.iter().map(|(seq, _)| *seq).collect();
        let holdout = min_holdout.min(samples.len());
        let fit_len = samples.len() - holdout;
        let refuse =
            |candidates: &mut Vec<CandidatePattern>, reason: String, derived_from: Vec<u64>| {
                candidates.push(candidate(
                    &key,
                    entity,
                    predicate,
                    &distinct,
                    derived_from,
                    Some(reason),
                ));
            };
        if fit_len == 0 || holdout == 0 {
            refuse(
                &mut candidates,
                format!(
                    "not enough observations to fit and hold out (series has {})",
                    samples.len()
                ),
                derived_from.clone(),
            );
            continue;
        }
        let fit_distinct = distinct_values(&samples[..fit_len]);
        if fit_distinct.len() < support_threshold {
            refuse(
                &mut candidates,
                format!(
                    "fit window has {} distinct value(s), support needs {}",
                    fit_distinct.len(),
                    support_threshold
                ),
                derived_from.clone(),
            );
            continue;
        }
        let Some(pattern) =
            pattern_from_values(&key, entity, predicate, &fit_distinct, derived_from.clone())
        else {
            refuse(
                &mut candidates,
                "fit window is not compressible (loose spread or mixed values)".to_string(),
                derived_from.clone(),
            );
            continue;
        };
        let reason_of = |b: &Backtest| {
            if b.violations.is_empty() {
                b.reason.clone()
            } else {
                format!("{}: {}", b.reason, b.violations.join("; "))
            }
        };
        let forward = judge(&samples[..fit_len], &samples[fit_len..], tested);
        if !forward.passed {
            refuse(&mut candidates, reason_of(&forward), derived_from.clone());
            continue;
        }
        // A numeric band of zero width is a claim of exact equality: it breaks
        // on the first change and cannot be a monitor. It is only reachable by
        // lowering `support` to 1 (zero width means one distinct value, which
        // any larger support already refuses), so the guard is explicit rather
        // than implied by a caller's flag.
        if let Some(band) = forward.band {
            if band.high <= band.low {
                refuse(
                    &mut candidates,
                    format!(
                        "degenerate band: the fit window has one effective value ({:.3}); \
                         a numeric invariant needs width",
                        band.low
                    ),
                    derived_from.clone(),
                );
                continue;
            }
        }
        // Mirrored: fit the tail, validate the head. A monotone trend can pass
        // the forward window (its head band is wide enough) while being plainly
        // non-stationary; the mirror catches exactly that. Only meaningful when
        // the tail can fit a band itself (>= 2 samples), so a one-value holdout
        // stays a forward-only check rather than a guaranteed refusal.
        if holdout >= 2 {
            if let Err(reason) = mirrored_holds(&samples[..fit_len], &samples[fit_len..], tested) {
                refuse(
                    &mut candidates,
                    format!("mirrored window: {reason}"),
                    derived_from.clone(),
                );
                continue;
            }
        }
        // The stored claim stays the *forward* (head-fit) band: admission may be
        // two-sided, but the claim must remain breakable by new data.
        certified.push(pattern);
    }
    PatternReport {
        tested,
        certified,
        candidates,
    }
}

/// Are two windows of one series consistent with each other?
///
/// The forward check asks "does the tail obey the head's band". The mirror asks
/// the symmetric question, because a monotone trend can satisfy the first: a
/// wide head band tolerates a tail that has already moved.
///
/// The test is *each window's centre inside the other's accepted band* — not
/// "each value inside the other's band", which is brittle when a short window
/// produces a degenerate band and refuses stationary data for a rounding error.
/// Means do not shrink with the window size, so the test stays meaningful at
/// three samples.
///
/// Tags are compared as sets: a tag that appears on one side only is a regime
/// change, whichever side it is on.
fn mirrored_holds(
    head: &[(u64, String)],
    tail: &[(u64, String)],
    tested: usize,
) -> Result<(), String> {
    let head_distinct = distinct_values(head);
    match classify(&head_distinct) {
        ValueKind::Numeric { .. } => {
            let fit = |window: &[(u64, String)]| {
                let values: Vec<f32> = window
                    .iter()
                    .filter_map(|(_, raw)| raw.trim_end_matches('%').parse::<f32>().ok())
                    .collect();
                if values.is_empty() {
                    return None;
                }
                let n = values.len() as f32;
                let mean = values.iter().sum::<f32>() / n;
                let std = (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
                let min = values.iter().copied().fold(f32::INFINITY, f32::min);
                let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                Some((mean, min, max, family_band(std, tested)))
            };
            let (head_mean, ..) = fit(head).ok_or("head window is empty")?;
            let (tail_mean, tail_min, tail_max, tail_band) =
                fit(tail).ok_or("tail window is empty")?;
            if head_mean < tail_min - tail_band || head_mean > tail_max + tail_band {
                return Err(format!(
                    "head mean {head_mean:.2} outside the tail band {:.2}–{:.2}",
                    tail_min - tail_band,
                    tail_max + tail_band
                ));
            }
            let (_, head_min, head_max, head_band) = fit(head).ok_or("head window is empty")?;
            if tail_mean < head_min - head_band || tail_mean > head_max + head_band {
                return Err(format!(
                    "tail mean {tail_mean:.2} outside the head band {:.2}–{:.2}",
                    head_min - head_band,
                    head_max + head_band
                ));
            }
            Ok(())
        }
        ValueKind::Tag => {
            let head_tags: std::collections::BTreeSet<&str> =
                head.iter().map(|(_, v)| v.as_str()).collect();
            let tail_tags: std::collections::BTreeSet<&str> =
                tail.iter().map(|(_, v)| v.as_str()).collect();
            if head_tags != tail_tags {
                return Err(format!(
                    "tag set changed between windows: head [{}] vs tail [{}]",
                    head_tags.into_iter().collect::<Vec<_>>().join("|"),
                    tail_tags.into_iter().collect::<Vec<_>>().join("|")
                ));
            }
            Ok(())
        }
        ValueKind::Raw => Err("a window is not compressible".to_string()),
    }
}

/// Group `FactAdded` mutations by `entity|predicate`, preserving seq order per
/// series.
fn group_by_series(events: &[Event]) -> BTreeMap<String, Vec<(u64, String)>> {
    let mut groups: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    for ev in events {
        for m in &ev.delta.mutations {
            if let Mutation::FactAdded { fact } = m {
                let key = format!("{}|{}", fact.subject.0, fact.predicate);
                groups
                    .entry(key)
                    .or_default()
                    .push((ev.seq, fact.object.clone()));
            }
        }
    }
    groups
}

fn distinct_values(samples: &[(u64, String)]) -> Vec<String> {
    let mut out: Vec<String> = samples.iter().map(|(_, v)| v.clone()).collect();
    out.sort();
    out.dedup();
    out
}

fn candidate(
    key: &str,
    entity: &str,
    predicate: &str,
    distinct: &[String],
    derived_from: Vec<u64>,
    reason: Option<String>,
) -> CandidatePattern {
    CandidatePattern {
        key: key.to_string(),
        entity: entity.to_string(),
        predicate: predicate.to_string(),
        samples: distinct.to_vec(),
        derived_from,
        reason,
    }
}

/// Build a certified pattern from the values it is allowed to speak for.
///
/// `distinct` must already be deduplicated: `None` means the values are not
/// compressible under [`classify`] and the series must stay a candidate.
fn pattern_from_values(
    key: &str,
    entity: &str,
    predicate: &str,
    distinct: &[String],
    derived_from: Vec<u64>,
) -> Option<CertifiedPattern> {
    let value_kind = classify(distinct);
    if matches!(value_kind, ValueKind::Raw) {
        return None;
    }
    let body = match value_kind {
        ValueKind::Numeric { min, max, .. } => {
            if min == max {
                format!("{}.{} = {}", entity, predicate, min)
            } else {
                format!(
                    "{}.{} nominal range {:.1}–{:.1}",
                    entity, predicate, min, max
                )
            }
        }
        ValueKind::Tag => format!("{}.{} = {}", entity, predicate, distinct.join("|")),
        ValueKind::Raw => return None,
    };
    let numeric = match value_kind {
        ValueKind::Numeric {
            min,
            max,
            mean,
            std,
        } => Some(NumericSummary {
            min,
            max,
            mean,
            std,
            n: distinct.len(),
        }),
        _ => None,
    };
    let n = distinct.len();
    Some(CertifiedPattern {
        id: physis_kernel::stable_id(&[key, &body, &n.to_string()]),
        key: key.to_string(),
        entity: entity.to_string(),
        predicate: predicate.to_string(),
        body,
        value_kind,
        numeric,
        derived_from,
        confidence: CertifiedPattern::confidence_from(n),
        certified_at: Utc::now(),
    })
}

/// Decide value shape + compression eligibility from distinct values.
fn classify(values: &[String]) -> ValueKind {
    let nums: Vec<f32> = values
        .iter()
        .filter_map(|v| v.trim_end_matches('%').parse::<f32>().ok())
        .collect();
    if nums.is_empty() || nums.len() != values.len() {
        if values.iter().all(|v| v.parse::<f32>().is_ok()) {
            // numeric-looking but not the range kind — treat as raw to be safe
            return ValueKind::Raw;
        }
        // all identical -> tag still compressible
        if values.iter().all(|v| v == &values[0]) {
            return ValueKind::Tag;
        }
        return ValueKind::Raw;
    }

    let n = nums.len() as f32;
    let sum: f32 = nums.iter().sum();
    let mean = sum / n;
    let var: f32 = nums.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n;
    let std = var.sqrt();
    let min = nums.iter().copied().fold(f32::INFINITY, f32::min);
    let max = nums.iter().copied().fold(f32::NEG_INFINITY, f32::max);

    // coefficient of variation gate: tight range around a stable mean
    if mean > 0.0 && std / mean > 0.15 {
        return ValueKind::Raw;
    }

    ValueKind::Numeric {
        min,
        max,
        mean,
        std,
    }
}

/// Build a Fact delta carrying a certified pattern as a *fact* so the
/// context engine can source it via the normal retrieval path.
pub fn pattern_as_fact(pattern: &CertifiedPattern) -> Fact {
    Fact {
        subject: physis_kernel::EntityId(format!("pattern:{}", pattern.id)),
        predicate: pattern.predicate.clone(),
        object: pattern.body.clone(),
        confidence: pattern.confidence,
        derived_from: pattern.derived_from.clone(),
        method: Some("pattern-detect".into()),
    }
}

/// Accepted numeric interval from a fit window, widened by the family band.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Band {
    pub low: f32,
    pub high: f32,
}

/// Result of testing a certified pattern on data it was not fitted on.
///
/// A pattern is a *statistical* claim ("this series stays in this band"), so
/// the only honest way to promote it to an invariant is to hold part of the
/// series back and require the claim to survive there. A pattern that fits
/// only the values it was derived from is a description, not an invariant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Backtest {
    /// Value count the property was learned on.
    pub in_sample: usize,
    /// Value count checked afterwards (disjoint, later in the log).
    pub holdout: usize,
    /// Holdout values that falsify the property, rendered for the receipt.
    pub violations: Vec<String>,
    pub passed: bool,
    pub reason: String,
    /// Accepted interval when the property is numeric. Stored alongside the
    /// claim so a later check can re-evaluate against the *same* band instead
    /// of refitting and calling the difference drift.
    #[serde(default)]
    pub band: Option<Band>,
    /// Accepted values when the property is a tag set.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Acceptance band for one series in a family of `tests`.
///
/// Selecting tight series and reporting the tight ones is a
/// multiple-comparisons problem: with many series, a near-fit is cheap. The
/// tolerance therefore **shrinks** with the family size, `1.96·σ/√tests`:
/// one series gets the familiar two-sigma band, ten series must fit an order
/// of magnitude closer to their own spread.
///
/// The `√n` scaling is the standard-error shape, but this is a **heuristic
/// gate, not a hypothesis test**: no p-value is produced and no distributional
/// assumption is verified. Only the single-series case has a conventional
/// reading.
///
/// A fit window with zero variance yields a **zero-width band**, i.e. a claim
/// of exact equality. That is the honest consequence of the evidence and it
/// breaks on the first change: treat it as a signal that the window needs more
/// variation, not as a reason to invent a floor. Observed on physis-next
/// itself, where three observes 40 s apart produced `edges_per_entity`
/// 1.798/1.798/1.798.
pub fn family_band(std: f32, tests: usize) -> f32 {
    1.96 * std / (tests.max(1) as f32).sqrt()
}

/// Test `pattern` against the tail of its own series./// Test `pattern` against the tail of its own series.
///
/// The split is positional (oldest `n - min_holdout` in-sample, rest holdout)
/// so it is reproducible from the log alone. The property is the one `detect`
/// certified:
///
/// - numeric: every holdout value inside `[min, max]`, widened by
///   `0.15 × |mean|` — the same coefficient-of-variation band certification
///   used, so the test is neither stricter nor looser than the claim;
/// - tag: every holdout value was one of the in-sample values;
/// - raw: no invariant to test (`passed = false`).
///
/// Too little holdout is a failure with a reason, never a pass: unverifiable
/// is a distinct state from verified.
pub fn backtest(pattern: &CertifiedPattern, events: &[Event], min_holdout: usize) -> Backtest {
    backtest_in_family(pattern, events, min_holdout, 1)
}

/// As [`backtest`], with the number of series the selection examined.
///
/// `tested` enters the band width only (`z(tested) · σ_in`), never the split:
/// the holdout stays the same tail, and the claim it supports gets weaker as
/// the family grows. Passing `tested = 1` reproduces the uncorrected gate.
pub fn backtest_in_family(
    pattern: &CertifiedPattern,
    events: &[Event],
    min_holdout: usize,
    tested: usize,
) -> Backtest {
    let mut series: Vec<(u64, String)> = Vec::new();
    for ev in events {
        for m in &ev.delta.mutations {
            if let Mutation::FactAdded { fact } = m {
                if fact.subject.0 == pattern.entity && fact.predicate == pattern.predicate {
                    series.push((ev.seq, fact.object.clone()));
                }
            }
        }
    }
    series.sort_by_key(|(seq, _)| *seq);

    let min_holdout = min_holdout.max(1);
    if series.len() <= min_holdout {
        return Backtest {
            in_sample: series.len(),
            holdout: 0,
            violations: Vec::new(),
            passed: false,
            reason: format!(
                "not enough observations to hold out {} (series has {})",
                min_holdout,
                series.len()
            ),
            band: None,
            tags: Vec::new(),
        };
    }
    let split = series.len() - min_holdout;
    judge(&series[..split], &series[split..], tested)
}

/// Judge one fit/holdout split on its own terms.
///
/// The property is re-derived **from `fit` only** — a summary carried over from
/// whichever window produced it would be exactly the contamination this module
/// exists to avoid — and then `hold` must obey it. Applied forwards and, in
/// [`detect_windowed`], mirrored.
fn judge(fit: &[(u64, String)], hold: &[(u64, String)], tested: usize) -> Backtest {
    let distinct: Vec<String> = {
        let mut v: Vec<String> = fit.iter().map(|(_, raw)| raw.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    match classify(&distinct) {
        ValueKind::Numeric { .. } => {
            let values: Vec<f32> = fit
                .iter()
                .filter_map(|(_, raw)| raw.trim_end_matches('%').parse::<f32>().ok())
                .collect();
            if values.len() < 2 {
                return Backtest {
                    in_sample: fit.len(),
                    holdout: hold.len(),
                    violations: Vec::new(),
                    passed: false,
                    reason: "fit window is too small to fit a band".to_string(),
                    band: None,
                    tags: Vec::new(),
                };
            }
            let n = values.len() as f32;
            let mean = values.iter().sum::<f32>() / n;
            let std = (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
            let min = values.iter().copied().fold(f32::INFINITY, f32::min);
            let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if mean != 0.0 && std / mean.abs() > 0.15 {
                return Backtest {
                    in_sample: fit.len(),
                    holdout: hold.len(),
                    violations: Vec::new(),
                    passed: false,
                    reason: format!(
                        "fit window coefficient of variation {:.3} is too wide for a band",
                        std / mean.abs()
                    ),
                    band: None,
                    tags: Vec::new(),
                };
            }
            // Family-scaled band: one series gets ±1.96σ, many series must fit
            // far closer to their own spread before the claim stands.
            let band = family_band(std, tested);
            let low = min - band;
            let high = max + band;
            let violations: Vec<String> = hold
                .iter()
                .filter_map(
                    |(seq, raw)| match raw.trim_end_matches('%').parse::<f32>() {
                        Ok(v) if v >= low && v <= high => None,
                        _ => Some(format!("seq {seq}: {raw} outside {low:.2}–{high:.2}")),
                    },
                )
                .collect();
            Backtest {
                in_sample: fit.len(),
                holdout: hold.len(),
                passed: violations.is_empty(),
                reason: if violations.is_empty() {
                    format!(
                        "holdout {} value(s) inside the fit band {low:.2}–{high:.2}",
                        hold.len()
                    )
                } else {
                    format!("{} holdout value(s) falsify the band", violations.len())
                },
                violations,
                band: Some(Band { low, high }),
                tags: Vec::new(),
            }
        }
        ValueKind::Tag => {
            let allowed: std::collections::BTreeSet<&str> =
                fit.iter().map(|(_, v)| v.as_str()).collect();
            let violations: Vec<String> = hold
                .iter()
                .filter(|(_, v)| !allowed.contains(v.as_str()))
                .map(|(seq, v)| format!("seq {seq}: unseen tag {v}"))
                .collect();
            Backtest {
                in_sample: fit.len(),
                holdout: hold.len(),
                passed: violations.is_empty(),
                reason: if violations.is_empty() {
                    "holdout tags were all seen in the fit window".to_string()
                } else {
                    format!("{} holdout tag(s) were never observed", violations.len())
                },
                violations,
                band: None,
                tags: allowed.iter().map(|t| (*t).to_string()).collect(),
            }
        }
        ValueKind::Raw => Backtest {
            in_sample: fit.len(),
            holdout: hold.len(),
            violations: Vec::new(),
            passed: false,
            reason: "fit window is not compressible (loose spread or mixed values)".to_string(),
            band: None,
            tags: Vec::new(),
        },
    }
}

/// Wrap a pattern into a Delta (FactAdded) so it can be appended as a fact
/// in the observation/event stream if desired — deterministic, no mutation
/// of history.
pub fn pattern_as_delta(pattern: &CertifiedPattern) -> Delta {
    Delta {
        base_revision: None,
        mutations: vec![Mutation::FactAdded {
            fact: pattern_as_fact(pattern),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{ActorId, EntityId, Event};

    fn cpu_event(seq: u64, v: f32) -> Event {
        Event {
            seq,
            at: Utc::now(),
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

    #[test]
    fn tight_cpu_series_certifies_single_pattern_with_exact_support() {
        let events: Vec<Event> = (0..14)
            .map(|i| cpu_event(i, 10.0 + (i % 5) as f32 * 1.0)) // 10..14, tight
            .collect();
        let rep = detect(&events, 3);
        assert_eq!(rep.certified.len(), 1, "one pattern expected");
        let p = &rep.certified[0];
        assert_eq!(p.entity, "service:collibri");
        assert_eq!(p.predicate, "cpu");
        assert_eq!(p.derived_from.len(), 14, "all observations accounted");
        assert!(p.body.contains("10.0"));
        assert!(p.confidence > 0.7);
    }

    #[test]
    fn noisy_series_stays_candidate_or_raw() {
        let vals = [5.0_f32, 91.0, 12.0, 77.0, 43.0, 64.0];
        let events: Vec<Event> = vals
            .iter()
            .enumerate()
            .map(|(i, &v)| cpu_event(i as u64, v))
            .collect();
        let rep = detect(&events, 3);
        // scattered numeric -> not compressible, so no certified pattern
        assert!(rep.certified.is_empty());
        assert!(rep
            .candidates
            .iter()
            .any(|c| c.key == "service:collibri|cpu"));
    }

    #[test]
    fn below_threshold_is_candidate_only() {
        let events: Vec<Event> = (0..2).map(|i| cpu_event(i, 11.0)).collect();
        let rep = detect(&events, 3);
        assert!(rep.certified.is_empty());
        assert_eq!(rep.candidates.len(), 1);
        assert_eq!(rep.candidates[0].derived_from, vec![0, 1]);
    }

    #[test]
    fn the_windowed_pass_cannot_see_the_values_it_validates_on() {
        // Fit window is flat; the tail jumps. Plain `detect` certifies it
        // (CV over the whole series is still 0.04), the windowed pass must not:
        // the fit never saw 10.9, so the claim cannot be fitted to it.
        let events: Vec<Event> = [10.0, 10.0, 10.0, 10.0, 10.9]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let plain = detect(&events, 1);
        assert_eq!(plain.certified.len(), 1, "{plain:?}");
        // ... and its body speaks for the holdout it was fitted on.
        assert!(plain.certified[0].body.contains("10.9"), "{plain:?}");
        let windowed = detect_windowed(&events, 1, 1);
        assert!(windowed.certified.is_empty(), "{windowed:?}");
        assert_eq!(windowed.tested, 1);
        let reason = windowed.candidates[0].reason.as_deref().unwrap_or("");
        assert!(reason.contains("falsify"), "{reason:?}");
    }

    #[test]
    fn a_trend_that_passes_the_forward_window_is_refused_by_the_mirror() {
        // Monotone drift. The head's band is wide enough to accept the tail, so
        // the forward check passes — and the series is plainly not stationary.
        let events: Vec<Event> = [10.0, 10.1, 10.2, 10.25, 10.3]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let plain = detect(&events, 3);
        assert_eq!(plain.certified.len(), 1, "plain detect certifies the trend");
        // Sanity: the forward window alone also passes, so the mirror is what
        // has to catch this.
        let windowed = detect_windowed(&events, 3, 2);
        assert!(windowed.certified.is_empty(), "{windowed:?}");
        let reason = windowed.candidates[0].reason.as_deref().unwrap_or("");
        assert!(reason.starts_with("mirrored window"), "{reason:?}");
    }

    #[test]
    fn a_stationary_noisy_series_survives_both_windows() {
        let events: Vec<Event> = [10.0, 10.2, 10.1, 10.2, 10.1]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let windowed = detect_windowed(&events, 3, 2);
        assert_eq!(windowed.certified.len(), 1, "{windowed:?}");
        assert_eq!(windowed.tested, 1);
    }

    #[test]
    fn a_zero_width_band_is_refused_rather_than_certified() {
        // A constant series with support 1 clears every threshold except the
        // one that matters: a band of width zero is an exact-equality claim,
        // not an invariant anyone can monitor.
        let events: Vec<Event> = [10.0, 10.0, 10.0, 10.0]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let windowed = detect_windowed(&events, 1, 1);
        assert!(windowed.certified.is_empty(), "{windowed:?}");
        let reason = windowed.candidates[0].reason.as_deref().unwrap_or("");
        assert!(reason.contains("degenerate band"), "{reason:?}");

        // The same shape with real variation still certifies.
        let events: Vec<Event> = [10.0, 10.2, 10.1, 10.15]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let windowed = detect_windowed(&events, 1, 1);
        assert_eq!(windowed.certified.len(), 1, "{windowed:?}");
        let band = windowed.certified[0].numeric.as_ref().unwrap();
        assert!(band.max >= band.min);
    }

    #[test]
    fn the_certified_body_is_rendered_from_the_fit_window_only() {
        let events: Vec<Event> = [10.0, 10.2, 10.1, 10.3, 10.45]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let report = detect_windowed(&events, 3, 1);
        assert_eq!(report.tested, 1);
        assert_eq!(report.certified.len(), 1, "{report:?}");
        let body = &report.certified[0].body;
        // The holdout value widens the *observation*, never the claim.
        assert!(body.contains("10.3"), "fit max in body: {body}");
        assert!(
            !body.contains("10.45"),
            "holdout leaked into the body: {body}"
        );
    }

    #[test]
    fn support_is_judged_in_the_fit_window() {
        // Three repeats then two distinct values: the whole series would clear
        // support, the fit window (three identical values) does not.
        let events: Vec<Event> = [10.0, 10.0, 10.0, 10.1, 10.2]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let windowed = detect_windowed(&events, 3, 2);
        assert!(windowed.certified.is_empty(), "{windowed:?}");
        let reason = windowed.candidates[0].reason.as_deref().unwrap_or("");
        assert!(reason.contains("support"), "{reason:?}");
    }

    #[test]
    fn the_band_shrinks_with_the_number_of_series_examined() {
        // One series: the familiar two-sigma band.
        assert!((family_band(1.0, 1) - 1.96).abs() < 1e-6);
        let mut prev = family_band(1.0, 1);
        for n in [2usize, 5, 20, 100, 1000] {
            let band = family_band(1.0, n);
            assert!(
                band < prev,
                "band must shrink: band({n}) = {band} >= {prev}"
            );
            prev = band;
        }
        // A tail that passes alone must fail once the family is large: same
        // events, same split, only the denominator changes.
        let events: Vec<Event> = [10.0, 10.5, 10.2, 11.0, 11.4]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let report = detect(&events, 3);
        let pattern = &report.certified[0];
        assert!(
            backtest_in_family(pattern, &events, 1, 1).passed,
            "{:?}",
            backtest_in_family(pattern, &events, 1, 1)
        );
        assert!(
            !backtest_in_family(pattern, &events, 1, 100).passed,
            "a 100-series family must not certify the same tail"
        );
    }

    #[test]
    fn the_report_carries_its_denominator() {
        let tight: Vec<Event> = [10.0, 10.2, 10.1, 10.3]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let loose: Vec<Event> = [10.0, 20.0, 30.0]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let events: Vec<Event> = tight.into_iter().chain(loose).collect();
        // Two distinct (entity, predicate) series only if predicates differ; the
        // helper always uses `cpu`, so make the second series a different one.
        let mut events = events;
        for ev in events.iter_mut().skip(4) {
            if let Mutation::FactAdded { fact } = &mut ev.delta.mutations[0] {
                fact.predicate = "mem".into();
            }
        }
        let report = detect(&events, 2);
        assert_eq!(report.tested, 2, "{report:?}");
        assert_eq!(report.certified.len(), 1, "{report:?}");
        assert_eq!(report.candidates.len(), 2);
    }

    #[test]
    fn holdout_backtest_rejects_a_flat_series_that_jumps() {
        // Full series is CV-tight (0.04), so `detect` certifies it; the first
        // four points are flat, so the in-sample band is zero-width and the
        // tail is a genuine falsification.
        let events: Vec<Event> = [10.0, 10.0, 10.0, 10.0, 10.9]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        // Support counts *distinct* values: 10 and 10.9 is a two-sample series.
        let report = detect(&events, 2);
        let pattern = &report.certified[0];
        assert!(matches!(pattern.value_kind, ValueKind::Numeric { .. }));
        let bt = backtest(pattern, &events, 1);
        assert!(!bt.passed, "{bt:?}");
        assert_eq!(bt.holdout, 1);
        assert_eq!(bt.violations.len(), 1, "{bt:?}");
        assert!(bt.violations[0].contains("10.9"), "{bt:?}");
    }

    #[test]
    fn holdout_backtest_accepts_a_tight_series() {
        let events: Vec<Event> = [10.0, 10.2, 10.1, 10.3]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let report = detect(&events, 3);
        let pattern = &report.certified[0];
        let bt = backtest(pattern, &events, 1);
        assert!(bt.passed, "{bt:?}");
        assert_eq!((bt.in_sample, bt.holdout), (3, 1));
        assert!(bt.violations.is_empty());
    }

    #[test]
    fn holdout_backtest_without_holdout_is_unverifiable_not_a_pass() {
        let events: Vec<Event> = [10.0, 10.1]
            .iter()
            .enumerate()
            .map(|(i, v)| cpu_event(i as u64 + 1, *v))
            .collect();
        let report = detect(&events, 2);
        let bt = backtest(&report.certified[0], &events, 2);
        assert!(!bt.passed, "{bt:?}");
        assert!(bt.reason.contains("not enough observations"), "{bt:?}");
    }

    #[test]
    fn holdout_backtest_of_a_tag_series_requires_seen_values() {
        let mut events: Vec<Event> = Vec::new();
        for (i, tag) in ["stable", "stable", "stable"].iter().enumerate() {
            let mut e = cpu_event(i as u64 + 1, 10.0);
            e.delta.mutations = vec![Mutation::FactAdded {
                fact: Fact {
                    subject: EntityId("service:collibri".into()),
                    predicate: "mode".into(),
                    object: (*tag).to_string(),
                    confidence: 0.9,
                    derived_from: vec![i as u64 + 1],
                    method: None,
                },
            }];
            events.push(e);
        }
        let mut last = cpu_event(4, 10.0);
        last.delta.mutations = vec![Mutation::FactAdded {
            fact: Fact {
                subject: EntityId("service:collibri".into()),
                predicate: "mode".into(),
                object: "degraded".to_string(),
                confidence: 0.9,
                derived_from: vec![4],
                method: None,
            },
        }];
        events.push(last);

        // A tag pattern is certified only when every sample agrees (one
        // distinct value), so certify on the stable run, then hand the backtest
        // events that contain a value the pattern never saw.
        let report = detect(&events[..3], 1);
        let pattern = report
            .certified
            .iter()
            .find(|p| p.predicate == "mode")
            .expect("tag pattern certified");
        assert_eq!(pattern.value_kind, ValueKind::Tag);
        let bt = backtest(pattern, &events, 1);
        assert!(!bt.passed, "{bt:?}");
        assert_eq!(bt.holdout, 1, "{bt:?}");
        assert!(bt.violations[0].contains("degraded"), "{bt:?}");
    }
}
