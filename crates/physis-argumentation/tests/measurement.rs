//! Measurement fixture for the S1d receipt. Writes only when
//! `PHYSIS_ASPIC_RECEIPT` names a path.

use physis_argumentation::{evaluate, Semantics, Theory};
use std::time::Instant;

fn tweety() -> Theory {
    Theory::new()
        .ordinary_premise("penguin")
        .strict_rule("s1", vec!["penguin".into()], "bird")
        .strict_rule("s2", vec!["penguin".into()], "-flies")
        .defeasible_rule("d1", vec!["bird".into()], "flies")
        .classical_negation(true)
}

fn percentile(sorted: &[u128], pct: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * pct).round() as usize;
    sorted[idx]
}

#[test]
fn measure_grounded_latency_and_write_receipt() {
    let theory = tweety();
    for _ in 0..10 {
        evaluate(&theory, Semantics::Grounded).expect("warmup evaluates");
    }
    let mut samples = Vec::with_capacity(100);
    let mut verdict = None;
    for _ in 0..100 {
        let started = Instant::now();
        let evaluated = evaluate(&theory, Semantics::Grounded).expect("evaluates");
        samples.push(started.elapsed().as_nanos());
        verdict = Some(evaluated);
    }
    samples.sort_unstable();
    let verdict = verdict.expect("one sample");
    let p50 = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    assert!(p95 > 0, "latency must be measured, not assumed");
    assert_eq!(verdict.receipt.model_calls, 0);

    if let Ok(path) = std::env::var("PHYSIS_ASPIC_RECEIPT") {
        let path = std::path::PathBuf::from(path);
        let path = if path.is_absolute() {
            path
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path)
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("receipt dir");
        }
        let receipt = serde_json::json!({
            "card": "dev-p5-aspic",
            "engine": "pickaxe-rs 0.1 (ASPIC+, classical pipeline, BatSat)",
            "semantics": "grounded",
            "fixture": {
                "name": "tweety-triangle",
                "arguments": verdict.receipt.arguments,
                "attacks": verdict.receipt.attacks,
                "extensions": verdict.receipt.extensions,
            },
            "latency_ns": {
                "p50": p50,
                "p95": p95,
                "n": samples.len(),
                "scope": "in-process, debug build, single synthetic theory",
            },
            "model_calls": 0,
            "model_calls_note": "the crate has no model handle; zero by construction",
            "pyarg": "UNVERIFIABLE (python-argumentation not installed in this run)",
            "limits": [
                "synthetic theories authored with the card, not a corpus sample",
                "pickaxe-rs extension is observed engine output, not a Physis fact",
                "no activation wiring and no canonical world write",
            ],
        });
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&receipt).unwrap() + "\n",
        )
        .expect("write receipt");
    }
}

/// The world consumer's own bound: a full-size relation slice maps and answers
/// in bounded time. Writes only when `PHYSIS_ASPIC_WORLD_RECEIPT` names a path.
#[test]
fn measure_world_mapping_at_the_default_bound() {
    use physis_argumentation::{theory_from_relations, DEFAULT_MAX_RELATIONS};
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

    let mut relations = Vec::with_capacity(DEFAULT_MAX_RELATIONS);
    // Half support edges (observed, so ordinary premises), half contradiction
    // edges between claims — the shape a casefile's claims produce.
    for i in 0..(DEFAULT_MAX_RELATIONS / 2) {
        relations.push(Relation {
            source: EntityId(format!("obs:{i}")),
            predicate: RelationType::Supports,
            target: EntityId(format!("claim:{i}")),
            confidence: 1.0,
            provenance: vec![i as u64],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
    }
    for i in 0..(DEFAULT_MAX_RELATIONS / 2) {
        relations.push(Relation {
            source: EntityId(format!("claim:{i}")),
            predicate: RelationType::Contradicts,
            target: EntityId(format!("claim:{}", i + 1)),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
    }

    let grounded = theory_from_relations(&relations).expect("maps at the bound");
    for _ in 0..5 {
        grounded.argue("claim:0").expect("warmup evaluates");
    }
    let mut samples = Vec::with_capacity(50);
    let mut last = None;
    for _ in 0..50 {
        let started = Instant::now();
        let answer = grounded.argue("claim:0").expect("evaluates");
        samples.push(started.elapsed().as_nanos());
        last = Some(answer);
    }
    samples.sort_unstable();
    let p50 = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    let answer = last.expect("one sample");
    assert!(p95 > 0, "latency must be measured, not assumed");
    assert_eq!(answer.verdict.receipt.model_calls, 0);
    let (examined, mapped, duplicates) = grounded.counts();
    assert_eq!(
        (examined, mapped, duplicates),
        (DEFAULT_MAX_RELATIONS, DEFAULT_MAX_RELATIONS, 0)
    );

    if let Ok(path) = std::env::var("PHYSIS_ASPIC_WORLD_RECEIPT") {
        let path = std::path::PathBuf::from(&path);
        let path = if path.is_absolute() {
            path
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path)
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("receipt dir");
        }
        let receipt = serde_json::json!({
            "card": "dev-p5-aspic-world-consumer",
            "engine": "pickaxe-rs 0.1 via physis-argumentation world consumer",
            "semantics": "grounded",
            "slice": {
                "relations": examined,
                "mapped": mapped,
                "duplicates_ignored": duplicates,
                "skipped": grounded.skipped().len(),
                "premises": grounded.theory().premises.len(),
                "defeasible_rules": grounded.theory().defeasible_rules.len(),
                "contrariness": grounded.theory().contrariness.len(),
            },
            "latency_ns": {
                "p50": p50,
                "p95": p95,
                "n": samples.len(),
                "scope": "in-process, debug build, argue() at the default relation bound",
            },
            "model_calls": 0,
            "model_calls_note": "the crate has no model handle; zero by construction",
            "limits": [
                "fixture relations authored with the card, not a snapshot slice",
                "confidence and temporal validity are not consulted",
                "an extension is observed engine output, never a Physis fact"
            ],
        });
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&receipt).unwrap() + "\n",
        )
        .expect("write receipt");
    }
}
