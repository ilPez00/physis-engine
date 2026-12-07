//! Dump the discriminating eager-vs-ideal fixture (`dangling_self_attack`) under
//! complete, preferred, semi-stable, ideal and eager semantics.
//!
//! Fourth leg of the oracle family. The first three receipts could only show
//! ideal and eager *agreeing* with PyArg: on all four canonical fixtures their
//! unique extensions coincide. This fixture separates them.
//!
//! Shape: two defeasible rules rebut each other on `c` / `-c` from premise
//! `p0` (two preferred extensions, as in `symmetric_rebut`), and a third rule
//! `d1: p1 -> k` whose conclusion `k` is a contrary of its own premise `p1`.
//! That argument undermines its own premise, so it attacks itself and can
//! never be accepted; neither can the premise argument `p1`. The `c` branch
//! attacks both, so its range covers them and the `-c` branch's range does
//! not. Semi-stable therefore keeps only the `c` extension while preferred
//! keeps both, which puts the ideal extension (`{p0, pa}`) strictly inside the
//! eager one (`{p0, pa, c}`).
//!
//! Kept in its own example file, and its own dump, so the records pinned by
//! `oracle_dump_semantics.rs` (stable/semi-stable/complete/ideal/eager on the
//! four canonical fixtures) stay byte-identical.
//!
//! Run: `cargo run -p physis-argumentation --example oracle_dump_eager_ideal_split`

use physis_argumentation::{evaluate, Semantics, Theory, Verdict};
use serde_json::{json, Value};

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
    json!({
        "fixture": name,
        "semantics": format!("{semantics:?}"),
        "extensions_count": verdict.extensions.len(),
        "extensions": verdict
            .extensions
            .iter()
            .map(|e| json!({
                "accepted": e.accepted,
                "rejected": e.rejected,
                "undecided": e.undecided,
            }))
            .collect::<Vec<_>>(),
        "attacks": verdict.attacks.len(),
        "defeats": verdict.defeats.len(),
        // Edge list, so the comparison is a set of (attacker, target) pairs
        // rather than a count that two different frameworks can share.
        "attack_list": verdict
            .attacks
            .iter()
            .map(|a| json!({
                "attacker": a.attacker_conclusion,
                "target": a.target_conclusion,
                "kind": format!("{:?}", a.kind),
            }))
            .collect::<Vec<_>>(),
        "model_calls": verdict.receipt.model_calls,
    })
}

fn main() {
    let name = "dangling_self_attack";
    let theory = dangling_self_attack();
    let mut out = Vec::new();
    for semantics in [
        Semantics::Complete,
        Semantics::Preferred,
        Semantics::SemiStable,
        Semantics::Ideal,
        Semantics::Eager,
    ] {
        out.push(dump(name, &theory, semantics));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!(out)).expect("serializes")
    );
}
