//! `physis_query::whatif` — bounded counterfactual over the fold (emergence.md M4).
//!
//! "What would the world look like if these observations were retracted?"
//!
//! Honesty: this module never writes anything; a [`crate::diff::ChangeReport`]
//! returned here is a counterfactual, not an edit.

use crate::diff::ChangeReport;

/// Retract observations whose seq falls in `from..=to` and report what that
/// would take away from the current world.
///
/// Direction (explicit): the counterfactual snapshot is built from the
/// observations of `snap` **excluding** those with `from <= seq <= to`
/// (`build_snapshot(&filtered, None, None)`). The report is
/// `diff::changed_between(&counterfactual, snap)` — i.e. a diff from the
/// counterfactual state to the current `snap`. Entities/edges present today
/// but gone in the counterfactual therefore appear in
/// [`ChangeReport::entities_added`] / [`ChangeReport::edges_added`] (they are
/// "added" when moving counterfactual → current = what retraction would remove
/// from the current world). A rename remains remove+add per `diff`'s identity
/// rules; nothing is silently relabelled.
///
/// An empty/invalid range (`from > to`, or no observation seq in the range)
/// yields an empty report honestly (`changed_between` of identical snapshots),
/// never an error. The passed-in `snap` is never mutated.
pub fn retract(snap: &crate::Snapshot, from: u64, to: u64) -> ChangeReport {
    if from > to
        || !snap
            .observations
            .iter()
            .any(|o| (from..=to).contains(&o.seq))
    {
        return crate::diff::changed_between(snap, snap);
    }
    let filtered: Vec<physis_kernel::Observation> = snap
        .observations
        .iter()
        .filter(|o| !(from..=to).contains(&o.seq))
        .cloned()
        .collect();
    let counterfactual = crate::build_snapshot(&filtered, None, None);
    crate::diff::changed_between(&counterfactual, snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::build_snapshot;
    use physis_kernel::{Observation, ObservationSource};

    fn obs(seq: u64, source: &str, subject: &str) -> Observation {
        Observation {
            seq,
            at: chrono::Utc::now(),
            duration_ms: None,
            source: ObservationSource(source.into()),
            subject: subject.into(),
            body: String::new(),
            produced_by: None,
            props: Default::default(),
        }
    }

    fn doc_obs(seq: u64, path: &str, anchor: &str, body: &str) -> Observation {
        Observation {
            seq,
            at: chrono::Utc::now(),
            duration_ms: None,
            source: ObservationSource("doc".into()),
            subject: format!("doc:{path}::{anchor}"),
            body: body.into(),
            produced_by: None,
            props: Default::default(),
        }
    }

    #[test]
    fn retracting_only_observation_removes_entity_and_edges() {
        // Two fs file observations + an import relation observation so the
        // entity has an edge; retracting the observation that names entity b
        // (and the edge sourced from it) removes b and its edge in the report.
        let observations = vec![
            obs(1, "fs", "file:a.txt"),
            obs(2, "fs", "file:b.txt"),
            Observation {
                seq: 3,
                at: chrono::Utc::now(),
                duration_ms: None,
                source: ObservationSource("rust".into()),
                subject: "rel|IMPORTS_FILE|b.txt|a.txt".into(),
                body: String::new(),
                produced_by: None,
                props: Default::default(),
            },
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(snap.entities.contains_key("file:b.txt"));
        assert!(
            snap.edges.iter().any(|e| e.source.0 == "file:b.txt"),
            "expected an edge sourced from file:b.txt"
        );

        // Retract seqs 2..=3: removes file:b.txt observation and its edge obs.
        let report = retract(&snap, 2, 3);
        // Direction is changed_between(counterfactual, snap): present in snap but
        // gone in counterfactual => entities_added/edges_added in the report.
        assert!(
            report.entities_added.iter().any(|id| id == "file:b.txt"),
            "entity removed by retraction must be reported (present today, gone in counterfactual): {report:?}"
        );
        assert!(
            report.edges_added.iter().any(|e| e.source == "file:b.txt"),
            "edges of the retracted entity must be reported: {report:?}"
        );
        assert!(
            !report.entities_added.iter().any(|id| id == "file:a.txt"),
            "unrelated entity must not be reported as taken away: {report:?}"
        );
    }

    #[test]
    fn empty_or_invalid_range_reports_no_change() {
        let observations = vec![obs(1, "fs", "file:a.txt"), obs(2, "fs", "file:b.txt")];
        let snap = build_snapshot(&observations, None, None);

        // invalid range: from > to
        let r = retract(&snap, 5, 2);
        assert!(r.is_empty(), "from>to must yield empty report: {r:?}");

        // range with no observations in it
        let r = retract(&snap, 10, 20);
        assert!(
            r.is_empty(),
            "no observations in range must yield empty report: {r:?}"
        );

        // explicitly the same as changed_between of identical snapshots
        let identical = crate::diff::changed_between(&snap, &snap);
        assert!(identical.is_empty());
        assert_eq!(retract(&snap, 10, 20), identical);
    }

    #[test]
    fn retracting_doc_observation_removes_derived_doc_entity() {
        let observations = vec![
            obs(1, "fs", "file:notes.md"),
            doc_obs(2, "notes.md", "1", "a documented fact"),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(
            snap.entities.contains_key("document:notes.md::1"),
            "doc observation should derive a document entity: {:?}",
            snap.entities.keys().collect::<Vec<_>>()
        );

        let report = retract(&snap, 2, 2);
        assert!(
            report
                .entities_added
                .iter()
                .any(|id| id == "document:notes.md::1"),
            "derived doc entity must be reported as taken away: {report:?}"
        );
        // the Defines edge file:notes.md -> document:notes.md::1 is also taken away
        assert!(
            report
                .edges_added
                .iter()
                .any(|e| e.source == "file:notes.md"
                    && e.predicate == "DEFINES"
                    && e.target == "document:notes.md::1"),
            "derived doc edge must be reported as taken away: {report:?}"
        );
    }

    #[test]
    fn current_snapshot_is_not_mutated() {
        let observations = vec![obs(1, "fs", "file:a.txt"), obs(2, "fs", "file:b.txt")];
        let snap = build_snapshot(&observations, None, None);
        let before_entities = snap.entities.len();
        let before_edges = snap.edges.len();
        let before_obs = snap.observations.len();

        let _report = retract(&snap, 2, 2);

        assert_eq!(snap.entities.len(), before_entities);
        assert_eq!(snap.edges.len(), before_edges);
        assert_eq!(snap.observations.len(), before_obs);
        assert!(snap.entities.contains_key("file:b.txt"));
    }
}
