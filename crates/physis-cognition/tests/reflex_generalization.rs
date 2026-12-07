//! Generalization beyond the compiled example — the gap the Harness plan names
//! as the highest-value one (no typed preconditions, no generalization).
//!
//! A procedure derived from ONE resolution must answer a symbol it never saw,
//! using the world's answer and zero model calls; a symbol the world cannot
//! resolve must be refused with a typed precondition, never a guess; and the
//! exact procedure must still win for the symbol it was compiled for.
//!
//! Gate: cargo test -p physis-cognition --test reflex_generalization

use std::cell::Cell;
use std::collections::BTreeMap;

use physis_cognition::reflex::{
    compile_from_resolution, generalize, Abstain, Action, Case, Expected, ProcedureState, Query,
    QueryKind, ReflexTree, ReplayOutcome, ResolutionRecord, WorldView,
};

/// A world big enough to generalize over: two symbols resolve, `beta` does not.
struct World {
    files: BTreeMap<&'static str, &'static str>,
    revision: Option<u64>,
}

impl World {
    fn at(revision: u64) -> Self {
        Self {
            files: BTreeMap::from([("alpha", "src/alpha.rs"), ("gamma", "src/gamma.rs")]),
            revision: Some(revision),
        }
    }
}

impl WorldView for World {
    fn file_for_symbol(&self, symbol: &str) -> Option<String> {
        self.files.get(symbol).map(|path| (*path).to_string())
    }
    fn callers_of(&self, _symbol: &str) -> Option<Vec<String>> {
        None
    }
    fn revision(&self) -> Option<u64> {
        self.revision
    }
}

/// The only expensive step in these tests: one model round-trip, counted.
fn resolve_once(world: &World, calls: &Cell<u32>, symbol: &str) -> ResolutionRecord {
    calls.set(calls.get() + 1);
    ResolutionRecord {
        query: Query::new(QueryKind::ResolveSymbol, symbol),
        value: world
            .file_for_symbol(symbol)
            .expect("the fixture world knows this symbol"),
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: symbol.to_string(),
        },
    }
}

/// One resolution of `alpha`, generalized, then promoted on TWO held-out
/// symbols — `gamma` was never part of the expensive solve, and `beta` is the
/// look-alike the world cannot resolve. Neither is the source query: a
/// generalized procedure needs both polarities, and neither may be the case its
/// derivation already answered.
fn promoted_generalization(
    world: &World,
    calls: &Cell<u32>,
) -> (ReflexTree, u32, ResolutionRecord) {
    let record = resolve_once(world, calls, "alpha");
    let exact = compile_from_resolution(&record, "trace:1").expect("compiles");
    let general = generalize(&exact);
    let mut tree = ReflexTree::new();
    let cases = vec![
        Case {
            query: Query::new(QueryKind::ResolveSymbol, "gamma"),
            expected: Expected::Value("src/gamma.rs".to_string()),
        },
        Case {
            query: Query::new(QueryKind::ResolveSymbol, "beta"),
            expected: Expected::Abstains,
        },
    ];
    let version = tree
        .promote(general, &cases, world)
        .expect("two held-out symbols verify the generalization");
    (tree, version, record)
}

#[test]
fn a_generalized_procedure_answers_a_symbol_it_never_saw_with_zero_model_calls() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (mut tree, version, _) = promoted_generalization(&world, &calls);
    assert_eq!(
        calls.get(),
        1,
        "the source resolution is the only model call"
    );

    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    match tree.try_replay_recorded(&unseen, &world) {
        ReplayOutcome::Solved {
            value,
            procedure_id,
            procedure_version,
        } => {
            assert_eq!(
                value, "src/gamma.rs",
                "the answer must come from the world, never from the compiled example"
            );
            assert!(procedure_id.ends_with(":general"), "{procedure_id}");
            assert_eq!(procedure_version, version);
        }
        other => panic!("a generalized procedure must answer gamma, got {other:?}"),
    }
    assert_eq!(calls.get(), 1, "replay must cost zero model calls");
    let receipt = tree.receipts().back().expect("a replay leaves a receipt");
    assert_eq!(receipt.model_calls, 0);
    assert_eq!(receipt.abstain, None);
}

#[test]
fn the_symbol_the_world_cannot_resolve_is_a_typed_precondition_failure() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = promoted_generalization(&world, &calls);

    let absent = Query::new(QueryKind::ResolveSymbol, "beta");
    match tree.try_replay_recorded(&absent, &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::PreconditionFalse,
            ..
        } => {}
        other => panic!("beta is not in the world: expected PreconditionFalse, got {other:?}"),
    }
    assert_eq!(calls.get(), 1, "a refusal must not call the model");
    let receipt = tree.receipts().back().expect("a refusal leaves a receipt");
    assert_eq!(receipt.model_calls, 0);
    assert_eq!(receipt.abstain, Some(Abstain::PreconditionFalse));
}

#[test]
fn an_exact_trigger_still_beats_the_generalization() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (mut tree, _, record) = promoted_generalization(&world, &calls);
    let exact = compile_from_resolution(&record, "trace:1").expect("compiles");
    let exact_id = exact.id.clone();
    tree.promote(
        exact,
        &[Case {
            query: Query::new(QueryKind::ResolveSymbol, "alpha"),
            expected: Expected::Value("src/alpha.rs".to_string()),
        }],
        &world,
    )
    .expect("the exact procedure verifies on its own symbol");

    let alpha = Query::new(QueryKind::ResolveSymbol, "alpha");
    match tree.try_replay_recorded(&alpha, &world) {
        ReplayOutcome::Solved { procedure_id, .. } => {
            assert_eq!(
                procedure_id, exact_id,
                "the exact procedure must answer first"
            );
            assert!(!procedure_id.contains(":general"), "{procedure_id}");
        }
        other => panic!("alpha must replay through its exact procedure, got {other:?}"),
    }
}

#[test]
fn generalization_without_held_out_cases_is_refused() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let record = resolve_once(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "trace:1").expect("compiles"));
    assert_eq!(general.state, ProcedureState::Proposed);

    let mut tree = ReflexTree::new();
    let refused = tree
        .promote(general, &[], &world)
        .expect_err("promotion without evidence must be refused");
    assert!(!refused.passed);
    assert!(
        refused.failures[0].contains("no held-out cases"),
        "{:?}",
        refused.failures
    );
    // Nothing was admitted, so nothing answers a new symbol.
    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    assert!(!matches!(
        tree.try_replay(&unseen, &world),
        ReplayOutcome::Solved { .. }
    ));
}

#[test]
fn a_generalization_that_reproduces_the_wrong_path_is_not_promoted() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let record = resolve_once(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "trace:1").expect("compiles"));

    let mut tree = ReflexTree::new();
    let refused = tree
        .promote(
            general,
            &[Case {
                query: Query::new(QueryKind::ResolveSymbol, "gamma"),
                expected: Expected::Value("src/elsewhere.rs".to_string()),
            }],
            &world,
        )
        .expect_err("a held-out case the procedure cannot reproduce must refuse promotion");
    assert!(!refused.passed);
    assert!(
        refused.failures.iter().any(|f| f.contains("gamma")),
        "{:?}",
        refused.failures
    );
    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    assert!(!matches!(
        tree.try_replay(&unseen, &world),
        ReplayOutcome::Solved { .. }
    ));
}

#[test]
fn a_generalization_is_invalidated_by_a_world_change() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = promoted_generalization(&world, &calls);

    let moved = World::at(8);
    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    match tree.try_replay_recorded(&unseen, &moved) {
        ReplayOutcome::Abstained {
            reason: Abstain::RevisionChanged { recorded, current },
            ..
        } => {
            assert_eq!(recorded, 7);
            assert_eq!(current, Some(8));
        }
        other => panic!("a moved world must invalidate the generalization, got {other:?}"),
    }
    assert_eq!(calls.get(), 1);
}

#[test]
fn a_revoked_generalization_falls_back_to_a_typed_refusal() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = promoted_generalization(&world, &calls);
    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    // Learn the generalization's id from the receipt of a real replay, rather
    // than reaching into the tree's internals.
    let general_id = match tree.try_replay_recorded(&unseen, &world) {
        ReplayOutcome::Solved { procedure_id, .. } => procedure_id,
        other => panic!("the generalization must answer before it is revoked, got {other:?}"),
    };
    tree.revoke(
        &general_id,
        "the world stopped matching the learned condition",
    );

    match tree.try_replay_recorded(&unseen, &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::TriggerMiss,
            ..
        } => {}
        other => panic!("a revoked generalization must refuse, got {other:?}"),
    }
    assert_eq!(calls.get(), 1, "a refusal must not call the model");
}

#[test]
fn a_generalization_answers_only_its_own_kind() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let (tree, _, _) = promoted_generalization(&world, &calls);

    let other_kind = Query::new(QueryKind::ListCallers, "gamma");
    assert_eq!(
        tree.try_replay(&other_kind, &world),
        ReplayOutcome::Miss,
        "a ResolveSymbol generalization must never answer ListCallers"
    );
}

#[test]
fn generalizing_a_generalized_procedure_changes_nothing() {
    let world = World::at(7);
    let calls = Cell::new(0u32);
    let record = resolve_once(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "trace:1").expect("compiles"));
    assert_eq!(generalize(&general), general);
}
