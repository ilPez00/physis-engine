//! Focused-entity lens: projection of one entity and its relation neighbourhood.
//!
//! Ported modularly from physis-pro's `hud::Lens` (src/hud/mod.rs) — the same
//! concept (a read-only projection over a focus + its edges) retargeted at the
//! physis-next entity model. A lens owns no state: it borrows a `Snapshot` and a
//! center `EntityId`, then yields plain-text rows for the list pane and a
//! height-bounded text snapshot for CI.
//!
//! Relations here are kernel-derived (no origin tag — every edge is `Inferred`
//! from observations). The graph-grammar rows still carry the target identity
//! (`kind:key`) so a row is addressable, never just a display string.

use physis_kernel::RelationType;
use physis_query::{Entity, Snapshot};

/// Direction glyph for an edge relative to the center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

/// One rendered row in the entity lens graph grammar: centre + a neighbour,
/// its relation kind, direction, and the target's canonical identity.
#[derive(Debug, Clone)]
pub struct LensRow {
    pub direction: Direction,
    pub predicate: RelationType,
    pub target: Entity,
}

/// One entity's focused projection: the center plus its in/out edges.
#[derive(Debug, Clone)]
pub struct EntityLens {
    pub center: Entity,
    pub rows: Vec<LensRow>,
}

/// The lens contract shared by every projection in the world surface.
/// `render_rows` feeds the list pane; `snapshot` bounds to a terminal height
/// for CI golden frames.
pub trait Lens {
    /// Canonical name — the `--view`/`--snapshot` token.
    #[allow(dead_code)]
    fn name(&self) -> &str;
    fn render_rows(&self) -> Vec<String>;
    fn snapshot(&self, _width: u16, height: u16) -> String {
        let rows = self.render_rows();
        let h = height as usize;
        let out: String = rows
            .iter()
            .take(h.saturating_sub(1))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let mut out = out;
        if rows.len() > h.saturating_sub(1) {
            out.push_str("\n…");
        }
        out
    }
}

impl EntityLens {
    /// Project `center` over the snapshot's edges. Out-edges (source == center)
    /// and in-edges (target == center) both surface, each tagged by direction.
    pub fn project(snap: &Snapshot, center: &Entity) -> Self {
        let mut rows = Vec::new();
        for rel in snap.edges.iter() {
            if rel.source == center.id {
                if let Some(t) = snap.entities.get(&rel.target.0) {
                    rows.push(LensRow {
                        direction: Direction::Out,
                        predicate: rel.predicate,
                        target: t.clone(),
                    });
                }
            }
            if rel.target == center.id {
                if let Some(t) = snap.entities.get(&rel.source.0) {
                    rows.push(LensRow {
                        direction: Direction::In,
                        predicate: rel.predicate,
                        target: t.clone(),
                    });
                }
            }
        }
        // Deduplicate by (direction, predicate, target) — an edge may be
        // counted once each way only if it reverses; drop literal dupes.
        rows.sort_by(|a, b| {
            (a.direction.cmp(&b.direction))
                .then(a.predicate.as_str().cmp(b.predicate.as_str()))
                .then(a.target.id.0.cmp(&b.target.id.0))
        });
        rows.dedup_by(|a, b| {
            a.direction == b.direction && a.predicate == b.predicate && a.target.id == b.target.id
        });
        EntityLens {
            center: center.clone(),
            rows,
        }
    }
}

impl Lens for EntityLens {
    fn name(&self) -> &str {
        "entity"
    }

    fn render_rows(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(format!("● {} ({})", self.center.label, self.center.id.0));
        for r in &self.rows {
            // One arrow per row, on the leading side, reading
            // `<arrow> <PREDICATE> <target> (<id>)`. The glyph used to be
            // printed on both sides of the predicate, which read as a
            // two-ended edge and disagreed with the graph pane's notation.
            lines.push(format!(
                "  {} {}  {} ({})",
                r.direction.glyph(),
                r.predicate.as_str(),
                r.target.label,
                r.target.id.0,
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use physis_kernel::TemporalValidity;

    fn mk_entity(kind: &str, key: &str, label: &str) -> Entity {
        Entity {
            id: physis_kernel::EntityId::new(kind, key),
            kind: kind.into(),
            label: label.into(),
            evidence: vec![],
        }
    }

    fn rel(a: &Entity, p: RelationType, b: &Entity) -> physis_kernel::Relation {
        physis_kernel::Relation {
            source: a.id.clone(),
            predicate: p,
            target: b.id.clone(),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    #[test]
    fn entity_lens_lists_in_and_out_edges_once() {
        let mut snap = Snapshot::default();
        let a = mk_entity("file", "a.rs", "a.rs");
        let b = mk_entity("file", "b.rs", "b.rs");
        let c = mk_entity("file", "c.rs", "c.rs");
        snap.entities.insert(a.id.0.clone(), a.clone());
        snap.entities.insert(b.id.0.clone(), b.clone());
        snap.entities.insert(c.id.0.clone(), c.clone());
        snap.edges.push(rel(&a, RelationType::DependsOn, &b));
        snap.edges.push(rel(&c, RelationType::Imports, &a));

        let lens = EntityLens::project(&snap, &a);
        let rows = lens.render_rows();
        // centre + one out (DependsOn) + one in (Imports). Sort: Out < In.
        assert_eq!(rows.len(), 3, "got: {rows:?}");
        match &rows[..] {
            [c, out_row, in_row] => {
                assert!(c.starts_with("●"), "centre: {c}");
                assert!(out_row.contains("→"), "out-row: {out_row}");
                assert!(out_row.contains("DEPENDS_ON"), "out-row: {out_row}");
                assert!(in_row.contains("←"), "in-row: {in_row}");
                assert!(in_row.contains("IMPORTS"), "in-row: {in_row}");
            }
            _ => panic!("unexpected rows: {rows:?}"),
        }
    }

    #[test]
    fn lens_name_is_entity() {
        let snap = Snapshot::default();
        let a = mk_entity("file", "x", "x");
        let lens = EntityLens::project(&snap, &a);
        assert_eq!(lens.name(), "entity");
    }

    /// Q1 invariant: a rendered row carries the target's canonical identity,
    /// not just a display string. A row that only knows a label cannot be
    /// selected or compared against the store — the quarry's "every row
    /// identity reaches its registered affordances" rule.
    #[test]
    fn lens_rows_round_trip_canonical_identity() {
        let mut snap = Snapshot::default();
        let a = mk_entity("file", "a.rs", "a-label");
        let b = mk_entity("symbol", "b_fn", "b-func");
        snap.entities.insert(a.id.0.clone(), a.clone());
        snap.entities.insert(b.id.0.clone(), b.clone());
        snap.edges.push(rel(&a, RelationType::DependsOn, &b));
        let lens = EntityLens::project(&snap, &a);
        let rows = lens.render_rows();
        // centre row is first; the edge row must contain the target's
        // full `kind:key` identity verbatim, not a truncated display form.
        let edge = rows
            .iter()
            .find(|r| r.starts_with("  →"))
            .expect("out-edge row");
        assert!(
            edge.contains("symbol:b_fn"),
            "edge row lost identity: {edge}"
        );
        assert!(edge.contains("b-func"), "edge row lost label: {edge}");
    }

    #[test]
    fn snapshot_truncates_with_ellipsis() {
        let mut snap = Snapshot::default();
        let a = mk_entity("file", "a", "a");
        snap.entities.insert(a.id.0.clone(), a.clone());
        // 5 self-edges (same target) — deduped to 1
        for _ in 0..5 {
            snap.edges.push(rel(&a, RelationType::Contains, &a));
        }
        let lens = EntityLens::project(&snap, &a);
        let txt = lens.snapshot(80, 2);
        assert_eq!(
            txt.matches('\n').count(),
            1,
            "height 2 = 1 newline + ellipsis"
        );
        assert!(txt.ends_with("…"));
    }
}
