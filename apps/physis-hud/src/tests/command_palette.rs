//! Ctrl-K command palette: grouping, fuzzy filtering, frecency, refusals.

use super::hermetic::{cleanup, test_hud};
use crate::app::Hud;
use crate::command_palette::{entries, rank, Frecency};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn ctrl_k() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn plain(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn open() -> Hud {
    let mut hud = test_hud();
    assert!(crate::event::handle_key(&mut hud, ctrl_k()));
    assert!(hud.cmd_palette);
    hud
}

fn select_id(hud: &mut Hud, id: &str) {
    let all = entries();
    let ranked = rank(&all, &hud.cmd_palette_query, &hud.cmd_frecency);
    let at = ranked
        .iter()
        .position(|&idx| all[idx].id == id)
        .unwrap_or_else(|| panic!("{id} should be in the ranked palette"));
    hud.cmd_palette_sel = at;
}

#[test]
fn ctrl_k_opens_and_esc_closes_without_typing_into_the_magic_box() {
    let mut hud = open();
    assert!(!hud.input_active, "the palette is not the textbox");
    assert!(crate::event::handle_key(&mut hud, plain(KeyCode::Esc)));
    assert!(!hud.cmd_palette);
    assert!(hud
        .magic_status
        .as_deref()
        .is_some_and(|s| s.contains("closed")));
    cleanup(&hud);
}

#[test]
fn typing_narrows_the_palette_and_uppercases_hits() {
    let mut hud = open();
    for c in "gk".chars() {
        assert!(crate::event::handle_key(&mut hud, key(c)));
    }
    assert_eq!(hud.cmd_palette_query, "gk");
    let line = hud.command_palette_line();
    assert!(line.contains("command palette ›gk"), "{line}");
    assert!(
        line.contains("› view [1] : view :Graph Kinds"),
        "top hit plus uppercase highlight: {line}"
    );
    cleanup(&hud);
}

#[test]
fn q_while_palette_open_is_a_query_char_not_a_quit() {
    let mut hud = open();
    assert!(crate::event::handle_key(&mut hud, key('q')));
    assert_eq!(hud.cmd_palette_query, "q");
    assert!(hud.cmd_palette, "the palette must swallow the quit key");
    cleanup(&hud);
}

#[test]
fn refused_verb_shows_its_reason_and_stays_refused() {
    let mut hud = open();
    hud.cmd_palette_query = ":run".into();
    select_id(&mut hud, "run");
    assert!(crate::event::handle_key(&mut hud, plain(KeyCode::Enter)));
    assert!(hud.cmd_palette, "a refused row must not close the palette");
    assert!(hud
        .magic_status
        .as_deref()
        .is_some_and(|s| s.contains("command disabled")));
    assert!(!hud.input_active, "no verb was seeded into the magic box");
    cleanup(&hud);
}

#[test]
fn entered_verb_is_seeded_into_the_magic_box_and_recorded_as_frecency() {
    let mut hud = open();
    hud.cmd_palette_query = "reset".into();
    select_id(&mut hud, "graph:reset");
    assert!(crate::event::handle_key(&mut hud, plain(KeyCode::Enter)));
    assert!(!hud.cmd_palette);
    assert!(hud.input_active, "the verb is ready for a second Enter");
    assert_eq!(hud.search_query, ":graph reset");
    assert_eq!(hud.cmd_frecency.get("graph:reset").map(|v| v.0), Some(1));
    cleanup(&hud);
}

#[test]
fn route_entry_routes_like_the_module_verb_and_bumps_frecency() {
    let mut hud = open();
    hud.cmd_palette_query = "interview".into();
    select_id(&mut hud, "module:physis-interview");
    assert!(crate::event::handle_key(&mut hud, plain(KeyCode::Enter)));
    assert_eq!(hud.tab, 18);
    assert_eq!(
        hud.cmd_frecency.get("module:physis-interview").map(|v| v.0),
        Some(1)
    );
    cleanup(&hud);
}

#[test]
fn magic_line_carries_groups_and_the_mode_prefixes() {
    let hud = open();
    let line = hud.command_palette_line();
    for group in ["navigate", "view", "act", "refused"] {
        assert!(line.contains(group), "missing group {group}: {line}");
    }
    for prefix in ["M", ":", "/"] {
        assert!(
            line.contains(prefix),
            "missing mode prefix {prefix}: {line}"
        );
    }
    assert!(
        crate::command_palette::entries()
            .iter()
            .any(|e| e.disabled.is_some()),
        "disabled rows must carry a reason"
    );
    cleanup(&hud);
}

#[test]
fn empty_frecency_map_is_neutral() {
    let map = Frecency::new();
    assert!(map.is_empty());
}
