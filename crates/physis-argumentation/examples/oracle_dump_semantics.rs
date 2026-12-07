//! Dump stable, semi-stable, complete, ideal and eager verdicts for the four
//! canonical S1d fixtures.
//!
//! Third leg of the oracle family: `oracle_dump.rs` dumps grounded,
//! `oracle_dump_preferred.rs` dumps preferred, and this dumps the set-valued
//! semantics whose reference implementations are cheapest to reach in
//! python-argumentation (stable, semi-stable, complete). Complete is the one
//! that can *discriminate*: `symmetric_rebut` has three complete extensions
//! and two preferred ones. Ideal and eager are appended because both are
//! single-extension semantics that must not collapse into preferred: on
//! `symmetric_rebut` the ideal extension is `{p}`, strictly inside each of the
//! two preferred extensions.
//!
//! This is oracle evidence, not a test: it prints what the engine derives so
//! an independent implementation can be compared against it set by set.
//!
//! Run: `cargo run -p physis-argumentation --example oracle_dump_semantics`

use physis_argumentation::{evaluate, Semantics, Theory, Verdict};
use serde_json::{json, Value};

fn tweety() -> Theory {
    Theory::new()
        .ordinary_premise("penguin")
        .strict_rule("s1", vec!["penguin".into()], "bird")
        .strict_rule("s2", vec!["penguin".into()], "-flies")
        .defeasible_rule("d1", vec!["bird".into()], "flies")
        .classical_negation(true)
}

fn symmetric_rebut() -> Theory {
    Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .classical_negation(true)
}

fn preferred_rebut() -> Theory {
    Theory::new()
        .ordinary_premise("p")
        .defeasible_rule("d1", vec!["p".into()], "q")
        .defeasible_rule("d2", vec!["p".into()], "-q")
        .rule_preference("d2", "d1")
        .classical_negation(true)
}

fn undercut() -> Theory {
    Theory::new()
        .ordinary_premise("p")
        .ordinary_premise("-d1")
        .named_defeasible_rule("d1", "d1", vec!["p".into()], "q")
        .classical_negation(true)
}

/// Accepted conclusions of each extension, in the verdict's own order, plus
/// the rejected/undecided labels the engine assigned in that extension.
fn extensions_json(verdict: &Verdict) -> Vec<Value> {
    verdict
        .extensions
        .iter()
        .map(|e| {
            json!({
                "accepted": e.accepted,
                "rejected": e.rejected,
                "undecided": e.undecided,
            })
        })
        .collect()
}

fn dump(name: &str, theory: &Theory, semantics: Semantics) -> Value {
    let verdict = evaluate(theory, semantics).expect("semantics evaluates");
    json!({
        "fixture": name,
        "semantics": format!("{semantics:?}"),
        "extensions_count": verdict.extensions.len(),
        "extensions": extensions_json(&verdict),
        "attacks": verdict.attacks.len(),
        "defeats": verdict.defeats.len(),
        "model_calls": verdict.receipt.model_calls,
    })
}

fn main() {
    let fixtures: [(&str, Theory); 4] = [
        ("tweety", tweety()),
        ("symmetric_rebut", symmetric_rebut()),
        ("preferred_rebut", preferred_rebut()),
        ("undercut", undercut()),
    ];
    let mut out = Vec::new();
    for (name, theory) in &fixtures {
        for semantics in [
            Semantics::Stable,
            Semantics::SemiStable,
            Semantics::Complete,
        ] {
            out.push(dump(name, theory, semantics));
        }
    }
    // Appended second pass: the two unique-extension semantics. Kept as a
    // separate loop so the stable/semi-stable/complete records above stay
    // byte-identical when this file is re-dumped (append-only evidence).
    for (name, theory) in &fixtures {
        for semantics in [Semantics::Ideal, Semantics::Eager] {
            out.push(dump(name, theory, semantics));
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!(out)).expect("serializes")
    );
}
