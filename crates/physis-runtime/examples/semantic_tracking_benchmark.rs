//! Compare validated persistent source tracking with ephemeral inspection.
//! Run: cargo run -p physis-runtime --example semantic_tracking_benchmark
use physis_discover::DiscoverConfig;
use physis_kernel::RelationType;
use physis_runtime::{semantic, semantic_tracking, Runtime};
use std::time::Instant;

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn main() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='semantic_bench'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let mut source = String::new();
    for i in 0..128 {
        if i == 127 {
            source.push_str(&format!("pub fn f{i}() {{}}\n"));
        } else {
            source.push_str(&format!("pub fn f{i}() {{ f{}(); }}\n", i + 1));
        }
    }
    std::fs::write(root.path().join("src/lib.rs"), source).unwrap();
    let (mut rt, _) = Runtime::observe(root.path(), &DiscoverConfig::default()).unwrap();
    let focus = "symbol:src/lib.rs::f0";
    let first = semantic_tracking::track(&rt, focus, RelationType::Calls).unwrap();
    assert!(!first.report.derived.is_empty());
    let mut ephemeral = Vec::new();
    let mut tracked = Vec::new();
    for _ in 0..11 {
        rt = Runtime::load(root.path()).unwrap();
        let now = Instant::now();
        let baseline = semantic::inspect(&rt.snap, focus, RelationType::Calls).unwrap();
        ephemeral.push(now.elapsed().as_micros());
        let now = Instant::now();
        let result = semantic_tracking::track(&rt, focus, RelationType::Calls).unwrap();
        tracked.push(now.elapsed().as_micros());
        assert!(result.reused);
        let expected = baseline
            .derived
            .iter()
            .map(|f| &f.assertion.object)
            .collect::<Vec<_>>();
        let actual = result
            .report
            .derived
            .iter()
            .map(|f| &f.assertion.object)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
    let log_bytes = std::fs::metadata(rt.paths.observations()).unwrap().len();
    println!("fixture_nodes=128 source_depth_limit={} samples=11 ephemeral_median_us={} tracked_median_us={} observation_log_bytes={} reuse_verified=true", semantic::MAX_DEPTH, median(&mut ephemeral), median(&mut tracked), log_bytes);
}
