//! empedocles — the physical-machine machine.
//!
//! Perceive telemetry; reduce each reading to one of the four **elements**
//! (Earth/mechanical, Air/pneumatic, Fire/thermal, Water/hydraulic). Elaborate by
//! detecting anomaly — a deviation from the running baseline past threshold, the
//! Strife that pulls a reading away from its element's steady mixture.
//!
//! The same reducer reads chemistry: Fire is reaction heat, Water is coolant and
//! fluid level, Air is gas pressure and flow, Earth is solids and mechanics.
//!
//! Coherence maps directly: a reading is stable only while it sits near baseline.

use physis_kernel::Observation;

use crate::{mean_coherence, primitive, Coherence};

/// Empedocles' four roots, mapped to physical domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Element {
    /// Mechanical: vibration, torque, position, RPM.
    Earth,
    /// Pneumatic: air pressure, flow rate, valve state.
    Air,
    /// Thermal: temperature, heat flux, flame.
    Fire,
    /// Hydraulic / chemical: coolant, fluid, level.
    Water,
}

impl Element {
    /// Best-effort classification of a metric name. Hydraulic wins over thermal:
    /// a coolant temperature is Water, not Fire.
    pub fn of_metric(metric: &str) -> Element {
        let m = metric.to_ascii_lowercase();
        if m.contains("coolant") || m.contains("fluid") || m.contains("hydraul") {
            Element::Water
        } else if m.contains("temp")
            || m.contains("thermal")
            || m.contains("heat")
            || m.contains("flame")
        {
            Element::Fire
        } else if m.contains("valve")
            || m.contains("pneum")
            || (m.contains("air") && (m.contains("pressure") || m.contains("flow")))
        {
            Element::Air
        } else if m.contains("level") || m.contains("flow") {
            Element::Water
        } else {
            // vibration / torque / rpm / position / cpu / load: the solid root.
            Element::Earth
        }
    }
}

/// One telemetry sample: a reading against its running baseline.
#[derive(Debug, Clone)]
pub struct Reading {
    pub metric: String,
    pub value: f32,
    pub baseline: f32,
}

impl Reading {
    /// Signed departure from baseline.
    pub fn deviation(&self) -> f32 {
        self.value - self.baseline
    }
    pub fn element(&self) -> Element {
        Element::of_metric(&self.metric)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Near baseline — the mixture holds.
    Stable,
    /// Past threshold — Strife pulling the reading from its element.
    Anomaly,
}

impl Status {
    pub fn coherence(self) -> Coherence {
        match self {
            Status::Stable => 1,
            Status::Anomaly => -1,
        }
    }
}

/// Anomalous when `|deviation| > threshold`.
pub fn classify(r: &Reading, threshold: f32) -> Status {
    if r.deviation().abs() > threshold {
        Status::Anomaly
    } else {
        Status::Stable
    }
}

/// Slope over a window: `(last − first) / len`. A `|trend|` past `0.5` is itself
/// a strife signal, even when every single reading looks stable.
pub fn trend(values: &[f32]) -> f32 {
    if values.len() < 2 {
        return 0.0;
    }
    (values[values.len() - 1] - values[0]) / values.len() as f32
}

/// One observation per reading.
pub fn observations(readings: &[Reading], threshold: f32) -> Vec<Observation> {
    readings
        .iter()
        .map(|r| {
            let status = classify(r, threshold);
            primitive(
                "empedocles",
                "reading",
                &format!("{:?}/{}", r.element(), r.metric),
                status.coherence(),
                format!(
                    "{:?}/{}: {status:?} (value {:.2}, baseline {:.2}, dev {:+.2})",
                    r.element(),
                    r.metric,
                    r.value,
                    r.baseline,
                    r.deviation()
                ),
            )
        })
        .collect()
}

/// Elaborate: mean per-reading coherence, minus half a point for a sustained
/// trend.
pub fn reduce(readings: &[Reading], threshold: f32) -> f32 {
    let base = mean_coherence(readings.iter().map(|r| classify(r, threshold).coherence()));
    let vals: Vec<f32> = readings.iter().map(|r| r.value).collect();
    if trend(&vals).abs() > 0.5 {
        base - 0.5
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(metric: &str, value: f32, baseline: f32) -> Reading {
        Reading {
            metric: metric.into(),
            value,
            baseline,
        }
    }

    #[test]
    fn metric_names_map_to_the_four_roots() {
        assert_eq!(Element::of_metric("temp_coretemp"), Element::Fire);
        assert_eq!(Element::of_metric("valve_state"), Element::Air);
        assert_eq!(Element::of_metric("coolant_temp"), Element::Water);
        assert_eq!(Element::of_metric("spindle_rpm"), Element::Earth);
        assert_eq!(Element::of_metric("reactor_heat_flux"), Element::Fire);
    }

    #[test]
    fn deviation_past_threshold_is_an_anomaly_and_a_trend_is_penalised() {
        let bad = r("cpu_percent", 95.0, 40.0);
        assert_eq!(classify(&bad, 2.0), Status::Anomaly);
        assert_eq!(classify(&bad, 2.0).coherence(), -1);
        assert_eq!(classify(&r("cpu_percent", 41.0, 40.0), 2.0), Status::Stable);
        // both stable, but the window climbs 1 → 5: the trend is the finding.
        let climbing = [r("a", 1.0, 1.0), r("b", 5.0, 5.0)];
        assert_eq!(reduce(&climbing, 2.0), 0.5);
        assert_eq!(r("a", 1.0, 1.0).element(), Element::Earth);
    }
}
