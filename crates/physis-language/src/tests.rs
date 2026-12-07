//! Coordinator-owned behavioral oracle, independent of the frontend implementation.
use super::*;

const EN: &str = "Socrates is human. All humans are mortal.";
const IT: &str = "Socrate è un uomo. Tutti gli uomini sono mortali.";
const FORMAL: &str = "Human(socrates); forall x: Human(x) -> Mortal(x)";

#[test]
fn unsupported_scope_and_empty_punctuation_do_not_manufacture_meaning() {
    assert!(inspect("...;;\n", SourceLanguage::En).is_err());
    for (source, language) in [
        ("All humans are not mortal.", SourceLanguage::En),
        ("Tutti gli uomini non sono mortali.", SourceLanguage::It),
    ] {
        assert!(!inspect(source, language).unwrap().complete);
    }
    let negative = inspect(
        "forall x: not Human(x) -> Mortal(x)",
        SourceLanguage::Formal,
    )
    .unwrap();
    assert!(negative.complete);
    for language in [SourceLanguage::En, SourceLanguage::It] {
        assert!(linearize(&negative.meaning()[0], language).is_err());
    }
    for entity in ["he", "Socrate", "s"] {
        assert!(linearize(
            &Formula::Atom {
                atom: ground("Human", entity, false)
            },
            SourceLanguage::En
        )
        .is_err());
    }
}

fn ground(predicate: &str, entity: &str, negated: bool) -> Atom {
    Atom {
        predicate: predicate.into(),
        term: Term::Entity(entity.into()),
        negated,
    }
}

fn oracle() -> Vec<Formula> {
    vec![
        Formula::Atom {
            atom: ground("Human", "socrates", false),
        },
        Formula::ForAll {
            variable: "v0".into(),
            antecedent: Atom {
                predicate: "Human".into(),
                term: Term::Variable("v0".into()),
                negated: false,
            },
            consequent: Atom {
                predicate: "Mortal".into(),
                term: Term::Variable("v0".into()),
                negated: false,
            },
        },
    ]
}

#[test]
fn three_independent_frontends_match_the_handwritten_oracle() {
    let mut expected = oracle();
    expected.sort();
    let analyses: Vec<_> = [
        (EN, SourceLanguage::En),
        (IT, SourceLanguage::It),
        (FORMAL, SourceLanguage::Formal),
    ]
    .into_iter()
    .map(|(source, language)| inspect(source, language).unwrap())
    .collect();
    for analysis in &analyses {
        assert!(analysis.complete, "{:?}", analysis.diagnostics);
        assert_eq!(analysis.meaning(), expected);
        assert!(analysis
            .statements
            .iter()
            .all(|s| s.status == StatementStatus::Asserted));
        analysis.validate().unwrap();
    }
    assert_ne!(analyses[0].id, analyses[1].id);
    assert_eq!(analyses[0].statements[0].id, analyses[1].statements[0].id);
    assert_eq!(
        compare(&analyses[0], &analyses[1]).unwrap().status,
        ComparisonStatus::NormalizedEqual
    );
}

#[test]
fn identity_encoding_is_portable_and_length_delimited() {
    assert_eq!(
        identity("test", &["ab", "c"]),
        "test:43ee655579de01ca739b3f95c1c2d3f46d353b2c0df818064ea594506cdb2617"
    );
    assert_ne!(
        identity("test", &["ab", "c"]),
        identity("test", &["a", "bc"])
    );
}

#[test]
fn exact_source_spans_survive_unicode_and_whitespace() {
    let source = "  Socrate è un uomo.\n Tutti gli uomini sono mortali. ";
    let analysis = inspect(source, SourceLanguage::It).unwrap();
    let pieces: Vec<_> = analysis
        .statements
        .iter()
        .map(|s| &source[s.span.start..s.span.end])
        .collect();
    assert_eq!(
        pieces,
        ["Socrate è un uomo", "Tutti gli uomini sono mortali"]
    );
}

#[test]
fn unsupported_text_cannot_compare_as_its_parseable_subset() {
    let partial = inspect(
        "Socrates is human. Some humans are mortal.",
        SourceLanguage::En,
    )
    .unwrap();
    let clean = inspect("Socrates is human.", SourceLanguage::En).unwrap();
    assert!(!partial.complete);
    assert!(!partial.diagnostics.is_empty());
    assert_eq!(
        compare(&partial, &clean).unwrap().status,
        ComparisonStatus::Unresolved
    );
    assert!(infer(&partial, MAX_PROOF_STEPS).is_err());
}

#[test]
fn quantified_binding_is_alpha_normalized_but_direction_is_not() {
    let a = inspect("forall x: Human(x) -> Mortal(x)", SourceLanguage::Formal).unwrap();
    let b = inspect(
        "forall person: Human(person) -> Mortal(person)",
        SourceLanguage::Formal,
    )
    .unwrap();
    let c = inspect("forall x: Mortal(x) -> Human(x)", SourceLanguage::Formal).unwrap();
    assert_eq!(
        compare(&a, &b).unwrap().status,
        ComparisonStatus::NormalizedEqual
    );
    assert_eq!(compare(&a, &c).unwrap().status, ComparisonStatus::Different);
    let unbound = inspect("forall x: Human(x) -> Mortal(y)", SourceLanguage::Formal).unwrap();
    assert!(!unbound.complete);
}

#[test]
fn deduction_is_conditional_and_each_premise_is_necessary() {
    let analysis = inspect(FORMAL, SourceLanguage::Formal).unwrap();
    let result = infer(&analysis, MAX_PROOF_STEPS).unwrap();
    assert!(result.complete);
    assert!(!result.grounded);
    assert!(result.facts.contains(&ground("Mortal", "socrates", false)));
    assert_eq!(result.proofs.len(), 1);
    verify_proof(&analysis, &[], &result.proofs[0]).unwrap();
    for source in ["Human(socrates)", "forall x: Human(x) -> Mortal(x)"] {
        let a = inspect(source, SourceLanguage::Formal).unwrap();
        assert!(!infer(&a, MAX_PROOF_STEPS)
            .unwrap()
            .facts
            .contains(&ground("Mortal", "socrates", false)));
    }
}

#[test]
fn a_self_consistent_content_hash_is_not_a_logical_proof() {
    let analysis = inspect(FORMAL, SourceLanguage::Formal).unwrap();
    let valid = infer(&analysis, MAX_PROOF_STEPS).unwrap().proofs[0].clone();
    let resign = |proof: &mut Proof| {
        let conclusion = Formula::Atom {
            atom: proof.conclusion.clone(),
        }
        .id();
        let binding = serde_json::to_string(&proof.substitution).unwrap();
        proof.id = identity(
            "proof",
            &[
                SCHEMA,
                MAPPING,
                &analysis.id,
                &conclusion,
                &proof.premise,
                &proof.rule,
                &binding,
            ],
        );
    };
    let mut wrong_binding = valid.clone();
    wrong_binding
        .substitution
        .insert("v0".into(), "plato".into());
    wrong_binding.conclusion = ground("Mortal", "plato", false);
    resign(&mut wrong_binding);
    assert!(verify_proof(&analysis, &[], &wrong_binding).is_err());
    let mut wrong_polarity = valid;
    wrong_polarity.conclusion.negated = true;
    resign(&mut wrong_polarity);
    assert!(verify_proof(&analysis, &[], &wrong_polarity).is_err());
}

#[test]
fn imported_records_cannot_smuggle_unknown_certification_fields() {
    let analysis = inspect(FORMAL, SourceLanguage::Formal).unwrap();
    let inference = infer(&analysis, MAX_PROOF_STEPS).unwrap();
    let record = LanguageRecord {
        analysis,
        inference: Some(inference),
    };
    let mut value = serde_json::to_value(&record).unwrap();
    value["analysis"]["certified"] = serde_json::json!(true);
    assert!(LanguageRecord::decode(&value.to_string()).is_err());
    let mut value = serde_json::to_value(&record).unwrap();
    value["inference"]["proofs"][0]["verified"] = serde_json::json!(true);
    assert!(LanguageRecord::decode(&value.to_string()).is_err());
}

#[test]
fn chained_proofs_replay_only_with_valid_prior_ancestry() {
    let a = inspect(
        "Human(socrates); forall x: Human(x) -> Mortal(x); forall x: Mortal(x) -> Finite(x)",
        SourceLanguage::Formal,
    )
    .unwrap();
    let result = infer(&a, MAX_PROOF_STEPS).unwrap();
    let index = result
        .proofs
        .iter()
        .position(|p| p.conclusion.predicate == "Finite")
        .unwrap();
    verify_proof(&a, &result.proofs[..index], &result.proofs[index]).unwrap();
    assert!(verify_proof(&a, &[], &result.proofs[index]).is_err());
    let mut forged = result.proofs[index].clone();
    forged.substitution.insert("v0".into(), "plato".into());
    assert!(verify_proof(&a, &result.proofs[..index], &forged).is_err());
    let mut bad_parent = result.proofs[0].clone();
    bad_parent.premise = result.proofs[index].id.clone();
    assert!(verify_proof(&a, &[bad_parent], &result.proofs[index]).is_err());
}

#[test]
fn contradictions_are_retained_without_explosion_or_closed_world_negation() {
    let a = inspect(
        "Human(socrates); forall x: Human(x) -> Mortal(x); not Mortal(socrates)",
        SourceLanguage::Formal,
    )
    .unwrap();
    let result = infer(&a, MAX_PROOF_STEPS).unwrap();
    assert!(result.facts.contains(&ground("Mortal", "socrates", false)));
    assert!(result.facts.contains(&ground("Mortal", "socrates", true)));
    assert_eq!(
        result.contradictions,
        vec![ground("Mortal", "socrates", false)]
    );
    assert!(!result.facts.contains(&ground("Finite", "socrates", false)));
    let no_fact = inspect("forall x: Human(x) -> Mortal(x)", SourceLanguage::Formal).unwrap();
    assert!(infer(&no_fact, MAX_PROOF_STEPS).unwrap().facts.is_empty());
}

#[test]
fn admitted_meanings_linearize_and_parse_back_without_scope_loss() {
    for source in [
        FORMAL,
        "not Mortal(socrates); forall x: Human(x) -> not Mortal(x)",
    ] {
        let a = inspect(source, SourceLanguage::Formal).unwrap();
        assert!(a.complete);
        for language in [
            SourceLanguage::En,
            SourceLanguage::It,
            SourceLanguage::Formal,
        ] {
            let text = a
                .meaning()
                .iter()
                .map(|f| linearize(f, language).unwrap())
                .collect::<Vec<_>>()
                .join("; ");
            let b = inspect(&text, language).unwrap();
            assert_eq!(
                compare(&a, &b).unwrap().status,
                ComparisonStatus::NormalizedEqual,
                "{text}"
            );
        }
    }
}

#[test]
fn budgets_and_tampered_analyses_never_claim_completeness() {
    assert!(inspect(&"a".repeat(MAX_SOURCE_BYTES + 1), SourceLanguage::En).is_err());
    assert!(inspect(
        &"Human(socrates);".repeat(MAX_STATEMENTS + 1),
        SourceLanguage::Formal
    )
    .is_err());
    assert!(inspect("", SourceLanguage::En).is_err());
    let a = inspect(FORMAL, SourceLanguage::Formal).unwrap();
    assert!(infer(&a, 0).is_err());
    assert!(infer(&a, MAX_PROOF_STEPS + 1).is_err());
    let limited = infer(&a, 1).unwrap();
    assert!(!limited.complete);
    assert!(limited.steps <= 1);
    let mut forged = a.clone();
    forged.statements[0].formula = Formula::Atom {
        atom: ground("Mortal", "plato", false),
    };
    assert!(forged.validate().is_err());
    assert!(infer(&forged, MAX_PROOF_STEPS).is_err());
}
