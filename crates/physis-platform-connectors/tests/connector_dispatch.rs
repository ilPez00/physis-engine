use physis_platform_connectors::by_source_id;

#[test]
fn known_sources_resolve() {
    for id in ["jsonl", "sqlite", "rest"] {
        let c = by_source_id(id).unwrap_or_else(|| panic!("{id} should resolve"));
        assert_eq!(c.source_id(), id);
    }
}

#[test]
fn unknown_source_refused() {
    assert!(by_source_id("salesforce").is_none());
}

#[test]
fn stubs_refuse_honestly() {
    assert!(by_source_id("sqlite").unwrap().discover("x.db").is_err());
    assert!(by_source_id("rest").unwrap().discover("https://x").is_err());
}

#[cfg(not(feature = "sqlite"))]
#[test]
fn sqlite_is_explicitly_unsupported_without_the_feature() {
    assert!(matches!(
        by_source_id("sqlite").unwrap().discover("missing.db"),
        Err(physis_platform_connectors::ConnectorError::Unsupported(_))
    ));
}
