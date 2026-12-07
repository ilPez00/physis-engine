//! S1c measurement: exact-match baseline vs structural match on frozen,
//! synthetic repo diffs whose labels were fixed before the run.
//!
//! The fixtures are hand-written, not sampled from a corpus: they exercise the
//! three families the prototype claims to learn plus look-alikes that must be
//! refused. A pass here is evidence that the typed matcher separates those
//! cases. It is not corpus recall, and the receipt says so where a reader will
//! see it.
//!
//! A receipt is written only when `PHYSIS_STRUCTURAL_RECEIPT` names a path, so
//! an ordinary `cargo test` writes nothing.

use std::path::PathBuf;

use physis_cognition::structural::{
    evaluate, generalize, Delta, DeltaOp, Evaluation, LabeledDelta, StructuralTransformation,
};

fn file_add(id: &str) -> DeltaOp {
    DeltaOp::Add {
        id: id.into(),
        kind: "file".into(),
    }
}

fn file_remove(id: &str) -> DeltaOp {
    DeltaOp::Remove {
        id: id.into(),
        kind: "file".into(),
    }
}

fn edge(source: &str, predicate: &str, target: &str, added: bool) -> DeltaOp {
    DeltaOp::Edge {
        source: source.into(),
        predicate: predicate.into(),
        target: target.into(),
        added,
    }
}

fn rename(dir: &str, from: &str, to: &str, ext: &str) -> Delta {
    Delta::new(vec![
        file_remove(&format!("file:{dir}/{from}.{ext}")),
        file_add(&format!("file:{dir}/{to}.{ext}")),
    ])
}

fn add_with_edge(dir: &str, name: &str, ext: &str, predicate: &str) -> Delta {
    let target = format!("file:{dir}/{name}.{ext}");
    Delta::new(vec![
        file_add(&target),
        edge(&format!("file:{dir}/parser.rs"), predicate, &target, true),
    ])
}

fn remove_with_edge(dir: &str, name: &str, source: &str, predicate: &str) -> Delta {
    let target = format!("file:{dir}/{name}.rs");
    Delta::new(vec![
        file_remove(&target),
        edge(source, predicate, &target, false),
    ])
}

/// Training deltas: two independent examples per family.
fn training() -> Vec<Delta> {
    vec![
        rename("src/parser", "old_tokens", "new_tokens", "rs"),
        rename("src/parser", "old_lexer", "new_lexer", "rs"),
        add_with_edge("src/parser", "notes", "md", "CONTAINS"),
        add_with_edge("src/parser", "grammar", "md", "CONTAINS"),
        remove_with_edge("src/legacy", "bridge", "file:src/legacy/mod.rs", "IMPORTS"),
        remove_with_edge("src/legacy", "shim", "file:src/legacy/mod.rs", "IMPORTS"),
    ]
}

/// Held-out deltas with labels fixed at authorship time.
fn held_out() -> Vec<LabeledDelta> {
    let mut out = Vec::new();
    let mut positive = |delta: Delta| {
        out.push(LabeledDelta {
            delta,
            same_pattern: true,
        })
    };

    // 8 path-rewrite positives: same pattern, unseen names.
    for stem in [
        "old_cache",
        "old_span",
        "old_ast",
        "old_scope",
        "old_ir",
        "old_emit",
        "old_gate",
        "old_seed",
    ] {
        let new_stem = stem.replacen("old_", "new_", 1);
        positive(rename("src/parser", stem, &new_stem, "rs"));
    }

    // 5 add-with-edge positives in the learned directory scope.
    for name in ["design", "types", "errors", "bench", "limits"] {
        positive(add_with_edge("src/parser", name, "md", "CONTAINS"));
    }

    // 5 remove-with-edge positives in the learned directory scope.
    for name in ["tokens", "lexer", "error", "span", "cache"] {
        positive(remove_with_edge(
            "src/legacy",
            name,
            "file:src/legacy/mod.rs",
            "IMPORTS",
        ));
    }

    let negatives = vec![
        // look-alike rewrite in another directory
        rename("src/other", "old_cache", "new_cache", "rs"),
        // reversed direction
        rename("src/parser", "new_cache", "old_cache", "rs"),
        // different replacement text
        rename("src/parser", "old_cache", "fresh_cache", "rs"),
        // different extension inside one delta
        rename("src/parser", "old_cache", "new_cache", "py"),
        // same add shape, different predicate
        add_with_edge("src/parser", "design", "md", "DEFINES"),
        // same add shape, different extension
        add_with_edge("src/parser", "design", "txt", "CONTAINS"),
        // remove shape in a different directory
        remove_with_edge("src/vendor", "compat", "file:src/vendor/mod.rs", "IMPORTS"),
        // unrelated: a non-file add is outside every family
        Delta::new(vec![DeltaOp::Add {
            id: "symbol:src/parser/parser.rs::tokenize".into(),
            kind: "symbol".into(),
        }]),
        // unrelated: two removals with no edge carry
        Delta::new(vec![
            file_remove("file:src/parser/old_a.rs"),
            file_remove("file:src/parser/old_b.rs"),
        ]),
    ];
    for delta in negatives {
        out.push(LabeledDelta {
            delta,
            same_pattern: false,
        });
    }
    out
}

fn measure() -> (Vec<StructuralTransformation>, Evaluation) {
    let train = training();
    let mut transformations = Vec::new();
    for family in 0..3 {
        let pair: Vec<Delta> = train.iter().skip(family * 2).take(2).cloned().collect();
        transformations
            .push(generalize(&pair).unwrap_or_else(|| panic!("family {family} must generalize")));
    }
    let evaluation = evaluate(&transformations, &held_out());
    (transformations, evaluation)
}

#[test]
fn three_families_generalize_from_two_examples_each() {
    let (transformations, evaluation) = measure();
    let families: Vec<&str> = transformations.iter().map(|t| t.pattern.family()).collect();
    assert_eq!(
        families,
        vec!["path_rewrite", "add_with_edge", "remove_with_edge"]
    );
    assert_eq!(evaluation.training_deltas, 6);
    assert_eq!(evaluation.held_out_deltas, 27);
    assert_eq!(evaluation.model_calls, 0);
}

#[test]
fn structural_match_recalls_the_held_out_positives_without_false_positives() {
    let (_, evaluation) = measure();
    assert_eq!(evaluation.structural_match.true_positives, 18);
    assert_eq!(evaluation.structural_match.false_positives, 0);
    assert_eq!(evaluation.structural_match.false_negatives, 0);
    assert_eq!(evaluation.structural_match.precision, Some(1.0));
    assert_eq!(evaluation.structural_match.recall, Some(1.0));
}

#[test]
fn exact_match_collapses_to_a_lookup_table() {
    let (_, evaluation) = measure();
    assert_eq!(
        evaluation.exact_match.true_positives, 0,
        "no held-out fingerprint was seen in training"
    );
    assert_eq!(evaluation.exact_match.false_negatives, 18);
    assert_eq!(
        evaluation.exact_match.precision, None,
        "zero predictions is unmeasured precision, not perfect precision"
    );
    assert_eq!(evaluation.exact_match.recall, Some(0.0));
}

#[test]
fn the_receipt_is_written_only_on_request() {
    let Some(path) = std::env::var_os("PHYSIS_STRUCTURAL_RECEIPT") else {
        return;
    };
    let (transformations, evaluation) = measure();
    let patterns: Vec<serde_json::Value> = transformations
        .iter()
        .map(|t| {
            serde_json::json!({
                "family": t.pattern.family(),
                "status": t.status.to_string(),
                "sources": t.source_fingerprints.len(),
                "effects": t.effects.iter().map(|e| e.describe()).collect::<Vec<_>>(),
                "read_dependencies": t.read_dependencies,
                "write_targets": t.write_targets,
                "obligations": t.obligations.len(),
            })
        })
        .collect();
    let receipt = serde_json::json!({
        "card": "dev-p5-structural-memory",
        "slice": "S1c structural state memory (bounded prototype, no runtime activation)",
        "gate": "cargo test -p physis-cognition --all-targets",
        "gate_evidence": "gate.txt (summary) and gate-test.txt (raw cargo test output) in this directory, captured from the gated run",
        "measured_at": measured_at(),
        "measurement": {
            "fixtures": "frozen synthetic repo diffs authored with the card",
            "training_deltas": evaluation.training_deltas,
            "held_out_deltas": evaluation.held_out_deltas,
            "positives": 18,
            "negatives": 9,
            "exact_match": {
                "true_positives": evaluation.exact_match.true_positives,
                "false_positives": evaluation.exact_match.false_positives,
                "false_negatives": evaluation.exact_match.false_negatives,
                "precision": evaluation.exact_match.precision,
                "recall": evaluation.exact_match.recall,
                "note": "fingerprint reuse: a held-out diff is never an exact hit"
            },
            "structural_match": {
                "true_positives": evaluation.structural_match.true_positives,
                "false_positives": evaluation.structural_match.false_positives,
                "false_negatives": evaluation.structural_match.false_negatives,
                "precision": evaluation.structural_match.precision,
                "recall": evaluation.structural_match.recall
            },
            "model_calls": evaluation.model_calls
        },
        "patterns": patterns,
        "limits": [
            "synthetic fixtures, not a corpus sample: this is separation evidence, not corpus recall",
            "delta projection is the caller's: the crate adds no dependency on physis-query",
            "a structural match is a proposal; StructuralStatus::authorizes_action is always false",
            "supported means two independent fingerprints agree, not that acceptance was derived"
        ]
    });
    let path = PathBuf::from(path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("receipt directory creatable");
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&receipt).unwrap() + "\n",
    )
    .expect("receipt written");
}

/// Wall-clock stamp for the receipt, from the OS rather than a constant so a
/// stale receipt cannot pass itself off as fresh.
fn measured_at() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{seconds}")
}
