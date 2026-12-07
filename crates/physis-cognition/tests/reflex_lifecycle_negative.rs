//! Cross-module negative cases for the reflex lifecycle (P0-C2).
//!
//! The three halves of the reflex seam are each covered on their own:
//! `reflex.rs` covers promotion/replay/lifecycle, `reflex/control.rs` covers
//! selection/completion/retry, and `reflex_engine.rs` covers activation inside a
//! cascade. What none of them can show is that the halves AGREE — that a
//! procedure the lifecycle has taken out of service cannot reach the answer
//! through the *activation* path, that the refusal leaves evidence, and that the
//! expensive engine is asked exactly when the reflex declines.
//!
//! These are negative cases: every test asserts a refusal, a typed reason, a
//! count of zero, or a named receipt. Nothing here asserts a happy path that a
//! lookup table would also pass.
//!
//! Activation gap recorded by this audit: `ReflexEngine::choose` replays through
//! `try_replay_recorded` and never consults `ReflexControl`, so the retry-budget
//! and completion rules that `select()` enforces do NOT bind the activation
//! seam. `a_completed_procedure_still_answers_through_activation_gap` below pins
//! that divergence as a finding (it asserts today's behaviour and names the
//! card that would close it); the lifecycle states (`Revoked`, `Expired`,
//! `Demoted`, `Unverifiable`) DO bind, because `replay()` checks
//! `state.answers()`.
//!
//! Gate: cargo test -p physis-cognition --test reflex_lifecycle_negative

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use physis_cognition::reflex::control::{select, ReflexControl, SelectContext, Selection};
use physis_cognition::reflex::{
    compile_from_resolution, Action, Case, Expected, ProcedureState, Query, QueryKind, ReflexTree,
    ReplayOutcome, ResolutionRecord, WorldView,
};
use physis_cognition::reflex_engine::ReflexEngine;
use physis_cognition::{
    Capability, Cascade, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State,
};

/// The world every case replays against. `omega` is absent on purpose: it is the
/// symbol whose typed precondition fails.
struct DemoWorld {
    files: BTreeMap<String, String>,
    revision: Option<u64>,
}

impl DemoWorld {
    fn at(revision: u64) -> Self {
        let mut files = BTreeMap::new();
        files.insert("alpha".to_string(), "src/alpha.rs".to_string());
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

/// The escalation rung. It counts how often it had to be asked, which is the
/// only number that shows the reflex actually answered.
struct CountingEngine {
    calls: AtomicU32,
}

impl CountingEngine {
    fn new() -> Self {
        Self {
            calls: AtomicU32::new(0),
        }
    }

    fn calls(&self) -> u32 {
        self.calls.load(Ordering::Relaxed)
    }
}

impl DecisionEngine for CountingEngine {
    fn id(&self) -> &'static str {
        "counting:escalation"
    }

    fn cost_class(&self) -> u8 {
        33
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::Choose]
    }

    fn choose(
        &self,
        _state: &State,
        options: &[OptionCandidate],
    ) -> anyhow::Result<Option<Decision>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let first = options.first().expect("the cascade is asked with options");
        Ok(Some(Decision {
            selected: Some(first.id.clone()),
            probabilities: vec![(first.id.clone(), 0.9)],
            confidence: 0.9,
            backend: "counting:escalation".into(),
            latency_ms: 1,
        }))
    }

    fn score(&self, _state: &State, _criterion: &Criterion) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }

    fn check(&self, _state: &State, _proposition: &Proposition) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }
}

/// A tree holding one promoted procedure for `alpha`, plus the procedure id.
fn promoted_tree(world: &DemoWorld, symbol: &str) -> (ReflexTree, String) {
    let (tree, procedure) = promoted_tree_full(world, symbol, None);
    (tree, procedure.id)
}

/// The promoted procedure itself, cloned out before promotion, so a test can
/// hand the tree's own retry fields to `ReflexControl::record_failure` without
/// reaching into the tree.
fn promoted_tree_full(
    world: &DemoWorld,
    symbol: &str,
    retry: Option<(u32, u32)>,
) -> (ReflexTree, physis_cognition::reflex::Procedure) {
    let query = Query::new(QueryKind::ResolveSymbol, symbol);
    let record = ResolutionRecord {
        query: query.clone(),
        value: world
            .file_for_symbol(symbol)
            .expect("the fixture world resolves this symbol"),
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: symbol.to_string(),
        },
    };
    let mut procedure = compile_from_resolution(&record, "audit:trace:1").expect("compiles");
    if let Some((budget, cooldown)) = retry {
        procedure.retry_budget = budget;
        procedure.cooldown_steps = cooldown;
    }
    let cases = vec![Case {
        query,
        expected: Expected::Value(
            world
                .file_for_symbol(symbol)
                .expect("the fixture world resolves this symbol"),
        ),
    }];
    let mut tree = ReflexTree::new();
    tree.promote(procedure.clone(), &cases, world)
        .expect("the held-out case verifies");
    (tree, procedure)
}

fn state_for(subject: &str) -> State {
    State {
        description: "resolve the symbol".into(),
        refs: vec![subject.into()],
        metrics: BTreeMap::new(),
    }
}

fn options() -> Vec<OptionCandidate> {
    vec![
        OptionCandidate {
            id: "src/alpha.rs".into(),
            semantic_description: "alpha".into(),
            tags: vec![],
        },
        OptionCandidate {
            id: "src/gamma.rs".into(),
            semantic_description: "gamma".into(),
            tags: vec![],
        },
    ]
}

/// A cascade of exactly the two rungs under test: the reflex seam, then the
/// expensive engine.
fn cascade_over(
    tree: Arc<Mutex<ReflexTree>>,
    world: Arc<DemoWorld>,
    counting: Arc<CountingEngine>,
) -> Cascade {
    let reflex = Arc::new(ReflexEngine::new(QueryKind::ResolveSymbol, tree, world));
    Cascade::new(vec![reflex, counting], 0.8, 0.1)
}

// ---------------------------------------------------------------------------
// Negative case 1: revocation binds the activation path.
// ---------------------------------------------------------------------------

#[test]
fn a_revoked_procedure_never_answers_through_activation_and_the_receipt_says_why() {
    let world = Arc::new(DemoWorld::at(7));
    let (mut tree, id) = promoted_tree(&world, "alpha");
    tree.revoke(&id, "the world stopped matching the learned condition");
    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));

    let trace = cascade.decide(&state_for("alpha"), &options());

    // The refusal must reach the expensive rung — not be silently absorbed.
    assert_eq!(
        counting.calls(),
        1,
        "a revoked procedure must let the cascade escalate"
    );
    assert_eq!(
        trace.decision.backend, "counting:escalation",
        "the answer must not come from a revoked procedure"
    );
    assert_eq!(
        trace.escalations.len(),
        2,
        "the cascade had to walk to the second rung: {:?}",
        trace.escalations
    );

    // And the refusal left evidence, with the typed reason and zero model calls.
    let tree = tree.lock().expect("tree lock");
    let receipt = tree
        .receipts()
        .back()
        .expect("a revoked replay still leaves a receipt");
    assert_eq!(receipt.procedure_id, id);
    assert_eq!(
        receipt.abstain,
        Some(physis_cognition::reflex::Abstain::PreconditionFalse),
        "the receipt must carry the typed refusal"
    );
    assert_eq!(receipt.model_calls, 0, "a refusal spends no model call");
}

// ---------------------------------------------------------------------------
// Negative case 2: every non-answering lifecycle state binds activation.
// ---------------------------------------------------------------------------

/// One way the lifecycle can take a procedure out of service, paired with the
/// name the assertion messages use.
type Takedown = (&'static str, fn(&mut ReflexTree, &str));

#[test]
fn no_non_answering_lifecycle_state_reaches_the_answer_through_activation() {
    let world = Arc::new(DemoWorld::at(7));
    let takedowns: [Takedown; 4] = [
        ("revoke", |t, id| t.revoke(id, "audit")),
        ("expire", |t, id| t.expire(id)),
        ("demote", |t, id| t.demote(id)),
        ("mark_unverifiable", |t, id| t.mark_unverifiable(id)),
    ];

    for (name, take_down) in takedowns {
        let (mut tree, id) = promoted_tree(&world, "alpha");
        assert_eq!(
            tree.state_of(&id),
            Some(ProcedureState::SelfTested),
            "{name}: the fixture starts promoted"
        );
        take_down(&mut tree, &id);
        assert!(
            !tree.state_of(&id).expect("known").answers(),
            "{name}: the state must stop answering"
        );

        let tree = Arc::new(Mutex::new(tree));
        let counting = Arc::new(CountingEngine::new());
        let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));
        let trace = cascade.decide(&state_for("alpha"), &options());

        assert_eq!(
            counting.calls(),
            1,
            "{name}: a non-answering procedure must escalate"
        );
        assert_eq!(
            trace.decision.backend, "counting:escalation",
            "{name}: the reflex must not be the backend"
        );
        assert!(
            !trace.decision.backend.starts_with("reflex:"),
            "{name}: a disabled procedure must never label a decision"
        );
    }
}

// ---------------------------------------------------------------------------
// Negative case 3: a stale world binds activation, and both revisions are named.
// ---------------------------------------------------------------------------

#[test]
fn a_world_that_moved_under_the_procedure_abstains_through_activation() {
    let learned = Arc::new(DemoWorld::at(7));
    let (tree, id) = promoted_tree(&learned, "alpha");
    // Activation now runs against revision 8: the recorded binding is stale.
    let current = Arc::new(DemoWorld::at(8));
    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(
        Arc::clone(&tree),
        Arc::clone(&current),
        Arc::clone(&counting),
    );

    let trace = cascade.decide(&state_for("alpha"), &options());
    assert_eq!(counting.calls(), 1, "a stale reflex must escalate");
    assert_eq!(trace.decision.backend, "counting:escalation");

    let tree = tree.lock().expect("tree lock");
    let receipt = tree
        .receipts()
        .back()
        .expect("a stale replay leaves a receipt");
    assert_eq!(receipt.procedure_id, id);
    match receipt.abstain {
        Some(physis_cognition::reflex::Abstain::RevisionChanged { recorded, current }) => {
            assert_eq!(recorded, 7, "the receipt names what was recorded");
            assert_eq!(current, Some(8), "and what it found instead");
        }
        ref other => panic!("expected RevisionChanged, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Negative case 4: a typed precondition failure never fabricates a path.
// ---------------------------------------------------------------------------

#[test]
fn an_unresolvable_symbol_abstains_through_activation_instead_of_inventing_one() {
    let world = Arc::new(DemoWorld::at(7));
    // Promote a generalization so activation is asked about a symbol the
    // procedure was never verified on.
    let query = Query::new(QueryKind::ResolveSymbol, "alpha");
    let record = ResolutionRecord {
        query: query.clone(),
        value: "src/alpha.rs".into(),
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: "alpha".into(),
        },
    };
    let mut tree = ReflexTree::new();
    let procedure = compile_from_resolution(&record, "audit:trace:1").expect("compiles");
    let general = physis_cognition::reflex::generalize(&procedure);
    assert_eq!(
        general.trigger.1,
        physis_cognition::reflex::WILDCARD,
        "the fixture widens the trigger"
    );
    tree.promote(
        general,
        &[
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "gamma"),
                expected: Expected::Value("src/gamma.rs".into()),
            },
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "omega"),
                expected: Expected::Abstains,
            },
        ],
        world.as_ref(),
    )
    .expect("two held-out symbols verify the generalization");

    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));

    // `omega` exists in neither the world nor any verified case.
    let trace = cascade.decide(&state_for("omega"), &options());
    assert_eq!(counting.calls(), 1, "an unresolvable symbol must escalate");
    assert!(
        trace.decision.selected.is_some(),
        "the expensive rung still answers — the reflex simply abstained"
    );
    assert_eq!(trace.decision.backend, "counting:escalation");

    let tree = tree.lock().expect("tree lock");
    let receipt = tree
        .receipts()
        .back()
        .expect("a precondition refusal is recorded");
    assert_eq!(
        receipt.abstain,
        Some(physis_cognition::reflex::Abstain::PreconditionFalse),
        "the refusal must be typed as a failed precondition, not a miss"
    );
}

// ---------------------------------------------------------------------------
// Negative case 5: promotion without evidence never reaches activation at all.
// ---------------------------------------------------------------------------

#[test]
fn promotion_without_held_out_cases_refuses_so_activation_finds_nothing_to_answer() {
    let world = Arc::new(DemoWorld::at(7));
    let query = Query::new(QueryKind::ResolveSymbol, "alpha");
    let record = ResolutionRecord {
        query: query.clone(),
        value: "src/alpha.rs".into(),
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: "alpha".into(),
        },
    };
    let procedure = compile_from_resolution(&record, "audit:trace:1").expect("compiles");
    let mut tree = ReflexTree::new();
    let refusal = tree
        .promote(procedure, &[], world.as_ref())
        .expect_err("promotion without cases must be refused");
    assert!(!refusal.passed, "the refusal is a failed verification");
    assert!(
        refusal
            .failures
            .iter()
            .any(|f| f.contains("no held-out cases")),
        "the refusal names its reason: {:?}",
        refusal.failures
    );
    assert!(tree.is_empty(), "nothing may enter the tree");
    assert_eq!(
        tree.state_of("ResolveSymbol:alpha:v7"),
        None,
        "the refused procedure is not addressable"
    );

    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));
    let trace = cascade.decide(&state_for("alpha"), &options());
    assert_eq!(
        counting.calls(),
        1,
        "an empty tree has nothing to answer with"
    );
    assert_eq!(trace.decision.backend, "counting:escalation");
}

// ---------------------------------------------------------------------------
// Transparency: the activation seam's receipt accounts for every attempt.
// ---------------------------------------------------------------------------

#[test]
fn the_activation_seam_leaves_one_receipt_per_attempt_with_zero_model_calls() {
    let world = Arc::new(DemoWorld::at(7));
    let (tree, _id) = promoted_tree(&world, "alpha");
    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));

    // One solved attempt and one unsolved attempt.
    let solved = cascade.decide(&state_for("alpha"), &options());
    assert!(
        solved.decision.backend.starts_with("reflex:"),
        "{}",
        solved.decision.backend
    );
    let unsolved = cascade.decide(&state_for("gamma"), &options());
    assert_eq!(unsolved.decision.backend, "counting:escalation");

    let tree = tree.lock().expect("tree lock");
    let receipts = tree.receipts();
    assert_eq!(
        receipts.len(),
        2,
        "every activation attempt must leave exactly one receipt"
    );
    let solved_receipt = receipts.front().expect("first receipt");
    assert!(
        solved_receipt.abstain.is_none(),
        "a solved replay has no abstention"
    );
    assert_eq!(
        solved_receipt.model_calls, 0,
        "a replay spends no model call"
    );
    assert_eq!(solved_receipt.matched_trigger, "ResolveSymbol:alpha");

    let missed_receipt = receipts.get(1).expect("second receipt");
    assert!(
        missed_receipt.abstain.is_some(),
        "the attempted symbol was refused, and the refusal is in the history"
    );
    assert_eq!(
        missed_receipt.model_calls, 0,
        "even a refusal must not be booked as a model call"
    );
    assert_eq!(counting.calls(), 1, "only the unsolved attempt escalated");
}

// ---------------------------------------------------------------------------
// P0-C2-F1 FIXED: completion and the retry budget now bind activation too.
// These invert the former finding_* tests (which pinned the divergence): the
// engine consults its own control layer, so a refused procedure escalates.
// ---------------------------------------------------------------------------

/// P0-C2-F1 (fixed, completion half): explicit completion binds the activation
/// path, not only `select()`. The owner marks completion on the engine's control
/// layer; the cascade then escalates instead of answering from a dead procedure.
#[test]
fn completion_binds_activation_once_control_is_wired() {
    let world = Arc::new(DemoWorld::at(7));
    let (tree, id) = promoted_tree(&world, "alpha");
    let query = Query::new(QueryKind::ResolveSymbol, "alpha");
    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let engine = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&world),
    ));

    // The owner marks the procedure completed on the ENGINE's control layer.
    engine.control().lock().unwrap().mark_completed(&id, 4);
    engine.set_step(5);
    let ctx = SelectContext {
        step: 5,
        revision: Some(7),
    };

    // `select` honours it...
    match select(
        &tree.lock().unwrap(),
        &engine.control().lock().unwrap(),
        &query,
        ctx,
    ) {
        Selection::Escalate { why } => assert!(
            why.contains("already completed"),
            "selection names the rule that excluded it: {why}"
        ),
        other => panic!("selection must refuse a completed procedure, got {other:?}"),
    }

    // ...and now activation honours it too: the cascade escalates.
    let engines: Vec<Arc<dyn DecisionEngine>> = vec![engine, counting.clone()];
    let cascade = Cascade::new(engines, 0.8, 0.1);
    let trace = cascade.decide(&state_for("alpha"), &options());
    assert_eq!(
        trace.decision.backend, "counting:escalation",
        "completion must force escalation on activation: {}",
        trace.decision.backend
    );
    assert_eq!(
        counting.calls(),
        1,
        "the expensive rung is asked once the reflex refuses"
    );
}

/// P0-C2-F1 (fixed, retry half): a spent retry budget / cooldown binds the
/// activation path. The owner records the failure on the engine's control layer;
/// the cascade then escalates while the procedure is cooling down.
#[test]
fn spent_retry_budget_binds_activation_once_control_is_wired() {
    let world = Arc::new(DemoWorld::at(7));
    // A one-failure budget with a long cooldown, tuned before promotion so the
    // tree's own copy carries it — `select` reads the budget from the tree.
    let (tree, procedure) = promoted_tree_full(&world, "alpha", Some((1, 10)));
    let query = Query::new(QueryKind::ResolveSymbol, "alpha");
    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let engine = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&world),
    ));

    // Spend the budget on the ENGINE's control: one failure starts a 10-step
    // cooldown from step 1.
    engine.control().lock().unwrap().record_failure(
        &procedure,
        SelectContext {
            step: 1,
            revision: Some(7),
        },
    );
    engine.set_step(2);
    let ctx = SelectContext {
        step: 2,
        revision: Some(7),
    };

    match select(
        &tree.lock().unwrap(),
        &engine.control().lock().unwrap(),
        &query,
        ctx,
    ) {
        Selection::Escalate { why } => assert!(
            why.contains("cooling down"),
            "selection names the retry rule: {why}"
        ),
        other => panic!("selection must refuse a cooling-down procedure, got {other:?}"),
    }

    // Activation now honours the cooldown too: the cascade escalates.
    let engines: Vec<Arc<dyn DecisionEngine>> = vec![engine, counting.clone()];
    let cascade = Cascade::new(engines, 0.8, 0.1);
    let trace = cascade.decide(&state_for("alpha"), &options());
    assert_eq!(
        trace.decision.backend, "counting:escalation",
        "cooldown must force escalation on activation: {}",
        trace.decision.backend
    );
    assert_eq!(counting.calls(), 1);
}

// ---------------------------------------------------------------------------
// The parts that DO agree, asserted as a matched pair.
// ---------------------------------------------------------------------------

#[test]
fn selection_and_activation_agree_on_a_healthy_procedure() {
    let world = Arc::new(DemoWorld::at(7));
    let (tree, id) = promoted_tree(&world, "alpha");
    let query = Query::new(QueryKind::ResolveSymbol, "alpha");

    let selection = select(
        &tree,
        &ReflexControl::new(),
        &query,
        SelectContext {
            step: 0,
            revision: Some(7),
        },
    );
    let selected_id = match selection {
        Selection::Selected { procedure_id, .. } => procedure_id,
        other => panic!("a healthy procedure must be selectable, got {other:?}"),
    };
    assert_eq!(
        selected_id, id,
        "selection and the tree name the same procedure"
    );

    let tree = Arc::new(Mutex::new(tree));
    let counting = Arc::new(CountingEngine::new());
    let cascade = cascade_over(Arc::clone(&tree), Arc::clone(&world), Arc::clone(&counting));
    let trace = cascade.decide(&state_for("alpha"), &options());
    assert_eq!(
        counting.calls(),
        0,
        "a selection that names a procedure must be the procedure activation uses"
    );
    assert!(
        trace.decision.backend.contains(&id),
        "the activation backend names the same procedure id: {}",
        trace.decision.backend
    );
}

#[test]
fn a_direct_replay_of_an_unknown_kind_is_a_miss_not_an_abstention() {
    // Miss and Abstained are different states and must stay different: a receipt
    // that conflates them cannot say whether a procedure declined or none existed.
    let world = Arc::new(DemoWorld::at(7));
    let (tree, _id) = promoted_tree(&world, "alpha");
    let other_kind = Query::new(QueryKind::ListCallers, "alpha");
    assert_eq!(
        tree.try_replay(&other_kind, world.as_ref()),
        ReplayOutcome::Miss,
        "a kind no procedure knows is a Miss"
    );
    let known_kind_unknown_symbol = Query::new(QueryKind::ResolveSymbol, "delta");
    match tree.try_replay(&known_kind_unknown_symbol, world.as_ref()) {
        ReplayOutcome::Abstained { .. } => {}
        other => panic!("a known kind with an unknown symbol abstains, got {other:?}"),
    }
}
