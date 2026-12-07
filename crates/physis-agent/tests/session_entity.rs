//! Falsifying tests for session reconciliation.
//!
//! Each test builds a real session in a real store, then changes one thing the
//! record claims about the world and asserts the disagreement is reported. The
//! oracle is `load_session` re-reading the log, never the record held in memory.

use physis_agent::session::{
    append_event, finish_session, load_session, output_digest, start_session, SessionEvent, Verdict,
};
use physis_agent::session_entity::{Divergence, SessionEntity};
use physis_kernel::Observation;
use physis_store::{append_observation, StorePaths};

fn paths(dir: &tempfile::TempDir) -> StorePaths {
    StorePaths::new(dir.path().join("store"))
}

/// A finished session with one cited action and a PASS receipt.
fn finished_session(paths: &StorePaths, root: &str) -> (SessionEntity, u64) {
    start_session(
        paths,
        "s1",
        "prove the reconciliation",
        "tester",
        root,
        "rev-1",
        None,
    )
    .unwrap();
    let observed = append_observation(paths, Observation::new("fs", "file:a.rs")).unwrap();
    append_event(
        paths,
        "s1",
        SessionEvent::Action {
            tool: "physis.act".into(),
            summary: "wrote a.rs".into(),
            observation_seq: Some(observed.seq),
            call_id: None,
        },
    )
    .unwrap();
    append_event(
        paths,
        "s1",
        SessionEvent::Card {
            id: "c1".into(),
            title: "write a.rs".into(),
            gate: "cargo test -p physis-agent".into(),
            files: vec!["crates/physis-agent/src/session_entity.rs".into()],
        },
    )
    .unwrap();
    append_event(
        paths,
        "s1",
        SessionEvent::Receipt {
            card: "c1".into(),
            verdict: Verdict::Pass,
            command: "cargo test -p physis-agent".into(),
            output_sha256: output_digest(b"ok"),
            output_excerpt: "ok".into(),
        },
    )
    .unwrap();
    append_event(
        paths,
        "s1",
        SessionEvent::Review {
            verdict: Verdict::Pass,
            by: "jev-review".into(),
            note: "the record was read back".into(),
        },
    )
    .unwrap();
    finish_session(paths, "s1", "rev-2").unwrap();
    let record = load_session(paths, "s1").unwrap().unwrap();
    (SessionEntity::new(record), observed.seq)
}

/// The happy path has to be green, or the other tests prove nothing.
#[test]
fn a_session_that_still_describes_its_store_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    let reconciliation = entity.reconcile(&p).unwrap();
    assert!(
        reconciliation.agrees(),
        "a session written a moment ago must still agree: {:?}",
        reconciliation.divergences
    );
}

/// A citation the store cannot resolve means the action is unproven. The test
/// fabricates the record rather than the store, so it cannot pass by accident.
#[test]
fn a_citation_the_store_does_not_hold_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (mut entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    entity.record.actions[0].observation_seq = Some(9_999_999);

    let reconciliation = entity.reconcile(&p).unwrap();
    assert!(!reconciliation.agrees());
    assert!(
        reconciliation.divergences.iter().any(|d| matches!(
            d,
            Divergence::CitedObservationMissing { seq, .. } if *seq == 9_999_999
        )),
        "{:?}",
        reconciliation.divergences
    );
}

/// A session cannot be evidence for itself: citing its own bookkeeping event
/// must not read as a world observation.
#[test]
fn a_session_cannot_cite_its_own_bookkeeping() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (mut entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    let own_seq = entity.record.events.last().unwrap().seq;
    entity.record.actions[0].observation_seq = Some(own_seq);

    let reconciliation = entity.reconcile(&p).unwrap();
    assert!(
        reconciliation.divergences.iter().any(|d| matches!(
            d,
            Divergence::CitedSessionBookkeeping { seq, .. } if *seq == own_seq
        )),
        "{:?}",
        reconciliation.divergences
    );
}

/// A worker's worktree is a path the record asserts about the present.
#[test]
fn a_removed_worktree_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (mut entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    let worktree = dir.path().join("wt");
    std::fs::create_dir_all(&worktree).unwrap();
    entity.record.workers.push(physis_agent::session::Worker {
        id: "w1".into(),
        adapter: "opencode".into(),
        worktree: worktree.display().to_string(),
        branch: "feat/x".into(),
        pid: None,
        host: None,
        native_session: None,
    });

    assert!(
        entity.reconcile(&p).unwrap().agrees(),
        "the worktree exists"
    );

    std::fs::remove_dir_all(&worktree).unwrap();
    let reconciliation = entity.reconcile(&p).unwrap();
    assert!(
        reconciliation
            .divergences
            .iter()
            .any(|d| matches!(d, Divergence::WorktreeGone { worker, .. } if worker == "w1")),
        "{:?}",
        reconciliation.divergences
    );
}

/// A root that no longer exists is the coarsest divergence there is.
#[test]
fn a_missing_root_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (mut entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    entity.record.root = "/tmp/physis-this-root-does-not-exist-9f2a".into();

    let reconciliation = entity.reconcile(&p).unwrap();
    assert!(
        reconciliation
            .divergences
            .iter()
            .any(|d| matches!(d, Divergence::RootGone { .. })),
        "{:?}",
        reconciliation.divergences
    );
}

/// Reconciliation reports; it does not write. The record must be byte-identical
/// and the log must not grow — otherwise "reconcile" would be a second writer
/// competing with the session itself.
#[test]
fn reconciliation_changes_neither_the_record_nor_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let p = paths(&dir);
    let (mut entity, _seq) = finished_session(&p, &dir.path().display().to_string());
    entity.record.root = "/tmp/physis-this-root-does-not-exist-9f2a".into();
    let before = entity.record.clone();
    let log_before = std::fs::read(p.observations()).unwrap();

    entity.reconcile(&p).unwrap();
    entity.reconcile(&p).unwrap();

    assert_eq!(entity.record, before, "the model must not be overwritten");
    assert_eq!(
        std::fs::read(p.observations()).unwrap(),
        log_before,
        "reconciliation must not append an observation"
    );
}
