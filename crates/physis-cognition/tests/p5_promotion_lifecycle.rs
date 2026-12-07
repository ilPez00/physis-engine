//! P5 S1a — the promotion lifecycle, measured end to end (plan
//! `docs/plans/2026-11-20-p5-p6-harness-plan.md` §4, card
//! `dev-p5-promotion-lifecycle`).
//!
//! The claim this harness must earn is the plan's §1 claim at procedure level:
//! a fuzzy, look-alike pair of events is resolvable **without re-deliberating**.
//! The look-alike is refused with a *named cause*, and the real event executes
//! the verified procedure with **zero counted model calls**.
//!
//! - **E1** the novel event is solved once (exactly 1 counted call), the trace
//!   compiles into a typed [`Transformation`] carrying preconditions, effects,
//!   read dependencies, empty write targets, provenance and a verification
//!   policy, and the extracted procedure is promoted on independent cases and
//!   accepted by an independent validator that is shown to be able to fail.
//! - **E2** an identical-shape event — a symbol that no case and no derivation
//!   ever named — is selected, executed through the existing guarded actions
//!   ([`run_guarded`], read-only by construction), and replayed at 0 counted
//!   model calls.
//! - **E3** three superficially similar events are refused with three different
//!   named causes (`Ambiguous{files}`, `PreconditionFalse`, `ActionFailed`); no
//!   file is chosen and no call is spent.
//!
//! Every number below is asserted, not narrated. The can-fail mutation runs
//! (removing the `Ambiguous` refusal, the write-target refusal, the provenance
//! refusal) are quoted in
//! `research/loops/results/dev-p5-promotion-lifecycle/receipt.json`.
//!
//! Gate: `cargo test -p physis-cognition --test p5_promotion_lifecycle`

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Instant;

use physis_cognition::compile::{
    compile_transformation, Transformation, VerificationPolicy, VerificationRefusal,
};
use physis_cognition::reflex::control::{
    run_guarded, select, GuardedOutcome, ReflexControl, SelectContext, Selection,
};
use physis_cognition::reflex::{
    compile_from_resolution, generalize, Abstain, Action, Case, Expected, ProcedureState, Query,
    QueryKind, ReflexTree, ReplayOutcome, ResolutionRecord, SymbolResolution, WorldView,
};
use physis_cognition::{Decision, DecisionTrace, State};
use physis_kernel::ObservationId;

/// The fixture world.
///
/// - `alpha -> src/alpha.rs`, called by `src/main.rs` — the only symbol E1 pays
///   to solve;
/// - `delta -> src/delta.rs`, called by `src/beta.rs` — a related, genuinely
///   different held-out promotion case;
/// - `epsilon -> src/epsilon.rs`, called by `src/gamma.rs` — the identical-shape
///   event: no derivation and no verification case ever names it;
/// - `twin` defined by `src/twin_a.rs` AND `src/twin_b.rs` — the look-alike whose
///   cause is ambiguity;
/// - `ghost` absent, with no caller evidence — the look-alike whose cause is
///   absence.
///
/// `revision()` is the content stamp of the folded source files: an appended
/// note that touches no file cannot move it. `revision_for(name)` is the stamp
/// of the one file that defines `name`.
struct W {
    /// path -> (content stamp, symbols the file defines)
    files: BTreeMap<&'static str, (u64, Vec<&'static str>)>,
    /// (caller, callee) pairs recorded as `CALLS`.
    calls: Vec<(&'static str, &'static str)>,
    /// Appended observations that are not source changes.
    notes: Vec<String>,
}

impl W {
    fn new() -> Self {
        let files = BTreeMap::from([
            ("src/alpha.rs", (1, vec!["alpha"])),
            ("src/delta.rs", (1, vec!["delta"])),
            ("src/epsilon.rs", (1, vec!["epsilon"])),
            ("src/twin_a.rs", (1, vec!["twin"])),
            ("src/twin_b.rs", (1, vec!["twin"])),
        ]);
        Self {
            files,
            calls: vec![
                ("src/main.rs", "alpha"),
                ("src/beta.rs", "delta"),
                ("src/gamma.rs", "epsilon"),
            ],
            notes: Vec::new(),
        }
    }

    /// Every file that defines `name`, in path order.
    fn defining_files(&self, name: &str) -> Vec<String> {
        self.files
            .iter()
            .filter(|(_, (_, defined))| defined.contains(&name))
            .map(|(path, _)| (*path).to_string())
            .collect()
    }

    /// An append that changes no source file: the record grows, the world does
    /// not move.
    fn append_note(&mut self, text: &str) {
        self.notes.push(text.to_string());
    }

    /// An edit to a source file: the world moves, and so does that file's
    /// subject revision.
    fn touch(&mut self, path: &str) {
        let entry = self
            .files
            .get_mut(path)
            .unwrap_or_else(|| panic!("the fixture has {path}"));
        entry.0 += 1;
    }
}

impl WorldView for W {
    fn file_for_symbol(&self, symbol: &str) -> Option<String> {
        match self.defining_files(symbol.trim()).as_slice() {
            [file] => Some(file.clone()),
            _ => None,
        }
    }

    fn callers_of(&self, symbol: &str) -> Option<Vec<String>> {
        let name = symbol.trim();
        if self.defining_files(name).is_empty()
            && !self.calls.iter().any(|(_, callee)| *callee == name)
        {
            return None;
        }
        let mut callers: Vec<String> = self
            .calls
            .iter()
            .filter(|(_, callee)| *callee == name)
            .map(|(caller, _)| (*caller).to_string())
            .collect();
        callers.sort();
        callers.dedup();
        Some(callers)
    }

    fn resolve(&self, symbol: &str) -> SymbolResolution {
        match self.defining_files(symbol.trim()).as_slice() {
            [] => SymbolResolution::Unknown,
            [file] => SymbolResolution::Unique(file.clone()),
            files => SymbolResolution::Ambiguous(files.to_vec()),
        }
    }

    fn revision(&self) -> Option<u64> {
        self.files.values().map(|(stamp, _)| *stamp).max()
    }

    fn revision_for(&self, symbol: &str) -> Option<u64> {
        match self.defining_files(symbol.trim()).as_slice() {
            [file] => self.files.get(file.as_str()).map(|(stamp, _)| *stamp),
            _ => None,
        }
    }
}

/// The one expensive step: a single scripted deliberation round-trip about
/// `symbol`, answering both questions at once so one counted call learns two
/// procedures.
fn deliberate(world: &W, calls: &Cell<u32>, symbol: &str) -> (ResolutionRecord, ResolutionRecord) {
    calls.set(calls.get() + 1);
    let file = world
        .file_for_symbol(symbol)
        .expect("the fixture world defines this symbol exactly once");
    let callers = world
        .callers_of(symbol)
        .expect("the fixture world knows this symbol")
        .join(",");
    let revision = world.revision();
    (
        ResolutionRecord {
            query: Query::new(QueryKind::ResolveSymbol, symbol),
            value: file,
            world_revision: revision,
            action: Action::ResolveSymbolToFile {
                symbol: symbol.to_string(),
            },
        },
        ResolutionRecord {
            query: Query::new(QueryKind::ListCallers, symbol),
            value: callers,
            world_revision: revision,
            action: Action::ListCallers {
                symbol: symbol.to_string(),
            },
        },
    )
}

fn query(kind: QueryKind, symbol: &str) -> Query {
    Query::new(kind, symbol)
}

/// The situation half of the novel event: a typed state, so the compiled
/// preconditions are re-checkable against it.
fn novel_state(symbol: &str) -> State {
    State {
        description: format!("unresolved symbol resolve:{symbol}"),
        refs: vec![format!("symbol:{symbol}")],
        metrics: BTreeMap::new(),
    }
}

/// The trace half of the novel event: the deliberate selection the extraction is
/// compiled from.
fn novel_trace(state: &State, symbol: &str) -> DecisionTrace {
    let candidate = format!("resolve:{symbol}");
    let escalate = format!("escalate:{symbol}");
    DecisionTrace {
        state_digest: physis_cognition::trace::state_digest(state),
        candidates: vec![(candidate.clone(), 0.97), (escalate.clone(), 0.03)],
        decision: Decision {
            selected: Some(candidate.clone()),
            probabilities: vec![(candidate, 0.97), (escalate, 0.03)],
            confidence: 0.97,
            backend: "causal:one-shot".to_string(),
            latency_ms: 0,
        },
        escalated: false,
        escalations: vec![],
        at: "t0".to_string(),
    }
}

/// The promotion trace: compiled (Proposed) → promoted (SelfTested) → a
/// validator that demonstrably fails → validated → admitted (Active).
fn learn(
    world: &W,
    calls: &Cell<u32>,
) -> (ReflexTree, String, Vec<(&'static str, ProcedureState)>) {
    let (resolve_record, callers_record) = deliberate(world, calls, "alpha");
    let mut tree = ReflexTree::new();
    let mut trace: Vec<(&'static str, ProcedureState)> = Vec::new();

    let resolve_general =
        generalize(&compile_from_resolution(&resolve_record, "p5:trace:1").expect("compiles"));
    let resolve_id = resolve_general.id.clone();
    trace.push(("compiled", resolve_general.state));

    // Promotion evidence is a choice, not a tally: `delta` is a symbol the
    // derivation never touched (`Value`), `twin` is a look-alike the procedure
    // must refuse (`Abstains`). The source query `alpha` is deliberately absent.
    tree.promote(
        resolve_general,
        &[
            Case {
                query: query(QueryKind::ResolveSymbol, "delta"),
                expected: Expected::Value("src/delta.rs".to_string()),
            },
            Case {
                query: query(QueryKind::ResolveSymbol, "twin"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("one value case and one refusal case verify the generalization");
    trace.push(("promoted", tree.state_of(&resolve_id).expect("recorded")));

    // The independent validator must be able to reject: a wrong value is not a
    // validation, and a refused validation never advances the lifecycle.
    let refusal = tree.validate(
        &resolve_id,
        &[Case {
            query: query(QueryKind::ResolveSymbol, "epsilon"),
            expected: Expected::Value("src/not-epsilon.rs".to_string()),
        }],
        world,
    );
    assert!(
        refusal.is_err(),
        "a wrong value must never validate an extraction"
    );
    trace.push((
        "validation-refused",
        tree.state_of(&resolve_id).expect("kept its state"),
    ));

    // A second, disjoint case set: alpha (the source query's own answer) and
    // ghost (a refusal whose cause is absence, not ambiguity).
    tree.validate(
        &resolve_id,
        &[
            Case {
                query: query(QueryKind::ResolveSymbol, "alpha"),
                expected: Expected::Value("src/alpha.rs".to_string()),
            },
            Case {
                query: query(QueryKind::ResolveSymbol, "ghost"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("a second, disjoint case set validates the generalization");
    trace.push(("validated", tree.state_of(&resolve_id).expect("validated")));

    tree.admit(&resolve_id)
        .expect("a validated procedure may be admitted");
    trace.push(("admitted", tree.state_of(&resolve_id).expect("active")));

    // The caller question is learned from the same one paid resolution.
    let callers_general =
        generalize(&compile_from_resolution(&callers_record, "p5:trace:1").expect("compiles"));
    tree.promote(
        callers_general,
        &[
            Case {
                query: query(QueryKind::ListCallers, "delta"),
                expected: Expected::Value("src/beta.rs".to_string()),
            },
            Case {
                query: query(QueryKind::ListCallers, "ghost"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("the caller generalization verifies, including the unanswerable name");

    (tree, resolve_id, trace)
}

// ---------------------------------------------------------------------------
// E1 — the novel event is paid for once, extracted, and independently validated
// ---------------------------------------------------------------------------

#[test]
fn e1_one_deliberate_solve_extracts_a_typed_transformation_and_its_procedure_is_admitted() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let state = novel_state("alpha");
    let trace = novel_trace(&state, "alpha");

    let (tree, resolve_id, lifecycle) = learn(&world, &calls);
    assert_eq!(
        calls.get(),
        1,
        "the novel event is solved once; everything after is model-free"
    );

    // (a) Extracted: the trace becomes a typed transformation, not a cached
    // selection. Every field is a value, so a caller can check it.
    let transformation: Transformation =
        compile_transformation(&trace, 0.9).expect("the novel event compiles");
    assert_eq!(
        transformation.rule.rule.pattern, "resolve:alpha",
        "the executable half keys on the event's own candidate"
    );
    assert_eq!(
        transformation.preconditions.len(),
        4,
        "not-escalated, confidence floor, discriminating token, candidate offered"
    );
    assert_eq!(
        transformation.effects,
        vec![physis_cognition::compile::TypedDelta::SelectsCandidate {
            candidate_id: "resolve:alpha".to_string()
        }],
        "the only effect is naming the answer: a read-side selection"
    );
    assert_eq!(
        transformation.read_dependencies.len(),
        3,
        "state digest, candidate set, backend"
    );
    assert!(
        transformation.write_targets.is_empty(),
        "a compiled trace never claims a write"
    );
    assert_eq!(
        transformation.verification,
        VerificationPolicy::EVIDENCE_GATED
    );
    assert!(
        transformation.provenance.is_empty(),
        "a trace does not carry its own log position"
    );
    assert_eq!(
        transformation.validate(),
        Err(VerificationRefusal::MissingProvenance),
        "an extraction nobody recorded is not evidence"
    );

    // The caller that appended the `decision:<seq>` row supplies the provenance.
    let transformation = transformation.with_provenance([ObservationId(1)]);
    assert_eq!(transformation.provenance, vec![ObservationId(1)]);
    assert_eq!(transformation.validate(), Ok(()));

    // The preconditions are re-checkable against the live situation, and they
    // can fail: a different state is not the event this artifact speaks for.
    assert!(transformation.preconditions_hold(&state, &trace));
    let mut different = state.clone();
    different.description = "a different event entirely".to_string();
    assert!(
        !transformation.preconditions_hold(&different, &trace),
        "a state without the discriminating token is not this event"
    );

    // (b) Independently validated: the lifecycle trace names every step, and the
    // admitted procedure is the one that will answer E2/E3.
    assert_eq!(
        lifecycle,
        vec![
            ("compiled", ProcedureState::Proposed),
            ("promoted", ProcedureState::SelfTested),
            ("validation-refused", ProcedureState::SelfTested),
            ("validated", ProcedureState::Validated),
            ("admitted", ProcedureState::Active),
        ],
        "a failed validation is a step in the trace, never a quiet pass"
    );
    assert_eq!(
        tree.state_of(&resolve_id),
        Some(ProcedureState::Active),
        "admission is a lifecycle step, not a claim the compiler makes"
    );
    assert_eq!(
        calls.get(),
        1,
        "extraction and validation cost no model call"
    );
}

// ---------------------------------------------------------------------------
// E2 — the identical-shape event executes through guarded actions, for free
// ---------------------------------------------------------------------------

#[test]
fn e2_the_identical_shape_event_executes_through_guarded_actions_at_zero_calls() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (mut tree, resolve_id, _) = learn(&world, &calls);
    let paid = calls.get();
    assert_eq!(paid, 1);

    // `epsilon` appears in no derivation and in no verification case: the only
    // way to answer it is to apply the procedure.
    let event = query(QueryKind::ResolveSymbol, "epsilon");
    match select(
        &tree,
        &ReflexControl::new(),
        &event,
        SelectContext {
            step: 0,
            revision: world.revision(),
        },
    ) {
        Selection::Selected {
            procedure_id,
            reason,
            ..
        } => {
            assert_eq!(procedure_id, resolve_id);
            assert!(
                reason.starts_with("parent"),
                "the wildcard procedure answers a symbol with no child: {reason}"
            );
        }
        other => panic!("expected a selected procedure, got {other:?}"),
    }

    // The plan is that procedure's read-only action, run through the existing
    // guarded executor — the one with no write path at all.
    let plan = vec![Action::ResolveSymbolToFile {
        symbol: "epsilon".to_string(),
    }];
    let mut never = |_step: u32| None;
    match run_guarded(&plan, "epsilon", &world, &mut never) {
        GuardedOutcome::Completed { value, steps } => {
            assert_eq!(
                value, "src/epsilon.rs",
                "the answer is the world's, not the compiled example's"
            );
            assert_eq!(steps, 1);
        }
        other => panic!("the guarded run must execute the procedure's action: {other:?}"),
    }

    match tree.try_replay_recorded(&event, &world) {
        ReplayOutcome::Solved {
            value,
            procedure_id,
            ..
        } => {
            assert_eq!(value, "src/epsilon.rs");
            assert_eq!(procedure_id, resolve_id);
        }
        other => panic!("epsilon must replay through the generalization, got {other:?}"),
    }
    let receipt = tree.receipts().back().expect("a replay leaves a receipt");
    assert_eq!(receipt.model_calls, 0);
    assert_eq!(receipt.matched_trigger, "ResolveSymbol:epsilon");
    assert!(receipt.abstain.is_none());

    // The caller question has the same shape and the same price.
    match tree.try_replay_recorded(&query(QueryKind::ListCallers, "epsilon"), &world) {
        ReplayOutcome::Solved { value, .. } => assert_eq!(value, "src/gamma.rs"),
        other => panic!("epsilon's caller set is src/gamma.rs, got {other:?}"),
    }

    assert_eq!(
        calls.get(),
        paid,
        "an identical-shape event must cost zero additional model calls"
    );

    // The pin still discriminates an unrelated append from a real change: the
    // replay is not free because it stopped checking the world.
    let mut moved = W::new();
    moved.append_note("an unrelated note about the weather");
    assert!(
        matches!(
            tree.try_replay(&event, &moved),
            ReplayOutcome::Solved { .. }
        ),
        "an append that changes no source file must not withdraw the answer"
    );
    moved.touch("src/epsilon.rs");
    match tree.try_replay(&event, &moved) {
        ReplayOutcome::Abstained {
            reason: Abstain::RevisionChanged { recorded, current },
            ..
        } => {
            assert_eq!(recorded, 1);
            assert_eq!(current, Some(2));
        }
        other => panic!("a moved world must abstain instead of answering stale: {other:?}"),
    }
    assert_eq!(calls.get(), paid);
}

// ---------------------------------------------------------------------------
// E3 — the look-alikes: same symptom, three different named causes
// ---------------------------------------------------------------------------

#[test]
fn e3_the_superficially_similar_event_is_refused_with_a_named_cause() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = learn(&world, &calls);

    // 1. Two files define `twin`: a bare symbol to resolve, exactly like alpha,
    //    but the cause is ambiguity. The seam names both files and chooses none.
    match tree.try_replay_recorded(&query(QueryKind::ResolveSymbol, "twin"), &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::Ambiguous { files },
            ..
        } => assert_eq!(
            files,
            vec!["src/twin_a.rs".to_string(), "src/twin_b.rs".to_string()],
            "the refusal names the files it declined to choose between"
        ),
        other => panic!("a two-file name must abstain Ambiguous, got {other:?}"),
    }
    assert_eq!(
        tree.receipts()
            .back()
            .expect("an abstention is evidence")
            .abstain,
        Some(Abstain::Ambiguous {
            files: vec!["src/twin_a.rs".to_string(), "src/twin_b.rs".to_string()]
        }),
        "the receipt carries the cause, not just 'refused'"
    );

    // 2. Nothing defines `ghost`: the same symptom, a different cause (absence).
    match tree.try_replay_recorded(&query(QueryKind::ResolveSymbol, "ghost"), &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::PreconditionFalse,
            ..
        } => {}
        other => panic!("an absent symbol must abstain PreconditionFalse, got {other:?}"),
    }

    // 3. `ListCallers(ghost)`: the world cannot answer for the name, so the seam
    //    must not report the empty caller set as a fact.
    match tree.try_replay_recorded(&query(QueryKind::ListCallers, "ghost"), &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::ActionFailed { detail },
            ..
        } => assert!(
            detail.contains("no callers known for ghost"),
            "the refusal names the unanswered action: {detail}"
        ),
        other => panic!("an unanswerable caller set must abstain, got {other:?}"),
    }

    // The guarded executor cannot fabricate an answer either: with the
    // procedure's own action it fails rather than returning a value.
    let plan = vec![Action::ResolveSymbolToFile {
        symbol: "ghost".to_string(),
    }];
    let mut never = |_step: u32| None;
    match run_guarded(&plan, "ghost", &world, &mut never) {
        GuardedOutcome::Failed {
            after_steps,
            reason,
        } => {
            assert_eq!(after_steps, 0, "nothing executed");
            assert!(
                format!("{reason:?}").contains("no file defines ghost"),
                "the guarded failure names the unanswered action: {reason:?}"
            );
        }
        other => panic!("a guarded run must refuse an unanswerable name, got {other:?}"),
    }

    assert_eq!(
        calls.get(),
        1,
        "three refusals of three different causes, still one paid call"
    );
}

// ---------------------------------------------------------------------------
// Measure — in-process replay latency (unit latency, not production)
// ---------------------------------------------------------------------------

#[test]
fn in_process_promotion_replay_latency_over_one_thousand_calls() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (tree, _, _) = learn(&world, &calls);
    let replay = query(QueryKind::ResolveSymbol, "epsilon");

    let mut samples = Vec::with_capacity(1000);
    for _ in 0..1000 {
        let started = Instant::now();
        let outcome = tree.try_replay(&replay, &world);
        samples.push(started.elapsed().as_nanos() as u64);
        assert!(
            matches!(outcome, ReplayOutcome::Solved { .. }),
            "the measurement must measure answers, got {outcome:?}"
        );
    }
    samples.sort_unstable();
    let p50 = samples[499];
    let p95 = samples[949];
    println!(
        "P5 PROMOTION REPLAY LATENCY (in-process, unit, not production): n=1000 \
         p50={p50}ns p95={p95}ns max={}ns model_calls={}",
        samples[999],
        calls.get()
    );
    assert_eq!(
        calls.get(),
        1,
        "1000 replays still cost the one deliberate call"
    );
}
