//! Bootstrap (Law 5): Physis observes itself and answers structural
//! questions about its own tree. Workload zero.

use physis_discover::{discover_tree, DiscoverConfig};
use physis_runtime::Runtime;

fn workspace_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap()
}

fn self_scan_config() -> DiscoverConfig {
    // This checkout exceeds the 4000-file quick-scan default; self-proof must be complete.
    DiscoverConfig {
        max_files: 10_000,
        ..Default::default()
    }
}

/// Redirect the store outside the observed tree before self-observing.
///
/// Self-observation writes observations/events. Writing them into the source
/// checkout makes the suite fail on a read-only tree (CI checkout, container
/// mount, foreign owner) for no semantic reason — the law under test is "Physis
/// can observe itself", not "the checkout is writable". The store location is
/// process-global by design (`StorePaths` reads it per call), and both tests
/// that observe share the one temp dir.
fn hermetic_store() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-bootstrap-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp store dir creatable");
    let root = workspace_root();
    assert!(
        !dir.starts_with(&root),
        "the store must live outside the observed tree: {} vs {}",
        dir.display(),
        root.display()
    );
    std::env::set_var(physis_store::STORE_DIR_ENV, &dir);
    dir
}

#[test]
fn scanner_can_scan_physis_itself() {
    let root = workspace_root();
    let found = discover_tree(&root, &self_scan_config());
    assert!(
        !found.truncated,
        "self-scan hit its {}-file budget; increase the explicit self-test budget",
        self_scan_config().max_files
    );
    assert!(found.files > 10, "self-scan found almost nothing");
    assert!(found.rust_files > 5);
    let pkgs: Vec<_> = found
        .observations
        .iter()
        .filter_map(|o| o.subject.strip_prefix("package:"))
        .collect();
    assert!(
        pkgs.iter().any(|p| p.contains("physis-kernel")),
        "pkgs: {pkgs:?}"
    );
}

#[test]
fn query_can_answer_dependency_question_about_itself() {
    hermetic_store();
    let root = workspace_root();
    let (rt, _) = Runtime::observe(&root, &self_scan_config()).unwrap();
    let deps = rt.answer("what depends on serde?", 20);
    assert!(!deps.is_empty(), "self-query returned nothing");
    let used = rt.answer("where is Observation used?", 20);
    assert!(!used.is_empty(), "self used-by returned nothing");
    let arch = rt.architecture();
    assert!(arch.packages.iter().any(|p| p.contains("physis-query")));
    assert!(arch.tests > 0, "self-scan should see its own tests");
}

#[test]
fn self_context_is_bounded() {
    hermetic_store();
    let root = workspace_root();
    let rt = Runtime::load(&root).unwrap_or_else(|_| {
        let (rt, _) = Runtime::observe(&root, &self_scan_config()).unwrap();
        rt
    });
    let p = rt.context("crates/physis-query/src/lib.rs", 800);
    assert!(p.tokens <= 1000, "self context overflowed: {}", p.tokens);
}
