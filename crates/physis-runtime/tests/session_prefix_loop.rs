//! Real multi-turn loop: the *compiled* packet, not synthetic lines, must
//! append to a session prefix that every later turn extends byte for byte.

use physis_discover::DiscoverConfig;
use physis_runtime::Runtime;
use std::path::PathBuf;

fn fixture() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("physis-session-{}-{}", std::process::id(), id));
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
    std::fs::write(
        root.join("src/session.rs"),
        "//! session prefix\npub fn append_turn() {}\n",
    )
    .unwrap();
    root
}

#[test]
fn session_prompts_extend_and_reuse_real_packets() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let queries = [
        "budget tokens",
        "packer core",
        "count tokens function",
        "context packer",
        "session prefix append",
    ];
    let mut prev_prompt = String::new();
    let mut ratios: Vec<f32> = Vec::new();
    let mut total_bytes = 0usize;
    let mut unique_bytes = 0usize;
    for (i, q) in queries.iter().enumerate() {
        let cc = rt.compile_context(q, 200, None);
        let adv = rt
            .advance_session_prefix("loop", &cc, &format!("t{i}"), q)
            .unwrap();
        if i == 0 {
            assert!(adv.first_turn, "the first advance starts the lineage");
        } else {
            assert!(
                adv.prompt.starts_with(&prev_prompt),
                "turn {i} must be a byte-prefix extension of turn {}\nprev: {:?}\nnow:  {:?}",
                i - 1,
                prev_prompt,
                adv.prompt
            );
            assert!(
                adv.reuse_ratio > 0.5,
                "turn {i} should repeat most of the previous prompt; ratio={}",
                adv.reuse_ratio
            );
        }
        ratios.push(adv.reuse_ratio);
        total_bytes += adv.prompt_bytes;
        unique_bytes += adv.prompt_bytes - adv.shared_bytes_with_previous;
        prev_prompt = adv.prompt.clone();
    }
    // Cumulative reuse: what fraction of every byte sent was already sent in
    // the previous turn. This is the share a prefix cache can reuse, measured
    // over the whole loop — not the provider's own hit count.
    let cumulative = 1.0 - unique_bytes as f32 / total_bytes as f32;
    assert!(
        cumulative >= 0.65,
        "cumulative reuse over the loop must exceed 65%; got {cumulative} (ratios={ratios:?})"
    );

    // The same packet in the same world adds no new prefix bytes.
    let cc = rt.compile_context("budget tokens", 200, None);
    let repeat = rt
        .advance_session_prefix("loop", &cc, "t9", "budget tokens")
        .unwrap();
    assert_eq!(
        repeat.lines_added, 0,
        "a repeat packet must add no new prefix bytes"
    );

    // The ledger is the report's source: every advance of this session must
    // have left exactly one parseable row, and no row may claim a turn the
    // session did not take.
    let (rows, skipped) = physis_runtime::read_ledger(&rt.paths.root);
    let mine: Vec<_> = rows.iter().filter(|r| r.session == "loop").collect();
    assert_eq!(skipped, 0, "this run wrote only clean ledger lines");
    assert_eq!(
        mine.len(),
        6,
        "five loop turns plus the repeat-query advance = six ledger rows"
    );
    assert!(
        mine.iter().all(|r| r.kind == "chat" && r.prompt_bytes > 0),
        "rows must carry the kind and the measured prompt size"
    );

    // A different session is a different lineage over the same world.
    let other = rt
        .advance_session_prefix("other", &cc, "t0", "budget tokens")
        .unwrap();
    assert!(other.first_turn);
    assert_ne!(repeat.generation, other.generation);
}

#[test]
fn a_moved_world_is_reported_and_the_prefix_still_extends() {
    let root = fixture();
    let (rt, _disc) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let cc = rt.compile_context("budget tokens", 200, None);
    let before = rt.advance_session_prefix("s", &cc, "t0", "q").unwrap();
    assert!(!before.world_changed, "the first turn has no predecessor");

    std::fs::write(root.join("src/new.rs"), "pub fn new_thing() {}\n").unwrap();
    let (rt2, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
    let cc2 = rt2.compile_context("budget tokens", 200, None);
    let after = rt2.advance_session_prefix("s", &cc2, "t1", "q").unwrap();

    assert_ne!(
        before.world, after.world,
        "a re-observe that appends observations must move the world position"
    );
    assert!(
        after.world_changed,
        "the move must be reported on the session, not silently absorbed"
    );
    // Reuse stays legitimate: an append-only prefix is never stale, and the
    // marker line records which world position each stretch was built on.
    assert!(
        after.prompt.starts_with(&before.prompt),
        "the prefix still extends after a world move"
    );
}
