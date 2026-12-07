//! P4 — independent replay, typed negatives, evidence-gated promotion.
//!
//! The one claim this harness exists to earn: a procedure compiled from ONE
//! deliberate resolution answers a **genuinely different, related** failure with
//! **zero counted model calls**, and **abstains with a named cause** on a
//! look-alike whose cause differs. Three separate tests were not enough before
//! (`harness_first_demo` replays the query it solved; `reflex_generalization`
//! holds out symbols but cannot promote on a refusal and cannot name ambiguity),
//! so each encounter below asserts a number or a typed refusal:
//!
//! - **E1** a scripted deliberation costs exactly 1, compiles, generalizes and
//!   promotes on one `Value` case and one `Abstains` case, then validates and
//!   admits;
//! - **E2** a *different* symbol is answered from the world at 0 further calls,
//!   and the pin distinguishes an unrelated note from a change to the file the
//!   answer depends on;
//! - **E3** three look-alikes abstain with three *different* named causes
//!   (`Ambiguous{files}`, `PreconditionFalse`, `ActionFailed`) and no file is
//!   chosen.
//!
//! Each slice's can-fail test is here too: removing the S0 refusal, the S1
//! `Ambiguous` mapping, or either S2 promotion rule fails a named test (the
//! mutation runs are quoted in `research/loops/results/p4-independent-replay/receipt.json`).
//!
//! Gate: `cargo test -p physis-cognition --test p4_independent_replay`

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Instant;

use physis_cognition::reflex::{
    compile_from_resolution, generalize, Abstain, Action, Case, Expected, ProcedureState, Query,
    QueryKind, ReflexTree, ReplayOutcome, ResolutionRecord, SymbolResolution, WorldView,
};

/// The fixture world `W`.
///
/// - `alpha -> src/alpha.rs`, called by `src/main.rs`;
/// - `delta -> src/delta.rs`, called by `src/beta.rs` (never part of E1's solve);
/// - `twin` defined by `src/twin_a.rs` AND `src/twin_b.rs` (a real ambiguity);
/// - `ghost` absent, with no caller evidence either.
///
/// `revision()` is the **content stamp of the folded source files**, not the
/// log length: an appended note that touches no file cannot move it, and
/// editing any file does. That is the honest half of the pin for a generalized
/// procedure, which has no single subject. `revision_for(name)` is the stamp of
/// the one file that defines `name` — the scoped pin an exact procedure uses on
/// the real adapter (`physis-runtime::reflex_world::SnapshotWorld`). Note that
/// the real adapter's whole-world `revision` IS the observation count, so a
/// wildcard procedure is whole-world pinned there; this fixture isolates the
/// pin logic the seam implements, not a production pin cost.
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
            ("src/twin_a.rs", (1, vec!["twin"])),
            ("src/twin_b.rs", (1, vec!["twin"])),
        ]);
        Self {
            files,
            calls: vec![("src/main.rs", "alpha"), ("src/beta.rs", "delta")],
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
        // S0: an absent name is unanswerable, not an empty caller set.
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

/// The one expensive step: a single scripted deliberation round-trip. It
/// answers both questions about `symbol` at once — the file that defines it and
/// who calls it — so two procedures are learned from one counted call.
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

/// E1: one deliberate resolution of `alpha` becomes two generalized procedures,
/// promoted on independent cases, then validated and admitted.
///
/// The promotion evidence is a *choice*, not a tally: `delta` is a symbol the
/// derivation never touched (a `Value` case), `twin`/`ghost` are look-alikes the
/// procedure must refuse (an `Abstains` case). The source query `alpha` is
/// deliberately absent — it is the one case the derivation already answered.
fn learn(world: &W, calls: &Cell<u32>) -> (ReflexTree, String, String) {
    let (resolve_record, callers_record) = deliberate(world, calls, "alpha");
    let mut tree = ReflexTree::new();

    let resolve_general =
        generalize(&compile_from_resolution(&resolve_record, "p4:trace:1").expect("compiles"));
    let resolve_id = resolve_general.id.clone();
    tree.promote(
        resolve_general,
        &[
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "delta"),
                expected: Expected::Value("src/delta.rs".to_string()),
            },
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "twin"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("one value case and one refusal case verify the generalization");

    // Independence is enforced by promotion; validation then asks a SECOND,
    // disjoint pair before admission — activation is a lifecycle step.
    tree.validate(
        &resolve_id,
        &[
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "alpha"),
                expected: Expected::Value("src/alpha.rs".to_string()),
            },
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "ghost"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("a second, disjoint case set validates the generalization");
    tree.admit(&resolve_id)
        .expect("a validated procedure may be admitted");

    let callers_general =
        generalize(&compile_from_resolution(&callers_record, "p4:trace:1").expect("compiles"));
    let callers_id = callers_general.id.clone();
    tree.promote(
        callers_general,
        &[
            Case {
                query: Query::new(QueryKind::ListCallers, "delta"),
                expected: Expected::Value("src/beta.rs".to_string()),
            },
            Case {
                query: Query::new(QueryKind::ListCallers, "ghost"),
                expected: Expected::Abstains,
            },
        ],
        world,
    )
    .expect("the caller generalization verifies, including the unanswerable name");

    (tree, resolve_id, callers_id)
}

fn query(kind: QueryKind, symbol: &str) -> Query {
    Query::new(kind, symbol)
}

// ---------------------------------------------------------------------------
// E1 — the first encounter is deliberately paid for, and the evidence is chosen
// ---------------------------------------------------------------------------

#[test]
fn the_first_encounter_costs_one_deliberation_and_learns_a_refusal_case() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (tree, resolve_id, callers_id) = learn(&world, &calls);

    assert_eq!(
        calls.get(),
        1,
        "one deliberate resolution — one model call — learns both procedures"
    );
    assert_eq!(
        tree.state_of(&resolve_id),
        Some(ProcedureState::Active),
        "validated and admitted before it answers anything"
    );
    assert_eq!(
        tree.state_of(&callers_id),
        Some(ProcedureState::SelfTested),
        "promotion is SelfTested; the caller procedure was not admitted"
    );
    assert_eq!(tree.len(), 2, "one procedure per question kind");
}

// ---------------------------------------------------------------------------
// E2 — the second encounter is independent, and costs nothing
// ---------------------------------------------------------------------------

#[test]
fn the_second_encounter_answers_a_different_symbol_at_zero_calls() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (mut tree, resolve_id, _) = learn(&world, &calls);

    let second = query(QueryKind::ResolveSymbol, "delta");
    match tree.try_replay_recorded(&second, &world) {
        ReplayOutcome::Solved {
            value,
            procedure_id,
            ..
        } => {
            assert_eq!(
                value, "src/delta.rs",
                "the answer is the world's, not the compiled example's (src/alpha.rs)"
            );
            assert_eq!(
                procedure_id, resolve_id,
                "the generalized procedure answered a symbol it never saw"
            );
        }
        other => panic!("delta must replay through the generalization, got {other:?}"),
    }
    assert_eq!(
        calls.get(),
        1,
        "a genuinely different symbol must cost zero additional model calls"
    );

    let receipt = tree
        .receipts()
        .back()
        .expect("a replay leaves a receipt, a miss would too");
    assert_eq!(receipt.model_calls, 0);
    assert_eq!(receipt.matched_trigger, "ResolveSymbol:delta");
    assert!(
        receipt.abstain.is_none(),
        "an answered replay carries no refusal: {:?}",
        receipt.abstain
    );

    // The caller procedure answers its own independent case the same way.
    match tree.try_replay_recorded(&query(QueryKind::ListCallers, "delta"), &world) {
        ReplayOutcome::Solved { value, .. } => assert_eq!(value, "src/beta.rs"),
        other => panic!("delta's caller set is src/beta.rs, got {other:?}"),
    }
    assert_eq!(calls.get(), 1);
}

#[test]
fn the_pin_ignores_a_note_append_and_abstains_when_the_subject_file_moves() {
    let mut world = W::new();
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = learn(&world, &calls);

    // An append that touches no source file: the world did not move.
    world.append_note("an unrelated note about the weather");
    assert_eq!(
        world.revision(),
        Some(1),
        "the fixture revision is a content stamp, so a note cannot move it"
    );
    match tree.try_replay(&query(QueryKind::ResolveSymbol, "delta"), &world) {
        ReplayOutcome::Solved { value, .. } => assert_eq!(value, "src/delta.rs"),
        other => panic!("an unrelated append must not withdraw the answer: {other:?}"),
    }

    // The file delta's answer depends on moves: the procedure abstains, naming
    // both the recorded pin and the one it found.
    world.touch("src/delta.rs");
    assert_eq!(
        world.revision(),
        Some(2),
        "editing delta's defining file moved the world"
    );
    match tree.try_replay_recorded(&query(QueryKind::ResolveSymbol, "delta"), &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::RevisionChanged { recorded, current },
            ..
        } => {
            assert_eq!(recorded, 1);
            assert_eq!(current, Some(2));
        }
        other => panic!("a moved subject file must abstain, got {other:?}"),
    }
    assert_eq!(calls.get(), 1, "the refusal is not a model call either");
}

// ---------------------------------------------------------------------------
// E3 — the look-alikes: same symptom, different named cause
// ---------------------------------------------------------------------------

#[test]
fn the_third_encounter_abstains_with_a_different_named_cause_each_time() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (mut tree, _, _) = learn(&world, &calls);

    // 1. Two files define `twin`: the seam names the ambiguity and picks neither.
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

    // 2. Nothing defines `ghost`: a failed precondition — absence, not ambiguity.
    match tree.try_replay_recorded(&query(QueryKind::ResolveSymbol, "ghost"), &world) {
        ReplayOutcome::Abstained {
            reason: Abstain::PreconditionFalse,
            ..
        } => {}
        other => panic!("an absent symbol must abstain PreconditionFalse, got {other:?}"),
    }

    // 3. `ListCallers(ghost)`: the world cannot answer for that name, so the
    //    seam must not answer the empty string as though it were a fact (S0).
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

    assert_eq!(
        calls.get(),
        1,
        "three refusals of three different causes, still one paid call"
    );
}

// ---------------------------------------------------------------------------
// S2 — the promotion rules, each can-fail
// ---------------------------------------------------------------------------

#[test]
fn a_wildcard_promotion_refuses_a_case_from_its_own_derivation() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (record, _) = deliberate(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "p4:trace:1").expect("compiles"));
    let mut tree = ReflexTree::new();

    let refusal = tree
        .promote(
            general,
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
            &world,
        )
        .expect_err("the query the procedure was derived from is not held-out evidence");
    assert!(!refusal.passed);
    assert!(
        refusal.failures.iter().any(|f| f.contains("not held out")),
        "the refusal names the rule: {:?}",
        refusal.failures
    );
    assert_eq!(tree.len(), 0, "a refused promotion records nothing");
}

#[test]
fn a_wildcard_promotion_requires_a_value_case_and_an_abstains_case() {
    let world = W::new();
    let calls = Cell::new(0u32);

    let only_value = {
        let (record, _) = deliberate(&world, &calls, "alpha");
        generalize(&compile_from_resolution(&record, "p4:trace:1").expect("compiles"))
    };
    let refusal = ReflexTree::new()
        .promote(
            only_value,
            &[Case {
                query: query(QueryKind::ResolveSymbol, "delta"),
                expected: Expected::Value("src/delta.rs".to_string()),
            }],
            &world,
        )
        .expect_err("value-only evidence cannot show the procedure refuses anything");
    assert!(
        refusal
            .failures
            .iter()
            .any(|f| f.contains("one Value case and one Abstains case")),
        "{:?}",
        refusal.failures
    );

    let only_abstains = {
        let (record, _) = deliberate(&world, &calls, "alpha");
        generalize(&compile_from_resolution(&record, "p4:trace:1").expect("compiles"))
    };
    let refusal = ReflexTree::new()
        .promote(
            only_abstains,
            &[Case {
                query: query(QueryKind::ResolveSymbol, "twin"),
                expected: Expected::Abstains,
            }],
            &world,
        )
        .expect_err("refusal-only evidence cannot show the procedure still answers");
    assert!(
        refusal
            .failures
            .iter()
            .any(|f| f.contains("one Value case and one Abstains case")),
        "{:?}",
        refusal.failures
    );
}

#[test]
fn a_must_abstain_case_fails_when_the_procedure_answers() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (record, _) = deliberate(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "p4:trace:1").expect("compiles"));

    // `delta` resolves, so a case demanding abstention must fail — the negative
    // arm is a real assertion, not a shape the fixture cannot violate.
    let refusal = ReflexTree::new()
        .promote(
            general,
            &[
                Case {
                    query: query(QueryKind::ResolveSymbol, "delta"),
                    expected: Expected::Abstains,
                },
                Case {
                    query: query(QueryKind::ResolveSymbol, "ghost"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect_err("a case that demands abstention from a solvable name must fail");
    assert!(
        refusal
            .failures
            .iter()
            .any(|f| f.contains("delta") && f.contains("expected abstention")),
        "{:?}",
        refusal.failures
    );
}

#[test]
fn a_pin_change_does_not_satisfy_a_must_abstain_case() {
    let mut world = W::new();
    let calls = Cell::new(0u32);
    let (record, _) = deliberate(&world, &calls, "alpha");
    let general = generalize(&compile_from_resolution(&record, "p4:trace:1").expect("compiles"));
    world.touch("src/delta.rs");

    let refusal = ReflexTree::new()
        .promote(
            general,
            &[
                Case {
                    query: query(QueryKind::ResolveSymbol, "delta"),
                    expected: Expected::Value("src/delta.rs".into()),
                },
                Case {
                    query: query(QueryKind::ResolveSymbol, "twin"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect_err("a pin mismatch is not evidence that the procedure knows to abstain");

    assert!(
        refusal
            .failures
            .iter()
            .any(|failure| failure.contains("pin result")),
        "the negative case rejects RevisionChanged: {:?}",
        refusal.failures
    );
}

// ---------------------------------------------------------------------------
// Measure — in-process replay latency (unit latency, not production)
// ---------------------------------------------------------------------------

#[test]
fn in_process_replay_latency_over_one_thousand_calls() {
    let world = W::new();
    let calls = Cell::new(0u32);
    let (tree, _, _) = learn(&world, &calls);
    let replay = query(QueryKind::ResolveSymbol, "delta");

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
        "P4 REPLAY LATENCY (in-process, unit, not production): n=1000 p50={p50}ns p95={p95}ns \
         max={}ns model_calls={}",
        samples[999],
        calls.get()
    );
    assert_eq!(
        calls.get(),
        1,
        "1000 replays still cost the one deliberate call"
    );
}
