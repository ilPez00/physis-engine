//! S5 / D3 — downstream impact-analysis bench.
//!
//! Question: given a changed crate, which crates are plausibly affected, and
//! which representation answers it cheapest *with provenance*?
//!
//! Arms:
//! - A `raw`      — lower-scale graph, reverse reachability, no lift
//! - B `manifest` — cargo dependency graph (a labelled **proxy**, see below)
//! - C `lifted`   — source-derived crate graph (`physis_projection::scale`)
//! - D `combined` — observed ∪ lifted, every edge attributed to its arm
//!
//! Ground truth, stated honestly:
//! - `FIXTURE` is real ground truth: a constructed crate tree where the
//!   affected set is known *by construction*, and asserted before any arm
//!   runs against it.
//! - `IMPORTS` on the real repository is a **proxy**, not an oracle. Without
//!   compiling there is no independent build-impact oracle; `manifest` is the
//!   standard rebuild proxy. Labelled as a proxy here, in the report, and in
//!   the arm name — never presented as truth.
//!
//! Runs in the default gate: `cargo test -p physis-search impact -- --nocapture`.
//! Deterministic, no network, no `embed-http`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
use physis_projection::scale as px;
use physis_query::{Entity, RepresentationCost, Snapshot};

// ---------------------------------------------------------------- fixture

/// Crate tree as `(dependent, dependency)` pairs — the arrow points from
/// the crate that depends to the crate it depends on:
///
///     b → a      d → a
///     c → b
///
/// "Affected by a change in X" = crates that transitively *depend on* X.
/// So a change in `a` affects `b`, `d` directly and `c` through `b` — the
/// set `{b, c, d}`, and never `a` itself. A change in `c` affects nothing.
/// Written down here and asserted by `fixture_is_what_the_test_claims`
/// before any arm is measured against it.
const FIXTURE_DEPS: &[(&str, &str)] = &[("b", "a"), ("d", "a"), ("c", "b")];
const FIXTURE_TRUTH_A: &[&str] = &["b", "c", "d"];

/// Rebuild the fixture as a snapshot. Each crate gets files and symbols;
/// every dependency pair produces IMPORTS edges in both directions of the
/// pair, because a crate's source importing another crate's source is the
/// lower-scale fact the lift is supposed to recover.
fn fixture_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    let mut seq = 0u64;
    let mut put = |snap: &mut Snapshot, kind: &str, key: &str, label: &str| {
        seq += 1;
        let id = EntityId::new(kind, key);
        snap.entities.entry(id.0.clone()).or_insert_with(|| Entity {
            id: id.clone(),
            kind: kind.into(),
            label: label.into(),
            evidence: vec![seq],
        });
        id
    };
    // Entities: one file + one symbol per crate, plus a package entity.
    let mut files: BTreeMap<String, EntityId> = BTreeMap::new();
    let mut syms: BTreeMap<String, EntityId> = BTreeMap::new();
    for name in ["a", "b", "c", "d"] {
        let f = put(
            &mut snap,
            "file",
            &format!("crates/{name}/src/lib.rs"),
            &format!("{name} lib"),
        );
        files.insert(name.to_string(), f);
        let s = put(
            &mut snap,
            "symbol",
            &format!("crates/{name}/src/lib.rs::entry"),
            &format!("{name}::entry"),
        );
        syms.insert(name.to_string(), s);
        put(&mut snap, "package", name, name);
    }
    // Lower-scale IMPORTS facts: from-file imports to-file, symbol calls
    // symbol. Two lower-scale edges per dependency pair, so support=2.
    for (from, to) in FIXTURE_DEPS {
        for (s, t) in [
            (files[*from].clone(), files[*to].clone()),
            (syms[*from].clone(), syms[*to].clone()),
        ] {
            snap.edges.push(Relation {
                source: s,
                predicate: RelationType::Imports,
                target: t,
                confidence: 1.0,
                provenance: vec![seq],
                derivation: None,
                temporal: TemporalValidity {
                    valid_from: None,
                    valid_until: None,
                    trigger: None,
                    expired_at: None,
                },
            });
        }
    }
    // Manifest layer for the same pairs: package:X dep-> dep:Y.
    for (from, to) in FIXTURE_DEPS {
        snap.edges.push(Relation {
            source: EntityId::new("package", from),
            predicate: RelationType::DependsOn,
            target: EntityId::new("dep", to),
            confidence: 1.0,
            provenance: vec![seq],
            derivation: None,
            temporal: TemporalValidity {
                valid_from: None,
                valid_until: None,
                trigger: None,
                expired_at: None,
            },
        });
    }
    snap
}

// ------------------------------------------------------------------ arms

/// One arm's answer for one changed crate: the affected set plus what it
/// cost to produce, so recall is never reported without the price.
#[derive(Debug, Clone, PartialEq)]
struct Answer {
    affected: BTreeSet<String>,
    /// Edges/nodes touched to produce the answer. The cost side of the table.
    traversed: usize,
    /// Edges in the representation the arm searched, i.e. the graph size
    /// that had to be resident. Distinct from `traversed`.
    representation_nodes: usize,
}

/// Arm A — reverse reachability over the raw lower-scale graph.
///
/// Walks IMPORTS backwards from every entity owned by the changed crate,
/// collecting the owning crate of each predecessor. Transitive by
/// construction (the fixture's `a→b→c` requires it), which is exactly the
/// point: the lift is not the thing providing transitivity, the graph is.
fn arm_raw(snap: &Snapshot, changed: &str) -> Answer {
    let from = format!("crates/{changed}");
    let mut traversed = 0usize;
    let mut affected = BTreeSet::new();
    let mut reverse: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &snap.edges {
        if e.predicate != RelationType::Imports {
            continue;
        }
        reverse
            .entry(e.target.0.clone())
            .or_default()
            .push(e.source.0.clone());
    }
    let mut roots: Vec<String> = snap
        .entities
        .values()
        .filter(|e| px::owner_crate(&e.id.0).as_deref() == Some(from.as_str()))
        .map(|e| e.id.0.clone())
        .collect();
    roots.sort();
    let mut seen: BTreeSet<String> = roots.iter().cloned().collect();
    let mut queue: VecDeque<String> = roots.into_iter().collect();
    while let Some(id) = queue.pop_front() {
        for prev in reverse.get(&id).into_iter().flatten() {
            traversed += 1;
            if !seen.insert(prev.clone()) {
                continue;
            }
            if let Some(owner) = px::owner_crate(prev) {
                if owner != from {
                    affected.insert(owner);
                }
            }
            queue.push_back(prev.clone());
        }
    }
    Answer {
        affected,
        traversed,
        representation_nodes: snap.edges.len(),
    }
}

/// Arm B — manifest reverse-closure. **A labelled proxy, not an oracle.**
/// Workspace-internal targets only; external deps are excluded because a
/// source-code arm can never claim them, so including them would compare
/// two arms on different questions.
fn arm_manifest(snap: &Snapshot, changed: &str) -> Answer {
    let deps = px::observed_crate_deps_scoped(snap);
    let mut reverse: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &deps.workspace {
        reverse
            .entry(e.target.clone())
            .or_default()
            .push(e.source.clone());
    }
    let from = format!("crates/{changed}");
    let mut affected = BTreeSet::new();
    let mut traversed = 0usize;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::from([from.clone()]);
    while let Some(id) = queue.pop_front() {
        for prev in reverse.get(&id).into_iter().flatten() {
            traversed += 1;
            if !seen.insert(prev.clone()) {
                continue;
            }
            affected.insert(prev.clone());
            queue.push_back(prev.clone());
        }
    }
    affected.remove(&from);
    Answer {
        affected,
        traversed,
        representation_nodes: deps.workspace.len(),
    }
}

/// Arm C — the lifted crate graph from `physis_projection::scale`.
fn arm_lifted(snap: &Snapshot, changed: &str) -> (Answer, Vec<px::Edge>) {
    let edges = px::lift(snap, RelationType::Imports);
    let from = format!("crates/{changed}");
    let mut reverse: BTreeMap<String, Vec<&px::Edge>> = BTreeMap::new();
    for e in &edges {
        reverse.entry(e.target.clone()).or_default().push(e);
    }
    let mut affected = BTreeSet::new();
    let mut traversed = 0usize;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::from([from.clone()]);
    while let Some(id) = queue.pop_front() {
        for e in reverse.get(&id).into_iter().flatten() {
            traversed += 1;
            if !seen.insert(e.source.clone()) {
                continue;
            }
            affected.insert(e.source.clone());
            queue.push_back(e.source.clone());
        }
    }
    affected.remove(&from);
    (
        Answer {
            affected,
            traversed,
            representation_nodes: edges.len(),
        },
        edges,
    )
}

/// Arm D — observed ∪ lifted, every edge attributed to the arm that
/// produced it, so a union hit can be audited back to its origin.
fn arm_combined(snap: &Snapshot, changed: &str) -> (Answer, BTreeMap<String, &'static str>) {
    let manifest = arm_manifest(snap, changed);
    let (lifted, lift_edges) = arm_lifted(snap, changed);
    let mut affected: BTreeSet<String> =
        manifest.affected.union(&lifted.affected).cloned().collect();
    let from = format!("crates/{changed}");
    affected.remove(&from);

    let mut origin: BTreeMap<String, &'static str> = BTreeMap::new();
    for c in &lifted.affected {
        origin.insert(c.clone(), "lifted");
    }
    for c in &manifest.affected {
        origin.insert(c.clone(), "manifest"); // manifest wins on overlap: it is the stronger evidence
    }
    let n = manifest.traversed + lifted.traversed;
    (
        Answer {
            affected,
            traversed: n,
            representation_nodes: manifest.representation_nodes + lift_edges.len(),
        },
        origin,
    )
}

// --------------------------------------------------------------- scoring

/// Recall/precision against a known truth set. Precision is reported, but
/// the S5 verdict rule does not rest on it — see `passes_verdict`.
fn score(answer: &Answer, truth: &BTreeSet<String>) -> (f32, f32, usize) {
    let hit = answer.affected.intersection(truth).count();
    let recall = if truth.is_empty() {
        1.0
    } else {
        hit as f32 / truth.len() as f32
    };
    let precision = if answer.affected.is_empty() {
        1.0
    } else {
        hit as f32 / answer.affected.len() as f32
    };
    let false_positives = answer.affected.difference(truth).count();
    (recall, precision, false_positives)
}

/// The S5 verdict rule from `DEV_PLAN.md`, as code so it cannot drift from
/// the prose: an arm earns verdict A iff it *matches* the baseline's recall
/// at strictly lower cost, or *beats* the baseline's recall at comparable
/// (not greater) cost. Precision is deliberately absent — perfect precision
/// with incomplete recall fails both clauses, which is the point.
fn passes_verdict(cand_recall: f32, cand_cost: usize, base_recall: f32, base_cost: usize) -> bool {
    (cand_recall >= base_recall && cand_cost < base_cost)
        || (cand_recall > base_recall && cand_cost <= base_cost)
}

// ----------------------------------------------------------------- tests

/// The fixture is the ground truth only if it is what it claims to be.
/// Runs before any measurement; if this fails, every other number here is
/// meaningless and the failure is the whole point of the test.
#[test]
fn fixture_is_what_the_test_claims() {
    let snap = fixture_snapshot();
    let truth: BTreeSet<String> = FIXTURE_TRUTH_A
        .iter()
        .map(|c| format!("crates/{c}"))
        .collect();

    // Manifest layer recovers the truth exactly.
    let b = arm_manifest(&snap, "a");
    assert_eq!(
        b.affected, truth,
        "manifest proxy must recover the fixture truth exactly"
    );

    // The raw layer recovers it too, transitively, through the graph.
    let a = arm_raw(&snap, "a");
    assert_eq!(
        a.affected, truth,
        "raw reverse reachability must be transitive"
    );

    // A leaf change affects nothing.
    let leaf = arm_raw(&snap, "c");
    assert!(
        leaf.affected.is_empty(),
        "leaf change must not affect other crates, got {:?}",
        leaf.affected
    );

    // A crate is never its own dependent.
    assert!(
        !a.affected.contains("crates/a"),
        "changed crate must not appear in its own affected set"
    );
}

/// Fixture, all four arms. A no-network, deterministic assertion that the
/// arms agree with the constructed truth — the measurement half of S5.
#[test]
fn impact_fixture_all_arms() {
    let snap = fixture_snapshot();
    let truth: BTreeSet<String> = FIXTURE_TRUTH_A
        .iter()
        .map(|c| format!("crates/{c}"))
        .collect();

    let a = arm_raw(&snap, "a");
    let b = arm_manifest(&snap, "a");
    let (c, lift_edges) = arm_lifted(&snap, "a");
    let (d, _origin) = arm_combined(&snap, "a");

    for (name, answer) in [
        ("A raw", &a),
        ("B manifest", &b),
        ("C lifted", &c),
        ("D combined", &d),
    ] {
        let (recall, precision, fp) = score(answer, &truth);
        println!(
            "{name:>12}  recall {recall:.2}  precision {precision:.2}  fp {fp}  \
                 traversed {}  repr_nodes {}",
            answer.traversed, answer.representation_nodes
        );
        assert!(
            answer.affected.is_subset(&truth),
            "{name} produced false positives: {:?}",
            answer.affected.difference(&truth)
        );
    }

    // The lift must produce support counts from real lower-scale edges.
    assert!(
        lift_edges.iter().all(|e| e.support > 0),
        "a lifted edge with no support is untraceable"
    );

    // On the fixture, where truth is real, the verdict is COMPUTED, not
    // narrated: arm C must satisfy the rule against arm A.
    let (r_a, _, _) = score(&a, &truth);
    let (r_c, _, _) = score(&c, &truth);
    assert!(
        passes_verdict(r_c, c.traversed, r_a, a.traversed),
        "on real ground truth the lift must match recall at lower cost or beat it: \
             r_c={r_c} cost_c={} vs r_a={r_a} cost_a={}",
        c.traversed,
        a.traversed
    );
}

/// Traceability: every edge arm C or D claims must resolve to at least one
/// lower-scale fact. An untraceable lifted edge is a bug, not a precision
/// loss — this asserts zero of them.
#[test]
fn every_lifted_edge_is_traceable_to_lower_scale() {
    let snap = fixture_snapshot();
    let (_, edges) = arm_lifted(&snap, "a");
    assert!(
        !edges.is_empty(),
        "fixture must lift something, or this proves nothing"
    );

    for e in &edges {
        let backing = snap
            .edges
            .iter()
            .filter(|r| {
                r.predicate == RelationType::Imports
                    && px::owner_crate(&r.source.0).as_deref() == Some(e.source.as_str())
                    && px::owner_crate(&r.target.0).as_deref() == Some(e.target.as_str())
            })
            .count();
        assert_eq!(
            backing, e.support,
            "lifted edge {}→{} claims support {} but {backing} lower-scale edges exist",
            e.source, e.target, e.support
        );
        assert!(
            backing > 0,
            "lifted edge {}→{} has no lower-scale support",
            e.source,
            e.target
        );
    }
}

/// Real repository, arms A–D. The manifest answer is a **proxy**: it is
/// the standard rebuild-impact proxy, and there is no independent
/// build-impact oracle without compiling. Reported as a proxy, always.
///
/// Prints the full table — affected, traversed, representation nodes,
/// representation tokens and a single-run latency — because the S5 report
/// is written from this output and a number nobody printed is a number
/// nobody can check.
#[test]
fn impact_real_repo_manifest_is_a_proxy() {
    let snap = crate::test_support::repo_snapshot();
    let changed = "physis-kernel";

    let t_a = Instant::now();
    let a = arm_raw(snap, changed);
    let lat_a = t_a.elapsed();
    let t_b = Instant::now();
    let b = arm_manifest(snap, changed);
    let lat_b = t_b.elapsed();
    let t_c = Instant::now();
    let (c, lift_edges) = arm_lifted(snap, changed);
    let lat_c = t_c.elapsed();
    let t_d = Instant::now();
    let (d, origin) = arm_combined(snap, changed);
    let lat_d = t_d.elapsed();

    // Every union member is attributed to an arm.
    for crate_id in &d.affected {
        assert!(
            origin.contains_key(crate_id),
            "union member {crate_id} has no originating arm"
        );
    }
    // D is exactly manifest ∪ lifted — no more, no less. If the lift
    // already covered the proxy, D collapses onto the lift, which is the
    // result that would make the union decorative.
    let expected_union: BTreeSet<String> = b.affected.union(&c.affected).cloned().collect();
    assert_eq!(
        d.affected, expected_union,
        "combined arm must be exactly manifest ∪ lifted"
    );

    // Representation cost in HEURISTIC tokens (the only unit Rust can
    // produce offline). For the lifted arm this is the whole point: the
    // crate graph is the compressed form, so its cost must be far below
    // the lower-scale graph it replaces. Real tokenizer counts are filled
    // by `experiments/emendation/tokenizer_accounting.py`, which
    // re-tokenizes EXACTLY these strings (dumped below) — the heuristic
    // must never be reported as a model-token count.
    let lower_text = snap
        .edges
        .iter()
        .map(|e| e.key())
        .collect::<Vec<_>>()
        .join("\n");
    let lifted_text = lift_edges
        .iter()
        .map(|e| format!("{} {} {}", e.source, e.predicate, e.target))
        .collect::<Vec<_>>()
        .join("\n");
    let manifest_text = b
        .affected
        .iter()
        .map(|c| c.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let rc_lower = RepresentationCost::measure(&lower_text);
    let rc_lifted = RepresentationCost::measure(&lifted_text);
    let rc_manifest = RepresentationCost::measure(&manifest_text);
    let tok_lower_scale = rc_lower.heuristic_tokens;
    let tok_lifted = rc_lifted.heuristic_tokens;
    let tok_manifest = rc_manifest.heuristic_tokens;
    let tok_answer = |ans: &Answer| {
        crate::count_tokens(
            &ans.affected
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };

    // Dump the exact strings + measurements for the Python tokenizer
    // harness. `target/` is not committed; the harness writes the final
    // combined accounting into `experiments/emendation/results/`.
    let dump_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/emendation");
    if std::fs::create_dir_all(&dump_dir).is_ok() {
        for (name, text) in [
            ("s5_lower_scale.txt", &lower_text),
            ("s5_lifted.txt", &lifted_text),
            ("s5_manifest.txt", &manifest_text),
        ] {
            let _ = std::fs::write(dump_dir.join(name), text);
        }
        let meta = serde_json::json!({
            "changed_crate": changed,
            "edges": snap.edges.len(),
            "lower_scale": rc_lower,
            "lifted": rc_lifted,
            "manifest": rc_manifest,
        });
        let _ = std::fs::write(
            dump_dir.join("s5_meta.json"),
            serde_json::to_string_pretty(&meta).unwrap_or_default(),
        );
    }

    println!(
        "\n  changed crate: {changed}  (workspace snapshot, {} edges)",
        snap.edges.len()
    );
    println!(
        "  {:>11} {:>9} {:>10} {:>7} {:>9} {:>8} {:>12}",
        "arm", "affected", "traversed", "repr", "heur_tok", "ans_tok", "latency"
    );
    println!(
        "  {:>11} {:>9} {:>10} {:>7} {:>9} {:>8} {:>12?}",
        "A raw",
        a.affected.len(),
        a.traversed,
        a.representation_nodes,
        tok_lower_scale,
        tok_answer(&a),
        lat_a
    );
    println!(
        "  {:>11} {:>9} {:>10} {:>7} {:>9} {:>8} {:>12?}",
        "B manifest*",
        b.affected.len(),
        b.traversed,
        b.representation_nodes,
        tok_manifest,
        tok_answer(&b),
        lat_b
    );
    println!(
        "  {:>11} {:>9} {:>10} {:>7} {:>9} {:>8} {:>12?}",
        "C lifted",
        c.affected.len(),
        c.traversed,
        c.representation_nodes,
        tok_lifted,
        tok_answer(&c),
        lat_c
    );
    println!(
        "  {:>11} {:>9} {:>10} {:>7} {:>9} {:>8} {:>12?}",
        "D combined",
        d.affected.len(),
        d.traversed,
        d.representation_nodes,
        tok_lower_scale + tok_lifted,
        tok_answer(&d),
        lat_d
    );
    // The verdict criterion, COMPUTED with the same rule the fixture test
    // exercises: does the lift pass against the lower-scale baseline? On
    // the real repo there is no oracle, so recall here is *relative* —
    // both arms are scored against the manifest proxy set, and the report
    // labels that. If this assert ever fails, verdict A was wrong.
    let proxy_truth: BTreeSet<String> = b
        .affected
        .iter()
        .chain(a.affected.iter())
        .cloned()
        .collect();
    let (r_a, _, _) = score(&a, &proxy_truth);
    let (r_c, _, _) = score(&c, &proxy_truth);
    let verdict = passes_verdict(r_c, c.traversed, r_a, a.traversed);
    println!(
            "  verdict rule vs raw baseline (proxy-relative recall): r_c={r_c:.2} cost_c={} vs r_a={r_a:.2} cost_a={} -> {verdict}",
            c.traversed, a.traversed
        );
    assert!(
        verdict,
        "S5 verdict A claimed in the report must hold under the rule"
    );

    let extra_in_lift: Vec<&String> = c.affected.difference(&a.affected).collect();
    let missed_by_lift: Vec<&String> = a.affected.difference(&c.affected).collect();
    println!(
            "  lift vs raw: |C|={} |A|={} |C\\A|={} |A\\C|={}  cost ratio traversed {:.2}x, heuristic tokens {:.0}x",
            c.affected.len(),
            a.affected.len(),
            extra_in_lift.len(),
            missed_by_lift.len(),
            a.traversed as f64 / c.traversed.max(1) as f64,
            tok_lower_scale as f64 / tok_lifted.max(1) as f64
        );
    if !missed_by_lift.is_empty() {
        println!("  lift misses (also in raw): {missed_by_lift:?}");
    }
    if !extra_in_lift.is_empty() {
        println!("  lift adds (not in raw): {extra_in_lift:?}");
        // Every addition must still be traceable, or the lift is guessing.
        for crate_id in &extra_in_lift {
            let backing = snap
                .edges
                .iter()
                .filter(|r| {
                    r.predicate == RelationType::Imports
                        && px::owner_crate(&r.source.0).as_deref() == Some(crate_id.as_str())
                })
                .count();
            assert!(
                backing > 0,
                "lift added {crate_id} with no lower-scale IMPORTS evidence"
            );
        }
    }

    println!("  * B is a PROXY (manifest rebuild-impact), not an oracle. No independent");
    println!("    build-impact ground truth exists without compiling.");
    println!("  latencies are single runs on this box, not a benchmark.\n");
}

/// The S5 verdict rule, exercised on all four outcomes so it cannot be
/// quietly relaxed: a precise-but-shallow arm must FAIL, an exact-and-cheap
/// arm must PASS, an arm that *beats* an incomplete baseline's recall at
/// equal cost must PASS, and an arm that merely *matches* at higher cost
/// must FAIL.
///
/// Clause 2 ("beat A on recall") needs a baseline with recall < 1.0 —
/// recall is capped, so nothing can beat a perfect baseline. That is the
/// real-repo situation the rule was written for (lift 0.72 vs raw 0.67
/// against the proxy union), so the fixture mirrors it.
#[test]
fn verdict_rule_needs_recall_at_cost_not_precision_alone() {
    let truth: BTreeSet<String> = ["crates/b", "crates/c", "crates/d"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let of = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();

    // Baseline with INCOMPLETE recall (2 of 3), like a real baseline.
    let incomplete = of(&["crates/b", "crates/c"]);
    let (base_recall, _, _) = score(
        &Answer {
            affected: incomplete,
            traversed: 6,
            representation_nodes: 9,
        },
        &truth,
    );
    assert!((base_recall - 2.0 / 3.0).abs() < 1e-6);

    // 1. Perfect precision, recall 1/3 against a PERFECT baseline — must
    //    fail despite precision 1.0. (Precision is absent from the rule.)
    let perfect: BTreeSet<String> = truth.clone();
    let (p_recall, p_precision, _) = score(
        &Answer {
            affected: of(&["crates/d"]),
            traversed: 1,
            representation_nodes: 1,
        },
        &truth,
    );
    assert_eq!(p_precision, 1.0, "fixture: precision is perfect");
    assert!(p_recall < 1.0, "fixture: recall is incomplete");
    assert!(
        !passes_verdict(p_recall, 1, 1.0, perfect.len() + 1),
        "the rule must reject perfect precision with incomplete recall"
    );

    // 2. Same recall as the baseline at strictly lower cost — must pass.
    assert!(passes_verdict(base_recall, 5, base_recall, 6));

    // 3. Full recall at the SAME cost as the incomplete baseline —
    //    beats recall at comparable cost — must pass (clause 2).
    let (full_recall, _, _) = score(
        &Answer {
            affected: truth.clone(),
            traversed: 6,
            representation_nodes: 9,
        },
        &truth,
    );
    assert_eq!(full_recall, 1.0);
    assert!(passes_verdict(full_recall, 6, base_recall, 6));

    // 4. Same recall as the baseline at HIGHER cost — must fail: matches
    //    without beating, so the cheaper baseline stays the right tool.
    assert!(!passes_verdict(base_recall, 7, base_recall, 6));

    // 5. Boundary: equal recall AND equal cost satisfies neither clause.
    assert!(!passes_verdict(base_recall, 6, base_recall, 6));
}
