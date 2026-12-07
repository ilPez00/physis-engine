//! W8 cut: prove the loop end to end without a model or network.
//!
//! observe -> compile (receipt) -> remember -> reload -> replay receipt.
//! Every stage is addressable: receipt id resolves, seq is monotonic, and a
//! missing subject yields an empty chain rather than a fabricated row.

use physis_discover::DiscoverConfig;
use physis_kernel::Observation;
use physis_runtime::Runtime;
use physis_store::{append_observation, load_observations, StorePaths};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "physis-loop-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "//! loop fixture\npub fn tick() {}\n",
    )
    .unwrap();
    root
}

#[test]
fn observe_compile_receipt_remember_replay_is_monotonic() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let before = rt.snap.observations.last().map(|o| o.seq).unwrap_or(0);

    // compile + receipt
    let cc = rt.compile_context("loop fixture", 200, None);
    let receipt = rt
        .write_context_receipt(&cc)
        .expect("receipt must be written");
    assert!(receipt.seq > before, "receipt must advance the log");
    assert!(receipt.subject.starts_with("context:"));

    // remember (a later stage write)
    let paths = StorePaths::for_tree(&rt.tree);
    let note = append_observation(
        &paths,
        Observation::new("mcp", "note:test:success").with_body("loop stage remembered"),
    )
    .unwrap();
    assert!(note.seq > receipt.seq, "seq must be monotonic");

    // reload and replay the receipt from the log alone
    let rt2 = Runtime::load(&rt.tree).unwrap();
    let replay = rt2
        .snap
        .observations
        .iter()
        .find(|o| o.subject == receipt.subject)
        .expect("receipt resolves by id after reload");
    assert!(replay.body.contains("selected="));
    let (obs, truncated) = load_observations(&paths.observations());
    assert!(!truncated, "log must not have a torn tail");
    assert!(obs.len() >= 2);

    // an unknown subject is empty, not an error row
    assert!(!rt2
        .snap
        .observations
        .iter()
        .any(|o| o.subject == "context:does-not-exist"));
}
