//! Branch construction: the counterfactual refold.
//!
//! This is `physis_query::whatif::retract` generalized from a contiguous
//! range to a set, plus clearly-labelled synthetic rows. The same honesty
//! contract applies and is restated here because it is the load-bearing one:
//! **nothing canonical is ever written.** The branch snapshot exists only as
//! a return value; dropping it discards the counterfactual entirely.

use crate::intent::{BranchSpec, Hypothetical};
use physis_kernel::{Observation, ObservationSource};
use physis_query::diff::{changed_between, ChangeReport};
use physis_query::Snapshot;

/// The result of one branch: the counterfactual snapshot and what it changes
/// relative to the canonical state it was cut from.
pub struct Branch {
    /// Content identity of this scenario: canonical revision + ontology hash +
    /// spec hash. Stable across replays; use it in cache keys and receipts.
    pub scenario_id: u64,
    /// Effective time pinned to the canonical base (never wall clock). Every
    /// synthetic row carries this time so replay is deterministic.
    pub effective_at: chrono::DateTime<chrono::Utc>,
    pub snapshot: Snapshot,
    /// `changed_between(canonical, branch)` — what moving to this branch
    /// would add/remove/change.
    pub diff: ChangeReport,
    /// The seqs assigned to the synthetic rows (canonical max + 1..). Empty
    /// when the branch hypothesizes nothing.
    pub hypothesis_seqs: Vec<u64>,
    /// Admission diagnostics the fold recorded while folding this branch
    /// (lane refusals, ontology violations). A refused claim is a result,
    /// not a silence — the report surfaces these.
    pub diagnostics: Vec<String>,
}

fn fnv1a(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Build the branch for `spec` on top of `canonical`.
///
/// `ontology` must be the SAME ontology the canonical fold ran under (the
/// durable-TMS lesson: refolding bare would misclassify every owl-derived
/// edge). Pass the canonical snapshot's ontology, or `None` when the
/// canonical snapshot was itself built without one.
pub fn build_branch(
    canonical: &Snapshot,
    spec: &BranchSpec,
    ontology: Option<&physis_ontology::Ontology>,
) -> Branch {
    // Retraction: drop the suppressed seqs from the canonical observation set.
    let mut obs: Vec<Observation> = canonical
        .observations
        .iter()
        .filter(|o| !spec.suppress.contains(&o.seq))
        .cloned()
        .collect();

    // Hypothesis rows continue the seq space monotonically after the
    // canonical max — the kernel's monotonicity invariant must hold on the
    // branch's log view too, or `InvariantsHold` would (correctly) fail.
    let next_seq = canonical
        .observations
        .iter()
        .map(|o| o.seq)
        .max()
        .unwrap_or(0)
        + 1;
    let mut hypothesis_seqs = Vec::with_capacity(spec.hypothesize.len());
    // Deterministic effective time: the latest effective time in the canonical
    // base (Unix epoch for an empty world). No wall clock in a replay.
    let effective_at = canonical
        .observations
        .iter()
        .map(|o| o.at)
        .max()
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).expect("unix epoch is valid"));
    // Revision-pinned identity: the same spec on a different revision is a
    // different scenario and must not share a cache key. An observed but
    // uncommitted world has no revision, so the effective time is the only
    // temporal fingerprint of the base there — leaving it out let two
    // different bases collide on `<none>|<none>|spec`.
    let revision = canonical.revision.as_deref().unwrap_or("<none>");
    let ontology_hash = ontology.map(|o| o.hash.as_str()).unwrap_or("<none>");
    let scenario_id = fnv1a(&format!(
        "{}|{}|{}|{}",
        revision,
        ontology_hash,
        effective_at.timestamp_millis(),
        spec.spec_hash()
    ));
    for (i, Hypothetical { subject, body }) in spec.hypothesize.iter().enumerate() {
        hypothesis_seqs.push(next_seq + i as u64);
        obs.push(Observation {
            seq: next_seq + i as u64,
            at: effective_at,
            duration_ms: None,
            source: ObservationSource("steer:hypothesis".into()),
            subject: subject.clone(),
            body: body.clone(),
            produced_by: Some(format!(
                "physis-steer branch preview scenario:{scenario_id}"
            )),
            props: Default::default(),
        });
    }

    let snapshot = physis_query::build_snapshot_with_ontology(&obs, None, None, ontology);
    let diff = changed_between(canonical, &snapshot);
    let diagnostics = snapshot
        .contradictions
        .iter()
        .map(|v| {
            format!(
                "{}: {} -> {} refused: {}",
                v.predicate, v.source, v.target, v.reason
            )
        })
        .collect();
    Branch {
        scenario_id,
        effective_at,
        snapshot,
        diff,
        hypothesis_seqs,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_query::engine::build_snapshot;

    fn obs(seq: u64, source: &str, subject: &str, body: &str) -> Observation {
        Observation {
            seq,
            at: chrono::Utc::now(),
            duration_ms: None,
            source: ObservationSource(source.into()),
            subject: subject.into(),
            body: body.into(),
            produced_by: None,
            props: Default::default(),
        }
    }

    fn canonical() -> Snapshot {
        build_snapshot(
            &[
                obs(1, "host", "rel|DEPENDS_ON|package:app|dep:serde", ""),
                obs(
                    2,
                    "host",
                    "rel|DEPENDS_ON|package:app|dep:chrono",
                    r#"{"valid_from":"2026-11-01T00:00:00Z"}"#,
                ),
            ],
            None,
            None,
        )
    }

    #[test]
    fn scenario_identity_and_effective_time_are_deterministic() {
        let canonical = canonical();
        let spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![Hypothetical {
                subject: "hyp:x".into(),
                body: "test".into(),
            }],
        };
        let a = build_branch(&canonical, &spec, None);
        let b = build_branch(&canonical, &spec, None);
        assert_eq!(a.scenario_id, b.scenario_id);
        assert_eq!(a.effective_at, b.effective_at);
        let synth_a = a.snapshot.observations.last().expect("synthetic row");
        let synth_b = b.snapshot.observations.last().expect("synthetic row");
        assert_eq!(synth_a.at, synth_b.at);
        assert_eq!(synth_a.at, a.effective_at);
    }

    #[test]
    fn scenario_id_is_pinned_to_canonical_revision() {
        let spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![],
        };
        let mut base = canonical();
        base.revision = Some("rev-A".into());
        let a = build_branch(&base, &spec, None);
        base.revision = Some("rev-B".into());
        let b = build_branch(&base, &spec, None);
        assert_ne!(a.scenario_id, b.scenario_id);
    }

    /// The ontology is part of the branch cache key: the same spec folded under
    /// two different schemas is two scenarios. Dropping `ontology_hash` from
    /// the key let them share an id, and a cache would then serve a branch
    /// admitted under the wrong schema.
    #[test]
    fn scenario_id_is_pinned_to_the_ontology_hash() {
        let spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![],
        };
        let base = canonical();
        let bare = physis_ontology::Ontology::new("t0-branch-key").finalize();
        let declared = physis_ontology::Ontology::canonical();
        assert_ne!(
            bare.hash, declared.hash,
            "fixtures must differ by content, not by name alone"
        );
        let a = build_branch(&base, &spec, Some(&bare));
        let b = build_branch(&base, &spec, Some(&declared));
        assert_ne!(
            a.scenario_id, b.scenario_id,
            "the same spec under a different ontology must not reuse the scenario id"
        );
        // The same ontology on the same base and spec is one scenario, so a
        // replay hits the same id instead of a fresh one.
        let again = build_branch(&base, &spec, Some(&bare));
        assert_eq!(a.scenario_id, again.scenario_id);
    }

    #[test]
    fn an_unversioned_base_is_pinned_by_its_effective_time() {
        // Observed worlds routinely have no commit, so `revision` is `None` for
        // both bases. Without the effective time in the hash the two collide
        // and a cache would serve a stale branch as if it were current.
        let spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![],
        };
        let mut base = canonical();
        assert!(base.revision.is_none(), "fixture must start unversioned");
        let a = build_branch(&base, &spec, None);
        let later = chrono::DateTime::from_timestamp(1_800_000_000, 0).expect("valid stamp");
        base.observations[0].at = later;
        let b = build_branch(&base, &spec, None);
        assert_ne!(
            a.scenario_id, b.scenario_id,
            "the same spec on a newer base must not reuse the scenario id"
        );
        assert_eq!(b.effective_at, later, "the branch stamps the newer base");
    }

    #[test]
    fn suppress_removes_the_edge_and_reports_it() {
        let canonical = canonical();
        let spec = BranchSpec {
            suppress: vec![2],
            hypothesize: vec![],
        };
        let branch = build_branch(&canonical, &spec, None);
        assert_eq!(branch.diff.edges_removed.len(), 1);
        assert!(branch.hypothesis_seqs.is_empty());
        // The canonical snapshot is untouched.
        assert_eq!(canonical.observations.len(), 2);
    }

    #[test]
    fn hypothesis_rows_are_labelled_and_monotonic() {
        let canonical = canonical();
        let spec = BranchSpec {
            suppress: vec![],
            hypothesize: vec![Hypothetical {
                subject: "rel|DEPENDS_ON|package:app|dep:tokio".into(),
                body: String::new(),
            }],
        };
        let branch = build_branch(&canonical, &spec, None);
        assert_eq!(branch.hypothesis_seqs, vec![3]);
        let row = branch
            .snapshot
            .observations
            .iter()
            .find(|o| o.seq == 3)
            .expect("hypothesis row in branch log");
        assert_eq!(row.source.0, "steer:hypothesis");
        assert_eq!(
            row.produced_by.as_deref(),
            Some(
                format!(
                    "physis-steer branch preview scenario:{}",
                    branch.scenario_id
                )
                .as_str()
            ),
            "a synthetic row must name the scenario that produced it"
        );
        // The edge exists on the branch.
        assert_eq!(branch.diff.edges_added.len(), 1);
    }

    #[test]
    fn empty_branch_equals_canonical() {
        let canonical = canonical();
        let branch = build_branch(&canonical, &BranchSpec::default(), None);
        assert!(branch.diff.is_empty());
        assert_eq!(branch.snapshot.entities.len(), canonical.entities.len());
        assert_eq!(branch.snapshot.edges.len(), canonical.edges.len());
    }

    #[test]
    fn suppress_of_unknown_seq_is_an_honest_noop() {
        let canonical = canonical();
        let branch = build_branch(
            &canonical,
            &BranchSpec {
                suppress: vec![99],
                hypothesize: vec![],
            },
            None,
        );
        assert!(branch.diff.is_empty());
    }

    /// The honesty contract, as a test: building a branch is a pure refold and
    /// the canonical snapshot it was cut from is unchanged in every field a
    /// later query would read.
    #[test]
    fn canonical_is_not_mutated_by_building_a_branch() {
        let canonical = canonical();
        let before_seqs: Vec<u64> = canonical.observations.iter().map(|o| o.seq).collect();
        let before_entities = canonical.entities.len();
        let before_edges = canonical.edges.len();
        let before_revision = canonical.revision.clone();

        let spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![
                Hypothetical {
                    subject: "rel|DEPENDS_ON|package:app|dep:tokio".into(),
                    body: "hypothetical dependency".into(),
                },
                Hypothetical {
                    subject: "rel|DEPENDS_ON|package:app|dep:rand".into(),
                    body: "second hypothesis".into(),
                },
            ],
        };
        let branch = build_branch(&canonical, &spec, None);
        assert_eq!(branch.snapshot.observations.len(), 3, "one drop, two adds");

        assert_eq!(
            canonical
                .observations
                .iter()
                .map(|o| o.seq)
                .collect::<Vec<_>>(),
            before_seqs,
            "canonical log changed"
        );
        assert_eq!(canonical.entities.len(), before_entities);
        assert_eq!(canonical.edges.len(), before_edges);
        assert_eq!(canonical.revision, before_revision);
        assert!(
            !canonical
                .observations
                .iter()
                .any(|o| o.source.0 == "steer:hypothesis"),
            "a synthetic row leaked into the canonical world"
        );
    }

    /// Suppression is a property of the branch, not an edit of the row.
    #[test]
    fn suppression_does_not_erase_the_canonical_row() {
        let canonical = canonical();
        let branch = build_branch(
            &canonical,
            &BranchSpec {
                suppress: vec![1],
                hypothesize: vec![],
            },
            None,
        );
        assert!(
            !branch.snapshot.observations.iter().any(|o| o.seq == 1),
            "the suppressed row must be absent from the branch"
        );
        assert!(
            canonical.observations.iter().any(|o| o.seq == 1),
            "the suppressed row must survive in the canonical world"
        );
    }

    /// A different hypothesis is a different scenario, even on the same base.
    #[test]
    fn scenario_id_is_content_addressed_over_hypotheses() {
        let canonical = canonical();
        let mut spec = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![Hypothetical {
                subject: "hyp:x".into(),
                body: "first".into(),
            }],
        };
        let a = build_branch(&canonical, &spec, None);
        spec.hypothesize[0].body = "second".into();
        let b = build_branch(&canonical, &spec, None);
        assert_ne!(
            a.scenario_id, b.scenario_id,
            "an edited hypothesis must not reuse the old scenario identity"
        );
    }
}
