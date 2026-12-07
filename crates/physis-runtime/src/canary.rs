//! Canary entities (emergence.md: "plant fake ones — a synthetic contact, a
//! dependency that doesn't exist — and watch whether ingestion picks them
//! up and how far they propagate. If a canary shows up in a derived answer,
//! your pipeline is live; if it appears with high confidence, your trust
//! propagation is broken. Canary tokens for graphs. Almost nobody does this
//! and it's the cheapest possible self-test.")
//!
//! Honesty rules: a planted canary is a file that declares itself synthetic
//! in its own content — the world is never lied to about what it observed;
//! the audit counts, it does not judge — a canary with derived edges is the
//! pipeline working (the fold derives from observations), and the red flag
//! is specifically an edge touching a canary whose provenance does not
//! trace back to a canary observation; an un-planted token is a typed
//! absence, not an error.

use physis_query::Snapshot;
use serde::Serialize;
use std::path::PathBuf;

/// The filename marker every canary carries.
pub fn canary_file_name(token: &str) -> String {
    format!("physis-canary-{token}.md")
}

/// Plant a canary: write a file that declares itself synthetic. Returns the
/// path. The world observes it like any other file — that is the test.
pub fn plant(tree_root: &std::path::Path, token: &str) -> std::io::Result<PathBuf> {
    let path = tree_root.join(canary_file_name(token));
    std::fs::write(
        &path,
        format!(
            "# physis canary `{token}`\n\nThis file is a synthetic self-test \
             planted by `physis canary plant`. It asserts nothing about the \
             world; it exists to measure whether ingestion and derivation \
             treat it exactly like any other observation.\n"
        ),
    )?;
    Ok(path)
}

/// What the world did with one canary token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CanaryReport {
    pub token: String,
    /// Observations naming the canary file.
    pub observations: usize,
    /// Entities the fold derived from it.
    pub entities: usize,
    /// Edges touching a canary entity.
    pub edges: usize,
    /// RED FLAG: edges touching a canary entity whose provenance does not
    /// include at least one observation seq that itself names the canary.
    /// A derived edge is fine when it traces to the canary's own
    /// observation; an edge that cannot is trust propagation gone wrong.
    pub unprovenanced_edges: usize,
}

impl CanaryReport {
    /// The pipeline never saw the canary: either it was not planted where
    /// the world observes, or the world was not re-observed after planting.
    pub fn ingested(&self) -> bool {
        self.observations > 0
    }
}

fn is_canary(id: &str, token: &str) -> bool {
    id.contains(&format!("canary-{token}"))
}

/// Audit one token against a snapshot. A token the world never saw is a
/// zero report — the typed absence — with `ingested() == false`.
pub fn audit(snap: &Snapshot, token: &str) -> CanaryReport {
    let marker = format!("canary-{token}");
    let canary_seqs: std::collections::BTreeSet<u64> = snap
        .observations
        .iter()
        .filter(|o| o.subject.contains(&marker))
        .map(|o| o.seq)
        .collect();
    let observations = canary_seqs.len();
    let mut entities = 0usize;
    let mut edges = 0usize;
    let mut unprovenanced = 0usize;
    for id in snap.entities.keys() {
        if is_canary(id, token) {
            entities += 1;
        }
    }
    for e in &snap.edges {
        if is_canary(&e.source.0, token) || is_canary(&e.target.0, token) {
            edges += 1;
            let provenanced = e.provenance.iter().any(|seq| canary_seqs.contains(seq));
            if !provenanced {
                unprovenanced += 1;
            }
        }
    }
    CanaryReport {
        token: token.to_string(),
        observations,
        entities,
        edges,
        unprovenanced_edges: unprovenanced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{
        EntityId, Observation, ObservationSource, Relation, RelationType, TemporalValidity,
    };
    use physis_query::engine::Entity;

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

    fn rel(source: &str, target: &str, provenance: Vec<u64>) -> Relation {
        Relation {
            source: EntityId(source.into()),
            predicate: RelationType::Defines,
            target: EntityId(target.into()),
            confidence: 0.9,
            provenance,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    const TOKEN: &str = "test-1";
    const FILE: &str = "file:docs/physis-canary-test-1.md";

    fn snap_with(
        observations: Vec<Observation>,
        entities: &[&str],
        edges: Vec<Relation>,
    ) -> Snapshot {
        let mut s = Snapshot {
            observations,
            edges,
            ..Default::default()
        };
        for id in entities {
            s.entities.insert(
                id.to_string(),
                Entity {
                    id: EntityId(id.to_string()),
                    kind: "file".into(),
                    label: id.to_string(),
                    evidence: vec![1],
                },
            );
        }
        s
    }

    #[test]
    fn plant_writes_a_file_that_declares_itself_synthetic() {
        let dir = tempfile::tempdir().unwrap();
        let path = plant(dir.path(), TOKEN).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            canary_file_name(TOKEN)
        );
        assert!(text.contains("synthetic self-test"));
        assert!(text.contains(TOKEN));
    }

    #[test]
    fn an_unplanted_token_is_a_typed_absence() {
        let s = snap_with(vec![], &[], vec![]);
        let r = audit(&s, "never-planted");
        assert!(!r.ingested());
        assert_eq!(r.observations, 0);
        assert_eq!(r.unprovenanced_edges, 0);
    }

    #[test]
    fn ingestion_and_derivation_are_counted_separately() {
        let s = snap_with(
            vec![obs(7, FILE), obs(8, &format!("doc:{FILE}::1"))],
            &[FILE, &format!("doc:{FILE}::1")],
            vec![rel(FILE, &format!("doc:{FILE}::1"), vec![7])],
        );
        let r = audit(&s, TOKEN);
        assert!(r.ingested());
        assert_eq!(r.observations, 2);
        assert_eq!(r.entities, 2);
        assert_eq!(r.edges, 1);
        assert_eq!(
            r.unprovenanced_edges, 0,
            "the edge traces to the canary's own observation"
        );
    }

    #[test]
    fn an_edge_touching_a_canary_without_canary_provenance_is_the_red_flag() {
        let s = snap_with(
            vec![obs(7, FILE)],
            &[FILE, "file:unrelated.md"],
            vec![
                rel(FILE, "file:unrelated.md", vec![3]), // provenance from elsewhere
                rel(FILE, "file:unrelated.md", vec![]),  // asserted, no provenance
            ],
        );
        let r = audit(&s, TOKEN);
        assert_eq!(r.edges, 2);
        assert_eq!(r.unprovenanced_edges, 2, "trust propagation gone wrong");
    }

    #[test]
    fn a_real_file_that_merely_mentions_canary_in_its_body_is_not_matched() {
        // the marker matches ids and subjects, not arbitrary body text
        let s = snap_with(
            vec![obs(1, "file:src/main.rs")],
            &["file:src/main.rs"],
            vec![],
        );
        let r = audit(&s, TOKEN);
        assert!(!r.ingested());
    }
}
