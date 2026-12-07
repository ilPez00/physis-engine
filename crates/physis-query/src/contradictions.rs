//! The contradiction heat map (emergence.md: "one discrepancy is noise;
//! density is a finding"). Count disagreement per entity — typed ontology
//! violations and CONTRADICTS edges — and rank by density. Six fields where
//! three sources disagree about the same supplier is not six noise events;
//! it is one finding: that record is a fiction maintained by habit.
//!
//! Honesty rules: a cell counts evidence, never guesses causes; an entity
//! with one violation is reported too (the map shows all heat, the ranking
//! just orders it); empty map means no disagreement was observed, said out
//! loud rather than omitted.

use crate::engine::Snapshot;
use serde::Serialize;
use std::collections::BTreeMap;

/// One cell of the heat map: an entity and how much disagreement touches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeatCell {
    pub entity: String,
    /// Typed ontology violations naming this entity (as source or target).
    pub violations: usize,
    /// CONTRADICTS edges naming this entity (as source or target).
    pub contradicts: usize,
    /// Distinct reasons observed, oldest-first by first appearance.
    pub reasons: Vec<String>,
}

impl HeatCell {
    /// Total disagreement density touching this entity.
    pub fn mass(&self) -> usize {
        self.violations + self.contradicts
    }
}

/// Build the heat map, hottest first. Ties break by entity id so the map is
/// deterministic — the same world always renders the same map.
pub fn heat_map(snap: &Snapshot) -> Vec<HeatCell> {
    let mut cells: BTreeMap<String, HeatCell> = BTreeMap::new();
    let mut touch = |entity: String, reason: Option<&str>, violation: bool| {
        let cell = cells.entry(entity).or_insert_with(|| HeatCell {
            entity: String::new(),
            violations: 0,
            contradicts: 0,
            reasons: Vec::new(),
        });
        if violation {
            cell.violations += 1;
        } else {
            cell.contradicts += 1;
        }
        if let Some(reason) = reason {
            if !cell.reasons.iter().any(|r| r == reason) {
                cell.reasons.push(reason.to_string());
            }
        }
    };
    for v in &snap.contradictions {
        let reason = Some(v.reason.as_str());
        touch(v.source.clone(), reason, true);
        touch(v.target.clone(), reason, true);
    }
    for e in &snap.edges {
        if e.predicate == physis_kernel::RelationType::Contradicts {
            touch(e.source.0.clone(), None, false);
            touch(e.target.0.clone(), None, false);
        }
    }
    let mut out: Vec<HeatCell> = cells
        .into_iter()
        .map(|(entity, mut c)| {
            c.entity = entity;
            c
        })
        .collect();
    out.sort_by(|a, b| b.mass().cmp(&a.mass()).then(a.entity.cmp(&b.entity)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    use physis_ontology::OntologyViolation;

    fn violation(source: &str, target: &str, reason: &str) -> OntologyViolation {
        OntologyViolation {
            predicate: "owns".into(),
            source: source.into(),
            target: target.into(),
            reason: reason.into(),
            seq: 1,
        }
    }

    fn rel(source: &str, predicate: RelationType, target: &str) -> Relation {
        Relation {
            source: EntityId(source.into()),
            predicate,
            target: EntityId(target.into()),
            confidence: 0.9,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    fn snap(violations: Vec<OntologyViolation>, edges: Vec<Relation>) -> Snapshot {
        Snapshot {
            contradictions: violations,
            edges,
            ..Default::default()
        }
    }

    #[test]
    fn a_world_without_disagreement_has_an_empty_map_and_that_is_said() {
        let s = snap(vec![], vec![]);
        assert!(heat_map(&s).is_empty());
    }

    #[test]
    fn density_ranks_highest_first_and_counts_both_endpoints() {
        let s = snap(
            vec![
                violation("supplier:acme", "order:1", "cardinality"),
                violation("supplier:acme", "order:2", "cardinality"),
                violation("supplier:acme", "order:3", "unknown-kind"),
                violation("supplier:beta", "order:9", "cardinality"),
            ],
            vec![],
        );
        let map = heat_map(&s);
        assert_eq!(map[0].entity, "supplier:acme");
        assert_eq!(map[0].violations, 3);
        assert_eq!(map[0].mass(), 3);
        // everything else ties at mass 1 — deterministic id order
        assert_eq!(map[1].entity, "order:1");
        assert_eq!(map[2].entity, "order:2");
        assert_eq!(map[5].entity, "supplier:beta");
    }

    #[test]
    fn contradicts_edges_count_toward_the_heat() {
        let s = snap(
            vec![],
            vec![
                rel("source:osint", RelationType::Contradicts, "supplier:acme"),
                rel("source:crm", RelationType::Contradicts, "supplier:acme"),
            ],
        );
        let map = heat_map(&s);
        assert_eq!(map[0].entity, "supplier:acme");
        assert_eq!(map[0].contradicts, 2);
        assert!(map[0].reasons.is_empty(), "edges carry no reason text");
    }

    #[test]
    fn reasons_are_deduplicated_per_entity() {
        let s = snap(
            vec![
                violation("supplier:acme", "order:1", "cardinality"),
                violation("supplier:acme", "order:2", "cardinality"),
                violation("supplier:acme", "order:3", "unknown-kind"),
            ],
            vec![],
        );
        let map = heat_map(&s);
        assert_eq!(map[0].reasons, vec!["cardinality", "unknown-kind"]);
    }

    #[test]
    fn one_violation_is_still_on_the_map() {
        let s = snap(
            vec![violation("supplier:acme", "order:1", "cardinality")],
            vec![],
        );
        let map = heat_map(&s);
        assert_eq!(map.len(), 2, "both endpoints show their heat");
        assert_eq!(map[0].violations, 1);
    }
}
