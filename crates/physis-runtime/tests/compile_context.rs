//! Runtime integration: compile_context over a fixture tree (offline, no models).

use physis_discover::DiscoverConfig;
use physis_kernel::{ActorId, Delta, EntityId, Event, Fact, Mutation};
use physis_runtime::Runtime;
use physis_store::{append_event, load_observations, StorePaths};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("physis-compile-{}-{}", std::process::id(), id));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"fx\"\n").unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "//! context packer core\npub fn pack_budget() {}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/budget.rs"),
        "//! budget tokens\npub fn count_tokens() {}\n",
    )
    .unwrap();
    root
}

#[test]
fn compile_context_hard_budget_and_receipts() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let cc = rt.compile_context("budget tokens", 40, None);
    assert!(
        cc.stats.selected_tokens <= cc.stats.budget,
        "budget breached: {:?}",
        cc.stats
    );
    assert!(
        cc.candidates.iter().all(|c| c.reason.is_some()),
        "missing reasons"
    );
    assert!(!cc.stats.strategies.is_empty(), "no strategy ran");
}

/// Spine: repeated facts in the event log compress to a pattern candidate
/// under compile_context_with_patterns, with promotion gate applied.
#[test]
fn spine_patterns_leg_from_repeated_events() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let paths = StorePaths::for_tree(&rt.tree);
    // append 14 repeated cpu facts → one CertifiedPattern (support 3 threshold)
    for i in 0..14u64 {
        let ev = Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: ActorId("test:t".into()),
            cause: "observe".into(),
            delta: Delta {
                base_revision: None,
                mutations: vec![Mutation::FactAdded {
                    fact: Fact {
                        subject: EntityId("service:collibri".into()),
                        predicate: "cpu".into(),
                        object: format!("{}%", 10 + (i % 5)),
                        confidence: 0.9,
                        derived_from: vec![i],
                        method: None,
                    },
                }],
            },
            evidence: vec![],
            provenance: None,
        };
        let _ = append_event(&paths, ev).unwrap();
    }
    // reload so the runtime re-reads the event log
    let rt = Runtime::load(&rt.tree).unwrap();
    let cc = rt.compile_context_with_patterns("collibri", 200, None);
    assert!(
        cc.stats.strategies.contains(&"pattern"),
        "pattern strategy missing: {:?}",
        cc.stats.strategies
    );
    assert!(
        cc.candidates
            .iter()
            .any(|c| c.kind == "pattern" && c.selected),
        "no selected pattern candidate; candidates: {:?}",
        cc.candidates
            .iter()
            .map(|c| (&c.kind, c.selected))
            .collect::<Vec<_>>()
    );
}

/// Step 4 (compaction): a detected-but-weak pattern is forgotten by the
/// promotion gate and its decision is recorded as a `memory:{id}` observation
/// so decay is auditable + survives re-runs. Support 3 meets the detector, but
/// confidence 0.3 drives strength (0.6*0.8*0.3*0.9 ≈ 0.13) below the forget
/// threshold (0.1) boundary — it lands just under retain (0.4) → Forgotten.
#[test]
fn spine_weak_pattern_decays_into_memory_observation() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let paths = StorePaths::for_tree(&rt.tree);
    // 3 repeated facts, low confidence → detected as a pattern, then decayed.
    for i in 0..3u64 {
        let ev = Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: ActorId("test:t".into()),
            cause: "observe".into(),
            delta: Delta {
                base_revision: None,
                mutations: vec![Mutation::FactAdded {
                    fact: Fact {
                        subject: EntityId("service:collibri".into()),
                        predicate: "cpu".into(),
                        object: format!("{}%", 10 + (i % 5)),
                        confidence: 0.3,
                        derived_from: vec![i],
                        method: None,
                    },
                }],
            },
            evidence: vec![],
            provenance: None,
        };
        let _ = append_event(&paths, ev).unwrap();
    }
    let rt = Runtime::load(&rt.tree).unwrap();
    let _cc = rt.compile_context_with_patterns("collibri", 200, None);
    let (obs, _trunc) = load_observations(&paths.observations());
    let mem_obs: Vec<&physis_kernel::Observation> = obs
        .iter()
        .filter(|o| o.subject.starts_with("memory:"))
        .collect();
    assert!(
        !mem_obs.is_empty(),
        "forgotten/superseded patterns must record a memory:<id> observation; got: {:?}",
        obs.iter().map(|o| o.subject.as_str()).collect::<Vec<_>>()
    );
    assert!(
        mem_obs
            .iter()
            .all(|o| o.body.contains("decided:status=Forgotten")
                || o.body.contains("decided:status=Superseded")),
        "memory observation body must carry the decision; got: {:?}",
        mem_obs.iter().map(|o| o.body.as_str()).collect::<Vec<_>>()
    );
}
