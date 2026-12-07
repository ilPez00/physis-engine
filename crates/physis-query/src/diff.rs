//! `physis changed` — what changed between two states of the world (magic
//! track M2). A surface over the existing fold: diff two snapshots by
//! identity (entity ids, edge keys, observation seqs). Honesty rules: a
//! rename is reported as remove+add because the identity graph does not
//! exist yet — never silently relabelled; the observation delta is a seq
//! range, not a re-derivation.

use crate::engine::Snapshot;

/// One edge, addressed the way the world addresses it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct EdgeKey {
    pub source: String,
    pub predicate: String,
    pub target: String,
}

/// What changed between an earlier and a later snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ChangeReport {
    pub entities_added: Vec<String>,
    pub entities_removed: Vec<String>,
    /// Same id, changed content: kind or label differs between the two
    /// states. The evidence set is deliberately not compared — it moves
    /// with every re-observation and would drown the signal.
    pub entities_changed: Vec<String>,
    pub edges_added: Vec<EdgeKey>,
    pub edges_removed: Vec<EdgeKey>,
    /// First seq present in `new` but not in `old`, when there is one.
    pub observations_new_from: Option<u64>,
    /// How many observations the later state holds beyond the earlier.
    pub observations_new_count: usize,
}

impl ChangeReport {
    /// True when nothing changed — the honest "no change" answer.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn edge_key(
    source: &physis_kernel::EntityId,
    predicate: &physis_kernel::RelationType,
    target: &physis_kernel::EntityId,
) -> EdgeKey {
    EdgeKey {
        source: source.0.clone(),
        predicate: predicate.as_str().to_string(),
        target: target.0.clone(),
    }
}

/// Diff two states of the world. `old` is the earlier snapshot, `new` the
/// later one; direction is carried by the caller.
pub fn changed_between(old: &Snapshot, new: &Snapshot) -> ChangeReport {
    let entity_ids = |s: &Snapshot| {
        s.entities
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (before, after) = (entity_ids(old), entity_ids(new));

    let edges = |s: &Snapshot| {
        s.edges
            .iter()
            .map(|e| edge_key(&e.source, &e.predicate, &e.target))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (old_edges, new_edges) = (edges(old), edges(new));

    let old_max_seq = old.observations.iter().map(|o| o.seq).max();
    let fresh: Vec<u64> = new
        .observations
        .iter()
        .map(|o| o.seq)
        .filter(|seq| old_max_seq.is_none_or(|m| *seq > m))
        .collect();

    let mut entities_changed = Vec::new();
    for id in before.intersection(&after) {
        let (a, b) = (&old.entities[id], &new.entities[id]);
        if a.kind != b.kind || a.label != b.label {
            entities_changed.push(id.clone());
        }
    }

    ChangeReport {
        entities_added: after.difference(&before).cloned().collect(),
        entities_removed: before.difference(&after).cloned().collect(),
        entities_changed,
        edges_added: new_edges.difference(&old_edges).cloned().collect(),
        edges_removed: old_edges.difference(&new_edges).cloned().collect(),
        observations_new_from: fresh.first().copied(),
        observations_new_count: fresh.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::{
        EntityId, Observation, ObservationSource, Relation, RelationType, TemporalValidity,
    };

    fn obs(seq: u64, subject: &str) -> Observation {
        Observation {
            seq,
            at: chrono::Utc::now(),
            duration_ms: None,
            source: ObservationSource("fs".into()),
            subject: subject.into(),
            body: String::new(),
            produced_by: None,
            props: Default::default(),
        }
    }

    fn entity(id: &str) -> (String, Entity) {
        (
            id.to_string(),
            Entity {
                id: EntityId(id.into()),
                kind: "file".into(),
                label: id.into(),
                evidence: vec![1],
            },
        )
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

    fn snap(
        obs: Vec<Observation>,
        entities: Vec<(String, Entity)>,
        edges: Vec<Relation>,
    ) -> Snapshot {
        let mut s = Snapshot {
            observations: obs,
            edges,
            ..Default::default()
        };
        for (k, e) in entities {
            s.entities.insert(k, e);
        }
        s
    }

    #[test]
    fn identical_worlds_report_no_change() {
        let s = snap(
            vec![obs(1, "file:a.txt")],
            vec![entity("file:a.txt")],
            vec![],
        );
        assert!(changed_between(&s, &s).is_empty());
    }

    #[test]
    fn added_and_removed_entities_are_named() {
        let old = snap(vec![], vec![entity("file:a.txt")], vec![]);
        let new = snap(
            vec![],
            vec![entity("file:a.txt"), entity("file:b.txt")],
            vec![],
        );
        let r = changed_between(&old, &new);
        assert_eq!(r.entities_added, vec!["file:b.txt".to_string()]);
        assert!(r.entities_removed.is_empty());
        let back = changed_between(&new, &old);
        assert_eq!(back.entities_removed, vec!["file:b.txt".to_string()]);
    }

    #[test]
    fn a_rename_is_remove_plus_add_not_a_relabel() {
        let old = snap(vec![], vec![entity("file:a.txt")], vec![]);
        let new = snap(vec![], vec![entity("file:a2.txt")], vec![]);
        let r = changed_between(&old, &new);
        assert_eq!(r.entities_removed, vec!["file:a.txt".to_string()]);
        assert_eq!(r.entities_added, vec!["file:a2.txt".to_string()]);
    }

    #[test]
    fn a_same_id_content_change_is_named_not_hidden() {
        let old = snap(vec![], vec![entity("file:a.txt")], vec![]);
        let mut ents = vec![entity("file:a.txt")];
        ents[0].1.label = "invoice (renamed)".into();
        let new = snap(vec![], ents, vec![]);
        let r = changed_between(&old, &new);
        assert!(r.entities_added.is_empty() && r.entities_removed.is_empty());
        assert_eq!(r.entities_changed, vec!["file:a.txt".to_string()]);
        // pure evidence churn (re-observation) is not a content change
        let mut ev = vec![entity("file:a.txt")];
        ev[0].1.evidence = vec![9];
        let r2 = changed_between(&old, &snap(vec![], ev, vec![]));
        assert!(r2.entities_changed.is_empty());
    }

    #[test]
    fn edges_are_keyed_by_source_predicate_target() {
        let old = snap(
            vec![],
            vec![],
            vec![rel("file:a.txt", RelationType::Owns, "doc:a.md")],
        );
        let new = snap(
            vec![],
            vec![],
            vec![rel("file:a.txt", RelationType::Owns, "doc:b.md")],
        );
        let r = changed_between(&old, &new);
        assert_eq!(r.edges_removed.len(), 1);
        assert_eq!(r.edges_removed[0].target, "doc:a.md");
        assert_eq!(r.edges_added[0].target, "doc:b.md");
    }

    #[test]
    fn the_observation_delta_is_a_seq_range() {
        let old = snap(
            vec![obs(1, "file:a.txt"), obs(2, "file:a.txt")],
            vec![],
            vec![],
        );
        let new = snap(
            vec![
                obs(1, "file:a.txt"),
                obs(2, "file:a.txt"),
                obs(5, "file:b.txt"),
            ],
            vec![],
            vec![],
        );
        let r = changed_between(&old, &new);
        assert_eq!(r.observations_new_from, Some(5));
        assert_eq!(r.observations_new_count, 1);
    }
}
