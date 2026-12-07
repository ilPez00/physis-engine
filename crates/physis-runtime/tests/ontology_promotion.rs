use physis_runtime::Runtime;

#[test]
fn ontology_promotion_and_rollback_use_recorded_act_operations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".physis")).unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let original = rt.ontology();
    let draft = physis_ontology::Ontology::new("custom")
        .entity("type:widget", "Widget", ["id"], "entity")
        .finalize();
    let receipt = rt.promote_ontology(&draft, &original.hash).unwrap();
    assert_ne!(receipt.action_id, "");
    assert_eq!(rt.ontology().hash, draft.hash);
    let undo = rt.rollback_ontology(&receipt.action_id).unwrap();
    assert_eq!(undo.undo_of.as_deref(), Some(receipt.action_id.as_str()));
    assert_eq!(rt.ontology().hash, original.hash);
}

#[test]
fn stale_or_invalid_ontology_cannot_replace_live_data() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".physis")).unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let original = rt.ontology();
    let invalid = physis_ontology::Ontology::new("invalid")
        .relation("rel:bad", "Bad", "missing", "missing", "n")
        .finalize();
    assert!(rt.promote_ontology(&invalid, &original.hash).is_err());
    assert!(!dir.path().join(".physis/ontology.json").exists());
    let valid = physis_ontology::Ontology::new("custom").finalize();
    assert!(rt.promote_ontology(&valid, "stale-hash").is_err());
    assert!(!dir.path().join(".physis/ontology.json").exists());
}

#[test]
fn rollback_refuses_intervening_edits_and_non_ontology_actions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".physis")).unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let draft = physis_ontology::Ontology::new("custom").finalize();
    let receipt = rt.promote_ontology(&draft, &rt.ontology().hash).unwrap();
    std::fs::write(
        dir.path().join(".physis/ontology.json"),
        "changed by another process",
    )
    .unwrap();
    assert!(rt.rollback_ontology(&receipt.action_id).is_err());
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".physis/ontology.json")).unwrap(),
        "changed by another process"
    );
    assert!(
        rt.promote_ontology(&draft, &draft.hash).is_err(),
        "malformed current schema must not be silently replaced"
    );
}
