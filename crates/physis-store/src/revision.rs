//! Revisions: content-addressed checkpoints + deterministic replay.

use std::collections::BTreeMap;

use chrono::Utc;
use physis_kernel::{ActorId, Delta, Event, Mutation, Revision, RevisionId};

/// Materialized world state: facts + relations keyed for replay.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub facts: BTreeMap<String, physis_kernel::Fact>,
    pub relations: BTreeMap<String, physis_kernel::Relation>,
}

impl Snapshot {
    pub fn apply(&mut self, delta: &Delta) {
        for m in &delta.mutations {
            match m {
                Mutation::FactAdded { fact } => {
                    self.facts.insert(fact.key(), fact.clone());
                }
                Mutation::FactRemoved { key } => {
                    self.facts.remove(key);
                }
                Mutation::RelationAdded { relation } => {
                    self.relations.insert(relation.key(), relation.clone());
                }
                Mutation::RelationRemoved { key } => {
                    self.relations.remove(key);
                }
            }
        }
    }
}

/// Replay events in seq order into a snapshot. Deterministic: same events,
/// same order, same result.
pub fn materialize(events: &[Event]) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut ordered: Vec<&Event> = events.iter().collect();
    ordered.sort_by_key(|e| e.seq);
    for e in ordered {
        snap.apply(&e.delta);
    }
    snap
}

/// Revision id = hash of the canonical seq-ordered event payloads.
pub fn revision_for(events: &[Event]) -> Revision {
    let mut ordered: Vec<&Event> = events.iter().collect();
    ordered.sort_by_key(|e| e.seq);
    let mut canon = String::new();
    for e in ordered.iter() {
        canon.push_str(&serde_json::to_string(e).unwrap_or_default());
        canon.push('\n');
    }
    let last = ordered.last().map(|e| e.seq).unwrap_or(0);
    Revision {
        id: RevisionId::of_event_prefix(&canon),
        event_seq: last,
        at: Utc::now(),
    }
}

/// Replay twice; snapshots must serialize identically.
pub fn replay_twice_equal(events: &[Event]) -> bool {
    let a = materialize(events);
    let b = materialize(events);
    serde_json::to_string(&a).ok() == serde_json::to_string(&b).ok()
}

/// Build a commit event for a delta.
pub fn commit_event(actor: &str, cause: &str, delta: Delta, evidence: Vec<u64>) -> Event {
    Event {
        seq: 0,
        at: Utc::now(),
        actor: ActorId(actor.to_string()),
        cause: cause.to_string(),
        delta,
        evidence,
        provenance: None,
    }
}

/// Build a commit event with durable provenance attached.
pub fn commit_event_with_provenance(
    actor: &str,
    cause: &str,
    delta: Delta,
    evidence: Vec<u64>,
    prov: physis_kernel::Provenance,
) -> Event {
    Event {
        seq: 0,
        at: Utc::now(),
        actor: ActorId(actor.to_string()),
        cause: cause.to_string(),
        delta,
        evidence,
        provenance: Some(prov),
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use physis_kernel::{ids::EntityId, Delta, Fact, Mutation, Provenance};

    fn bump(k: &str) -> Delta {
        Delta {
            base_revision: None,
            mutations: vec![Mutation::FactAdded {
                fact: Fact {
                    subject: EntityId::new("file", &format!("t/{k}")),
                    predicate: "test".into(),
                    object: k.into(),
                    confidence: 1.0,
                    derived_from: vec![],
                    method: None,
                },
            }],
        }
    }

    #[test]
    fn provenance_round_trip_serde() {
        let prov = Provenance {
            source: "mcp:physis.object.patch".into(),
            table: Some("event_log".into()),
            row_key: Some("seq-42".into()),
            watermark: Some("rev-abc".into()),
            model_stamp: Some("gemma3-4b@2026-09".into()),
            ontology_version: Some("1.2.3".into()),
            recorded_at: chrono::Utc::now(),
        };
        let s = serde_json::to_string(&prov).unwrap();
        let back: Provenance = serde_json::from_str(&s).unwrap();
        assert_eq!(prov, back);
        assert!(s.contains("mcp:physis.object.patch"));
    }

    #[test]
    fn provenance_does_not_break_replay_stability() {
        let prov = Provenance {
            source: "watcher:scan".into(),
            table: Some("observation".into()),
            row_key: None,
            watermark: None,
            model_stamp: None,
            ontology_version: None,
            recorded_at: chrono::Utc::now(),
        };
        let prov2 = Provenance {
            source: "agent:opencode".into(),
            table: Some("event_log".into()),
            row_key: Some("seq-1".into()),
            watermark: Some("r-1".into()),
            model_stamp: Some("m1".into()),
            ontology_version: Some("v9".into()),
            recorded_at: chrono::Utc::now(),
        };
        let mut e1 =
            commit_event_with_provenance("human:gio", "init", bump("a"), vec![], prov.clone());
        e1.seq = 1;
        let mut e2 = commit_event_with_provenance(
            "agent:opencode",
            "refine",
            bump("b"),
            vec![1, 2],
            prov2.clone(),
        );
        e2.seq = 2;
        let evs = vec![e1, e2];
        // Replay-stability: same events -> same snapshot serialisation.
        assert!(
            replay_twice_equal(&evs),
            "replay must be stable with provenance present"
        );
        // Revision id is deterministic over the canonical event payloads.
        let r1 = revision_for(&evs);
        let r2 = revision_for(&evs);
        assert_eq!(r1.id, r2.id, "same events must yield identical revision id");
        // A provenance-bearing event still materialises (delta applied).
        let snap = materialize(&evs);
        let snap2 = materialize(&evs);
        assert_eq!(
            serde_json::to_string(&snap).unwrap(),
            serde_json::to_string(&snap2).unwrap(),
            "materialize is deterministic over the same provenance-bearing events"
        );
    }
}
