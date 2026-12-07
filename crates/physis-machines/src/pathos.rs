//! pathos — the affective machine.
//!
//! Grounding: the Stoic *pathē* and Spinoza's affects — emotion as a movement of
//! the soul's power of acting, indexed to a cause. The primitive is an **affect
//! pattern**: a recurring trigger carrying a valence (pleasure ↔ pain) and an
//! arousal (calm ↔ activated).
//!
//! The noise is the flat episode: near-zero on both axes, no movement of the
//! soul, no pattern. Composing the patterns marks the *amplifiers* and the
//! *soothers*.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{mean_coherence, primitive, Coherence};

/// One affective episode tied to a trigger. `valence` ∈ [-1, 1]; `arousal` ∈ [0, 1].
#[derive(Debug, Clone)]
pub struct Episode {
    pub trigger: String,
    pub valence: f32,
    pub arousal: f32,
}

/// The mean valence/arousal a trigger carries.
#[derive(Debug, Clone, PartialEq)]
pub struct Affect {
    pub trigger: String,
    pub valence: f32,
    pub arousal: f32,
    pub count: usize,
}

impl Affect {
    /// Coherent when the pattern *moves* and is pleasant; inert when pleasant and
    /// calm; incoherent when it moves toward pain.
    pub fn coherence(&self) -> Coherence {
        if self.valence < 0.0 {
            -1
        } else if self.arousal >= 0.5 {
            1
        } else {
            0
        }
    }
}

/// Reduce episodes to recurring affect patterns, dropping flat ones.
pub fn detect_affects(episodes: &[Episode], min_count: usize, flat: f32) -> Vec<Affect> {
    let min = min_count.max(1);
    let mut agg: HashMap<&str, (f32, f32, usize)> = HashMap::new();
    for e in episodes {
        if e.valence.abs() < flat && e.arousal < flat {
            continue; // flat — no movement of the soul
        }
        let a = agg.entry(&e.trigger).or_insert((0.0, 0.0, 0));
        a.0 += e.valence;
        a.1 += e.arousal;
        a.2 += 1;
    }
    let mut out: Vec<Affect> = agg
        .into_iter()
        .filter(|(_, (_, _, n))| *n >= min)
        .map(|(trigger, (vsum, asum, count))| Affect {
            trigger: trigger.to_string(),
            valence: vsum / count as f32,
            arousal: asum / count as f32,
            count,
        })
        .collect();
    out.sort_by(|a, b| {
        b.arousal
            .partial_cmp(&a.arousal)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Negative valence with high arousal — what activates distress.
pub fn amplifiers(affects: &[Affect], min_arousal: f32) -> Vec<&Affect> {
    affects
        .iter()
        .filter(|a| a.valence < 0.0 && a.arousal >= min_arousal)
        .collect()
}

/// Positive valence with low arousal — what restores calm.
pub fn soothers(affects: &[Affect], max_arousal: f32) -> Vec<&Affect> {
    affects
        .iter()
        .filter(|a| a.valence > 0.0 && a.arousal <= max_arousal)
        .collect()
}

/// One observation per affect pattern.
pub fn observations(affects: &[Affect]) -> Vec<Observation> {
    affects
        .iter()
        .map(|a| {
            primitive(
                "pathos",
                "affect",
                &a.trigger,
                a.coherence(),
                format!(
                    "affect: {} (valence {:+0.2}, arousal {:.2}, ×{})",
                    a.trigger, a.valence, a.arousal, a.count
                ),
            )
        })
        .collect()
}

/// Elaborate: mean affect coherence.
pub fn reduce(affects: &[Affect]) -> f32 {
    mean_coherence(affects.iter().map(|a| a.coherence()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(trigger: &str, valence: f32, arousal: f32) -> Episode {
        Episode {
            trigger: trigger.into(),
            valence,
            arousal,
        }
    }

    #[test]
    fn recurring_affects_are_averaged_and_flat_episodes_are_noise() {
        let episodes = vec![
            ep("deadline", -0.8, 0.9),
            ep("deadline", -0.6, 0.8),
            ep("walk", 0.7, 0.2),
            ep("walk", 0.6, 0.25),
            ep("commute", 0.02, 0.03),
            ep("commute", -0.01, 0.02),
        ];
        let affects = detect_affects(&episodes, 2, 0.1);
        let dl = affects.iter().find(|a| a.trigger == "deadline").unwrap();
        assert!((dl.valence - (-0.7)).abs() < 1e-3);
        assert!((dl.arousal - 0.85).abs() < 1e-3);
        assert!(!affects.iter().any(|a| a.trigger == "commute"));
        assert_eq!(amplifiers(&affects, 0.5).len(), 1);
        assert_eq!(soothers(&affects, 0.5).len(), 1);
    }

    #[test]
    fn the_three_coherence_verdicts_are_reachable() {
        let affects = detect_affects(
            &[
                ep("deadline", -0.8, 0.9),
                ep("deadline", -0.6, 0.8),
                ep("walk", 0.7, 0.2),
                ep("walk", 0.6, 0.25),
                ep("gig", 0.9, 0.9),
                ep("gig", 0.8, 0.8),
            ],
            2,
            0.1,
        );
        let score = |t: &str| affects.iter().find(|a| a.trigger == t).unwrap().coherence();
        assert_eq!(score("deadline"), -1);
        assert_eq!(score("walk"), 0);
        assert_eq!(score("gig"), 1);
        assert_eq!(reduce(&affects), 0.0);
    }
}
