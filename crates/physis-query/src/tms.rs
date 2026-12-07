//! `physis_query::tms` — justification-aware retraction analysis (durable
//! TMS v1, plan `docs/plans/2026-11-17-durable-tms.md`).
//!
//! The append-only observation log IS the durable justification store: every
//! derived edge's premise seqs (`provenance`) and — since the R3 temporal
//! contract (`27661a9c9`) — its composed validity window are pure functions
//! of the log, so nothing is persisted twice. What was missing is the query
//! that *uses* those justification sets: "if this observation were false,
//! which conclusions lose support, which keep it through alternative
//! premises, and which were never more than this observation's consequence?"
//!
//! This module answers that by refolding the log without the retracted range
//! — WITH the same ontology, so entailments fire in the counterfactual
//! exactly as in the real fold (`whatif::retract` refolds bare, which would
//! classify every owl-derived edge as lost) — and classifying every affected
//! derived edge.
//!
//! Honesty: this module never writes; a report is a counterfactual, not an
//! edit. Truncation is counted. Unverifiable cases are named as their own
//! class (`survived_as_asserted`), never folded into a neighboring one.

use physis_kernel::{Relation, TemporalValidity};

use crate::engine::RetractionRange;
use crate::Snapshot;

/// Report rows are bounded; overflow is counted, never silent.
pub const MAX_ROWS: usize = 256;

/// A derived edge that no longer exists in the counterfactual: no surviving
/// path of premises justifies it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LostSupport {
    pub source: String,
    pub predicate: String,
    pub target: String,
    pub derivation: Option<String>,
    /// Every premise seq the edge cited before the retraction.
    pub justification: Vec<u64>,
    /// The composed validity window the claim had (R3 semantics).
    pub temporal: TemporalValidity,
}

/// A derived edge that survives the retraction but with a different
/// justification: fewer or different premises, hence a different confidence
/// and — under the R3 composition contract — possibly a different window.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WeakenedSupport {
    pub source: String,
    pub predicate: String,
    pub target: String,
    pub derivation: Option<String>,
    pub justification_before: Vec<u64>,
    pub justification_after: Vec<u64>,
    pub confidence_before: f32,
    pub confidence_after: f32,
    pub temporal_before: TemporalValidity,
    pub temporal_after: TemporalValidity,
}

/// A triple that was derived before the retraction and is directly asserted
/// in the counterfactual: the conclusion no longer depends on the retracted
/// premises because an observation states it outright. Named, not merged
/// into "unchanged" — the support structure changed even though the claim
/// survives.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SurvivedAsAsserted {
    pub source: String,
    pub predicate: String,
    pub target: String,
    pub justification_before: Vec<u64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RetractionAnalysis {
    pub from: u64,
    pub to: u64,
    /// Derived edges whose justification cited the retracted seqs.
    pub affected: usize,
    pub lost: Vec<LostSupport>,
    pub weakened: Vec<WeakenedSupport>,
    pub survived_as_asserted: Vec<SurvivedAsAsserted>,
    /// Same justification before and after; counted, not listed.
    pub unchanged: usize,
    /// Asserted (non-derived) edges removed by the retraction itself —
    /// context for how much direct evidence left with the range.
    pub retracted_asserted_edges: usize,
    pub truncated: usize,
    /// Set when a live retraction record already covers this range: the
    /// counterfactual is in the log, so `affected=0` here would answer
    /// "nothing loses support" about a window whose support was already
    /// withheld. `record` is the seq that decided it, and the record's own
    /// window is what it names — the asked range may be narrower or overlap
    /// partially, and the write path refuses any overlap for exactly that
    /// reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub already_retracted: Option<RetractionRange>,
}

impl RetractionAnalysis {
    /// Empty and honest: an invalid or empty range supports nothing.
    pub fn empty(from: u64, to: u64) -> Self {
        Self {
            from,
            to,
            affected: 0,
            lost: Vec::new(),
            weakened: Vec::new(),
            survived_as_asserted: Vec::new(),
            unchanged: 0,
            retracted_asserted_edges: 0,
            truncated: 0,
            already_retracted: None,
        }
    }

    /// `true` when this report answered "the range is already decided"
    /// instead of classifying a counterfactual.
    pub fn is_already_retracted(&self) -> bool {
        self.already_retracted.is_some()
    }
}

fn key(rel: &Relation) -> (String, String, String) {
    (
        rel.source.0.clone(),
        rel.predicate.as_str().to_string(),
        rel.target.0.clone(),
    )
}

fn cites_range(rel: &Relation, from: u64, to: u64) -> bool {
    rel.provenance.iter().any(|seq| (from..=to).contains(seq))
}

/// Classify every derived edge of `before` whose justification cites the
/// retracted range against `after` — the same log refolded without it.
/// Pure: both snapshots are read-only; nothing is written anywhere.
pub fn analyze(before: &Snapshot, after: &Snapshot, from: u64, to: u64) -> RetractionAnalysis {
    analyze_edges(before.edges.iter(), after, from, to)
}

/// Classify `before`'s edges PLUS `extra` derived edges that the canonical
/// snapshot does not hold — the case of claims a casefile links to
/// observations (`physis_query::claims`). Without `extra`, a retraction of the
/// observation a claim rests on can only answer `affected=0`, which is the
/// measured gap in `RETRACTION-FINDING.md`. `extra` rows are counterfactual
/// input, never written; `after` is still the real refold without the range.
pub fn analyze_with_extra(
    before: &Snapshot,
    extra: &[Relation],
    after: &Snapshot,
    from: u64,
    to: u64,
) -> RetractionAnalysis {
    analyze_edges(before.edges.iter().chain(extra.iter()), after, from, to)
}

fn analyze_edges<'a>(
    edges: impl Iterator<Item = &'a Relation>,
    after: &Snapshot,
    from: u64,
    to: u64,
) -> RetractionAnalysis {
    let mut report = RetractionAnalysis::empty(from, to);
    if from > to {
        return report;
    }
    let after_index: std::collections::HashMap<(String, String, String), &Relation> =
        after.edges.iter().map(|rel| (key(rel), rel)).collect();
    for rel in edges {
        if !cites_range(rel, from, to) {
            continue;
        }
        if rel.derivation.is_none() {
            // Asserted evidence the retraction removes directly. Counted as
            // context; the whatif diff already lists the removals.
            if !after_index.contains_key(&key(rel)) {
                report.retracted_asserted_edges += 1;
            }
            continue;
        }
        report.affected += 1;
        match after_index.get(&key(rel)) {
            None => {
                if report.lost.len() < MAX_ROWS {
                    report.lost.push(LostSupport {
                        source: rel.source.0.clone(),
                        predicate: rel.predicate.as_str().to_string(),
                        target: rel.target.0.clone(),
                        derivation: rel.derivation.clone(),
                        justification: rel.provenance.clone(),
                        temporal: rel.temporal.clone(),
                    });
                } else {
                    report.truncated += 1;
                }
            }
            Some(survivor) => {
                if survivor.derivation.is_none() {
                    if report.survived_as_asserted.len() < MAX_ROWS {
                        report.survived_as_asserted.push(SurvivedAsAsserted {
                            source: rel.source.0.clone(),
                            predicate: rel.predicate.as_str().to_string(),
                            target: rel.target.0.clone(),
                            justification_before: rel.provenance.clone(),
                        });
                    } else {
                        report.truncated += 1;
                    }
                } else if survivor.provenance == rel.provenance {
                    report.unchanged += 1;
                } else if report.weakened.len() < MAX_ROWS {
                    report.weakened.push(WeakenedSupport {
                        source: rel.source.0.clone(),
                        predicate: rel.predicate.as_str().to_string(),
                        target: rel.target.0.clone(),
                        derivation: rel.derivation.clone(),
                        justification_before: rel.provenance.clone(),
                        justification_after: survivor.provenance.clone(),
                        confidence_before: rel.confidence,
                        confidence_after: survivor.confidence,
                        temporal_before: rel.temporal.clone(),
                        temporal_after: survivor.temporal.clone(),
                    });
                } else {
                    report.truncated += 1;
                }
            }
        }
    }
    report
}

/// Refold `snap`'s observations without `from..=to` under the SAME ontology
/// and classify the consequences. `ontology` must be the ontology the real
/// fold ran with — passing `None` against an owl fold would understate
/// entailment in the counterfactual and misclassify derived edges as lost.
pub fn retraction_analysis(
    snap: &Snapshot,
    from: u64,
    to: u64,
    ontology: Option<&physis_ontology::Ontology>,
) -> RetractionAnalysis {
    if from > to {
        return RetractionAnalysis::empty(from, to);
    }
    // A written retraction is not a counterfactual: the rows are already out
    // of the fold, so classifying them again would report `affected=0` for a
    // range that was decided on purpose. Name the record instead.
    if let Some(cover) = covering(snap, from, to) {
        return already_retracted(from, to, cover);
    }
    if !snap
        .observations
        .iter()
        .any(|o| (from..=to).contains(&o.seq))
    {
        return RetractionAnalysis::empty(from, to);
    }
    let filtered: Vec<physis_kernel::Observation> = snap
        .observations
        .iter()
        .filter(|o| !(from..=to).contains(&o.seq) && !is_suppressed(snap, o.seq))
        .cloned()
        .collect();
    let after = crate::build_snapshot_with_ontology(&filtered, None, None, ontology);
    analyze(snap, &after, from, to)
}

/// `true` when a live retraction record already removed `seq` from the fold.
///
/// A counterfactual starts from the world as it stands: a refold that kept
/// earlier retractions would resurrect every row that was already removed, and
/// report consequences that the live world does not have.
fn is_suppressed(snap: &Snapshot, seq: u64) -> bool {
    snap.retracted.iter().any(|r| r.contains(seq))
}

/// The first live retraction record whose window intersects `from..=to`.
///
/// The write path refuses the same overlap (`Runtime::retract` re-checks under
/// the store lock), so this is the report's half of that refusal: a caller
/// asking what a range would cost must be told the range is already decided,
/// not that it would cost nothing. A partial overlap counts, because the write
/// would be refused for the same reason.
fn covering(snap: &Snapshot, from: u64, to: u64) -> Option<RetractionRange> {
    snap.retracted
        .iter()
        .copied()
        .find(|r| r.from <= to && from <= r.to)
}

/// An honest empty report for a range a record already decided.
fn already_retracted(from: u64, to: u64, cover: RetractionRange) -> RetractionAnalysis {
    RetractionAnalysis {
        already_retracted: Some(cover),
        ..RetractionAnalysis::empty(from, to)
    }
}

/// `retraction_analysis`, with `extra` derived edges (claims a casefile links
/// to observations) participating as counterfactual premises. `extra` is
/// never folded into the world: the claim edges enter only the `before` side,
/// so a claim whose premise is retracted is reported LOST with that seq, while
/// a claim the range does not touch stays out of the report entirely.
pub fn retraction_analysis_with_claims(
    snap: &Snapshot,
    extra: &[Relation],
    from: u64,
    to: u64,
    ontology: Option<&physis_ontology::Ontology>,
) -> RetractionAnalysis {
    if from > to {
        return RetractionAnalysis::empty(from, to);
    }
    if let Some(cover) = covering(snap, from, to) {
        return already_retracted(from, to, cover);
    }
    if !snap
        .observations
        .iter()
        .any(|o| (from..=to).contains(&o.seq))
    {
        return RetractionAnalysis::empty(from, to);
    }
    let filtered: Vec<physis_kernel::Observation> = snap
        .observations
        .iter()
        .filter(|o| !(from..=to).contains(&o.seq) && !is_suppressed(snap, o.seq))
        .cloned()
        .collect();
    let after = crate::build_snapshot_with_ontology(&filtered, None, None, ontology);
    analyze_with_extra(snap, extra, &after, from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::build_snapshot;
    use physis_kernel::{EntityId, Observation, ObservationSource, RelationType};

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

    /// Hand-build a snapshot with one asserted edge citing `seqs` and one
    /// derived edge citing `derived_seqs` — the shape the analysis classifies.
    fn snap_with(
        observations: Vec<Observation>,
        asserted: (u64, &str, &str, Vec<u64>),
        derived: (u64, &str, &str, Vec<u64>),
    ) -> Snapshot {
        let mut snap = build_snapshot(&observations, None, None);
        let (aseq, asub, abody, aseqs) = asserted;
        let mut a = obs(aseq, "host", asub, abody);
        a.seq = aseq;
        snap.observations.push(a);
        snap.edges.push(Relation {
            source: EntityId::new("concept", "premise"),
            predicate: RelationType::DerivedFrom,
            target: EntityId::new("concept", "base"),
            confidence: 1.0,
            provenance: aseqs,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let (dseq, dsub, dbody, dseqs) = derived;
        let mut d = obs(dseq, "host", dsub, dbody);
        d.seq = dseq;
        snap.observations.push(d);
        snap.edges.push(Relation {
            source: EntityId::new("concept", "conclusion"),
            predicate: RelationType::DerivedFrom,
            target: EntityId::new("concept", "base"),
            confidence: 0.5,
            provenance: dseqs,
            derivation: Some("test derivation".into()),
            temporal: TemporalValidity::permanent(),
        });
        snap
    }

    #[test]
    fn an_invalid_range_yields_an_honest_empty_report() {
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![1]));
        let report = retraction_analysis(&snap, 5, 3, None);
        assert_eq!(report.affected, 0);
        assert!(report.lost.is_empty() && report.weakened.is_empty());
        let report = retraction_analysis(&snap, 50, 60, None);
        assert_eq!(report.affected, 0, "a range no edge cites affects nothing");
    }

    #[test]
    fn a_derived_edge_loses_support_when_its_premise_is_retracted() {
        // The derived edge cites seq 1; retract seq 1 and the counterfactual
        // has no such edge: lost, with the full justification cited.
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![1]));
        let report = retraction_analysis(&snap, 1, 1, None);
        assert_eq!(report.affected, 1);
        assert_eq!(report.lost.len(), 1);
        let lost = &report.lost[0];
        assert_eq!(lost.justification, vec![1]);
        assert_eq!(lost.derivation.as_deref(), Some("test derivation"));
        assert_eq!(
            report.retracted_asserted_edges, 1,
            "the asserted premise left with the range"
        );
    }

    #[test]
    fn an_alternative_justification_weakens_but_does_not_lose_the_claim() {
        // The derived edge cites seqs 1 and 3; only seq 1 is retracted and
        // the counterfactual still contains the triple (its premise cited
        // seq 3 survives), so the claim is weakened, not lost.
        let before = snap_with(
            Vec::new(),
            (1, "c:x", "", vec![1]),
            (2, "c:y", "", vec![1, 3]),
        );
        let mut after = build_snapshot(&Vec::new(), None, None);
        after.edges.push(Relation {
            source: EntityId::new("concept", "conclusion"),
            predicate: RelationType::DerivedFrom,
            target: EntityId::new("concept", "base"),
            confidence: 0.4,
            provenance: vec![3],
            derivation: Some("test derivation".into()),
            temporal: TemporalValidity::permanent(),
        });
        let report = analyze(&before, &after, 1, 1);
        assert_eq!(report.affected, 1);
        assert!(report.lost.is_empty());
        assert_eq!(report.weakened.len(), 1);
        let weakened = &report.weakened[0];
        assert_eq!(weakened.justification_before, vec![1, 3]);
        assert_eq!(weakened.justification_after, vec![3]);
        assert_eq!(weakened.confidence_before, 0.5);
        assert_eq!(weakened.confidence_after, 0.4);
    }

    #[test]
    fn a_claim_now_directly_asserted_is_named_as_its_own_class() {
        let before = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![1]));
        let mut after = build_snapshot(&Vec::new(), None, None);
        after.edges.push(Relation {
            source: EntityId::new("concept", "conclusion"),
            predicate: RelationType::DerivedFrom,
            target: EntityId::new("concept", "base"),
            confidence: 1.0,
            provenance: vec![9],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let report = analyze(&before, &after, 1, 1);
        assert!(report.lost.is_empty());
        assert_eq!(report.survived_as_asserted.len(), 1);
        assert_eq!(report.survived_as_asserted[0].justification_before, vec![1]);
    }

    #[test]
    fn an_unaffected_derived_edge_is_neither_listed_nor_counted_as_affected() {
        // The derived edge cites seq 7 only; retracting seq 1..2 does not
        // touch its justification, so affected stays 0.
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![7]));
        let report = retraction_analysis(&snap, 1, 2, None);
        assert_eq!(report.affected, 0);
        assert!(report.lost.is_empty() && report.weakened.is_empty());
    }

    #[test]
    fn a_range_a_record_already_covers_is_named_not_answered_with_zero() {
        // `affected=0` has two very different meanings: "no conclusion cites
        // this range" and "this range was already decided". A world whose
        // retraction is in the log must answer the second, naming the record —
        // otherwise a writer reads the empty report as authorization for a
        // write the log already holds.
        let mut snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![1]));
        let cover = RetractionRange {
            record: 3,
            from: 4,
            to: 5,
        };
        snap.retracted.push(cover);

        let exact = retraction_analysis(&snap, 4, 5, None);
        assert!(exact.is_already_retracted());
        assert_eq!(exact.already_retracted, Some(cover));
        assert_eq!(exact.affected, 0, "the rows are already out of the fold");

        // A partial overlap is refused by the same write path, so it is the
        // same answer: the record that decides the overlap is named.
        let overlap = retraction_analysis(&snap, 5, 6, None);
        assert_eq!(overlap.already_retracted, Some(cover));

        // A disjoint range is still a counterfactual: seq 1's consequence.
        let disjoint = retraction_analysis(&snap, 1, 1, None);
        assert!(
            disjoint.already_retracted.is_none(),
            "a range the record does not cover must be classified, not refused"
        );
        assert_eq!(disjoint.affected, 1);
        assert_eq!(disjoint.lost.len(), 1);

        // The casefile path shares the same boundary: `extra` cannot make an
        // already-written range look like a live counterfactual.
        let claims = [claim_edge("C3", &[4])];
        let with_claims = retraction_analysis_with_claims(&snap, &claims, 4, 5, None);
        assert_eq!(with_claims.already_retracted, Some(cover));
        assert!(
            with_claims.lost.is_empty(),
            "no row may be reported lost for a decided range"
        );
    }

    #[test]
    fn truncation_is_counted_not_silent() {
        let mut before = build_snapshot(&Vec::new(), None, None);
        for i in 0..(MAX_ROWS + 4) {
            before.edges.push(Relation {
                source: EntityId::new("concept", &format!("c{i}")),
                predicate: RelationType::DerivedFrom,
                target: EntityId::new("concept", "base"),
                confidence: 0.5,
                provenance: vec![1],
                derivation: Some("test derivation".into()),
                temporal: TemporalValidity::permanent(),
            });
        }
        let after = build_snapshot(&Vec::new(), None, None);
        let report = analyze(&before, &after, 1, 1);
        assert_eq!(report.lost.len(), MAX_ROWS);
        assert_eq!(report.truncated, 4);
    }

    // ── claims as counterfactual premises (casefile-linked) ──

    fn claim_edge(id: &str, premises: &[u64]) -> Relation {
        Relation {
            source: EntityId(format!("claim:{id}")),
            predicate: RelationType::DerivedFrom,
            target: EntityId::new("ext:worldbank:macro", "DEU:NY.GDP.MKTP.CD"),
            confidence: 1.0,
            provenance: premises.to_vec(),
            derivation: Some(format!(
                "casefile claim {id} rests on observation seqs {premises:?}"
            )),
            temporal: TemporalValidity::permanent(),
        }
    }

    #[test]
    fn a_casefile_claim_loses_support_when_its_premise_is_retracted() {
        // The world alone has no derived edge citing seq 1 that is not an
        // assertion: this is the measured `affected=0` in
        // RETRACTION-FINDING.md. With the casefile's claim in `extra`, the
        // retraction has a conclusion to classify.
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![7]));
        let claims = [claim_edge("C3", &[1])];

        let blind = retraction_analysis(&snap, 1, 1, None);
        assert_eq!(
            blind.affected, 0,
            "no conclusion cites seq 1 without claims"
        );

        let report = retraction_analysis_with_claims(&snap, &claims, 1, 1, None);
        assert_eq!(report.affected, 1);
        assert_eq!(report.lost.len(), 1);
        let lost = &report.lost[0];
        assert_eq!(lost.source, "claim:C3");
        assert_eq!(lost.justification, vec![1]);
    }

    #[test]
    fn a_claim_the_range_does_not_cite_is_not_affected() {
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![7]));
        let claims = [claim_edge("C3", &[7])];
        let report = retraction_analysis_with_claims(&snap, &claims, 1, 1, None);
        assert_eq!(
            report.affected, 0,
            "extra premises must not inflate a report"
        );
        assert!(report.lost.is_empty());
    }

    #[test]
    fn no_claims_means_the_answer_is_byte_identical() {
        // Honesty guard: the claims path must not change the answer when
        // there is nothing to link.
        let snap = snap_with(Vec::new(), (1, "c:x", "", vec![1]), (2, "c:y", "", vec![1]));
        let plain = retraction_analysis(&snap, 1, 1, None);
        let with_empty = retraction_analysis_with_claims(&snap, &[], 1, 1, None);
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::to_value(&with_empty).unwrap()
        );
    }

    // ── owl integration: the counterfactual must entail like the real fold ──

    #[cfg(feature = "owl")]
    fn calls_ontology() -> physis_ontology::Ontology {
        let mut ontology = physis_ontology::Ontology::new("tms-owl")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        ontology
            .relations
            .get_mut("physis:calls")
            .unwrap()
            .transitive = true;
        ontology.finalize()
    }

    #[cfg(feature = "owl")]
    fn calls_obs(seq: u64, from: &str, to: &str) -> Observation {
        let mut o = obs(
            seq,
            "host",
            &format!("rel|CALLS|symbol:m1:{from}|symbol:m1:{to}"),
            "",
        );
        o.seq = seq;
        o
    }

    #[cfg(feature = "owl")]
    fn derived_calls(snap: &Snapshot) -> Option<&Relation> {
        snap.edges.iter().find(|e| {
            e.source.0 == "symbol:m1:a"
                && e.target.0 == "symbol:m1:c"
                && e.predicate == RelationType::Calls
                && e.derivation.is_some()
        })
    }

    #[cfg(feature = "owl")]
    #[test]
    fn owl_entailments_fire_in_the_counterfactual_and_classify_lost() {
        // A bare refold (whatif) would drop the ontology and report every
        // derived edge as lost for the wrong reason. Here the counterfactual
        // DOES entail — and the chain loses its derived edge because its only
        // witness path is genuinely gone.
        let ontology = calls_ontology();
        let snap = crate::engine::build_snapshot_with_ontology(
            &[calls_obs(1, "a", "b"), calls_obs(2, "b", "c")],
            None,
            None,
            Some(&ontology),
        );
        assert!(
            derived_calls(&snap).is_some(),
            "the entailment fires before retraction"
        );
        let report = retraction_analysis(&snap, 1, 1, Some(&ontology));
        assert_eq!(report.affected, 1);
        assert_eq!(report.lost.len(), 1);
        assert_eq!(report.lost[0].justification, vec![1, 2]);
        assert_eq!(
            report.lost[0].derivation.as_deref(),
            Some("transitive closure of CALLS")
        );
    }

    #[cfg(feature = "owl")]
    #[test]
    fn owl_alternative_witness_path_weakens_but_keeps_the_claim_alive() {
        // Diamond: a→b→c and a→d→c. Retracting path 1's observations leaves
        // path 2, so the derived edge survives with a different (smaller)
        // justification — weakened, not lost. This is the "which conclusions
        // remain justified" answer the durable TMS exists to give.
        let ontology = calls_ontology();
        let snap = crate::engine::build_snapshot_with_ontology(
            &[
                calls_obs(1, "a", "b"),
                calls_obs(2, "b", "c"),
                calls_obs(3, "a", "d"),
                calls_obs(4, "d", "c"),
            ],
            None,
            None,
            Some(&ontology),
        );
        let before = derived_calls(&snap).expect("both paths witness the entailment");
        assert_eq!(before.provenance, vec![1, 2, 3, 4]);
        let report = retraction_analysis(&snap, 1, 2, Some(&ontology));
        assert_eq!(report.affected, 1);
        assert!(report.lost.is_empty(), "path 2 still justifies the claim");
        assert_eq!(report.weakened.len(), 1);
        let weakened = &report.weakened[0];
        assert_eq!(weakened.justification_before, vec![1, 2, 3, 4]);
        assert_eq!(weakened.justification_after, vec![3, 4]);
        // Confidence is weakest-link × derivation-decay, not premise-count:
        // both paths' parents are asserted (1.0), so the confidence is equal
        // even though the justification shrank. The fields are still
        // recorded — a mixed-confidence graph WOULD move them.
    }
}
