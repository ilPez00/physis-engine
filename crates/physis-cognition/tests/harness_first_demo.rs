//! The first measurable Harness demo (P3/Track C): experience compilation
//! end to end, with counted model calls.
//!
//! NOVEL → SOLVE ONCE → compile → verify → promote → REPLAY FREE → GENERALIZE
//! → answer a symbol the model never saw → abstain on an unresolvable symbol
//! → abstain on a world change. Every step asserts a number or a typed
//! refusal; nothing here sleeps or asserts a tautology.
//!
//! Step 4 is what separates this demo from a lookup table: `gamma` was never part
//! of the expensive solve, and its path is read from the world rather than
//! replayed from the compiled example. Before generalization landed this demo
//! replayed the same query it had solved, which is memoization evidence only.
//!
//! Gate: cargo test -p physis-cognition --test harness_first_demo

use std::cell::Cell;
use std::collections::BTreeMap;

use physis_cognition::reflex::control::ReflexControl;
use physis_cognition::reflex::control::{select, Interrupt, SelectContext};
use physis_cognition::reflex::{
    compile_from_resolution, generalize, Abstain, Action, Case, Expected, ProcedureState, Query,
    QueryKind, ReplayOutcome, ResolutionRecord, WorldView,
};

/// The world the demo answers against: two symbols resolve, `omega` does not,
/// revision 7.
struct DemoWorld {
    files: BTreeMap<String, String>,
    revision: Option<u64>,
}

impl DemoWorld {
    fn new(revision: u64) -> Self {
        let mut files = BTreeMap::new();
        files.insert("alpha".to_string(), "src/alpha.rs".to_string());
        // `gamma` exists in the world and is NEVER solved by the model: the only
        // way to answer it is to read the world, which is what generalization
        // has to do.
        files.insert("gamma".to_string(), "src/gamma.rs".to_string());
        Self {
            files,
            revision: Some(revision),
        }
    }
}

impl WorldView for DemoWorld {
    fn file_for_symbol(&self, symbol: &str) -> Option<String> {
        self.files.get(symbol).cloned()
    }
    fn callers_of(&self, _symbol: &str) -> Option<Vec<String>> {
        None
    }
    fn revision(&self) -> Option<u64> {
        self.revision
    }
}

/// The scripted "expensive" resolver. One call = one model round-trip.
fn model_resolve(world: &DemoWorld, calls: &Cell<u32>, query: &Query) -> ResolutionRecord {
    calls.set(calls.get() + 1);
    let value = world
        .file_for_symbol(&query.symbol)
        .expect("the demo world knows this symbol");
    ResolutionRecord {
        query: query.clone(),
        value,
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: query.symbol.clone(),
        },
    }
}

#[test]
fn novel_task_compiles_into_a_free_replay_and_abstains_on_the_look_alike() {
    let world = DemoWorld::new(7);
    let calls = Cell::new(0u32);
    let novel = Query::new(QueryKind::ResolveSymbol, "alpha");

    // 1. NOVEL: the model solves it exactly once.
    let record = model_resolve(&world, &calls, &novel);
    let novel_calls = calls.get();
    assert_eq!(novel_calls, 1, "the novel task must cost one model call");

    // 2. compile → verify → promote. Verification is earned, not assumed.
    let mut tree = physis_cognition::reflex::ReflexTree::new();
    let procedure = compile_from_resolution(&record, "demo:trace:1").expect("compiles");
    let held_out = vec![Case {
        query: novel.clone(),
        expected: Expected::Value("src/alpha.rs".to_string()),
    }];
    let version = tree
        .promote(procedure.clone(), &held_out, &world)
        .expect("the held-out case verifies");
    assert_eq!(version, 1);

    // 3. REPLAY FREE: same query, zero additional model calls, receipt says 0.
    let replay_calls_before = calls.get();
    let outcome = tree.try_replay_recorded(&novel, &world);
    match &outcome {
        ReplayOutcome::Solved {
            value,
            procedure_version,
            ..
        } => {
            assert_eq!(value, "src/alpha.rs");
            assert_eq!(*procedure_version, 1);
        }
        other => panic!("the familiar query must replay, got {other:?}"),
    }
    let replay_delta = calls.get() - replay_calls_before;
    assert_eq!(replay_delta, 0, "a replay must cost zero model calls");
    let receipt = tree.receipts().back().expect("a replay leaves a receipt");
    assert_eq!(receipt.model_calls, 0);
    assert_eq!(receipt.procedure_version, 1);

    // 4. GENERALIZE: one resolution of `alpha` widens to the whole kind, but only
    // after TWO held-out symbols verify it. `gamma` is the independent case and
    // the model has never seen it.
    let candidate = generalize(&procedure);
    assert_eq!(
        candidate.state,
        ProcedureState::Proposed,
        "a generalization is a candidate until cases verify it"
    );
    let general_cases = vec![
        Case {
            query: Query::new(QueryKind::ResolveSymbol, "gamma"),
            expected: Expected::Value("src/gamma.rs".to_string()),
        },
        Case {
            query: Query::new(QueryKind::ResolveSymbol, "omega"),
            expected: Expected::Abstains,
        },
    ];
    let general_version = tree
        .promote(candidate, &general_cases, &world)
        .expect("two held-out symbols verify the generalization");
    assert_eq!(general_version, 1);

    let unseen = Query::new(QueryKind::ResolveSymbol, "gamma");
    let before_general = calls.get();
    match tree.try_replay_recorded(&unseen, &world) {
        ReplayOutcome::Solved {
            value,
            procedure_id,
            procedure_version,
        } => {
            assert_eq!(
                value, "src/gamma.rs",
                "gamma was never solved by the model: the answer must come from the world"
            );
            assert!(procedure_id.ends_with(":general"), "{procedure_id}");
            assert_eq!(procedure_version, general_version);
        }
        other => panic!("a generalized procedure must answer gamma, got {other:?}"),
    }
    let general_delta = calls.get() - before_general;
    assert_eq!(
        general_delta, 0,
        "the unseen symbol must cost zero model calls"
    );

    // 5. PRECONDITION: a symbol the world cannot resolve is a typed refusal, never
    // a fabricated path — and still no model call.
    let absent = Query::new(QueryKind::ResolveSymbol, "omega");
    let before_absent = calls.get();
    match tree.try_replay_recorded(&absent, &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::PreconditionFalse,
            ..
        } => {}
        other => panic!("an unresolvable symbol must abstain PreconditionFalse, got {other:?}"),
    }
    assert_eq!(
        calls.get() - before_absent,
        0,
        "a precondition refusal must not call the model"
    );

    // 6. WORLD CHANGE: the stale answer is refused, with both revisions named.
    let moved = DemoWorld::new(8);
    let outcome = tree.try_replay_recorded(&novel, &moved);
    match &outcome {
        ReplayOutcome::Abstained {
            reason: Abstain::RevisionChanged { recorded, current },
            ..
        } => {
            assert_eq!(*recorded, 7);
            assert_eq!(*current, Some(8));
        }
        other => panic!("a moved world must abstain RevisionChanged, got {other:?}"),
    }
    assert_eq!(
        calls.get(),
        1,
        "no step after the novel solve called the model"
    );

    // 7. SELECTION agrees with replay at both tiers: the exact procedure wins for
    // the symbol it was compiled for, the generalized one answers the rest.
    let selection = select(
        &tree,
        &ReflexControl::new(),
        &novel,
        SelectContext {
            step: 0,
            revision: Some(7),
        },
    );
    match selection {
        physis_cognition::reflex::control::Selection::Selected {
            procedure_version,
            reason,
            ..
        } => {
            assert_eq!(procedure_version, 1);
            assert!(reason.contains("child"), "{reason}");
        }
        other => panic!("selection must pick the verified procedure, got {other:?}"),
    }
    let general_selection = select(
        &tree,
        &ReflexControl::new(),
        &unseen,
        SelectContext {
            step: 0,
            revision: Some(7),
        },
    );
    match general_selection {
        physis_cognition::reflex::control::Selection::Selected {
            procedure_version,
            reason,
            ..
        } => {
            assert_eq!(procedure_version, general_version);
            assert!(reason.contains("parent"), "{reason}");
        }
        other => panic!("selection must fall back to the generalized procedure, got {other:?}"),
    }

    // The measured summary — printed so a reader sees the numbers, not prose.
    println!(
        "HARNESS DEMO: model_calls_novel={novel_calls} model_calls_replay_delta={replay_delta} \
         model_calls_unseen_symbol(gamma)={general_delta} model_calls_total={} \
         abstentions=[PreconditionFalse(omega), \
         RevisionChanged{{recorded:7,current:8}}] receipts={}",
        calls.get(),
        tree.receipts().len()
    );
    assert_eq!(novel_calls, 1);
    assert_eq!(replay_delta, 0);
    assert_eq!(general_delta, 0);
    assert_eq!(calls.get(), 1);
}

/// The guard cannot write: an unsupported action fails the run before any step.
#[test]
fn the_guarded_run_refuses_a_write_action() {
    let world = DemoWorld::new(7);
    let plan = vec![Action::Unsupported {
        op: "write_file".into(),
    }];
    let mut check = |_step: u32| None;
    let outcome =
        physis_cognition::reflex::control::run_guarded(&plan, "alpha", &world, &mut check);
    match outcome {
        physis_cognition::reflex::control::GuardedOutcome::Failed { after_steps, .. } => {
            assert_eq!(after_steps, 0, "nothing may run for a write action");
        }
        other => panic!("a write action must fail the guarded run, got {other:?}"),
    }
    // And a read plan interrupted between steps reports how far it got.
    let plan = vec![
        Action::ResolveSymbolToFile {
            symbol: "alpha".into(),
        },
        Action::ResolveSymbolToFile {
            symbol: "alpha".into(),
        },
    ];
    let mut check = |step: u32| {
        if step == 1 {
            Some(Interrupt::External)
        } else {
            None
        }
    };
    let outcome =
        physis_cognition::reflex::control::run_guarded(&plan, "alpha", &world, &mut check);
    match outcome {
        physis_cognition::reflex::control::GuardedOutcome::Interrupted {
            after_steps,
            reason,
        } => {
            assert_eq!(after_steps, 1);
            assert_eq!(reason, Interrupt::External);
        }
        other => panic!("expected interruption after one step, got {other:?}"),
    }
}
