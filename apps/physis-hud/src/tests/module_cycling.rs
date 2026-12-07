//! N3: Tab/BackTab tab cycling + the `M` module palette.
//! N16: `r` forces a context recompile on the Context tab.
//!
//! The tests live with the feature they cover; the production
//! code they exercise is `event.rs` (key routing), the palette
//! id source in `modules/mod.rs`, and the palette state in
//! `app.rs`.

use super::hermetic::{cleanup, test_hud, CENTER};
use crate::app::Hud;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

mod tab_cycling_tests {
    use super::*;

    fn hud() -> Hud {
        test_hud()
    }

    fn press(hud: &mut Hud, k: KeyEvent) -> bool {
        crate::event::handle_key(hud, k)
    }

    fn tab_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)
    }

    fn backtab_key() -> KeyEvent {
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)
    }

    #[test]
    fn tab_advances_one_tab_and_wraps_forward() {
        let mut hud = hud();
        assert_eq!(hud.tab, 0);
        press(&mut hud, tab_key());
        assert_eq!(hud.tab, 1, "Tab advances by one");
        // Wrap: from the last tab, one more Tab lands on the first.
        hud.tab = crate::app::TABS.len() - 1;
        press(&mut hud, tab_key());
        assert_eq!(hud.tab, 0, "Tab wraps forward over the last tab");
        cleanup(&hud);
    }

    #[test]
    fn backtab_decrements_and_wraps_backward() {
        let mut hud = hud();
        press(&mut hud, backtab_key());
        assert_eq!(
            hud.tab,
            crate::app::TABS.len() - 1,
            "BackTab wraps backward from tab 0"
        );
        press(&mut hud, backtab_key());
        assert_eq!(hud.tab, crate::app::TABS.len() - 2);
        hud.tab = 5;
        press(&mut hud, backtab_key());
        assert_eq!(hud.tab, 4, "BackTab decrements by one");
        cleanup(&hud);
    }

    /// Tab cycling is a tab switch: it resets the scroll and
    /// disarms the two-step notebook delete, exactly like the
    /// numeric keys.
    #[test]
    fn tab_cycling_resets_scroll_and_disarms_pending_delete() {
        let mut hud = hud();
        hud.scroll = 12;
        hud.tab = 15;
        hud.nb.pin("file:crates/physis-store/src/log.rs");
        hud.save_notebook_fixture();
        press(
            &mut hud,
            crossterm::event::KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        );
        assert!(hud.nb_pending_delete, "x arms the delete");

        press(&mut hud, tab_key());
        assert_eq!(hud.scroll, 0, "Tab resets the scroll");
        assert!(!hud.nb_pending_delete, "Tab disarms the delete");
        assert_eq!(hud.tab, 16, "and moves to the next tab");
        cleanup(&hud);
    }

    /// Same invariant as the numeric tab keys: cycling never
    /// moves the focus object.
    #[test]
    fn tab_cycling_preserves_focus() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        press(&mut hud, tab_key());
        press(&mut hud, backtab_key());
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some(CENTER),
            "cycling forward and back keeps the focus"
        );
        cleanup(&hud);
    }
}

mod module_palette_tests {
    use super::*;

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn press(hud: &mut Hud, k: KeyEvent) -> bool {
        crate::event::handle_key(hud, k)
    }

    #[test]
    fn m_opens_the_palette_and_esc_closes_it() {
        let mut hud = hud();
        assert!(!hud.module_palette, "palette starts closed");
        press(&mut hud, key('M'));
        assert!(hud.module_palette, "M opens the palette");
        assert_eq!(hud.module_palette_sel, 0, "cursor starts at the top");
        press(&mut hud, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!hud.module_palette, "Esc closes the palette");
        assert!(
            hud.magic_status
                .as_deref()
                .is_some_and(|s| s.contains("closed")),
            "got {:?}",
            hud.magic_status
        );
        cleanup(&hud);
    }

    /// crossterm may deliver uppercase with the SHIFT modifier;
    /// the arm matches the char, not the modifier.
    #[test]
    fn m_with_shift_modifier_also_opens_the_palette() {
        let mut hud = hud();
        press(
            &mut hud,
            KeyEvent::new(KeyCode::Char('M'), KeyModifiers::SHIFT),
        );
        assert!(hud.module_palette, "Shift-M must open the palette");
        cleanup(&hud);
    }

    #[test]
    fn j_and_k_move_the_palette_cursor_and_clamp() {
        let mut hud = hud();
        press(&mut hud, key('M'));
        let n = crate::modules::palette_modules().len();
        for _ in 0..(n + 5) {
            press(&mut hud, key('j'));
        }
        assert_eq!(hud.module_palette_sel, n - 1, "clamped at the last module");
        for _ in 0..(n + 5) {
            press(&mut hud, key('k'));
        }
        assert_eq!(hud.module_palette_sel, 0, "clamped at the first module");
        cleanup(&hud);
    }

    /// Every palette entry must route through `module_to_tab`,
    /// or Enter would be a dead key on that row.
    #[test]
    fn every_palette_id_resolves_through_module_to_tab() {
        let mods = crate::modules::palette_modules();
        assert!(!mods.is_empty(), "the palette is not empty");
        // Deduplicated: no id appears twice.
        for (i, id) in mods.iter().enumerate() {
            assert!(!mods[..i].contains(id), "palette id {id} listed twice");
            assert!(
                crate::modules::module_to_tab(id).is_some(),
                "palette id {id} must route like :module {id}"
            );
        }
    }

    #[test]
    fn enter_routes_to_the_selected_module_tab_like_the_module_verb() {
        let mut hud = hud();
        press(&mut hud, key('M'));
        // Third entry: the palette is TAB_TO_MODULE deduplicated
        // in tab order, so index 2 is "physis-search" (tab 2).
        press(&mut hud, key('j'));
        press(&mut hud, key('j'));
        let mods = crate::modules::palette_modules();
        let id = mods[2];
        press(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!hud.module_palette, "Enter closes the palette");
        assert_eq!(
            hud.tab,
            crate::modules::module_to_tab(id).expect("palette id routes"),
            "Enter routes like :module {id}"
        );
        assert_eq!(hud.scroll, 0, "routing resets the scroll");
        assert!(
            hud.magic_status.as_deref().is_some_and(|s| s.contains(id)),
            "got {:?}",
            hud.magic_status
        );
        cleanup(&hud);
    }

    /// While the palette is open, j/k belong to it — not to
    /// the tab underneath (here the Relations graph cursor).
    #[test]
    fn palette_j_k_do_not_move_the_underlying_tab_cursor() {
        let mut hud = hud();
        hud.tab = 8;
        hud.graph_sel = 0;
        press(&mut hud, key('M'));
        press(&mut hud, key('j'));
        press(&mut hud, key('k'));
        assert_eq!(hud.graph_sel, 0, "the palette consumes j/k");
        cleanup(&hud);
    }

    /// While the palette is open, Tab/BackTab move the palette
    /// cursor rather than cycling the tab underneath.
    #[test]
    fn tab_and_backtab_move_the_palette_cursor_while_open() {
        let mut hud = hud();
        press(&mut hud, key('M'));
        press(&mut hud, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(hud.module_palette_sel, 1, "Tab advances the palette");
        assert_eq!(hud.tab, 0, "the tab underneath does not move");
        press(
            &mut hud,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE),
        );
        assert_eq!(hud.module_palette_sel, 0, "BackTab rewinds the palette");
        cleanup(&hud);
    }

    /// Opening the magic box closes the palette: both are modal
    /// over the magic row.
    #[test]
    fn opening_the_magic_box_closes_the_palette() {
        let mut hud = hud();
        press(&mut hud, key('M'));
        assert!(hud.module_palette);
        press(&mut hud, key(':'));
        assert!(hud.input_active, "the box opened");
        assert!(!hud.module_palette, "the palette closed");
        cleanup(&hud);
    }

    /// Any key must be safe while the palette is open: an
    /// unhandled key falls through to the normal bindings
    /// without panicking.
    #[test]
    fn every_key_is_safe_while_the_palette_is_open() {
        let mut hud = hud();
        press(&mut hud, key('M'));
        let keys = [
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        ];
        for k in keys {
            let _ = press(&mut hud, k);
        }
        // Up/Down moved the palette cursor to 1, and Enter
        // routed that module id (physis-query, tab 1) and
        // closed the palette.
        assert!(!hud.module_palette, "Enter routed and closed the palette");
        assert_eq!(
            hud.module_palette_sel, 1,
            "Down advanced the cursor before Enter"
        );
        assert_eq!(
            hud.tab,
            crate::modules::module_to_tab(crate::modules::palette_modules()[1])
                .expect("palette id routes")
        );
        cleanup(&hud);
    }
}

mod context_recompile_tests {
    use super::*;

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn press(hud: &mut Hud, k: KeyEvent) -> bool {
        crate::event::handle_key(hud, k)
    }

    /// The regression: `r` must recompile even when the
    /// `compiled_key` (focus, budget) is unchanged — the
    /// counter proves the compile actually ran again.
    #[test]
    fn r_forces_a_recompile_even_when_the_cache_key_is_unchanged() {
        let mut hud = hud();
        hud.tab = 2;
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        // One compile through the Enter path.
        press(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let runs = hud.ctx_recompiles;
        assert_eq!(runs, 1, "Enter compiled once");
        assert!(hud.compiled.is_some());
        assert_eq!(hud.compiled_key, Some((CENTER.to_string(), hud.ctx_budget)));
        // Same focus, same budget: the key is unchanged, and `r`
        // must recompile anyway.
        press(&mut hud, key('r'));
        assert_eq!(
            hud.ctx_recompiles,
            runs + 1,
            "r must bypass the compiled_key cache"
        );
        assert!(hud.compiled.is_some(), "the packet is refreshed");
        assert_eq!(hud.compiled_key, Some((CENTER.to_string(), hud.ctx_budget)));
        assert!(
            hud.magic_status
                .as_deref()
                .is_some_and(|s| s.contains("recompiled")),
            "got {:?}",
            hud.magic_status
        );
        cleanup(&hud);
    }

    /// `r` on the Context tab with no focus reports why it did
    /// nothing instead of compiling a keyless packet.
    #[test]
    fn r_without_focus_reports_and_does_not_compile() {
        let mut hud = hud();
        hud.tab = 2;
        hud.focus.clear();
        press(&mut hud, key('r'));
        assert_eq!(hud.ctx_recompiles, 0, "nothing compiled");
        assert!(hud.compiled.is_none());
        assert!(
            hud.magic_status
                .as_deref()
                .is_some_and(|s| s.contains("no focus")),
            "got {:?}",
            hud.magic_status
        );
        cleanup(&hud);
    }

    /// `r` is a Context-tab binding: off tab 2 it must not
    /// recompile (and must not collide with the Live/Editor/
    /// Cognition `r` bindings, which own their own tabs).
    #[test]
    fn r_off_the_context_tab_does_not_recompile() {
        let mut hud = hud();
        hud.tab = 3;
        press(&mut hud, key('r'));
        assert_eq!(hud.ctx_recompiles, 0);
        assert!(hud.compiled.is_none());
        cleanup(&hud);
    }

    /// The budget the compile runs with is the working budget
    /// (`+`/`-`), and `r` picks it up — the recompiled packet
    /// carries the adjusted budget in its stats.
    #[test]
    fn r_recompiles_with_the_current_budget() {
        let mut hud = hud();
        hud.tab = 2;
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        hud.ctx_budget = 128;
        press(&mut hud, key('r'));
        assert_eq!(hud.ctx_recompiles, 1);
        let cc = hud.compiled.as_ref().expect("compiled");
        assert_eq!(
            cc.stats.budget, 128,
            "the recompile used the working budget"
        );
        cleanup(&hud);
    }
}
