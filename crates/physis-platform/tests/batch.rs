use physis_platform::{
    entry, AuthContext, Catalog, CatalogEntry, CatalogFilter, CatalogStore, Role, Tenant, TenantId,
};

fn ctx(tenant: &str, role: Role) -> AuthContext {
    AuthContext {
        tenant_id: TenantId::new(tenant),
        role,
        actor: "batch-test".into(),
    }
}

fn asset(tenant: &str, id: &str) -> CatalogEntry {
    entry(TenantId::new(tenant), id, "dataset", "fixture", "owner")
}

fn seed(store: &mut CatalogStore) {
    for name in ["test", "other", "__system__"] {
        store
            .tenants_mut()
            .add(Tenant {
                id: TenantId::new(name),
                name: name.into(),
                created_at: 1,
            })
            .unwrap();
    }
}

#[test]
fn batch_roundtrip_has_consistent_timestamps_and_empty_batch_is_a_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    let mut store = CatalogStore::with_path(path.clone()).unwrap();
    seed(&mut store);
    let editor = ctx("test", Role::Editor);
    store
        .register_batch(&editor, vec![asset("test", "a"), asset("test", "b")])
        .unwrap();
    let a = store.lookup(&editor, &editor.tenant_id, "a").unwrap();
    let b = store.lookup(&editor, &editor.tenant_id, "b").unwrap();
    assert!(a.created_at > 0);
    assert_eq!((a.created_at, a.updated_at), (b.created_at, b.updated_at));
    drop(store);
    let mut reloaded = CatalogStore::with_path(path.clone()).unwrap();
    assert_eq!(
        reloaded
            .list(&editor, &editor.tenant_id, &CatalogFilter::default())
            .unwrap()
            .len(),
        2
    );
    std::fs::rename(&path, dir.path().join("previous.json")).unwrap();
    std::fs::create_dir(&path).unwrap();
    reloaded.register_batch(&editor, vec![]).unwrap();
}

#[test]
fn invalid_or_unauthorized_batch_preserves_all_memory_and_disk_state() {
    let cases = [
        (
            "mixed",
            ctx("test", Role::Admin),
            vec![asset("test", "fresh"), asset("other", "x")],
        ),
        (
            "viewer",
            ctx("test", Role::Viewer),
            vec![asset("test", "fresh")],
        ),
        (
            "system",
            ctx("__system__", Role::System),
            vec![asset("__system__", "fresh")],
        ),
        (
            "unknown",
            ctx("unknown", Role::Editor),
            vec![asset("unknown", "fresh")],
        ),
        (
            "empty-id",
            ctx("test", Role::Editor),
            vec![asset("test", "fresh"), asset("test", " ")],
        ),
        (
            "duplicate-batch",
            ctx("test", Role::Editor),
            vec![asset("test", "fresh"), asset("test", "fresh")],
        ),
        (
            "duplicate-existing",
            ctx("test", Role::Editor),
            vec![asset("test", "fresh"), asset("test", "old")],
        ),
    ];
    for (name, caller, entries) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        let mut store = CatalogStore::with_path(path.clone()).unwrap();
        seed(&mut store);
        let editor = ctx("test", Role::Editor);
        store.register(&editor, asset("test", "old")).unwrap();
        let old = store.lookup(&editor, &editor.tenant_id, "old").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(store.register_batch(&caller, entries).is_err(), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
        assert_eq!(
            store.lookup(&editor, &editor.tenant_id, "old").unwrap(),
            old,
            "{name}"
        );
        for tenant in ["test", "other", "__system__"] {
            let reader = ctx(tenant, Role::Editor);
            assert!(
                store.lookup(&reader, &reader.tenant_id, "fresh").is_err(),
                "{name}"
            );
        }
    }
}

#[test]
fn failed_batch_persistence_keeps_previous_entries_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    let mut store = CatalogStore::with_path(path.clone()).unwrap();
    seed(&mut store);
    let editor = ctx("test", Role::Editor);
    store.register(&editor, asset("test", "old")).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let previous = dir.path().join("previous.json");
    std::fs::rename(&path, &previous).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(store
        .register_batch(&editor, vec![asset("test", "a"), asset("test", "b")])
        .is_err());
    assert_eq!(std::fs::read(previous).unwrap(), bytes);
    assert!(store.lookup(&editor, &editor.tenant_id, "old").is_ok());
    assert!(store.lookup(&editor, &editor.tenant_id, "a").is_err());
    assert!(store.lookup(&editor, &editor.tenant_id, "b").is_err());
}

#[test]
fn empty_batch_still_requires_write_permission() {
    let mut store = CatalogStore::in_memory();
    seed(&mut store);
    let viewer = ctx("test", Role::Viewer);
    assert!(matches!(
        store.register_batch(&viewer, vec![]),
        Err(physis_platform::CatalogError::PermissionDenied(_))
    ));
    let editor = ctx("test", Role::Editor);
    store.register_batch(&editor, vec![]).unwrap();
}
