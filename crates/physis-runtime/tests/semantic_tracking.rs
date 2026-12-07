use physis_discover::DiscoverConfig;
use physis_kernel::RelationType;
use physis_runtime::{semantic_tracking, Runtime};

fn write(root: &std::path::Path, source: &str) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), source).unwrap();
}

#[test]
fn persisted_tracking_reopens_and_revises_alternative_paths() {
    let root = tempfile::tempdir().unwrap();
    let a = "symbol:src/lib.rs::a";
    let c = "symbol:src/lib.rs::c";
    write(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() { c(); }\npub fn d() { c(); }\npub fn c() {}\n",
    );
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let first = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    assert_eq!(
        first
            .report
            .derived
            .iter()
            .find(|x| x.assertion.object == c)
            .unwrap()
            .explanation
            .justifications
            .len(),
        2
    );
    let rt = Runtime::load(root.path()).unwrap();
    let reopened = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    assert!(reopened.previous_checkpoint.is_some());
    assert!(reopened.reused);
    write(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() { c(); }\npub fn c() {}\n",
    );
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let second = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    assert!(!second.reused);
    assert_eq!(second.previous_checkpoint, Some(reopened.checkpoint_seq));
    assert_eq!(
        second
            .report
            .derived
            .iter()
            .find(|x| x.assertion.object == c)
            .unwrap()
            .explanation
            .justifications
            .len(),
        1
    );
    write(
        root.path(),
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() {}\npub fn c() {}\n",
    );
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let last = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    assert_eq!(last.previous_checkpoint, Some(second.checkpoint_seq));
    assert!(last.report.derived.iter().all(|x| x.assertion.object != c));
    assert!(last.retracted.iter().any(|id| id == c));
}

#[test]
fn reused_checkpoint_rebases_nested_revisions_before_persisting() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "pub fn a() { b(); }\npub fn b() {}\n");
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let first = semantic_tracking::track(&rt, "symbol:src/lib.rs::a", RelationType::Calls).unwrap();
    rt.record_world_metrics().unwrap();
    let rt = Runtime::load(root.path()).unwrap();
    let reopened =
        semantic_tracking::track(&rt, "symbol:src/lib.rs::a", RelationType::Calls).unwrap();
    assert!(reopened.reused);
    assert_ne!(
        first.report.revision, reopened.report.revision,
        "metric events advance revision without changing graph support"
    );
    for fact in &reopened.report.derived {
        assert_eq!(fact.assertion.revision, reopened.report.revision);
        for justification in &fact.explanation.justifications {
            assert_eq!(justification.revision, reopened.report.revision);
        }
    }
    let rt = Runtime::load(root.path()).unwrap();
    let next = semantic_tracking::track(&rt, "symbol:src/lib.rs::a", RelationType::Calls).unwrap();
    assert_eq!(next.previous_checkpoint, Some(reopened.checkpoint_seq));
    assert!(next.reused);
}

#[test]
fn stale_snapshot_is_refused_before_writing_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "pub fn a() {}\n");
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    physis_store::append_observation(
        &rt.paths,
        physis_kernel::Observation::new("test", "after-snapshot"),
    )
    .unwrap();
    assert!(semantic_tracking::track(&rt, "symbol:src/lib.rs::a", RelationType::Calls).is_err());
}

#[test]
fn unrelated_graph_changes_reuse_query_but_reachable_changes_do_not() {
    let root = tempfile::tempdir().unwrap();
    let a = "symbol:src/lib.rs::a";
    write(
        root.path(),
        "pub fn a() { b(); }\npub fn b() {}\npub fn x() { y(); }\npub fn y() {}\npub fn z() {}\n",
    );
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    write(
        root.path(),
        "pub fn a() { b(); }\npub fn b() {}\npub fn x() { z(); }\npub fn y() {}\npub fn z() {}\n",
    );
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let receipt = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    assert!(receipt.changed_edges > 0);
    assert!(receipt.reused);
    assert!(receipt
        .report
        .derived
        .iter()
        .any(|x| x.assertion.object == "symbol:src/lib.rs::b"));
}

#[test]
fn forged_checkpoint_is_not_trusted() {
    let root = tempfile::tempdir().unwrap();
    let a = "symbol:src/lib.rs::a";
    write(root.path(), "pub fn a() { b(); }\npub fn b() {}\n");
    let (rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let first = semantic_tracking::track(&rt, a, RelationType::Calls).unwrap();
    let (observations, _) = physis_store::load_observations(&rt.paths.observations());
    let prior = observations
        .iter()
        .find(|o| o.seq == first.checkpoint_seq)
        .unwrap();
    let mut payload: serde_json::Value = serde_json::from_str(&prior.body).unwrap();
    payload["report"]["derived"][0]["assertion"]["object"] = serde_json::json!("forged");
    let forged = physis_kernel::Observation::new("semantic-tracking", &prior.subject)
        .with_body(payload.to_string());
    physis_store::append_observation(&rt.paths, forged).unwrap();
    let reloaded = Runtime::load(root.path()).unwrap();
    let receipt = semantic_tracking::track(&reloaded, a, RelationType::Calls).unwrap();
    assert_eq!(receipt.previous_checkpoint, None);
    assert_eq!(receipt.previous_checkpoint_status, "invalid");
    assert!(receipt.retraction_unknown);
    assert!(!receipt.reused);
    assert!(receipt
        .report
        .derived
        .iter()
        .all(|d| d.assertion.object != "forged"));
}
