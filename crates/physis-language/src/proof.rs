//! Bounded, unary Horn inference with independently replayable proofs.
//!
//! Inference is a deterministic forward chain over asserted ground facts
//! and normalized universal rules. It is conditional on the asserted
//! premises and the pinned concept mapping: it never establishes physical
//! truth, and every derived fact carries a replayable proof.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    identity, Analysis, Atom, Comparison, ComparisonStatus, Formula, Inference, Proof, Term,
    MAPPING, MAX_PROOF_STEPS, SCHEMA,
};

/// One normalized universal rule, deduplicated by formula identity.
struct Rule {
    id: String,
    variable: String,
    antecedent: Atom,
    consequent: Atom,
}

pub fn infer(analysis: &Analysis, step_limit: usize) -> Result<Inference, String> {
    analysis.validate()?;
    if !analysis.complete {
        return Err("partial analysis cannot license inference".into());
    }
    if step_limit == 0 || step_limit > MAX_PROOF_STEPS {
        return Err(format!(
            "step limit {step_limit} outside 1..={MAX_PROOF_STEPS}"
        ));
    }

    let mut facts: BTreeSet<Atom> = BTreeSet::new();
    let mut contradictions: BTreeSet<Atom> = BTreeSet::new();
    for statement in &analysis.statements {
        if let Formula::Atom { atom } = &statement.formula {
            if facts.insert(atom.clone()) && facts.contains(&atom.opposite()) {
                contradictions.insert(positive(atom));
            }
        }
    }
    let rules = rules_of(analysis);

    let mut proofs: Vec<Proof> = Vec::new();
    let mut steps = 0usize;
    loop {
        let snapshot: Vec<Atom> = facts.iter().cloned().collect();
        let mut progress = false;
        for rule in &rules {
            for fact in &snapshot {
                if steps >= step_limit {
                    return Ok(bounded(
                        analysis,
                        &facts,
                        &contradictions,
                        &proofs,
                        steps,
                        step_limit,
                    ));
                }
                steps += 1;
                let entity = match matchable(&rule.antecedent, fact) {
                    Some(entity) => entity,
                    None => continue,
                };
                let derived = rule.consequent.substitute(&rule.variable, &entity);
                if facts.contains(&derived) {
                    continue;
                }
                if proofs.len() >= step_limit {
                    return Ok(bounded(
                        analysis,
                        &facts,
                        &contradictions,
                        &proofs,
                        steps,
                        step_limit,
                    ));
                }
                let substitution = BTreeMap::from([(rule.variable.clone(), entity.clone())]);
                let premise = Formula::Atom { atom: fact.clone() }.id();
                let proof = Proof {
                    id: proof_identity(&analysis.id, &derived, &premise, &rule.id, &substitution),
                    conclusion: derived.clone(),
                    premise,
                    rule: rule.id.clone(),
                    substitution,
                };
                facts.insert(derived.clone());
                if facts.contains(&derived.opposite()) {
                    contradictions.insert(positive(&derived));
                }
                proofs.push(proof);
                progress = true;
            }
        }
        if !progress {
            return Ok(Inference {
                analysis: analysis.clone(),
                complete: true,
                facts: facts.into_iter().collect(),
                proofs,
                contradictions: contradictions.into_iter().collect(),
                steps,
                step_limit,
                reason: "fixed point reached".into(),
                grounded: false,
            });
        }
    }
}

pub fn verify_proof(analysis: &Analysis, earlier: &[Proof], proof: &Proof) -> Result<(), String> {
    analysis.validate()?;
    if !analysis.complete {
        return Err("partial analysis cannot verify proofs".into());
    }
    for statement in &analysis.statements {
        statement.formula.validate()?;
    }
    if earlier.len() > MAX_PROOF_STEPS {
        return Err(format!(
            "excess earlier proofs: {} > {MAX_PROOF_STEPS}",
            earlier.len()
        ));
    }
    if earlier.iter().any(|candidate| candidate.id == proof.id) {
        return Err("target proof appears in its own ancestry".into());
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for candidate in earlier {
        if !seen.insert(candidate.id.as_str()) {
            return Err(format!("duplicate earlier proof {}", candidate.id));
        }
    }

    let mut facts = asserted_facts(analysis);
    let rules = rules_of(analysis);
    for candidate in earlier {
        replay(&analysis.id, &mut facts, &rules, candidate)?;
    }
    replay(&analysis.id, &mut facts, &rules, proof)?;
    Ok(())
}

pub fn compare(a: &Analysis, b: &Analysis) -> Result<Comparison, String> {
    a.validate()?;
    b.validate()?;
    if !a.complete || !b.complete {
        return Ok(Comparison {
            status: ComparisonStatus::Unresolved,
            mapping: MAPPING.into(),
            a: a.clone(),
            b: b.clone(),
            only_a: Vec::new(),
            only_b: Vec::new(),
            grounded: false,
        });
    }
    let meaning_a = a.meaning();
    let meaning_b = b.meaning();
    let only_a: Vec<Formula> = meaning_a
        .iter()
        .filter(|formula| !meaning_b.contains(formula))
        .cloned()
        .collect();
    let only_b: Vec<Formula> = meaning_b
        .iter()
        .filter(|formula| !meaning_a.contains(formula))
        .cloned()
        .collect();
    let status = if only_a.is_empty() && only_b.is_empty() {
        ComparisonStatus::NormalizedEqual
    } else {
        ComparisonStatus::Different
    };
    Ok(Comparison {
        status,
        mapping: MAPPING.into(),
        a: a.clone(),
        b: b.clone(),
        only_a,
        only_b,
        grounded: false,
    })
}

fn rules_of(analysis: &Analysis) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut seen = BTreeSet::new();
    for statement in &analysis.statements {
        let Formula::ForAll { .. } = &statement.formula else {
            continue;
        };
        let id = statement.formula.id();
        if !seen.insert(id.clone()) {
            continue;
        }
        let Formula::ForAll {
            variable,
            antecedent,
            consequent,
        } = statement.formula.normalized()
        else {
            continue;
        };
        rules.push(Rule {
            id,
            variable,
            antecedent,
            consequent,
        });
    }
    rules
}

fn asserted_facts(analysis: &Analysis) -> BTreeMap<String, Atom> {
    let mut facts = BTreeMap::new();
    for statement in &analysis.statements {
        if let Formula::Atom { atom } = &statement.formula {
            facts.insert(statement.formula.id(), atom.clone());
        }
    }
    facts
}

/// An antecedent matches only an explicit fact of the same predicate, term
/// and polarity: absence of a fact is never negation.
fn matchable(antecedent: &Atom, fact: &Atom) -> Option<String> {
    if antecedent.predicate != fact.predicate || antecedent.negated != fact.negated {
        return None;
    }
    match &fact.term {
        Term::Entity(entity) => Some(entity.clone()),
        Term::Variable(_) => None,
    }
}

/// Replay one proof against asserted facts plus only already replayed
/// derivations: forward references and cycles can never ground a premise.
fn replay(
    analysis_id: &str,
    facts: &mut BTreeMap<String, Atom>,
    rules: &[Rule],
    proof: &Proof,
) -> Result<(), String> {
    if proof.substitution.len() != 1 {
        return Err(format!("proof {} must bind exactly one variable", proof.id));
    }
    let (variable, entity) = proof.substitution.iter().next().expect("single binding");
    let rule = rules
        .iter()
        .find(|candidate| candidate.id == proof.rule)
        .ok_or_else(|| format!("unknown rule {}", proof.rule))?;
    if variable != &rule.variable {
        return Err(format!(
            "proof {} binds {variable}, but its rule binds {}",
            proof.id, rule.variable
        ));
    }
    let premise = facts
        .get(&proof.premise)
        .ok_or_else(|| format!("unknown premise {}", proof.premise))?;
    if rule.antecedent.substitute(&rule.variable, entity) != *premise {
        return Err(format!(
            "premise of proof {} does not match its rule antecedent under the claimed binding",
            proof.id
        ));
    }
    let conclusion = rule.consequent.substitute(&rule.variable, entity);
    if conclusion != proof.conclusion {
        return Err(format!(
            "conclusion of proof {} does not follow from its rule under the claimed binding",
            proof.id
        ));
    }
    let expected = proof_identity(
        analysis_id,
        &conclusion,
        &proof.premise,
        &rule.id,
        &proof.substitution,
    );
    if proof.id != expected {
        return Err(format!(
            "identity of proof {} does not match its content",
            proof.id
        ));
    }
    facts.insert(
        Formula::Atom {
            atom: conclusion.clone(),
        }
        .id(),
        conclusion,
    );
    Ok(())
}

fn proof_identity(
    analysis_id: &str,
    conclusion: &Atom,
    premise: &str,
    rule: &str,
    substitution: &BTreeMap<String, String>,
) -> String {
    let conclusion_id = Formula::Atom {
        atom: conclusion.clone(),
    }
    .id();
    let binding = serde_json::to_string(substitution).expect("serializable substitution");
    identity(
        "proof",
        &[
            SCHEMA,
            MAPPING,
            analysis_id,
            &conclusion_id,
            premise,
            rule,
            &binding,
        ],
    )
}

fn positive(atom: &Atom) -> Atom {
    if atom.negated {
        atom.opposite()
    } else {
        atom.clone()
    }
}

fn bounded(
    analysis: &Analysis,
    facts: &BTreeSet<Atom>,
    contradictions: &BTreeSet<Atom>,
    proofs: &[Proof],
    steps: usize,
    step_limit: usize,
) -> Inference {
    Inference {
        analysis: analysis.clone(),
        complete: false,
        facts: facts.iter().cloned().collect(),
        proofs: proofs.to_vec(),
        contradictions: contradictions.iter().cloned().collect(),
        steps,
        step_limit,
        reason: format!(
            "resource limit: budget of {step_limit} reached after {steps} matching steps before fixed point"
        ),
        grounded: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inspect, SourceLanguage};

    const MORTALITY: &str = "Human(socrates); forall x: Human(x) -> Mortal(x)";
    const CHAIN: &str =
        "Human(socrates); forall x: Human(x) -> Mortal(x); forall x: Mortal(x) -> Finite(x)";

    fn formal(source: &str) -> Analysis {
        inspect(source, SourceLanguage::Formal).expect("supported formal source")
    }

    fn ground(predicate: &str, entity: &str) -> Atom {
        Atom {
            predicate: predicate.into(),
            term: Term::Entity(entity.into()),
            negated: false,
        }
    }

    #[test]
    fn mortality_follows_from_the_asserted_premise_and_rule() {
        let analysis = formal(MORTALITY);
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert!(result.complete);
        assert!(!result.grounded);
        assert_eq!(result.analysis, analysis);
        assert_eq!(result.steps, 3);
        assert_eq!(result.step_limit, MAX_PROOF_STEPS);
        assert_eq!(result.reason, "fixed point reached");
        assert_eq!(result.facts.len(), 2);
        assert!(result.facts.contains(&ground("Human", "socrates")));
        assert!(result.facts.contains(&ground("Mortal", "socrates")));
        assert_eq!(result.proofs.len(), 1);
        assert!(result.contradictions.is_empty());
    }

    #[test]
    fn assertions_without_rules_are_already_a_fixed_point() {
        let analysis = formal("Human(socrates)");
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert!(result.complete);
        assert_eq!(result.facts.len(), 1);
        assert!(result.proofs.is_empty());
        assert_eq!(result.steps, 0);
    }

    #[test]
    fn rules_without_assertions_match_nothing() {
        let analysis = formal("forall x: Human(x) -> Mortal(x)");
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert!(result.complete);
        assert!(result.facts.is_empty());
        assert!(result.proofs.is_empty());
    }

    #[test]
    fn rejects_step_limits_outside_the_budget() {
        let analysis = formal(MORTALITY);
        assert!(infer(&analysis, 0).is_err());
        assert!(infer(&analysis, MAX_PROOF_STEPS + 1).is_err());
        assert!(infer(&analysis, MAX_PROOF_STEPS).is_ok());
    }

    #[test]
    fn partial_analysis_cannot_license_inference() {
        let analysis = inspect(
            "Socrates is human. Some humans are mortal.",
            SourceLanguage::En,
        )
        .expect("parse with diagnostics");
        assert!(!analysis.complete);
        assert!(infer(&analysis, MAX_PROOF_STEPS).is_err());
    }

    #[test]
    fn retains_contradictions_without_explosion() {
        let analysis = formal(
            "Human(socrates); forall x: Human(x) -> Mortal(x); forall x: Human(x) -> not Mortal(x)",
        );
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert!(result.complete);
        assert!(result.facts.contains(&ground("Mortal", "socrates")));
        let negative = Atom {
            predicate: "Mortal".into(),
            term: Term::Entity("socrates".into()),
            negated: true,
        };
        assert!(result.facts.contains(&negative));
        assert_eq!(result.contradictions, vec![ground("Mortal", "socrates")]);
        assert_eq!(result.facts.len(), 3);
        assert!(!result.facts.contains(&ground("Finite", "socrates")));
    }

    #[test]
    fn rejects_a_missing_premise() {
        let full = formal(MORTALITY);
        let proof = infer(&full, MAX_PROOF_STEPS)
            .expect("inference succeeds")
            .proofs[0]
            .clone();
        let bare = formal("forall x: Human(x) -> Mortal(x)");
        let error = verify_proof(&bare, &[], &proof).expect_err("missing premise must fail");
        assert!(error.contains("premise"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_an_altered_conclusion_polarity() {
        let analysis = formal(MORTALITY);
        let mut forged = infer(&analysis, MAX_PROOF_STEPS)
            .expect("inference succeeds")
            .proofs[0]
            .clone();
        forged.conclusion = forged.conclusion.opposite();
        let error = verify_proof(&analysis, &[], &forged).expect_err("polarity change must fail");
        assert!(error.contains("conclusion"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_a_forged_binding() {
        let analysis = formal(MORTALITY);
        let proof = infer(&analysis, MAX_PROOF_STEPS)
            .expect("inference succeeds")
            .proofs[0]
            .clone();
        let mut entity_forged = proof.clone();
        entity_forged
            .substitution
            .insert("v0".into(), "plato".into());
        let error =
            verify_proof(&analysis, &[], &entity_forged).expect_err("forged entity must fail");
        assert!(error.contains("premise"), "unexpected error: {error}");
        let mut variable_forged = proof;
        variable_forged.substitution.clear();
        variable_forged
            .substitution
            .insert("someone".into(), "socrates".into());
        assert!(verify_proof(&analysis, &[], &variable_forged).is_err());
    }

    #[test]
    fn rejects_forward_and_cyclic_ancestry() {
        let analysis = formal(CHAIN);
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert_eq!(result.proofs.len(), 2);
        let index = result
            .proofs
            .iter()
            .position(|proof| proof.conclusion.predicate == "Finite")
            .expect("chained conclusion");
        let final_proof = result.proofs[index].clone();
        assert!(verify_proof(&analysis, &result.proofs[..index], &final_proof).is_ok());
        assert!(verify_proof(&analysis, &[], &final_proof).is_err());
        let mut first_in_cycle = result.proofs[0].clone();
        first_in_cycle.premise = Formula::Atom {
            atom: final_proof.conclusion.clone(),
        }
        .id();
        let mut second_in_cycle = final_proof.clone();
        second_in_cycle.premise = Formula::Atom {
            atom: result.proofs[0].conclusion.clone(),
        }
        .id();
        assert!(verify_proof(&analysis, &[first_in_cycle, second_in_cycle], &final_proof).is_err());
        let mut self_referential = result.proofs[0].clone();
        self_referential.premise = Formula::Atom {
            atom: result.proofs[0].conclusion.clone(),
        }
        .id();
        assert!(verify_proof(&analysis, &[], &self_referential).is_err());
        assert!(verify_proof(&analysis, &[result.proofs[0].clone()], &result.proofs[0]).is_err());
    }

    #[test]
    fn rejects_a_forged_identity_and_unsupported_references() {
        let analysis = formal(MORTALITY);
        let result = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        let mut forged = result.proofs[0].clone();
        forged.id = "proof:forged".into();
        assert!(verify_proof(&analysis, &[], &forged).is_err());
        let rule_id = analysis
            .statements
            .iter()
            .find(|statement| matches!(statement.formula, Formula::ForAll { .. }))
            .expect("rule statement")
            .id
            .clone();
        let mut unsupported = result.proofs[0].clone();
        unsupported.premise = rule_id;
        assert!(verify_proof(&analysis, &[], &unsupported).is_err());
    }

    #[test]
    fn bounded_saturation_stops_explicitly_short_of_a_fixed_point() {
        let analysis = formal(
            "Human(socrates); Human(plato); forall x: Human(x) -> Mortal(x); forall x: Mortal(x) -> Wise(x)",
        );
        let result = infer(&analysis, 10).expect("bounded inference succeeds");
        assert!(!result.complete);
        assert!(!result.grounded);
        assert!(
            result.reason.contains("resource limit"),
            "unexpected reason: {}",
            result.reason
        );
        assert!(result.steps <= 10);
        assert!(result.facts.contains(&ground("Mortal", "socrates")));
        assert!(result.facts.contains(&ground("Mortal", "plato")));
        assert!(!result.facts.contains(&ground("Wise", "socrates")));
        let unlimited = infer(&analysis, MAX_PROOF_STEPS).expect("inference succeeds");
        assert!(unlimited.complete);
        assert_eq!(unlimited.facts.len(), 6);
        assert_eq!(unlimited.proofs.len(), 4);
    }

    #[test]
    fn compares_complete_analyses_across_languages() {
        let english = inspect(
            "Socrates is human. All humans are mortal.",
            SourceLanguage::En,
        )
        .expect("supported");
        let italian = inspect(
            "Socrate è un uomo. Tutti gli uomini sono mortali.",
            SourceLanguage::It,
        )
        .expect("supported");
        let formal = formal(MORTALITY);
        for (a, b) in [
            (&english, &italian),
            (&english, &formal),
            (&italian, &formal),
        ] {
            let comparison = compare(a, b).expect("comparison succeeds");
            assert_eq!(comparison.status, ComparisonStatus::NormalizedEqual);
            assert_eq!(comparison.mapping, MAPPING);
            assert!(comparison.only_a.is_empty() && comparison.only_b.is_empty());
            assert!(!comparison.grounded);
        }
    }

    #[test]
    fn compares_different_meanings_with_symmetric_differences() {
        let a = formal("Human(socrates)");
        let b = formal(MORTALITY);
        let comparison = compare(&a, &b).expect("comparison succeeds");
        assert_eq!(comparison.status, ComparisonStatus::Different);
        assert!(comparison.only_a.is_empty());
        assert_eq!(comparison.only_b.len(), 1);
        assert!(matches!(&comparison.only_b[0], Formula::ForAll { .. }));
    }

    #[test]
    fn partial_analyses_compare_as_unresolved_even_when_subsets_match() {
        let a = inspect(
            "Socrates is human. Some humans are mortal.",
            SourceLanguage::En,
        )
        .expect("parse with diagnostics");
        let b = inspect(
            "Socrate è un uomo. Frase non supportata.",
            SourceLanguage::It,
        )
        .expect("parse with diagnostics");
        assert!(!a.complete && !b.complete);
        let comparison = compare(&a, &b).expect("comparison succeeds");
        assert_eq!(comparison.status, ComparisonStatus::Unresolved);
        assert!(comparison.only_a.is_empty() && comparison.only_b.is_empty());
        assert!(!comparison.grounded);
    }
}
