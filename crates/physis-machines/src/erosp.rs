//! erosp — the relational machine, **Platonic** genealogy (Symposium 203b–e).
//!
//! Eros is the child of Penia (lack) and Poros (resource): a daimon forever in
//! between, never possessing yet never wholly without. The primitive is an
//! ascending **longing** — a directed reach from a subject toward what it lacks.
//!
//! It is eros only while the lack persists: a longing fully returned is sated,
//! handed to [`crate::polis`]. Twin of [`crate::erosa`]: same perception, inverse
//! reduction.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{mean_coherence, primitive, Coherence};

/// One directed reaching, with intensity (messages, time, attention).
#[derive(Debug, Clone)]
pub struct Reach {
    pub subject: String,
    pub object: String,
    pub weight: f32,
}

/// A lack that persists: the subject reaches more than returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Longing {
    pub subject: String,
    pub object: String,
    /// What the subject puts in.
    pub penia: f32,
    /// What comes back.
    pub poros: f32,
    /// `penia − poros`.
    pub intensity: f32,
    /// `poros / penia` in `[0, 1]`: how much resource the climb has.
    pub ascent: f32,
}

fn directed_flow(reaches: &[Reach]) -> HashMap<(String, String), f32> {
    let mut flow: HashMap<(String, String), f32> = HashMap::new();
    for r in reaches {
        *flow
            .entry((r.subject.clone(), r.object.clone()))
            .or_insert(0.0) += r.weight;
    }
    flow
}

/// Reduce reaches to longings; the sated relation (return ≥ reach) is rejected.
pub fn detect_longings(reaches: &[Reach]) -> Vec<Longing> {
    let flow = directed_flow(reaches);
    let mut out = Vec::new();
    for (subject, object) in flow.keys().map(|(s, o)| (s.clone(), o.clone())) {
        let penia = *flow.get(&(subject.clone(), object.clone())).unwrap_or(&0.0);
        if penia <= 0.0 {
            continue;
        }
        let poros = *flow.get(&(object.clone(), subject.clone())).unwrap_or(&0.0);
        if poros >= penia {
            continue; // sated → a settled bond, not eros
        }
        out.push(Longing {
            subject,
            object,
            penia,
            poros,
            intensity: penia - poros,
            ascent: (poros / penia).clamp(0.0, 1.0),
        });
    }
    out.sort_by(|a, b| {
        b.intensity
            .partial_cmp(&a.intensity)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Real drive *and* some resource to climb with — Diotima's ladder.
pub fn ascending(longings: &[Longing], min_intensity: f32, min_ascent: f32) -> Vec<&Longing> {
    longings
        .iter()
        .filter(|l| l.intensity >= min_intensity && l.ascent >= min_ascent)
        .collect()
}

/// Penia without Poros: the pursuit that leaves no trace, to be released.
pub fn hopeless(longings: &[Longing], max_ascent: f32) -> Vec<&Longing> {
    longings.iter().filter(|l| l.ascent <= max_ascent).collect()
}

impl Longing {
    /// A longing with *some* resource climbs; one with none is inert. A sated
    /// relation never reaches this type, so there is no third verdict.
    pub fn coherence(&self) -> Coherence {
        if self.ascent > 0.0 {
            1
        } else {
            -1
        }
    }
}

/// One observation per longing.
pub fn observations(longings: &[Longing]) -> Vec<Observation> {
    longings
        .iter()
        .map(|l| {
            primitive(
                "erosp",
                "longing",
                &format!("{}>{}", l.subject, l.object),
                l.coherence(),
                format!(
                    "longing: {} → {} (lack {:.1}, return {:.1}, ascent {:.2})",
                    l.subject, l.object, l.penia, l.poros, l.ascent
                ),
            )
        })
        .collect()
}

/// Elaborate: mean longing coherence.
pub fn reduce(longings: &[Longing]) -> f32 {
    mean_coherence(longings.iter().map(|l| l.coherence()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(subject: &str, object: &str, weight: f32) -> Reach {
        Reach {
            subject: subject.into(),
            object: object.into(),
            weight,
        }
    }

    #[test]
    fn a_longing_persists_only_while_lack_exceeds_return() {
        let reaches = vec![
            r("ann", "bob", 10.0),
            r("bob", "ann", 2.0),
            r("cy", "dee", 5.0),
            r("dee", "cy", 5.0),
        ];
        let longings = detect_longings(&reaches);
        assert_eq!(longings.len(), 1, "the sated pair is not eros");
        let ab = &longings[0];
        assert_eq!(
            (ab.subject.as_str(), ab.penia, ab.poros),
            ("ann", 10.0, 2.0)
        );
        assert!((ab.ascent - 0.2).abs() < 1e-6);
        assert_eq!(ascending(&longings, 5.0, 0.1).len(), 1);
    }

    #[test]
    fn a_longing_with_no_resource_is_hopeless() {
        let longings = detect_longings(&[r("ann", "bob", 10.0)]);
        assert_eq!(longings[0].poros, 0.0);
        assert_eq!(hopeless(&longings, 0.05).len(), 1);
        assert!(ascending(&longings, 1.0, 0.1).is_empty());
        assert_eq!(reduce(&longings), -1.0);
    }
}
