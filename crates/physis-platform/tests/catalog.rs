use physis_platform::*;

fn tenant(id: &str) -> TenantId {
    TenantId::new(id)
}

fn ctx(t: &str, role: Role) -> AuthContext {
    AuthContext {
        tenant_id: tenant(t),
        role,
        actor: "test".into(),
    }
}

fn e(t: &str, id: &str, kind: &str) -> CatalogEntry {
    entry(tenant(t), id, kind, format!("src/{id}"), "owner")
}

#[test]
fn tenant_a_cannot_see_tenant_b() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("b"),
            name: "B".into(),
            created_at: 1,
        })
        .unwrap();

    let ca = ctx("a", Role::Editor);
    let cb = ctx("b", Role::Editor);

    store.register(&ca, e("a", "x", "dataset")).unwrap();
    assert!(store.lookup(&ca, &tenant("a"), "x").is_ok());
    // b cannot read a's tenant at all: tenant mismatch, not NotFound.
    assert!(matches!(
        store.lookup(&cb, &tenant("a"), "x"),
        Err(CatalogError::TenantMismatch(_))
    ));
    // b's own list is empty.
    assert!(store
        .list(&cb, &tenant("b"), &CatalogFilter::default())
        .unwrap()
        .is_empty());
}

#[test]
fn duplicate_registration_refused() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let ca = ctx("a", Role::Editor);
    store.register(&ca, e("a", "x", "dataset")).unwrap();
    assert!(matches!(
        store.register(&ca, e("a", "x", "dataset")),
        Err(CatalogError::Duplicate(_))
    ));
}

#[test]
fn list_filters_by_kind_tag_owner_prop() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let ca = ctx("a", Role::Editor);

    let mut one = e("a", "1", "dataset");
    one.tags.push("pii".into());
    one.props.insert("source".into(), "s3".into());
    one.owner = "alice".into();
    store.register(&ca, one).unwrap();
    store.register(&ca, e("a", "2", "pipeline")).unwrap();

    let by_kind = CatalogFilter {
        kind: Some("dataset".into()),
        ..Default::default()
    };
    assert_eq!(store.list(&ca, &tenant("a"), &by_kind).unwrap().len(), 1);

    let by_tag = CatalogFilter {
        tag: Some("pii".into()),
        ..Default::default()
    };
    assert_eq!(store.list(&ca, &tenant("a"), &by_tag).unwrap().len(), 1);

    let by_owner = CatalogFilter {
        owner: Some("alice".into()),
        ..Default::default()
    };
    assert_eq!(store.list(&ca, &tenant("a"), &by_owner).unwrap().len(), 1);

    let by_prop = CatalogFilter {
        prop: Some(("source".into(), "s3".into())),
        ..Default::default()
    };
    assert_eq!(store.list(&ca, &tenant("a"), &by_prop).unwrap().len(), 1);
}

#[test]
fn delete_then_lookup_is_not_found() {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("a"),
            name: "A".into(),
            created_at: 1,
        })
        .unwrap();
    let ca = ctx("a", Role::Editor);
    store.register(&ca, e("a", "x", "dataset")).unwrap();
    store.delete(&ca, &tenant("a"), "x").unwrap();
    assert!(matches!(
        store.lookup(&ca, &tenant("a"), "x"),
        Err(CatalogError::NotFound(_))
    ));
}
