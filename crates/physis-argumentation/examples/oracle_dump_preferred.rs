//! Dump preferred verdicts for the canonical S1d fixtures as JSON.
//!
//! Twin of `oracle_dump.rs` (which dumps grounded). Preferred returns a *set*
//! of maximal admissible extensions, so the shape is a list of extension
//! objects rather than the single grounded extension.
//!
//! This is oracle evidence, not a test: it prints what the engine derives so
//! python-argumentation can be compared against it set by set.
//!
//! Run: `cargo run -p physis-argumentation --example oracle_dump_preferred`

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

fn dump(name: &str, theory: Theory) -> Value {
    let verdict = evaluate(&theory, Semantics::Preferred).expect("preferred evaluates");
    json!({
        "fixture": name,
        "semantics": "Preferred",
        "extensions_count": verdict.extensions.len(),
        "extensions": extensions_json(&verdict),
        "attacks": verdict.attacks.len(),
        "defeats": verdict.defeats.len(),
        "model_calls": verdict.receipt.model_calls,
    })
}

fn main() {
    let out = json!([
        dump("tweety", tweety()),
        dump("symmetric_rebut", symmetric_rebut()),
        dump("preferred_rebut", preferred_rebut()),
        dump("undercut", undercut()),
    ]);
    println!(
        "{}",
        serde_json::to_string_pretty(&out).expect("serializes")
    );
}
