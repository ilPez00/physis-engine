//! S6 / scale-aware context bench: does scale earn its tokens?
//!
//! Three arms under exactly equal budgets (`--budget 800`):
//! - A baseline   — `CompileConfig::default()` (scale off)
//! - B scale-aware — `scale: true` (lifts compete for budget)
//! - C scale-summary — `scale + scale_summary` (covered structural facts are
//!   represented away, exact/lexical evidence survives as exceptions)
//!
//! Five task shapes, because one favourable example is not a measurement:
//! dense crate, leaf crate, cross-module, precise file/symbol, impact-style.
//!
//! Target-evidence recall counts a hit when the evidence reaches the context
//! EITHER as a selected raw fact OR through a selected lift's audited
//! supporting keys — a compressed representation that carries the target's
//! supporting facts has delivered the evidence, and pretending otherwise
//! would score the compression as a recall loss by construction.
//!
//! Deterministic, offline, no `embed-http`: runs in the default gate.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use physis_kernel::RelationType;
use physis_query::{QueryEngine, Snapshot};

use crate::context::{compile_context, CompileConfig, CompiledContext};

const BUDGET: usize = 800;

struct Task {
    name: &'static str,
    query: String,
    focus: Option<String>,
    /// Substring that MUST reach the context for the answer to be useful.
    target: &'static str,
}

/// Dense and leaf crates are DERIVED from the snapshot's IMPORTS degree,
/// not hardcoded, so the bench adapts when the repository moves and says
/// which crates it picked.
fn crate_degree(snap: &Snapshot) -> Vec<(String, usize)> {
    let mut deg: BTreeMap<String, usize> = BTreeMap::new();
    for e in &snap.edges {
        if e.predicate != RelationType::Imports {
            continue;
        }
        let (Some(s), Some(t)) = (
            physis_projection::scale::owner_crate(&e.source.0),
            physis_projection::scale::owner_crate(&e.target.0),
        ) else {
            continue;
        };
        if s == t {
            continue;
        }
        *deg.entry(s).or_default() += 1;
        *deg.entry(t).or_default() += 1;
    }
    let mut v: Vec<(String, usize)> = deg.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

fn tasks(snap: &Snapshot) -> Vec<Task> {
    let deg = crate_degree(snap);
    let dense = deg.first().map(|(c, _)| c.clone()).expect("imports exist");
    let leaf = deg.last().map(|(c, _)| c.clone()).expect("imports exist");
    println!(
        "  dense crate (derived): {dense} ({} incident IMPORTS)",
        deg[0].1
    );
    println!(
        "  leaf crate (derived):  {leaf} ({} incident IMPORTS)",
        deg.last().unwrap().1
    );
    vec![
        Task {
            name: "dense crate",
            query: "observation facts provenance".into(),
            focus: Some(format!("file:{dense}/src/lib.rs")),
            target: "observation",
        },
        Task {
            name: "leaf crate",
            query: "leaf crate structure".into(),
            focus: Some(format!("file:{leaf}/src/lib.rs")),
            target: leaf
                .rsplit('/')
                .next()
                .unwrap_or("crate")
                .to_string()
                .leak(),
        },
        Task {
            name: "cross-module",
            query: "compile context packet strategies budget".into(),
            focus: Some("file:crates/physis-search/src/context.rs".into()),
            target: "context.rs",
        },
        Task {
            name: "precise symbol",
            query: "symbol:crates/physis-search/src/context.rs::compile_context_with".into(),
            focus: Some("symbol:crates/physis-search/src/context.rs::compile_context_with".into()),
            target: "compile_context_with",
        },
        Task {
            name: "impact-style",
            query: "what depends on physis-query".into(),
            focus: Some("package:physis-query".into()),
            target: "physis-query",
        },
    ]
}

/// Did the target evidence reach the context — raw or compressed?
fn recall(cc: &CompiledContext, target: &str) -> bool {
    let raw = cc
        .candidates
        .iter()
        .any(|c| c.selected && c.id.contains(target));
    let compressed = cc.stats.lifted_receipts.iter().any(|r| {
        r.source.contains(target)
            || r.target.contains(target)
            || r.supporting.iter().any(|k| k.contains(target))
    });
    raw || compressed
}

/// Redundant evidence rate: of the selected RAW facts, how many are
/// endpoints of a selected lift's supporting edges (i.e. also present in
/// compressed form). 0 is the goal; > 0 means paying twice.
fn redundancy(cc: &CompiledContext) -> (usize, usize) {
    let covered: BTreeSet<&str> = cc
        .stats
        .lifted_receipts
        .iter()
        .flat_map(|r| r.supporting.iter())
        .flat_map(|k| k.split('|').step_by(2))
        .collect();
    let raw_selected: Vec<&str> = cc
        .candidates
        .iter()
        .filter(|c| c.selected && c.kind != "lift")
        .map(|c| c.id.as_str())
        .collect();
    let dup = raw_selected
        .iter()
        .filter(|id| covered.contains(**id))
        .count();
    (dup, raw_selected.len())
}

/// Provenance completeness: every selected lift's receipt must name a
/// non-zero support and exactly that many supporting keys.
fn provenance_complete(cc: &CompiledContext) -> bool {
    cc.stats
        .lifted_receipts
        .iter()
        .all(|r| r.support > 0 && r.support == r.supporting.len())
}

fn run_arm(
    snap: &Snapshot,
    t: &Task,
    cfg: &CompileConfig,
) -> (CompiledContext, std::time::Duration) {
    let engine = QueryEngine::new(snap);
    let t0 = Instant::now();
    let cc = compile_context(snap, &engine, &t.query, t.focus.as_deref(), cfg);
    (cc, t0.elapsed())
}

#[test]
fn scale_earns_tokens_equal_budget_bench() {
    let snap = crate::test_support::repo_snapshot();
    println!("\n=== S6 scale-aware context, equal budget {BUDGET} tok ===");
    let arms = [
        (
            "A baseline",
            CompileConfig {
                budget: BUDGET,
                ..Default::default()
            },
        ),
        (
            "B scale",
            CompileConfig {
                budget: BUDGET,
                scale: true,
                ..Default::default()
            },
        ),
        (
            "C summary",
            CompileConfig {
                budget: BUDGET,
                scale: true,
                scale_summary: true,
                ..Default::default()
            },
        ),
    ];
    let mut totals = [0usize; 3];
    let mut recall_counts = [0usize; 3];
    let mut lifted_counts = [0usize; 3];
    let mut represented_counts = [0usize; 3];
    let mut exception_counts = [0usize; 3];
    let mut redundant_counts = [0usize; 3];
    let mut raw_counts = [0usize; 3];
    let mut latency = [std::time::Duration::ZERO; 3];

    for t in tasks(snap) {
        println!(
            "\n  task: {}  focus={:?}  target=\"{}\"",
            t.name, t.focus, t.target
        );
        println!(
            "  {:>11} {:>8} {:>8} {:>7} {:>7} {:>7} {:>7} {:>6} {:>6}",
            "arm", "sel_tok", "cand_tok", "lifted", "repre", "excpt", "redund", "recall", "lat_ms"
        );
        for (i, (name, cfg)) in arms.iter().enumerate() {
            let (cc, dt) = run_arm(snap, &t, cfg);
            let hit = recall(&cc, t.target);
            let (dup, raw_n) = redundancy(&cc);
            let ok = provenance_complete(&cc);
            assert!(ok, "{name} produced an incomplete lift receipt");
            assert!(
                cc.stats.selected_tokens <= BUDGET,
                "{name} exceeded the hard budget: {}",
                cc.stats.selected_tokens
            );
            println!(
                "  {:>11} {:>8} {:>8} {:>7} {:>7} {:>7} {:>7} {:>6} {:>6}",
                name,
                cc.stats.selected_tokens,
                cc.stats.candidate_tokens,
                cc.stats.lifted_selected,
                cc.stats.represented_facts,
                cc.stats.exceptions_retained,
                format!("{dup}/{raw_n}"),
                if hit { "yes" } else { "NO" },
                dt.as_millis(),
            );
            totals[i] += cc.stats.selected_tokens;
            lift_i(&mut recall_counts, i, hit);
            lifted_counts[i] += cc.stats.lifted_selected;
            represented_counts[i] += cc.stats.represented_facts;
            exception_counts[i] += cc.stats.exceptions_retained;
            redundant_counts[i] += dup;
            raw_counts[i] += raw_n;
            latency[i] += dt;
        }
    }

    println!("\n  === equal-budget totals over {} tasks ===", 5);
    for (i, (name, _)) in arms.iter().enumerate() {
        println!("  {:>11}  tokens {:>6}  recall {}/5  lifted {:>3}  represented {:>3}  exceptions {:>3}  redundant {}/{}  total_latency {:?}",
                name, totals[i], recall_counts[i], lifted_counts[i],
                represented_counts[i], exception_counts[i],
                redundant_counts[i], raw_counts[i], latency[i]);
    }
    println!();

    // The S6 gate itself, asserted rather than narrated: scale must not
    // LOSE recall. A gain is data, not a failure — report the direction.
    // (Measured 2026-09-29: scale gained 1/5 on the impact-style task
    // because the scale-gated IMPORTS leg surfaces the package relation
    // the baseline could not reach; it paid +9% for it.)
    if recall_counts[1] > recall_counts[0] {
        println!("  NOTE: scale-aware GAINED recall vs baseline ({} vs {}) — cost, not coverage, decides the verdict",
                recall_counts[1], recall_counts[0]);
    }
    if recall_counts[2] > recall_counts[0] {
        println!("  NOTE: scale-summary GAINED recall vs baseline ({} vs {}) — cost, not coverage, decides the verdict",
                recall_counts[2], recall_counts[0]);
    }
    assert!(
        recall_counts[1] >= recall_counts[0],
        "scale-aware arm LOST recall vs baseline ({} vs {})",
        recall_counts[1],
        recall_counts[0]
    );
    assert!(
        recall_counts[2] >= recall_counts[0],
        "scale-summary arm LOST recall vs baseline ({} vs {})",
        recall_counts[2],
        recall_counts[0]
    );
}

fn lift_i(counts: &mut [usize; 3], i: usize, hit: bool) {
    if hit {
        counts[i] += 1;
    }
}
