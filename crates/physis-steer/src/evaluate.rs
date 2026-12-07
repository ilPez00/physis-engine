//! Deterministic candidate evaluation.
//!
//! The pipeline (design doc §5): enumerate bounded branch variations, fold
//! each, check every constraint with a receipt, score the fixed objective
//! catalog with **labelled proxies**, rank only the constraint-satisfying
//! candidates, and report everything — including the failures.
//!
//! Honesty rules honored here:
//! - scores are proxies with named formulas, never "semantic" judgements;
//! - failed candidates are reported, not dropped;
//! - truncation of the candidate list is counted;
//! - unresolved assumptions (lost pins, failed constraints, hypothetical
//!   rows the human must own) are a first-class section of the report.

use crate::branch::build_branch;
use crate::intent::{BudgetKind, Constraint, ObjectiveDimension, SteeringIntent};
use physis_kernel::invariant::evaluate_invariants;
use physis_query::Snapshot;
use serde::Serialize;

/// Bound on enumerated candidates, mirroring `tms::MAX_ROWS` discipline:
/// a report that names its truncation instead of an unbounded walk.
pub const MAX_CANDIDATES: usize = 32;

/// Token-cost proxy: entities + edges × 12, the same order of magnitude the
/// compile stack's heuristic uses. Labelled `proxy` in the report.
const TOKEN_PROXY_PER_ITEM: u64 = 12;

/// One evaluated branch variant.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    /// Human-readable name of the variation ("canonical", "suppress seq 3",
    /// "hypothesize row 1").
    pub name: String,
    /// The branch spec hash (content address) — cache/invalidation key.
    pub spec_hash: u64,
    /// Revision-pinned scenario identity: canonical revision + ontology hash +
    /// `spec_hash`. Two replays on one base share it; the same spec on a
    /// different base does not. Use it as the receipt/cache key, not `spec_hash`
    /// alone.
    pub scenario_id: u64,
    /// Every constraint with its verdict and the receipt that decided it.
    pub constraints: Vec<ConstraintVerdict>,
    /// Objective scores, 0.0..=1.0, each labelled proxy.
    pub scores: Vec<ObjectiveScore>,
    /// Weighted rank among candidates that satisfy every constraint.
    /// `None` for candidates that fail a constraint (they are still reported).
    pub rank: Option<usize>,
    /// What this candidate changes relative to canonical.
    pub diff: DiffSummary,
    /// Assumptions nothing in this evaluation verified.
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConstraintVerdict {
    pub constraint: String,
    pub passed: bool,
    /// The observation/edge/diff that decided the verdict.
    pub receipt: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObjectiveScore {
    pub dimension: &'static str,
    /// 0.0..=1.0.
    pub score: f32,
    /// How it was computed — always a named proxy formula.
    pub proxy: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffSummary {
    pub entities_added: usize,
    pub entities_removed: usize,
    pub edges_added: usize,
    pub edges_removed: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteerReport {
    pub focus: String,
    pub base_revision: Option<String>,
    /// Effective time every branch on this base stamps its synthetic rows with
    /// (the canonical latest `at`, epoch for an empty world). Wall clock never
    /// enters a replay.
    pub effective_at: chrono::DateTime<chrono::Utc>,
    /// Candidates in enumeration order; `rank` marks the constraint-satisfying
    /// ranking. `candidates_truncated` is true when enumeration hit
    /// [`MAX_CANDIDATES`].
    pub candidates: Vec<Candidate>,
    pub candidates_truncated: bool,
    /// Pins whose evidence no longer supports their subject on ANY
    /// evaluated branch — assumptions the human must resolve.
    pub lost_pins: Vec<String>,
    /// Seq-identity warnings: suppressed seqs that match more than one
    /// distinct subject in this world, so the retraction set is ambiguous.
    /// Empty in a clean world.
    pub seq_ambiguities: Vec<String>,
    /// The full intent as received (echoed so a report is replayable).
    pub intent: SteeringIntent,
}

/// Evaluate `intent` against the canonical `snap`.
///
/// `ontology` must be the ontology the canonical snapshot was folded under
/// (same rule as `build_branch`).
pub fn evaluate(
    intent: &SteeringIntent,
    snap: &Snapshot,
    ontology: Option<&physis_ontology::Ontology>,
) -> SteerReport {
    // Enumeration: canonical baseline, then one variation per suppressed
    // seq, then one per hypothesis row, then the full spec. Bounded.
    let mut specs: Vec<(String, crate::intent::BranchSpec)> = vec![(
        "canonical".to_string(),
        crate::intent::BranchSpec::default(),
    )];
    for seq in &intent.branch.suppress {
        specs.push((
            format!("suppress seq {seq}"),
            crate::intent::BranchSpec {
                suppress: vec![*seq],
                hypothesize: vec![],
            },
        ));
    }
    for (i, h) in intent.branch.hypothesize.iter().enumerate() {
        specs.push((
            format!("hypothesize row {} ({})", i + 1, h.subject),
            crate::intent::BranchSpec {
                suppress: vec![],
                hypothesize: vec![h.clone()],
            },
        ));
    }
    if !intent.branch.suppress.is_empty() || !intent.branch.hypothesize.is_empty() {
        // Only when it is a *different* premise. With one suppression and no
        // hypothesis the full branch IS that suppression, and `scenario_id` is
        // content-addressed, so enumerating both produced two rows with one id
        // — which reads as a duplicate, not as a comparison.
        let single = intent.branch.suppress.len() == 1 && intent.branch.hypothesize.is_empty()
            || intent.branch.suppress.is_empty() && intent.branch.hypothesize.len() == 1;
        if !single {
            specs.push(("full branch".to_string(), intent.branch.clone()));
        }
    }
    let candidates_truncated = specs.len() > MAX_CANDIDATES;
    specs.truncate(MAX_CANDIDATES);

    let weights: Vec<(ObjectiveDimension, f32)> = intent
        .objectives
        .iter()
        .map(|o| (o.dimension, o.weight.clamp(0.0, 1.0)))
        .collect();

    let mut candidates: Vec<Candidate> = Vec::new();
    let mut lost_pins: Vec<String> = Vec::new();
    // Seq-identity honesty: in a world with same-seq/different-subject
    // collisions (see docs/plans/2026-11-17-seq-identity-defect.md), a
    // suppressed seq is an ambiguous set. Named, never silently absorbed.
    let mut seq_ambiguities: Vec<String> = Vec::new();
    for seq in &intent.branch.suppress {
        let subjects: std::collections::BTreeSet<&str> = snap
            .observations
            .iter()
            .filter(|o| o.seq == *seq)
            .map(|o| o.subject.as_str())
            .collect();
        if subjects.len() > 1 {
            seq_ambiguities.push(format!(
                "suppress seq {} is ambiguous in this world: it matches {} distinct subjects ({}) — the branch retracts all of them",
                seq,
                subjects.len(),
                subjects
                    .iter()
                    .copied()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    for (name, spec) in &specs {
        let branch = build_branch(snap, spec, ontology);
        let hash = spec.spec_hash();

        // Pins: evidence must still exist AND still support the subject.
        let mut pin_verdicts = Vec::new();
        for pin in &intent.pins {
            let holds = branch
                .snapshot
                .observations
                .iter()
                .any(|o| o.seq == pin.evidence && o.subject == pin.subject);
            pin_verdicts.push((pin, holds));
            if !holds && !lost_pins.iter().any(|l| l.contains(&pin.subject)) {
                lost_pins.push(format!(
                    "pin on {} cites seq {} which no longer supports it on branch `{}`",
                    pin.subject, pin.evidence, name
                ));
            }
        }

        // Constraints, each with its receipt.
        let mut constraints: Vec<ConstraintVerdict> = Vec::new();
        for pin in &intent.pins {
            let (_, holds) = pin_verdicts
                .iter()
                .find(|(p, _)| p.subject == pin.subject && p.evidence == pin.evidence)
                .unwrap();
            constraints.push(ConstraintVerdict {
                constraint: format!("pin {} <- seq {}", pin.subject, pin.evidence),
                passed: *holds,
                receipt: if *holds {
                    format!(
                        "observation {} still present with subject {}",
                        pin.evidence, pin.subject
                    )
                } else {
                    "observation absent or subject changed on this branch".to_string()
                },
            });
        }
        for c in &intent.constraints {
            match c {
                Constraint::InvariantsHold => {
                    // Kernel suite over the branch's log view: monotonicity
                    // across the synthetic rows included.
                    // Same predicate the runtime/MCP invariant gate uses
                    // (`<=`: re-observations may repeat a seq; the log must
                    // never go backwards).
                    let monotonic = branch
                        .snapshot
                        .observations
                        .windows(2)
                        .all(|w| w[0].seq <= w[1].seq);
                    let seq_identity = physis_kernel::seq_collisions(
                        branch
                            .snapshot
                            .observations
                            .iter()
                            .map(|o| (o.seq, o.subject.clone())),
                    );
                    let reports = evaluate_invariants(
                        monotonic,
                        &format!(
                            "branch `{name}`: {} observations, seqs monotonic: {monotonic}",
                            branch.snapshot.observations.len()
                        ),
                        None,
                        seq_identity.as_ref(),
                    );
                    let all_pass = reports.iter().all(|r| r.status != "FAIL");
                    constraints.push(ConstraintVerdict {
                        constraint: "invariants hold".to_string(),
                        passed: all_pass,
                        receipt: reports
                            .iter()
                            .map(|r| format!("{}: {}", r.id, r.status))
                            .collect::<Vec<_>>()
                            .join("; "),
                    });
                }
                Constraint::EdgeRequired { from, pred, to } => {
                    let found = find_edge(&branch.snapshot, from, pred, to);
                    constraints.push(ConstraintVerdict {
                        constraint: format!("edge required {from} -{pred}-> {to}"),
                        passed: found,
                        receipt: if found {
                            "edge present on branch".to_string()
                        } else {
                            "edge absent on branch (typed absence — see diff)".to_string()
                        },
                    });
                }
                Constraint::EdgeAbsent { from, pred, to } => {
                    let found = find_edge(&branch.snapshot, from, pred, to);
                    constraints.push(ConstraintVerdict {
                        constraint: format!("edge absent {from} -{pred}-> {to}"),
                        passed: !found,
                        receipt: if found {
                            "edge present on branch — constraint violated".to_string()
                        } else {
                            "no such edge on branch".to_string()
                        },
                    });
                }
                Constraint::Budget { kind, cap } => {
                    let cost = cost_proxy(&branch.snapshot);
                    let (value, unit) = match kind {
                        BudgetKind::Tokens => (cost, "tok-proxy"),
                        BudgetKind::Hops => (0, "hops (not enumerated in v1)"),
                    };
                    constraints.push(ConstraintVerdict {
                        constraint: format!("budget {kind:?} <= {cap}"),
                        passed: value <= *cap,
                        receipt: format!(
                            "{value} {unit} (proxy: entities+edges × {TOKEN_PROXY_PER_ITEM})"
                        ),
                    });
                }
            }
        }
        // A candidate that fails any constraint is reported with its failing
        // receipt and never ranked (`rank` stays None below).

        // Objective scores — every one a labelled proxy.
        let canonical_edges = snap.edges.len() as f32;
        let mut scores = Vec::new();
        for (dim, _) in &weights {
            let (score, proxy) = match dim {
                ObjectiveDimension::Evidence => {
                    let held = pin_verdicts.iter().filter(|(_, h)| *h).count();
                    let total = pin_verdicts.len().max(1) as f32;
                    (held as f32 / total, "pins held / pins total".to_string())
                }
                ObjectiveDimension::Risk => {
                    let removed = branch.diff.edges_removed.len() as f32;
                    let denom = canonical_edges.max(1.0);
                    (
                        1.0 - (removed / denom).min(1.0),
                        "1 - edges_removed/canonical_edges".to_string(),
                    )
                }
                ObjectiveDimension::Coverage => {
                    let count = branch.snapshot.entities.len() as f32;
                    let denom = snap.entities.len().max(1) as f32;
                    (
                        (count / denom).min(1.0),
                        "branch_entities/canonical_entities".to_string(),
                    )
                }
                ObjectiveDimension::Cost => {
                    let cost = cost_proxy(&branch.snapshot) as f32;
                    let denom = (cost_proxy(snap).max(1)) as f32;
                    (
                        1.0 - ((cost - denom) / denom.max(1.0)).clamp(0.0, 1.0),
                        "1 - overflow of canonical cost proxy".to_string(),
                    )
                }
                ObjectiveDimension::Recency => {
                    let max_seq = branch
                        .snapshot
                        .observations
                        .iter()
                        .map(|o| o.seq)
                        .max()
                        .unwrap_or(0) as f32;
                    let canon = snap.observations.iter().map(|o| o.seq).max().unwrap_or(0) as f32;
                    (
                        if canon > 0.0 {
                            (max_seq / canon).min(1.0)
                        } else {
                            0.0
                        },
                        "max_seq/canonical_max_seq".to_string(),
                    )
                }
            };
            scores.push(ObjectiveScore {
                dimension: dim_name(*dim),
                score,
                proxy,
            });
        }

        // Unresolved assumptions.
        let mut unresolved = Vec::new();
        for d in branch.diagnostics.iter().take(4) {
            unresolved.push(format!("fold refused a claim: {d}"));
        }
        if branch.diagnostics.len() > 4 {
            unresolved.push(format!(
                "…and {} more fold diagnostics (counted truncation)",
                branch.diagnostics.len() - 4
            ));
        }
        if !spec.hypothesize.is_empty() {
            unresolved.push(format!(
                "{} hypothetical row(s) with source steer:hypothesis — synthetic, never canonical",
                spec.hypothesize.len()
            ));
        }
        if !branch.diff.edges_removed.is_empty() {
            unresolved.push(format!(
                "{} edge(s) lose support on this branch; `physis tms` classifies them precisely",
                branch.diff.edges_removed.len()
            ));
        }

        candidates.push(Candidate {
            name: name.clone(),
            spec_hash: hash,
            scenario_id: branch.scenario_id,
            constraints,
            scores,
            rank: None,
            diff: DiffSummary {
                entities_added: branch.diff.entities_added.len(),
                entities_removed: branch.diff.entities_removed.len(),
                edges_added: branch.diff.edges_added.len(),
                edges_removed: branch.diff.edges_removed.len(),
            },
            unresolved,
        });
    }

    // Rank only the fully-satisfying candidates by the weighted sum.
    let mut ranked: Vec<(usize, f32)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.constraints.iter().all(|v| v.passed))
        .map(|(i, c)| {
            let mut total = 0.0f32;
            for (dim, weight) in &weights {
                if let Some(s) = c.scores.iter().find(|s| s.dimension == dim_name(*dim)) {
                    total += s.score * weight;
                }
            }
            (i, total)
        })
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (rank, (i, _)) in ranked.iter().enumerate() {
        candidates[*i].rank = Some(rank + 1);
    }

    SteerReport {
        focus: intent.focus.clone(),
        base_revision: snap.revision.clone(),
        effective_at: snap
            .observations
            .iter()
            .map(|o| o.at)
            .max()
            .unwrap_or_else(|| {
                chrono::DateTime::from_timestamp(0, 0).expect("unix epoch is valid")
            }),
        candidates,
        candidates_truncated,
        lost_pins,
        seq_ambiguities,
        intent: intent.clone(),
    }
}

fn find_edge(snap: &Snapshot, from: &str, pred: &str, to: &str) -> bool {
    snap.edges.iter().any(|e| {
        e.source.0 == from && e.target.0 == to && e.predicate.as_str().eq_ignore_ascii_case(pred)
    })
}

fn cost_proxy(snap: &Snapshot) -> u64 {
    (snap.entities.len() as u64 + snap.edges.len() as u64) * TOKEN_PROXY_PER_ITEM
}

fn dim_name(d: ObjectiveDimension) -> &'static str {
    match d {
        ObjectiveDimension::Evidence => "evidence",
        ObjectiveDimension::Risk => "risk",
        ObjectiveDimension::Coverage => "coverage",
        ObjectiveDimension::Cost => "cost",
        ObjectiveDimension::Recency => "recency",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::{Hypothetical, Objective, Pin};
    use physis_kernel::{Observation, ObservationSource};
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

    fn base_intent() -> SteeringIntent {
        SteeringIntent {
            focus: "asset:depot".into(),
            pins: vec![],
            constraints: vec![],
            objectives: vec![],
            branch: Default::default(),
        }
    }

    #[test]
    fn canonical_candidate_satisfies_and_ranks_first() {
        let report = evaluate(&base_intent(), &canonical(), None);
        assert_eq!(report.candidates.len(), 1);
        let c = &report.candidates[0];
        assert_eq!(c.name, "canonical");
        assert_eq!(c.rank, Some(1));
        assert!(c.diff.edges_removed == 0 && c.diff.edges_added == 0);
    }

    #[test]
    fn edge_absent_constraint_catches_a_fabricated_cause() {
        // The cross-domain demo acceptance test, as a per-candidate check.
        let mut intent = base_intent();
        intent.constraints = vec![Constraint::EdgeAbsent {
            from: "geo:usgs:quakes:x".into(),
            pred: "CAUSES".into(),
            to: "asset:depot".into(),
        }];
        let report = evaluate(&intent, &canonical(), None);
        let c = &report.candidates[0];
        assert!(
            c.constraints[0].passed,
            "no CAUSES edge exists — constraint must pass"
        );
        assert_eq!(c.rank, Some(1));
    }

    #[test]
    fn edge_required_constraint_fails_with_receipt_and_no_rank() {
        let mut intent = base_intent();
        intent.constraints = vec![Constraint::EdgeRequired {
            from: "package:app".into(),
            pred: "DEPENDS_ON".into(),
            to: "dep:whatever".into(),
        }];
        let report = evaluate(&intent, &canonical(), None);
        let c = &report.candidates[0];
        assert!(!c.constraints[0].passed);
        assert!(c.constraints[0].receipt.contains("typed absence"));
        assert_eq!(
            c.rank, None,
            "a failing candidate is reported but never ranked"
        );
    }

    #[test]
    fn scenario_identity_reaches_the_report_and_is_replay_stable() {
        let mut intent = base_intent();
        intent.branch.suppress = vec![2];
        intent.branch.hypothesize = vec![Hypothetical {
            subject: "rel|DEPENDS_ON|package:app|dep:tokio".into(),
            body: "hypothetical".into(),
        }];
        let snap = canonical();
        let a = evaluate(&intent, &snap, None);
        let b = evaluate(&intent, &snap, None);

        assert_eq!(a.effective_at, b.effective_at);
        assert_eq!(
            a.candidates
                .iter()
                .map(|c| c.scenario_id)
                .collect::<Vec<_>>(),
            b.candidates
                .iter()
                .map(|c| c.scenario_id)
                .collect::<Vec<_>>(),
            "a replay must produce identical scenario ids"
        );
        // Different specs on one base are different scenarios.
        let mut ids: Vec<u64> = a.candidates.iter().map(|c| c.scenario_id).collect();
        let distinct = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), distinct, "two candidates collapsed onto one id");

        // The same spec on a different base revision is a different scenario.
        let mut other = canonical();
        other.revision = Some("rev-other".into());
        let c = evaluate(&intent, &other, None);
        assert_ne!(
            a.candidates[0].scenario_id, c.candidates[0].scenario_id,
            "scenario identity must be pinned to the canonical revision"
        );
    }

    #[test]
    fn suppress_candidate_reports_lost_support_and_pin_loss() {
        let mut intent = base_intent();
        intent.pins = vec![Pin {
            subject: "package:app".into(),
            evidence: 2,
        }];
        intent.branch.suppress = vec![2];
        intent.objectives = vec![Objective {
            dimension: ObjectiveDimension::Risk,
            weight: 1.0,
        }];
        let report = evaluate(&intent, &canonical(), None);
        assert_eq!(
            report.candidates.len(),
            2,
            "canonical + suppress: the full branch IS this suppression, so it is \
             not enumerated as a second row with the same content-addressed id"
        );
        let sup = report
            .candidates
            .iter()
            .find(|c| c.name == "suppress seq 2")
            .unwrap();
        assert_eq!(sup.diff.edges_removed, 1);
        assert!(!sup.constraints.is_empty() && !sup.constraints[0].passed);
        assert_eq!(sup.rank, None);
        assert!(
            !report.lost_pins.is_empty(),
            "the pinned seq no longer supports its subject"
        );
        assert!(sup.unresolved.iter().any(|u| u.contains("lose support")));
    }

    #[test]
    fn hypothesis_rows_are_flagged_as_unresolved_and_monotonic_invariants_hold() {
        let mut intent = base_intent();
        intent.constraints = vec![Constraint::InvariantsHold];
        intent.branch.hypothesize = vec![Hypothetical {
            subject: "rel|DEPENDS_ON|package:app|dep:tokio".into(),
            body: String::new(),
        }];
        let report = evaluate(&intent, &canonical(), None);
        let hyp = report
            .candidates
            .iter()
            .find(|c| c.name.starts_with("hypothesize"))
            .unwrap();
        let inv = hyp
            .constraints
            .iter()
            .find(|c| c.constraint == "invariants hold")
            .unwrap();
        assert!(
            inv.passed,
            "monotonic synthetic seqs keep the kernel suite green: {}",
            inv.receipt
        );
        assert!(hyp
            .unresolved
            .iter()
            .any(|u| u.contains("steer:hypothesis")));
    }

    #[test]
    fn budget_constraint_uses_the_labelled_proxy() {
        let mut intent = base_intent();
        intent.constraints = vec![Constraint::Budget {
            kind: BudgetKind::Tokens,
            cap: 1,
        }];
        let report = evaluate(&intent, &canonical(), None);
        let c = &report.candidates[0];
        assert!(
            !c.constraints[0].passed,
            "a 2-entity world costs > 1 proxy token"
        );
        assert!(c.constraints[0].receipt.contains("proxy"));
    }

    #[test]
    fn ranking_prefers_the_candidate_that_loses_less_support() {
        let mut intent = base_intent();
        intent.branch.suppress = vec![1, 2];
        intent.objectives = vec![Objective {
            dimension: ObjectiveDimension::Risk,
            weight: 1.0,
        }];
        let report = evaluate(&intent, &canonical(), None);
        let best = report
            .candidates
            .iter()
            .find(|c| c.rank == Some(1))
            .expect("at least one satisfying candidate");
        assert_eq!(
            best.name, "canonical",
            "losing nothing ranks above losing anything"
        );
    }

    #[test]
    fn the_full_branch_is_enumerated_only_when_it_differs() {
        // One suppression + one hypothesis is a premise none of the single
        // variations expresses, so the composed branch must appear.
        let mut intent = base_intent();
        intent.branch.suppress = vec![2];
        intent.branch.hypothesize = vec![crate::intent::Hypothetical {
            subject: "rel|DEPENDS_ON|package:app|dep:tokio".into(),
            body: "hypothetical".into(),
        }];
        let report = evaluate(&intent, &canonical(), None);
        let names: Vec<&str> = report.candidates.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"full branch"), "{names:?}");
        let ids: std::collections::BTreeSet<u64> =
            report.candidates.iter().map(|c| c.scenario_id).collect();
        assert_eq!(
            ids.len(),
            report.candidates.len(),
            "every enumerated candidate is a distinct premise: {names:?}"
        );
    }

    #[test]
    fn candidate_enumeration_is_bounded_and_reports_truncation() {
        let mut intent = base_intent();
        // MAX_CANDIDATES is 32; 100 suppressions must truncate, not walk.
        intent.branch.suppress = (1..=100).collect();
        let report = evaluate(&intent, &canonical(), None);
        assert!(report.candidates_truncated);
        assert_eq!(report.candidates.len(), MAX_CANDIDATES);
    }

    #[test]
    fn suppress_of_a_colliding_seq_is_reported_as_ambiguous() {
        // A world where one seq names two different subjects (the
        // seq-identity defect). Suppressing that seq retracts both claims —
        // the report must say so, not silently absorb the ambiguity.
        let snap = build_snapshot(
            &[
                obs(1, "host", "file:a.rs", ""),
                obs(2, "host", "file:b.rs", ""),
                obs(2, "host", "file:c.rs", ""),
            ],
            None,
            None,
        );
        let mut intent = base_intent();
        intent.branch.suppress = vec![2];
        let report = evaluate(&intent, &snap, None);
        assert_eq!(
            report.seq_ambiguities.len(),
            1,
            "{:?}",
            report.seq_ambiguities
        );
        assert!(report.seq_ambiguities[0].contains("2 distinct subjects"));
        // A clean seq suppresses without a note.
        let mut intent = base_intent();
        intent.branch.suppress = vec![1];
        let report = evaluate(&intent, &snap, None);
        assert!(report.seq_ambiguities.is_empty());
    }
}
