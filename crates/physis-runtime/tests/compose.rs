//! Runtime facade integration: `WorldView::compose` and the notebook
//! provenance append over a fixture tree (offline, no models).

use physis_discover::DiscoverConfig;
use physis_runtime::{ComposeInput, Runtime, WorldView, WorldWriter};
use physis_store::{load_observations, StorePaths};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("physis-compose-{}-{}", std::process::id(), id));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"fx\"\n").unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "//! shared core\npub fn core() {}\n",
    )
    .unwrap();
    std::fs::write(root.join("src/a.rs"), "//! parser budget\npub fn a() {}\n").unwrap();
    std::fs::write(
        root.join("src/b.rs"),
        "//! parser overflow\npub fn b() {}\n",
    )
    .unwrap();
    root
}

#[test]
fn compose_through_the_facade_reports_graph_evidence() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let report = rt.compose(
        &ComposeInput::new(
            "a",
            "file:src/a.rs and file:src/lib.rs parser budget",
            vec![],
        ),
        &ComposeInput::new(
            "b",
            "file:src/b.rs and file:src/lib.rs parser overflow",
            vec![],
        ),
    );
    assert!(!report.same_object);
    assert_eq!(report.shared_refs, vec!["file:src/lib.rs"]);
    assert!(report.lexical.shared.contains(&"parser".to_string()));
    assert!(
        report
            .ops
            .iter()
            .any(|o| o.id == "shared_refs" && o.evidence.label() == "graph"),
        "ops: {:?}",
        report.ops
    );
    assert!(
        report.ops.iter().any(|o| o.id == "merge" && o.mutates),
        "ops: {:?}",
        report.ops
    );
}

#[test]
fn notebook_action_lands_in_the_observation_log() {
    let root = fixture();
    let rt = Runtime::load(&root).unwrap();
    let seq = rt
        .record_notebook_action("link", "cell0:file:src/a.rs", "cell1:file:src/b.rs")
        .unwrap();
    let paths = StorePaths::for_tree(&rt.tree);
    let (obs, _torn) = load_observations(&paths.observations());
    let last = obs.last().expect("an observation was appended");
    assert_eq!(last.seq, seq, "the returned sequence addresses the row");
    assert_eq!(last.source.0, "notebook");
    assert!(
        last.subject
            .contains("link|cell0:file:src/a.rs|cell1:file:src/b.rs"),
        "subject: {}",
        last.subject
    );
}
