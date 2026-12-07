use physis_platform::{
    entry, AuthContext, Catalog, CatalogError, CatalogStore, JsonFileStore, PlatformStore, Role,
    Tenant, TenantId,
};

fn seed(store: &mut CatalogStore) -> AuthContext {
    let tenant_id = TenantId::new("test");
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant_id.clone(),
            name: "Test".into(),
            created_at: 1,
        })
        .unwrap();
    AuthContext {
        tenant_id,
        role: Role::Editor,
        actor: "test".into(),
    }
}

#[test]
fn corrupt_snapshot_is_an_error_not_an_empty_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    std::fs::write(&path, b"{broken").unwrap();
    assert!(CatalogStore::with_path(path.clone()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
}

#[test]
fn failed_register_does_not_change_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    let mut store = CatalogStore::with_path(path.clone()).unwrap();
    std::fs::create_dir(&path).unwrap();
    let ctx = seed(&mut store);
    let result = store.register(
        &ctx,
        entry(ctx.tenant_id.clone(), "x", "dataset", "source", "test"),
    );
    assert!(matches!(result, Err(CatalogError::Io(_))), "{result:?}");
    assert!(matches!(
        store.lookup(&ctx, &ctx.tenant_id, "x"),
        Err(CatalogError::NotFound(_))
    ));
}

#[test]
fn failed_delete_keeps_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    let mut store = CatalogStore::with_path(path.clone()).unwrap();
    let ctx = seed(&mut store);
    store
        .register(
            &ctx,
            entry(ctx.tenant_id.clone(), "x", "dataset", "source", "test"),
        )
        .unwrap();
    std::fs::rename(&path, dir.path().join("previous.json")).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(matches!(
        store.delete(&ctx, &ctx.tenant_id, "x"),
        Err(CatalogError::Io(_))
    ));
    assert!(store.lookup(&ctx, &ctx.tenant_id, "x").is_ok());
    let previous = CatalogStore::with_path(dir.path().join("previous.json")).unwrap();
    assert!(previous.lookup(&ctx, &ctx.tenant_id, "x").is_ok());
}

#[test]
fn explicit_save_persists_an_in_memory_catalog_and_its_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let backend = JsonFileStore {
        path: dir.path().join("catalog.json"),
    };
    let mut store = CatalogStore::in_memory();
    let ctx = seed(&mut store);
    store
        .register(
            &ctx,
            entry(ctx.tenant_id.clone(), "x", "dataset", "source", "test"),
        )
        .unwrap();
    backend.save(&store).unwrap();
    let loaded = backend.load().unwrap();
    assert!(loaded.tenants().get(&ctx.tenant_id).is_some());
    assert!(loaded.lookup(&ctx, &ctx.tenant_id, "x").is_ok());
}

#[test]
fn writer_guard_covers_aliases_explicit_saves_and_atomic_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    let mut store = CatalogStore::with_path(path.clone()).unwrap();
    let ctx = seed(&mut store);
    store.flush().unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(
        CatalogStore::with_path(path.clone()).is_err(),
        "second writer accepted"
    );
    let absolute = std::fs::canonicalize(dir.path())
        .unwrap()
        .join("catalog.json");
    assert!(
        CatalogStore::with_path(absolute.clone()).is_err(),
        "absolute alias bypassed lock"
    );
    let other = CatalogStore::in_memory();
    assert!(
        other.save_to(&absolute).is_err(),
        "explicit save bypassed lock"
    );
    let backend = JsonFileStore { path: path.clone() };
    assert!(backend.save(&other).is_err(), "backend save bypassed lock");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    backend.save(&store).unwrap();
    store
        .register(
            &ctx,
            entry(ctx.tenant_id.clone(), "x", "dataset", "source", "test"),
        )
        .unwrap();
    assert!(
        CatalogStore::with_path(path.clone()).is_err(),
        "rename released lock"
    );
    let independent = CatalogStore::with_path(dir.path().join("other.json")).unwrap();
    independent.flush().unwrap();
    drop(store);
    let reloaded = backend.load().unwrap();
    assert!(reloaded.lookup(&ctx, &ctx.tenant_id, "x").is_ok());
}

#[test]
fn failed_load_releases_writer_guard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    std::fs::write(&path, b"{broken").unwrap();
    assert!(CatalogStore::with_path(path.clone()).is_err());
    std::fs::remove_file(&path).unwrap();
    CatalogStore::with_path(path).unwrap().flush().unwrap();
}

#[cfg(unix)]
#[test]
fn symlinked_parent_cannot_bypass_writer_guard() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let _store = CatalogStore::with_path(real.join("catalog.json")).unwrap();
    assert!(CatalogStore::with_path(alias.join("catalog.json")).is_err());
}

#[test]
fn corrupt_snapshot_error_does_not_echo_stored_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.json");
    std::fs::write(&path, br#"{"tenants":"private-fixture-value"}"#).unwrap();
    let error = match CatalogStore::with_path(path) {
        Ok(_) => panic!("corrupt snapshot accepted"),
        Err(e) => e.to_string(),
    };
    assert!(error.contains("snapshot"), "{error}");
    assert!(!error.contains("private-fixture-value"), "{error}");
}

#[test]
fn missing_parent_is_refused_before_loading() {
    let dir = tempfile::tempdir().unwrap();
    assert!(CatalogStore::with_path(dir.path().join("absent/catalog.json")).is_err());
    assert!(!dir.path().join("absent").exists());
}

#[cfg(unix)]
#[test]
fn catalog_and_lock_symlinks_are_refused_without_writing_targets() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, b"unchanged").unwrap();
    for name in ["catalog.json", "other.json.lock"] {
        std::os::unix::fs::symlink(&target, dir.path().join(name)).unwrap();
    }
    assert!(CatalogStore::with_path(dir.path().join("catalog.json")).is_err());
    assert!(CatalogStore::with_path(dir.path().join("other.json")).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"unchanged");
}
