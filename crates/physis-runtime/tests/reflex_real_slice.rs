//! H2 — reflex activation measured on a REAL slice (pre-registration:
//! `docs/plans/2026-11-21-h2-reflex-real-slice-prereg.md`).
//!
//! The existing real-world bench (`tests/reflex_world_real.rs`) drives the same
//! adapter over a three-file fixture, so its numbers describe the fixture. This
//! bench measures the seam on code it did not write: `crates/physis-cognition/src`
//! at this revision, observed through `Runtime` with the real discover pass and
//! real `CALLS` binding. The store is redirected with `PHYSIS_STORE_DIR`, so the
//! slice is the real tree and the run writes nothing into it.
//!
//! Two arms, because the hypothesis named a slice that cannot answer:
//!
//! - **A (positive):** replays must answer the world's own file, every repeat
//!   must reach the reflex and not the expensive rung, and a name with two
//!   defining files must never be answered by a reflex.
//! - **B (negative):** the Veneto experiment slice holds no symbol. The seam
//!   must answer nothing there and must refuse prose names offered as symbols.
//!
//! Latency is measured where it is real (replay vs the underlying world query).
//! The model rung's latency is **not** measured — the bench is provider-free —
//! so the receipt records `latency_gain_vs_model: UNVERIFIABLE`, never a PASS.
//!
//! Gate: `cargo test -p physis-runtime --test reflex_real_slice`
//! Receipt: `PHYSIS_H2_RECEIPT=<path> cargo test ... -- --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use physis_cognition::reflex::{
    compile_from_resolution, Action, Case, Expected, Query, QueryKind, ReflexTree,
    ResolutionRecord, SymbolResolution, WorldView as ReflexWorld,
};
use physis_cognition::reflex_engine::ReflexEngine;
use physis_cognition::{
    Capability, Cascade, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State,
};
use physis_config::env::MapEnv;
use physis_query::Snapshot;
use physis_runtime::reflex_world::{
    callers_known, callers_of, defining_file, subject_revision, symbol_resolution, SnapshotWorld,
    SymbolIndex,
};
use physis_runtime::Runtime;

const REPEATS: u32 = 3;
const SAMPLE: usize = 64;
const MIN_SUBJECTS: usize = 32;

/// The real Rust slice: this revision's cognition sources, not a fixture.
fn rust_slice() -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/physis-cognition/src");
    p.canonicalize()
        .expect("the cognition sources are in this tree")
}

/// A real data slice with prose, receipts and claims — and no symbols.
fn veneto_slice() -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../experiments/2026-1118-veneto-machinery-export-intel");
    p.is_dir().then(|| p.canonicalize().unwrap_or(p))
}

/// Observe a tree with its store outside the tree, so the slice stays untouched.
fn observe(tree: &Path) -> (Runtime, tempfile::TempDir) {
    let store = tempfile::TempDir::new().expect("temp store");
    let env = MapEnv::new().with(
        "PHYSIS_STORE_DIR",
        store.path().to_str().expect("utf-8 store"),
    );
    let (rt, _found) =
        Runtime::observe_with_env(tree, &Default::default(), &env).expect("observe the real slice");
    (rt, store)
}

/// Names the world resolves to exactly one file, and names it refuses as
/// ambiguous. Both lists come from the world, not from a hand-written list.
fn classify(snap: &Snapshot) -> (Vec<(String, String)>, Vec<String>) {
    let mut names = BTreeSet::new();
    for id in snap.entities.keys() {
        if let Some(rest) = id.strip_prefix("symbol:") {
            if let Some((_file, name)) = rest.rsplit_once("::") {
                if !name.is_empty() {
                    names.insert(name.to_string());
                }
            }
        }
    }
    let mut unique = Vec::new();
    let mut ambiguous = Vec::new();
    for name in names {
        match symbol_resolution(snap, &name) {
            SymbolResolution::Unique(file) => unique.push((name, file)),
            SymbolResolution::Ambiguous(_) => ambiguous.push(name),
            SymbolResolution::Unknown => {}
        }
    }
    // Deterministic spread: sort by file then name, then take an even stride, so
    // the sample is not all `a*` names from one file.
    unique.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let stride = (unique.len() / SAMPLE).max(1);
    unique = unique.into_iter().step_by(stride).take(SAMPLE).collect();
    (unique, ambiguous)
}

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
        metrics: Default::default(),
    }
}

fn options_for(file: &str, decoy: &str) -> Vec<OptionCandidate> {
    [file, decoy]
        .iter()
        .map(|id| OptionCandidate {
            id: (*id).to_string(),
            semantic_description: (*id).to_string(),
            tags: vec![],
        })
        .collect()
}

/// Promote one procedure per subject, verified against the real world: the
/// promotion itself refuses a name the world cannot prove.
fn promoted(world: &impl ReflexWorld, subjects: &[(String, String)]) -> ReflexTree {
    let mut tree = ReflexTree::new();
    for (name, file) in subjects {
        let query = Query::new(QueryKind::ResolveSymbol, name.clone());
        let record = ResolutionRecord {
            query: query.clone(),
            value: file.clone(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: name.clone(),
            },
        };
        let procedure = compile_from_resolution(&record, "h2 reflex real slice").expect("compiles");
        tree.promote(
            procedure,
            &[Case {
                query,
                expected: Expected::Value(file.clone()),
            }],
            world,
        )
        .unwrap_or_else(|v| panic!("promotion of a uniquely-defined real symbol refused: {v:?}"));
    }
    tree
}

fn pct(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn write_receipt(value: &serde_json::Value) {
    let Ok(path) = std::env::var("PHYSIS_H2_RECEIPT") else {
        return;
    };
    if let Some(parent) = Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, serde_json::to_string_pretty(value).expect("json")).expect("receipt");
    println!("H2 RECEIPT: {path}");
}

#[test]
fn activation_on_a_real_slice_answers_correctly_and_costs_no_model_call() {
    let dir = rust_slice();
    let (rt, _store) = observe(&dir);
    let snap = Arc::clone(&rt.snap);
    let (subjects, ambiguous) = classify(&snap);

    let decoy = subjects
        .iter()
        .map(|(_, f)| f.clone())
        .find(|f| Some(f) != subjects.first().map(|(_, f)| f))
        .unwrap_or_else(|| "src/does-not-exist.rs".to_string());

    // Baseline: no reflex rung, every task reaches the expensive engine.
    let baseline_engine = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: subjects.first().map(|(_, f)| f.clone()).unwrap_or_default(),
    });
    let baseline = Cascade::new(vec![baseline_engine.clone()], 0.8, 0.1);
    for _ in 0..REPEATS {
        for (name, file) in &subjects {
            let _ = baseline.decide(&state_for(name), &options_for(file, &decoy));
        }
    }
    let baseline_asks = baseline_engine.asks.load(Ordering::Relaxed);

    // Activation: the same tasks with the verified reflex rung first.
    let world = Arc::new(SnapshotWorld::of(&rt));
    let tree = Arc::new(Mutex::new(promoted(world.as_ref(), &subjects)));
    let model = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: subjects.first().map(|(_, f)| f.clone()).unwrap_or_default(),
    });
    let reflex = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&world),
    ));
    let activated = Cascade::new(vec![reflex.clone(), model.clone()], 0.8, 0.1);

    let mut replay_us: Vec<u128> = Vec::new();
    let mut wrong: Vec<String> = Vec::new();
    let mut not_from_reflex = 0u32;
    for _ in 0..REPEATS {
        for (name, file) in &subjects {
            let started = Instant::now();
            let trace = activated.decide(&state_for(name), &options_for(file, &decoy));
            replay_us.push(started.elapsed().as_micros());
            if trace.decision.selected.as_deref() != Some(file.as_str()) {
                wrong.push(format!(
                    "{name} -> {:?} (world says {file})",
                    trace.decision.selected
                ));
            }
            if !trace.decision.backend.starts_with("reflex:") {
                not_from_reflex += 1;
            }
        }
    }
    let activated_asks = model.asks.load(Ordering::Relaxed);
    replay_us.sort_unstable();

    // The world query the replay sits on, measured on the same sample: this is
    // the honest latency comparison (model latency is not measured here).
    let mut query_us: Vec<u128> = Vec::new();
    for (name, _file) in &subjects {
        let started = Instant::now();
        let answered = defining_file(&snap, name);
        query_us.push(started.elapsed().as_micros());
        assert!(answered.is_some(), "the world must still define {name}");
    }
    query_us.sort_unstable();

    // A name with two defining files must never be answered by a procedure: the
    // composed cascade is asked, and only the expensive rung may answer it.
    let mut ambiguous_tasks = 0u32;
    let mut ambiguous_answered = 0u32;
    for name in &ambiguous {
        let SymbolResolution::Ambiguous(files) = symbol_resolution(&snap, name) else {
            continue;
        };
        let candidates: Vec<OptionCandidate> = files
            .iter()
            .enumerate()
            .map(|(i, id)| OptionCandidate {
                id: id.clone(),
                semantic_description: format!("defining file {i}"),
                tags: vec![],
            })
            .collect();
        let engine = Arc::new(ExpensiveEngine {
            asks: AtomicU32::new(0),
            answer: files[0].clone(),
        });
        let cascade = Cascade::new(vec![reflex.clone(), engine], 0.8, 0.1);
        let trace = cascade.decide(&state_for(name), &candidates);
        ambiguous_tasks += 1;
        if trace.decision.backend.starts_with("reflex:") {
            ambiguous_answered += 1;
        }
    }

    // Arm B: a real data slice must answer only what it can prove. Prose names
    // must be refused, and whatever symbols the slice does hold must resolve or
    // refuse with a cause — never to a file the world does not name.
    let arm_b = veneto_slice().map(|veneto| {
        let (rt_b, _store_b) = observe(&veneto);
        let symbol_names: BTreeSet<String> = rt_b
            .snap
            .entities
            .keys()
            .filter_map(|id| id.strip_prefix("symbol:"))
            .filter_map(|rest| rest.rsplit_once("::").map(|(_f, n)| n.to_string()))
            .collect();
        let prose = ["casefile", "claims", "Comext", "Veneto", "README", "index"];
        let prose_answered = prose
            .iter()
            .filter(|n| defining_file(&rt_b.snap, n).is_some())
            .count();
        // A resolution that names a file the world does not hold would be a
        // fabricated answer; this counts those, not the abstentions.
        let mut slice_symbols = 0u32;
        let mut fabricated = 0u32;
        for name in symbol_names.iter().take(32) {
            slice_symbols += 1;
            if let Some(file) = defining_file(&rt_b.snap, name) {
                if !rt_b.snap.entities.contains_key(&format!("file:{file}")) {
                    fabricated += 1;
                }
            }
        }
        serde_json::json!({
            "present": true,
            "entities": rt_b.snap.entities.len(),
            "symbol_ids": rt_b.snap.entities.keys().filter(|id| id.starts_with("symbol:")).count(),
            "prose_probes": prose.len(),
            "prose_answered": prose_answered,
            "slice_symbols_probed": slice_symbols,
            "fabricated": fabricated,
            "answered": prose_answered as u32 + fabricated,
        })
    });

    let tasks = subjects.len() as u32 * REPEATS;
    let world_size = serde_json::json!({
        "entities": snap.entities.len(),
        "edges": snap.edges.len(),
        "observations": snap.observations.len(),
        "root": dir.display().to_string(),
    });

    let mut falsifiers: Vec<String> = Vec::new();
    if subjects.len() < MIN_SUBJECTS {
        falsifiers.push(format!(
            "sample too small: {} uniquely-defined names (< {MIN_SUBJECTS}) — UNVERIFIABLE, not PASS",
            subjects.len()
        ));
    }
    if !wrong.is_empty() {
        falsifiers.push(format!("wrong answers: {}", wrong.len()));
    }
    if not_from_reflex > 0 {
        falsifiers.push(format!(
            "{not_from_reflex} tasks did not come from the reflex"
        ));
    }
    if ambiguous_answered > 0 {
        falsifiers.push(format!(
            "{ambiguous_answered} ambiguous names were answered"
        ));
    }
    if activated_asks >= baseline_asks {
        falsifiers.push(format!(
            "activation saved nothing: {activated_asks} of {baseline_asks}"
        ));
    }
    if let Some(b) = &arm_b {
        if b["answered"].as_u64().unwrap_or(0) > 0 {
            falsifiers.push(format!("arm B answered {} probes", b["answered"]));
        }
    }

    let verdict = if falsifiers.iter().any(|f| f.starts_with("sample too small")) {
        "UNVERIFIABLE"
    } else if falsifiers.is_empty() {
        "PASS"
    } else {
        "FAIL"
    };

    let receipt = serde_json::json!({
        "experiment": "H2 reflex replay on a real slice",
        "prereg": "docs/plans/2026-11-21-h2-reflex-real-slice-prereg.md",
        "gate": "cargo test -p physis-runtime --test reflex_real_slice",
        "verdict": verdict,
        "falsifiers_fired": falsifiers,
        "world": world_size,
        "arm_a": {
            "subjects": subjects.len(),
            "tasks": tasks,
            "repeats": REPEATS,
            "baseline_model_asks": baseline_asks,
            "activated_model_asks": activated_asks,
            "saved": baseline_asks.saturating_sub(activated_asks),
            "correct": tasks - wrong.len() as u32,
            "wrong": wrong,
            "from_reflex": tasks - not_from_reflex,
            "ambiguous_names": ambiguous.len(),
            "ambiguous_tasks": ambiguous_tasks,
            "ambiguous_answered": ambiguous_answered,
            "replay_latency_us": {
                "p50": pct(&replay_us, 0.50),
                "p95": pct(&replay_us, 0.95),
                "max": replay_us.last().copied().unwrap_or(0),
            },
            "world_query_latency_us": {
                "p50": pct(&query_us, 0.50),
                "p95": pct(&query_us, 0.95),
                "max": query_us.last().copied().unwrap_or(0),
            },
        },
        "arm_b": arm_b.unwrap_or_else(|| serde_json::json!({"present": false})),
        "latency_gain_vs_model": "UNVERIFIABLE",
        "latency_gain_reason": "provider-free bench: the model rung's latency is not measured; \
                                escalation count is the measured cost evidence",
        "engine_latency_claim": "ReflexEngine::choose reported latency_ms=0 before this slice; \
                                 the measurement above replaces that claim",
    });

    println!(
        "H2 REAL-SLICE BENCH: {}",
        serde_json::to_string(&receipt).expect("json")
    );
    write_receipt(&receipt);

    assert!(falsifiers.is_empty(), "H2 falsifier fired: {falsifiers:?}");
}

// ==== H2b gate: the index must answer exactly what the scan answers ====
//
// An indexed answer that differs from the scanning reference is a bug, not an
// optimisation. Exhaustive over every symbol name each world holds (both the
// bare name and the canonical id), plus names the world does not hold.

#[test]
fn indexed_answers_equal_the_scanning_reference() {
    let mut worlds: Vec<(String, Arc<Snapshot>)> = Vec::new();
    let (rt, _store) = observe(&rust_slice());
    worlds.push(("cognition slice".to_string(), Arc::clone(&rt.snap)));
    if let Some(veneto) = veneto_slice() {
        let (rt_b, _store_b) = observe(&veneto);
        worlds.push(("veneto slice".to_string(), Arc::clone(&rt_b.snap)));
    }

    for (label, snap) in worlds {
        let index = SymbolIndex::build(&snap);
        let mut names: BTreeSet<String> = BTreeSet::new();
        for id in snap.entities.keys() {
            if let Some(rest) = id.strip_prefix("symbol:") {
                names.insert(id.clone());
                if let Some((_file, name)) = rest.rsplit_once("::") {
                    if !name.is_empty() {
                        names.insert(name.to_string());
                    }
                }
            }
        }
        // Names the world does not hold: both implementations must refuse, and
        // refuse the same way.
        names.insert(String::new());
        names.insert("this_name_is_not_in_the_world".to_string());
        names.insert("symbol:src/does-not-exist.rs::nothing".to_string());

        for name in &names {
            assert_eq!(
                index.resolution(&snap, name),
                symbol_resolution(&snap, name),
                "{label}: resolution differs for {name:?}"
            );
            assert_eq!(
                index.callers_known(&snap, name),
                callers_known(&snap, name),
                "{label}: callers differ for {name:?}"
            );
            assert_eq!(
                index.subject_revision(&snap, name),
                subject_revision(&snap, name),
                "{label}: revision pin differs for {name:?}"
            );
        }
        assert!(
            label != "cognition slice" || names.len() >= 32,
            "{label}: only {} names compared, the world is too small to prove anything",
            names.len()
        );
        println!(
            "H2b INDEX EQUIVALENCE {label}: {} names (every symbol id + bare name in the world), \
             resolution+callers+revision identical",
            names.len()
        );
    }
}

// ==== H2b — the same seam on the full world (pre-registration:
// `docs/plans/2026-11-21-h2b-big-world-replay-cost.md`) ====
//
// H2 measured replay at p50 505 us on 989 entities and attributed it to the
// O(entities) scan in `defining_files` (plus the edge scans in `callers_of` /
// `subject_revision`). This test measures the same seam on the world this repo
// already folded: 251 681 entities / 451 706 relations / 1 439 920 observations.
//
// The world is loaded read-only (`Runtime::load`); store mtimes are recorded
// before and after so the receipt can state whether the run wrote anything.
//
// Without `PHYSIS_H2_BIG_WORLD` this test prints UNVERIFIABLE and returns: it
// measures a named world, it does not pass without one.
// `PHYSIS_H2_BIG_BUDGET=enforce` turns the B2 budget into an assertion.

const BIG_SAMPLE: usize = 64;
const BIG_REPEATS: u32 = 2;
const BIG_BUDGET_B1_US: u128 = 5_000;
const BIG_BUDGET_B2_US: u128 = 50;
const BIG_MIN_SUBJECTS: usize = 32;

fn big_world() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("PHYSIS_H2_BIG_WORLD")?);
    p.is_dir().then(|| p.canonicalize().unwrap_or(p))
}

/// Store files the load may touch, and their mtimes, so "read-only" is checked
/// rather than asserted.
fn store_mtimes(root: &Path) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for name in ["observations.jsonl", "snapshot-cache.json", "events.jsonl"] {
        let p = root.join(".physis-next").join(name);
        let stamp = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        out.insert(name.to_string(), serde_json::json!(stamp));
    }
    serde_json::Value::Object(out)
}

/// One pass over the entities, because a per-name resolution on 251 k entities
/// is quadratic and would measure the harness instead of the seam. Same
/// semantics as `symbol_resolution`: one defining file and no merge is Unique.
fn classify_one_pass(snap: &Snapshot) -> (Vec<(String, String)>, Vec<String>) {
    let mut by_name: BTreeMap<String, (BTreeSet<String>, bool)> = BTreeMap::new();
    for id in snap.entities.keys() {
        let Some(rest) = id.strip_prefix("symbol:") else {
            continue;
        };
        let Some((file, name)) = rest.rsplit_once("::") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let entry = by_name.entry(name.to_string()).or_default();
        if snap.ambiguous_symbols.contains(id) {
            entry.1 = true;
        }
        entry.0.insert(file.to_string());
    }
    let mut unique: Vec<(String, String)> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for (name, (files, merged)) in by_name {
        match files.len() {
            0 => {}
            1 if !merged => unique.push((name, files.into_iter().next().expect("one file"))),
            _ => ambiguous.push(name),
        }
    }
    unique.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let stride = (unique.len() / BIG_SAMPLE).max(1);
    let unique = unique
        .into_iter()
        .step_by(stride)
        .take(BIG_SAMPLE)
        .collect();
    ambiguous.sort();
    ambiguous.truncate(BIG_SAMPLE);
    (unique, ambiguous)
}

#[test]
fn big_world_replay_cost_is_measured_and_bounded() {
    let Some(root) = big_world() else {
        println!(
            "H2b: UNVERIFIABLE - PHYSIS_H2_BIG_WORLD is not set; \
             this test measures a named world and does not pass without one"
        );
        return;
    };
    let before_store = store_mtimes(&root);
    let load_started = Instant::now();
    let rt = Runtime::load(&root).expect("load the full world read-only");
    let load_ms = load_started.elapsed().as_millis();
    let snap = Arc::clone(&rt.snap);
    let (subjects, ambiguous) = classify_one_pass(&snap);

    let decoy = subjects
        .iter()
        .map(|(_, f)| f.clone())
        .find(|f| Some(f) != subjects.first().map(|(_, f)| f))
        .unwrap_or_else(|| "src/does-not-exist.rs".to_string());

    // The world's own answer, from the scanning implementation, is the truth a
    // replay must reproduce.
    let setup_started = Instant::now();
    let world = Arc::new(SnapshotWorld::of(&rt));
    let tree = Arc::new(Mutex::new(promoted(world.as_ref(), &subjects)));
    let model = Arc::new(ExpensiveEngine {
        asks: AtomicU32::new(0),
        answer: subjects.first().map(|(_, f)| f.clone()).unwrap_or_default(),
    });
    let reflex = Arc::new(ReflexEngine::new(
        QueryKind::ResolveSymbol,
        Arc::clone(&tree),
        Arc::clone(&world),
    ));
    let cascade = Cascade::new(vec![reflex.clone(), model.clone()], 0.8, 0.1);
    let setup_ms = setup_started.elapsed().as_millis();

    let mut replay_us: Vec<u128> = Vec::new();
    let mut wrong: Vec<String> = Vec::new();
    let mut not_from_reflex = 0u32;
    for _ in 0..BIG_REPEATS {
        for (name, file) in &subjects {
            let started = Instant::now();
            let trace = cascade.decide(&state_for(name), &options_for(file, &decoy));
            replay_us.push(started.elapsed().as_micros());
            if trace.decision.selected.as_deref() != Some(file.as_str()) {
                wrong.push(format!(
                    "{name} -> {:?} (world says {file})",
                    trace.decision.selected
                ));
            }
            if !trace.decision.backend.starts_with("reflex:") {
                not_from_reflex += 1;
            }
        }
    }
    let activated_asks = model.asks.load(Ordering::Relaxed);
    replay_us.sort_unstable();

    // The bare world query the replay sits on, and the caller scan the
    // `ListCallers` action would sit on: both are O(world) today.
    let mut lookup_us: Vec<u128> = Vec::new();
    for (name, _file) in &subjects {
        let started = Instant::now();
        let answered = defining_file(&snap, name);
        lookup_us.push(started.elapsed().as_micros());
        assert!(answered.is_some(), "the world must still define {name}");
    }
    lookup_us.sort_unstable();
    let mut callers_us: Vec<u128> = Vec::new();
    for (name, _file) in &subjects {
        let started = Instant::now();
        let _ = callers_of(&snap, name);
        callers_us.push(started.elapsed().as_micros());
    }
    callers_us.sort_unstable();
    // The indexed primitives, same sample: how much of a replay is the adapter
    // and how much is the cascade around it.
    let mut prim_us: Vec<u128> = Vec::new();
    let mut callers_indexed_us: Vec<u128> = Vec::new();
    for (name, _file) in &subjects {
        let started = Instant::now();
        let _ = world.index().resolution(&snap, name);
        let _ = world.index().subject_revision(&snap, name);
        let _ = world.index().callers_known(&snap, name);
        prim_us.push(started.elapsed().as_micros());
    }
    for (name, _file) in &subjects {
        let started = Instant::now();
        let _ = world.index().callers_of(&snap, name);
        callers_indexed_us.push(started.elapsed().as_micros());
    }
    prim_us.sort_unstable();
    callers_indexed_us.sort_unstable();

    // An ambiguous name must never be answered by a procedure.
    let mut ambiguous_answered = 0u32;
    for name in &ambiguous {
        let SymbolResolution::Ambiguous(files) = symbol_resolution(&snap, name) else {
            continue;
        };
        let candidates: Vec<OptionCandidate> = files
            .iter()
            .map(|id| OptionCandidate {
                id: id.clone(),
                semantic_description: id.clone(),
                tags: vec![],
            })
            .collect();
        let engine = Arc::new(ExpensiveEngine {
            asks: AtomicU32::new(0),
            answer: files[0].clone(),
        });
        let composed = Cascade::new(vec![reflex.clone(), engine], 0.8, 0.1);
        if composed
            .decide(&state_for(name), &candidates)
            .decision
            .backend
            .starts_with("reflex:")
        {
            ambiguous_answered += 1;
        }
    }

    let p50 = pct(&replay_us, 0.50);
    let p95 = pct(&replay_us, 0.95);
    let verdict = if subjects.len() < BIG_MIN_SUBJECTS {
        "UNVERIFIABLE"
    } else if !wrong.is_empty() || ambiguous_answered > 0 {
        "FAIL"
    } else if p50 <= BIG_BUDGET_B2_US {
        "PASS"
    } else if p50 <= BIG_BUDGET_B1_US {
        "PASS_B1_ONLY"
    } else {
        "OVER_BUDGET"
    };
    let after_store = store_mtimes(&root);
    let store_untouched = before_store == after_store;

    let receipt = serde_json::json!({
        "experiment": "H2b reflex replay cost on the full world",
        "prereg": "docs/plans/2026-11-21-h2b-big-world-replay-cost.md",
        "gate": "PHYSIS_H2_BIG_WORLD=<tree> cargo test -p physis-runtime --test reflex_real_slice big_world",
        "profile": "dev (cargo test default)",
        "verdict": verdict,
        "budget_us": { "b1_p50": BIG_BUDGET_B1_US, "b2_p50": BIG_BUDGET_B2_US },
        "world": {
            "root": root.display().to_string(),
            "entities": snap.entities.len(),
            "edges": snap.edges.len(),
            "observations": snap.observations.len(),
            "load_ms": load_ms,
            "promotion_and_setup_ms": setup_ms,
            "store_mtimes_before": before_store,
            "store_mtimes_after": after_store,
            "store_untouched": store_untouched,
        },
        "sample": {
            "unique_names": subjects.len(),
            "ambiguous_names": ambiguous.len(),
            "repeats": BIG_REPEATS,
            "tasks": subjects.len() as u32 * BIG_REPEATS,
        },
        "correct": subjects.len() as u32 * BIG_REPEATS - wrong.len() as u32,
        "wrong": wrong,
        "activated_model_asks": activated_asks,
        "not_from_reflex": not_from_reflex,
        "ambiguous_answered": ambiguous_answered,
        "replay_latency_us": { "p50": p50, "p95": p95, "max": replay_us.last().copied().unwrap_or(0) },
        "raw_lookup_latency_us": { "p50": pct(&lookup_us, 0.50), "p95": pct(&lookup_us, 0.95) },
        "callers_latency_us": { "p50": pct(&callers_us, 0.50), "p95": pct(&callers_us, 0.95) },
        "indexed_primitives_latency_us": { "p50": pct(&prim_us, 0.50), "p95": pct(&prim_us, 0.95) },
        "callers_indexed_latency_us": {
            "p50": pct(&callers_indexed_us, 0.50),
            "p95": pct(&callers_indexed_us, 0.95)
        },
        "model_latency": "UNVERIFIABLE (provider-free bench)",
    });

    println!(
        "H2b BIG-WORLD BENCH: {}",
        serde_json::to_string(&receipt).expect("json")
    );
    if let Ok(path) = std::env::var("PHYSIS_H2_BIG_RECEIPT") {
        if let Some(parent) = Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, serde_json::to_string_pretty(&receipt).expect("json"))
            .expect("receipt");
        println!("H2b RECEIPT: {path}");
    }

    assert!(subjects.len() >= BIG_MIN_SUBJECTS, "sample too small");
    assert!(wrong.is_empty(), "wrong answers: {:?}", wrong);
    assert_eq!(ambiguous_answered, 0, "an ambiguous name was answered");
    assert_eq!(activated_asks, 0, "the expensive rung was asked");
    if std::env::var("PHYSIS_H2_BIG_BUDGET").as_deref() == Ok("enforce") {
        assert!(
            p50 <= BIG_BUDGET_B2_US,
            "replay p50 {p50} us is above the B2 budget of {BIG_BUDGET_B2_US} us"
        );
    }
}
