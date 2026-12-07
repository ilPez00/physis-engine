//! Coordinator-owned oracle: interpretation must not fabricate persistence.
use physis_runtime::Runtime;

#[test]
fn note_intent_proposes_without_claiming_or_performing_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::load(dir.path()).unwrap();
    for intent in [
        "write a note about k3s",
        "note about k3s",
        "remind me about k3s",
    ] {
        let report = runtime.ask(intent, 20);
        assert!(
            report.answer.contains("notebook:note-proposed"),
            "query must report a proposal, got {}",
            report.answer
        );
        assert!(!report.answer.contains("note-added"));
        assert!(
            !dir.path()
                .join(".physis-next/notebooks/default.json")
                .exists(),
            "query/inspection must not mutate notebook"
        );
    }
}
