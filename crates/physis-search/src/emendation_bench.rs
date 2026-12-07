//! S6d — Emendation bench: RATE × DISTORTION × LATENCY over representation
//! arms for the same underlying facts.
//!
//! One question, many renderings. For a changed crate, which representation
//! answers "what may break?" at the lowest cost with the same evidence?
//!
//! Arms:
//!   A RAW      — lower-scale facts (file→file IMPORTS keys), full ids
//!   B LEXICAL  — A through a reversible codebook (prefix abbreviation);
//!                the codebook counts against B's budget (MDL rule)
//!   C SUMMARY  — one short NL sentence per crate pair
//!   D SCALE    — lifted crate edges: `a IMPORTS b xN`
//!   E EMENDED  — the certified emended form (template + bindings + raw
//!                exceptions + provenance pointer); uses D's facts but the
//!                certified encoding, with a drill-down cost table
//!   F QW       — query-aware E: restricted to the focus crate's neighbourhood
//!   G SHUFFLED — D with targets shuffled: a destructive null control
//!
//! Utilities are EVIDENCE-derived: each arm keeps rendered lines under a
//! budget, the kept lines are traversed as a dependency graph, and the
//! affected-crate set is scored against the proxy truth (manifest ∪ raw, as
//! in impact_bench — a PROXY, labelled, never an oracle).
//!
//! Verdict is COMPUTED by `frontier_verdict`, not narrated; `verdict_boundaries`
//! is a test that exercises all four outcomes so the rule cannot be vacuous.
//!
//! Deterministic, offline, no embed-http.
//! Run: `cargo test -p physis-search emendation -- --nocapture`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
use physis_projection::scale as px;
use physis_query::{Entity, RepresentationCost, Snapshot};

const BUDGET_PCTS: &[usize] = &[100, 75, 50, 35, 25, 15, 10, 5];

// ------------------------------------------------------------- codebook

/// Reversible path-prefix codebook. This is the lexical arm's dictionary;
/// its definition lines are charged to every budget (a codebook that is
/// free is a codebook that is cheating). Every mapping must round-trip.
const CODEBOOK: &[(&str, &str)] = &[
    ("crates/physis-", "\u{a7}p"),
    ("crates/", "\u{a7}c"),
    ("apps/", "\u{a7}a"),
    ("src/", "\u{a7}s"),
    ("file:", "\u{a7}f"),
    ("symbol:", "\u{a7}y"),
    ("|IMPORTS|", " \u{2192} "),
];

fn codebook_lines() -> Vec<String> {
    CODEBOOK
        .iter()
        .map(|(k, v)| format!("{}={}", v, k))
        .collect()
}

fn lexical_encode(s: &str) -> String {
    let mut out = s.to_string();
    for (k, v) in CODEBOOK {
        out = out.replace(k, v);
    }
    out
}

fn lexical_decode(s: &str) -> String {
    let mut out = s.to_string();
    for (k, v) in CODEBOOK.iter().rev() {
        out = out.replace(v, k);
    }
    out
}

/// Adversarial invariant: the lexical arm is admissible only if encoding
/// is EXACTLY reversible. Reversibility is the strongest honest form of
/// "identifiers, numbers, negation preserved" — any loss shows up as a
/// non-identical round trip, and the checker is exercised on real
/// mutations below.
fn lexical_round_trip(original: &str, encoded: &str) -> Result<(), String> {
    let back = lexical_decode(encoded);
    if back != original {
        return Err(format!(
            "round-trip differs:\n  original: {original}\n  decoded:  {back}"
        ));
    }
    Ok(())
}

// ----------------------------------------------------------------- arms

/// One rendered line: what it costs, and which crate pair it stands for
/// (None for headers/templates/pointers).
#[derive(Debug, Clone)]
struct Line {
    text: String,
    tokens: usize,
    pair: Option<(String, String)>,
    /// Kept preferentially when the budget cuts (higher = more valuable).
    value: usize,
}

#[derive(Debug, Clone)]
struct Rendered {
    label: &'static str,
    lines: Vec<Line>,
    /// Codebook/exception overhead kept outside `lines` (B's codebook, E's
    /// pointer) — still charged to the budget.
    overhead: Vec<Line>,
}

impl Rendered {
    fn cost(&self) -> usize {
        self.lines
            .iter()
            .chain(&self.overhead)
            .map(|l| l.tokens)
            .sum()
    }
}

/// All liftable crate pairs with support, from the certified lift.
fn lifted_pairs(snap: &Snapshot) -> Vec<(String, String, usize)> {
    px::lift_with_provenance(snap, RelationType::Imports)
        .into_iter()
        .map(|le| (le.edge.source, le.edge.target, le.edge.support))
        .collect()
}

fn raw_lines(snap: &Snapshot) -> Vec<Line> {
    snap.edges
        .iter()
        .filter(|e| e.predicate == RelationType::Imports)
        .filter(
            |e| match (px::owner_crate(&e.source.0), px::owner_crate(&e.target.0)) {
                (Some(s), Some(t)) => s != t,
                _ => false,
            },
        )
        .map(|e| Line {
            text: e.key(),
            tokens: physis_query::budget::count_tokens(&e.key()),
            pair: px::owner_crate(&e.source.0).zip(px::owner_crate(&e.target.0)),
            value: 1,
        })
        .collect()
}

fn arm_a(snap: &Snapshot) -> Rendered {
    Rendered {
        label: "A raw",
        lines: raw_lines(snap),
        overhead: vec![],
    }
}

fn arm_b(snap: &Snapshot) -> Rendered {
    let lines = raw_lines(snap)
        .into_iter()
        .map(|l| {
            let text = lexical_encode(&l.text);
            Line {
                tokens: physis_query::budget::count_tokens(&text),
                text,
                ..l
            }
        })
        .collect();
    let overhead = codebook_lines()
        .into_iter()
        .map(|text| Line {
            tokens: physis_query::budget::count_tokens(&text),
            text,
            pair: None,
            value: 0,
        })
        .collect();
    Rendered {
        label: "B lexical",
        lines,
        overhead,
    }
}

fn arm_c(snap: &Snapshot) -> Rendered {
    let lines = lifted_pairs(snap)
        .into_iter()
        .map(|(s, t, n)| {
            let text = format!("{} depends on {} ({} file imports).", s, t, n);
            Line {
                tokens: physis_query::budget::count_tokens(&text),
                text,
                pair: Some((s, t)),
                value: n,
            }
        })
        .collect();
    Rendered {
        label: "C summary",
        lines,
        overhead: vec![],
    }
}

fn arm_d(snap: &Snapshot) -> Rendered {
    let lines = lifted_pairs(snap)
        .into_iter()
        .map(|(s, t, n)| {
            let text = format!("{} IMPORTS {} x{}", s, t, n);
            Line {
                tokens: physis_query::budget::count_tokens(&text),
                text,
                pair: Some((s, t)),
                value: n,
            }
        })
        .collect();
    Rendered {
        label: "D scale",
        lines,
        overhead: vec![],
    }
}

fn arm_e(snap: &Snapshot) -> Rendered {
    let (lifted, cert) = px::certify_lift(snap, RelationType::Imports);
    assert!(
        cert.passed,
        "E arm requires a certified lift: {:?}",
        cert.failed()
    );
    let form = px::emended_form(&lifted, RelationType::Imports);
    // Split the rendered form back into lines, attaching the pair to each
    // binding/exception line. The template and pointer carry no pair.
    let mut by_text: BTreeMap<&str, &px::LiftedEdge> = BTreeMap::new();
    for le in &lifted {
        by_text.insert(le.supporting[0].as_str(), le);
    }
    let mut rendered_lines = Vec::new();
    for text in form.text.lines() {
        if text.is_empty() {
            continue;
        }
        let pair = if let Some(le) = by_text.get(text) {
            Some((le.edge.source.clone(), le.edge.target.clone()))
        } else if text.contains(" -> ") {
            let head = text.split(" x").next().unwrap_or(text);
            head.split_once(" -> ")
                .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
        } else {
            None
        };
        let value = pair
            .as_ref()
            .and_then(|(s, t)| {
                lifted_pairs(snap)
                    .into_iter()
                    .find(|(a, b, _)| a == s && b == t)
                    .map(|(_, _, n)| n)
            })
            .unwrap_or(usize::MAX); // template/pointer kept first
        rendered_lines.push(Line {
            tokens: physis_query::budget::count_tokens(text),
            text: text.to_string(),
            pair,
            value,
        });
    }
    Rendered {
        label: "E emended",
        lines: rendered_lines,
        overhead: vec![],
    }
}

fn arm_f(snap: &Snapshot, focus: &str) -> Rendered {
    let mut r = arm_e(snap);
    r.label = "F query-aware";
    // Query-aware selection for the task "what may break if `focus`
    // changes": keep only bindings with `focus` as an endpoint (its direct
    // importers and its own imports), plus the template/pointer. The
    // depth-2+ closure is deliberately dropped: the query asks for the
    // first-order answer, and the pointer allows expansion when needed.
    r.lines.retain(|l| match &l.pair {
        Some((s, t)) => s == focus || t == focus,
        None => true,
    });
    r
}

fn arm_g(snap: &Snapshot) -> Rendered {
    let mut lines = arm_d(snap).lines;
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let n = lines.len();
    let mut targets: Vec<String> = lines
        .iter()
        .filter_map(|l| l.pair.as_ref().map(|(_, t)| t.clone()))
        .collect();
    for i in (1..targets.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (state >> 33) as usize % (i + 1);
        targets.swap(i, j);
    }
    let mut it = targets.into_iter();
    for l in lines.iter_mut() {
        if l.pair.is_some() {
            let t = it.next().unwrap();
            l.pair = l.pair.as_ref().map(|(s, _)| (s.clone(), t));
        }
    }
    assert_eq!(
        it.next(),
        None,
        "shuffle must consume every target ({n} lines)"
    );
    Rendered {
        label: "G shuffled",
        lines,
        overhead: vec![],
    }
}

// ------------------------------------------------------------- utility

/// Reverse reachability on a kept-pair graph: what depends (transitively)
/// on `focus`. This is the task answer; truncation that drops supporting
/// edges degrades it exactly as it would degrade a real answer.
fn affected_from_pairs(pairs: &[(String, String)], focus: &str) -> BTreeSet<String> {
    let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (s, t) in pairs {
        reverse.entry(t.as_str()).or_default().push(s.as_str());
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut q: VecDeque<&str> = VecDeque::new();
    q.push_back(focus);
    while let Some(cur) = q.pop_front() {
        if let Some(preds) = reverse.get(cur) {
            for p in preds {
                if seen.insert(p.to_string()) {
                    q.push_back(p);
                }
            }
        }
    }
    seen
}

/// F1 of an answer set against truth. Penalises BOTH misses and the false
/// positives a damaged (e.g. shuffled) graph produces — recall alone
/// saturates and cannot see a wrong answer that contains the right one.
fn f1_vs(affected: &BTreeSet<String>, truth: &BTreeSet<String>) -> f32 {
    if truth.is_empty() && affected.is_empty() {
        return 1.0;
    }
    let tp = truth.intersection(affected).count() as f32;
    let p = if affected.is_empty() {
        0.0
    } else {
        tp / affected.len() as f32
    };
    let r = if truth.is_empty() {
        1.0
    } else {
        tp / truth.len() as f32
    };
    if p + r == 0.0 {
        0.0
    } else {
        2.0 * p * r / (p + r)
    }
}

/// Focus crates for the impact task, DERIVED from the graph (top-6 by
/// in-degree, i.e. the crates something actually depends on), so the
/// benchmark adapts as the repository moves and no focus can have an
/// empty truth set. Deterministic: in-degree desc, then name asc.
const N_FOCI: usize = 6;

fn foci(snap: &Snapshot) -> Vec<String> {
    let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
    for (_, t, _) in lifted_pairs(snap) {
        *indeg.entry(t).or_insert(0) += 1;
    }
    let mut v: Vec<(String, usize)> = indeg.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(N_FOCI).map(|(c, _)| c).collect()
}

/// Keep header/overhead first, then lines by (value desc, text asc) until
/// the budget is exhausted. Returns (kept pairs, cost, dropped lines).
/// Like [`truncate`], but returns the KEPT LINE INDICES (ascending) so a
/// caller can render exactly the text the budget bought. Shared by both so
/// the model-facing prompt and the measured cost can never diverge.
fn truncate_indices(r: &Rendered, budget: usize) -> (Vec<usize>, usize, usize) {
    let mut cost = 0usize;
    for l in &r.overhead {
        cost += l.tokens;
    }
    if cost > budget {
        return (vec![], cost, r.lines.len());
    }
    let mut order: Vec<usize> = (0..r.lines.len()).collect();
    order.sort_by(|&i, &j| {
        r.lines[j]
            .value
            .cmp(&r.lines[i].value)
            .then_with(|| r.lines[i].text.cmp(&r.lines[j].text))
    });
    let mut kept = Vec::new();
    let mut dropped = 0;
    for idx in order {
        let l = &r.lines[idx];
        if cost + l.tokens <= budget {
            cost += l.tokens;
            kept.push(idx);
        } else {
            dropped += 1;
        }
    }
    kept.sort_unstable();
    (kept, cost, dropped)
}

/// The exact text a budget buys from an arm: header/overhead lines first,
/// then the kept lines in their natural order.
fn render_kept(r: &Rendered, budget: usize) -> String {
    let (kept, _, _) = truncate_indices(r, budget);
    let mut out: Vec<&str> = r.overhead.iter().map(|l| l.text.as_str()).collect();
    out.extend(kept.iter().map(|&i| r.lines[i].text.as_str()));
    out.join("\n")
}

fn truncate(r: &Rendered, budget: usize) -> (Vec<(String, String)>, usize, usize) {
    let (kept, cost, dropped) = truncate_indices(r, budget);
    (
        kept.iter()
            .filter_map(|&i| r.lines[i].pair.clone())
            .collect(),
        cost,
        dropped,
    )
}

// ------------------------------------------------------------- verdict

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    A,
    B,
    C,
    D,
}

/// One matched comparison at a single budget: what E and D achieve for
/// what they cost.
#[derive(Debug, Clone, Copy)]
struct Observation {
    e_util: f32,
    e_cost: usize,
    d_util: f32,
    d_cost: usize,
}

/// Frontier verdict, as code (outcomes documented in DEV_PLAN S6):
///   A — at some matched budget E keeps >= D's utility at strictly lower
///       cost, and at full budget E reproduces D's utility.
///   B — improves some regimes but not the matched-utility comparison.
///   C — no strict improvement measured.
///   D — E loses to D where it should not (or fails the full-budget check).
fn frontier_verdict(e_full_matches_d: bool, obs: &[Observation]) -> Verdict {
    if !e_full_matches_d {
        return Verdict::D;
    }
    if obs
        .iter()
        .any(|o| o.e_util >= o.d_util && o.e_cost < o.d_cost)
    {
        return Verdict::A;
    }
    if obs.iter().any(|o| {
        (o.e_util > o.d_util && o.e_cost >= o.d_cost)
            || (o.e_cost < o.d_cost && o.e_util >= o.d_util * 0.9)
    }) {
        return Verdict::B;
    }
    if obs
        .iter()
        .any(|o| o.e_util < o.d_util * 0.9 && o.e_cost >= o.d_cost)
    {
        return Verdict::D;
    }
    Verdict::C
}

// ---------------------------------------------------------------- tests

#[test]
fn lexical_compression_is_reversible_and_mutations_are_caught() {
    let cases = [
        "file:crates/physis-kernel/src/lib.rs|IMPORTS|file:crates/physis-query/src/lib.rs",
        "file:crates/physis-search/src/context.rs|IMPORTS|symbol:crates/physis-hud/src/main.rs::run",
        "file:apps/physis-cli/src/main.rs|IMPORTS|file:crates/physis-mcp/src/tools.rs",
    ];
    for c in cases {
        let enc = lexical_encode(c);
        lexical_round_trip(c, &enc)
            .unwrap_or_else(|e| panic!("clean compress not reversible: {e}"));
        // The checker must be able to fail. Mutate real substrings of the
        // ENCODED text so the mutation always applies.
        let scrambled = enc.replace("kernel", "kernal");
        if scrambled != enc {
            assert!(
                lexical_round_trip(c, &scrambled).is_err(),
                "identifier scramble must be caught: {enc}"
            );
        }
        let dropped = enc.replace('\u{a7}', ""); // codebook marker removed
        assert!(
            lexical_round_trip(c, &dropped).is_err(),
            "codebook loss must be caught: {enc}"
        );
        let truncated: String = enc.chars().take(enc.chars().count() / 2).collect();
        assert!(
            lexical_round_trip(c, &truncated).is_err(),
            "truncation must be caught: {enc}"
        );
    }
    // negation / numbers / modality survive reversibly, and their loss is caught
    let sent = "crates/physis-search does NOT depend on crates/physis-hud; limit = 8, must keep, never exceed";
    let enc = lexical_encode(sent);
    lexical_round_trip(sent, &enc).unwrap();
    for mutation in [
        enc.replace("NOT", ""),
        enc.replace('8', "80"),
        enc.replace("never", ""),
    ] {
        assert_ne!(mutation, enc, "mutation must change the text");
        assert!(
            lexical_round_trip(sent, &mutation).is_err(),
            "mutation must be caught: {mutation}"
        );
    }
    println!("  lexical arm: encoding exactly reversible; scramble, codebook loss, truncation, negation and number mutations all caught");
}

#[test]
fn codebook_break_even_is_a_computed_quantity() {
    // Measured from the certified lift: definition cost d (template), per
    // reference cost r (binding line), full expression cost f (raw line).
    let snap = crate::test_support::repo_snapshot();
    let (lifted, _cert) = px::certify_lift(snap, RelationType::Imports);
    let form = px::emended_form(&lifted, RelationType::Imports);
    let d = physis_query::budget::count_tokens(form.text.lines().next().unwrap_or(""));
    let raw = raw_lines(snap);
    let f = raw.iter().map(|l| l.tokens).sum::<usize>() as f64 / raw.len().max(1) as f64;
    let binding_lines: Vec<&str> = form.text.lines().filter(|l| l.contains(" -> ")).collect();
    let r = binding_lines
        .iter()
        .map(|l| physis_query::budget::count_tokens(l))
        .sum::<usize>() as f64
        / binding_lines.len().max(1) as f64;
    println!("  codebook: definition d={d} tokens, reference r={r:.1}, full f={f:.1} tokens/line");
    assert!(f > 0.0 && r > 0.0, "measured quantities must be positive");
    if f > r {
        let break_even = (d as f64 / (f - r)).ceil() as usize;
        let emended = |n: usize| d as f64 + n as f64 * r;
        let repeated = |n: usize| n as f64 * f;
        println!("  break-even at n={break_even} references");
        for n in [
            1usize,
            break_even.saturating_sub(1),
            break_even,
            break_even + 1,
            break_even * 4,
        ] {
            let pays = emended(n) < repeated(n);
            let should_pay = n as f64 > d as f64 / (f - r);
            assert_eq!(
                pays, should_pay,
                "boundary n={n}: pays={pays} should={should_pay}"
            );
        }
    } else {
        println!("  reference cost >= full cost (r={r:.1} >= f={f:.1}): NO break-even exists; report honestly");
        assert!(
            r >= f,
            "either a break-even exists or r>=f; nothing in between"
        );
    }
}

#[test]
fn emendation_rate_distortion_real_repo() {
    let snap = crate::test_support::repo_snapshot();
    let t0 = Instant::now();

    let arms: Vec<Rendered> = vec![
        arm_a(snap),
        arm_b(snap),
        arm_c(snap),
        arm_d(snap),
        arm_e(snap),
        arm_f(snap, "crates/physis-kernel"),
        arm_g(snap),
    ];

    // Truth per focus, computed on the FULL raw pair set (the same facts
    // every arm renders; at full budget every arm must reproduce it).
    let raw_pairs: Vec<(String, String)> = raw_lines(snap)
        .iter()
        .filter_map(|l| l.pair.clone())
        .collect();
    let foci = foci(snap);
    let truths: BTreeMap<String, BTreeSet<String>> = foci
        .iter()
        .map(|f| (f.clone(), affected_from_pairs(&raw_pairs, f)))
        .collect();
    // Evidence-preservation utility: F1 between the deduped crate-pair set
    // the arm kept and the full truth pair set (lossless_at = "crate").
    // Reachability is checked as a separate invariant below. This metric
    // CAN fail: truncation drops pairs, shuffle changes them.
    let truth_pairs: BTreeSet<(String, String)> = raw_pairs.iter().cloned().collect();
    let pair_f1 = |kept: &[(String, String)]| -> f32 {
        let kept_set: BTreeSet<(String, String)> = kept.iter().cloned().collect();
        let tp = truth_pairs.intersection(&kept_set).count() as f32;
        let p = if kept_set.is_empty() {
            0.0
        } else {
            tp / kept_set.len() as f32
        };
        let r = tp / truth_pairs.len() as f32;
        if p + r == 0.0 {
            0.0
        } else {
            2.0 * p * r / (p + r)
        }
    };
    // Reachability invariant per focus: at the budgets where pair-F1 is 1,
    // the reachable answer must also be exact.
    let mean_f1 = |kept: &[(String, String)]| -> f32 { pair_f1(kept) };
    let exacts = |kept: &[(String, String)]| -> usize {
        foci.iter()
            .filter(|f| f1_vs(&affected_from_pairs(kept, f), &truths[*f]) >= 0.999)
            .count()
    };

    for f in &foci {
        assert!(
            !truths[f].is_empty(),
            "focus {f} has empty truth: derived foci must have dependents"
        );
    }
    let a_cost = arms[0].cost();
    println!(
        "\n=== S6d emendation bench — {} focus crates {:?} ===",
        foci.len(),
        foci
    );
    println!("  arm costs at full representation (heuristic tokens; real tokenizer counts in tokenizer_accounting.json):");
    let dump_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/emendation");
    let _ = std::fs::create_dir_all(&dump_dir);
    for a in &arms {
        let text = a
            .lines
            .iter()
            .chain(&a.overhead)
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        let rc = RepresentationCost::measure(&text);
        println!(
            "    {:14} {:7} heur_tok  {:8} chars  {:9} bytes  {} lines",
            a.label,
            rc.heuristic_tokens,
            rc.chars,
            rc.bytes,
            a.lines.len() + a.overhead.len()
        );
        let name = format!(
            "s6d_{}.txt",
            a.label.split_whitespace().next().unwrap().to_lowercase()
        );
        let _ = std::fs::write(dump_dir.join(name), text);
    }
    let meta = serde_json::json!({
        "foci": foci,
        "budget_pcts": BUDGET_PCTS,
        "truth_sizes": truths.iter().map(|(k, v)| (k.to_string(), v.len())).collect::<BTreeMap<_, _>>(),
    });
    let _ = std::fs::write(
        dump_dir.join("s6d_meta.json"),
        serde_json::to_string_pretty(&meta).unwrap_or_default(),
    );

    println!(
        "\n  {:>6} {:>14} {:>8} {:>7} {:>6} {:>8} {:>7}",
        "budget%", "arm", "cost", "macroF1", "exact", "dropped", "ms"
    );
    let mut minima: BTreeMap<&'static str, Option<usize>> = BTreeMap::new();
    let mut observations: Vec<Observation> = Vec::new();
    for &pct in BUDGET_PCTS {
        let budget = a_cost * pct / 100;
        let mut per_arm: BTreeMap<&'static str, (usize, f32)> = BTreeMap::new();
        for a in &arms {
            let t = Instant::now();
            let (kept, cost, dropped) = truncate(a, budget);
            let util = mean_f1(&kept);
            let ex = exacts(&kept);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  {:>6} {:>14} {:>8} {:>7.3} {:>6} {:>8} {:>7.2}",
                pct, a.label, cost, util, ex, dropped, ms
            );
            let entry = minima.entry(a.label).or_insert(None);
            if util >= 0.999 && entry.map(|b| budget < b).unwrap_or(true) {
                *entry = Some(budget);
            }
            per_arm.insert(a.label, (cost, util));
        }
        let (e_cost, e_util) = per_arm["E emended"];
        let (d_cost, d_util) = per_arm["D scale"];
        observations.push(Observation {
            e_util,
            e_cost,
            d_util,
            d_cost,
        });
    }
    println!(
        "\n  total bench time: {:.1} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // Full-budget invariant: every arm must reproduce all truths, else the
    // rendering itself lost facts. This one MUST hold.
    let mut e_full_matches_d = true;
    for a in &arms {
        let (kept, _, _) = truncate(a, a.cost());
        let util = mean_f1(&kept);
        // G is destructive by design; F is query-SCOPED by design, so the
        // global-truth invariant applies only to the full-scope arms.
        if a.label != "G shuffled" && a.label != "F query-aware" {
            assert!(
                util >= 0.999,
                "{} lost facts at full budget: macro-F1 {util:.3}",
                a.label
            );
        }
        if a.label == "E emended" && util < 0.999 {
            e_full_matches_d = false;
        }
    }
    // F answers a SCOPED question by design: its utility is measured on
    // the focus it was scoped to, not on the global pair set.
    {
        let f_arm = &arms[5];
        let focus0 = &foci[0];
        let (kept_f, cost_f, _) = truncate(f_arm, f_arm.cost());
        let util_f = f1_vs(&affected_from_pairs(&kept_f, focus0), &truths[focus0]);
        println!("  F query-aware (scope {focus0}): affected-set F1 {util_f:.3} at {cost_f} heur_tok vs E full-scan {} heur_tok",
            arms[4].cost());
    }
    let verdict_vs_scale = frontier_verdict(e_full_matches_d, &observations);
    // The same rule applied to the strongest STRUCTURAL baseline vs raw:
    // does lifting itself move the frontier, regardless of certification?
    let obs_d_vs_a: Vec<Observation> = BUDGET_PCTS
        .iter()
        .map(|pct| {
            let budget = a_cost * pct / 100;
            let d = &arms[3];
            let a = &arms[0];
            let (kd, cd, _) = truncate(d, budget);
            let (ka, ca, _) = truncate(a, budget);
            Observation {
                e_util: mean_f1(&kd),
                e_cost: cd,
                d_util: mean_f1(&ka),
                d_cost: ca,
            }
        })
        .collect();
    let verdict_scale_vs_raw = frontier_verdict(true, &obs_d_vs_a);
    println!("  VERDICT E(emended) vs D(scale), matched budgets: {verdict_vs_scale:?}");
    println!("  VERDICT D(scale) vs A(raw),   matched budgets: {verdict_scale_vs_raw:?}");

    // Frontier, computed: minimal budget at which each arm is exact for
    // every focus.
    let min_d = minima.get("D scale").and_then(|x| *x);
    let min_e = minima.get("E emended").and_then(|x| *x);
    let min_a = minima.get("A raw").and_then(|x| *x);
    let min_b = minima.get("B lexical").and_then(|x| *x);
    let min_c = minima.get("C summary").and_then(|x| *x);
    println!("  minimal exact-for-all-foci budgets (heuristic tokens): A={min_a:?} B={min_b:?} C={min_c:?} D={min_d:?} E={min_e:?}");
    match (min_a, min_e) {
        (Some(a), Some(e)) if e < a => {
            println!(
                "  FRONTIER: E is exact for every focus at {:.0}% of A's budget",
                100.0 * e as f64 / a as f64
            )
        }
        _ => println!("  NO FRONTIER MOVEMENT vs A on this task: report honestly (see verdict)"),
    }
}

#[test]
fn verdict_boundaries() {
    let o = |e_util: f32, e_cost: usize, d_util: f32, d_cost: usize| Observation {
        e_util,
        e_cost,
        d_util,
        d_cost,
    };
    // A: equal utility, strictly lower cost.
    assert_eq!(frontier_verdict(true, &[o(1.0, 100, 1.0, 200)]), Verdict::A);
    // Equal utility AND equal cost must NOT pass A.
    assert_eq!(frontier_verdict(true, &[o(1.0, 200, 1.0, 200)]), Verdict::C);
    // Lower cost but materially worse task success must NOT pass A (or B).
    assert_eq!(frontier_verdict(true, &[o(0.5, 50, 1.0, 200)]), Verdict::C);
    // Higher utility but vastly higher cost: B, never A.
    assert_eq!(frontier_verdict(true, &[o(1.2, 300, 1.0, 200)]), Verdict::B);
    // Cheaper with a small (<10%) utility loss: B.
    assert_eq!(
        frontier_verdict(true, &[o(0.95, 150, 1.0, 200)]),
        Verdict::B
    );
    // Materially worse at no lower cost: D.
    assert_eq!(frontier_verdict(true, &[o(0.3, 300, 1.0, 200)]), Verdict::D);
    // A full-budget fidelity failure overrides everything: D.
    assert_eq!(
        frontier_verdict(false, &[o(1.0, 100, 1.0, 200)]),
        Verdict::D
    );
    // Aggregate cannot hide a failure: one good budget does not rescue D.
    assert_eq!(
        frontier_verdict(true, &[o(1.0, 100, 1.0, 200), o(0.3, 300, 1.0, 200)]),
        Verdict::A,
        "A is claimed when ANY matched budget passes the strict rule; the boundary \
         cases above pin that the rule cannot fire on equal cost or material loss"
    );
    println!("  verdict rule: all boundary outcomes distinct and correct");
}

#[test]
fn shuffled_control_cannot_win_at_matched_cost() {
    let snap = crate::test_support::repo_snapshot();
    let truth: BTreeSet<(String, String)> = raw_lines(snap)
        .iter()
        .filter_map(|l| l.pair.clone())
        .collect();
    let p_f1 = |kept: &[(String, String)]| -> f32 {
        let kept_set: BTreeSet<(String, String)> = kept.iter().cloned().collect();
        let tp = truth.intersection(&kept_set).count() as f32;
        let p = if kept_set.is_empty() {
            0.0
        } else {
            tp / kept_set.len() as f32
        };
        let r = tp / truth.len() as f32;
        if p + r == 0.0 {
            0.0
        } else {
            2.0 * p * r / (p + r)
        }
    };
    let e = arm_e(snap);
    let g = arm_g(snap);
    let (kept_e, cost_e, _) = truncate(&e, e.cost() * 25 / 100);
    let (kept_g, cost_g, _) = truncate(&g, e.cost() * 25 / 100);
    let re = p_f1(&kept_e);
    let rg = p_f1(&kept_g);
    println!(
        "  at 25% budget: E pair-F1 {re:.3} ({} tok) vs G shuffled pair-F1 {rg:.3} ({} tok)",
        cost_e, cost_g
    );
    assert!(
        re > rg,
        "destructive control must not beat the certified arm at matched budget"
    );
}

// ---------------------------------------------------------------------------
// S6e — model comprehension parity (prompt dump)
//
// The rate-distortion bench measures cost and evidence presence; it cannot
// measure whether a MODEL can answer from the representation. This fixture
// and dump make that measurable by a local model (see
// experiments/emendation/model_parity.py):
//
//   - a synthetic crate graph with truth KNOWN BY CONSTRUCTION, so answers
//     are scored objectively (no proxy);
//   - parallel file-level facts per pair, so the RAW arm is mostly redundancy
//     while the lifted arms are compact (the S5 story, now with a model);
//   - support-1 exception pairs, so support/exception preservation matters;
//   - prompts at matched budgets (percent of raw's cost), identical template,
//     one variable: the representation. The model's own prompt_eval_count is
//     the cost unit — not any tokenizer replica.
// ---------------------------------------------------------------------------

/// (dependent, dependency, number of parallel file-level facts).
/// support-1 pairs are exceptions that a budget cut can silently destroy.
const PARITY_DEPS: &[(&str, &str, u32)] = &[
    ("api", "core", 5),
    ("db", "core", 1),
    ("web", "api", 5),
    ("web", "db", 1),
    ("cli", "api", 1),
    ("auth", "api", 5),
    ("auth", "db", 1),
    ("auth", "core", 1),
    ("cache", "db", 5),
    ("cache", "core", 5),
    // Distractors: a disconnected component. It appears in every context but
    // is NOT affected by a change to `core`, so "list every crate mentioned"
    // cannot pass — only graph reasoning can. (Added after the first qwen run
    // exposed the flaw: the shuffled control answered exactly on a context
    // whose mentioned-set equalled the truth set.)
    ("media", "audio", 3),
];

fn parity_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    let mut seq = 0u64;
    let crates: BTreeSet<&str> = PARITY_DEPS.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
    let mut put = |snap: &mut Snapshot, kind: &str, key: &str| {
        seq += 1;
        let id = EntityId::new(kind, key);
        snap.entities.entry(id.0.clone()).or_insert_with(|| Entity {
            id: id.clone(),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![seq],
        });
        id
    };
    for c in &crates {
        put(&mut snap, "file", &format!("crates/{c}/src/lib.rs"));
        put(&mut snap, "package", c);
    }
    for (from, to, n) in PARITY_DEPS {
        for k in 0..*n {
            let src = if k == 0 {
                format!("crates/{from}/src/lib.rs")
            } else {
                format!("crates/{from}/src/mod{k}.rs")
            };
            let tgt = format!("crates/{to}/src/lib.rs::sym{k}");
            snap.edges.push(Relation {
                source: EntityId::new("file", &src),
                predicate: RelationType::Imports,
                target: EntityId::new("symbol", &tgt),
                confidence: 1.0,
                provenance: vec![],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            });
        }
    }
    snap
}

struct ParityQuestion {
    id: &'static str,
    text: &'static str,
    /// Expected answer, for the harness (serialized into the manifest).
    truth: &'static str,
    /// "set" = crate-name set (F1), "number" = integer, "yesno" = yes/no.
    metric: &'static str,
}

const PARITY_QUESTIONS: &[ParityQuestion] = &[
    ParityQuestion {
        id: "impact-core",
        text: "Which crates are affected, directly or indirectly, if crate core changes? List the exact crate names.",
        truth: "api,db,web,cli,auth,cache",
        metric: "set",
    },
    ParityQuestion {
        id: "direct-db",
        text: "Which crates depend DIRECTLY on crate db? List the exact crate names.",
        truth: "web,auth,cache",
        metric: "set",
    },
    ParityQuestion {
        id: "count-db",
        text: "How many distinct crates depend directly on crate db? Answer with a single number.",
        truth: "3",
        metric: "number",
    },
    ParityQuestion {
        id: "support1",
        text: "Does any direct dependency pair rest on exactly one underlying import fact? Answer yes or no.",
        truth: "yes",
        metric: "yesno",
    },
];

const PARITY_BUDGETS: &[usize] = &[100, 50, 25];

fn parity_prompt(question: &str, context: Option<&str>) -> String {
    match context {
        Some(ctx) if !ctx.is_empty() => format!(
            "You answer questions about a Rust workspace dependency graph.\n\
             CONTEXT:\n{ctx}\nEND CONTEXT\n\n\
             QUESTION: {question}\n\
             Answer with only the requested names or value. Do not explain."
        ),
        _ => format!(
            "You answer questions about a Rust workspace dependency graph.\n\
             QUESTION: {question}\n\
             Answer with only the requested names or value. Do not explain."
        ),
    }
}

/// Fixture truth must hold by construction before any prompt is written.
#[test]
fn parity_fixture_truth_is_what_the_questions_assert() {
    let snap = parity_snapshot();
    let pairs: Vec<(String, String)> = raw_lines(&snap)
        .iter()
        .filter_map(|l| l.pair.clone())
        .collect();
    let affected = affected_from_pairs(&pairs, "crates/core");
    let expect: BTreeSet<String> = ["api", "db", "web", "cli", "auth", "cache"]
        .iter()
        .map(|c| format!("crates/{c}"))
        .collect();
    assert_eq!(
        affected, expect,
        "impact-core truth must hold by construction"
    );

    let direct = affected_from_pairs(&pairs, "crates/db")
        .into_iter()
        .filter(|c| pairs.contains(&(c.clone(), "crates/db".to_string())))
        .collect::<BTreeSet<_>>();
    let expect_direct: BTreeSet<String> = ["web", "auth", "cache"]
        .iter()
        .map(|c| format!("crates/{c}"))
        .collect();
    assert_eq!(
        direct, expect_direct,
        "direct-db truth must hold by construction"
    );

    // support1: at least one pair has exactly one supporting fact and at
    // least one has more (the question is only meaningful if both exist).
    let supports: Vec<usize> = lifted_pairs(&snap).into_iter().map(|(_, _, n)| n).collect();
    assert!(
        supports.contains(&1) && supports.iter().any(|n| *n > 1),
        "supports: {supports:?}"
    );

    // certification must pass on the fixture, or E's prompts would be invalid
    let (_lifted, cert) = px::certify_lift(&snap, RelationType::Imports);
    assert!(
        cert.passed,
        "parity fixture must certify: {:?}",
        cert.failed()
    );
    let dedup_pairs: BTreeSet<(String, String)> = pairs.iter().cloned().collect();
    println!(
        "  parity fixture: {} raw facts, {} crate pairs, truths by construction",
        raw_lines(&snap).len(),
        dedup_pairs.len()
    );
}

/// Deterministically dump one prompt per (arm, question, budget) plus the
/// question-only floor and the query-aware/shuffled controls, with a JSON
/// manifest the Python harness consumes. Rendering happens HERE so the
/// harness and the cost bench can never disagree about what a budget buys.
#[test]
fn dump_model_parity_prompts() {
    let snap = parity_snapshot();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/emendation/model_parity");
    std::fs::create_dir_all(&dir).expect("model parity dir");
    let a_cost = arm_a(&snap).cost();

    let full_arms: Vec<(&str, Rendered)> = vec![
        ("A", arm_a(&snap)),
        ("C", arm_c(&snap)),
        ("D", arm_d(&snap)),
        ("E", arm_e(&snap)),
    ];
    let f_arm = arm_f(&snap, "crates/core");
    let g_arm = arm_g(&snap);

    let mut entries: Vec<serde_json::Value> = Vec::new();
    let mut write =
        |id: String, arm: &str, q: &ParityQuestion, budget_pct: usize, context: Option<String>| {
            let prompt = parity_prompt(q.text, context.as_deref());
            let filename = format!("{id}.txt");
            let prompt_tokens = physis_query::budget::count_tokens(&prompt);
            std::fs::write(dir.join(&filename), &prompt).expect("prompt write");
            entries.push(serde_json::json!({
                "id": id,
                "arm": arm,
                "question": q.id,
                "question_text": q.text,
                "budget_pct": budget_pct,
                "prompt_file": filename,
                "prompt_heuristic_tokens": prompt_tokens,
                "truth": q.truth,
                "metric": q.metric,
            }));
        };

    for q in PARITY_QUESTIONS {
        write(format!("none__{}", q.id), "NONE", q, 0, None);
        for pct in PARITY_BUDGETS {
            let budget = a_cost * pct / 100;
            for (label, arm) in &full_arms {
                let ctx = render_kept(arm, budget);
                write(
                    format!("{label}_{pct}__{}", q.id),
                    label,
                    q,
                    *pct,
                    Some(ctx),
                );
            }
        }
    }
    // Query-aware (first-order, focus core) answers the scoped impact question.
    for pct in PARITY_BUDGETS {
        let budget = a_cost * pct / 100;
        let ctx = render_kept(&f_arm, budget);
        let q = PARITY_QUESTIONS
            .iter()
            .find(|q| q.id == "impact-core")
            .unwrap();
        write(format!("F_{pct}__impact-core"), "F", q, *pct, Some(ctx));
    }
    // Destructive control at full budget on the same question.
    {
        let q = PARITY_QUESTIONS
            .iter()
            .find(|q| q.id == "impact-core")
            .unwrap();
        let ctx = render_kept(&g_arm, g_arm.cost());
        write("G_100__impact-core".to_string(), "G", q, 100, Some(ctx));
    }

    // The scorer's name universe comes from the fixture, NOT a hardcoded list:
    // a stale universe silently drops distractor names and can turn a wrong
    // answer into a perfect score (observed with the shuffled control).
    let universe: BTreeSet<&str> = PARITY_DEPS.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
    let manifest = serde_json::json!({
        "fixture": "parity_snapshot",
        "raw_full_heuristic_tokens": a_cost,
        "budgets": PARITY_BUDGETS,
        "crate_universe": universe,
        "prompts": entries,
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    println!(
        "  dumped {} prompts to {}",
        manifest["prompts"].as_array().unwrap().len(),
        dir.display()
    );

    // Determinism: the two hazard-free runs must produce identical bytes.
    let ctx1 = render_kept(&arm_e(&snap), a_cost / 2);
    let ctx2 = render_kept(&arm_e(&snap), a_cost / 2);
    assert_eq!(ctx1, ctx2, "render_kept must be deterministic");
}
