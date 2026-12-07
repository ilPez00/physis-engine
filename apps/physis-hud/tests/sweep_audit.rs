//! HUD pane width sweep: render every tab at 60, 80 and 120 columns to find
//! panes that lose information (truncate mid-identifier, overdraw borders,
//! render nothing) at narrow terminal widths.
//!
//! String-level tests cannot see what the terminal clips. This test renders
//! with `TestBackend` and prints the full buffer so a human can read what the
//! eye would see.

use physis_hud::app::Hud;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn render_tab(hud: &Hud, tab: usize, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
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

#[test]
fn audit_every_pane_at_three_widths() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let hud = Hud::load(root, String::new()).expect("loads one world for the width sweep");
    for tab in 0..physis_hud::app::tab_count() {
        for w in [60u16, 80, 120] {
            println!("<<<TAB {tab} WIDTH {w}>>>");
            println!("{}", render_tab(&hud, tab, w, 24));
        }
    }
}
