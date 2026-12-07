//! `physis invariant check` exit codes, end to end.
//!
//! The unit tests prove the evaluation; this proves the *contract* a CI job
//! depends on: a broken claim exits 1, an unverifiable claim exits 2, and a
//! world with nothing stored is not a silent pass.

use std::path::Path;
use std::process::Command;

use physis_kernel::{ActorId, Delta, EntityId, Event, Fact, Mutation, Observation};
use physis_store::{append_events, append_observation, StorePaths};

fn physis(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json"])
        .args(args)
        .arg("--path")
        .arg(root)
        .output()
        .unwrap()
}

fn cpu_event(seq: u64, v: f32) -> Event {
    Event {
        seq,
        at: chrono::Utc::now(),
        actor: ActorId("test:t".into()),
        cause: "observe".into(),
        delta: Delta {
            base_revision: None,
            mutations: vec![Mutation::FactAdded {
                fact: Fact {
                    subject: EntityId("service:collibri".into()),
                    predicate: "cpu".into(),
                    object: format!("{}%", v),
                    confidence: 0.9,
                    derived_from: vec![seq],
                    method: None,
                },
            }],
        },
        evidence: vec![],
        provenance: None,
    }
}

#[test]
fn a_world_with_nothing_stored_is_not_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    let out = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(out.status.code(), Some(2), "vacuous check must not exit 0");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["checked"], 0);
}

#[test]
fn a_broken_claim_exits_one_and_a_held_claim_exits_zero() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();

    // A claim with a stored band, and a series inside it.
    let mut obs = Observation::new("invariant", "service:collibri|cpu")
        .with_body("service:collibri.cpu nominal range 10.0–10.5\\nbacktest: ok");
    obs.props.insert("band_low".into(), "10.0".into());
    obs.props.insert("band_high".into(), "10.5".into());
    append_observation(&paths, obs).unwrap();
    append_events(&paths, vec![cpu_event(0, 10.2)]).unwrap();

    let ok = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(report["passed"], 1);

    // One later value leaves the band: the claim must break and cite it.
    append_events(&paths, vec![cpu_event(0, 42.0)]).unwrap();
    let broken = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(broken.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&broken.stdout).unwrap();
    assert_eq!(report["failed"], 1);
    assert_eq!(report["items"][0]["citations"].as_array().unwrap().len(), 1);
}

#[test]
fn a_withdrawn_claim_clears_a_broken_gate() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    let mut obs = Observation::new("invariant", "service:collibri|cpu")
        .with_body("service:collibri.cpu nominal range 10.0–10.5");
    obs.props.insert("band_low".into(), "10.0".into());
    obs.props.insert("band_high".into(), "10.5".into());
    append_observation(&paths, obs).unwrap();
    append_events(&paths, vec![cpu_event(0, 99.0)]).unwrap();

    let broken = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(broken.status.code(), Some(1));

    let withdrew = physis(
        dir.path(),
        &[
            "invariant",
            "withdraw",
            "service:collibri|cpu",
            "--note",
            "sensor replaced",
        ],
    );
    assert!(
        withdrew.status.success(),
        "{}",
        String::from_utf8_lossy(&withdrew.stderr)
    );

    // The claim is retired, not erased; the gate is clear but *vacuous*, so it
    // reports 2 rather than pretending everything holds.
    let after = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(after.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(report["withdrawn"], 1);
    assert_eq!(report["failed"], 0);
}

#[test]
fn a_claim_predating_structured_props_is_unverifiable() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::for_tree(dir.path());
    paths.ensure().unwrap();
    append_observation(
        &paths,
        Observation::new("invariant", "service:collibri|cpu").with_body("legacy claim"),
    )
    .unwrap();
    let out = physis(dir.path(), &["invariant", "check"]);
    assert_eq!(out.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["unverifiable"], 1);
}
