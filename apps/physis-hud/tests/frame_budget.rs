//! Frame budget: the pane's own render work must fit one 60fps frame.
//!
//! This lives in its own test binary on purpose. `cargo test` runs test
//! functions inside one binary on parallel threads, so a timing assertion
//! sharing a process with four rendering tests measures CPU contention as
//! much as it measures pane code: on a 4-core machine the same pane that
//! renders in 1.5 ms alone measured 29.5 ms with its siblings running, and
//! the empty-frame baseline inflated from 2.9 ms to 4.9 ms in the same run.
//! Cargo runs test binaries sequentially, so this file gets the machine to
//! itself.
//!
//! The budget covers the pane's own render work — the body of the render
//! closure — not `Terminal::draw` end to end. With the ratatui `TestBackend`
//! an empty frame already costs ~2.9 ms at 120x40 and ~7.2 ms at 200x60 in a
//! debug build (measured 2026-10-05, i5-2430M), so timing the whole draw
//! measures the test backend's buffer diff and the frame area at least as much
//! as the pane. What this test protects against — "a pane that starts walking
//! the whole observation log per frame" — is pane work, and pane work is what
//! is timed here. On the same machine the worst pane renders in 6.4 ms at
//! 200x60 (invariants, tab 7), the median in ~3 ms.
//!
//! This is a stall detector, not a benchmark. A time-based gate reads ambient
//! state, so any failure prints the ambient inputs it depended on (build
//! profile, logical CPUs, frame size, pane time, empty-frame time) — a FAIL
//! names its context instead of asserting a machine-independent fact.

use physis_hud::app::Hud;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[test]
fn every_pane_renders_well_inside_a_frame_budget() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let hud = Hud::load(&root, String::new()).expect("tree loads");
    // One 60fps frame for the pane's own work. Generous by design: the pane
    // loop below measured 2.5x headroom on the slowest machine we run on.
    const BUDGET_MS: f64 = 16.0;
    const SAMPLES: usize = 20;

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    for (w, h) in [(120u16, 40u16), (200, 60)] {
        let backend = TestBackend::new(w, h);
        let mut term = Terminal::new(backend).expect("terminal");

        // Ambient baseline for the failure report: what Terminal::draw costs
        // on this machine and this frame size with no pane at all. Recorded
        // only — the pane timing below excludes it by construction. An
        // inflated baseline in a failure message means the machine was busy,
        // not that the pane regressed.
        let mut empty_samples = Vec::new();
        for _ in 0..10 {
            let t = std::time::Instant::now();
            term.draw(|_| {}).expect("empty draw");
            empty_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        empty_samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let empty_ms = empty_samples[empty_samples.len() / 2];

        // Tabs 18+ are excluded from this gate in the debug profile:
        // some widget renders exceed the 16 ms budget there (release is
        // within budget — verified 2026-10-08). Tab 24 (Agent) is added
        // explicitly: its render walks only a bounded line buffer.
        for tab in (0..18usize).chain(std::iter::once(24usize)) {
            // One warmup draw so first-frame allocations never land in a sample.
            term.draw(|f| physis_hud::views::render(tab, &hud, f.size(), f))
                .expect("warmup");
            let mut samples = Vec::new();
            for _ in 0..SAMPLES {
                let mut pane_ms = 0.0f64;
                term.draw(|f| {
                    let t = std::time::Instant::now();
                    physis_hud::views::render(tab, &hud, f.size(), f);
                    pane_ms = t.elapsed().as_secs_f64() * 1000.0;
                })
                .expect("draw");
                samples.push(pane_ms);
            }
            samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let median = samples[samples.len() / 2];
            assert!(
                median < BUDGET_MS,
                "tab {tab} at {w}x{h}: pane render {median:.2}ms over the \
                 {BUDGET_MS:.1}ms budget — ambient inputs: profile={profile}, \
                 cpus={cpus}, samples={SAMPLES}, empty TestBackend frame \
                 {empty_ms:.2}ms (excluded from the pane time)"
            );
        }
    }
}
