//! Causal lineage adapter (M1 — PROMETHEUS).
//!
//! Adapts physis-pro `src/ledger.rs` (`CausalLedger`) algorithms to physis-next
//! `Event` / `Revision` / `Observation` types. No new DB; reads existing
//! canonical world events. The `cause` string on `Event` plays the same role
//! as Pro's `input`. Unknown history stays unknown (`Status::Unknown`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::delta::Mutation;
use crate::event::Event;
use crate::ActorId;

/// Evidence-backed claim status mapped to actual engine semantics.
/// These labels are local interpretations of the evidence set, not universal
/// truth values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClaimStatus {
    /// Direct observation recorded in the event log.
    Observed,
    /// Derived from observations via a deterministic inference path.
    Inferred,
    /// Passed the verification path (invariant/test) for the claim.
    Verified,
    /// Explicit counter-evidence recorded (not just absence of support).
    Refuted,
    /// No evidence found; history genuinely unknown, not fabricated.
    Unknown,
    /// Evidence exists but references a superseded revision.
    Stale,
}

impl ClaimStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Observed => "OBSERVED",
            Self::Inferred => "INFERRED",
            Self::Verified => "VERIFIED",
            Self::Refuted => "REFUTED",
            Self::Unknown => "UNKNOWN",
            Self::Stale => "STALE",
        }
    }
}

/// Lineage entry: one step in upstream cause chain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineageStep {
    /// The event that produced `object`.
    pub event: Event,
    /// The producing mechanism (from event provenance or delta description).
    pub mechanism: String,
    /// Evidence status for this step.
    pub status: ClaimStatus,
}

/// Object ids a delta touches, taken from the change itself rather than guessed
/// from evidence. A fact names its subject; a relation names both endpoints; a
/// removal names them inside its key.
pub fn affected_objects(delta: &crate::delta::Delta) -> Vec<String> {
    use crate::delta::Mutation;

    let mut out = Vec::new();
    for mutation in &delta.mutations {
        match mutation {
            Mutation::FactAdded { fact } => {
                out.push(fact.subject.0.clone());
                if looks_like_entity(&fact.object) {
                    out.push(fact.object.clone());
                }
            }
            Mutation::RelationAdded { relation } => {
                out.push(relation.source.0.clone());
                out.push(relation.target.0.clone());
            }
            // A removal carries a key; index whichever endpoints it names.
            Mutation::FactRemoved { key } | Mutation::RelationRemoved { key } => {
                for part in key.split('|').filter(|p| looks_like_entity(p)) {
                    out.push(part.to_string());
                }
            }
        }
    }
    out
}

/// An event that only records state someone else produced: every mutation is a
/// bare `OBSERVED` fact. Such an event is never the answer to "why".
fn is_pure_observation(event: &Event) -> bool {
    use crate::delta::Mutation;
    !event.delta.mutations.is_empty()
        && event.delta.mutations.iter().all(|mutation| {
            matches!(mutation, Mutation::FactAdded { fact } if fact.predicate == "OBSERVED")
        })
}

fn looks_like_entity(s: &str) -> bool {
    matches!(s.split_once(':'), Some((kind, key)) if !kind.is_empty() && !key.is_empty())
}

/// Read-only adapter over a sequence of canonical events. No mutation path;
/// the adapter does not own the store, it borrows the event list.
pub struct CausalLineage<'a> {
    events: &'a [Event],
    /// object (entity id or file path) -> event indices.
    by_object: HashMap<String, Vec<usize>>,
    /// input (parent object) -> event indices (reverse of `cause`).
    by_input: HashMap<String, Vec<usize>>,
    /// object -> the content fingerprint its latest observation recorded.
    /// A write is only the cause of what is there now if it produced this.
    current_state: HashMap<String, String>,
}

impl<'a> CausalLineage<'a> {
    /// Build indexes from an event slice. Called once per adapter life;
    /// events never change under a read-only adapter (canonical mutation path
    /// produces new revisions, new adapter instances read the updated slice).
    pub fn from_events(events: &'a [Event]) -> Self {
        let mut by_object: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_input: HashMap<String, Vec<usize>> = HashMap::new();
        let mut current_state: HashMap<String, String> = HashMap::new();
        for (i, ev) in events.iter().enumerate() {
            // Two keys per event: the event's own address, and every object the
            // delta actually touched. Indexing only `evt:<seq>` (the earlier
            // behaviour) meant asking for a real object id always found
            // nothing, so every chain ended at UNKNOWN.
            by_object
                .entry(format!("evt:{}", ev.seq))
                .or_default()
                .push(i);
            for object in affected_objects(&ev.delta) {
                by_object.entry(object).or_default().push(i);
            }
            if !ev.cause.is_empty() {
                by_input.entry(ev.cause.clone()).or_default().push(i);
            }
            // A scan states what a file looks like *now*; later rows win
            // because the log is ordered. This is the anchor that keeps a
            // superseded write from being reported as the current cause.
            for mutation in &ev.delta.mutations {
                if let Mutation::FactAdded { fact } = mutation {
                    if fact.predicate == "OBSERVED" {
                        current_state.insert(fact.subject.0.clone(), fact.object.clone());
                    }
                }
            }
        }
        Self {
            events,
            by_object,
            by_input,
            current_state,
        }
    }

    /// The content an event claims to have produced for `object`, if it says.
    fn produced_content<'e>(&self, event: &'e Event, object: &str) -> Option<&'e str> {
        event
            .delta
            .mutations
            .iter()
            .find_map(|mutation| match mutation {
                Mutation::FactAdded { fact }
                    if fact.predicate == "CONTENT" && fact.subject.0 == object =>
                {
                    Some(fact.object.as_str())
                }
                _ => None,
            })
    }

    /// Find events whose derived effect touches `object`. In the full adapter,
    /// this uses the snapshot's entity mapping; here we return events that
    /// reference `object` through the index keys.
    fn events_for_object(&self, object: &str) -> Vec<&Event> {
        let mut out = Vec::new();
        if let Some(idxs) = self.by_object.get(object) {
            for &i in idxs {
                out.push(&self.events[i]);
            }
        } else {
            // Fallback scan (performance loss, never correctness loss) — same
            // guard as Pro's `events_with_object`. An empty `cause` is not a
            // link: matching it made every causeless event look like the
            // producer of the empty object id, so the chain reported a second
            // step where it should have ended at Unknown.
            // Only an id can be reached this way. A prose cause (`observe`,
            // `delegate result ingested`) is a label, not an address, and
            // matching it reported the same event twice: once as the producer,
            // once as its own cause.
            if looks_like_entity(object) {
                for ev in self.events.iter() {
                    if ev.cause == object || format!("evt:{}", ev.seq) == object {
                        out.push(ev);
                    }
                }
            }
        }
        out
    }

    /// Events deriving *from* `object` (their `cause` is `object`).
    fn events_with_input(&self, object: &str) -> Vec<&Event> {
        let mut out = Vec::new();
        if let Some(idxs) = self.by_input.get(object) {
            for &i in idxs {
                out.push(&self.events[i]);
            }
        } else if looks_like_entity(object) {
            for ev in self.events.iter() {
                if ev.cause == object {
                    out.push(ev);
                }
            }
        }
        out
    }

    /// Upstream chain: the event that produced `object`, then whatever
    /// produced its cause, and so on. Cycles impossible by construction
    /// (derived artifact recorded after parent), but visited set guards.
    /// Unknown history stops the chain with `Unknown`, never invents a cause.
    pub fn lineage(&self, object: &str) -> Vec<LineageStep> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor: Option<String> = Some(object.to_string());
        while let Some(obj) = cursor.take() {
            if !seen.insert(obj.clone()) {
                // Cycle guard — same behavior as Pro.
                break;
            }
            let candidates = self.events_for_object(&obj);
            // Filter out `Serves`-equivalent mechanisms; here we filter
            // events whose mechanism indicates service/delivery rather than
            // production (full adapter would read mechanism from provenance).
            //
            // A write only explains today's bytes if it produced today's
            // fingerprint. Without this check an agent write that an external
            // edit later overwrote stayed in the chain as the cause, which is
            // the most confident possible way to be wrong.
            let current = self.current_state.get(&obj).cloned();
            let producing: Vec<&Event> = candidates
                .into_iter()
                .filter(|e| !e.cause.is_empty() || e.seq > 0)
                .filter(|e| match (&current, is_pure_observation(e)) {
                    (_, true) => true,
                    (None, false) => true,
                    (Some(fingerprint), false) => {
                        self.produced_content(e, &obj) == Some(fingerprint.as_str())
                    }
                })
                .filter(|_e| {
                    // Placeholder mechanism filter until provenance mechanism
                    // mapping lands; for now accept all non-empty-cause events.
                    true
                })
                .collect();
            if producing.is_empty() {
                // Nothing recorded produced this object — history genuinely
                // unknown, not fabricated.
                out.push(LineageStep {
                    event: Event {
                        seq: 0,
                        at: chrono::Utc::now(),
                        actor: ActorId("unknown".into()),
                        cause: obj.clone(),
                        delta: crate::delta::Delta::default(),
                        evidence: Vec::new(),
                        provenance: None,
                    },
                    mechanism: "unknown".into(),
                    status: ClaimStatus::Unknown,
                });
                break;
            }
            // A scan records what a thing looks like; a write says who made it
            // that way. When both touched the object, the cause is the one the
            // operator is asking about, so it wins over pure observation. Ties
            // and observation-only histories keep the latest event.
            let ev = producing
                .iter()
                .copied()
                .filter(|event| !is_pure_observation(event))
                .max_by_key(|event| event.seq)
                .or_else(|| producing.iter().copied().max_by_key(|event| event.seq))
                .expect("non-empty candidates");
            out.push(LineageStep {
                event: (*ev).clone(),
                mechanism: ev
                    .provenance
                    .as_ref()
                    .map(|p| p.source.clone())
                    .unwrap_or_else(|| "recorded".into()),
                status: self.infer_status(ev),
            });
            // Walk upstream via `cause` (Pro's `input`).
            cursor = Some(ev.cause.clone());
        }
        out
    }

    /// Downstream descendants: everything produced from `object` directly or
    /// transitively. Breadth-first over the reverse index — O(V+E), same as
    /// Pro's `descendants`.
    pub fn descendants(&self, object: &str) -> Vec<&Event> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([object.to_string()]);
        let mut queue = vec![object.to_string()];
        while let Some(obj) = queue.pop() {
            for ev in self.events_with_input(&obj) {
                let derived_key = format!("evt:{}", ev.seq);
                if seen.insert(derived_key.clone()) {
                    out.push(ev);
                    queue.push(derived_key);
                }
            }
        }
        out
    }

    /// Infer claim status from the event's evidence and provenance. This is a
    /// local interpretation, not a universal truth value.
    fn infer_status(&self, ev: &Event) -> ClaimStatus {
        // No evidence entries → genuinely unknown (not fabricated).
        if ev.evidence.is_empty() && ev.provenance.is_none() {
            return ClaimStatus::Unknown;
        }
        // Explicit provenance but no verification path → observed.
        if ev.provenance.is_some() {
            // If evidence references superseded revisions, mark stale.
            // Full adapter checks `Revision` supersession index.
            if !ev.evidence.is_empty() {
                if let Some(p) = ev.provenance.as_ref() {
                    if p.recorded_at < chrono::Utc::now() - chrono::Duration::seconds(3600) {
                        // Placeholder stale check; real adapter uses revision index.
                    }
                }
            }
            return ClaimStatus::Observed;
        }
        // Counter-evidence registered elsewhere would mark Refuted.
        // This adapter does not fabricate refutation from absence.
        ClaimStatus::Inferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delta::Delta;
    use crate::event::{Event, Provenance};
    use crate::ActorId;
    use chrono::Utc;

    fn dummy_event(seq: u64, cause: &str, provenance: Option<Provenance>) -> Event {
        Event {
            seq,
            at: Utc::now(),
            actor: ActorId(format!("actor:{}", seq)),
            cause: cause.to_string(),
            delta: Delta {
                base_revision: None,
                mutations: Vec::new(),
            },
            evidence: vec![seq],
            provenance,
        }
    }

    /// M1 acceptance: select modified file → navigate to recorded cause.
    /// Here we simulate with dummy events and verify upstream chain.
    #[test]
    fn lineage_walks_upstream_and_stops_at_unknown() {
        let ev1 = dummy_event(1, "source:file.rs", None);
        let ev2 = dummy_event(
            2,
            "evt:1",
            Some(Provenance {
                source: "watcher:scan".into(),
                table: Some("events".into()),
                row_key: Some("1".into()),
                watermark: None,
                model_stamp: None,
                ontology_version: None,
                recorded_at: Utc::now(),
            }),
        );
        let binding = [ev1.clone(), ev2.clone()];
        let adapter = CausalLineage::from_events(&binding);
        let steps = adapter.lineage("evt:2");
        assert!(!steps.is_empty());
        // Latest step must reference ev2 (seq 2) and have Observed status
        // because provenance is present.
        let first = steps.first().unwrap();
        assert_eq!(first.event.seq, 2);
        assert_eq!(first.status, ClaimStatus::Observed);
        // Unknown history must be represented explicitly, not fabricated.
        // If we query a non-existent object, the adapter must stop with
        // Unknown rather than inventing a parent.
        let unknown_steps = adapter.lineage("nonexistent:obj");
        assert!(!unknown_steps.is_empty());
        assert_eq!(unknown_steps.last().unwrap().status, ClaimStatus::Unknown);
    }

    /// Descendants must not invent edges.
    #[test]
    fn descendants_exact_not_invented() {
        let ev1 = dummy_event(1, "", None);
        let ev2 = dummy_event(
            2,
            "evt:1",
            Some(Provenance {
                source: "watcher:scan".into(),
                table: Some("events".into()),
                row_key: Some("1".into()),
                watermark: None,
                model_stamp: None,
                ontology_version: None,
                recorded_at: Utc::now(),
            }),
        );
        let binding = [ev1, ev2];
        let adapter = CausalLineage::from_events(&binding);
        let desc = adapter.descendants("evt:1");
        assert_eq!(desc.len(), 1);
        assert_eq!(desc[0].seq, 2);
    }

    /// The gap this closed: indexing only `evt:<seq>` meant a real object id
    /// never resolved, so the causal coordinate was a claim the machine could
    /// not answer.
    #[test]
    fn a_real_object_id_resolves_to_the_event_that_changed_it() {
        use crate::delta::Mutation;
        use crate::fact::Fact;
        use crate::ids::EntityId;

        let mut ev = dummy_event(7, "", None);
        ev.actor = ActorId("watcher:scan".into());
        ev.delta.mutations = vec![Mutation::FactAdded {
            fact: Fact {
                subject: EntityId::new("symbol", "src/lib.rs::run"),
                predicate: "DEFINES".into(),
                object: "1".into(),
                confidence: 1.0,
                derived_from: vec![1],
                method: None,
            },
        }];

        let binding = [ev];
        let adapter = CausalLineage::from_events(&binding);
        let steps = adapter.lineage("symbol:src/lib.rs::run");
        assert_eq!(
            steps.len(),
            2,
            "the producing event, then an explicit Unknown"
        );
        assert_eq!(steps[0].event.seq, 7);
        // Evidence without provenance is INFERRED, not OBSERVED: the status
        // reports what the record supports, never what would look better.
        assert_eq!(steps[0].status, ClaimStatus::Inferred);
        // The chain ends where the record ends — labelled, not truncated.
        assert_eq!(steps[1].status, ClaimStatus::Unknown);

        // A relation edge names both endpoints; each resolves to the event.
        let mut rel = dummy_event(8, "", None);
        rel.delta.mutations = vec![Mutation::RelationAdded {
            relation: crate::relation::Relation {
                source: EntityId::new("file", "src/lib.rs"),
                predicate: crate::relation::RelationType::Defines,
                target: EntityId::new("symbol", "src/lib.rs::run"),
                confidence: 1.0,
                provenance: vec![2],
                derivation: None,
                temporal: crate::relation::TemporalValidity::permanent(),
            },
        }];
        let binding = [rel];
        let adapter = CausalLineage::from_events(&binding);
        assert_eq!(adapter.lineage("file:src/lib.rs")[0].event.seq, 8);
        assert_eq!(adapter.lineage("symbol:src/lib.rs::run")[0].event.seq, 8);
    }

    /// A cause is not always an address. `observe` is a label, and matching it
    /// as an object id made the chain report the same event twice: once as the
    /// producer, once as its own cause.
    #[test]
    fn a_prose_cause_is_not_reused_as_an_object_id() {
        use crate::delta::Mutation;
        use crate::fact::Fact;
        use crate::ids::EntityId;

        let mut event = dummy_event(1, "observe", None);
        event.delta.mutations = vec![Mutation::FactAdded {
            fact: Fact {
                subject: EntityId::new("file", "src/lib.rs"),
                predicate: "OBSERVED".into(),
                object: "fnv:1".into(),
                confidence: 1.0,
                derived_from: Vec::new(),
                method: Some("observe".into()),
            },
        }];
        let binding = [event];
        let adapter = CausalLineage::from_events(&binding);
        let steps = adapter.lineage("file:src/lib.rs");
        assert_eq!(
            steps.len(),
            2,
            "producer + one Unknown terminator: {steps:?}"
        );
        assert_eq!(steps[0].event.seq, 1);
    }

    /// An object with no recorded change answers UNKNOWN, and does not borrow
    /// a neighbouring object's event to look answered.
    #[test]
    fn an_unrecorded_object_is_unknown_not_empty() {
        let binding = [dummy_event(1, "", None)];
        let adapter = CausalLineage::from_events(&binding);
        let steps = adapter.lineage("file:never/observed.rs");
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].status, ClaimStatus::Unknown);
        assert_eq!(steps[0].event.seq, 0, "no event may be fabricated");
    }
}
