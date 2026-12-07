//! soma — the body machine.
//!
//! Perceive training sessions (load + recovery); reduce each to one of three
//! episodes. Elaborate by detecting *drift*: load rising while recovery falls,
//! the slip before injury or burnout.
//!
//! The noise is the session that asks nothing and restores nothing: it is not
//! an episode, it is a day off.

use physis_kernel::Observation;

use crate::{mean_coherence, primitive};

/// One session: `load` (training stress, 0–1) and `recovery` (readiness, 0–1).
#[derive(Debug, Clone)]
pub struct Session {
    pub day: u32,
    pub activity: String,
    pub load: f32,
    pub recovery: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// High load, adequate recovery — productive.
    Effort,
    /// Low load — restoring.
    Recovery,
    /// High load, poor recovery — digging a hole.
    Overreaching,
}

impl Status {
    pub fn coherence(self) -> i8 {
        match self {
            Status::Effort => 1,
            Status::Recovery => 0,
            Status::Overreaching => -1,
        }
    }
}

/// High load = ≥ 0.6; adequate recovery = ≥ 0.5.
pub fn classify(s: &Session) -> Status {
    if s.load >= 0.6 {
        if s.recovery >= 0.5 {
            Status::Effort
        } else {
            Status::Overreaching
        }
    } else {
        Status::Recovery
    }
}

/// Drift over the last `window` sessions: load trending up while recovery
/// trends down, first half against second half. Positive → drifting.
pub fn drift(sessions: &[Session], window: usize) -> f32 {
    let n = sessions.len();
    if n < window || window < 2 {
        return 0.0;
    }
    let slice = &sessions[n - window..];
    let half = window / 2;
    let mean = |xs: &[Session], f: fn(&Session) -> f32| {
        xs.iter().map(f).sum::<f32>() / xs.len().max(1) as f32
    };
    let load_rise = mean(&slice[half..], |s| s.load) - mean(&slice[..half], |s| s.load);
    let rec_fall = mean(&slice[..half], |s| s.recovery) - mean(&slice[half..], |s| s.recovery);
    load_rise + rec_fall
}

/// One observation per session, addressed by `<activity>:day<day>`.
pub fn observations(sessions: &[Session]) -> Vec<Observation> {
    sessions
        .iter()
        .map(|s| {
            let status = classify(s);
            primitive(
                "soma",
                "session",
                &format!("{}:day{}", s.activity, s.day),
                status.coherence(),
                format!(
                    "{} day {}: {:?} (load {:.2}, recovery {:.2})",
                    s.activity, s.day, status, s.load, s.recovery
                ),
            )
        })
        .collect()
}

/// Elaborate: mean per-session coherence. A positive drift is itself penalised
/// — the trend is the finding, not any single session.
pub fn reduce(sessions: &[Session], window: usize) -> f32 {
    let base = mean_coherence(sessions.iter().map(|s| classify(s).coherence()));
    if drift(sessions, window) > 0.5 {
        base - 0.5
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(day: u32, load: f32, recovery: f32) -> Session {
        Session {
            day,
            activity: "lift".into(),
            load,
            recovery,
        }
    }

    #[test]
    fn the_three_episodes_are_distinct() {
        assert_eq!(classify(&s(1, 0.8, 0.7)), Status::Effort);
        assert_eq!(classify(&s(2, 0.3, 0.9)), Status::Recovery);
        assert_eq!(classify(&s(3, 0.9, 0.3)), Status::Overreaching);
        assert_eq!(Status::Overreaching.coherence(), -1);
    }

    #[test]
    fn drift_detects_load_up_recovery_down() {
        let climbing = vec![
            s(1, 0.4, 0.9),
            s(2, 0.5, 0.8),
            s(3, 0.8, 0.5),
            s(4, 0.9, 0.4),
        ];
        assert!(drift(&climbing, 4) > 0.5);
        assert!(reduce(&climbing, 4) < 0.0, "drift penalises the window");
        let steady = vec![
            s(1, 0.6, 0.6),
            s(2, 0.6, 0.6),
            s(3, 0.6, 0.6),
            s(4, 0.6, 0.6),
        ];
        assert!(drift(&steady, 4).abs() < 0.01);
        assert_eq!(reduce(&steady, 4), 1.0);
    }
}
