//! Invariant: reasoning observations reify as world-graph edges.
//!
//! HALF_WIRED #6: `hypothesis`, `evidence`, and `verdict` observations become
//! entities linked by SUPPORTS / CONTRADICTS / DERIVED_FROM edges so the
//! Relations tab renders a claim's support chain — no event-log FactAdded
//! required, the projection derives edges from observation citations.

use physis_kernel::{Observation, RelationType};
use physis_query::build_snapshot;

#[test]
fn reasoning_observations_build_graph_edges() {
    let proposal = Observation::new("hypothesis", "hypothesis:hyp-001").by("mcp:propose");
    let sup = Observation::new("evidence", "evidence:hyp-001:mcp:t1")
        .with_body(
            serde_json::json!({"polarity":"supports","source":"bench","claim":"p99 drops","weight":2})
                .to_string(),
        )
        .by("mcp:evidence");
    let con = Observation::new("evidence", "evidence:hyp-001:mcp:t2")
        .with_body(
            serde_json::json!({"polarity":"contradicts","source":"repro","claim":"still hangs","weight":1})
                .to_string(),
        )
        .by("mcp:evidence");
    let verdict = Observation::new("verdict", "verdict:hyp-001")
        .with_body("certified")
        .by("mcp:accept");
    let obs = {
        let mut v = vec![proposal, sup, con, verdict];
        for (i, o) in v.iter_mut().enumerate() {
            o.seq = i as u64;
        }
        v
    };

    let snap = build_snapshot(&obs, None, None);

    assert!(
        snap.entities.contains_key("hypothesis:hyp-001"),
        "hypothesis entity created"
    );
    assert_eq!(snap.entities["hypothesis:hyp-001"].kind, "hypothesis");
    assert!(snap.entities.contains_key("evidence:hyp-001:mcp:t1"));
    assert!(snap.entities.contains_key("evidence:hyp-001:mcp:t2"));
    assert!(snap.entities.contains_key("verdict:hyp-001"));

    // evidence --SUPPORTS--> hypothesis
    assert!(snap
        .edges
        .iter()
        .any(|e| e.source.0 == "evidence:hyp-001:mcp:t1"
            && e.predicate == RelationType::Supports
            && e.target.0 == "hypothesis:hyp-001"
            && e.provenance.contains(&1)));
    // evidence --CONTRADICTS--> hypothesis
    assert!(snap
        .edges
        .iter()
        .any(|e| e.source.0 == "evidence:hyp-001:mcp:t2"
            && e.predicate == RelationType::Contradicts
            && e.target.0 == "hypothesis:hyp-001"
            && e.provenance.contains(&2)));
    // verdict --DERIVED_FROM--> hypothesis
    assert!(snap.edges.iter().any(|e| e.source.0 == "verdict:hyp-001"
        && e.predicate == RelationType::DerivedFrom
        && e.target.0 == "hypothesis:hyp-001"
        && e.provenance.contains(&3)));
}

#[test]
fn unreferenced_hypothesis_entity_has_no_support_edge() {
    // A proposal alone creates the entity but no evidence edge.
    let mut obs = vec![Observation::new("hypothesis", "hypothesis:lonely").by("mcp:propose")];
    for (i, o) in obs.iter_mut().enumerate() {
        o.seq = i as u64;
    }
    let snap = build_snapshot(&obs, None, None);
    assert!(snap.entities.contains_key("hypothesis:lonely"));
    assert!(snap.edges.iter().all(|e| e.target.0 != "hypothesis:lonely"));
}
