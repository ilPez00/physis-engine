//! Dump grounded verdicts for the three canonical S1d fixtures as JSON.
//!
//! This is oracle evidence, not a test: it prints what the engine actually
//! derives so an independent implementation (python-argumentation) can be
//! compared against it line by line.
//!
//! Run: `cargo run -p physis-argumentation --example oracle_dump`

use physis_argumentation::{argue, evaluate, Semantics, Theory};
use serde_json::json;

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

fn dump(name: &str, theory: Theory, queries: &[&str]) -> serde_json::Value {
    let verdict = evaluate(&theory, Semantics::Grounded).expect("grounded evaluates");
    let statuses: Vec<serde_json::Value> = queries
        .iter()
        .map(|q| {
            let r = argue(&theory, q).expect("argue evaluates");
            json!({
                "conclusion": q,
                "status": format!("{:?}", r.status),
            })
        })
        .collect();
    json!({
        "fixture": name,
        "extensions": verdict.extensions.len(),
        "accepted": verdict.extensions.first().map(|e| e.accepted.iter().cloned().collect::<Vec<_>>()),
        "rejected": verdict.extensions.first().map(|e| e.rejected.iter().cloned().collect::<Vec<_>>()),
        "undecided": verdict.extensions.first().map(|e| e.undecided.iter().cloned().collect::<Vec<_>>()),
        "attacks": verdict.attacks.len(),
        "defeats": verdict.defeats.len(),
        "queries": statuses,
        "model_calls": verdict.receipt.model_calls,
    })
}

fn main() {
    let out = json!([
        dump("tweety", tweety(), &["flies", "-flies"]),
        dump("symmetric_rebut", symmetric_rebut(), &["q", "-q"]),
        dump("preferred_rebut", preferred_rebut(), &["q", "-q"]),
        dump("undercut", undercut(), &["q"]),
    ]);
    println!(
        "{}",
        serde_json::to_string_pretty(&out).expect("serializes")
    );
}
