//! Invariant: Structured contradiction must have witness evidence + revision binding.
//!
//! Tests the tpt-telos counterexample concept: a contradiction must carry
//! structured witness evidence (a concrete failure observation), bind to a
//! world revision, and render as bounded output (≤ ~20 tokens) rather than
//! raw stderr.

use physis_kernel::{Evidence, RevisionId};
use physis_reasoning::{detect_contradiction, ContradictionParty};

fn claim(claim: &str, source: &str) -> ContradictionParty {
    ContradictionParty::new(claim, source)
}

#[test]
fn structured_contradiction_validates() {
    let evidence = Evidence::from_output("probe", "expected value 0 but found 5");
    let con = detect_contradiction(
        claim("file count is 0", "watcher:scan"),
        claim("file count is not 0", "probe"),
        evidence.clone(),
        serde_json::json!(0),
        serde_json::json!(5),
        RevisionId("rev1".into()),
    )
    .expect("contradiction should be detected");

    assert!(con.validate_structured());
    assert!(con.witness.is_some());
    assert_eq!(con.world_revision, Some(RevisionId("rev1".into())));
    assert_eq!(con.expected, serde_json::json!(0));
    assert_eq!(con.observed, serde_json::json!(5));
}

#[test]
fn identical_claims_rejected() {
    let evidence = Evidence::from_output("probe", "test");
    let result = detect_contradiction(
        claim("same", "a"),
        claim("same", "b"),
        evidence,
        serde_json::json!(1),
        serde_json::json!(2),
        RevisionId("rev".into()),
    );
    assert!(result.is_err(), "identical claims should be rejected");
}

#[test]
fn expected_equals_observed_rejected() {
    let evidence = Evidence::from_output("probe", "test");
    let result = detect_contradiction(
        claim("x equals 1", "a"),
        claim("x does not equal 1", "b"),
        evidence,
        serde_json::json!(1),
        serde_json::json!(1), // same as expected → no actual contradiction
        RevisionId("rev".into()),
    );
    assert!(result.is_err(), "expected==observed should be rejected");
}

#[test]
fn tamper_evidence_rejected() {
    let evidence = Evidence::from_output("probe", "failure detected");
    let con = detect_contradiction(
        claim("x is healthy", "system"),
        claim("x is unhealthy", "system"),
        evidence,
        serde_json::json!("healthy"),
        serde_json::json!("unhealthy"),
        RevisionId("rev1".into()),
    )
    .expect("should detect");

    // Tamper with witness
    let mut tampered = con.clone();
    if let Some(ref mut w) = tampered.witness {
        w.bounded_output[0] = "everything is fine".to_string();
    }
    assert!(
        !tampered.validate_structured(),
        "tampered witness should fail validation"
    );
}

#[test]
fn bounded_render_uses_structured_tokens() {
    let evidence = Evidence::from_output("probe", "x=10, y=20, expected x=0");
    let con = detect_contradiction(
        claim("x equals 0", "prediction"),
        claim("x does not equal 0", "observation"),
        evidence,
        serde_json::json!(0),
        serde_json::json!(10),
        RevisionId("rev1".into()),
    )
    .expect("should detect");

    let rendered = con.render_contradiction();
    assert!(!rendered.is_empty(), "must render structured contradiction");

    // Check bounded output: ≤ 20 lines, each ≤ 200 chars
    assert!(rendered.len() <= 20, "render must be bounded (≤20 lines)");
    for line in &rendered {
        assert!(
            line.chars().count() <= 200,
            "each render line must be ≤200 chars: {:?}",
            line
        );
    }

    // Must contain structured fields
    assert!(rendered.iter().any(|l| l.contains("CONTRADICTION")));
    assert!(rendered.iter().any(|l| l.contains("expected")));
    assert!(rendered.iter().any(|l| l.contains("observed")));
}

#[test]
fn contradiction_with_trace() {
    let evidence = Evidence::from_output("probe", "mismatch");
    let mut con = detect_contradiction(
        claim("a", "src"),
        claim("b", "src"),
        evidence,
        serde_json::json!(1),
        serde_json::json!(2),
        RevisionId("rev".into()),
    )
    .expect("should detect");

    con.trace = Some("query trace: node 42 → node 7 returned 2 not 1".to_string());
    let rendered = con.render_contradiction();
    assert!(rendered.iter().any(|l| l.contains("trace")));
}
