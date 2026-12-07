//! Width sweep: the panes a customer actually reads, at the terminal widths
//! customers actually have.
//!
//! The goal cell carries a target and a scope (NAT-01). A target is a path or a
//! canonical id, so it is the longest thing in the pane by construction. This
//! asserts the target is *readable* at 60, 80 and 120 columns — not merely
//! present in the cell object — because a wrap that overflows a narrow terminal
//! loses the answer the goal exists to carry.
//!
//! The notebook is written through the store rather than injected, so this
//! exercises the same load path the HUD uses at startup.

use physis_hud::app::Hud;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn render_tab(hud: &Hud, tab: usize, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut term = Terminal::new(backend).expect("terminal");
    term.draw(|f| physis_hud::views::render(tab, hud, f.size(), f))
        .expect("draw");
    let buf = term.backend().buffer();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf.get(x, y).symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Longer than a 60-column pane, so it must wrap to stay readable.
const TARGET: &str = "file:crates/physis-task/src/lib.rs::record_outcome::revision_linked_verdict";

fn fixture(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-hud-widths-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default()).unwrap();

    // A goal with a long target and a scope: the shape that overflows.
    let mut nb = physis_notebook::Notebook::load(&dir, "default");
    nb.cells = vec![physis_notebook::Cell::Goal {
        text: "make the parser honest about end-of-file handling in the lexer".into(),
        target: Some(TARGET.to_string()),
        scope: Some("record_outcome".into()),
    }];
    nb.save(&dir).expect("notebook saves");
    dir
}

/// Whitespace-free comparison, ignoring the pane's frame. The pane may hard-wrap
/// a long token across lines and its border sits between the segments, so where
/// it breaks is not the claim — that all of it is there is.
fn squash(s: &str) -> String {
    const FRAME: [char; 16] = [
        '\u{2502}', '\u{2500}', '\u{250c}', '\u{2510}', '\u{2514}', '\u{2518}', '\u{251c}',
        '\u{2524}', '\u{252c}', '\u{2534}', '\u{2591}', '\u{2592}', '\u{2593}', '\u{2588}',
        '\u{25cf}', '\u{203a}',
    ];
    s.chars()
        .filter(|c| !c.is_whitespace() && !FRAME.contains(c))
        .collect()
}

#[test]
fn the_goal_target_is_readable_at_every_width_a_customer_has() {
    let root = fixture("goal");
    let hud = Hud::load(&root, String::new()).expect("tree loads");
    for width in [60u16, 80, 120] {
        let text = render_tab(&hud, 15, width, 24);
        let flat = squash(&text);
        assert!(
            flat.contains(&squash(TARGET)),
            "the goal's target must be readable at {width} columns, not truncated away:\n{text}"
        );
        assert!(
            flat.contains("record_outcome"),
            "the scope must be readable at {width} columns:\n{text}"
        );
        assert!(
            text.contains("parser honest"),
            "the goal itself must be readable at {width} columns:\n{text}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_pane_survives_a_narrow_terminal_without_panicking() {
    let root = fixture("narrow");
    let hud = Hud::load(&root, String::new()).expect("tree loads");
    // 4 columns is absurd; the point is that no pane panics on a geometry it
    // cannot lay out. Each tab is a different renderer.
    for tab in 0..18usize {
        for (w, h) in [(4u16, 3u16), (20, 5), (60, 24), (200, 60)] {
            let _ = render_tab(&hud, tab, w, h);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Panes whose rows carry an id, a path or an env var lose the end of it at 60
/// columns unless they wrap or drop columns. Found by rendering all eighteen
/// panes at three widths and looking for rows that run into the right border.
#[test]
fn the_three_widest_rows_are_fully_readable_at_narrow_widths() {
    // The invariants pane lists this repository's own invariant files, so it needs
    // the real root; a temp fixture has none and the pane is legitimately empty.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let hud = Hud::load(&root, String::new()).expect("tree loads");
    for (tab, name, needle) in [
        (7usize, "invariants", "tests/invariants/"),
        (11, "tools", "args:"),
        (14, "settings", "PHYSIS_CFG_QUERY_LIMIT"),
    ] {
        for width in [60u16, 80] {
            let text = render_tab(&hud, tab, width, 40);
            let flat = squash(&text);
            assert!(
                flat.contains(&squash(needle)),
                "{name}@{width}: `{needle}` must be complete, not cut by the border:\n{text}"
            );
        }
    }
}

/// The invariant, stated once: at a width a customer plausibly has, no pane may
/// run content into its own right border, because that means the tail of the
/// field was cut rather than wrapped.
///
/// Four panes were fixed this way one at a time (notebook, invariants, tools,
/// settings). This asks the question of all eighteen at once, and reports every
/// offender in one failure so the list cannot be worked through one bug per run.
#[test]
fn no_pane_runs_content_into_its_right_border() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    const NAMES: [&str; 18] = [
        "overview",
        "search",
        "context",
        "diff",
        "tasks",
        "history",
        "architecture",
        "invariants",
        "relations",
        "live",
        "ontologies",
        "tools",
        "help",
        "modules",
        "settings",
        "notebook",
        "scale",
        "editor",
    ];
    let mut offenders: Vec<String> = Vec::new();
    let hud = Hud::load(&root, String::new()).expect("tree loads");
    for (tab, name) in NAMES.iter().enumerate() {
        for width in [60u16, 80] {
            let text = render_tab(&hud, tab, width, 40);
            for row in text.lines() {
                // A row that ends at the border with no gap before it: the border
                // is the last column and the cell before it is content.
                let trimmed = row.trim_end();
                if trimmed.ends_with('│') && trimmed.len() >= 2 {
                    let body = trimmed.trim_end_matches('│');
                    if body.ends_with(|c: char| !c.is_whitespace() && c != '│') {
                        offenders.push(format!(
                            "{name}@{width}: {:?}",
                            body.chars()
                                .rev()
                                .take(24)
                                .collect::<String>()
                                .chars()
                                .rev()
                                .collect::<String>()
                        ));
                    }
                }
            }
        }
    }
    let unique: Vec<String> = {
        let mut seen = std::collections::BTreeSet::new();
        offenders
            .into_iter()
            .filter(|o| seen.insert(o.split('@').next().unwrap_or("").to_string()))
            .collect()
    };
    assert!(
        unique.is_empty(),
        "{} pane(s) still cut content at the border:\n{}",
        unique.len(),
        unique.join("\n")
    );
}
