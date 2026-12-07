//! The magic textbox as an input.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use super::hermetic::{cleanup, test_hud};
use crate::app::Hud;

mod textbox_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn press(hud: &mut Hud, k: KeyEvent) -> bool {
        crate::event::handle_key(hud, k)
    }

    fn type_text(hud: &mut Hud, text: &str) {
        for c in text.chars() {
            press(hud, key(c));
        }
    }

    /// The core regression: the magic box used to be a label, so no verb was
    /// reachable from the keyboard at all.
    #[test]
    fn typing_into_the_box_builds_the_command() {
        let mut hud = hud();
        assert!(!hud.input_active, "box starts closed");

        press(&mut hud, key(':'));
        assert!(hud.input_active, "':' must open the box");
        assert_eq!(hud.search_query, ":");

        type_text(&mut hud, "deps Runtime");
        assert_eq!(hud.search_query, ":deps Runtime");
        assert_eq!(hud.input_cursor, 13, "caret follows the text");
        cleanup(&hud);
    }

    #[test]
    fn q_types_while_the_box_is_open_instead_of_quitting() {
        let mut hud = hud();
        press(&mut hud, key(':'));
        press(&mut hud, key('q'));
        assert!(hud.input_active, "q inside the box must type, not quit");
        assert_eq!(hud.search_query, ":q");
        cleanup(&hud);
    }

    #[test]
    fn escape_closes_the_box_and_keeps_the_text() {
        let mut hud = hud();
        press(&mut hud, key(':'));
        type_text(&mut hud, "zoom out");
        press(&mut hud, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!hud.input_active, "Esc closes the box");
        assert_eq!(hud.search_query, ":zoom out", "text survives for review");
        cleanup(&hud);
    }

    #[test]
    fn backspace_and_cursor_movement_edit_the_buffer() {
        let mut hud = hud();
        hud.open_input(":deps");
        assert_eq!(hud.input_cursor, 5);

        press(
            &mut hud,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert_eq!(hud.search_query, ":dep");

        // ":dep" is 4 chars, caret starts at 4, two Lefts land on index 2.
        press(&mut hud, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        press(&mut hud, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(hud.input_cursor, 2);
        press(&mut hud, key('X'));
        assert_eq!(hud.search_query, ":dXep");
        assert_eq!(hud.input_cursor, 3);

        // Home/End clamp at the ends rather than panicking.
        press(&mut hud, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(hud.input_cursor, 0);
        press(&mut hud, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(hud.input_cursor, 0, "Left clamps at the start");
        press(&mut hud, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(hud.input_cursor, 5);
        press(&mut hud, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(hud.input_cursor, 5, "Right clamps at the end");
        cleanup(&hud);
    }

    #[test]
    fn delete_removes_the_character_under_the_caret() {
        let mut hud = hud();
        hud.open_input(":deps");
        press(&mut hud, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        press(&mut hud, KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(hud.search_query, "deps");
        assert_eq!(hud.input_cursor, 0);
        // Delete at the end is a no-op, not a panic.
        press(&mut hud, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        press(&mut hud, KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(hud.search_query, "deps");
        cleanup(&hud);
    }

    /// A multi-byte character must survive left/right/backspace. The caret is
    /// counted in chars, so it can never land inside a code point — which is
    /// what would make `insert` panic on a char boundary.
    #[test]
    fn multibyte_text_is_edited_by_character_not_by_byte() {
        let mut hud = hud();
        hud.open_input("");
        for c in "héllo→".chars() {
            press(&mut hud, key(c));
        }
        assert_eq!(hud.search_query, "héllo→");
        assert_eq!(hud.input_cursor, 6, "caret counts chars, not bytes");

        // One press removes exactly one whole character, so a 2-byte or 3-byte
        // character is never split.
        for expected in ["héllo", "héll", "hél", "hé", "h", ""] {
            press(
                &mut hud,
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            );
            assert_eq!(hud.search_query, expected, "one char removed per press");
        }
        assert_eq!(hud.input_cursor, 0);
        cleanup(&hud);
    }

    /// Cursor movement counts characters, so it can never land inside a
    /// multi-byte code point — which is what would make the next insert panic.
    #[test]
    fn cursor_movement_over_multibyte_text_never_splits_a_character() {
        let mut hud = hud();
        hud.open_input("é→x");
        assert_eq!(hud.input_cursor, 3, "char length, not byte length");

        let mut positions = Vec::new();
        for _ in 0..3 {
            press(&mut hud, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
            positions.push(hud.input_cursor);
        }
        assert_eq!(positions, vec![2, 1, 0]);
        assert_eq!(hud.input_cursor, 0);

        press(&mut hud, key('Z'));
        assert_eq!(hud.search_query, "Zé→x");
        assert_eq!(hud.input_cursor, 1, "caret sits after the inserted char");
        // Forward-delete at the caret removes the 2-byte é, proving the offset
        // was resolved to a char boundary rather than a byte index.
        press(&mut hud, KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(hud.search_query, "Z→x");
        cleanup(&hud);
    }

    /// Insert mid-string, where the byte offset differs from the char index.
    #[test]
    fn inserting_before_a_multibyte_character_lands_on_a_boundary() {
        let mut hud = hud();
        hud.open_input("é");
        press(&mut hud, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        press(&mut hud, key('x'));
        assert_eq!(hud.search_query, "xé", "inserted before the multibyte char");
        assert_eq!(hud.input_cursor, 1);
        // Backspace takes the x; the é must survive whole.
        press(
            &mut hud,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert_eq!(hud.search_query, "é", "backspace removed only the x");
        assert_eq!(hud.input_cursor, 0);
        cleanup(&hud);
    }

    #[test]
    fn ctrl_c_quits_even_while_the_box_is_open() {
        let mut hud = hud();
        press(&mut hud, key(':'));
        let consumed = press(
            &mut hud,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        );
        assert!(!consumed, "Ctrl-C must quit, not be trapped as text");
        cleanup(&hud);
    }

    #[test]
    fn ctrl_u_clears_the_line() {
        let mut hud = hud();
        hud.open_input(":zoom out");
        press(
            &mut hud,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert_eq!(hud.search_query, "");
        assert!(!hud.input_active, "clearing also closes the box");
        cleanup(&hud);
    }

    /// End-to-end: a verb typed on the keyboard must actually run. `:zoom` was
    /// previously unreachable from the keyboard entirely.
    #[test]
    fn a_verb_typed_on_the_keyboard_actually_runs() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let before = hud.scale_zoom.clone();

        press(&mut hud, key(':'));
        type_text(&mut hud, "zoom out");
        press(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(!hud.input_active, "Enter closes the box before dispatching");
        assert_ne!(
            hud.scale_zoom, before,
            "`:zoom out` must have run — it was keyboard-dead before"
        );
        cleanup(&hud);
    }
    fn type_and_enter(hud: &mut Hud, text: &str) {
        press(hud, key(':'));
        type_text(hud, text);
        press(hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    /// L07: `:run`/`:write`/`:delete`/`:execute` have no HUD executor. They
    /// must refuse explicitly through real key events — not claim "executed"
    /// and not advertise a confirmation path that does nothing.
    #[test]
    fn unsupported_mutating_verbs_refuse_explicitly_via_keyboard() {
        for verb in ["run", "write", "delete", "execute"] {
            let mut hud = hud();
            hud.focus
                .set(physis_kernel::EntityId("file:README.md".into()));
            type_and_enter(&mut hud, verb);
            let status = hud.magic_status.clone().unwrap_or_default();
            assert!(
                status.contains("unsupported"),
                ":{verb} must say unsupported, got {status:?}"
            );
            assert!(
                !status.contains("requires confirm"),
                ":{verb} must not advertise a dead confirmation path, got {status:?}"
            );
            assert!(
                !status.contains("executed"),
                ":{verb} must not claim execution, got {status:?}"
            );
            cleanup(&hud);
        }
    }

    /// Real second-Enter on an unsupported verb must still refuse. The old
    /// message promised "type Enter again to run" and the second Enter just
    /// reprinted the same lie.
    #[test]
    fn second_enter_on_unsupported_verb_still_refuses() {
        let mut hud = hud();
        hud.focus
            .set(physis_kernel::EntityId("file:README.md".into()));
        type_and_enter(&mut hud, "run");
        let first = hud.magic_status.clone().unwrap_or_default();
        assert!(first.contains("unsupported"), "first Enter: {first}");
        press(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let second = hud.magic_status.clone().unwrap_or_default();
        assert!(second.contains("unsupported"), "second Enter: {second}");
        assert!(
            !second.contains("executed"),
            "no phantom execution on second Enter: {second}"
        );
        cleanup(&hud);
    }

    /// `:tests` without focus must refuse honestly. Baseline routed to the
    /// history tab and labelled it "tests view".
    #[test]
    fn tests_verb_without_focus_refuses_honestly() {
        let mut hud = hud();
        hud.focus.clear();
        type_and_enter(&mut hud, "tests");
        let status = hud.magic_status.clone().unwrap_or_default();
        assert!(
            status.contains("no focus") || status.contains("none related"),
            "got {status:?}"
        );
        assert_ne!(
            hud.tab, 5,
            "must not open the history tab under a tests label"
        );
        assert!(
            !status.contains("tests view"),
            "must not label a generic view as tests: {status:?}"
        );
        cleanup(&hud);
    }

    /// `:tests` with a focus reports real related_tests from the world — not
    /// a history dump, not a Tasks tab.
    #[test]
    fn tests_verb_with_focus_reports_related_tests() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        type_and_enter(&mut hud, "tests");
        let status = hud.magic_status.clone().unwrap_or_default();
        assert!(
            status.starts_with("tests for") || status.starts_with("tests:"),
            "got {status:?}"
        );
        assert!(
            !status.contains("tests view") && !status.contains("history lens"),
            "must not mislabel: {status:?}"
        );
        cleanup(&hud);
    }

    /// The supported mutating path (`:edit`) still opens the editor from the
    /// keyboard; that is the real confirmation surface (editor module).
    #[test]
    fn edit_verb_opens_the_editor_for_a_file_focus() {
        let mut hud = hud();
        hud.focus
            .set(physis_kernel::EntityId("file:README.md".into()));
        type_and_enter(&mut hud, "edit");
        assert_eq!(hud.tab, 17, ":edit must open the editor tab");
        assert!(hud.editor.id.is_some(), "editor must load the focused file");
        cleanup(&hud);
    }

    /// Real keyboard second-Enter path that *does* exist: `/agent` previews on
    /// first Enter (pending armed, status advertises the real second Enter).
    #[test]
    fn agent_preview_arms_pending_on_first_keyboard_enter() {
        let mut hud = hud();
        press(&mut hud, key('/'));
        type_text(&mut hud, "agent opencode brief structural task");
        press(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            hud.pending_agent.is_some(),
            "first Enter must arm the pending agent"
        );
        let status = hud.magic_status.clone().unwrap_or_default();
        assert!(
            status.contains("Enter /agent again to launch"),
            "status must advertise the real second-Enter path, got {status:?}"
        );
        cleanup(&hud);
    }
}

/// S4d: the magic-box palette on empty input.
mod palette_tests {
    use super::*;
    use crate::tests::hermetic::CENTER;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn press(hud: &mut Hud, k: KeyEvent) -> bool {
        crate::event::handle_key(hud, k)
    }

    /// Render the whole frame to text (the tests/render.rs pattern).
    fn render_to_text(width: u16, height: u16, hud: &Hud) -> String {
        let backend = TestBackend::new(width, height);
        let mut term = Terminal::new(backend).expect("terminal");
        term.draw(|f| hud.render(f)).expect("draw");
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf.get(x, y).symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    /// Seed extra entities of one kind so the 20-id cap is observable.
    fn seed_entities(hud: &mut Hud, kind: &str, n: usize) {
        for i in 0..n {
            let id = format!("{kind}:zz/{i:02}.rs");
            std::sync::Arc::make_mut(&mut hud.rt.snap).entities.insert(
                id.clone(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(id.clone()),
                    kind: kind.into(),
                    label: id,
                    evidence: vec![],
                },
            );
        }
    }

    #[test]
    fn empty_input_palette_lists_focus_kind_ids_capped_at_20() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        seed_entities(&mut hud, "file", 25);
        seed_entities(&mut hud, "symbol", 5);
        hud.open_input("");
        let palette = hud
            .magic_palette()
            .expect("the palette shows for an empty buffer");
        let (verb_line, id_lines) = palette.split_last().expect("palette has a verb line");
        // Every id line carries the focus kind; symbols are excluded.
        assert!(!id_lines.is_empty());
        for id in id_lines {
            assert!(id.starts_with("file:"), "wrong kind in palette: {id}");
        }
        // The fixture files plus 25 seeded ones, capped at 20.
        assert_eq!(id_lines.len(), 20, "the palette caps at 20 ids");
        // The verb list is part of the palette.
        assert!(
            verb_line.starts_with("verbs:"),
            "last line is the verb list, got {verb_line}"
        );
        assert!(verb_line.contains(":deps"), "verbs named: {verb_line}");
        assert!(
            verb_line.contains("/agent"),
            "agent route named: {verb_line}"
        );
        cleanup(&hud);
    }

    /// The palette shows for an empty buffer and for each opener
    /// character alone; any text beyond the opener suppresses it.
    #[test]
    fn palette_shows_only_for_an_empty_buffer() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        for seed in ["", ":", "/", "`"] {
            hud.open_input(seed);
            assert!(
                hud.magic_palette().is_some(),
                "seed {seed:?} is still an empty buffer"
            );
        }
        hud.open_input(":d");
        assert!(
            hud.magic_palette().is_none(),
            "typed text is not a request for suggestions"
        );
        hud.open_input("deps Runtime");
        assert!(hud.magic_palette().is_none());
        // A closed box never shows the palette, empty or not.
        hud.open_input("");
        hud.close_input();
        assert!(hud.magic_palette().is_none());
        cleanup(&hud);
    }

    /// Without focus the palette falls back to every id, in
    /// deterministic snapshot order, stable across calls.
    #[test]
    fn no_focus_palette_falls_back_to_all_ids_deterministically() {
        let mut hud = hud();
        hud.focus.clear();
        seed_entities(&mut hud, "symbol", 3);
        seed_entities(&mut hud, "file", 2);
        hud.open_input("");
        let a = hud.magic_palette().expect("palette without focus");
        let b = hud.magic_palette().expect("palette without focus");
        assert_eq!(a, b, "the same world must give the same palette");
        let (verb_line, id_lines) = a.split_last().expect("non-empty palette");
        assert!(verb_line.starts_with("verbs:"));
        // Deterministic order: the ids are sorted.
        let mut sorted = id_lines.to_vec();
        sorted.sort();
        assert_eq!(id_lines, sorted.as_slice(), "ids must be sorted");
        // Every kind is present when there is no focus to filter by.
        assert!(
            id_lines.iter().any(|id| id.starts_with("symbol:")),
            "all kinds listed: {id_lines:?}"
        );
        assert!(
            id_lines.iter().any(|id| id.starts_with("file:")),
            "all kinds listed: {id_lines:?}"
        );
        cleanup(&hud);
    }

    /// The palette is reachable from the keyboard: `:` opens the box
    /// with the opener as the whole buffer, which is palette state.
    #[test]
    fn opening_the_box_with_an_opener_shows_the_palette() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        assert!(press(&mut hud, key(':')));
        assert!(hud.input_active);
        assert_eq!(hud.search_query, ":");
        assert!(
            hud.magic_palette().is_some(),
            "the bare opener must show the palette"
        );
        // Typing beyond the opener turns it back into input.
        assert!(press(&mut hud, key('d')));
        assert!(hud.magic_palette().is_none());
        cleanup(&hud);
    }

    /// Render-level proof: the palette lines land inside the magic
    /// box's region — the id rows, the verb row, and the caret row.
    #[test]
    fn the_magic_box_renders_the_palette_when_open_and_empty() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        hud.open_input("");
        let area = ratatui::layout::Rect::new(0, 0, 120, 40);
        let text = render_to_text(120, 40, &hud);
        let lines: Vec<&str> = text.lines().collect();
        let magic = crate::layout::split(area, hud.magic_height(area))[2];
        let region = &lines[magic.y as usize..(magic.y + magic.height) as usize];
        assert!(
            region.iter().any(|l| l.contains(CENTER)),
            "the focused id must render inside the magic box:\n{text}"
        );
        assert!(
            region.iter().any(|l| l.contains("verbs:")),
            "the verb list must render inside the magic box:\n{text}"
        );
        // The caret line is the box's first content row.
        assert!(
            region.iter().any(|l| l.contains('▏')),
            "the caret must render in the magic box:\n{text}"
        );
        cleanup(&hud);
    }
}
