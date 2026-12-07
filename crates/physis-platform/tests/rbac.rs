use physis_platform::*;

fn tenant(id: &str) -> TenantId {
    TenantId::new(id)
}

#[test]
fn viewer_cannot_write() {
    let ctx = AuthContext {
        tenant_id: tenant("a"),
        role: Role::Viewer,
        actor: "v".into(),
    };
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let entry = entry(tenant("a"), "x", "dataset", "src", "o");
    assert!(matches!(
        store.register(&ctx, entry),
        Err(CatalogError::PermissionDenied(_))
    ));
}

#[test]
fn editor_can_write_viewer_can_read() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let editor = AuthContext {
        tenant_id: tenant("a"),
        role: Role::Editor,
        actor: "e".into(),
    };
    let viewer = AuthContext {
        tenant_id: tenant("a"),
        role: Role::Viewer,
        actor: "v".into(),
    };
    store
        .register(&editor, entry(tenant("a"), "x", "dataset", "src", "o"))
        .unwrap();
    assert!(store.lookup(&viewer, &tenant("a"), "x").is_ok());
}

#[test]
fn system_role_cannot_read_tenant_data() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let editor = AuthContext {
        tenant_id: tenant("a"),
        role: Role::Editor,
        actor: "e".into(),
    };
    store
        .register(&editor, entry(tenant("a"), "x", "dataset", "src", "o"))
        .unwrap();

    let sys = AuthContext {
        tenant_id: tenant("__system__"),
        role: Role::System,
        actor: "root".into(),
    };
    assert!(matches!(
        store.lookup(&sys, &tenant("a"), "x"),
        Err(CatalogError::TenantMismatch(_))
    ));
}

#[test]
fn require_matrix() {
    let c = |r| AuthContext {
        tenant_id: tenant("a"),
        role: r,
        actor: "x".into(),
    };
    assert!(require(&c(Role::Viewer), Permission::Read).is_ok());
    assert!(require(&c(Role::Viewer), Permission::Write).is_err());
    assert!(require(&c(Role::Editor), Permission::Write).is_ok());
    assert!(require(&c(Role::Editor), Permission::ManageUsers).is_err());
    assert!(require(&c(Role::Admin), Permission::ManageUsers).is_ok());
    assert!(require(&c(Role::System), Permission::SystemAdmin).is_ok());
    assert!(require(&c(Role::System), Permission::Read).is_err());
}
