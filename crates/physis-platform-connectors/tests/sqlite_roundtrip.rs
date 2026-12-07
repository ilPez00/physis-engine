#![cfg(feature = "sqlite")]

use physis_platform::{AuthContext, Catalog, CatalogError, CatalogStore, Role, Tenant, TenantId};
use physis_platform_connectors::{by_source_id, raw_to_entry, ConnectorError};
use rusqlite::Connection;

#[test]
fn sqlite_schema_round_trips_into_one_tenant_without_copying_rows_or_changing_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("business.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            r#"
        CREATE TABLE orders(id INTEGER PRIMARY KEY AUTOINCREMENT, customer TEXT);
        INSERT INTO orders(customer) VALUES ('fixture-private-row');
        CREATE TABLE "odd""name;--" (id INTEGER);
        CREATE TABLE sqlitex (id INTEGER);
        CREATE VIEW "recent orders" AS SELECT * FROM orders;
    "#,
        )
        .unwrap();
    drop(connection);
    let before = std::fs::read(&path).unwrap();
    let connector = by_source_id("sqlite").unwrap();
    let assets = connector.discover(path.to_str().unwrap()).unwrap();
    assert_eq!(assets.len(), 4); // Internal sqlite_sequence must not become an asset.
    assert_eq!(assets, connector.discover(path.to_str().unwrap()).unwrap());
    assert!(assets
        .iter()
        .all(|a| a.kind == "dataset" && a.owner.is_empty()));
    assert!(assets.iter().any(|a| a.props["name"] == "odd\"name;--"));
    assert!(assets.iter().any(|a| a.props["name"] == "sqlitex"));
    assert!(assets.iter().any(|a| a.props["sqlite_type"] == "view"));
    assert!(!format!("{assets:?}").contains("fixture-private-row"));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let mut catalog = CatalogStore::in_memory();
    for id in ["a", "b"] {
        catalog
            .tenants_mut()
            .add(Tenant {
                id: TenantId::new(id),
                name: id.into(),
                created_at: 1,
            })
            .unwrap();
    }
    let auth = AuthContext {
        tenant_id: TenantId::new("a"),
        role: Role::Editor,
        actor: "fixture".into(),
    };
    for asset in assets {
        let id = asset.id.clone();
        catalog
            .register(&auth, raw_to_entry(&auth.tenant_id, asset))
            .unwrap();
        assert_eq!(
            catalog.lookup(&auth, &auth.tenant_id, &id).unwrap().kind,
            "dataset"
        );
        assert!(matches!(
            catalog.lookup(&auth, &TenantId::new("b"), &id),
            Err(CatalogError::TenantMismatch(_))
        ));
    }
}

#[test]
fn missing_or_corrupt_sources_are_errors_not_empty_successes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.db");
    let connector = by_source_id("sqlite").unwrap();
    assert!(matches!(
        connector.discover(path.to_str().unwrap()),
        Err(ConnectorError::Io(_))
    ));
    assert!(
        !path.exists(),
        "discovery must not create a missing database"
    );
    std::fs::write(&path, "not a database").unwrap();
    assert!(matches!(
        connector.discover(path.to_str().unwrap()),
        Err(ConnectorError::Malformed(_))
    ));
}

#[test]
fn empty_schema_is_honestly_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty.db");
    drop(Connection::open(&path).unwrap());
    assert!(by_source_id("sqlite")
        .unwrap()
        .discover(path.to_str().unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn same_named_tables_in_different_databases_have_distinct_ids() {
    let dir = tempfile::tempdir().unwrap();
    let connector = by_source_id("sqlite").unwrap();
    let mut ids = Vec::new();
    for name in ["one.db", "two.db"] {
        let path = dir.path().join(name);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE orders(id INTEGER)")
            .unwrap();
        drop(connection);
        ids.push(
            connector.discover(path.to_str().unwrap()).unwrap()[0]
                .id
                .clone(),
        );
    }
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn oversized_catalog_is_refused_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.db");
    let connection = Connection::open(&path).unwrap();
    let mut sql = String::from("BEGIN;");
    for n in 0..1001 {
        sql.push_str(&format!("CREATE TABLE t{n}(id INTEGER);"));
    }
    sql.push_str("COMMIT;");
    connection.execute_batch(&sql).unwrap();
    drop(connection);
    assert!(matches!(
        by_source_id("sqlite")
            .unwrap()
            .discover(path.to_str().unwrap()),
        Err(ConnectorError::Malformed(_))
    ));
}

#[cfg(unix)]
#[test]
fn leaf_symlinks_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.db");
    let alias = dir.path().join("alias.db");
    drop(Connection::open(&source).unwrap());
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    assert!(matches!(
        by_source_id("sqlite")
            .unwrap()
            .discover(alias.to_str().unwrap()),
        Err(ConnectorError::Malformed(_))
    ));
}

#[test]
fn wal_sources_are_refused_without_creating_or_changing_sidecars() {
    fn source_files(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_str().unwrap().to_string(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wal.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE orders(id INTEGER)")
        .unwrap();
    drop(connection);
    let before = source_files(dir.path());
    let result = by_source_id("sqlite")
        .unwrap()
        .discover(path.to_str().unwrap());
    let after = source_files(dir.path());
    assert!(
        after == before,
        "discovery changed WAL source files: before {:?}, after {:?}",
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    assert!(
        matches!(result, Err(ConnectorError::Unsupported(_))),
        "{result:?}"
    );
}
