//! The service route contract.
//!
//! `routes.rs` declares every path the praxis client calls with a `Tier`
//! (`available` / `absent: capability not landed` / `absent: not planned`) and a
//! reason, so a route that starts answering zeros is visible instead of quiet.
//! Nothing enforced that until now: the service had 38 unit tests and not one
//! touched the table.
//!
//! These tests assert **properties, never contents**. The route count, order and
//! comments are deliberately not pinned: a snapshot of the table would pass
//! forever, catch nothing, and be "fixed" by rewriting the snapshot.

use physis_service::routes::{Tier, MACHINE_PATH, ROUTES};

/// A `Now` route claims the capability has landed. The claim is only honest if
/// the dispatcher actually has an arm for it -- otherwise the client is told
/// "available" and gets a 501 at request time.
#[test]
fn every_available_route_has_a_dispatcher_that_does_not_say_no_handler() {
    // A `Now` route answering 501 "no handler" is the exact silent-gap failure
    // the tier vocabulary exists to prevent, so it is checked through the real
    // `handle` seam rather than by reading the match arms.
    let mut gaps = Vec::new();

    for route in ROUTES.iter().filter(|r| matches!(r.tier, Tier::Now)) {
        // Parameterised routes are exercised with a concrete value so the
        // dispatcher sees what a client would send.
        let path = if route.path == MACHINE_PATH {
            "/api/v1/machines/chronos".to_string()
        } else {
            route.path.to_string()
        };

        // A token is required for non-public routes: an empty one makes the
        // service answer 401 before dispatch, which would hide the 501 we are
        // looking for. The token value itself is irrelevant to this check.
        let cfg = physis_service::Config {
            token: "contract-test".to_string(),
            scan_root: None,
            data_dir: None,
        };
        let response =
            physis_service::handle(&cfg, route.method, &path, None, Some("contract-test"));

        if response.status == 501 {
            gaps.push(format!(
                "{} {} is tier Now but dispatches to 501: {}",
                route.method, route.path, response.body
            ));
        }
    }

    assert!(
        gaps.is_empty(),
        "routes declared available must reach a handler:\n{}",
        gaps.join("\n")
    );
}

/// A route demoted to "absent" must say why. The reason string is the whole
/// point of the tier: a demotion with no reason is the silent gap returning
/// through the back door.
#[test]
fn every_absent_route_states_a_reason_and_names_a_plan_that_exists() {
    let mut problems = Vec::new();
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("apps/physis-service is two levels under the repo root");

    for route in ROUTES.iter().filter(|r| !matches!(r.tier, Tier::Now)) {
        if route.reason.trim().is_empty() {
            problems.push(format!(
                "{} {} is {:?} with an empty reason",
                route.method, route.path, route.tier
            ));
        }
        if route.plan.trim().is_empty() {
            problems.push(format!(
                "{} {} is {:?} but names no plan",
                route.method, route.path, route.tier
            ));
        } else if !repo_root.join(route.plan).exists() {
            problems.push(format!(
                "{} {} points at plan {} which does not exist",
                route.method, route.path, route.plan
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "absent routes must explain themselves:\n{}",
        problems.join("\n")
    );
}

/// The vocabulary reported on the wire is the enum's, not a second list that
/// can drift from it.
#[test]
fn the_reported_status_is_the_tier_vocabulary() {
    assert_eq!(Tier::Now.as_str(), "available");
    assert_eq!(
        Tier::NeedsConcepts.as_str(),
        "absent: capability not landed"
    );
    assert_eq!(Tier::Absent.as_str(), "absent: not planned");
}

/// Every declared path must resolve back to its own row. A path that the
/// router cannot find again is a route the table claims and the service does
/// not serve.
#[test]
fn every_declared_path_resolves_back_to_its_own_route() {
    let mut orphans = Vec::new();
    for route in ROUTES {
        let path = if route.path == MACHINE_PATH {
            "/api/v1/machines/chronos".to_string()
        } else {
            route.path.to_string()
        };
        match physis_service::route_for(route.method, &path) {
            Some((found, _)) if found.path == route.path => {}
            other => orphans.push(format!(
                "{} {} resolved to {:?}",
                route.method,
                route.path,
                other.map(|(r, _)| r.path)
            )),
        }
    }
    assert!(
        orphans.is_empty(),
        "declared paths must resolve:\n{}",
        orphans.join("\n")
    );
}
