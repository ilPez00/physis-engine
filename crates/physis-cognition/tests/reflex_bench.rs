//! P6 first measurement: what does reflex activation actually save?
//!
//! Runs the SAME task set through two cascades — with and without the reflex
//! engine — and counts how often the expensive engine was asked. The numbers
//! are printed and asserted; nothing here is a claim without a count behind it.
//!
//! Gate: cargo test -p physis-cognition --test reflex_bench

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use physis_cognition::reflex::{
    compile_from_resolution, Action, Case, Expected, Query, QueryKind, ReflexTree,
    ResolutionRecord, WorldView,
};
use physis_cognition::reflex_engine::ReflexEngine;
use physis_cognition::{
    Capability, Cascade, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State,
};

struct BenchWorld {
    files: BTreeMap<String, String>,
    revision: Option<u64>,
}
impl BenchWorld {
    fn new() -> Self {
        let mut files = BTreeMap::new();
        for s in ["alpha", "beta", "gamma", "delta"] {
            files.insert(s.into(), format!("src/{s}.rs"));
        }
        Self {
            files,
            revision: Some(7),
        }
    }
}
impl WorldView for BenchWorld {
    fn file_for_symbol(&self, s: &str) -> Option<String> {
        self.files.get(s).cloned()
    }
    fn callers_of(&self, _s: &str) -> Option<Vec<String>> {
        None
    }
    fn revision(&self) -> Option<u64> {
        self.revision
    }
}

struct ExpensiveEngine {
    asks: AtomicU32,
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
        state: &State,
        options: &[OptionCandidate],
    ) -> anyhow::Result<Option<Decision>> {
        self.asks.fetch_add(1, Ordering::Relaxed);
        // The "model" resolves the subject to its file, like the real resolver.
        let subject = state.refs.first().cloned().unwrap_or_default();
        let value = format!("src/{subject}.rs");
        let selected = options.iter().find(|o| o.id == value).map(|o| o.id.clone());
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

fn options_for(subjects: &[&str]) -> Vec<OptionCandidate> {
    subjects
        .iter()
        .map(|s| OptionCandidate {
            id: format!("src/{s}.rs"),
            semantic_description: s.to_string(),
            tags: vec![],
        })
        .collect()
}

fn state_for(subject: &str) -> State {
    State {
        description: "resolve".into(),
        refs: vec![subject.into()],
        metrics: BTreeMap::new(),
    }
}

#[test]
fn activation_saves_the_expensive_engine_on_every_familiar_task() {
    let world = Arc::new(BenchWorld::new());
    let subjects = ["alpha", "beta", "gamma", "delta"];

    // Promote one procedure per subject (the "learned" state).
    let mut tree = ReflexTree::new();
    for s in subjects {
        let query = Query::new(QueryKind::ResolveSymbol, s);
        let record = ResolutionRecord {
            query: query.clone(),
            value: format!("src/{s}.rs"),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile { symbol: s.into() },
        };
        let p = compile_from_resolution(&record, "bench").expect("compiles");
        tree.promote(
            p,
            &[Case {
                query,
                expected: Expected::Value(format!("src/{s}.rs")),
            }],
            world.as_ref(),
        )
        .expect("verifies");
    }
    let tree = Arc::new(Mutex::new(tree));

    // Each task is asked TWICE (a repeat occurrence is the point of a reflex).
    let repeats = 2;
    let tasks = subjects.len() * repeats;

    // Baseline: no reflex engine — every ask reaches the expensive engine.
    let base_expensive = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
    });
    let baseline = Cascade::new(vec![base_expensive.clone()], 0.8, 0.1);
    for _ in 0..repeats {
        for s in subjects {
            let _ = baseline.decide(&state_for(s), &options_for(&subjects));
        }
    }
    let baseline_asks = base_expensive.asks.load(Ordering::Relaxed);

    // Activated: reflex first.
    let act_expensive = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
    });
    let reflex = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&world),
    ));
    let activated = Cascade::new(vec![reflex, act_expensive.clone()], 0.8, 0.1);
    for _ in 0..repeats {
        for s in subjects {
            let trace = activated.decide(&state_for(s), &options_for(&subjects));
            assert_eq!(
                trace.decision.selected.as_deref(),
                Some(format!("src/{s}.rs").as_str())
            );
        }
    }
    let activated_asks = act_expensive.asks.load(Ordering::Relaxed);

    println!(
        "REFLEX BENCH: tasks={tasks} baseline_expensive_asks={baseline_asks} \
         activated_expensive_asks={activated_asks} saved={}",
        baseline_asks - activated_asks
    );
    assert_eq!(
        baseline_asks, tasks as u32,
        "without reflexes every ask is expensive"
    );
    assert_eq!(
        activated_asks, 0,
        "with verified reflexes no ask reaches the model"
    );
    assert!(baseline_asks > activated_asks);
}
