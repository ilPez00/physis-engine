//! S1d acceptance tests: real ASPIC+ evaluations over synthetic theories.

use physis_argumentation::{
    argue, evaluate, what_changes_if, why_not, Change, ConclusionStatus, PremiseKind, Semantics,
    Theory,
};
use std::collections::BTreeSet;

fn tweety() -> Theory {
    Theory::new()
        .ordinary_premise("penguin")
        .strict_rule("s1", vec!["penguin".into()], "bird")
        .strict_rule("s2", vec!["penguin".into()], "-flies")
        .defeasible_rule("d1", vec!["bird".into()], "flies")
        .classical_negation(true)
}

#[test]
fn tweety_penguin_does_not_fly() {
    let theory = tweety();
    let flies = argue(&theory, "flies").expect("evaluates");
    assert!(!flies.is_accepted(), "penguin must not defeasibly fly");
    let not_flies = argue(&theory, "-flies").expect("evaluates");
    assert!(
        not_flies.is_accepted(),
        "strict penguin rule must win: {:?}",
        not_flies.status
    );
    assert_eq!(flies.verdict.receipt.model_calls, 0);
    assert!(!flies.verdict.extensions.is_empty());
}

#[test]
fn strict_chain_derives_the_tail() {
    let theory = Theory::new()
        .ordinary_premise("p")
        .strict_rule("s1", vec!["p".into()], "q")
        .strict_rule("s2", vec!["q".into()], "r");
    assert_eq!(
        argue(&theory, "r").expect("evaluates").status,
        ConclusionStatus::Accepted
    );
    assert_eq!(
        argue(&theory, "p").expect("evaluates").status,
        ConclusionStatus::Accepted
    );
}

#[test]
fn symmetric_rebut_leaves_both_undecided() {
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true);
    let q = argue(&theory, "q").expect("evaluates");
    assert_ne!(q.status, ConclusionStatus::Accepted);
    let why = why_not(&theory, "q").expect("evaluates");
    assert!(
        !why.attacking_arguments.is_empty(),
        "a rebut must name an attacker: {why:?}"
    );
}

#[test]
fn preferred_symmetric_rebut_yields_two_maximal_extensions() {
    // Anchored by the PyArg oracle comparison (RECEIPT-PREFERRED.md): under
    // preferred semantics the symmetric rebut is two maximal admissible sets,
    // so p is sceptically accepted while q and -q are each accepted only in
    // one extension.
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true);
    let verdict = evaluate(&theory, Semantics::Preferred).expect("evaluates");
    assert_eq!(
        verdict.extensions.len(),
        2,
        "symmetric rebut must have two preferred extensions: {:?}",
        verdict.extensions
    );
    for ext in &verdict.extensions {
        assert!(ext.accepted.contains("p"), "p is in every extension");
        assert!(
            ext.accepted.contains("q") != ext.accepted.contains("-q"),
            "each extension accepts exactly one side: {:?}",
            ext.accepted
        );
    }
    let sceptical = verdict.accepted();
    assert!(sceptical.contains("p"), "p is sceptically accepted");
    assert!(!sceptical.contains("q") && !sceptical.contains("-q"));
    assert_eq!(verdict.receipt.model_calls, 0);
}

#[test]
fn stable_and_semistable_keep_the_two_maximal_extensions() {
    // Anchored by the PyArg oracle comparison (RECEIPT-SEMANTICS.md): on this
    // framework stable and semi-stable coincide with preferred, so the same
    // two maximal extensions must come back. The fixtures do not separate the
    // three semantics — this pins agreement, not a discriminating difference.
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true);
    for semantics in [Semantics::Stable, Semantics::SemiStable] {
        let verdict = evaluate(&theory, semantics).expect("evaluates");
        assert_eq!(
            verdict.extensions.len(),
            2,
            "{semantics:?} must give two extensions: {:?}",
            verdict.extensions
        );
        for ext in &verdict.extensions {
            assert!(ext.accepted.contains("p"), "p is in every extension");
            assert!(
                ext.accepted.contains("q") != ext.accepted.contains("-q"),
                "each extension accepts exactly one side: {:?}",
                ext.accepted
            );
        }
        let sceptical = verdict.accepted();
        assert!(sceptical.contains("p"), "{semantics:?}: p is sceptical");
        assert!(!sceptical.contains("q") && !sceptical.contains("-q"));
        assert_eq!(verdict.receipt.model_calls, 0);
    }
}

#[test]
fn complete_semantics_admits_the_bare_premise_set_too() {
    // The first discriminating row in the oracle family (RECEIPT-COMPLETE.md):
    // on the symmetric rebut, complete = {{p}, {p,q}, {p,-q}} while preferred =
    // {{p,q}, {p,-q}}. The extra extension is the fixpoint {p}: it defends
    // nothing outside itself and is not maximal, so it is complete but not
    // preferred. A semantics collapsed to preferred would return 2 here, and
    // one collapsed to grounded would return 1.
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true);
    let complete = evaluate(&theory, Semantics::Complete).expect("evaluates");
    assert_eq!(
        complete.extensions.len(),
        3,
        "complete must add the non-maximal fixpoint {{p}}: {:?}",
        complete.extensions
    );
    assert_eq!(
        evaluate(&theory, Semantics::Preferred)
            .expect("evaluates")
            .extensions
            .len(),
        2,
        "preferred drops the non-maximal fixpoint"
    );
    let bare = complete
        .extensions
        .iter()
        .find(|e| !e.accepted.contains("q") && !e.accepted.contains("-q"))
        .expect("one extension accepts neither side");
    assert_eq!(
        bare.accepted.iter().cloned().collect::<Vec<_>>(),
        vec!["p".to_string()],
        "the extra complete extension is exactly the premise argument"
    );
    assert_eq!(complete.receipt.model_calls, 0);
    // Sceptical acceptance over complete is still just the premise.
    let sceptical = complete.accepted();
    assert!(sceptical.contains("p"));
    assert!(!sceptical.contains("q") && !sceptical.contains("-q"));
}

#[test]
fn preference_flips_the_rebut() {
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .rule_preference("d2", "d1")
        .classical_negation(true);
    let not_q = argue(&theory, "-q").expect("evaluates");
    assert!(
        not_q.is_accepted(),
        "preferred d2 must win: {:?}",
        not_q.status
    );
}

#[test]
fn what_changes_if_adding_a_counter_premise_loses_flies() {
    let theory = Theory::new()
        .ordinary_premise("bird")
        .defeasible_rule("d1", vec!["bird".into()], "flies")
        .classical_negation(true);
    assert!(argue(&theory, "flies").expect("evaluates").is_accepted());
    let delta = what_changes_if(
        &theory,
        Change::AddPremise {
            formula: "-flies".into(),
            kind: PremiseKind::Ordinary,
        },
    )
    .expect("evaluates");
    assert!(
        delta.lost_accepted.iter().any(|d| d.conclusion == "flies"),
        "adding -flies must lose flies: {delta:?}"
    );
}

#[test]
fn unknown_conclusion_is_not_derived_never_accepted() {
    let theory = tweety();
    let status = argue(&theory, "swims").expect("evaluates").status;
    assert_eq!(status, ConclusionStatus::NotDerived);
    let why = why_not(&theory, "swims").expect("evaluates");
    assert!(why.attacking_arguments.is_empty());
}

#[test]
fn cycles_terminate_and_do_not_accept_their_cycle() {
    let theory = Theory::new()
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["q".into()], "p");
    let verdict = evaluate(&theory, Semantics::Grounded).expect("terminates");
    assert_eq!(verdict.receipt.arguments, 0, "no seed, no argument");
    assert!(!argue(&theory, "q").expect("evaluates").is_accepted());
}

#[test]
fn undercut_names_the_rule() {
    let theory = Theory::new()
        .ordinary_premise("p")
        .ordinary_premise("-d1")
        .named_defeasible_rule("d1", "d1", vec!["p".into()], "q")
        .classical_negation(true);
    let q = argue(&theory, "q").expect("evaluates");
    assert!(!q.is_accepted(), "undercut rule must block q");
    let why = why_not(&theory, "q").expect("evaluates");
    assert!(
        !why.attacking_arguments.is_empty(),
        "undercut must name an attacker: {why:?}"
    );
}

#[test]
fn receipt_is_observed_and_zero_model_calls() {
    let verdict = evaluate(&tweety(), Semantics::Grounded).expect("evaluates");
    assert_eq!(verdict.receipt.model_calls, 0);
    assert_eq!(
        verdict.receipt.evidence,
        physis_argumentation::EvidenceKind::Observed
    );
    assert!(verdict.receipt.arguments >= 3);
}

#[test]
fn theory_and_verdict_round_trip_through_json() {
    let theory = tweety();
    let json = serde_json::to_string(&theory).expect("serialises");
    let back: Theory = serde_json::from_str(&json).expect("deserialises");
    assert_eq!(theory.premises, back.premises);
    let verdict = evaluate(&theory, Semantics::Preferred).expect("evaluates");
    let vjson = serde_json::to_string(&verdict).expect("serialises");
    assert!(vjson.contains("receipt"));
}

/// The four canonical fixtures, in the order the oracle dumps use.
fn oracle_fixtures() -> Vec<(&'static str, Theory)> {
    vec![
        ("tweety", tweety()),
        (
            "symmetric_rebut",
            Theory::new()
                .ordinary_premise("p")
                .defeasible_rule("d1", vec!["p".into()], "q")
                .defeasible_rule("d2", vec!["p".into()], "-q")
                .classical_negation(true),
        ),
        (
            "preferred_rebut",
            Theory::new()
                .ordinary_premise("p")
                .defeasible_rule("d1", vec!["p".into()], "q")
                .defeasible_rule("d2", vec!["p".into()], "-q")
                .rule_preference("d2", "d1")
                .classical_negation(true),
        ),
        (
            "undercut",
            Theory::new()
                .ordinary_premise("p")
                .ordinary_premise("-d1")
                .named_defeasible_rule("d1", "d1", vec!["p".into()], "q")
                .classical_negation(true),
        ),
        // Appended 2026-11-21: the first fixture where ideal and eager differ
        // (RECEIPT-EAGER-IDEAL-SPLIT.md). `k` is a contrary of the premise the
        // argument deriving `k` depends on, so that argument attacks itself and
        // can never be accepted — a dangling argument that only one of the two
        // preferred extensions can reach.
        ("dangling_self_attack", dangling_self_attack()),
    ]
}

fn dangling_self_attack() -> Theory {
    Theory::new()
        .ordinary_premise("p0")
        .ordinary_premise("p1")
        .ordinary_premise("pa")
        .defeasible_rule("d0", vec!["p0".into()], "c")
        .defeasible_rule("d1", vec!["p1".into()], "k")
        .defeasible_rule("d2", vec!["p0".into()], "-c")
        .classical_negation(true)
        .contrary("p1", "k")
        .contrary("p1", "c")
}

#[test]
fn ideal_and_eager_divide_the_two_cycle() {
    // Second discriminating row in the oracle family (RECEIPT-IDEAL-EAGER.md):
    // on the symmetric rebut both unique-extension semantics return a SINGLE
    // extension {p}, while preferred returns 2 and complete 3. An engine that
    // collapsed ideal or eager into preferred would return 2 here; one that
    // collapsed them into complete would return 3. PyArg 2.0.2 agrees on all
    // four fixtures (`pyarg-ideal.json`, `pyarg-eager.json`).
    let theory = Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true);
    for semantics in [Semantics::Ideal, Semantics::Eager] {
        let verdict = evaluate(&theory, semantics).expect("evaluates");
        assert_eq!(
            verdict.extensions.len(),
            1,
            "{semantics:?} must be single-extension: {:?}",
            verdict.extensions
        );
        assert_eq!(
            verdict.extensions[0]
                .accepted
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["p".to_string()],
            "{semantics:?} must stop at the premise set"
        );
        assert_eq!(verdict.receipt.model_calls, 0);
    }
    assert_eq!(
        evaluate(&theory, Semantics::Preferred)
            .expect("evaluates")
            .extensions
            .len(),
        2,
        "the dividing counter: ideal/eager are strict subsets of preferred"
    );
}

#[test]
fn ideal_sits_inside_every_preferred_and_eager_inside_every_semistable() {
    // The containment rules the two unique-extension semantics are actually
    // defined by: ideal is the maximal admissible subset of EVERY preferred
    // extension, eager the maximal admissible subset of EVERY semi-stable one
    // (Caminada 2007; Dung, Mancarella & Toni 2007 for ideal).
    //
    // This test previously asserted "eager sits inside every complete
    // extension" instead. That holds on the four canonical fixtures only
    // because eager and ideal coincide there; `dangling_self_attack` falsifies
    // it (eager contains `c`, which the complete extension `{p0,pa,-c}` does
    // not), and the oracle comparison caught it — see
    // RECEIPT-EAGER-IDEAL-SPLIT.md. Semi-stable extensions are preferred, not
    // complete, so the corrected rule is checked here.
    for (name, theory) in oracle_fixtures() {
        let ideal = evaluate(&theory, Semantics::Ideal).expect("evaluates");
        let eager = evaluate(&theory, Semantics::Eager).expect("evaluates");
        let preferred = evaluate(&theory, Semantics::Preferred).expect("evaluates");
        let semistable = evaluate(&theory, Semantics::SemiStable).expect("evaluates");

        assert_eq!(
            ideal.extensions.len(),
            1,
            "{name}: ideal is single-extension"
        );
        assert_eq!(
            eager.extensions.len(),
            1,
            "{name}: eager is single-extension"
        );
        let ideal_set = &ideal.extensions[0].accepted;
        let eager_set = &eager.extensions[0].accepted;

        for ext in &preferred.extensions {
            assert!(
                ideal_set.is_subset(&ext.accepted),
                "{name}: ideal {ideal_set:?} must sit inside every preferred extension {:?}",
                ext.accepted
            );
        }
        for ext in &semistable.extensions {
            assert!(
                eager_set.is_subset(&ext.accepted),
                "{name}: eager {eager_set:?} must sit inside every semi-stable extension {:?}",
                ext.accepted
            );
        }
        assert!(
            ideal_set.is_subset(eager_set),
            "{name}: ideal {ideal_set:?} must sit inside eager {eager_set:?} \
             (semi-stable extensions are preferred, so their intersection is smaller)"
        );
    }
}

#[test]
fn eager_strictly_exceeds_ideal_when_one_branch_outranges_the_other() {
    // The first discriminating row for the two unique-extension semantics, and
    // the reason `dangling_self_attack` exists: on it ideal is a STRICT,
    // NON-EMPTY subset of eager. Two preferred extensions (`c` / `-c`) whose
    // ranges differ, because only the `c` branch attacks the dangling
    // self-attacking argument; semi-stable keeps just the `c` branch, so eager
    // is that branch while ideal stops at the shared premises.
    //
    // PyArg 2.0.2 agrees on all five semantics and on all six defeat edges
    // (`pyarg-eager-ideal-split.json`, `pyarg_eager_ideal_split.py`), so this
    // is engine behaviour pinned against an independent implementation, not a
    // shape invented here.
    let theory = dangling_self_attack();
    let ideal = evaluate(&theory, Semantics::Ideal).expect("evaluates");
    let eager = evaluate(&theory, Semantics::Eager).expect("evaluates");
    let preferred = evaluate(&theory, Semantics::Preferred).expect("evaluates");
    let semistable = evaluate(&theory, Semantics::SemiStable).expect("evaluates");
    let complete = evaluate(&theory, Semantics::Complete).expect("evaluates");

    assert_eq!(ideal.extensions.len(), 1, "ideal is single-extension");
    assert_eq!(eager.extensions.len(), 1, "eager is single-extension");
    assert_eq!(
        preferred.extensions.len(),
        2,
        "the split needs two preferred extensions: {:?}",
        preferred.extensions
    );
    assert_eq!(
        semistable.extensions.len(),
        1,
        "differing ranges must leave one semi-stable extension: {:?}",
        semistable.extensions
    );

    let ideal_set = &ideal.extensions[0].accepted;
    let eager_set = &eager.extensions[0].accepted;
    assert_eq!(
        ideal_set.iter().cloned().collect::<Vec<_>>(),
        vec!["p0".to_string(), "pa".to_string()],
        "ideal stops at the premises even though the premises are admissible"
    );
    assert_eq!(
        eager_set.iter().cloned().collect::<Vec<_>>(),
        vec!["c".to_string(), "p0".to_string(), "pa".to_string()],
        "eager takes the branch whose range covers the dangling argument"
    );
    assert!(
        !ideal_set.is_empty() && ideal_set.is_subset(eager_set) && ideal_set != eager_set,
        "ideal {ideal_set:?} must be a strict, non-empty subset of eager {eager_set:?}"
    );

    // The falsified rule, pinned: eager is NOT inside every complete extension.
    assert!(
        complete
            .extensions
            .iter()
            .any(|ext| !eager_set.is_subset(&ext.accepted)),
        "at least one complete extension must exclude the eager set: {:?}",
        complete.extensions
    );
    assert_eq!(eager.receipt.model_calls, 0);
    assert_eq!(ideal.receipt.model_calls, 0);
}

#[test]
fn admissible_is_a_powerset_family_not_a_single_extension() {
    // Fifth oracle leg (RECEIPT-ADMISSIBLE.md). `Semantics::Admissible` is
    // powerset-valued: every conflict-free, self-defending subset is an
    // answer, so the family has 8/6/4/4/12 members on the five fixtures below.
    // PyArg 2.0.2 `get_admissible_sets` returns the SAME FAMILY on all five
    // (`pyarg-admissible.json`, `pyarg_admissible.py`); the row is equality,
    // measured, not the containment rule the next-task note expected.
    let expected: [usize; 5] = [8, 6, 4, 4, 12];
    let fixtures = oracle_fixtures();
    assert_eq!(
        fixtures.len(),
        expected.len(),
        "fixtures and counts must pair"
    );
    for ((name, theory), want) in fixtures.iter().zip(expected) {
        let verdict = evaluate(theory, Semantics::Admissible).expect("evaluates");
        assert_eq!(
            verdict.extensions.len(),
            want,
            "{name}: admissible family size {:?}",
            verdict.extensions
        );
        assert_eq!(verdict.receipt.model_calls, 0);

        // The three definitions that make it admissible rather than preferred:
        // the empty set is admissible, the grounded extension is admissible,
        // and every admissible set sits inside SOME preferred extension (an
        // admissible set is never maximal, so it must not be reported alone).
        let family: Vec<BTreeSet<String>> = verdict
            .extensions
            .iter()
            .map(|e| e.accepted.clone())
            .collect();
        assert!(
            family.iter().any(|s| s.is_empty()),
            "{name}: the empty set must be admissible"
        );
        let grounded = evaluate(theory, Semantics::Grounded)
            .expect("evaluates")
            .extensions[0]
            .accepted
            .clone();
        assert!(
            family.contains(&grounded),
            "{name}: the grounded extension {grounded:?} is admissible by definition"
        );
        let preferred = evaluate(theory, Semantics::Preferred).expect("evaluates");
        for set in &family {
            assert!(
                preferred
                    .extensions
                    .iter()
                    .any(|ext| set.is_subset(&ext.accepted)),
                "{name}: admissible {set:?} must sit inside some preferred extension"
            );
        }
    }
}

#[test]
fn admissible_excludes_the_defeated_branch_and_the_undefended_premise() {
    // The discriminating negatives pinned by the oracle row: on
    // `preferred_rebut` the weaker rule's conclusion `q` is defeated, so no
    // admissible set contains it, while `-q` alone is admissible; on
    // `dangling_self_attack` the premise `p1` is attacked by an argument
    // nothing in the family can defend against, so it appears in NO admissible
    // set. A naive powerset-of-conflict-free-sets implementation fails both.
    let preferred_rebut = theory_from_fixtures("preferred_rebut");
    let family = |theory: &Theory| -> Vec<BTreeSet<String>> {
        evaluate(theory, Semantics::Admissible)
            .expect("evaluates")
            .extensions
            .iter()
            .map(|e| e.accepted.clone())
            .collect()
    };
    let sets = family(&preferred_rebut);
    assert!(
        sets.iter().all(|s| !s.contains("q")),
        "defeated `q` must appear in no admissible set: {sets:?}"
    );
    assert!(
        sets.iter().any(|s| s.len() == 1 && s.contains("-q")),
        "the undefeated `-q` branch must be admissible on its own: {sets:?}"
    );

    let sets = family(&dangling_self_attack());
    assert!(
        sets.iter().all(|s| !s.contains("p1")),
        "the dangling premise `p1` is defended by nothing and must appear in no admissible set: {sets:?}"
    );
    assert!(
        sets.iter().any(|s| s.contains("c")) && sets.iter().any(|s| s.contains("-c")),
        "both rebut branches must be admissible separately: {sets:?}"
    );
}

/// Look a fixture up by the name the oracle dumps use.
fn theory_from_fixtures(name: &str) -> Theory {
    oracle_fixtures()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| t)
        .unwrap_or_else(|| panic!("no fixture named {name}"))
}
