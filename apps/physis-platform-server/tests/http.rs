use physis_platform::{CatalogStore, Role, Tenant, TenantId};
use physis_platform_server::{handle, Config};

fn setup() -> (Config, CatalogStore) {
    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: TenantId::new("t1"),
            name: "T1".into(),
            created_at: 1,
        })
        .unwrap();
    let cfg = Config {
        api_key: "secret".into(),
        tenant: "t1".into(),
        role: Role::Editor,
    };
    (cfg, store)
}

fn body(resp: &physis_platform_server::Response) -> serde_json::Value {
    serde_json::from_str(&resp.body).unwrap_or(serde_json::Value::Null)
}

#[test]
fn health_needs_no_key() {
    let (cfg, mut store) = setup();
    let r = handle(&cfg, &mut store, "GET", "/health", None, None);
    assert_eq!(r.status, 200);
}

#[test]
fn missing_key_is_401() {
    let (cfg, mut store) = setup();
    let r = handle(&cfg, &mut store, "GET", "/v1/t1/catalog", None, None);
    assert_eq!(r.status, 401);
}

#[test]
fn wrong_key_is_401() {
    let (cfg, mut store) = setup();
    let r = handle(
        &cfg,
        &mut store,
        "GET",
        "/v1/t1/catalog",
        None,
        Some("nope"),
    );
    assert_eq!(r.status, 401);
}

#[test]
fn catalog_crud_over_http() {
    let (cfg, mut store) = setup();
    let entry = serde_json::json!({
        "id": "ds1", "tenant_id": "t1", "kind": "dataset",
        "source_ref": "s3://b/ds1", "owner": "alice",
        "tags": ["pii"], "props": {}, "created_at": 0, "updated_at": 0
    });
    let r = handle(
        &cfg,
        &mut store,
        "POST",
        "/v1/t1/catalog",
        Some(&entry.to_string()),
        Some("secret"),
    );
    assert_eq!(r.status, 201, "{}", r.body);

    let r = handle(
        &cfg,
        &mut store,
        "GET",
        "/v1/t1/catalog/ds1",
        None,
        Some("secret"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(body(&r)["kind"], "dataset");

    let r = handle(
        &cfg,
        &mut store,
        "GET",
        "/v1/t1/catalog",
        None,
        Some("secret"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(body(&r).as_array().unwrap().len(), 1);

    let r = handle(
        &cfg,
        &mut store,
        "DELETE",
        "/v1/t1/catalog/ds1",
        None,
        Some("secret"),
    );
    assert_eq!(r.status, 200);

    let r = handle(
        &cfg,
        &mut store,
        "GET",
        "/v1/t1/catalog/ds1",
        None,
        Some("secret"),
    );
    assert_eq!(r.status, 404);
}

#[test]
fn key_scoped_to_other_tenant_is_403() {
    let (cfg, mut store) = setup();
    let r = handle(
        &cfg,
        &mut store,
        "GET",
        "/v1/t2/catalog",
        None,
        Some("secret"),
    );
    assert_eq!(r.status, 403);
}

#[test]
fn bad_body_is_400() {
    let (cfg, mut store) = setup();
    let r = handle(
        &cfg,
        &mut store,
        "POST",
        "/v1/t1/catalog",
        Some("{not json"),
        Some("secret"),
    );
    assert_eq!(r.status, 400);
}

#[test]
fn blank_configured_key_never_authenticates() {
    let (mut cfg, mut store) = setup();
    cfg.api_key.clear();
    assert_eq!(
        handle(&cfg, &mut store, "GET", "/v1/t1/catalog", None, Some("")).status,
        401
    );
}

#[test]
fn viewer_write_is_forbidden_not_bad_input() {
    let (mut cfg, mut store) = setup();
    cfg.role = Role::Viewer;
    let entry = physis_platform::entry(TenantId::new("t1"), "x", "dataset", "source", "test");
    let response = handle(
        &cfg,
        &mut store,
        "POST",
        "/v1/t1/catalog",
        Some(&serde_json::to_string(&entry).unwrap()),
        Some("secret"),
    );
    assert_eq!(response.status, 403, "{}", response.body);
}
