//! H1 — argumentation audit of a contested claim (pre-registered in
//! `docs/plans/2026-11-21-review-improvements-emergence.md` §5).
//!
//! The contested claim is the P6 headline read as a real-task claim: "the
//! harness saves model calls on real tasks". The theory below models only the
//! receipt's own statements (`dev-p6-benchmarks/receipt.json`): adoption 1.0 and
//! parity 0 on a synthetic held-out fixture, and an upstream Harness leg that
//! is UNVERIFIABLE because no authorized provider call exists. The engine's
//! verdict is about this model, not about the world.

use physis_argumentation::{argue, what_changes_if, why_not, Change, ConclusionStatus, Theory};

fn status_str(status: ConclusionStatus) -> &'static str {
    match status {
        ConclusionStatus::Accepted => "Accepted",
        ConclusionStatus::Rejected => "Rejected",
        ConclusionStatus::Undecided => "Undecided",
        ConclusionStatus::NotDerived => "NotDerived",
    }
}

/// The audited theory: fixture savings are grounded; the lift to real tasks is
/// defeasibly argued from the synthetic fixture and undercut by the missing
/// upstream measurement.
fn audited_theory() -> Theory {
    Theory::new()
        .ordinary_premise("p6_adoption_1_0")
        .ordinary_premise("p6_parity_violations_0")
        .ordinary_premise("p6_fixture_is_synthetic_heldout")
        .ordinary_premise("p6_upstream_harness_unverifiable")
        .named_defeasible_rule(
            "r_fixture_savings",
            "r_fixture_savings",
            vec!["p6_adoption_1_0".into(), "p6_parity_violations_0".into()],
            "savings_on_fixture",
        )
        .named_defeasible_rule(
            "r_lift",
            "r_lift",
            vec![
                "savings_on_fixture".into(),
                "p6_fixture_is_synthetic_heldout".into(),
            ],
            "savings_on_real_tasks",
        )
        .named_defeasible_rule(
            "r_block",
            "r_block",
            vec!["p6_upstream_harness_unverifiable".into()],
            "r_lift_blocked",
        )
        // The block undercuts the lift rule: its conclusion is a contrary of the
        // rule name, so the lift argument is defeated rather than rebutted.
        .contrary("r_lift", "r_lift_blocked")
}

fn main() {
    let theory = audited_theory();
    let fixture = argue(&theory, "savings_on_fixture").expect("fixture claim evaluates");
    let real = argue(&theory, "savings_on_real_tasks").expect("real-task claim evaluates");
    let why = why_not(&theory, "savings_on_real_tasks").expect("why-not evaluates");
    let delta = what_changes_if(
        &theory,
        Change::RemovePremise {
            formula: "p6_upstream_harness_unverifiable".into(),
        },
    )
    .expect("counterfactual evaluates");

    let out = serde_json::json!({
        "experiment": "H1 argumentation audit of a contested claim",
        "model": "P6 receipt statements as an ASPIC+ theory; a model, not a world fact",
        "premises": [
            "p6_adoption_1_0",
            "p6_parity_violations_0",
            "p6_fixture_is_synthetic_heldout",
            "p6_upstream_harness_unverifiable"
        ],
        "fixture_claim": {
            "conclusion": fixture.conclusion,
            "status": status_str(fixture.status),
        },
        "real_task_claim": {
            "conclusion": real.conclusion,
            "status": status_str(real.status),
        },
        "why_not_real_task_claim": why,
        "counterfactual_remove_unverifiable_upstream": delta,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).expect("serialises")
    );
}
