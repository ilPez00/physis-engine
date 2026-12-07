//! P0-C1 / P6: does reflex activation save the expensive engine on a REAL world?
//!
//! The earlier bench (`physis-cognition/tests/reflex_bench.rs`) drove the seam
//! through a four-symbol `WorldView` fake, so the number it printed described the
//! fake, not the world. This bench is the same measurement against
//! `Runtime` — the folded snapshot of a real Rust tree, parsed by the real
//! discover pass, with the real `CALLS` second pass binding callees to canonical
//! ids. Nothing in the assertion path is hand-built: the symbols, the defining
//! files and the call edges are what `Runtime::observe` produced.
//!
//! Five properties, each can-fail:
//!
//! 1. `file_for_symbol` answers a uniquely-defined real symbol with its real path
//!    and refuses a name defined in two files (no pick, no guess).
//! 2. `callers_of` answers from real `CALLS` edges and never from `MAY_CALL`; a
//!    canonical symbol id and its bare name ask the same question.
//! 3. A procedure promoted against the real world answers repeats with **zero**
//!    expensive asks, across a restart (a reload of the same log).
//! 4. The pin a procedure records is the subject's: an unrelated append and a
//!    sibling file's change do not withdraw the answer, while a change to the
//!    defining file does (`the_pin_is_scoped_to_the_subject_not_the_log`).
//!
//! Gate: `cargo test -p physis-runtime --test reflex_world_real`

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use physis_cognition::reflex::{
    compile_from_resolution, Abstain, Action, Case, Expected, Query, QueryKind, ReflexTree,
    ReplayOutcome, ResolutionRecord, SymbolResolution, WorldView as ReflexWorld,
};
use physis_cognition::reflex_engine::ReflexEngine;
use physis_cognition::{
    Capability, Cascade, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State,
};
use physis_kernel::Observation;
use physis_runtime::reflex_world::{
    callers_known, callers_of, defining_file, subject_revision, symbol_resolution, SnapshotWorld,
};
use physis_runtime::Runtime;

/// A small Rust tree with three things the bench needs and cannot fake:
/// a uniquely defined symbol (`alpha`), a callee with two real callers (`beta`),
/// and a name two files define (`gamma`).
fn corpus() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/a.rs"),
        "pub fn alpha() -> u32 {\n    beta() + 1\n}\n\n\
         pub fn beta() -> u32 {\n    1\n}\n\n\
         pub fn gamma() -> u32 {\n    beta()\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/b.rs"),
        "pub fn gamma() -> u32 {\n    2\n}\n",
    )
    .unwrap();
    dir
}

/// The expensive rung: counts its asks and answers like a resolver would.
struct ExpensiveEngine {
    asks: AtomicU32,
    answer: String,
}
impl DecisionEngine for ExpensiveEngine {
    fn id(&self) -> &'static str {
        "expensive:model"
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
        self.asks.fetch_add(1, Ordering::Relaxed);
        let selected = options
            .iter()
            .find(|o| o.id == self.answer)
            .map(|o| o.id.clone());
        Ok(Some(Decision {
            selected,
            probabilities: options.iter().map(|o| (o.id.clone(), 0.9)).collect(),
            confidence: 0.9,
            backend: "expensive:model".into(),
            latency_ms: 5,
        }))
    }
    fn score(&self, _s: &State, _c: &Criterion) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }
    fn check(&self, _s: &State, _p: &Proposition) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }
}

fn state_for(subject: &str) -> State {
    State {
        description: "resolve this symbol to its file".into(),
        refs: vec![subject.into()],
        metrics: BTreeMap::new(),
    }
}

fn options() -> Vec<OptionCandidate> {
    ["src/a.rs", "src/b.rs"]
        .iter()
        .map(|id| OptionCandidate {
            id: (*id).to_string(),
            semantic_description: id.to_string(),
            tags: vec![],
        })
        .collect()
}

/// Promote one `ResolveSymbolToFile` procedure per subject, verified against the
/// real world — promotion refuses rather than trusting the caller.
fn promoted(world: &impl ReflexWorld, subjects: &[&str]) -> ReflexTree {
    let mut tree = ReflexTree::new();
    for s in subjects {
        let answer = world
            .file_for_symbol(s)
            .unwrap_or_else(|| panic!("the real world must define {s} in exactly one file"));
        let query = Query::new(QueryKind::ResolveSymbol, *s);
        let record = ResolutionRecord {
            query: query.clone(),
            value: answer.clone(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: (*s).to_string(),
            },
        };
        let p = compile_from_resolution(&record, "reflex-world-real bench").expect("compiles");
        tree.promote(
            p,
            &[Case {
                query,
                expected: Expected::Value(answer),
            }],
            world,
        )
        .expect("a real, uniquely-defined symbol verifies");
    }
    tree
}

#[test]
fn the_adapter_answers_only_what_the_real_world_can_prove() {
    let dir = corpus();
    let (rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();

    // 1. A unique symbol resolves to its real file; the two-file name does not.
    assert_eq!(
        defining_file(&rt.snap, "alpha").as_deref(),
        Some("src/a.rs"),
        "alpha is defined in exactly one real file"
    );
    assert_eq!(
        defining_file(&rt.snap, "gamma"),
        None,
        "gamma is defined in two files: the adapter must refuse, not pick"
    );
    assert_eq!(
        symbol_resolution(&rt.snap, "gamma"),
        SymbolResolution::Ambiguous(vec!["src/a.rs".into(), "src/b.rs".into()]),
        "the adapter preserves the cause and names both defining files"
    );
    assert_eq!(
        symbol_resolution(&rt.snap, "ghost"),
        SymbolResolution::Unknown,
        "absence is distinct from ambiguity"
    );
    assert_eq!(
        defining_file(&rt.snap, ""),
        None,
        "an empty name is not a symbol"
    );

    // A canonical id is answered without a search, and a phantom id is refused.
    assert_eq!(
        defining_file(&rt.snap, "symbol:src/a.rs::alpha").as_deref(),
        Some("src/a.rs")
    );
    assert_eq!(defining_file(&rt.snap, "symbol:src/a.rs::nope"), None);

    // 2. Callers come from real CALLS edges, sorted, and the callers of the
    //    ambiguous name are not presented as one set.
    let beta_callers = callers_of(&rt.snap, "beta");
    assert_eq!(
        beta_callers,
        vec![
            "symbol:src/a.rs::alpha".to_string(),
            "symbol:src/a.rs::gamma".to_string()
        ],
        "both real call sites of beta are recorded, and only them: {beta_callers:?}"
    );
    assert_eq!(
        callers_known(&rt.snap, "beta"),
        Some(beta_callers.clone()),
        "known callers remain an answer, not an unknown result"
    );
    assert!(
        callers_of(&rt.snap, "alpha").is_empty(),
        "nothing calls alpha; an empty set is the honest answer"
    );
    assert_eq!(
        callers_known(&rt.snap, "alpha"),
        Some(Vec::new()),
        "the world knows alpha even though it has no callers"
    );
    assert_eq!(
        callers_known(&rt.snap, "ghost"),
        None,
        "the world cannot claim an empty caller set for an unknown name"
    );
    assert_eq!(
        callers_of(&rt.snap, "symbol:src/a.rs::beta"),
        beta_callers,
        "a canonical id asks the same caller question as its bare name"
    );
}

#[test]
fn activation_saves_the_model_on_real_tasks_across_a_restart() {
    let dir = corpus();
    let (rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let rt = Arc::new(SnapshotWorld::of(&rt));

    let subjects = ["alpha", "beta"];
    let repeats = 3u32;
    let tasks = subjects.len() as u32 * repeats;

    // Baseline: no reflex rung — every repeated task reaches the model.
    let base = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: "src/a.rs".into(),
    });
    let baseline = Cascade::new(vec![base.clone()], 0.8, 0.1);
    for _ in 0..repeats {
        for s in subjects {
            let _ = baseline.decide(&state_for(s), &options());
        }
    }
    let baseline_asks = base.asks.load(Ordering::Relaxed);
    assert_eq!(
        baseline_asks, tasks,
        "without reflexes every ask is expensive"
    );

    // The learned state: procedures promoted against THIS world, pinned to its
    // revision.
    let tree = Arc::new(Mutex::new(promoted(rt.as_ref(), &subjects)));
    let model = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: "src/a.rs".into(),
    });
    let reflex = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&rt),
    ));
    let activated = Cascade::new(vec![reflex, model.clone()], 0.8, 0.1);

    for _ in 0..repeats {
        for s in subjects {
            let trace = activated.decide(&state_for(s), &options());
            assert_eq!(
                trace.decision.selected.as_deref(),
                Some("src/a.rs"),
                "the reflex answers the real file for {s}"
            );
            assert!(
                trace.decision.backend.starts_with("reflex:"),
                "the answer came from the reflex, not the model: {}",
                trace.decision.backend
            );
        }
    }
    let activated_asks = model.asks.load(Ordering::Relaxed);

    // 3. Restart: reload the same log and the same procedures still answer at 0.
    let reloaded_rt = Runtime::load(dir.path()).unwrap();
    let reloaded = Arc::new(SnapshotWorld::of(&reloaded_rt));
    assert_eq!(
        reloaded.revision(),
        rt.revision(),
        "a restart does not move the world revision"
    );
    let model_after_restart = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: "src/a.rs".into(),
    });
    let reflex_after = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&reloaded),
    ));
    let activated_after = Cascade::new(vec![reflex_after, model_after_restart.clone()], 0.8, 0.1);
    for _ in 0..repeats {
        for s in subjects {
            let _ = activated_after.decide(&state_for(s), &options());
        }
    }
    let asks_after_restart = model_after_restart.asks.load(Ordering::Relaxed);

    println!(
        "REFLEX REAL-WORLD BENCH: tasks={tasks} baseline_model_asks={baseline_asks} \
         activated_model_asks={activated_asks} after_restart_model_asks={asks_after_restart} \
         saved={}/{tasks}",
        baseline_asks - activated_asks
    );
    assert_eq!(
        activated_asks, 0,
        "on a world that did not move, every repeat is free"
    );
    assert_eq!(
        asks_after_restart, 0,
        "the saving survives a restart: the pin is the log, not the process"
    );
}

/// The pin is the subject's, not the log's — both directions can fail.
///
/// 1. An append that touches nothing the answer depends on must NOT abstain
///    (the old whole-world pin abstained here, so this assertion is the one that
///    changes behaviour);
/// 2. a change to a sibling file must NOT abstain (the pin is scoped to the
///    defining file, not to the tree);
/// 3. a change to the defining file MUST abstain, with both revisions named,
///    and the cascade must ask the expensive rung again.
///
/// In each step the whole-world revision is asserted to have moved, so none of
/// the three can pass by the log not growing.
#[test]
fn the_pin_is_scoped_to_the_subject_not_the_log() {
    let dir = corpus();
    let (runtime, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let world = Arc::new(SnapshotWorld::of(&runtime));
    let subjects = ["alpha", "beta"];
    let tree = Arc::new(Mutex::new(promoted(world.as_ref(), &subjects)));
    let pins: BTreeMap<&str, u64> = subjects
        .iter()
        .map(|s| {
            (
                *s,
                subject_revision(&world.snap, s)
                    .unwrap_or_else(|| panic!("a real, unique symbol {s} has a subject revision")),
            )
        })
        .collect();
    let log_before = world.revision().expect("the log has a revision");

    // 1. An unrelated append: a `remember`-shaped row that names no file.
    physis_store::append_observation(
        &runtime.paths,
        Observation::new("test", "an unrelated note about the weather")
            .by("reflex-world-real bench"),
    )
    .expect("append");
    let unrelated_rt = Runtime::load(dir.path()).unwrap();
    let unrelated = Arc::new(SnapshotWorld::of(&unrelated_rt));
    assert_ne!(
        unrelated.revision().unwrap(),
        log_before,
        "the log grew, so the whole-world revision moved"
    );
    for s in subjects {
        assert_eq!(
            subject_revision(&unrelated.snap, s),
            Some(pins[s]),
            "an unrelated append cannot move {s}'s subject revision"
        );
    }
    let model = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: "src/a.rs".into(),
    });
    let reflex = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&unrelated),
    ));
    let cascade = Cascade::new(vec![reflex, model.clone()], 0.8, 0.1);
    for s in subjects {
        let trace = cascade.decide(&state_for(s), &options());
        assert_eq!(
            trace.decision.selected.as_deref(),
            Some("src/a.rs"),
            "{s} is still answered after an unrelated append"
        );
        assert!(
            trace.decision.backend.starts_with("reflex:"),
            "{s} must answer from the reflex, not the model: {}",
            trace.decision.backend
        );
    }
    assert_eq!(
        model.asks.load(Ordering::Relaxed),
        0,
        "an append that touched no subject costs no model call"
    );

    // 2. A sibling file changes: src/b.rs gains a function. alpha lives in
    //    src/a.rs, so its answer and its pin must not move.
    std::fs::write(
        dir.path().join("src/b.rs"),
        "pub fn gamma() -> u32 {\n    2\n}\n\npub fn delta() -> u32 {\n    3\n}\n",
    )
    .unwrap();
    let (sibling_rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let sibling = SnapshotWorld::of(&sibling_rt);
    assert_ne!(
        sibling.revision().unwrap(),
        unrelated.revision().unwrap(),
        "re-observing the changed sibling grew the log"
    );
    assert_eq!(
        subject_revision(&sibling.snap, "alpha"),
        Some(pins["alpha"]),
        "a sibling file is not alpha's subject"
    );
    assert!(
        matches!(
            tree.lock()
                .unwrap()
                .try_replay(&Query::new(QueryKind::ResolveSymbol, "alpha"), &sibling),
            ReplayOutcome::Solved { .. }
        ),
        "alpha still replays while only a sibling file moved"
    );

    // 3. alpha's own file changes by one byte. Both subjects live in src/a.rs,
    //    so both pins must move and both replays must abstain.
    std::fs::write(
        dir.path().join("src/a.rs"),
        "pub fn alpha() -> u32 {\n    beta() + 2\n}\n\npub fn beta() -> u32 {\n    1\n}\n\npub fn gamma() -> u32 {\n    beta()\n}\n",
    )
    .unwrap();
    let (touched_rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let touched = Arc::new(SnapshotWorld::of(&touched_rt));
    assert_ne!(
        touched.revision().unwrap(),
        sibling.revision().unwrap(),
        "editing the defining file grew the log"
    );
    for s in subjects {
        let current = subject_revision(&touched.snap, s);
        assert_ne!(
            current,
            Some(pins[s]),
            "editing {s}'s defining file must move its subject revision"
        );
        match tree
            .lock()
            .unwrap()
            .try_replay(&Query::new(QueryKind::ResolveSymbol, s), touched.as_ref())
        {
            ReplayOutcome::Abstained {
                reason: Abstain::RevisionChanged { recorded, current },
                ..
            } => {
                assert_eq!(
                    recorded, pins[s],
                    "the refusal names the recorded subject pin"
                );
                assert_eq!(current, subject_revision(&touched.snap, s));
            }
            other => panic!("a procedure pinned to the old file must abstain for {s}: {other:?}"),
        }
    }
    let model_on_touched = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: "src/a.rs".into(),
    });
    let reflex_on_touched = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&touched),
    ));
    let touched_cascade = Cascade::new(vec![reflex_on_touched, model_on_touched.clone()], 0.8, 0.1);
    for s in subjects {
        let _ = touched_cascade.decide(&state_for(s), &options());
    }
    assert_eq!(
        model_on_touched.asks.load(Ordering::Relaxed),
        subjects.len() as u32,
        "a touched file must not be answered from memory: every subject escalates once"
    );
}
