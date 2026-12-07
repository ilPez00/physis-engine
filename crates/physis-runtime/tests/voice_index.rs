use physis_runtime::Runtime;

#[test]
fn transcript_is_searchable_and_category_edits_keep_original() {
    let dir = tempfile::tempdir().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let id = rt.record_voice_transcript("deadlift technique").unwrap();
    rt.set_voice_category(id, "training", "human").unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let entry = rt.snap.entities.get(&format!("voice:{id}")).unwrap();
    assert!(entry.label.contains("deadlift technique"));
    assert!(entry.label.contains("training"));
    assert!(entry.label.contains("T"));
    assert!(physis_query::QueryEngine::new(&rt.snap)
        .search("deadlift", 10)
        .contains(&format!("voice:{id}")));
    rt.set_voice_category(id, "mechanics", "human").unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    let entry = rt.snap.entities.get(&format!("voice:{id}")).unwrap();
    assert!(entry.label.contains("deadlift technique"));
    assert!(entry.label.contains("mechanics"));
    assert!(!entry.label.contains("training"));
}

#[test]
fn category_requires_a_recorded_voice_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let rt = Runtime::load(dir.path()).unwrap();
    assert!(rt.set_voice_category(42, "training", "model").is_err());
    assert!(rt.record_voice_transcript("").is_err());
}
