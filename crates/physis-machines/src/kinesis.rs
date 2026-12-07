//! kinesis — the motion machine.
//!
//! Grounding: Aristotle's *Physics* — motion as the actualization of a
//! potential, and Zeno's arrow: motion is not a sum of static points. The
//! primitive is a **trajectory gestalt** (path length, net reach, straightness),
//! not a coordinate.
//!
//! The noise is sub-threshold jitter: segments below `min_move` are sensor
//! tremor, not motion, and a gesture made only of tremor never actualised one.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One sampled position (a pose keypoint or device coordinate).
#[derive(Debug, Clone, Copy)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// One sampled gesture, already extracted upstream.
#[derive(Debug, Clone)]
pub struct Gesture {
    pub label: String,
    pub points: Vec<Point>,
}

/// A motion reduced to its shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Motion {
    pub label: String,
    pub path: f32,
    pub net: f32,
    /// `net / path` in `[0, 1]`: 1 is a straight line, 0 a loop back home.
    pub straightness: f32,
    pub moves: usize,
}

fn dist(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

/// Reduce gestures to motions, dropping segments below `min_move` as jitter.
pub fn detect_motions(gestures: &[Gesture], min_move: f32) -> Vec<Motion> {
    let mut out = Vec::new();
    for g in gestures {
        if g.points.len() < 2 {
            continue;
        }
        let mut path = 0.0f32;
        let mut moves = 0usize;
        for w in g.points.windows(2) {
            let d = dist(w[0], w[1]);
            if d >= min_move {
                path += d;
                moves += 1;
            }
        }
        if path < min_move || moves == 0 {
            continue; // all jitter
        }
        let net = dist(g.points[0], *g.points.last().expect("len ≥ 2"));
        out.push(Motion {
            label: g.label.clone(),
            path,
            net,
            straightness: (net / path).clamp(0.0, 1.0),
            moves,
        });
    }
    out
}

/// True reaches: motions with real net displacement, not a wobble in place.
pub fn reaches(motions: &[Motion], min_net: f32) -> Vec<&Motion> {
    motions.iter().filter(|m| m.net >= min_net).collect()
}

/// A label whose repeated path length declines by at least `drop` from first to
/// last occurrence — a weakening gait to surface (pairs with `soma`).
pub fn degrading(motions: &[Motion], drop: f32) -> Vec<String> {
    let mut by_label: HashMap<&str, Vec<f32>> = HashMap::new();
    for m in motions {
        by_label.entry(&m.label).or_default().push(m.path);
    }
    let mut out: Vec<String> = by_label
        .into_iter()
        .filter(|(_, paths)| {
            paths.len() >= 2 && {
                let first = paths[0];
                let last = *paths.last().expect("non-empty");
                first > 0.0 && last <= first * (1.0 - drop)
            }
        })
        .map(|(label, _)| label.to_string())
        .collect();
    out.sort();
    out
}

/// One observation per motion. A motion that reaches is coherent; a gesture
/// that declines is not.
pub fn observations(motions: &[Motion]) -> Vec<Observation> {
    let weak: std::collections::HashSet<String> = degrading(motions, 0.2).into_iter().collect();
    motions
        .iter()
        .map(|m| {
            let coherence: Coherence = if weak.contains(m.label.as_str()) {
                -1
            } else {
                1
            };
            primitive(
                "kinesis",
                "motion",
                &format!("{}:{}", m.label, m.moves),
                coherence,
                format!(
                    "motion: {} (path {:.1}, reach {:.1}, straight {:.2})",
                    m.label, m.path, m.net, m.straightness
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    #[test]
    fn a_reach_is_detected_and_tremor_is_rejected() {
        let gestures = vec![
            Gesture {
                label: "reach".into(),
                points: vec![p(0.0, 0.0), p(5.0, 0.0), p(10.0, 0.0)],
            },
            Gesture {
                label: "tremor".into(),
                points: vec![p(0.0, 0.0), p(0.05, 0.0), p(0.0, 0.05), p(0.05, 0.05)],
            },
        ];
        let motions = detect_motions(&gestures, 0.5);
        assert_eq!(motions.len(), 1, "tremor rejected");
        let r = &motions[0];
        assert_eq!(r.label, "reach");
        assert!((r.path - 10.0).abs() < 1e-3);
        assert!((r.straightness - 1.0).abs() < 1e-3);
        assert_eq!(reaches(&motions, 5.0).len(), 1);
    }

    #[test]
    fn a_declining_gait_is_flagged_and_scored_against() {
        let gestures = vec![
            Gesture {
                label: "step".into(),
                points: vec![p(0.0, 0.0), p(10.0, 0.0)],
            },
            Gesture {
                label: "step".into(),
                points: vec![p(0.0, 0.0), p(6.0, 0.0)],
            },
            Gesture {
                label: "wave".into(),
                points: vec![p(0.0, 0.0), p(4.0, 0.0)],
            },
            Gesture {
                label: "wave".into(),
                points: vec![p(0.0, 0.0), p(4.0, 0.0)],
            },
        ];
        let motions = detect_motions(&gestures, 0.5);
        assert_eq!(degrading(&motions, 0.2), vec!["step".to_string()]);
        let obs = observations(&motions);
        assert_eq!(obs.len(), 4);
        assert_eq!(obs[0].get("coherence"), Some("-1"));
        assert_eq!(obs[2].get("coherence"), Some("1"));
    }
}
