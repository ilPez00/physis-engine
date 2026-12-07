//! Explicit qualitative rules over the commonsense ontology.
//!
//! These are *inferences*, not observed facts and not hidden heuristics. Each
//! added assertion carries `Origin::Inferred`, a rule source id, and a
//! confidence. The rules are deliberately few and stated; a reader can reject
//! any of them by filtering that source. They exist because the public ontology
//! states type/class facts while the cap query needs approximate shape
//! properties; the rule is the bridge, and it is visible.

use crate::graph::{ConceptGraph, Origin};

pub const QUALITATIVE_SHAPE: &str = "rule:qualitative-shape";

/// Approximate morphology:
/// * celestial bodies, stars and sun-types are approximately spherical;
/// * organelles (including the cell nucleus) are approximately spherical;
/// * a metal disc is round.
///
/// The confidence is intentionally below observed/imported property edges.
pub fn apply_qualitative_shapes(g: &mut ConceptGraph) {
    let q = g.quality("shape", "round");
    let mut add: Vec<(String, f32, &'static str)> = Vec::new();
    for a in &g.assertions {
        if a.predicate != "is_a" {
            continue;
        }
        let (conf, reason) = match (a.subject.as_str(), a.object.as_str()) {
            (_, "celestial_body" | "star" | "sun_type") => (0.8, "celestial body ≈ spherical"),
            (_, "organelle") => (0.75, "organelle ≈ spherical (morphology, not universal)"),
            (_, "metal_disc") => (0.85, "a disc is round"),
            ("cell", "living_thing") => (0.75, "cell morphology ≈ spherical (approximation)"),
            _ => continue,
        };
        add.push((a.subject.clone(), conf, reason));
    }
    for (subject, confidence, reason) in add {
        let mut copy = g.clone();
        let before = copy.assertions.len();
        copy.relation(
            &subject,
            "has_shape",
            &q,
            Origin::Inferred,
            confidence,
            QUALITATIVE_SHAPE,
        );
        if copy.assertions.len() > before {
            if let Some(last) = copy.assertions.last_mut() {
                last.evidence.push(reason.to_string());
            }
            g.assertions = copy.assertions;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn rules_are_inferred_and_attributed() {
        let mut g = demo::combined();
        apply_qualitative_shapes(&mut g);
        let sun_round = g.assertions.iter().any(|a| {
            a.subject == "sun"
                && a.predicate == "has_shape"
                && a.object == "q:shape:round"
                && a.origin == Origin::Inferred
                && a.source == QUALITATIVE_SHAPE
        });
        assert!(sun_round, "sun should get an inferred round shape");
        assert!(g
            .assertions
            .iter()
            .all(|a| { !(a.source == QUALITATIVE_SHAPE && a.origin != Origin::Inferred) }));
    }
}
