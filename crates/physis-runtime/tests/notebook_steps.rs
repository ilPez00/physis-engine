//! S15 acceptance: notebook steps run through the shipped textbox grammar and
//! each run appends one receipt observation. Offline, no models.

use physis_discover::DiscoverConfig;
use physis_runtime::Runtime;
use std::path::PathBuf;

fn fixture() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("physis-steps-{}-{}", std::process::id(), id));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"fx\"\n").unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "//! step fixture\npub fn queue_depth() -> usize { 0 }\n",
    )
    .unwrap();
    root
}

/// The GUI's verdict rule, restated here so the acceptance does not depend on
/// the app crate: PASS means evidence or a selection, never an abstain.
fn verdict(evidence: bool, selected: bool) -> &'static str {
    if evidence || selected {
        "PASS"
    } else {
        "FAIL"
    }
}

#[test]
fn two_steps_produce_two_traces_and_two_receipts() {
    let root = fixture();
    let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let before = rt.snap.observations.len();

    let programs = [
        "state of file:src/lib.rs",
        "what depends on file:src/lib.rs",
    ];
    for (i, program) in programs.iter().enumerate() {
        let trace = rt.run_textbox_program(program, 400);
        // One trace per step: the run always reports something (a selection,
        // evidence, or an explicit execution string).
        assert!(
            !trace.execution.is_empty(),
            "step {} produced no execution trace",
            i + 1
        );
        let v = verdict(
            !trace.evidence.is_empty(),
            trace.execution.starts_with("selected:"),
        );
        rt.append_receipt(
            "notebook",
            format!("step {}/{}|{v}|{program}", i + 1, programs.len()),
        )
        .expect("receipt appends");
    }

    // The receipts are observations: a fresh observe sees exactly two more.
    let (rt2, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let added = rt2.snap.observations.len().saturating_sub(before);
    assert_eq!(added, 2, "expected two receipt observations, saw {added}");
    let receipts: Vec<&str> = rt2
        .snap
        .observations
        .iter()
        .filter(|o| o.source.0 == "notebook")
        .map(|o| o.subject.as_str())
        .collect();
    assert_eq!(receipts.len(), 2, "two notebook receipts: {receipts:?}");
    assert!(
        receipts.iter().any(|r| r.contains("step 1/2")),
        "{receipts:?}"
    );
    assert!(
        receipts.iter().any(|r| r.contains("step 2/2")),
        "{receipts:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
