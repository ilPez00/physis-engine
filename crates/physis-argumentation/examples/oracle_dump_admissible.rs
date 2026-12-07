//! Dump every admissible set for the five S1d fixtures, so an independent
//! implementation can be compared against it as a set FAMILY.
//!
//! Fifth leg of the oracle family. The first four legs each compared a
//! single-extension or small-extension semantics; `Semantics::Admissible` is
//! different in kind: it is powerset-valued (every conflict-free,
//! self-defending subset is an answer, the empty set included). A row-by-row
//! equality against `py_arg get_admissible_sets` is therefore a comparison of
//! *families*, not of unique extensions — and the printed `extensions_count`
//! carries the size of that family.
//!
//! Kept in its own example file, and its own dump, so the records pinned by
//! `oracle_dump_semantics.rs` and `oracle_dump_eager_ideal_split.rs` stay
//! byte-identical.
//!
//! Run: `cargo run -p physis-argumentation --example oracle_dump_admissible`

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

fn dangling_self_attack() -> Theory {
    Theory::new()
        .ordinary_premise("p0")
        .ordinary_premise("p1")
        .ordinary_premise("pa")
        .defeasible_rule("d0", vec!["p0".into()], "c")
        .defeasible_rule("d1", vec!["p1".into()], "k")
        .defeasible_rule("d2", vec!["p0".into()], "-c")
        .classical_negation(true)
        .contrary("p1", "k")
        .contrary("p1", "c")
}

fn dump(name: &str, theory: &Theory, semantics: Semantics) -> Value {
    let verdict: Verdict = evaluate(theory, semantics).expect("semantics evaluates");
    let mut rows: Vec<Value> = verdict
        .extensions
        .iter()
        .map(|e| {
            json!({
                "accepted": e.accepted,
                "rejected": e.rejected,
                "undecided": e.undecided,
            })
        })
        .collect();
    rows.sort_by_key(|row| row["accepted"].to_string());
    json!({
        "fixture": name,
        "semantics": format!("{semantics:?}"),
        "extensions_count": verdict.extensions.len(),
        // Sorted by accepted set, so two runs are byte-comparable even if the
        // enumeration order of the powerset is not stable.
        "extensions": rows,
        "attacks": verdict.attacks.len(),
        "defeats": verdict.defeats.len(),
        "model_calls": verdict.receipt.model_calls,
    })
}

fn main() {
    let fixtures: [(&str, Theory); 5] = [
        ("tweety", tweety()),
        ("symmetric_rebut", symmetric_rebut()),
        ("preferred_rebut", preferred_rebut()),
        ("undercut", undercut()),
        ("dangling_self_attack", dangling_self_attack()),
    ];
    let mut out = Vec::new();
    for (name, theory) in &fixtures {
        out.push(dump(name, theory, Semantics::Admissible));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!(out)).expect("serializes")
    );
}
