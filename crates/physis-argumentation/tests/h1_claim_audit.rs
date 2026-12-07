//! H1 — the argumentation audit is falsifiable: the engine must distinguish the
//! grounded fixture claim from the contested real-task claim, name the undercut,
//! and show what evidence would change the verdict.

use physis_argumentation::verdict::CauseType;
use physis_argumentation::{argue, what_changes_if, why_not, Change, ConclusionStatus, Theory};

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
        .contrary("r_lift", "r_lift_blocked")
}

#[test]
fn fixture_claim_is_accepted_and_real_task_claim_is_undercut() {
    let theory = audited_theory();
    let fixture = argue(&theory, "savings_on_fixture").expect("fixture evaluates");
    assert_eq!(fixture.status, ConclusionStatus::Accepted);

    let real = argue(&theory, "savings_on_real_tasks").expect("real-task claim evaluates");
    assert_eq!(
        real.status,
        ConclusionStatus::Rejected,
        "the synthetic-to-real lift must be defeated, not accepted"
    );

    let why = why_not(&theory, "savings_on_real_tasks").expect("why-not evaluates");
    match why.cause {
        CauseType::Undercut { rule_id, .. } => assert_eq!(rule_id, "r_lift"),
        other => panic!("expected an undercut of r_lift, got {other:?}"),
    }
}

#[test]
fn removing_the_unverifiable_upstream_premise_changes_the_verdict() {
    let theory = audited_theory();
    let delta = what_changes_if(
        &theory,
        Change::RemovePremise {
            formula: "p6_upstream_harness_unverifiable".into(),
        },
    )
    .expect("counterfactual evaluates");
    assert!(
        delta
            .gained_accepted
            .iter()
            .any(|c| c.conclusion == "savings_on_real_tasks"
                && c.after == ConclusionStatus::Accepted),
        "without the unverifiable-upstream premise the lift is no longer undercut: {delta:?}"
    );
}
