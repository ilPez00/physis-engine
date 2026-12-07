//! `physis project` — the generic steady-state projection over an ingested
//! numeric series (the simulator proof, docs/plans/2026-11-15-simulator-proof.md).
//!
//! `forecast` embodies the predict→verify shape for one quantity (power).
//! This is the same loop with the power-specific parse removed: take the
//! latest value of one prop on one subject, project it unchanged over the
//! horizon (PREDICTED), and optionally verify against a measured
//! after-state world. Refuted is a first-class outcome: the real world
//! disagreed with the steady-state assumption, and the output says so.
//!
//! Invariants this file must not break:
//! - abstention names its reason — a missing or non-numeric value is never
//!   scored, never guessed, never silently skipped to an older reading;
//! - the projection writes nothing to the log (ingest is the only writer
//!   on this surface; a projection is a read).

use std::path::Path;

use chrono::{DateTime, Utc};
use physis_kernel::Observation;

/// The latest value of one prop on one subject, scanning from the highest
/// seq. The first row that carries the prop decides: a non-numeric value
/// there is an abstention naming the raw value, never a fall-through to an
/// older numeric reading (that would be averaging the refusal away).
pub fn latest_value(
    obs: &[Observation],
    subject: &str,
    prop: &str,
) -> Result<(f64, DateTime<Utc>), String> {
    let mut best: Option<&Observation> = None;
    for o in obs {
        if o.subject != subject || o.get(prop).is_none() {
            continue;
        }
        if best.is_none_or(|b| o.seq > b.seq) {
            best = Some(o);
        }
    }
    let row =
        best.ok_or_else(|| format!("no observation of subject {subject} carries prop {prop}"))?;
    let raw = row.get(prop).expect("the filter above guarantees it");
    let value: f64 = raw.parse().map_err(|_| {
        format!(
            "latest {prop} on {subject} is not numeric: {raw:?} (seq {})",
            row.seq
        )
    })?;
    Ok((value, row.at))
}

/// Compare the measured after-state against the steady-state prediction.
/// Tolerance is a percentage of |predicted| (the same basis `forecast`
/// uses). Returns the verdict and the signed delta in prop units.
pub fn verdict(predicted: f64, measured: f64, tolerance_pct: f64) -> (&'static str, f64) {
    let delta = measured - predicted;
    let tol = tolerance_pct / 100.0 * predicted.abs().max(1e-9);
    if delta.abs() <= tol {
        ("VERIFIED", delta)
    } else {
        ("REFUTED", delta)
    }
}

/// The verify target must be a different world from the predicted one.
/// Same-path verify compares the world to itself: both reads come from one
/// observations slice in one process, so the delta is 0 by construction
/// and the verdict is always VERIFIED — not evidence, the vacuous pass the
/// proof exists to catch (found live: the first weather cycle "verified"
/// 8.7 against 8.7 after the re-ingest had already landed in the same
/// world). The predicted state must be frozen as a copy and verified
/// against the live world.
pub fn ensure_distinct(predicted: &Path, after: &Path) -> Result<(), String> {
    if predicted == after {
        return Err(format!(
            "--verify-against {} is the predicted world itself: the verify would compare the world to itself and always report VERIFIED. Freeze the predicted state as a copy and verify against the live world.",
            after.display()
        ));
    }
    Ok(())
}

/// The measured observation must be at least the HORIZON later than the
/// prediction. Two vacuous passes hide here:
///
/// 1. A T1 ingest that appends nothing (unchanged payload — the source
///    has not published since T0) leaves the after-world's latest row BE
///    the T0 row: same seq, same timestamp, delta 0 by construction.
///    Found live on the fx layer (2026-11-15): ECB publishes Friday's
///    rate, the weekend means no new observation, and the cycle reported
///    VERIFIED 1.1052 vs 1.1052 with identical observed timestamps.
/// 2. A measurement taken only moments after the prediction (distinct
///    ingest, `at` nanoseconds apart) also passes a `meas_at > pred_at`
///    check while testing nothing: a "held steady over 1h" claim scored
///    against a snapshot 52 ms old is not evidence about the hour.
///    Found live with a two-world --from-cache probe immediately after
///    fixing (1).
///
/// Distinct paths are not enough — `ensure_distinct` passes and the pass
/// is still vacuous. A horizon claim is only verifiable against an
/// after-state observed at or after the horizon's end; otherwise it is
/// UNVERIFIABLE.
pub fn ensure_after_horizon(
    subject: &str,
    pred_at: DateTime<Utc>,
    meas_at: DateTime<Utc>,
    horizon_hours: f64,
) -> Result<(), String> {
    let horizon_end =
        pred_at + chrono::Duration::milliseconds((horizon_hours * 3600.0 * 1000.0) as i64);
    if meas_at < horizon_end {
        return Err(format!(
            "the after-world holds no observation of {subject} from at or after the horizon's end (predicted {pred_at}, horizon {horizon_hours}h ends {horizon_end}, measured {meas_at}): the world did not move far enough in time, so the horizon claim has no after-state to score against"
        ));
    }
    Ok(())
}

pub fn run(
    path: &Path,
    subject: &str,
    prop: &str,
    horizon_hours: f64,
    tolerance_pct: f64,
    verify_against: Option<&Path>,
    ledger: Option<&physis_store::log::StorePaths>,
) -> anyhow::Result<()> {
    // Every terminal outcome lands in the calibration ledger (emergence.md:
    // calibration is earned, not claimed). Unverifiable outcomes count too —
    // they are the denominator of trust, never dropped.
    let record = |verdict: &str, predicted: f64, measured: f64| {
        if let Some(paths) = ledger {
            let rel_error = if verdict == "unverifiable" {
                None
            } else {
                Some((measured - predicted).abs() / predicted.abs().max(1e-9))
            };
            let _ = physis_runtime::calibration::log_outcome(
                paths,
                &physis_runtime::calibration::Outcome {
                    at: chrono::Utc::now().to_rfc3339(),
                    subject: subject.to_string(),
                    domain: physis_runtime::calibration::domain_of(subject),
                    predicted,
                    measured,
                    tolerance_pct,
                    verdict: verdict.to_string(),
                    rel_error,
                },
            );
        }
    };
    if horizon_hours.is_nan() || horizon_hours < 0.0 {
        println!(
            "PROJECT: ABSTAIN — negative horizon ({horizon_hours}) is not a claim about the future"
        );
        return Ok(());
    }
    if tolerance_pct.is_nan() || tolerance_pct < 0.0 {
        println!("PROJECT: ABSTAIN — negative tolerance ({tolerance_pct}) would verify anything");
        return Ok(());
    }

    let (pred, pred_at) = match load_latest(path, subject, prop) {
        Ok(v) => v,
        Err(reason) => {
            println!("PROJECT: ABSTAIN — {reason}");
            return Ok(());
        }
    };

    let Some(after) = verify_against else {
        println!("PROJECT (PREDICTED)");
        println!("  subject:   {subject}");
        println!("  prop:      {prop}");
        println!("  observed:  {pred} at {pred_at}");
        println!("  predicted: {pred} held steady over {horizon_hours}h — PREDICTED, unverified");
        return Ok(());
    };

    // Verify leg: the after-state is never mutated by a verify.
    if let Err(reason) = ensure_distinct(path, after) {
        println!("PROJECT: ABSTAIN — {reason}");
        return Ok(());
    }
    let (meas, meas_at) = match load_latest(after, subject, prop) {
        Ok(v) => v,
        Err(reason) => {
            println!("PROJECT (UNVERIFIABLE) — {reason}");
            println!("  predicted: {pred} (observed {pred_at})");
            record("unverifiable", pred, f64::NAN);
            return Ok(());
        }
    };
    // The after-state must actually span the horizon: a measured row from
    // before the horizon's end is the prediction's own moment read back
    // (see ensure_after_horizon). Abstain before any verdict is scored.
    if let Err(reason) = ensure_after_horizon(subject, pred_at, meas_at, horizon_hours) {
        println!("PROJECT (UNVERIFIABLE) — {reason}");
        println!("  predicted: {pred} (observed {pred_at})");
        record("unverifiable", pred, f64::NAN);
        return Ok(());
    }
    let (v, delta) = verdict(pred, meas, tolerance_pct);
    record(v, pred, meas);
    let tol = tolerance_pct / 100.0 * pred.abs().max(1e-9);
    println!("PROJECT ({v})");
    println!("  subject:   {subject}");
    println!("  prop:      {prop}");
    println!("  predicted: {pred} (observed {pred_at})");
    println!("  measured:  {meas} (observed {meas_at})");
    println!("  delta:     {delta:+} tolerance: ±{tol:.6} ({tolerance_pct}% of |predicted|)");
    Ok(())
}

/// Load a world read-only and take the latest value. The error string is
/// the abstention reason, verbatim in the output — absence is recorded.
fn load_latest(path: &Path, subject: &str, prop: &str) -> Result<(f64, DateTime<Utc>), String> {
    let rt = physis_runtime::Runtime::load(path)
        .map_err(|e| format!("cannot open world {}: {e}", path.display()))?;
    latest_value(&rt.snap.observations, subject, prop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn obs(seq: u64, subject: &str, props: &[(&str, &str)]) -> Observation {
        let mut o = Observation::new("connector:test", subject);
        o.seq = seq;
        o.at = Utc.with_ymd_and_hms(2026, 11, 15, 8, 30, 0).unwrap();
        for (k, v) in props {
            o = o.prop(*k, *v);
        }
        o
    }

    const SUBJ: &str = "ext:open-meteo:weather:45.56,12.23";

    #[test]
    fn abstains_when_no_observation_carries_the_prop() {
        let log = vec![obs(1, SUBJ, &[("temperature_2m", "9.1")])];
        let err = latest_value(&log, SUBJ, "wind_speed_10m").unwrap_err();
        assert!(err.contains("no observation"), "{err}");
        assert!(
            err.contains(SUBJ) && err.contains("wind_speed_10m"),
            "{err}"
        );
    }

    #[test]
    fn abstains_when_the_subject_is_absent_entirely() {
        let log = vec![obs(1, "ext:other:x", &[("temperature_2m", "9.1")])];
        let err = latest_value(&log, SUBJ, "temperature_2m").unwrap_err();
        assert!(err.contains("no observation"), "{err}");
    }

    #[test]
    fn a_non_numeric_latest_value_abstains_naming_the_value_not_an_older_reading() {
        // The latest row refused (non-numeric); an older numeric row exists.
        // Falling through to it would launder the refusal into a number.
        let log = vec![
            obs(1, SUBJ, &[("temperature_2m", "9.1")]),
            obs(2, SUBJ, &[("temperature_2m", "n/a")]),
        ];
        let err = latest_value(&log, SUBJ, "temperature_2m").unwrap_err();
        assert!(err.contains("not numeric"), "{err}");
        assert!(err.contains("n/a"), "{err}");
        assert!(err.contains("seq 2"), "{err}");
    }

    #[test]
    fn the_highest_seq_row_wins() {
        let log = vec![
            obs(1, SUBJ, &[("temperature_2m", "9.1")]),
            obs(7, SUBJ, &[("temperature_2m", "11.3")]),
            obs(4, SUBJ, &[("temperature_2m", "10.0")]),
        ];
        let (v, _) = latest_value(&log, SUBJ, "temperature_2m").unwrap();
        assert_eq!(v, 11.3);
    }

    #[test]
    fn rows_without_the_prop_do_not_shadow_the_latest_value() {
        let log = vec![
            obs(1, SUBJ, &[("temperature_2m", "9.1")]),
            obs(9, SUBJ, &[("observed_at", "2026-11-15T09:00")]),
            obs(5, SUBJ, &[("temperature_2m", "10.0")]),
        ];
        let (v, _) = latest_value(&log, SUBJ, "temperature_2m").unwrap();
        assert_eq!(v, 10.0);
    }

    #[test]
    fn verified_when_the_measured_value_holds_within_tolerance() {
        let (v, delta) = verdict(9.1, 9.2, 5.0);
        assert_eq!(v, "VERIFIED");
        assert!((delta - 0.1).abs() < 1e-9, "{delta}");
    }

    #[test]
    fn refuted_when_the_world_moved_beyond_tolerance() {
        let (v, _) = verdict(9.1, 12.0, 5.0);
        assert_eq!(v, "REFUTED");
    }

    #[test]
    fn tolerance_is_relative_to_the_predicted_magnitude() {
        // 5% of 100 is 5: a move of 4 verifies. 5% of 0.1 is 0.005: the same
        // absolute move refutes — the basis tracks the prediction, not a
        // fixed unit.
        assert_eq!(verdict(100.0, 104.0, 5.0).0, "VERIFIED");
        assert_eq!(verdict(0.1, 0.106, 5.0).0, "REFUTED");
    }

    #[test]
    fn an_exact_match_verifies_at_any_tolerance() {
        assert_eq!(verdict(9.1, 9.1, 0.0).0, "VERIFIED");
    }
}

#[cfg(test)]
mod same_world_tests {
    use super::ensure_distinct;
    use std::path::Path;

    /// See ensure_distinct: same-path verify is a structural vacuous pass.
    /// The failing behavior was demonstrated live before this guard existed
    /// (the first weather cycle verified 8.7 against 8.7).
    #[test]
    fn same_path_verify_is_refused_as_vacuous() {
        let err = ensure_distinct(Path::new("/w"), Path::new("/w")).unwrap_err();
        assert!(err.contains("compare the world to itself"), "{err}");
        assert!(err.contains("Freeze the predicted state"), "{err}");
    }

    #[test]
    fn distinct_paths_verify_normally() {
        assert!(ensure_distinct(Path::new("/w0"), Path::new("/w1")).is_ok());
    }
}

#[cfg(test)]
mod stale_after_state_tests {
    use super::ensure_after_horizon;
    use chrono::{TimeZone, Utc};

    fn at(h: u32, m: u32, s: u32, ms: i64) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 15, h, m, s).unwrap() + chrono::Duration::milliseconds(ms)
    }

    /// Case (1) in ensure_after_horizon's doc: the T1 appended nothing,
    /// so the measured row IS the predicted row. Demonstrated live on the
    /// fx layer before this guard existed: the ECB weekend rate verified
    /// 1.1052 against 1.1052 with identical observed timestamps.
    #[test]
    fn same_timestamp_after_state_is_refused_as_vacuous() {
        let err = ensure_after_horizon(
            "ext:ecb-fx:fx:EUR:USD",
            at(11, 27, 23, 435),
            at(11, 27, 23, 435),
            1.0,
        )
        .unwrap_err();
        assert!(err.contains("no observation"), "{err}");
        assert!(err.contains("horizon's end"), "{err}");
        assert!(err.contains("no after-state to score against"), "{err}");
        // Both timestamps and the horizon are named, so the receipt shows
        // the equality and the un-spanned claim.
        assert!(err.contains("2026-11-15 11:27:23.435 UTC"), "{err}");
        assert!(err.contains("horizon 1h"), "{err}");
    }

    /// Case (2): distinct ingests, timestamps nanoseconds apart. A
    /// `meas_at > pred_at` check alone passes this while testing nothing
    /// about a 1h claim — found live with a two-world --from-cache probe
    /// immediately after case (1) was fixed.
    #[test]
    fn a_measurement_moments_after_the_prediction_is_also_vacuous() {
        assert!(ensure_after_horizon("s", at(12, 30, 55, 160), at(12, 30, 55, 212), 1.0).is_err());
    }

    #[test]
    fn an_older_after_state_is_also_refused() {
        // A frozen copy could in principle carry a row newer than the
        // live world's (a wrong-direction copy). The guard is on the
        // ordering, not on equality.
        assert!(ensure_after_horizon("s", at(12, 0, 0, 0), at(11, 0, 0, 0), 1.0).is_err());
    }

    /// The corrected weather cycle's shape: horizon 0.1h (6 min), the
    /// measured row 15 min later. This is what a real verify looks like.
    #[test]
    fn an_after_state_at_or_after_the_horizon_end_verifies_normally() {
        assert!(ensure_after_horizon("s", at(9, 56, 5, 0), at(10, 11, 14, 0), 0.1).is_ok());
        // Exactly at the horizon's end is the boundary: the claim covers
        // [pred_at, pred_at + h], so an observation at the end qualifies.
        assert!(ensure_after_horizon("s", at(11, 0, 0, 0), at(12, 0, 0, 0), 1.0).is_ok());
    }
}
