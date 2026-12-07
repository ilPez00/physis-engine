//! D3 counterexample card (T4) regressions.
//!
//! The card must show a structural PASS beside a
//! behavioral FAIL, and the failed check must link to
//! its source, assertion, observed value and repair
//! action — the stable links are the point: without
//! them the counterexample names a failure but cannot
//! be acted on.

use crate::counterexample::{CheckResult, Counterexample};

/// Control-A shape: a graph-preserving wrong result.
/// `format!("requested {addr}")` became
/// `format!("requested wrong-{addr}")` — no symbol, no
/// call, no edge changed, so the structural leg passes
/// and only the executed leg catches it.
fn control_a_card() -> Counterexample {
    Counterexample {
        task: "greet the user".to_string(),
        structural: CheckResult {
            name: "seven structural checks".to_string(),
            passed: true,
            detail: "symbols, calls, edges, imports unchanged".to_string(),
        },
        behavioral: CheckResult {
            name: "cargo test".to_string(),
            passed: false,
            detail: "1 failed · format_greeting asserts the greeting".to_string(),
        },
        source: "symbol:src/lib.rs::format_greeting".to_string(),
        assertion: "assert_eq!(format_greeting(\"world\"), \"requested world\")".to_string(),
        expected: "\"requested world\"".to_string(),
        observed: "\"requested wrong-world\"".to_string(),
        repair: "restore `format!(\"requested {addr}\")` in src/lib.rs; rerun cargo test"
            .to_string(),
    }
}

/// The verdict line puts both checks side by side: a
/// structural PASS cannot hide a behavioral FAIL.
#[test]
fn verdict_line_shows_structural_pass_beside_behavioral_fail() {
    let card = control_a_card();
    let text = card.render(100);
    assert!(
        text.contains("structural PASS · behavioral FAIL"),
        "verdict line must show both verdicts, got:\n{text}"
    );
    assert!(
        text.contains("structural: seven structural checks — PASS"),
        "structural side must be rendered, got:\n{text}"
    );
    assert!(
        text.contains("behavioral: cargo test — FAIL"),
        "behavioral side must be rendered, got:\n{text}"
    );
}

/// The failed check links to source, assertion, expected
/// and observed values, and names the repair action.
#[test]
fn failed_check_links_to_source_assertion_observed_and_repair() {
    let card = control_a_card();
    let text = card.render(100);
    for (label, needle) in [
        ("source", "symbol:src/lib.rs::format_greeting"),
        ("assertion", "assert_eq!(format_greeting"),
        ("expected", "\"requested world\""),
        ("observed", "\"requested wrong-world\""),
        ("repair", "rerun cargo test"),
    ] {
        assert!(
            text.contains(needle),
            "{label} link must be in the card, missing `{needle}`, got:\n{text}"
        );
    }
}

/// The card round-trips through its receipt JSON: the
/// demo records it, the HUD re-renders it, byte-stable.
#[test]
fn card_round_trips_through_its_receipt_json() {
    let card = control_a_card();
    let text = card.render(100);
    let json = serde_json::to_string(&card).expect("card serializes");
    let back: Counterexample = serde_json::from_str(&json).expect("receipt deserializes");
    assert_eq!(back.render(100), text, "re-rendered card must be identical");
}

/// A behavioral PASS is not a counterexample: the card
/// renders what it is given, and the verdict line says
/// so honestly instead of inventing a failure.
#[test]
fn an_all_passing_card_renders_both_verdicts_honestly() {
    let mut card = control_a_card();
    card.behavioral.passed = true;
    card.behavioral.detail = "all tests passed".to_string();
    let text = card.render(100);
    assert!(
        text.contains("structural PASS · behavioral PASS"),
        "no invented failure, got:\n{text}"
    );
}
