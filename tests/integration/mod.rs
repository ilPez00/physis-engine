//! Integration: observe a fixture tree → query structure → bounded packet.
//!
//! Sub-modules exercise vertical slices end-to-end.

use physis_discover::{discover_tree, DiscoverConfig};
use physis_query::build_snapshot;
use physis_runtime::Runtime;
use std::io::Write;

mod act_loop;
mod biography;
mod blob_readback;
mod crossdomain_causal;
mod crystallization;
mod decide;
mod demo_relate_entry;
mod dig;
mod export_relate;
mod interpretation;
mod nn_search;
mod python_import_resolution;
mod relate_query;
mod relate_store_override;
#[cfg(feature = "owl")]
mod temporal_entailment;
mod ts_edges;

fn fixture(name: &str) -> std::path::PathBuf {
    let root =
        std::env::temp_dir().join(format!("physis-next-fixture-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/a\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("crates/a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n",
    )
    .unwrap();
    let mut rs = std::fs::File::create(root.join("crates/a/src/lib.rs")).unwrap();
    writeln!(rs, "pub struct Observation {{ pub seq: u64 }}").unwrap();
    writeln!(rs, "pub fn watch() {{}}").unwrap();
    writeln!(rs, "#[test]").unwrap();
    writeln!(rs, "fn it_works() {{}}").unwrap();
    root
}

#[test]
fn scanner_can_scan_a_tree() {
    let root = fixture("scan");
    let found = discover_tree(&root, &DiscoverConfig::default());
    assert!(found.files >= 3);
    assert!(found.rust_files >= 1);
    assert!(found.observations.iter().any(|o| o.subject == "package:a"));
    assert!(found
        .observations
        .iter()
        .any(|o| o.subject == "dep:a->serde"));
    assert!(found
        .observations
        .iter()
        .any(|o| o.subject.contains("struct Observation")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn query_answers_dependency_questions() {
    let root = fixture("query");
    let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let deps = rt.engine().depends_on("serde");
    assert!(
        deps.iter().any(|d| d.contains("package:a")),
        "got: {deps:?}"
    );
    let used = rt.engine().used_by("crates/a/src/lib.rs");
    assert!(!used.is_empty(), "symbols defined by lib.rs should show");
    let tests = rt.engine().related_tests("lib.rs");
    assert!(
        tests
            .iter()
            .any(|t| t.contains("it_works") || t.contains("test")),
        "got: {tests:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn context_packet_is_bounded_and_structured() {
    let root = fixture("context");
    let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let p = rt.context("Observation", 300);
    assert_eq!(p.object, "Observation");
    assert!(
        p.tokens <= 300 + 200,
        "tokens {} over budget {}",
        p.tokens,
        p.budget
    );
    assert!(!p.relevant_files.is_empty() || !p.defined_in.is_empty());
    let snap = build_snapshot(&rt.snap.observations, None, rt.snap.root.clone());
    assert!(!snap.entities.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
