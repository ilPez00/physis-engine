use physis_runtime::Runtime;

#[test]
fn a_warm_process_reloads_ontology_even_if_logs_do_not_move() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("lib.rs"), "pub fn hello() {}\n").unwrap();
    let (first, _) = Runtime::observe(root.path(), &Default::default()).unwrap();
    let mut changed = first.ontology();
    changed.relations.get_mut("physis:defines").unwrap().from = "physis:document".into();
    std::fs::create_dir_all(root.path().join(".physis")).unwrap();
    // Deliberately retain the old supplied hash: the loader must not trust it.
    std::fs::write(
        root.path().join(".physis/ontology.json"),
        serde_json::to_vec(&changed).unwrap(),
    )
    .unwrap();
    let second = Runtime::load(root.path()).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&first.snap, &second.snap));
    assert!(second
        .snap
        .contradictions
        .iter()
        .any(|v| v.predicate == "defines"));
}
