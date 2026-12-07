use std::io::Write;

use physis_platform::{AuthContext, Catalog, CatalogFilter, CatalogStore, Role, Tenant, TenantId};
use physis_platform_connectors::{by_source_id, raw_to_entry};

fn tenant(id: &str) -> TenantId {
    TenantId::new(id)
}

#[test]
fn jsonl_end_to_end_registers_assets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("assets.jsonl");
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(
        f,
        r#"{{"id":"ds1","kind":"dataset","owner":"alice","tags":["pii"]}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"id":"pl1","kind":"pipeline","source_ref":"s3://b/p","props":{{"engine":"spark"}}}}"#
    )
    .unwrap();

    let mut store = CatalogStore::in_memory();
    store
        .tenants_mut()
        .add(Tenant {
            id: tenant("t1"),
            name: "T1".into(),
            created_at: 1,
        })
        .unwrap();
    let ctx = AuthContext {
        tenant_id: tenant("t1"),
        role: Role::Editor,
        actor: "e".into(),
    };

    let connector = by_source_id("jsonl").unwrap();
    let raws = connector.discover(path.to_str().unwrap()).unwrap();
    assert_eq!(raws.len(), 2);
    for raw in raws {
        store
            .register(&ctx, raw_to_entry(&tenant("t1"), raw))
            .unwrap();
    }

    assert_eq!(
        store
            .list(&ctx, &tenant("t1"), &CatalogFilter::default())
            .unwrap()
            .len(),
        2
    );
    let ds = store.lookup(&ctx, &tenant("t1"), "ds1").unwrap();
    assert_eq!(ds.kind, "dataset");
    assert_eq!(ds.tags, vec!["pii".to_string()]);
    let pl = store.lookup(&ctx, &tenant("t1"), "pl1").unwrap();
    assert_eq!(pl.props.get("engine").map(String::as_str), Some("spark"));
}

#[test]
fn malformed_line_is_reported_with_line_number() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.jsonl");
    std::fs::write(&path, "{\"id\":\"ok\",\"kind\":\"k\"}\nnot json\n").unwrap();
    let connector = by_source_id("jsonl").unwrap();
    let err = connector.discover(path.to_str().unwrap()).unwrap_err();
    assert!(format!("{err}").contains("line 2"), "got: {err}");
}

#[test]
fn oversized_source_is_refused_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.jsonl");
    let mut body = String::new();
    for n in 0..=1000 {
        body.push_str(&format!("{{\"id\":\"a{n}\",\"kind\":\"dataset\"}}\n"));
    }
    std::fs::write(&path, &body).unwrap();
    let connector = by_source_id("jsonl").unwrap();
    let error = connector.discover(path.to_str().unwrap()).unwrap_err();
    assert!(error.to_string().contains("1,000 assets"), "{error}");
    assert!(error.to_string().contains("not truncated"), "{error}");

    let exact = dir.path().join("exact.jsonl");
    let lines: String = body.lines().take(1000).map(|l| format!("{l}\n")).collect();
    std::fs::write(&exact, lines).unwrap();
    assert_eq!(
        connector.discover(exact.to_str().unwrap()).unwrap().len(),
        1000
    );
}
