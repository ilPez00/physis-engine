//! A causal event that failed to land must be recoverable without another edit.
//!
//! Measured 2026-11-21: observe commits observations first and events second.
//! When the event append refused, observe warned that "the next observe re-reads
//! these files to retry", kept the scan index back, and exited 0. The retry did
//! re-read them — and then dropped the rows because observation deduplication
//! had already seen them, so no event could be built. The gap was permanent and
//! the warning was a promise the code did not keep.
//!
//! The contract here: an event gap survives the process, is reconciled on a
//! later observe from what the observation log already says, is recorded
//! exactly once, and cites the observation row it was built from.

use std::path::Path;

use physis_config::env::MapEnv;
use physis_store::StorePaths;

fn store_env(store: &Path) -> MapEnv {
    MapEnv::from_iter([(
        physis_store::STORE_DIR_ENV.to_string(),
        store.as_os_str().to_os_string(),
    )])
}

/// The store the test redirected observe into (flat, not `<store>/.physis-next`).
fn store_paths(store: &Path) -> StorePaths {
    StorePaths::for_tree_with(store, &store_env(store))
}

fn observe(tree: &Path, store: &Path) -> physis_runtime::Runtime {
    let (rt, _) = physis_runtime::Runtime::observe_with_env(
        tree,
        &physis_discover::DiscoverConfig::default(),
        &store_env(store),
    )
    .expect("observe the fixture tree");
    rt
}

/// How many `OBSERVED` facts the event log holds for `file`.
fn events_for(store: &Path, file: &str) -> usize {
    let paths = store_paths(store);
    let (events, truncated) = physis_store::load_events(&paths.events());
    assert!(!truncated, "fixture event log is torn");
    events
        .iter()
        .flat_map(|event| event.delta.mutations.iter())
        .filter(|mutation| {
            matches!(
                mutation,
                physis_kernel::delta::Mutation::FactAdded { fact }
                    if fact.subject.0 == format!("file:{file}") && fact.predicate == "OBSERVED"
            )
        })
        .count()
}

#[test]
fn a_failed_event_append_is_reconciled_once_on_the_next_observe() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let tree = tmp.path().join("tree");
    let store = tmp.path().join("store");
    std::fs::create_dir_all(&tree).expect("create tree");
    std::fs::write(tree.join("lib.rs"), "pub struct Alpha;\n").expect("write source");

    observe(&tree, &store);
    let paths = store_paths(&store);
    let baseline = events_for(&store, "lib.rs");
    assert!(baseline >= 1, "baseline observe recorded no event");

    // Break the event log so the next event append refuses, then change a file.
    let valid_events = std::fs::read(paths.events()).expect("read valid event prefix");
    let mut torn = valid_events.clone();
    torn.extend_from_slice(b"{torn fixture event\n");
    std::fs::write(paths.events(), &torn).expect("tear the event log");
    std::fs::write(tree.join("lib.rs"), "pub struct Beta;\n").expect("edit source");

    observe(&tree, &store);
    // The refusal is observable as "the torn bytes are still all there is".
    assert_eq!(
        std::fs::read(paths.events()).expect("read torn event log"),
        torn,
        "an event landed despite the torn log: the fixture did not produce a gap"
    );

    // Restore the valid prefix. No further edit: the retry must reconcile the
    // gap from the observation log itself.
    std::fs::write(paths.events(), &valid_events).expect("restore the event prefix");
    observe(&tree, &store);
    let recovered = events_for(&store, "lib.rs");
    assert_eq!(
        recovered,
        baseline + 1,
        "recovery recorded {recovered} events for lib.rs; expected {}",
        baseline + 1
    );

    // The recovered event cites the observation row it was built from, once.
    let (events, _) = physis_store::load_events(&paths.events());
    let (observations, _) = physis_store::load_observations(&paths.observations());
    let newest = observations
        .iter()
        .rev()
        .find(|o| o.subject == "file:lib.rs")
        .expect("observation for lib.rs");
    let cited = events
        .iter()
        .filter(|e| e.evidence.contains(&newest.seq))
        .count();
    assert_eq!(
        cited, 1,
        "exactly one event must cite observation {}, found {cited}",
        newest.seq
    );

    // A second pass must not duplicate what recovery already recorded.
    observe(&tree, &store);
    assert_eq!(
        events_for(&store, "lib.rs"),
        recovered,
        "repeat observe duplicated a recovered event"
    );
}
