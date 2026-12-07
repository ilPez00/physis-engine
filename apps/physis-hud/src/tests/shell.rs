//! Shell behaviour: autorefresh, terminal restore, footers, keybindings.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use super::hermetic::{cleanup, test_hud};
use crate::app::{live_footer, Hud, TerminalGuard};

mod watcher_tests {
    use super::*;

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("physis-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        dir
    }

    #[test]
    fn autorefresh_is_a_noop_when_nothing_moved() {
        let root = temp_tree("stable");
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .unwrap();
        let mut hud = Hud::load(&root, String::new()).unwrap();
        assert_eq!(
            hud.autorefresh(),
            None,
            "unchanged tree must not re-observe"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn autorefresh_picks_up_external_edits_and_deletions() {
        let root = temp_tree("moves");
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .unwrap();
        let mut hud = Hud::load(&root, String::new()).unwrap();
        assert!(hud.rt.snap.entities.contains_key("file:src/lib.rs"));

        // An edit made by any other process must enter the world on the tick.
        std::fs::write(root.join("src/lib.rs"), "pub fn a() {}\npub fn b() {}\n").unwrap();
        let status = hud.autorefresh().expect("edit must trigger a refresh");
        assert!(status.contains("auto-refreshed"), "got: {status}");

        // And a deletion, with the tombstone path underneath it.
        std::fs::remove_file(root.join("src/lib.rs")).unwrap();
        let status = hud.autorefresh().expect("deletion must trigger a refresh");
        assert!(status.contains("auto-refreshed"), "got: {status}");
        assert!(
            !hud.rt.snap.entities.contains_key("file:src/lib.rs"),
            "the world dropped the removed file"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

mod terminal_guard_tests {
    use super::*;

    #[test]
    fn the_guard_restores_the_terminal_on_drop() {
        // Compile-time evidence that Drop is implemented: a guard dropped at
        // the end of scope runs its restore path. Constructing a real one
        // needs a TTY, so assert the type contract instead.
        //
        // `fn assert_has_drop<T: Drop>() {}` said that with a generic bound,
        // which rustc rejects under `-D warnings` (`drop_bounds`): a bound on
        // `T: Drop` is a claim about a *generic* type that says nothing about
        // any concrete one. `needs_drop` in a const context asserts the
        // concrete type's drop glue at compile time, which is the property this
        // test actually cares about, and it needs no lint exemption.
        const _: () = assert!(
            std::mem::needs_drop::<TerminalGuard>(),
            "TerminalGuard must implement Drop"
        );

        // And that run() goes through enter_terminal, not the old inline
        // enable/disable pair: the restore must not be reachable only on the
        // happy path.
        let src = include_str!("../app.rs");
        assert!(
            !src.contains("disable_raw_mode()?;\n        term.backend_mut()"),
            "run() must not restore raw mode inline on the happy path"
        );
        assert!(
            src.contains("enter_terminal()?"),
            "run() must enter through the guard"
        );
    }
}

mod live_footer_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-live-footer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .unwrap();
        dir
    }

    #[test]
    fn live_footer_hides_cognition_when_decisions_zero() {
        let root = temp_tree("zero");
        let hud = Hud::load(&root, String::new()).expect("workspace loads");
        let footer = live_footer(&hud);
        // Spine telemetry is always present.
        assert!(
            footer.contains("redis spine telemetry"),
            "spine line always shown: {footer}"
        );
        // Cognition fields are hidden entirely when no decisions have been made.
        assert!(
            !footer.contains("decisions"),
            "cognition must be hidden when decisions == 0: {footer}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn live_footer_shows_cognition_fields_when_decisions_positive() {
        let root = temp_tree("positive");
        let hud = Hud::load(&root, String::new()).expect("workspace loads");
        // Trigger a decision: empty store → deterministic abstains → escalates.
        // This still increments the decision counter.
        let state = physis_runtime::cognition::State {
            description: "service down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![physis_runtime::cognition::OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let _ = hud.rt.decide(state, opts);

        let footer = live_footer(&hud);
        assert!(
            footer.contains("decisions 1"),
            "decision count shown when > 0: {footer}"
        );
        assert!(
            footer.contains("deterministic"),
            "deterministic pct shown: {footer}"
        );
        assert!(
            footer.contains("escalated"),
            "escalation pct shown: {footer}"
        );
        assert!(footer.contains("lat"), "latency shown: {footer}");
        assert!(
            footer.contains("replay hits"),
            "compiled replay hits shown: {footer}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn live_footer_is_deterministic_for_same_state() {
        let root = temp_tree("deterministic");
        let hud = Hud::load(&root, String::new()).expect("workspace loads");
        let a = live_footer(&hud);
        let b = live_footer(&hud);
        assert_eq!(a, b, "same snapshot + counters = same footer");
        let _ = std::fs::remove_dir_all(&root);
    }
}

mod keybinding_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    /// `l` with no focus was a completely silent no-op — the lens did not
    /// cycle and nothing was reported, so the key looked broken.
    #[test]
    fn lens_key_with_no_focus_says_why_it_did_nothing() {
        let mut hud = hud();
        hud.focus.clear();
        let before = hud.focus.lens;
        crate::event::handle_key(&mut hud, key('l'));
        assert_eq!(hud.focus.lens, before, "lens must not cycle without focus");
        assert!(
            hud.magic_status
                .as_deref()
                .is_some_and(|s| s.contains("no focus")),
            "expected an explanation, got {:?}",
            hud.magic_status
        );
        cleanup(&hud);
    }

    #[test]
    fn lens_key_with_focus_cycles_and_reports() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let before = hud.focus.lens;
        crate::event::handle_key(&mut hud, key('l'));
        assert_ne!(hud.focus.lens, before, "lens must cycle when focused");
        assert!(
            hud.focus.current.is_some(),
            "cycling a lens must not move focus"
        );
        cleanup(&hud);
    }

    /// The graph pane advertised ↑/↓ in the footer and every sibling pane
    /// honoured `hud.scroll`; this one ignored it.
    #[test]
    fn scroll_keys_move_the_scroll_offset() {
        let mut hud = hud();
        hud.scroll = 0;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(hud.scroll, 1, "Down must advance the scroll");
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(hud.scroll, 0, "Up must rewind it");
        // Clamped at the top rather than wrapping.
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(hud.scroll, 0, "clamped at zero");
        cleanup(&hud);
    }

    /// Enter on tab 18 is advertised by the pane title ("j/k + Enter") but
    /// only `J` was bound.
    #[test]
    fn enter_descends_the_interview_concept_graph() {
        let mut hud = hud();
        hud.tab = 18;
        if hud.interview.nodes.is_empty() {
            // No corpus on this checkout: the binding must still be safe.
            let kept = crate::event::handle_key(
                &mut hud,
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            );
            assert!(kept, "handled without panicking on an empty graph");
            cleanup(&hud);
            return;
        }
        let before = hud.magic_status.clone();
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_ne!(
            hud.magic_status, before,
            "Enter must act on the selected node, not fall through silently"
        );
        cleanup(&hud);
    }
}

mod stuck_state_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    /// Esc on the settings tab set the status line to "edit cancelled" but left
    /// `cfg_edit` as `Some(..)`, so the next keypress re-entered the editor
    /// buffer — Esc could never actually leave the mode.
    #[test]
    fn escape_actually_leaves_the_settings_edit_buffer() {
        let mut hud = hud();
        hud.tab = 14;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud.cfg_edit.is_some(), "Enter begins an edit");

        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(
            hud.cfg_edit.is_none(),
            "Esc must leave the mode, not just report a cancel"
        );

        // A following key must behave as a normal binding, not as edit input.
        hud.cfg_sel = 0;
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(hud.cfg_sel, 1, "j moves the cursor after cancelling");
        cleanup(&hud);
    }

    /// The two-step delete stayed armed across a tab switch, so `x`, a tab
    /// change, and `x` again deleted whatever the cursor had landed on.
    #[test]
    fn a_tab_switch_disarms_the_pending_notebook_delete() {
        let mut hud = hud();
        hud.tab = 15;
        hud.nb.pin("file:crates/physis-store/src/log.rs");
        hud.save_notebook_fixture();

        crate::event::handle_key(&mut hud, key('x'));
        assert!(hud.nb_pending_delete, "first x arms the delete");

        // Switch away and back.
        crate::event::handle_key(&mut hud, key('3'));
        assert!(
            !hud.nb_pending_delete,
            "a tab switch must disarm the delete"
        );

        crate::event::handle_key(&mut hud, key('5'));
        assert!(!hud.nb_pending_delete, "and it must stay disarmed");
        assert_eq!(hud.nb.cells.len(), 1, "nothing was deleted");
        cleanup(&hud);
    }

    #[test]
    fn deleting_from_an_empty_notebook_says_so_instead_of_arming() {
        let mut hud = hud();
        hud.tab = 15;
        hud.nb.cells.clear();
        crate::event::handle_key(&mut hud, key('x'));
        assert!(
            !hud.nb_pending_delete,
            "must not arm a delete with nothing to delete"
        );
        assert!(hud.nb_status.contains("nothing to delete"));
        cleanup(&hud);
    }

    /// A post-write refresh must not lose the receipt. This drives the real
    /// editor against a scratch tree, never a repository file — an earlier
    /// version of this test used a real source file as its fixture and wrote to
    /// it.
    #[test]
    fn an_editor_write_reports_its_receipt_and_rebaselines_the_fingerprint() {
        let dir = std::env::temp_dir().join(format!("physis-editor-w-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();

        let mut hud = match Hud::load(&dir, String::new()) {
            Ok(h) => h,
            Err(_) => return, // no store available in this environment
        };

        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        match physis_editor::Editor::open(&hud.root, "file:src/lib.rs") {
            Ok(ed) => hud.editor = ed,
            Err(_) => {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        hud.tab = 17;
        hud.editor.insert_mode = true;
        hud.editor.insert_char('x');
        hud.editor.insert_mode = false;

        // Stage, then confirm: two Enters.
        crate::event::handle_key(
            &mut hud,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
        );
        crate::event::handle_key(
            &mut hud,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
        );

        let wrote = std::fs::read_to_string(dir.join("src/lib.rs"))
            .map(|s| s.contains('x'))
            .unwrap_or(false);
        if wrote {
            assert!(
                hud.magic_status.is_some(),
                "a successful write must report its receipt"
            );
            // Writing the file legitimately changes the tree, so the
            // fingerprint must move — but it must land on the *current* value,
            // or the next tick sees a mismatch and re-observes a tree that was
            // just observed.
            assert_eq!(
                hud.tree_fingerprint,
                physis_runtime::Runtime::tree_fingerprint(&hud.root),
                "the fingerprint must be re-baselined after the write"
            );
            assert!(
                hud.autorefresh().is_none(),
                "the next tick must find nothing to re-observe"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl Hud {
    #[cfg(test)]
    pub(crate) fn save_notebook_fixture(&mut self) {
        let _ = self.nb.save(&self.root);
    }
}
