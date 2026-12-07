//! The store must never observe itself.
//!
//! The gap this covers: `PHYSIS_STORE_DIR` may point *inside* the observed
//! tree (tests, read-only checkouts, benchmark fixtures do exactly that).
//! The scanner's name-based denylist (`skip_dir`) only knows `.physis-next`,
//! so a store directory with any other name — `store/`, `world/`, whatever
//! the caller chose — is walked like source and its entries enter the world
//! as `dir:store` / `file:store/...` objects. The world model then contains
//! facts about its own storage: self-inclusion noise, and a store that grows
//! because the world says it exists.
//!
//! The contract: when the resolved store root sits inside the observed tree,
//! the scanner prunes it (whole subtree) exactly as it prunes `.physis-next`.
//! A tree observed with the store inside it must yield the same entities as
//! the same tree observed with the store outside — minus nothing, plus
//! nothing. Absence of the store from the world is stated by this test, not
//! assumed.

use std::path::PathBuf;

/// Observe `root` with the store redirected to `store`.
fn observe_with_store(root: &std::path::Path, store: &std::path::Path) -> physis_runtime::Runtime {
    let env = physis_config::env::MapEnv::from_iter([(
        physis_store::STORE_DIR_ENV.to_string(),
        store.as_os_str().to_os_string(),
    )]);
    let (rt, _) = physis_runtime::Runtime::observe_with_env(
        root,
        &physis_discover::DiscoverConfig::default(),
        &env,
    )
    .expect("observe the fixture tree");
    rt
}

fn entity_ids(rt: &physis_runtime::Runtime) -> Vec<String> {
    rt.snap.entities.keys().cloned().collect()
}

#[test]
fn store_inside_the_tree_is_not_observed_as_world_content() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().to_path_buf();
    std::fs::write(root.join("note.txt"), b"real content\n").unwrap();
    // The store lives INSIDE the observed tree, under a name the denylist
    // cannot know.
    let store = root.join("store");
    std::fs::create_dir_all(&store).unwrap();

    let rt = observe_with_store(&root, &store);
    let ids = entity_ids(&rt);

    let store_objects: Vec<&String> = ids.iter().filter(|id| id.contains("store")).collect();
    assert!(
        store_objects.is_empty(),
        "the store must not appear as world content; got {store_objects:?}"
    );
    // The guard against over-exclusion: real content is still observed.
    assert!(
        ids.iter().any(|id| id == "file:note.txt"),
        "real files must still be observed; got {ids:?}"
    );
}

#[test]
fn store_outside_the_tree_observes_the_same_world() {
    // The reference condition: store outside, world contains the file. The
    // inside-store run must match it (minus the store itself, which the
    // outside run never had).
    let tree = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let root = tree.path().to_path_buf();
    std::fs::write(root.join("note.txt"), b"real content\n").unwrap();

    let rt = observe_with_store(&root, store.path());
    let ids = entity_ids(&rt);
    assert!(
        ids.iter().any(|id| id == "file:note.txt"),
        "baseline must observe the file; got {ids:?}"
    );
    assert!(
        ids.iter().all(|id| !id.contains("store")),
        "baseline sanity: no store objects; got {ids:?}"
    );
}

#[test]
fn a_nested_store_dir_is_pruned_with_its_subtree() {
    // A store two levels deep (`research/store`) must not leak its entries
    // either — the prune is by path, not by name at one fixed depth.
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().to_path_buf();
    std::fs::write(root.join("note.txt"), b"real content\n").unwrap();
    let nested = root.join("research");
    std::fs::create_dir_all(nested.join("store")).unwrap();
    std::fs::write(nested.join("keep.txt"), b"kept\n").unwrap();

    let rt = observe_with_store(&root, &nested.join("store"));
    let ids = entity_ids(&rt);

    assert!(
        ids.iter().all(|id| !id.contains("store")),
        "nested store must not appear; got {ids:?}"
    );
    // Siblings of the store survive: the prune is the store path, not its
    // parent directory.
    assert!(
        ids.iter().any(|id| id == "file:research/keep.txt"),
        "siblings of the store must survive; got {ids:?}"
    );
    let _ = PathBuf::new(); // keep the import honest if assertions change
}
