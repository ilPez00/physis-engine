//! Generic object rendering: any entity, no bespoke pane required.
//!
//! The world is allowed to grow. World 2 will add entity kinds, relation
//! predicates, counterexamples, receipts and uncertainty objects this file
//! has never heard of, and the HUD has to stay usable when it does. So the
//! renderer here is driven entirely by what the snapshot *carries* —
//! identity, kind, label, evidence, incident relations, provenance — and
//! never by a match on a known-kind list.
//!
//! That is the whole design constraint. A `match kind { "file" => … }` would
//! be the natural way to write this and it would be the bug: the first new
//! kind would need a new arm, and until someone wrote one the object would be
//! unopenable.
//!
//! Pure functions, no ratatui, so a new object shape can be proven
//! renderable in a unit test without a terminal.

use physis_kernel::EntityId;
use physis_query::{Entity, Snapshot};

/// One line of a rendered object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRow {
    /// Section heading this row belongs under, so the renderer stays flat and
    /// the view can group without re-deriving.
    pub section: &'static str,
    pub text: String,
}

/// What happened when an object was opened. Not every object exists; a focus
/// left pointing at something the world no longer holds is a real state, and
/// it has to render as itself rather than panic or silently show nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    Found(Vec<ObjectRow>),
    /// The focus names an object the world does not have.
    Missing {
        id: String,
    },
}

/// Render any object in the world.
///
/// Rows are ordered so the spatial rule survives even in flat text: identity,
/// then where it came from (in-edges), then where it leads (out-edges).
pub fn render(snap: &Snapshot, id: &EntityId) -> Opened {
    let Some(entity) = snap.entities.get(&id.0) else {
        return Opened::Missing { id: id.0.clone() };
    };
    let mut rows = Vec::new();
    identity_rows(entity, &mut rows);
    relation_rows(snap, id, &mut rows);
    evidence_rows(snap, entity, &mut rows);
    Opened::Found(rows)
}

/// Identity first, and never interpreted: the kind is printed, not switched
/// on. `MISSING` for a live-but-unknown kind is how World 2 gets told its new
/// type is rendering rather than dropping out of the HUD.
fn identity_rows(entity: &Entity, rows: &mut Vec<ObjectRow>) {
    rows.push(ObjectRow {
        section: "identity",
        text: format!("{} · {}", entity.id.0, entity.kind),
    });
    rows.push(ObjectRow {
        section: "identity",
        text: format!("label: {}", entity.label),
    });
}

/// Incident relations, split by direction so LEFT and RIGHT stay legible.
///
/// Every predicate is rendered through `as_str`, so a predicate the world
/// adds later appears here with no change to this file. Confidence and
/// provenance ride along when present, because "how do you know this" is part
/// of the object, not debug output.
fn relation_rows(snap: &Snapshot, id: &EntityId, rows: &mut Vec<ObjectRow>) {
    let mut incoming: Vec<physis_kernel::Relation> = Vec::new();
    let mut outgoing: Vec<physis_kernel::Relation> = Vec::new();
    for e in &snap.edges {
        if &e.source == id {
            outgoing.push(e.clone());
        }
        if &e.target == id {
            incoming.push(e.clone());
        }
    }
    for (section, edges, arrow) in [("in", &incoming, "←"), ("out", &outgoing, "→")] {
        if edges.is_empty() {
            continue;
        }
        rows.push(ObjectRow {
            section: "relations",
            text: format!("{section} ({}):", edges.len()),
        });
        for e in edges {
            let other = if e.source == *id {
                &e.target
            } else {
                &e.source
            };
            let mut text = format!("  {arrow} {} {}", e.predicate.as_str(), other.0);
            if e.confidence < 1.0 {
                // A derived edge that is not certain says so on the row. The
                // mission forbids assuming every relation is settled.
                text.push_str(&format!(" (confidence {:.2})", e.confidence));
            }
            if let Some(first) = e.provenance.first() {
                text.push_str(&format!(" [obs {first}]"));
            }
            rows.push(ObjectRow {
                section: "relations",
                text,
            });
        }
    }
}

/// Provenance: which observations made this object true.
///
/// Renders as observation sequence numbers because that is what the evidence
/// field *is* — a list of sequences into the append-only log. An object with
/// no evidence says so rather than rendering an empty section.
fn evidence_rows(snap: &Snapshot, entity: &Entity, rows: &mut Vec<ObjectRow>) {
    // The world revision belongs to every object, evidence or not — an object
    // with no evidence still answers "which world is this from". So it is
    // rendered outside the evidence branch, which used to skip it entirely.
    if let Some(rev) = snap.revision.as_deref() {
        rows.push(ObjectRow {
            section: "provenance",
            text: format!("world revision: {rev}"),
        });
    }
    if entity.evidence.is_empty() {
        rows.push(ObjectRow {
            section: "provenance",
            text: "evidence: none recorded".into(),
        });
        return;
    }
    let shown: Vec<String> = entity
        .evidence
        .iter()
        .take(8)
        .map(|s| s.to_string())
        .collect();
    let extra = entity.evidence.len().saturating_sub(shown.len());
    let more = if extra > 0 {
        format!(" +{extra} more")
    } else {
        String::new()
    };
    rows.push(ObjectRow {
        section: "provenance",
        text: format!(
            "evidence ({}): {}{more}",
            entity.evidence.len(),
            shown.join(", ")
        ),
    });
}

/// The flat rendering, for a snapshot view and for tests.
/// Text lines for an object, for a terminal pane. Missing focus renders as
/// itself.
pub fn render_text(snap: &Snapshot, id: &EntityId) -> String {
    match render(snap, id) {
        Opened::Missing { id } => format!("MISSING {id} — not in the world"),
        Opened::Found(rows) => rows
            .into_iter()
            .map(|r| r.text)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{Relation, RelationType, TemporalValidity};

    fn ent(kind: &str, key: &str, label: &str) -> Entity {
        Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: label.into(),
            evidence: vec![],
        }
    }

    fn rel(
        s: EntityId,
        p: RelationType,
        t: EntityId,
        confidence: f32,
        provenance: Vec<u64>,
    ) -> Relation {
        Relation {
            source: s,
            predicate: p,
            target: t,
            confidence,
            provenance,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    fn world() -> Snapshot {
        let mut snap = Snapshot::default();
        let a = ent("file", "src/lib.rs", "lib.rs");
        let b = ent("symbol", "Runtime::write_object", "write_object");
        snap.entities.insert(a.id.0.clone(), a);
        snap.entities.insert(b.id.0.clone(), b);
        snap.edges.push(rel(
            EntityId::new("file", "src/lib.rs"),
            RelationType::Defines,
            EntityId::new("symbol", "Runtime::write_object"),
            1.0,
            vec![42],
        ));
        snap.revision = Some("abc1234".into());
        snap
    }

    /// The core claim: an entity kind nobody wrote a case for still renders.
    /// World 2 will add these; this test is the reason the HUD survives them.
    #[test]
    fn an_unknown_entity_kind_renders_generically() {
        let mut snap = Snapshot::default();
        let counterexample = ent("counterexample", "ce:7", "timeout not handled");
        snap.entities
            .insert(counterexample.id.0.clone(), counterexample);
        let id = EntityId::new("counterexample", "ce:7");
        let text = render_text(&snap, &id);
        assert!(
            text.contains("counterexample:ce:7"),
            "identity survives: {text}"
        );
        assert!(text.contains("timeout not handled"), "label: {text}");
    }

    /// A relation predicate the world adds later must appear without a code
    /// change here. `MAY_CALL` is what World 2 introduces; a `MAY_CALL` edge
    /// built through the kernel's existing surface renders by name.
    #[test]
    fn a_relation_predicate_the_hud_never_heard_of_still_renders() {
        let mut snap = world();
        let c = ent("crate", "physis-runtime", "physis-runtime");
        let call = ent("symbol", "Caller::go", "go");
        snap.entities.insert(c.id.0.clone(), c.clone());
        snap.entities.insert(call.id.0.clone(), call.clone());
        // CONTRADICTS is a real, rarely-displayed predicate: nothing in the
        // HUD has a pane for it, which is exactly the case under test.
        snap.edges.push(rel(
            call.id.clone(),
            RelationType::Contradicts,
            c.id.clone(),
            0.4,
            vec![],
        ));
        let text = render_text(&snap, &call.id);
        assert!(text.contains("CONTRADICTS"), "predicate by name: {text}");
        assert!(
            text.contains("confidence 0.40"),
            "an uncertain edge says so: {text}"
        );
    }

    /// Provenance must answer "how do you know this" without a debug pane.
    #[test]
    fn provenance_and_revision_are_part_of_the_object() {
        let snap = world();
        let text = render_text(&snap, &EntityId::new("file", "src/lib.rs"));
        assert!(text.contains("[obs 42]"), "edge provenance: {text}");
        assert!(text.contains("world revision: abc1234"), "revision: {text}");
    }

    /// An object with no evidence says so. An empty section reads as a bug;
    /// "none recorded" is the honest answer.
    #[test]
    fn no_evidence_is_stated_rather_than_shown_as_nothing() {
        let snap = world();
        let text = render_text(&snap, &EntityId::new("file", "src/lib.rs"));
        assert!(text.contains("evidence: none recorded"), "{text}");
    }

    /// A focus left pointing at a deleted object is a real state. It renders
    /// as itself; it never panics and never shows an empty pane.
    #[test]
    fn a_missing_object_reports_itself() {
        let snap = world();
        let id = EntityId::new("file", "gone.rs");
        assert_eq!(
            render(&snap, &id),
            Opened::Missing {
                id: "file:gone.rs".into()
            }
        );
        let text = render_text(&snap, &id);
        assert!(text.starts_with("MISSING"), "{text}");
    }

    /// Flat text still reads in the spatial order: identity, then where it
    /// came from, then where it leads.
    #[test]
    fn rows_are_ordered_before_then_after() {
        let mut snap = world();
        let mid = EntityId::new("symbol", "mid");
        let m = ent("symbol", "mid", "mid");
        snap.entities.insert(mid.0.clone(), m);
        snap.edges.push(rel(
            EntityId::new("file", "src/lib.rs"),
            RelationType::Defines,
            mid.clone(),
            1.0,
            vec![],
        ));
        snap.edges.push(rel(
            mid.clone(),
            RelationType::Calls,
            EntityId::new("symbol", "Runtime::write_object"),
            1.0,
            vec![],
        ));
        let text = render_text(&snap, &mid);
        let identity = text.find("symbol:mid").expect("identity row");
        let incoming = text.find("← DEFINES").expect("incoming row");
        let outgoing = text.find("→ CALLS").expect("outgoing row");
        assert!(
            identity < incoming && incoming < outgoing,
            "identity, then in, then out — got:\n{text}"
        );
    }

    /// An entity with no relations at all still renders its identity and
    /// provenance. "Nothing points at this" must not mean "nothing to show".
    #[test]
    fn an_unrelated_object_renders() {
        let mut snap = Snapshot::default();
        let lonely = ent("service", "checkout", "checkout");
        snap.entities.insert(lonely.id.0.clone(), lonely);
        let text = render_text(&snap, &EntityId::new("service", "checkout"));
        assert!(text.contains("service:checkout"), "{text}");
        assert!(!text.contains("out ("), "no relations section: {text}");
    }

    /// Evidence is bounded: an object with a thousand observations must not
    /// render a thousand-number line and blow the frame budget.
    #[test]
    fn long_evidence_lists_are_bounded_and_say_so() {
        let mut snap = world();
        let id = EntityId::new("file", "src/lib.rs");
        let e = snap.entities.get_mut(&id.0).expect("entity");
        e.evidence = (1..=1000).collect();
        let text = render_text(&snap, &id);
        assert!(text.contains("evidence (1000)"), "the true count: {text}");
        assert!(text.contains("+992 more"), "truncation is stated: {text}");
        assert!(
            text.lines().count() < 20,
            "bounded rows, got {}",
            text.lines().count()
        );
    }
}
