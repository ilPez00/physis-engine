//! OEE — Overall Equipment Effectiveness, `Availability × Performance × Quality`.
//!
//! The lean / Industry-4.0 KPI, reduced the same way every other machine is: a
//! shift is perceived as stops and counts, reduced to three ratios, elaborated
//! into a Pareto of the six big losses so the biggest one is targeted first.
//!
//! Quality is the same fact the engine tracks elsewhere as coherence: a good
//! part is a coherent output, a scrap part is not. Each factor is charged against
//! exactly two of the six losses, which is what keeps the arithmetic honest —
//! a stop reason that maps to no factor is a planned stop, not a loss.

use std::collections::BTreeMap;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// Why a machine stopped or under-produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Unplanned failure. Availability loss.
    Breakdown,
    /// Changeover / tooling / adjustment. Availability loss.
    SetupAdjustment,
    /// Short stoppage, jam, blocked or starved. Performance loss.
    MinorStop,
    /// Running below ideal cycle time. Performance loss.
    ReducedSpeed,
    /// Break, no demand, no scheduled production. NOT a loss against the machine.
    PlannedStop,
}

/// Which OEE factor a loss is charged against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossFactor {
    Availability,
    Performance,
    Quality,
    /// Planned — excluded from planned production time.
    None,
}

impl StopReason {
    pub fn factor(self) -> LossFactor {
        match self {
            StopReason::Breakdown | StopReason::SetupAdjustment => LossFactor::Availability,
            StopReason::MinorStop | StopReason::ReducedSpeed => LossFactor::Performance,
            StopReason::PlannedStop => LossFactor::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StopReason::Breakdown => "Breakdown",
            StopReason::SetupAdjustment => "Setup & Adjustment",
            StopReason::MinorStop => "Minor Stop / Idling",
            StopReason::ReducedSpeed => "Reduced Speed",
            StopReason::PlannedStop => "Planned Stop",
        }
    }
}

/// A single recorded stoppage.
#[derive(Debug, Clone)]
pub struct StopEvent {
    pub reason: StopReason,
    pub duration_secs: f32,
}

/// One machine's shift accumulator.
#[derive(Debug, Clone)]
pub struct Shift {
    pub machine_id: String,
    /// Scheduled time for the shift, in seconds (8 h = 28800).
    pub shift_length_secs: f32,
    /// Theoretical fastest time to make one good part, in seconds.
    pub ideal_cycle_time_secs: f32,
    pub stops: Vec<StopEvent>,
    /// Good + scrap.
    pub total_count: u64,
    /// Parts that passed quality.
    pub good_count: u64,
}

impl Shift {
    pub fn new(
        machine_id: impl Into<String>,
        shift_length_secs: f32,
        ideal_cycle_time_secs: f32,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            shift_length_secs: shift_length_secs.max(0.0),
            ideal_cycle_time_secs: ideal_cycle_time_secs.max(0.0),
            stops: Vec::new(),
            total_count: 0,
            good_count: 0,
        }
    }

    pub fn record_stop(&mut self, reason: StopReason, duration_secs: f32) {
        self.stops.push(StopEvent {
            reason,
            duration_secs: duration_secs.max(0.0),
        });
    }

    pub fn record_production(&mut self, good: u64, scrap: u64) {
        self.good_count += good;
        self.total_count += good + scrap;
    }

    fn unplanned_stop_secs(&self) -> f32 {
        self.stops
            .iter()
            .filter(|s| s.reason.factor() == LossFactor::Availability)
            .map(|s| s.duration_secs)
            .sum()
    }

    fn planned_stop_secs(&self) -> f32 {
        self.stops
            .iter()
            .filter(|s| s.reason == StopReason::PlannedStop)
            .map(|s| s.duration_secs)
            .sum()
    }

    /// The report for this shift.
    pub fn compute(&self) -> Report {
        // Planned production time = shift − planned (non-charged) stops.
        let planned_production_time = (self.shift_length_secs - self.planned_stop_secs()).max(0.0);
        let run_time = (planned_production_time - self.unplanned_stop_secs()).max(0.0);

        let availability = ratio(run_time, planned_production_time);
        // Capped at 1.0: a machine cannot truly beat its ideal cycle, so a value
        // above it means the cycle time is wrong, not that the machine is fast.
        let performance = if run_time > 0.0 {
            ((self.ideal_cycle_time_secs * self.total_count as f32) / run_time).min(1.0)
        } else {
            0.0
        };
        let quality = ratio(self.good_count as f32, self.total_count as f32);

        Report {
            machine_id: self.machine_id.clone(),
            availability,
            performance,
            quality,
            oee: availability * performance * quality,
            planned_production_time_secs: planned_production_time,
            run_time_secs: run_time,
            availability_loss_secs: self.unplanned_stop_secs(),
            quality_loss_parts: self.total_count.saturating_sub(self.good_count),
            losses: self.loss_breakdown(),
        }
    }

    /// Six-big-losses Pareto, descending — target the biggest first.
    fn loss_breakdown(&self) -> Vec<LossBucket> {
        let mut secs: BTreeMap<&'static str, (StopReason, f32)> = BTreeMap::new();
        for s in &self.stops {
            if s.reason == StopReason::PlannedStop {
                continue;
            }
            secs.entry(s.reason.label()).or_insert((s.reason, 0.0)).1 += s.duration_secs;
        }
        let mut buckets: Vec<LossBucket> = secs
            .into_values()
            .map(|(reason, duration_secs)| LossBucket {
                reason,
                factor: reason.factor(),
                duration_secs,
            })
            .collect();
        buckets.sort_by(|a, b| {
            b.duration_secs
                .partial_cmp(&a.duration_secs)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        buckets
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LossBucket {
    pub reason: StopReason,
    pub factor: LossFactor,
    pub duration_secs: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub machine_id: String,
    /// All three in `[0, 1]`.
    pub availability: f32,
    pub performance: f32,
    pub quality: f32,
    pub oee: f32,
    pub planned_production_time_secs: f32,
    pub run_time_secs: f32,
    pub availability_loss_secs: f32,
    pub quality_loss_parts: u64,
    /// Descending by time lost.
    pub losses: Vec<LossBucket>,
}

impl Report {
    /// 0.85 is the long-standing world-class OEE benchmark.
    pub fn world_class(&self) -> bool {
        self.oee >= 0.85
    }

    /// Coherent at or above the benchmark, incoherent below half of it.
    pub fn coherence(&self) -> Coherence {
        if self.oee >= 0.85 {
            1
        } else if self.oee < 0.425 {
            -1
        } else {
            0
        }
    }
}

fn ratio(num: f32, den: f32) -> f32 {
    if den > 0.0 {
        (num / den).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One observation per shift, carrying all three factors.
pub fn observations(shift: &Shift) -> Vec<Observation> {
    let report = shift.compute();
    vec![primitive(
        "oee",
        "shift",
        &shift.machine_id,
        report.coherence(),
        format!(
            "{}: OEE {:.1}% (A {:.1}% × P {:.1}% × Q {:.1}%), losses {:?}",
            shift.machine_id,
            report.oee * 100.0,
            report.availability * 100.0,
            report.performance * 100.0,
            report.quality * 100.0,
            report
                .losses
                .iter()
                .map(|l| (l.reason.label(), l.duration_secs))
                .collect::<Vec<_>>()
        ),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shift() -> Shift {
        let mut s = Shift::new("cnc-1", 28_800.0, 60.0); // 8 h, ideal 1 part/min
        s.record_stop(StopReason::Breakdown, 1_800.0); // 30 min → availability
        s.record_stop(StopReason::PlannedStop, 3_600.0); // lunch, excluded
        s.record_production(180, 20); // 200 parts, 10% scrap
        s
    }

    #[test]
    fn the_three_factors_are_computed_against_the_right_denominators() {
        let r = shift().compute();
        // planned production = 28800 − 3600 = 25200; run = 25200 − 1800 = 23400
        assert_eq!(r.planned_production_time_secs, 25_200.0);
        assert_eq!(r.run_time_secs, 23_400.0);
        assert!((r.availability - 23_400.0 / 25_200.0).abs() < 1e-6);
        // ideal 60 s × 200 parts = 12000 s of work inside 23400 s of run time
        assert!((r.performance - 12_000.0 / 23_400.0).abs() < 1e-6);
        assert!((r.quality - 0.9).abs() < 1e-6);
        let expected = (23_400.0 / 25_200.0) * (12_000.0 / 23_400.0) * 0.9;
        assert!((r.oee - expected).abs() < 1e-5);
        assert!(!r.world_class());
    }

    #[test]
    fn a_planned_stop_is_not_charged_and_the_pareto_is_descending() {
        let r = shift().compute();
        assert_eq!(r.losses.len(), 1, "the planned stop is not a loss");
        assert_eq!(r.losses[0].reason, StopReason::Breakdown);
        assert_eq!(r.losses[0].factor, LossFactor::Availability);

        let mut good = Shift::new("cnc-2", 3_600.0, 10.0);
        good.record_production(360, 0); // perfect hour
        let perfect = good.compute();
        assert_eq!(perfect.oee, 1.0);
        assert!(perfect.world_class());
        assert_eq!(observations(&good)[0].get("coherence"), Some("1"));

        let mut dead = Shift::new("cnc-3", 3_600.0, 10.0);
        dead.record_stop(StopReason::Breakdown, 3_600.0);
        assert_eq!(dead.compute().coherence(), -1);
    }
}
