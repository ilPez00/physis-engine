//! `physis biography` — the living biography of one object (magic track M1).
//!
//! One object, its complete evidence-backed history as the world holds it:
//! every observation that names it (including its doc primitives and its
//! tombstone), every edge in or out of it, ordered by the sequence the world
//! recorded. This is a surface over the existing fold — no new store, no
//! canonical-format change. Honesty rules: an unknown id is a typed absence,
//! truncation is counted and visible, and a merged symbol says so.

use crate::engine::Snapshot;

/// One line in the biography.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BiographyEntry {
    pub seq: u64,
    /// `observation` | `edge-out` | `edge-in`
    pub kind: &'static str,
    /// Human-readable one-liner: for observations, `source: body`; for
    /// edges, `PREDICATE -> target` or `source ->PREDICATE`.
    pub summary: String,
}

/// The biography of one object.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Biography {
    pub id: String,
    /// Entity kind when the fold knows this id, else `None` — the biography
    /// of an unknown id is still its observations, honestly labelled.
    pub kind: Option<String>,
    pub label: Option<String>,
    /// The id collapsed out of more than one source definition.
    pub merged: bool,
    pub entries: Vec<BiographyEntry>,
    /// True when entries were dropped by the bound; `total` says how many
    /// the world holds.
    pub truncated: bool,
    pub total: usize,
}

/// Observations that belong to `id`'s biography: the id itself, its
/// document primitives (`doc:<id>::<part>`), and its tombstone
/// (`removed:<id>`). Symbol children are *not* included — they have their
/// own ids and their own biographies.
fn observation_names_id(subject: &str, id: &str) -> bool {
    subject == id
        || subject == format!("removed:{id}")
        || subject.starts_with(&format!("doc:{id}::"))
}

/// Build the biography of `id` from the snapshot, oldest first.
///
/// Edges sort at the sequence of their earliest provenance; an edge with no
/// provenance is asserted, not derived, and sorts after everything observed
/// (`u64::MAX`) rather than pretending an order it does not have.
pub fn biography(snap: &Snapshot, id: &str, max_entries: usize) -> Biography {
    let entity = snap.entities.get(id);
    let mut entries: Vec<BiographyEntry> = Vec::new();
    for o in &snap.observations {
        if observation_names_id(&o.subject, id) {
            let summary = if o.body.is_empty() {
                format!("{}: {}", o.source.0, o.subject)
            } else {
                let mut body = o.body.clone();
                if body.chars().count() > 120 {
                    body = body.chars().take(120).collect();
                    body.push('…');
                }
                format!("{}: {}", o.source.0, body)
            };
            entries.push(BiographyEntry {
                seq: o.seq,
                kind: "observation",
                summary,
            });
        }
    }
    // Evidence records: the entity's own evidence list names observation
    // seqs that support it even when those observations name another
    // subject (e.g. a scan record). Without this loop the biography of an
    // entity whose support is a scan record shows "no observation names
    // this id" — a lie by omission, found by the GUI objects test.
    if let Some(ent) = entity {
        for &seq in &ent.evidence {
            // already covered by an own-observation or edge entry: do not
            // duplicate it under a second kind
            if entries.iter().any(|e| e.seq == seq) {
                continue;
            }
            if let Some(o) = snap.observations.iter().find(|o| o.seq == seq) {
                let summary = if o.body.is_empty() {
                    format!("{}: {}", o.source.0, o.subject)
                } else {
                    let mut body = o.body.clone();
                    if body.chars().count() > 120 {
                        body = body.chars().take(120).collect();
                        body.push('…');
                    }
                    format!("{}: {}", o.source.0, body)
                };
                entries.push(BiographyEntry {
                    seq: o.seq,
                    kind: "evidence",
                    summary,
                });
            }
        }
    }
    for rel in &snap.edges {
        let (kind, summary) = if rel.source.0 == id {
            (
                "edge-out",
                format!("{} -> {}", rel.predicate.as_str(), rel.target.0),
            )
        } else if rel.target.0 == id {
            (
                "edge-in",
                format!("{} -> {}", rel.source.0, rel.predicate.as_str()),
            )
        } else {
            continue;
        };
        let seq = rel.provenance.iter().min().copied().unwrap_or(u64::MAX);
        entries.push(BiographyEntry { seq, kind, summary });
    }
    entries.sort_by_key(|e| e.seq);
    let total = entries.len();
    let truncated = total > max_entries;
    entries.truncate(max_entries);
    Biography {
        id: id.to_string(),
        kind: entity.map(|e| e.kind.clone()),
        label: entity.map(|e| e.label.clone()),
        merged: snap.ambiguous_symbols.contains(id),
        truncated,
        total,
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::{
        EntityId, Observation, ObservationSource, Relation, RelationType, TemporalValidity,
    };

    fn obs(seq: u64, source: &str, subject: &str, body: &str) -> Observation {
        Observation {
            seq,
            at: chrono::Utc::now(),
            duration_ms: None,
            source: ObservationSource(source.to_string()),
            subject: subject.to_string(),
            body: body.to_string(),
            produced_by: None,
            props: Default::default(),
        }
    }

    fn entity(id: &str, kind: &str) -> (String, Entity) {
        (
            id.to_string(),
            Entity {
                id: EntityId(id.to_string()),
                kind: kind.to_string(),
                label: id.to_string(),
                evidence: vec![1],
            },
        )
    }

    fn rel(source: &str, predicate: RelationType, target: &str, provenance: Vec<u64>) -> Relation {
        Relation {
            source: EntityId(source.to_string()),
            predicate,
            target: EntityId(target.to_string()),
            confidence: 0.9,
            provenance,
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

    const ID: &str = "file:invoice.txt";

    #[test]
    fn an_unknown_id_is_a_typed_absence_not_an_error() {
        let s = snap(vec![], vec![], vec![]);
        let b = biography(&s, "file:ghost.txt", 100);
        assert_eq!(b.kind, None);
        assert_eq!(b.total, 0);
        assert!(!b.truncated);
        assert!(b.entries.is_empty());
    }

    #[test]
    fn observations_doc_primitives_and_tombstone_all_belong() {
        let s = snap(
            vec![
                obs(1, "fs", ID, "bytes:20 fnv:ab"),
                obs(2, "doc", &format!("doc:{ID}::1"), "Invoice alpha"),
                obs(3, "fs", &format!("removed:{ID}"), "deleted"),
                obs(4, "fs", "file:other.txt", "not mine"),
                // a symbol child is its own biography, not this one's
                obs(5, "rust", "file:invoice.txt#1:fn pay", "function pay"),
            ],
            vec![entity(ID, "file")],
            vec![],
        );
        let b = biography(&s, ID, 100);
        assert_eq!(b.kind.as_deref(), Some("file"));
        assert_eq!(
            b.total, 3,
            "own + doc + tombstone; not other files, not symbol children"
        );
        assert_eq!(b.entries[0].seq, 1);
        assert_eq!(b.entries[2].kind, "observation");
        assert!(b.entries[2].summary.contains("deleted"));
    }

    #[test]
    fn edges_in_and_out_are_in_the_biography() {
        let s = snap(
            vec![obs(1, "fs", ID, "bytes:5")],
            vec![entity(ID, "file"), entity("doc:contract.md", "doc")],
            vec![
                rel(ID, RelationType::Owns, "doc:contract.md", vec![2]),
                rel("doc:contract.md", RelationType::DependsOn, ID, vec![3]),
                rel(
                    "file:unrelated.rs",
                    RelationType::Owns,
                    "doc:contract.md",
                    vec![4],
                ),
            ],
        );
        let b = biography(&s, ID, 100);
        assert_eq!(b.total, 3);
        assert_eq!(b.entries[1].kind, "edge-out");
        assert_eq!(b.entries[1].summary, "OWNS -> doc:contract.md");
        assert_eq!(b.entries[2].kind, "edge-in");
        assert_eq!(b.entries[2].summary, "doc:contract.md -> DEPENDS_ON");
        // unrelated edge absent
        assert!(!b.entries.iter().any(|e| e.summary.contains("unrelated")));
    }

    #[test]
    fn ordering_is_by_seq_and_asserted_edges_sort_last() {
        let s = snap(
            vec![obs(5, "fs", ID, "later")],
            vec![entity(ID, "file"), entity("doc:a.md", "doc")],
            vec![
                rel("doc:a.md", RelationType::DependsOn, ID, vec![2]),
                rel(ID, RelationType::Owns, "doc:a.md", vec![]),
            ],
        );
        let b = biography(&s, ID, 100);
        let seqs: Vec<u64> = b.entries.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            vec![2, 5, u64::MAX],
            "observed order, asserted edge honestly last"
        );
    }

    #[test]
    fn truncation_is_counted_and_visible() {
        let s = snap(
            (0..10).map(|i| obs(i, "fs", ID, "event")).collect(),
            vec![],
            vec![],
        );
        let b = biography(&s, ID, 3);
        assert_eq!(b.entries.len(), 3);
        assert!(b.truncated);
        assert_eq!(b.total, 10);
    }

    #[test]
    fn a_merged_symbol_says_so() {
        let mut s = snap(vec![], vec![entity("symbol:a.rs::new", "symbol")], vec![]);
        s.ambiguous_symbols.insert("symbol:a.rs::new".to_string());
        let b = biography(&s, "symbol:a.rs::new", 100);
        assert!(b.merged);
    }

    #[test]
    fn long_bodies_are_excerpted_with_a_visible_ellipsis() {
        let long = "x".repeat(300);
        let s = snap(vec![obs(1, "fs", ID, &long)], vec![], vec![]);
        let b = biography(&s, ID, 100);
        assert_eq!(b.entries[0].summary, format!("fs: {}…", "x".repeat(120)));
        assert!(b.entries[0].summary.ends_with('…'));
    }
}
