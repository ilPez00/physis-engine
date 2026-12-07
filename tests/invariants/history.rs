//! Law 4: history is append-only; replay is deterministic.

use physis_kernel::{
    ActorId, Delta, EntityId, Event, Fact, Mutation, Observation, Relation, RelationType,
    TemporalValidity,
};
use physis_store::{
    append_event, append_observation, commit_event, load_events, load_observations, materialize,
    replay_twice_equal, revision_for, StorePaths,
};
use std::io::Write;

fn tmp(sub: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "physis-next-{}-{}-{}",
        std::process::id(),
        sub,
        rand_suffix()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn rand_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos()
        .to_string()
}

use std::path::PathBuf;

#[test]
fn observation_history_is_append_only_and_monotonic() {
    let root = tmp("append");
    let paths = StorePaths::new(root.join(".physis-next"));
    let a = append_observation(&paths, Observation::new("fs", "file:a").by("t")).unwrap();
    let b = append_observation(&paths, Observation::new("fs", "file:b").by("t")).unwrap();
    assert_eq!((a.seq, b.seq), (0, 1));
    let (items, truncated) = load_observations(&paths.observations());
    assert!(!truncated);
    assert_eq!(items.len(), 2);
    assert!(items.windows(2).all(|w| w[0].seq < w[1].seq));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn truncated_tail_is_reported_not_fatal() {
    let root = tmp("tail");
    let paths = StorePaths::new(root.join(".physis-next"));
    append_observation(&paths, Observation::new("fs", "file:a").by("t")).unwrap();
    // Simulate a torn write: append garbage without a newline-terminated object.
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(paths.observations())
        .unwrap();
    writeln!(f, "{{\"seq\": 999, \"broken\":").unwrap();
    let (items, truncated) = load_observations(&paths.observations());
    assert!(truncated, "torn tail must be reported");
    assert_eq!(items.len(), 1, "valid prefix survives");
    assert_eq!(items[0].subject, "file:a");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn revision_replay_is_deterministic() {
    let root = tmp("replay");
    let paths = StorePaths::new(root.join(".physis-next"));
    let fact = Fact {
        subject: EntityId::new("file", "x.rs"),
        predicate: "defines".into(),
        object: "fn main".into(),
        confidence: 1.0,
        derived_from: vec![0],
        method: Some("scan_rust".into()),
    };
    let mut delta = Delta::default();
    delta.mutations.push(Mutation::FactAdded { fact });
    let ev = commit_event("watcher:scan", "test", delta, vec![0]);
    let stored = append_event(&paths, ev).unwrap();
    assert_eq!(stored.seq, 0);
    let (events, t) = load_events(&paths.events());
    assert!(!t && events.len() == 1);
    assert!(replay_twice_equal(&events));
    let snap = materialize(&events);
    assert_eq!(snap.facts.len(), 1);
    // Revision id is content-addressed: same events → same id.
    assert_eq!(revision_for(&events).id, revision_for(&events).id);
    // New evidence → new revision, old state inspectable (events untouched).
    let mut delta2 = Delta::default();
    delta2.mutations.push(Mutation::FactRemoved {
        key: snap.facts.keys().next().unwrap().clone(),
    });
    let ev2 = Event {
        seq: 0,
        at: chrono::Utc::now(),
        actor: ActorId("human:test".into()),
        cause: "correction".into(),
        delta: delta2,
        evidence: vec![],
        provenance: None,
    };
    append_event(&paths, ev2).unwrap();
    let (events2, _) = load_events(&paths.events());
    assert_ne!(revision_for(&events).id, revision_for(&events2).id);
    assert_eq!(materialize(&events2).facts.len(), 0);
    assert_eq!(
        materialize(&events).facts.len(),
        1,
        "old revision still replays"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn relations_carry_temporal_validity() {
    let r = Relation {
        source: EntityId::new("package", "a"),
        predicate: RelationType::DependsOn,
        target: EntityId::new("dep", "b"),
        confidence: 1.0,
        provenance: vec![3],
        derivation: None,
        temporal: TemporalValidity::permanent(),
    };
    assert!(r.temporal.is_current());
    assert_eq!(r.key(), "package:a|DEPENDS_ON|dep:b");
}
