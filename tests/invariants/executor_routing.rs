//! Invariant: Capability-driven executor routing must be deterministic
//! and fail closed when requirements cannot be met.
//!
//! Inspired by tpt-telos-router's `@boundary(...)` routing + diagnostics,
//! generalized from target selection (Rust/Go) to capability routing.

use physis_kernel::{Capability, ExecutorError, ExecutorSelection};

#[test]
fn deterministic_no_requirements_defaults_local() {
    let result = ExecutorSelection::select(&[], &["local".to_string(), "mirrord".to_string()]);
    assert_eq!(result.unwrap(), "local");
}

#[test]
fn process_local_matches_local_executor() {
    let result = ExecutorSelection::select(
        &[Capability::ProcessLocal],
        &["local".to_string(), "mirrord".to_string()],
    );
    assert_eq!(result.unwrap(), "local");
}

#[test]
fn cluster_reality_stays_local_through_mirrord() {
    // Corrected semantics: mirrord runs a LOCAL process and lends it cluster
    // reality. `process.remote` would mean "spawned remotely" — mirrord never
    // provides it, so the winning executor must supply process.local.
    let result = ExecutorSelection::select(
        &[
            Capability::ProcessLocal,
            Capability::NetworkCluster,
            Capability::DnsCluster,
            Capability::EnvironmentTarget,
        ],
        &[
            "local".to_string(),
            "mirrord".to_string(),
            "ssh".to_string(),
        ],
    );
    assert_eq!(result.unwrap(), "mirrord");
}

#[test]
fn mirrord_is_not_a_remote_spawner() {
    let decision = ExecutorSelection::route(
        &[Capability::ProcessRemote],
        &["local".to_string(), "mirrord".to_string()],
    );
    assert!(
        !decision.accepted(),
        "process.remote must not route to mirrord (it runs locally)"
    );
    assert!(!Capability::supported_by("mirrord").contains(&Capability::ProcessRemote));
}

#[test]
fn gpu_requirement_fails_when_no_gpu_executor() {
    let result = ExecutorSelection::select(&[Capability::Gpu], &["local".to_string()]);
    assert!(result.is_err());
    match result.unwrap_err() {
        ExecutorError::CapabilityMismatch {
            requirements,
            available,
            gaps,
        } => {
            assert_eq!(requirements, vec![Capability::Gpu]);
            assert_eq!(available, vec!["local".to_string()]);
            assert_eq!(gaps.len(), 1);
            assert_eq!(gaps[0].0, "local");
            assert!(gaps[0].1.contains(&Capability::Gpu), "gap must list GPU");
        }
        _ => panic!("expected CapabilityMismatch"),
    }
}

#[test]
fn unknown_capability_fails_closed() {
    let result = ExecutorSelection::select_str(&["unknown_req"], &["local"]);
    assert!(matches!(
        result,
        Err(ExecutorError::UnknownCapability { .. })
    ));
}

#[test]
fn routing_is_deterministic_across_runs() {
    let reqs = vec![
        Capability::ProcessLocal,
        Capability::NetworkCluster,
        Capability::DnsCluster,
        Capability::EnvironmentTarget,
    ];
    let avail = vec![
        "local".to_string(),
        "mirrord".to_string(),
        "ssh".to_string(),
    ];
    let first = ExecutorSelection::select(&reqs, &avail).unwrap();
    for _ in 0..20 {
        let r = ExecutorSelection::select(&reqs, &avail).unwrap();
        assert_eq!(r, first, "routing must be deterministic");
    }
    // Unsatisfiable inputs must fail deterministically too (same error shape).
    let bad = vec![Capability::ProcessRemote, Capability::NetworkCluster];
    let e1 = format!("{}", ExecutorSelection::select(&bad, &avail).unwrap_err());
    for _ in 0..20 {
        let e2 = format!("{}", ExecutorSelection::select(&bad, &avail).unwrap_err());
        assert_eq!(e1, e2, "failure diagnostics must be deterministic");
    }
}

#[test]
fn fail_closed_never_guesses() {
    // Requirements that NO executor satisfies
    let result = ExecutorSelection::select(
        &[Capability::Gpu, Capability::Privileged],
        &["local".to_string(), "ssh".to_string()],
    );
    assert!(result.is_err());
    let err = result.unwrap_err();
    match err {
        ExecutorError::CapabilityMismatch { gaps, .. } => {
            // Must provide gap analysis (not just "no executor")
            assert!(gaps.iter().all(|g| !g.1.is_empty()));
        }
        _ => panic!("expected CapabilityMismatch"),
    }
}

#[test]
fn capability_string_form_is_canonical() {
    assert_eq!(Capability::NetworkCluster.as_str(), "network.cluster");
    assert_eq!(
        Capability::parse("network.cluster"),
        Some(Capability::NetworkCluster)
    );
    assert_eq!(Capability::parse("not.a.real.cap"), None);
}

#[test]
fn local_executor_never_claims_remote_reality() {
    let local = Capability::supported_by("local");
    for absent in [
        Capability::NetworkCluster,
        Capability::DnsCluster,
        Capability::EnvironmentTarget,
        Capability::ProcessRemote,
        Capability::FilesystemTargetRead,
        Capability::TrafficIncoming,
    ] {
        assert!(
            !local.contains(&absent),
            "local executor must not claim {}",
            absent.as_str()
        );
    }
}

#[test]
fn route_decision_reports_supplied_excess_and_borrowed() {
    let decision = ExecutorSelection::route(
        &[
            Capability::ProcessLocal,
            Capability::NetworkCluster,
            Capability::DnsCluster,
        ],
        &["local".to_string(), "mirrord".to_string()],
    );
    assert_eq!(decision.chosen.as_deref(), Some("mirrord"));
    assert_eq!(
        decision.borrowed,
        vec![Capability::NetworkCluster, Capability::DnsCluster]
    );
    // Everything mirrord offers beyond the requirements is disclosed.
    assert!(decision
        .excess
        .contains(&Capability::TrafficIncomingFiltered));
    assert_eq!(decision.supplied, Capability::supported_by("mirrord"));
    // The losing candidate explains itself.
    let local = decision
        .rejected
        .iter()
        .find(|r| r.executor == "local")
        .expect("local considered");
    assert!(local.missing.contains(&Capability::NetworkCluster));
    assert!(local.reason.contains("missing"));
}
