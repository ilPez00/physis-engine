//! Structural orphanhood (emergence.md: "degree anomalies against expected
//! type are shadow-asset and shadow-access detectors, and they're cheap").
//! Negative-space querying: absence as a first-class result.
//!
//! v0 honesty: without per-domain expected-type profiles (a later
//! refinement), the map reports two structural shapes only — shadow assets
//! (an entity pointing at many things while nothing points back: a service
//! with dependencies and no owner is the doc's example) and isolated
//! entities (no edges either way). Both are labelled as shapes, not
//! verdicts; a leaf file with no dependents is normal, so the map orders by
//! out-degree to surface the anomalous ones first.

use crate::engine::Snapshot;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Orphan {
    pub entity: String,
    pub kind: Option<String>,
    pub out_degree: usize,
    pub in_degree: usize,
    /// `shadow-asset` (out > 0, in == 0) or `isolated` (both zero).
    pub class: &'static str,
}

/// The orphan map: shadow assets first (highest out-degree, nothing points
/// back), then isolated entities. Deterministic: ties break by id.
pub fn orphans(snap: &Snapshot) -> Vec<Orphan> {
    let mut degree: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for id in snap.entities.keys() {
        degree.entry(id.clone()).or_default();
    }
    for e in &snap.edges {
        degree.entry(e.source.0.clone()).or_default().0 += 1;
        degree.entry(e.target.0.clone()).or_default().1 += 1;
    }
    let mut out: Vec<Orphan> = degree
        .into_iter()
        .filter_map(|(entity, (out_degree, in_degree))| {
            let class = if in_degree == 0 && out_degree > 0 {
                "shadow-asset"
            } else if in_degree == 0 && out_degree == 0 {
                "isolated"
            } else {
                return None;
            };
            Some(Orphan {
                kind: snap.entities.get(&entity).map(|e| e.kind.clone()),
                entity,
                out_degree,
                in_degree,
                class,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.out_degree
            .cmp(&a.out_degree)
            .then(a.entity.cmp(&b.entity))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::{EntityId, Relation, RelationType};

    fn rel(source: &str, target: &str) -> Relation {
        Relation {
            source: EntityId(source.into()),
            predicate: RelationType::DependsOn,
            target: EntityId(target.into()),
            confidence: 0.9,
            provenance: vec![1],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        }
    }

    fn snap(edges: Vec<Relation>, entities: &[(&str, &str)]) -> Snapshot {
        let mut s = Snapshot {
            edges,
            ..Default::default()
        };
        for (id, kind) in entities {
            s.entities.insert(
                id.to_string(),
                Entity {
                    id: EntityId(id.to_string()),
                    kind: kind.to_string(),
                    label: id.to_string(),
                    evidence: vec![1],
                },
            );
        }
        s
    }

    #[test]
    fn a_well_referred_entity_is_not_an_orphan() {
        let s = snap(vec![rel("file:a", "file:b"), rel("file:c", "file:a")], &[]);
        // file:a: in 1, out 1 — referenced both ways. file:b: in 1. file:c: out 1, in 0.
        let map = orphans(&s);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].entity, "file:c");
        assert_eq!(map[0].class, "shadow-asset");
    }

    #[test]
    fn shadow_assets_rank_by_out_degree() {
        let s = snap(
            vec![
                rel("svc:big", "db:1"),
                rel("svc:big", "db:2"),
                rel("svc:big", "db:3"),
                rel("svc:small", "db:1"),
            ],
            &[("svc:big", "service"), ("svc:small", "service")],
        );
        let map = orphans(&s);
        assert_eq!(map[0].entity, "svc:big");
        assert_eq!(map[0].out_degree, 3);
        assert_eq!(map[0].in_degree, 0);
        assert_eq!(map[0].kind.as_deref(), Some("service"));
        assert_eq!(map[1].entity, "svc:small");
    }

    #[test]
    fn an_isolated_entity_is_reported_as_its_own_class() {
        let s = snap(vec![], &[("file:lonely", "file")]);
        let map = orphans(&s);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].class, "isolated");
        assert_eq!(map[0].out_degree, 0);
        assert_eq!(map[0].in_degree, 0);
    }

    #[test]
    fn a_world_without_edges_has_no_orphans() {
        assert!(orphans(&snap(vec![], &[])).is_empty());
    }
}
