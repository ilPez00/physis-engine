//! Concept lens: one concept, read through its intended use.
//!
//! The world holds every edge it can derive. A person or agent holding one
//! concept does not want every edge — they want the ones their next action
//! needs, plus an account of what was set aside. So a lens *classifies* an
//! existing snapshot; it never re-derives, never caches, never deletes.
//!
//! Three rules, each with a test:
//! 1. Nothing disappears: `shown + excluded == incident`.
//! 2. Exclusions carry a reason, so a wrong role table is visible instead of
//!    looking like an empty world.
//! 3. A relation the world itself cannot back (no provenance) is excluded as
//!    `Unsupported`, never shown as a fact.
//!
//! This is a view over `Snapshot`; it has no store and no state of its own.

use physis_kernel::{EntityId, RelationType};
use physis_query::{Entity, Snapshot};
use serde::Serialize;

/// What the caller intends to *do* with the concept. Meaning comes from use, so
/// the role — not the concept's kind — decides which relations matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UseRole {
    /// How is this put together / what is it part of?
    Structure,
    /// What flows in and out of it?
    Dataflow,
    /// How did it get here and how has it changed?
    History,
    /// What backs or opposes the claim?
    Evidence,
    /// What does it do when it runs?
    Behaviour,
}

impl UseRole {
    /// Every role, in cycle order. `parse` must accept each `label`.
    pub const ALL: [UseRole; 5] = [
        UseRole::Structure,
        UseRole::Dataflow,
        UseRole::History,
        UseRole::Evidence,
        UseRole::Behaviour,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UseRole::Structure => "structure",
            UseRole::Dataflow => "dataflow",
            UseRole::History => "history",
            UseRole::Evidence => "evidence",
            UseRole::Behaviour => "behaviour",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        UseRole::ALL.into_iter().find(|r| r.label() == s)
    }

    /// The verbs this use makes relevant. Deliberately a declared table, not a
    /// learned one: a wrong entry is a visible exclusion, which is recoverable;
    /// a hidden heuristic is not.
    pub fn predicates(self) -> &'static [RelationType] {
        match self {
            UseRole::Structure => &[
                RelationType::Contains,
                RelationType::Defines,
                RelationType::OwnedBy,
                RelationType::Implements,
                RelationType::Imports,
                RelationType::DependsOn,
                RelationType::EquivalentTo,
                RelationType::DiffersFrom,
            ],
            UseRole::Dataflow => &[
                RelationType::Calls,
                RelationType::MayCall,
                RelationType::Produces,
                RelationType::DerivedFrom,
                RelationType::Transforms,
                RelationType::Causes,
                RelationType::Observes,
            ],
            UseRole::History => &[
                RelationType::ChangedIn,
                RelationType::DerivedFrom,
                RelationType::Transforms,
                RelationType::DiffersFrom,
                RelationType::EquivalentTo,
            ],
            UseRole::Evidence => &[
                RelationType::Supports,
                RelationType::Contradicts,
                RelationType::DiffersFrom,
                RelationType::SimilarTo,
                RelationType::Observes,
            ],
            UseRole::Behaviour => &[
                RelationType::Calls,
                RelationType::MayCall,
                RelationType::Implements,
                RelationType::OwnedBy,
                RelationType::Causes,
                RelationType::Produces,
                RelationType::Controls,
                RelationType::Moves,
                RelationType::Measures,
                RelationType::Protects,
            ],
        }
    }

    fn wants(self, predicate: RelationType) -> bool {
        self.predicates().contains(&predicate)
    }
}

/// Which way an edge points relative to the center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Out,
    In,
}

impl Direction {
    pub fn glyph(self) -> &'static str {
        match self {
            Direction::Out => "→",
            Direction::In => "←",
        }
    }
}

/// Why a relation was not shown. Every variant is a claim about the *world*, not
/// about the reader's taste, and each is quotable in one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludeReason {
    /// The verb is not one this use needs.
    Irrelevant,
    /// The center is a merged id: the world cannot say which definition an edge
    /// belongs to, so it shows none rather than the wrong one.
    Ambiguous,
    /// No observation backs the edge (empty provenance).
    Unsupported,
    /// The row survived every check but the caller's row limit was reached.
    OverBudget,
}

impl ExcludeReason {
    pub fn label(self) -> &'static str {
        match self {
            ExcludeReason::Irrelevant => "irrelevant to this use",
            ExcludeReason::Ambiguous => "ambiguous identity",
            ExcludeReason::Unsupported => "no supporting observation",
            ExcludeReason::OverBudget => "over row budget",
        }
    }
}

/// One relevant relation, carrying its evidence so a caller can walk back.
#[derive(Debug, Clone, Serialize)]
pub struct LensRow {
    pub direction: Direction,
    pub predicate: RelationType,
    pub other: Entity,
    pub confidence: f32,
    pub evidence: Vec<u64>,
}

/// One relation that was set aside, with the reason and the identity of the
/// object at the other end. Excluded rows keep their target so an "irrelevant"
/// verdict can be inspected instead of trusted.
#[derive(Debug, Clone, Serialize)]
pub struct Exclusion {
    pub direction: Direction,
    pub predicate: RelationType,
    pub other: String,
    pub reason: ExcludeReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct LensCounts {
    pub incident: usize,
    pub shown: usize,
    pub excluded: usize,
}

/// The focused reading. `shown + excluded == incident` always holds.
#[derive(Debug, Clone, Serialize)]
pub struct ConceptLens {
    pub center: Entity,
    pub role: UseRole,
    pub shown: Vec<LensRow>,
    pub excluded: Vec<Exclusion>,
    pub counts: LensCounts,
    /// True when the center id collapses more than one definition.
    pub ambiguous_center: bool,
}

impl ConceptLens {
    /// Read `center` through `role`, keeping at most `limit` shown rows.
    ///
    /// `limit = 0` means "no limit" (an empty pane would be indistinguishable
    /// from a missing world).
    pub fn focus(snap: &Snapshot, center: &Entity, role: UseRole, limit: usize) -> Self {
        let ambiguous_center = snap.ambiguous_symbols.contains(&center.id.0);
        let mut candidates: Vec<(Direction, RelationType, EntityId, f32, Vec<u64>)> = Vec::new();
        for rel in &snap.edges {
            let (direction, other) = if rel.source == center.id {
                (Direction::Out, &rel.target)
            } else if rel.target == center.id {
                (Direction::In, &rel.source)
            } else {
                continue;
            };
            candidates.push((
                direction,
                rel.predicate,
                other.clone(),
                rel.confidence,
                rel.provenance.clone(),
            ));
        }
        // Stable order before classification: two runs of the same world must
        // partition identically, or the counts cannot be compared.
        candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.as_str().cmp(b.1.as_str()))
                .then(a.2 .0.cmp(&b.2 .0))
        });
        candidates.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1 && a.2 == b.2);

        let incident = candidates.len();
        let mut relevant: Vec<LensRow> = Vec::new();
        let mut excluded: Vec<Exclusion> = Vec::new();
        for (direction, predicate, other, confidence, evidence) in candidates {
            let push = |excluded: &mut Vec<Exclusion>, reason| {
                excluded.push(Exclusion {
                    direction,
                    predicate,
                    other: other.0.clone(),
                    reason,
                })
            };
            if ambiguous_center {
                push(&mut excluded, ExcludeReason::Ambiguous);
            } else if !role.wants(predicate) {
                push(&mut excluded, ExcludeReason::Irrelevant);
            } else if evidence.is_empty() {
                push(&mut excluded, ExcludeReason::Unsupported);
            } else {
                match snap.entities.get(&other.0) {
                    Some(entity) => relevant.push(LensRow {
                        direction,
                        predicate,
                        other: entity.clone(),
                        confidence,
                        evidence,
                    }),
                    // The edge outlives its target only on a tombstoned world;
                    // showing it would point at nothing.
                    None => push(&mut excluded, ExcludeReason::Unsupported),
                }
            }
        }

        // Most-supported first, then canonical id: a reader stops reading.
        relevant.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.other.id.0.cmp(&b.other.id.0))
        });
        if limit > 0 && relevant.len() > limit {
            for row in relevant.drain(limit..) {
                excluded.push(Exclusion {
                    direction: row.direction,
                    predicate: row.predicate,
                    other: row.other.id.0,
                    reason: ExcludeReason::OverBudget,
                });
            }
        }

        let counts = LensCounts {
            incident,
            shown: relevant.len(),
            excluded: excluded.len(),
        };
        debug_assert_eq!(
            counts.shown + counts.excluded,
            counts.incident,
            "the lens must classify every incident edge exactly once"
        );
        ConceptLens {
            center: center.clone(),
            role,
            shown: relevant,
            excluded,
            counts,
            ambiguous_center,
        }
    }

    /// How many exclusions fell into one reason — the one number that says
    /// whether the chosen role was a bad fit.
    pub fn excluded_by(&self, reason: ExcludeReason) -> usize {
        self.excluded.iter().filter(|e| e.reason == reason).count()
    }

    /// Bounded plain-text rendering for the CLI/HUD and for CI frames.
    pub fn render(&self, max_lines: usize) -> Vec<String> {
        let mut lines = vec![format!(
            "● {} ({}) · use={} · {} shown / {} excluded / {} incident{}",
            self.center.label,
            self.center.id.0,
            self.role.label(),
            self.counts.shown,
            self.counts.excluded,
            self.counts.incident,
            if self.ambiguous_center {
                " · AMBIGUOUS (merged id)"
            } else {
                ""
            }
        )];
        for row in &self.shown {
            lines.push(format!(
                "  {} {}  {} ({})  conf={:.2} ev={:?}",
                row.direction.glyph(),
                row.predicate.as_str(),
                row.other.label,
                row.other.id.0,
                row.confidence,
                row.evidence,
            ));
        }
        if !self.excluded.is_empty() {
            lines.push(format!("  ─ excluded {} ─", self.excluded.len()));
            for ex in &self.excluded {
                lines.push(format!(
                    "  {} {}  {}  [{}]",
                    ex.direction.glyph(),
                    ex.predicate.as_str(),
                    ex.other,
                    ex.reason.label()
                ));
            }
        }
        lines.truncate(max_lines.max(1));
        lines
    }
}

/// Focus by id, for surfaces that hold an id rather than an entity.
///
/// A missing id yields an empty lens whose center is the id itself: "observed
/// nothing" must not look like "everything relevant", and it must not fail the
/// caller's whole request either.
pub fn focus_id(snap: &Snapshot, id: &str, role: UseRole, limit: usize) -> ConceptLens {
    match snap.entities.get(id) {
        Some(entity) => ConceptLens::focus(snap, entity, role, limit),
        None => ConceptLens {
            center: Entity {
                id: EntityId(id.to_string()),
                kind: "missing".into(),
                label: id.to_string(),
                evidence: Vec::new(),
            },
            role,
            shown: Vec::new(),
            excluded: Vec::new(),
            counts: LensCounts::default(),
            ambiguous_center: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{Relation, TemporalValidity};

    fn ent(kind: &str, key: &str, label: &str) -> Entity {
        Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: label.into(),
            evidence: vec![1],
        }
    }

    fn rel(a: &Entity, p: RelationType, b: &Entity, evidence: Vec<u64>) -> Relation {
        Relation {
            source: a.id.clone(),
            predicate: p,
            target: b.id.clone(),
            confidence: 1.0,
            provenance: evidence,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    /// A function with one call out, one impl edge, one history edge and one
    /// edge with no evidence at all.
    fn world() -> (Snapshot, Entity) {
        let mut snap = Snapshot::default();
        let f = ent("symbol", "src/lib.rs::run", "run");
        let callee = ent("symbol", "src/lib.rs::step", "step");
        let commit = ent("commit", "abc123", "abc123");
        for e in [&f, &callee, &commit] {
            snap.entities.insert(e.id.0.clone(), e.clone());
        }
        snap.edges
            .push(rel(&f, RelationType::Calls, &callee, vec![5]));
        snap.edges
            .push(rel(&f, RelationType::ChangedIn, &commit, vec![6]));
        snap.edges
            .push(rel(&f, RelationType::Implements, &callee, vec![7]));
        snap.edges
            .push(rel(&f, RelationType::Produces, &callee, vec![]));
        (snap, f)
    }

    #[test]
    fn every_incident_edge_is_classified_exactly_once() {
        let (snap, f) = world();
        for role in UseRole::ALL {
            let lens = ConceptLens::focus(&snap, &f, role, 0);
            assert_eq!(
                lens.counts.shown + lens.counts.excluded,
                lens.counts.incident,
                "{} lost an edge",
                role.label()
            );
            assert_eq!(lens.counts.incident, 4, "four incident edges");
        }
    }

    #[test]
    fn the_role_changes_the_partition_not_the_world() {
        let (snap, f) = world();
        let structure = ConceptLens::focus(&snap, &f, UseRole::Structure, 0);
        let history = ConceptLens::focus(&snap, &f, UseRole::History, 0);
        assert_eq!(structure.counts.incident, history.counts.incident);
        assert!(structure
            .shown
            .iter()
            .any(|r| r.predicate == RelationType::Implements));
        assert!(history
            .shown
            .iter()
            .any(|r| r.predicate == RelationType::ChangedIn));
        assert!(
            !history
                .shown
                .iter()
                .any(|r| r.predicate == RelationType::Implements),
            "history must not show the structural impl edge"
        );
    }

    #[test]
    fn an_unbacked_relation_is_excluded_not_shown() {
        let (snap, f) = world();
        let lens = ConceptLens::focus(&snap, &f, UseRole::Dataflow, 0);
        assert_eq!(lens.excluded_by(ExcludeReason::Unsupported), 1);
        assert!(
            !lens
                .shown
                .iter()
                .any(|r| r.predicate == RelationType::Produces),
            "an edge with no observation must not be shown as fact"
        );
    }

    #[test]
    fn an_ambiguous_center_shows_nothing_and_says_why() {
        let (mut snap, f) = world();
        snap.ambiguous_symbols.insert(f.id.0.clone());
        let lens = ConceptLens::focus(&snap, &f, UseRole::Behaviour, 0);
        assert!(lens.ambiguous_center);
        assert_eq!(lens.counts.shown, 0);
        assert_eq!(
            lens.excluded_by(ExcludeReason::Ambiguous),
            lens.counts.incident
        );
        assert!(lens.render(10)[0].contains("AMBIGUOUS"));
    }

    #[test]
    fn a_row_budget_moves_rows_to_excluded_instead_of_dropping_them() {
        let (snap, f) = world();
        let lens = ConceptLens::focus(&snap, &f, UseRole::Behaviour, 1);
        assert_eq!(lens.counts.shown, 1);
        assert!(lens.excluded_by(ExcludeReason::OverBudget) >= 1);
        assert_eq!(
            lens.counts.shown + lens.counts.excluded,
            lens.counts.incident
        );
    }

    #[test]
    fn an_unrelated_center_is_empty_not_everything() {
        let (snap, _) = world();
        let lonely = ent("symbol", "src/lib.rs::lonely", "lonely");
        let lens = ConceptLens::focus(&snap, &lonely, UseRole::Structure, 0);
        assert_eq!(lens.counts, LensCounts::default());
        assert!(lens.shown.is_empty() && lens.excluded.is_empty());
    }

    #[test]
    fn role_names_round_trip() {
        for role in UseRole::ALL {
            assert_eq!(UseRole::parse(role.label()), Some(role));
        }
        assert_eq!(UseRole::parse("nonsense"), None);
    }

    /// The table is the only thing deciding relevance, so it must not claim a
    /// verb twice under different meanings or omit a verb it advertises.
    #[test]
    fn every_role_table_is_non_empty_and_unique() {
        for role in UseRole::ALL {
            let preds = role.predicates();
            assert!(!preds.is_empty(), "{} has no verbs", role.label());
            let mut sorted = preds.to_vec();
            sorted.sort_by_key(|p| p.as_str());
            let n = sorted.len();
            sorted.dedup();
            assert_eq!(n, sorted.len(), "{} repeats a verb", role.label());
        }
    }
}
