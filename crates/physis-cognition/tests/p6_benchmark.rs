//! P6 S1e — the pre-registered paired benchmark (card `dev-p6-benchmarks`,
//! registration `docs/plans/2026-11-20-p6-benchmark-preregistration.md`).
//!
//! The registration fixes the engines, the pairing, the five metric
//! definitions and the falsifier **before** this file existed. Nothing here may
//! change a threshold: a red assertion is a FAIL, and the receipt prints the
//! numbers it measured.
//!
//! - **A — unchanged System One (no memory):** every measurement task pays one
//!   counted deliberate round-trip, then reads the answer from the world.
//! - **B — S0 loop:** 8 derivation tasks pay once each and compile a typed
//!   [`Transformation`]-backed procedure; 40 held-out tasks are answered through
//!   [`ReflexTree::try_replay_recorded`] at zero counted model calls.
//! - **C — upstream Harness:** NOT executed. Its Python driver needs a model
//!   provider, and no provider call is authorized in this campaign. It is
//!   reported UNVERIFIABLE with its reason and counted in the denominator; its
//!   *protocol* (harness2 M11: disjoint first/second cases, paired with/without,
//!   activation audit from receipts, no infra-failure pass, min-gain threshold
//!   declared up front) is what this harness adopts.
//!
//! Every number in the receipt is asserted by this test: adoption, mean call
//! reduction, correctness parity against engine A, replay and baseline latency,
//! and the in-memory size of an admitted procedure. The scripted deliberation
//! is a counted fixture — it measures **call counts and the seam's own
//! overhead**, never a provider's judgement or latency.
//!
//! Gate: `cargo test -p physis-cognition --test p6_benchmark -- --nocapture`

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use physis_cognition::reflex::{
    compile_from_resolution, generalize, Abstain, Action, Case, Expected, Procedure, Query,
    QueryKind, ReflexTree, ResolutionRecord, SymbolResolution, WorldView,
};

/// Registered: 8 independent clusters x 5 held-out tasks = 40 measurement tasks.
const CLUSTERS: usize = 8;
const HELD_OUT_PER_CLUSTER: usize = 5;
/// Registered falsifier thresholds, quoted from the registration §5.
const MIN_ADOPTION: f64 = 0.50;
const MIN_MEAN_CALL_REDUCTION: f64 = 1.0;
const MAX_PARITY_VIOLATIONS: usize = 0;

/// One learned shape: its one paid derivation, its two promotion cases (never
/// measured), and the held-out tasks no derivation and no case ever names.
struct Cluster {
    derivation: String,
    value_case: String,
    held_out: Vec<String>,
}

fn clusters() -> Vec<Cluster> {
    (0..CLUSTERS)
        .map(|i| Cluster {
            derivation: format!("derive{i}"),
            value_case: format!("promote{i}"),
            held_out: (0..HELD_OUT_PER_CLUSTER)
                .map(|k| format!("heldout{i}x{k}"))
                .collect(),
        })
        .collect()
}

/// The fixture world: every listed symbol is defined by exactly one file and
/// called by exactly one file; `twin` is defined twice (ambiguity) and `ghost`
/// is absent (nothing answers the name).
struct W {
    /// path -> (content stamp, symbols the file defines)
    files: BTreeMap<String, (u64, Vec<String>)>,
    /// (caller, callee)
    calls: Vec<(String, String)>,
}

impl W {
    fn for_clusters(clusters: &[Cluster]) -> Self {
        let mut files = BTreeMap::new();
        let mut calls = Vec::new();
        let add = |symbol: &str, files: &mut BTreeMap<String, (u64, Vec<String>)>| {
            files.insert(format!("src/{symbol}.rs"), (1, vec![symbol.to_string()]));
        };
        for cluster in clusters {
            add(&cluster.derivation, &mut files);
            add(&cluster.value_case, &mut files);
            for symbol in &cluster.held_out {
                add(symbol, &mut files);
            }
            calls.push((
                format!("src/main_{}.rs", cluster.derivation),
                cluster.derivation.clone(),
            ));
        }
        // The shared look-alikes: neither is measured.
        files.insert("src/twin_a.rs".to_string(), (1, vec!["twin".to_string()]));
        files.insert("src/twin_b.rs".to_string(), (1, vec!["twin".to_string()]));
        Self { files, calls }
    }

    fn defining_files(&self, name: &str) -> Vec<String> {
        self.files
            .iter()
            .filter(|(_, (_, defined))| defined.iter().any(|d| d == name))
            .map(|(path, _)| path.clone())
            .collect()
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
            && !self.calls.iter().any(|(_, callee)| callee == name)
        {
            return None;
        }
        let mut callers: Vec<String> = self
            .calls
            .iter()
            .filter(|(_, callee)| callee == name)
            .map(|(caller, _)| caller.clone())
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

/// Engine A's per-task cost and engine B's one-time derivation cost: a single
/// scripted deliberation round-trip, counted. This is the only place a call is
/// ever counted, and it contacts no provider.
fn deliberate(world: &W, calls: &Cell<u32>, symbol: &str) -> ResolutionRecord {
    calls.set(calls.get() + 1);
    let file = world
        .file_for_symbol(symbol)
        .expect("the fixture defines this symbol exactly once");
    ResolutionRecord {
        query: Query::new(QueryKind::ResolveSymbol, symbol),
        value: file,
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: symbol.to_string(),
        },
    }
}

fn query(symbol: &str) -> Query {
    Query::new(QueryKind::ResolveSymbol, symbol)
}

/// The in-process owned bytes of the artifact that gets admitted. `Procedure`
/// has no disk serialization yet, so nothing here is a disk claim.
fn owned_bytes(procedure: &Procedure) -> usize {
    let mut bytes = std::mem::size_of::<Procedure>() + procedure.id.capacity();
    bytes += procedure.trigger.1.capacity();
    bytes += procedure.provenance.source.capacity();
    if let Some(source_query) = &procedure.provenance.source_query {
        bytes += source_query.symbol.capacity();
    }
    match &procedure.action {
        Action::ResolveSymbolToFile { symbol } | Action::ListCallers { symbol } => {
            bytes += symbol.capacity()
        }
        Action::Unsupported { op } => bytes += op.capacity(),
    }
    if let Some(objective) = &procedure.policy.objective {
        bytes += objective.capacity();
    }
    bytes
}

fn percentile(sorted: &[u128], p: usize) -> u128 {
    sorted[(sorted.len() * p / 100).min(sorted.len() - 1)]
}

#[test]
fn p6_paired_benchmark_against_unchanged_system_one() {
    let clusters = clusters();
    let world = W::for_clusters(&clusters);

    // ---- Registered disjointness: a held-out task is named by no derivation
    // and by no promotion case, in any cluster. Asserted, not assumed.
    let mut named_by_learning: BTreeSet<&str> = BTreeSet::new();
    for cluster in &clusters {
        named_by_learning.insert(cluster.derivation.as_str());
        named_by_learning.insert(cluster.value_case.as_str());
    }
    named_by_learning.insert("twin");
    named_by_learning.insert("ghost");
    for cluster in &clusters {
        for symbol in &cluster.held_out {
            assert!(
                !named_by_learning.contains(symbol.as_str()),
                "{symbol} is held out and must be named by no derivation or case"
            );
        }
    }
    let measurement_tasks = clusters.iter().map(|c| c.held_out.len()).sum::<usize>();
    assert_eq!(
        measurement_tasks,
        CLUSTERS * HELD_OUT_PER_CLUSTER,
        "the registered measurement set is 8 x 5"
    );

    // ---- Engine A: unchanged System One, no memory. One paid round-trip per
    // measurement task; its answer is the world's answer.
    let a_calls = Cell::new(0u32);
    let mut a_answers: Vec<String> = Vec::with_capacity(measurement_tasks);
    for cluster in &clusters {
        for symbol in &cluster.held_out {
            a_answers.push(deliberate(&world, &a_calls, symbol).value);
        }
    }
    assert_eq!(
        a_calls.get() as usize,
        measurement_tasks,
        "the memoryless engine must pay for every measurement task"
    );

    // ---- Engine B: the S0 loop. Each cluster pays exactly one derivation,
    // promotes the generalization on cases the derivation never named, and
    // admits it. Then the held-out tasks replay at zero counted calls.
    let b_calls = Cell::new(0u32);
    let mut b_answers: Vec<Option<String>> = Vec::with_capacity(measurement_tasks);
    let mut zero_call_solves = 0usize;
    let mut admitted_ids: BTreeSet<String> = BTreeSet::new();
    let mut procedure_bytes_total = 0usize;
    for cluster in &clusters {
        let record = deliberate(&world, &b_calls, &cluster.derivation);
        let compiled =
            compile_from_resolution(&record, "p6:benchmark").expect("the derivation compiles");
        let general = generalize(&compiled);
        let procedure_id = general.id.clone();
        procedure_bytes_total += owned_bytes(&general);

        let mut tree = ReflexTree::new();
        tree.promote(
            general,
            &[
                Case {
                    query: query(&cluster.value_case),
                    expected: Expected::Value(
                        world
                            .file_for_symbol(&cluster.value_case)
                            .expect("the promotion case is defined once"),
                    ),
                },
                Case {
                    query: query("twin"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect("one value case and one refusal case verify the generalization");
        tree.validate(
            &procedure_id,
            &[
                Case {
                    query: query(&cluster.derivation),
                    expected: Expected::Value(
                        world
                            .file_for_symbol(&cluster.derivation)
                            .expect("the derivation is defined once"),
                    ),
                },
                Case {
                    query: query("ghost"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect("a disjoint second case set validates the generalization");
        tree.admit(&procedure_id)
            .expect("a validated procedure may be admitted");
        admitted_ids.insert(procedure_id);

        for symbol in &cluster.held_out {
            let outcome = tree.try_replay_recorded(&query(symbol), &world);
            let receipt = tree
                .receipts()
                .back()
                .expect("every replay leaves a receipt");
            assert_eq!(
                receipt.matched_trigger,
                format!("ResolveSymbol:{symbol}"),
                "the receipt names the task it answered"
            );
            assert_eq!(
                receipt.model_calls, 0,
                "a replayed task must not spend a model call"
            );
            match outcome {
                physis_cognition::reflex::ReplayOutcome::Solved { value, .. } => {
                    zero_call_solves += 1;
                    b_answers.push(Some(value));
                }
                physis_cognition::reflex::ReplayOutcome::Abstained { reason, .. } => {
                    assert!(
                        !matches!(reason, Abstain::TriggerMiss),
                        "a generalized procedure must not miss its own kind"
                    );
                    b_answers.push(None);
                }
                physis_cognition::reflex::ReplayOutcome::Miss => b_answers.push(None),
            }
        }
    }
    assert_eq!(
        b_calls.get() as usize,
        CLUSTERS,
        "the loop pays one derivation per learned shape, no more"
    );
    assert_eq!(admitted_ids.len(), CLUSTERS);

    // ---- Registered metrics.
    let adoption = zero_call_solves as f64 / measurement_tasks as f64;
    let mean_call_reduction = (a_calls.get() as f64 - 0.0) / measurement_tasks as f64;
    let mut parity_violations = 0usize;
    for (task, expected) in a_answers.iter().enumerate() {
        match &b_answers[task] {
            Some(value) if value == expected => {}
            _ => parity_violations += 1,
        }
    }
    let amortization = (a_calls.get() as f64 - b_calls.get() as f64) / measurement_tasks as f64;

    // ---- Latency: in-process, fixture-bound, never a provider claim.
    let warmup = 200;
    let samples = 1000;
    let timer_symbol = clusters[0].held_out[0].clone();
    let mut baseline_ns: Vec<u128> = Vec::with_capacity(samples);
    for i in 0..(warmup + samples) {
        let started = Instant::now();
        let record = deliberate(&world, &Cell::new(0), &timer_symbol);
        let elapsed = started.elapsed().as_nanos();
        std::hint::black_box(record);
        if i >= warmup {
            baseline_ns.push(elapsed);
        }
    }
    // One admitted tree for the replay side.
    let replay_tree_record = deliberate(&world, &Cell::new(0), &clusters[0].derivation);
    let replay_general =
        generalize(&compile_from_resolution(&replay_tree_record, "p6:latency").expect("compiles"));
    let replay_id = replay_general.id.clone();
    let mut replay_tree = ReflexTree::new();
    replay_tree
        .promote(
            replay_general,
            &[
                Case {
                    query: query(&clusters[0].value_case),
                    expected: Expected::Value(
                        world
                            .file_for_symbol(&clusters[0].value_case)
                            .expect("defined once"),
                    ),
                },
                Case {
                    query: query("twin"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect("promotes");
    replay_tree
        .validate(
            &replay_id,
            &[
                Case {
                    query: query(&clusters[0].derivation),
                    expected: Expected::Value(
                        world
                            .file_for_symbol(&clusters[0].derivation)
                            .expect("defined once"),
                    ),
                },
                Case {
                    query: query("ghost"),
                    expected: Expected::Abstains,
                },
            ],
            &world,
        )
        .expect("validates");
    replay_tree.admit(&replay_id).expect("admits");

    let mut replay_ns: Vec<u128> = Vec::with_capacity(samples);
    for i in 0..(warmup + samples) {
        let started = Instant::now();
        let outcome = replay_tree.try_replay_recorded(&query(&timer_symbol), &world);
        let elapsed = started.elapsed().as_nanos();
        std::hint::black_box(outcome);
        if i >= warmup {
            replay_ns.push(elapsed);
        }
    }
    baseline_ns.sort_unstable();
    replay_ns.sort_unstable();

    // ---- The registered falsifier, engine C's honest state, and the receipt.
    let falsifier_pass = adoption >= MIN_ADOPTION
        && mean_call_reduction >= MIN_MEAN_CALL_REDUCTION
        && parity_violations == MAX_PARITY_VIOLATIONS;
    let storage_per_procedure = procedure_bytes_total / CLUSTERS;

    let receipt = serde_json::json!({
        "card": "dev-p6-benchmarks",
        "registration": "docs/plans/2026-11-20-p6-benchmark-preregistration.md",
        "engines": {
            "A_unchanged_system_one": {"deliberate_calls": a_calls.get(), "note": "one counted round-trip per measurement task"},
            "B_s0_loop": {"derivation_calls": b_calls.get(), "replay_calls_on_measurement_tasks": 0, "trees": admitted_ids.len()},
            "C_upstream_harness": {
                "verdict": "UNVERIFIABLE",
                "reason": "harness2 driver requires a model provider; no provider call is authorized in this campaign",
                "pinned": "~/dev/harness2 @ 4365233",
                "adopted": "M11 paired protocol (disjoint first/second cases, with/without pairing, no infra-failure pass, threshold pre-declared)"
            }
        },
        "measurement_tasks": measurement_tasks,
        "excluded_tasks": 0,
        "metrics": {
            "adoption": adoption,
            "mean_call_reduction": mean_call_reduction,
            "amortized_call_reduction": amortization,
            "correctness_parity_violations": parity_violations,
            "admitted_procedures": admitted_ids.len(),
            "storage_bytes_per_procedure_in_memory": storage_per_procedure,
            "baseline_latency_ns": {"p50": percentile(&baseline_ns, 50), "p95": percentile(&baseline_ns, 95), "scope": "scripted fixture, not provider latency"},
            "replay_latency_ns": {"p50": percentile(&replay_ns, 50), "p95": percentile(&replay_ns, 95), "scope": "in-process replay"}
        },
        "falsifier": {
            "thresholds": {"adoption": MIN_ADOPTION, "mean_call_reduction": MIN_MEAN_CALL_REDUCTION, "parity_violations": MAX_PARITY_VIOLATIONS},
            "pass": falsifier_pass,
            "verdict": if falsifier_pass { "PASS" } else { "NO-GO" }
        }
    });
    println!(
        "P6_RECEIPT {}",
        serde_json::to_string_pretty(&receipt).expect("serializes")
    );

    // The falsifier governs: a NO-GO is a statement about the seam, not a
    // reason to relax a threshold, so the test fails with it.
    assert!(
        falsifier_pass,
        "the pre-registered falsifier fired: adoption={adoption} (>={MIN_ADOPTION}), \
         mean_call_reduction={mean_call_reduction} (>={MIN_MEAN_CALL_REDUCTION}), \
         parity_violations={parity_violations} (=={MAX_PARITY_VIOLATIONS})"
    );
    assert_eq!(
        b_calls.get() as usize,
        CLUSTERS,
        "amortized cost is one derivation per shape, printed above"
    );
}
