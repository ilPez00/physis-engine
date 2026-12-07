//! erosa — the relational machine, **mythic** genealogy: Eros the child of Ares
//! (strife) and Aphrodite (love).
//!
//! Where [`crate::erosp`] is lack ascending, this eros is possessive desire that
//! conquers and holds. It is eros only as the child of BOTH parents: pure love
//! without strife is the gentle longing (`erosp`), pure strife without love is
//! mere aggression. Its pathology is strife overrunning love — jealousy.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::erosp::Reach;
use crate::{mean_coherence, primitive, Coherence};

/// A mythic erotic vector: a bond held by contest.
#[derive(Debug, Clone, PartialEq)]
pub struct Conquest {
    pub subject: String,
    pub object: String,
    /// Love present in both directions: `min(reach, back)`.
    pub aphrodite: f32,
    /// Rival pressure from others plus the subject's own seizing excess.
    pub ares: f32,
    pub rivals: usize,
    /// `min/max` of the two parents in `[0, 1]`; 1 is the coherent tension.
    pub balance: f32,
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

/// Reduce reaches to conquests; loveless strife and strifeless love are both
/// rejected.
pub fn detect_conquests(reaches: &[Reach]) -> Vec<Conquest> {
    let flow = directed_flow(reaches);
    let mut out = Vec::new();
    for (subject, object) in flow.keys().map(|(s, o)| (s.clone(), o.clone())) {
        let reach = *flow.get(&(subject.clone(), object.clone())).unwrap_or(&0.0);
        if reach <= 0.0 {
            continue;
        }
        let back = *flow.get(&(object.clone(), subject.clone())).unwrap_or(&0.0);
        let aphrodite = reach.min(back);
        let mut rival_pressure = 0.0;
        let mut rivals = 0usize;
        for ((from, to), w) in &flow {
            if to == &object && from != &subject && from != &object && *w > 0.0 {
                rival_pressure += *w;
                rivals += 1;
            }
        }
        let ares = rival_pressure + (reach - back).max(0.0);
        if aphrodite <= 0.0 || ares <= 0.0 {
            continue; // not the child of both parents
        }
        out.push(Conquest {
            subject,
            object,
            aphrodite,
            ares,
            rivals,
            balance: aphrodite.min(ares) / aphrodite.max(ares),
        });
    }
    out.sort_by(|a, b| {
        (b.aphrodite + b.ares)
            .partial_cmp(&(a.aphrodite + a.ares))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Love and strife in balance — the bond made vivid by contest.
pub fn passionate(conquests: &[Conquest], min_balance: f32) -> Vec<&Conquest> {
    conquests
        .iter()
        .filter(|c| c.balance >= min_balance)
        .collect()
}

/// Strife overrunning love — the possessive pathology, to be cooled.
pub fn jealous(conquests: &[Conquest]) -> Vec<&Conquest> {
    conquests.iter().filter(|c| c.ares > c.aphrodite).collect()
}

impl Conquest {
    /// Coherent in balance, incoherent when Ares eats Aphrodite.
    pub fn coherence(&self) -> Coherence {
        if self.ares > self.aphrodite {
            -1
        } else {
            1
        }
    }
}

/// One observation per conquest.
pub fn observations(conquests: &[Conquest]) -> Vec<Observation> {
    conquests
        .iter()
        .map(|c| {
            primitive(
                "erosa",
                "conquest",
                &format!("{}>{}", c.subject, c.object),
                c.coherence(),
                format!(
                    "conquest: {} → {} (love {:.1}, strife {:.1}, {} rivals, balance {:.2})",
                    c.subject, c.object, c.aphrodite, c.ares, c.rivals, c.balance
                ),
            )
        })
        .collect()
}

/// Elaborate: mean conquest coherence.
pub fn reduce(conquests: &[Conquest]) -> f32 {
    mean_coherence(conquests.iter().map(|c| c.coherence()))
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
    fn a_conquest_is_the_child_of_love_and_strife() {
        let reaches = vec![
            r("ann", "bob", 6.0),
            r("bob", "ann", 6.0),
            r("cy", "bob", 4.0), // rival for bob
        ];
        let conquests = detect_conquests(&reaches);
        let ab = conquests
            .iter()
            .find(|x| x.subject == "ann" && x.object == "bob")
            .unwrap();
        assert_eq!(ab.aphrodite, 6.0);
        assert_eq!(ab.rivals, 1);
        assert!(ab.ares >= 4.0);
        assert!(
            !conquests.iter().any(|x| x.subject == "cy"),
            "loveless, not eros"
        );
    }

    #[test]
    fn strifeless_love_belongs_to_erosp_and_jealousy_is_incoherent() {
        let calm = detect_conquests(&[r("ann", "bob", 5.0), r("bob", "ann", 5.0)]);
        assert!(calm.is_empty(), "Ares = 0 → not erosa");

        let tense = detect_conquests(&[
            r("ann", "bob", 2.0),
            r("bob", "ann", 6.0),
            r("cy", "bob", 9.0),
            r("dee", "bob", 9.0),
        ]);
        let ab = tense
            .iter()
            .find(|x| x.subject == "ann" && x.object == "bob")
            .unwrap();
        assert_eq!(
            jealous(&tense).len(),
            2,
            "both directions are strife-dominated"
        );
        assert_eq!(ab.coherence(), -1);
        assert_eq!(reduce(&tense), -1.0);
    }
}
