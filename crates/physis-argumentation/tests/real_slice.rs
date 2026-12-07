//! S1d follow-up C: the world consumer over a **real** bounded slice.
//!
//! Every other fixture in this crate is hand-written, which is right for stating
//! a world shape but says nothing about whether the consumer meets the world
//! this repo actually holds. This test takes its input from two committed
//! artifacts and from the real producer:
//!
//! - `experiments/2026-1118-veneto-machinery-export-intel/casefiles/…json` — 23
//!   claims from the Veneto HS 8481 casefile;
//! - `…/world-fixture/observations.jsonl` — the 51 observations that casefile
//!   ingested (39 WorldBank macro rows, 12 Eurostat Comext rows);
//! - `physis_query::claims::claims_as_edges` — the same function `physis.tms`
//!   calls, which links a claim to an observation **only** when geography,
//!   period, indicator and value all agree.
//!
//! 51 observations against 23 claims is a legal slice under the 256-relation
//! ceiling, so the theory is built from real relations with their real count;
//! the ceiling is then exercised on that same list, at its real length, rather
//! than on padding invented for the test.
//!
//! What is real and what is modelled, stated up front:
//!
//! - the accepted claim, its supporter and its premise seq are real (they come
//!   out of the producer, and the same triple is in the committed retraction
//!   receipt);
//! - the retraction is real: `receipts/worldlab-trade-retraction-walk-…json`
//!   records observation seq 47 withdrawn and `claim:C9` LOST with
//!   justification `[47]`. The test drops exactly the edge that receipt names
//!   and checks the consumer agrees, including that it did not silently keep a
//!   different support;
//! - the *disagreeing value* leg is MODELLED: the corpus holds no observation
//!   that contradicts a claim (measured: the 51-row fixture has no duplicate
//!   subject+period with two values, and the store holds no `evidence`
//!   observation with contradicting polarity). So the test writes one claim
//!   whose text and identifiers are the real C9 and whose value is the real
//!   2023 Comext value, and asserts the producer refuses the link. It is a
//!   contradiction the world could record, not one it does record.
//!
//! No snapshot handle is retained, no store is opened and no model call is
//! possible: the slice is built in memory from files, and the consumer crate has
//! no model handle.

use std::path::{Path, PathBuf};

use physis_argumentation::{
    theory_from_relations, theory_from_relations_bounded, ConclusionStatus, GroundingRefusal,
    DEFAULT_MAX_RELATIONS,
};
use physis_kernel::{Observation, Relation};
use physis_query::claims::claims_as_edges;
use physis_query::engine::build_snapshot;

const CASEFILE: &str =
    "experiments/2026-1118-veneto-machinery-export-intel/casefiles/2026-11-18-veneto-hs8481-valves-opportunity.json";
const OBSERVATIONS: &str =
    "experiments/2026-1118-veneto-machinery-export-intel/world-fixture/observations.jsonl";
const RETRACTION_RECEIPT: &str =
    "experiments/2026-1118-veneto-machinery-export-intel/receipts/worldlab-trade-retraction-walk-2026-11-19.json";

/// The claim and the premise seq the committed retraction receipt names.
const CLAIM: &str = "claim:C9";
const OBSERVATION_SUBJECT: &str = "ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS";
const PREMISE_SEQ: u64 = 47;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the crate directory has a repository root above it")
}

fn read(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the committed artifact {}: {e}", path.display()))
}

/// The real slice: the casefile's claims linked against its own world fixture by
/// the real producer. Returns the relations and the producer's report counts.
fn real_slice() -> (Vec<Relation>, usize, usize, Vec<(String, String)>) {
    let observations: Vec<Observation> = read(OBSERVATIONS)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("every fixture row is an observation"))
        .collect();
    assert_eq!(
        observations.len(),
        51,
        "the committed world fixture is 51 observations; a different number means the artifact moved"
    );

    let snapshot = build_snapshot(&observations, None, None);
    let report = claims_as_edges(&read(CASEFILE), &snapshot)
        .expect("the committed casefile parses and links against its own fixture");
    (
        report.edges,
        report.claims_seen,
        report.claims_linked,
        report.skipped,
    )
}

fn retraction_receipt() -> serde_json::Value {
    serde_json::from_str(&read(RETRACTION_RECEIPT)).expect("the committed receipt is JSON")
}

#[test]
fn the_real_slice_accepts_the_claim_the_receipt_names() {
    let (relations, seen, linked, skipped) = real_slice();
    assert_eq!(seen, 23, "the casefile holds 23 claims");
    assert_eq!(linked, 20, "20 of them link to exactly one observation");
    assert_eq!(
        relations.len(),
        20,
        "one DERIVED_FROM edge per linked claim, no edge per skipped claim"
    );
    assert_eq!(
        skipped
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["C21", "C22", "C23"],
        "the three derived metrics over 2022-2025 are skipped by name, in file order"
    );

    let grounded = theory_from_relations(&relations).expect("20 relations is under the ceiling");
    let (examined, grounded_count, duplicates) = grounded.counts();
    assert_eq!(
        (examined, grounded_count, duplicates),
        (20, 20, 0),
        "every real claim edge is deliberable; a duplicate here would mean the producer emitted one twice"
    );
    assert!(
        grounded.skipped().is_empty(),
        "no verb in this slice falls outside the grounding policy: {:?}",
        grounded.skipped()
    );

    let answer = grounded.argue(CLAIM).expect("evaluate succeeds");
    assert_eq!(
        answer.status,
        ConclusionStatus::Accepted,
        "an observed claim with a premise is accepted"
    );
    assert_eq!(answer.supporters.len(), 1, "exactly one edge grounds it");
    let supporter = &answer.supporters[0];
    assert_eq!(supporter.predicate, "DERIVED_FROM");
    assert_eq!(supporter.target, OBSERVATION_SUBJECT);
    assert!(
        supporter.derivation.is_some(),
        "the producer records why the edge exists"
    );

    // The premise seq is read off the world edge itself, which is where the
    // justification lives; asserting it here proves the answer above is not a
    // lookup by name but a conclusion drawn from that observation.
    let edge = relations
        .iter()
        .find(|r| r.source.0 == CLAIM)
        .expect("the claim has an edge in the real slice");
    assert_eq!(edge.target.0, OBSERVATION_SUBJECT);
    assert_eq!(
        edge.provenance,
        vec![PREMISE_SEQ],
        "the premise is the observation seq, never a synthesised number"
    );
    let provenance = &grounded.argue(CLAIM).expect("evaluate").supporters;
    assert_eq!(
        provenance.len(),
        1,
        "the consumer reports the one grounding edge, not its whole neighbourhood"
    );
}

#[test]
fn the_receipt_and_the_consumer_agree_on_what_the_retraction_lost() {
    let receipt = retraction_receipt();
    let lost = receipt["lost"]
        .as_array()
        .expect("the receipt records a lost list");
    assert_eq!(lost.len(), 1, "the receipt records exactly one lost edge");
    let lost_edge = &lost[0];
    assert_eq!(lost_edge["source"].as_str(), Some(CLAIM));
    assert_eq!(lost_edge["target"].as_str(), Some(OBSERVATION_SUBJECT));
    assert_eq!(
        lost_edge["justification"],
        serde_json::json!([PREMISE_SEQ]),
        "the receipt names the withdrawn observation seq"
    );
    assert_eq!(lost_edge["predicate"].as_str(), Some("DERIVED_FROM"));

    // The slice the consumer sees after the recorded retraction: the same real
    // relations minus the one edge the receipt says is lost.
    let (relations, _, _, _) = real_slice();
    let before = theory_from_relations(&relations).expect("bounded slice");
    assert_eq!(
        before.argue(CLAIM).expect("evaluate").status,
        ConclusionStatus::Accepted,
        "control: the claim is accepted while its premise is still in the world"
    );

    let after_relations: Vec<Relation> = relations
        .into_iter()
        .filter(|r| !(r.source.0 == CLAIM && r.provenance.contains(&PREMISE_SEQ)))
        .collect();
    assert_eq!(
        after_relations.len(),
        19,
        "exactly one relation is withdrawn, not the claim's whole neighbourhood"
    );

    let after = theory_from_relations(&after_relations).expect("19 relations is bounded");
    let answer = after.argue(CLAIM).expect("evaluate succeeds");
    assert_eq!(
        answer.status,
        ConclusionStatus::NotDerived,
        "with its only supporting observation retracted the claim is no longer derived"
    );
    assert!(
        answer.supporters.is_empty(),
        "and no substitute support is invented for it"
    );
    assert!(
        after.entity_formula(CLAIM).is_none(),
        "the theory does not mention the claim at all once its edge is gone"
    );

    // The rest of the real slice is untouched: retracting one premise must not
    // cost the other 19 claims their support.
    let survivors = after.status_in(&after.evaluate().expect("evaluate"), "claim:C1");
    assert_eq!(
        survivors,
        ConclusionStatus::Accepted,
        "claim:C1 rests on a different observation and survives the retraction"
    );
}

#[test]
fn the_default_ceiling_is_in_the_real_path() {
    let (relations, _, _, _) = real_slice();
    assert_eq!(relations.len(), 20);

    // The real slice is legal under the default bound, with the real numbers.
    assert!(
        relations.len() <= DEFAULT_MAX_RELATIONS,
        "the committed slice must fit the ceiling it is admitted through"
    );
    assert!(theory_from_relations(&relations).is_ok());

    // The same list, at its real length, refuses one relation lower and states
    // both numbers. No padding is added to reach this branch.
    match theory_from_relations_bounded(&relations, 19) {
        Err(GroundingRefusal::TooManyRelations {
            relations: seen,
            max,
            ..
        }) => assert_eq!((seen, max), (20, 19)),
        other => panic!("expected TooManyRelations(20, 19), got {other:?}"),
    }
    assert!(
        theory_from_relations_bounded(&relations, 20).is_ok(),
        "the bound is inclusive: exactly `max` relations are admitted"
    );
}

/// MODELLED leg — see the module docs. The real producer agrees that a claim
/// whose dims match but whose reported value disagrees is a skip with a reason,
/// never a link; that is what keeps a false theory from being built out of it.
#[test]
fn a_real_claim_with_a_disagreeing_value_is_never_linked() {
    let mut casefile: serde_json::Value =
        serde_json::from_str(&read(CASEFILE)).expect("casefile is JSON");
    let claims = casefile["claims"]
        .as_array_mut()
        .expect("the casefile has a claims array");
    let c9 = claims
        .iter_mut()
        .find(|c| c["id"].as_str() == Some("C9"))
        .expect("the casefile holds C9");
    // 2023's real Comext value for the same reporter/partner/product, written
    // where C9's 2022 value belongs.
    c9["value"] = serde_json::json!(862_698_925.0);

    let observations: Vec<Observation> = read(OBSERVATIONS)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("observation"))
        .collect();
    let snapshot = build_snapshot(&observations, None, None);
    let report = claims_as_edges(&casefile.to_string(), &snapshot).expect("parses");

    assert_eq!(report.claims_linked, 19, "C9 no longer links");
    let (_, why) = report
        .skipped
        .iter()
        .find(|(id, _)| id == "C9")
        .expect("C9 is reported as skipped rather than silently linked");
    assert!(
        why.contains("matches the dims"),
        "the skip is the contradiction branch, not a missing row: {why}"
    );
    assert!(
        why.contains("859322210"),
        "the reason states the value the world reports: {why}"
    );
    // Measurement line, read from the producer's own output (run with
    // `--nocapture`): the receipt quotes this string.
    eprintln!("MEASURED C9 skip reason: {why}");
    assert!(
        !report.edges.iter().any(|e| e.source.0 == CLAIM),
        "no edge is emitted for a contradicted claim"
    );

    // And the consumer over that smaller slice never asserts the claim.
    let grounded = theory_from_relations(&report.edges).expect("19 relations");
    assert_eq!(
        grounded.argue(CLAIM).expect("evaluate").status,
        ConclusionStatus::NotDerived
    );
}

#[test]
fn the_slice_is_deterministic_across_runs() {
    let (first, _, _, _) = real_slice();
    let (second, _, _, _) = real_slice();
    let a = theory_from_relations(&first).expect("bounded");
    let b = theory_from_relations(&second).expect("bounded");
    let snapshot = |t: &physis_argumentation::Theory| {
        (
            t.premises
                .iter()
                .map(|p| p.formula.clone())
                .collect::<Vec<_>>(),
            t.strict_rules
                .iter()
                .map(|r| r.id.clone())
                .collect::<Vec<_>>(),
            t.defeasible_rules
                .iter()
                .map(|r| r.id.clone())
                .collect::<Vec<_>>(),
            t.contrariness.len(),
        )
    };
    assert_eq!(
        snapshot(a.theory()),
        snapshot(b.theory()),
        "the same committed artifacts must derive the same theory twice"
    );
}
