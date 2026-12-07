//! polis — the social-graph machine.
//!
//! Perceive directed interactions (who reached whom, how much); reduce to
//! **ties** carrying a *reciprocity* (is the flow mutual?). Elaborate by telling
//! the strengthening tie (mutual, warm) from the fading one (one-sided).
//!
//! A tie is coherent when it is reciprocated — affinity that flows both ways.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One directed interaction with a weight (messages, time, help given).
#[derive(Debug, Clone)]
pub struct Interaction {
    pub from: String,
    pub to: String,
    pub weight: f32,
}

/// An undirected tie between two parties.
#[derive(Debug, Clone, PartialEq)]
pub struct Tie {
    pub a: String,
    pub b: String,
    /// Total interaction weight, both directions.
    pub strength: f32,
    /// `min/max` of the two directions in `[0, 1]`; 1 is equal.
    pub reciprocity: f32,
}

const FADING_BELOW: f32 = 0.5;

fn key(x: &str, y: &str) -> (String, String) {
    if x <= y {
        (x.into(), y.into())
    } else {
        (y.into(), x.into())
    }
}

/// Aggregate directed interactions into undirected ties with reciprocity.
pub fn ties(interactions: &[Interaction]) -> Vec<Tie> {
    let mut flow: HashMap<(String, String), (f32, f32)> = HashMap::new();
    for i in interactions {
        let (a, b) = key(&i.from, &i.to);
        let e = flow.entry((a.clone(), b.clone())).or_insert((0.0, 0.0));
        if i.from == a {
            e.0 += i.weight;
        } else {
            e.1 += i.weight;
        }
    }
    let mut out: Vec<Tie> = flow
        .into_iter()
        .map(|((a, b), (ab, ba))| {
            let (lo, hi) = if ab <= ba { (ab, ba) } else { (ba, ab) };
            Tie {
                a,
                b,
                strength: ab + ba,
                reciprocity: if hi > 0.0 { lo / hi } else { 0.0 },
            }
        })
        .collect();
    out.sort_by(|x, y| {
        y.strength
            .partial_cmp(&x.strength)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Strong *and* reciprocated.
pub fn strengthening(ties: &[Tie], min_strength: f32, min_reciprocity: f32) -> Vec<&Tie> {
    ties.iter()
        .filter(|t| t.strength >= min_strength && t.reciprocity >= min_reciprocity)
        .collect()
}

/// One-sided despite some contact — the relationship to tend before it lapses.
pub fn fading(ties: &[Tie], max_reciprocity: f32) -> Vec<&Tie> {
    ties.iter()
        .filter(|t| t.strength > 0.0 && t.reciprocity < max_reciprocity)
        .collect()
}

/// Coherent when reciprocated above [`FADING_BELOW`]; a tie at exactly zero
/// strength was never a tie and does not occur here.
pub fn coherence_of(t: &Tie) -> Coherence {
    if t.reciprocity >= FADING_BELOW {
        1
    } else {
        -1
    }
}

/// One observation per tie.
pub fn observations(ties: &[Tie]) -> Vec<Observation> {
    ties.iter()
        .map(|t| {
            primitive(
                "polis",
                "tie",
                &format!("{}~{}", t.a, t.b),
                coherence_of(t),
                format!(
                    "tie: {}–{} (strength {:.1}, reciprocity {:.2})",
                    t.a, t.b, t.strength, t.reciprocity
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(from: &str, to: &str, w: f32) -> Interaction {
        Interaction {
            from: from.into(),
            to: to.into(),
            weight: w,
        }
    }

    #[test]
    fn ties_aggregate_with_reciprocity() {
        let interactions = vec![
            i("ann", "bob", 5.0),
            i("bob", "ann", 5.0),
            i("ann", "cy", 8.0),
            i("cy", "ann", 1.0),
        ];
        let t = ties(&interactions);
        let ab = t.iter().find(|x| x.a == "ann" && x.b == "bob").unwrap();
        assert_eq!(ab.strength, 10.0);
        assert!((ab.reciprocity - 1.0).abs() < 1e-6);
        let ac = t.iter().find(|x| x.b == "cy").unwrap();
        assert!((ac.reciprocity - 0.125).abs() < 1e-6);
        assert_eq!(strengthening(&t, 8.0, 0.8).len(), 1);
        assert_eq!(fading(&t, 0.5).len(), 1);
    }

    #[test]
    fn a_lopsided_tie_is_scored_against() {
        let t = ties(&[i("ann", "cy", 8.0), i("cy", "ann", 1.0)]);
        assert_eq!(coherence_of(&t[0]), -1);
        assert_eq!(observations(&t)[0].get("coherence"), Some("-1"));
        let mutual = ties(&[i("a", "b", 3.0), i("b", "a", 3.0)]);
        assert_eq!(coherence_of(&mutual[0]), 1);
    }
}
