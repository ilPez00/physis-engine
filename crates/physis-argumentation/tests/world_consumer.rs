//! S1d follow-up B: the read-only world consumer over relation fixtures.
//!
//! Every fixture is a hand-written relation list, so the test names the exact
//! world shape it deliberates over. No snapshot is read, no store is opened and
//! no model call is possible: the crate has no model handle.

use physis_argumentation::{
    theory_from_relations, theory_from_relations_bounded, ConclusionStatus, GroundingRefusal,
    GroundingSkip, PremiseKind, DEFAULT_MAX_RELATIONS,
};
use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

fn rel(source: &str, predicate: RelationType, target: &str, provenance: &[u64]) -> Relation {
    Relation {
        source: EntityId(source.to_string()),
        predicate,
        target: EntityId(target.to_string()),
        confidence: 1.0,
        provenance: provenance.to_vec(),
        derivation: None,
        temporal: TemporalValidity::permanent(),
    }
}

#[test]
fn a_claim_resting_on_an_observation_is_accepted() {
    let relations = [rel(
        "claim:C9",
        RelationType::DerivedFrom,
        "ext:worldbank:macro:IT:GDP",
        &[47],
    )];
    let grounded = theory_from_relations(&relations).expect("maps");
    let answer = grounded.argue("claim:C9").expect("evaluates");

    assert_eq!(answer.status, ConclusionStatus::Accepted);
    assert_eq!(answer.supporters.len(), 1);
    assert_eq!(answer.supporters[0].predicate, "DERIVED_FROM");
    assert_eq!(
        answer.supporters[0].target, "ext:worldbank:macro:IT:GDP",
        "the supporting edge is named as the world keys it"
    );
    assert_eq!(
        answer.verdict.receipt.model_calls, 0,
        "the consumer cannot call a model"
    );
    assert!(grounded.skipped().is_empty());
    assert_eq!(grounded.counts(), (1, 1, 0));
}

#[test]
fn a_contradicted_claim_is_not_accepted_and_names_its_attacker() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("obs:2", RelationType::Supports, "claim:B", &[2]),
        rel("claim:A", RelationType::Contradicts, "claim:B", &[]),
    ];
    let grounded = theory_from_relations(&relations).expect("maps");

    let answer = grounded.argue("claim:A").expect("evaluates");
    assert!(
        !answer.is_accepted(),
        "two symmetric rebuts must not leave one accepted: {:?}",
        answer.status
    );

    let why = grounded.why_not("claim:A").expect("evaluates");
    assert_eq!(why.entity, "claim:A");
    assert!(
        !why.attacking_relations.is_empty(),
        "a rejection must name the attacking entity: {why:?}"
    );
    let (attacker, relations) = &why.attacking_relations[0];
    assert_eq!(attacker, "claim:B");
    assert_eq!(relations.len(), 1, "the attacker's edge is attributed");
    assert_eq!(relations[0].source, "obs:2");
}

#[test]
fn a_verb_outside_the_policy_is_counted_with_its_name() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("symbol:a::f", RelationType::Calls, "symbol:a::g", &[2]),
    ];
    let grounded = theory_from_relations(&relations).expect("maps");

    assert_eq!(grounded.counts(), (2, 1, 0));
    assert_eq!(grounded.skipped().len(), 1);
    match &grounded.skipped()[0] {
        GroundingSkip::VerbNotGrounded { predicate, .. } => assert_eq!(predicate, "CALLS"),
        other => panic!("expected a verb refusal, got {other:?}"),
    }
    assert!(
        grounded.argue("symbol:a::g").expect("evaluates").status == ConclusionStatus::NotDerived,
        "an ungrounded verb must not assert its target"
    );
}

#[test]
fn structural_only_input_refuses_rather_than_answering_not_derived() {
    let relations = [rel("symbol:a::f", RelationType::Calls, "symbol:a::g", &[3])];
    match theory_from_relations(&relations) {
        Err(GroundingRefusal::VacuousTheory { examined, skipped }) => {
            assert_eq!(examined, 1);
            assert_eq!(skipped.len(), 1);
        }
        other => panic!("expected a vacuous refusal, got {other:?}"),
    }
}

#[test]
fn oversized_input_is_refused_with_both_numbers() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("obs:2", RelationType::Supports, "claim:B", &[2]),
        rel("obs:3", RelationType::Supports, "claim:C", &[3]),
    ];
    match theory_from_relations_bounded(&relations, 2) {
        Err(GroundingRefusal::TooManyRelations {
            relations: seen,
            max,
            ..
        }) => {
            assert_eq!((seen, max), (3, 2));
        }
        other => panic!("expected a bound refusal, got {other:?}"),
    }
}

#[test]
fn the_default_bound_is_enforced() {
    let relations: Vec<Relation> = (0..=DEFAULT_MAX_RELATIONS)
        .map(|i| {
            rel(
                &format!("obs:{i}"),
                RelationType::Supports,
                "claim:A",
                &[i as u64],
            )
        })
        .collect();
    match theory_from_relations(&relations) {
        Err(GroundingRefusal::TooManyRelations {
            relations: seen,
            max,
            ..
        }) => {
            assert_eq!(seen, DEFAULT_MAX_RELATIONS + 1);
            assert_eq!(max, DEFAULT_MAX_RELATIONS);
        }
        other => panic!("expected the default bound to refuse, got {other:?}"),
    }
}

#[test]
fn provenance_decides_axiom_versus_ordinary_premise() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[9]),
        rel("claim:B", RelationType::DerivedFrom, "obs:2", &[]),
    ];
    let grounded = theory_from_relations(&relations).expect("maps");
    let theory = grounded.theory();

    let kind_of = |formula: &str| {
        theory
            .premises
            .iter()
            .find(|p| p.formula == formula)
            .map(|p| p.kind)
            .expect("premise present")
    };
    assert_eq!(
        kind_of("rel:obs:1|SUPPORTS|claim:A"),
        PremiseKind::Ordinary,
        "an observed edge can be undermined"
    );
    assert_eq!(
        kind_of("rel:claim:B|DERIVED_FROM|obs:2"),
        PremiseKind::Axiom,
        "an edge with nothing behind it has nothing to retract"
    );
}

#[test]
fn input_order_does_not_change_the_derived_theory() {
    let forward = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("claim:A", RelationType::Contradicts, "claim:B", &[]),
        rel("obs:2", RelationType::Supports, "claim:B", &[2]),
    ];
    let mut backward = forward.clone();
    backward.reverse();

    let a = theory_from_relations(&forward).expect("maps");
    let b = theory_from_relations(&backward).expect("maps");
    assert_eq!(
        serde_json::to_string(a.theory()).unwrap(),
        serde_json::to_string(b.theory()).unwrap(),
        "the mapping is order-independent"
    );
}

#[test]
fn an_unmentioned_entity_is_not_derived_and_has_no_supporters() {
    let relations = [rel("obs:1", RelationType::Supports, "claim:A", &[1])];
    let grounded = theory_from_relations(&relations).expect("maps");
    let answer = grounded.argue("claim:elsewhere").expect("evaluates");
    assert_eq!(answer.status, ConclusionStatus::NotDerived);
    assert!(answer.supporters.is_empty());
    assert!(grounded.entity_formula("claim:elsewhere").is_none());
}

#[test]
fn duplicate_edges_are_counted_once() {
    let edge = rel("obs:1", RelationType::Supports, "claim:A", &[1]);
    let relations = [edge.clone(), edge];
    let grounded = theory_from_relations(&relations).expect("maps");

    assert_eq!(grounded.counts(), (2, 1, 1));
    assert_eq!(
        grounded.theory().premises.len(),
        1,
        "one edge is one premise"
    );
}

#[test]
fn one_verdict_answers_many_entities() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("obs:2", RelationType::Supports, "claim:B", &[2]),
        rel("claim:A", RelationType::Contradicts, "claim:B", &[]),
    ];
    let grounded = theory_from_relations(&relations).expect("maps");
    let verdict = grounded.evaluate().expect("evaluates once");

    for entity in ["claim:A", "claim:B", "claim:absent"] {
        let single = grounded.argue(entity).expect("evaluates");
        assert_eq!(
            grounded.status_in(&verdict, entity),
            single.status,
            "the batch path must agree with the single-entity path for {entity}"
        );
    }
}

#[test]
fn differs_from_attacks_in_both_directions() {
    let relations = [
        rel("obs:1", RelationType::Supports, "claim:A", &[1]),
        rel("obs:2", RelationType::Supports, "claim:B", &[2]),
        rel("claim:A", RelationType::DiffersFrom, "claim:B", &[]),
    ];
    let grounded = theory_from_relations(&relations).expect("maps");
    assert!(!grounded.argue("claim:A").expect("evaluates").is_accepted());
    assert!(!grounded.argue("claim:B").expect("evaluates").is_accepted());
    assert_eq!(
        grounded.theory().contrariness.len(),
        2,
        "a contrary pair is recorded in both directions"
    );
}
