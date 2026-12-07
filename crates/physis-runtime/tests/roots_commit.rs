//! A federated scan must not acknowledge evidence that failed to persist.
//!
//! Measured 2026-11-21: `observe_roots_into` wrote each root's scan index and
//! saved the root registry *before* appending the observations. A log that
//! refused the append (torn tail) therefore left an index claiming those files
//! were already observed. Restoring the valid log prefix and retrying wrote
//! zero rows and the source edit was invisible — the first attempt said why,
//! the retry said nothing at all. A second, quieter defect lived next to it:
//! the returned snapshot was folded from the *pending* rows, not the rows the
//! store persisted, so an immediate read and a reloaded read could disagree.
//!
//! This test pins both: a refused append must not advance the checkpoint, and
//! a successful federated pass must fold exactly what it persisted.

use std::path::Path;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture dir");
    }
    std::fs::write(path, text).expect("write fixture file");
}

fn log_contains(log: &Path, needle: &str) -> bool {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .contains(needle)
}

#[test]
fn a_refused_append_does_not_hide_the_source_edit_on_retry() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    let world = tmp.path().join("world");
    write(&a.join("lib.rs"), "pub struct Alpha;\n");
    write(&b.join("lib.rs"), "pub struct Beta;\n");
    let roots = [a.clone(), b.clone()];
    let cfg = physis_discover::DiscoverConfig::default();

    let cold =
        physis_runtime::observe_roots_into(&world, &roots, &cfg).expect("cold federated observe");
    assert!(cold.written > 0, "cold pass wrote nothing");

    let log = physis_store::StorePaths::for_tree(&world).observations();
    let valid = std::fs::read(&log).expect("read valid log prefix");

    // Break the log so the next append refuses, then edit a source file.
    let mut torn = valid.clone();
    torn.extend_from_slice(b"{torn fixture row\n");
    std::fs::write(&log, &torn).expect("tear the log");
    write(&a.join("lib.rs"), "pub struct GammaNewSymbol;\n");

    let refused = match physis_runtime::observe_roots_into(&world, &roots, &cfg) {
        Ok(merge) => panic!(
            "a torn tail must refuse the append; it wrote {} row(s)",
            merge.written
        ),
        Err(error) => error.to_string(),
    };
    assert!(
        refused.contains("torn tail"),
        "refusal did not name the torn tail: {refused}"
    );

    // Restore the valid prefix. The retry must still see the earlier edit: the
    // refused pass must not have recorded those files as already scanned.
    std::fs::write(&log, &valid).expect("restore the log prefix");
    let retry = physis_runtime::observe_roots_into(&world, &roots, &cfg)
        .expect("retry after restoring the log prefix");
    assert!(
        log_contains(&log, "GammaNewSymbol"),
        "retry wrote {} observation(s) and the changed symbol never landed",
        retry.written
    );

    // Fold parity: what the pass returned is what a reload of the log yields.
    let reloaded = physis_runtime::Runtime::load(&world).expect("reload the federated world");
    let returned: std::collections::BTreeSet<&String> = retry.snapshot.entities.keys().collect();
    let reloaded_ids: std::collections::BTreeSet<&String> = reloaded.snap.entities.keys().collect();
    assert_eq!(
        returned, reloaded_ids,
        "returned snapshot disagrees with the log"
    );
}
