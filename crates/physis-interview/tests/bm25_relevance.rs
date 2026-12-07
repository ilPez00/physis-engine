//! Frozen relevance set and candidate measurement for the lexical leg.
//!
//! Plan: `docs/plans/2026-11-12-depth-bm25-tuning.md`. Twenty pairs were read off
//! this repository's own `corpus/` (`corpus/*/*.prim`): seven exact aliases,
//! seven paraphrases, six cross-kind. No external data, no model calls.
//!
//! Two things are measured:
//!
//! 1. The production pipeline (`InterviewIndex::lexical_with`) at the default
//!    parameters — that number is the committed receipt in
//!    `bm25_relevance_baseline.txt`, and this test fails if it drifts.
//! 2. The four candidates. C1 and C2 only change the scorer, so they run through
//!    the production pipeline; C3 changes tokenization at *build* time, so it is
//!    measured with a local index built from the same corpus text and scored by
//!    a local copy of the same formula. The local copy is only trustworthy
//!    because it is required to reproduce the production baseline exactly.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use physis_interview::{fold, fold_text};
use physis_interview::{Corpus, InterviewIndex};
use physis_projection::{Bm25Index, Bm25Params, SearchResult};

/// `(query, expected id in the top 3)`. Hand-labelled from the corpus text —
/// when a pair turns out to be wrong about the corpus, fix the pair and say why
/// in the commit, never the scorer.
const PAIRS: &[(&str, &str)] = &[
    // --- 7 exact aliases -------------------------------------------------
    ("deploy", "k8s.deployment"),
    ("rolling deployment", "k8s.deployment.rolling-update"),
    ("readinessProbe", "k8s.probe.readiness"),
    ("one pod per node", "k8s.daemon-set"),
    ("clusterIP None", "k8s.headless-service"),
    ("rollout undo", "k8s.rollback"),
    ("kube-scheduler", "k8s.scheduler"),
    // --- 7 concept paraphrases -------------------------------------------
    (
        "how does a pod leave the load balancer",
        "k8s.probe.readiness",
    ),
    (
        "keep exactly three copies of my app running",
        "k8s.deployment",
    ),
    ("run a job every night at midnight", "k8s.cron-job"),
    ("memory limit kills the container", "k8s.resources.limits"),
    ("share configuration between containers", "k8s.configmap"),
    ("revert to the previous version of the app", "k8s.rollback"),
    (
        "what happens when the observed state drifts",
        "k8s.reconciliation",
    ),
    // --- 6 cross-kind ----------------------------------------------------
    (
        "stop accepting work when the queue is full",
        "design.backpressure",
    ),
    ("share ownership across threads", "rust.arc"),
    (
        "cached entry is no longer true",
        "design.cache-invalidation",
    ),
    (
        "timeouts that pile up layer by layer",
        "design.cascading-timeouts",
    ),
    ("holding a lock across an await", "rust.mutex-across-await"),
    (
        "bounded queue in front of a slow consumer",
        "design.bounded-queue",
    ),
];

/// Tokens the interview index emits for a document or a query. Mirrors
/// `retrieve::build_bm25` (split on whitespace/punctuation, then `fold`) and
/// adds adjacent bigrams when asked.
fn tokens_of(text: &str, bigrams: bool) -> Vec<String> {
    let mut out: Vec<String> = text
        .to_ascii_lowercase()
        .split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .filter(|s| !s.is_empty())
        .map(fold)
        .collect();
    if bigrams {
        let unigrams = out.clone();
        for pair in unigrams.windows(2) {
            out.push(format!("{}_{}", pair[0], pair[1]));
        }
    }
    out
}

/// The index `retrieve::build_bm25` would build, with optional bigrams.
fn build_local(docs: &[(String, String)], bigrams: bool) -> Bm25Index {
    let mut idx = Bm25Index::default();
    for (id, body) in docs {
        let di = idx.doc_ids.len() as u32;
        idx.doc_ids.push(id.clone());
        let mut len = 0usize;
        for t in tokens_of(body, bigrams) {
            len += 1;
            *idx.tokens.entry(t).or_default().entry(di).or_insert(0) += 1;
        }
        idx.doc_len.push(len);
        idx.docs.insert(id.clone(), body.clone());
    }
    idx.n_docs = idx.docs.len();
    idx.avgdl = if idx.n_docs > 0 {
        idx.doc_len.iter().sum::<usize>() as f64 / idx.n_docs as f64
    } else {
        0.0
    };
    idx
}

/// `search_bm25_with`, step for step, plus bigram query tokens.
fn score_local(
    index: &Bm25Index,
    query: &str,
    limit: usize,
    k1: f64,
    b: f64,
    bigrams: bool,
) -> Vec<String> {
    let mut scores: BTreeMap<u32, f64> = BTreeMap::new();
    for term in tokens_of(&fold_text(query), bigrams) {
        let Some(docs) = index.tokens.get(&term) else {
            continue;
        };
        let df = docs.len() as f64;
        if df == 0.0 {
            continue;
        }
        let idf = ((index.n_docs as f64 - df + 0.5) / (df + 0.5))
            .ln()
            .max(0.0);
        for (di, count) in docs {
            let dl = index.doc_len.get(*di as usize).copied().unwrap_or(1) as f64;
            let tf = *count as f64;
            let denom = 1.0 - b + b * dl / index.avgdl;
            *scores.entry(*di).or_insert(0.0) += idf * (tf * (k1 + 1.0)) / (tf + k1 * denom);
        }
    }
    let mut ranked: Vec<(u32, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ranked
        .into_iter()
        .take(limit)
        .filter_map(|(di, _)| index.doc_ids.get(di as usize).cloned())
        .collect()
}

fn hits(top: &[String], want: &str) -> bool {
    top.iter().any(|id| id == want)
}

fn hits_results(top: &[SearchResult], want: &str) -> bool {
    top.iter().any(|r| r.entity_id == want)
}

fn line(label: &str, hits: usize) -> String {
    format!(
        "{label}  recall@3: {hits}/{} ({:.3})",
        PAIRS.len(),
        hits as f64 / PAIRS.len() as f64
    )
}

#[test]
fn candidates_against_the_frozen_relevance_set() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives at <root>/crates/physis-interview")
        .to_path_buf();
    let corpus = Corpus::load_for_tree(&root).expect("the repository corpus loads");

    let started = Instant::now();
    let index = InterviewIndex::build(&corpus);
    let build_ms = started.elapsed().as_secs_f64() * 1000.0;

    // --- production pipeline: C0, C1, C2 ---------------------------------
    let c0: usize = PAIRS
        .iter()
        .filter(|(q, want)| hits_results(&index.lexical_with(q, 3, Bm25Params::default()), want))
        .count();
    let c1: usize = PAIRS
        .iter()
        .filter(|(q, want)| {
            hits_results(
                &index.lexical_with(q, 3, Bm25Params { k1: 1.5, b: 0.75 }),
                want,
            )
        })
        .count();
    let c2: usize = PAIRS
        .iter()
        .filter(|(q, want)| {
            hits_results(
                &index.lexical_with(q, 3, Bm25Params { k1: 1.2, b: 0.0 }),
                want,
            )
        })
        .count();

    // --- local harness: equivalence to production, then C3 ---------------
    let docs: Vec<(String, String)> = corpus
        .primitives()
        .map(|p| (p.id.clone(), p.search_text()))
        .collect();
    let local = build_local(&docs, false);
    let local_bigrams = build_local(&docs, true);
    let local_c0: usize = PAIRS
        .iter()
        .filter(|(q, want)| hits(&score_local(&local, q, 3, 1.2, 0.75, false), want))
        .count();
    let c3: usize = PAIRS
        .iter()
        .filter(|(q, want)| hits(&score_local(&local_bigrams, q, 3, 1.2, 0.75, true), want))
        .count();

    println!(
        "index: {} primaries, {} recipes, build {build_ms:.2} ms",
        index.indexed_primitive_ids().len(),
        index.indexed_recipe_ids().len()
    );
    println!("{}", line("C0 baseline ", c0));
    println!("{}", line("C1 k1=1.5  ", c1));
    println!("{}", line("C2 b=0.0   ", c2));
    println!("{}", line("C3 bigrams ", c3));
    println!("local harness reproduces C0: {}", local_c0 == c0);

    for (label, k1, b, bigrams) in [
        ("C0", 1.2, 0.75, false),
        ("C1", 1.5, 0.75, false),
        ("C2", 1.2, 0.0, false),
        ("C3", 1.2, 0.75, true),
    ] {
        let idx = if bigrams { &local_bigrams } else { &local };
        let misses: Vec<String> = PAIRS
            .iter()
            .filter(|(q, want)| !hits(&score_local(idx, q, 3, k1, b, bigrams), want))
            .map(|(q, want)| {
                format!(
                    "  {q:?} → want {want}, got {:?}",
                    score_local(idx, q, 3, k1, b, bigrams)
                )
            })
            .collect();
        if !misses.is_empty() {
            println!("{label} misses:");
            for m in misses {
                println!("{m}");
            }
        }
    }

    // The local harness is only evidence if it agrees with the pipeline it
    // claims to extend.
    assert_eq!(
        local_c0, c0,
        "the local scorer must reproduce the production baseline before its C3 \
         number means anything"
    );

    // The receipt: C0 must equal the committed baseline line.
    let committed = include_str!("bm25_relevance_baseline.txt")
        .trim()
        .to_string();
    assert_eq!(
        committed,
        line("C0 baseline ", c0),
        "the measured baseline moved away from the committed receipt; \
         a corpus or scorer change re-baselines deliberately, never quietly"
    );

    // Wall-clock is deliberately NOT asserted here. Index build time is a
    // property of the host and its current load, not of relevance, and a full
    // parallel workspace build measured 26.97 ms against this implementation
    // while the same tree measured 22.79 ms idle — so the bound below failed
    // the workspace gate on a machine and a moment, never on a change in
    // behaviour. The regression bound lives in its own #[ignore]d test, the
    // same convention physis-projection already uses for wall-clock
    // assertions (see related_set_perf_under_frame_budget).
    eprintln!("index build: {build_ms:.2} ms (not asserted; see the perf test)");
}

/// The wall-clock regression bound, kept out of the correctness gate.
///
/// The plan's 5 ms budget is NOT met by this implementation (measured 17.2 ms
/// on 2026-11-12, see the plan's status line). This bound only catches a
/// regression; it is not the plan's criterion and must not be read as one.
///
/// Ignored by default because it asserts a duration: run it on an idle box,
/// `cargo test -p physis-interview --test bm25_relevance -- --ignored
/// --nocapture`. A busy host makes it fail without anything having regressed.
#[test]
#[ignore = "wall-clock assertion; run on an idle box with --ignored"]
fn index_build_stays_within_its_measured_regression_bound() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives at <root>/crates/physis-interview")
        .to_path_buf();
    let corpus = Corpus::load_for_tree(&root).expect("the repository corpus loads");

    // The same build the production path performs, timed on its own so the
    // duration is the only thing this test can fail on.
    let started = Instant::now();
    let _index = InterviewIndex::build(&corpus);
    let build_ms = started.elapsed().as_secs_f64() * 1000.0;

    assert!(
        build_ms <= 25.0,
        "build regressed past its measured baseline: {build_ms:.2} ms \
         (measured 17.2 ms on 2026-11-12; the plan's 5 ms criterion is unmet)"
    );
}
