//! Notebook surface: persistence, pinning, deletion, and reports.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use physis_notebook as notebook;

use crate::app::{notebook_cells_report, Hud};

/// The existing temp-tree helper, reused rather than copied.
fn nb_temp_tree(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-nb-surface-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default()).unwrap();
    dir
}
mod notebook_surface_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-nb-surface-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .unwrap();
        dir
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn pinned_symbol_and_test_detect_body_edits_from_observed_file_evidence() {
        let root = temp_tree("symbol-body-baseline");
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn answer() -> u32 { 1 }\n#[test]\nfn verifies() { assert_eq!(answer(), 1); }\n",
        )
        .unwrap();
        let (rt, _) =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .unwrap();
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.rt = rt;
        let ids = ["symbol:src/lib.rs::answer", "test:src/lib.rs::verifies"];
        for id in ids {
            let baseline = crate::app::ref_fingerprint(&hud, id);
            assert!(baseline.is_some(), "fixture object: {id}");
            hud.nb.pin_with_baseline(id, baseline);
        }
        if let notebook::Cell::Ref { note, .. } = &mut hud.nb.cells[0] {
            *note = Some("returns 1".into());
        }
        hud.nb.save(&root).unwrap();
        let baselines: Vec<_> = hud
            .nb
            .cells
            .iter()
            .map(|c| c.observed().unwrap().to_owned())
            .collect();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn answer() -> u32 { 2 }\n#[test]\nfn verifies() { assert_eq!(answer(), 2); }\n",
        )
        .unwrap();
        // Until observation, live filesystem bytes must not replace recorded evidence.
        for (id, baseline) in ids.into_iter().zip(&baselines) {
            assert_eq!(crate::app::ref_state(&hud, Some(baseline), id), "CURRENT");
        }
        hud.rt =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .unwrap()
                .0;
        for (id, baseline) in ids.into_iter().zip(&baselines) {
            assert_eq!(
                crate::app::ref_state(&hud, Some(baseline), id),
                "CHANGED",
                "body edit: {id}"
            );
        }
        assert!(notebook_cells_report(&hud, "default").contains("returns 1  [CHANGED]"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keyboard_pin_retains_a_baseline_and_reports_same_id_edits() {
        let root = temp_tree("recovered-baseline");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        hud.tab = 15;
        crate::event::handle_key(&mut hud, key('n'));
        assert!(
            hud.nb.cells[0].observed().is_some(),
            "keyboard pin must capture observed fingerprint"
        );
        std::fs::write(root.join("src/lib.rs"), "pub fn a() { /* changed */ }\n").unwrap();
        hud.rt =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .unwrap()
                .0;
        assert!(notebook_cells_report(&hud, "default").contains("[CHANGED]"));
        crate::event::handle_key(&mut hud, key('R'));
        assert!(notebook_cells_report(&hud, "default").contains("[CURRENT]"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn n_pins_focus_saves_and_enter_focuses_back() {
        let root = temp_tree("pin");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        let id = "file:src/lib.rs";
        hud.focus.set(physis_kernel::EntityId(id.into()));
        hud.tab = 15;

        // n pins the focus and persists immediately
        assert!(crate::event::handle_key(&mut hud, key('n')));
        assert_eq!(hud.nb.cells.len(), 1, "n must pin the focused object");
        assert!(hud.nb_status.contains("pinned"), "got: {}", hud.nb_status);
        assert!(
            physis_store::StorePaths::for_tree(&root)
                .notebooks_dir()
                .join("default.json")
                .exists(),
            "pin saves at once"
        );

        // clearing focus and pressing Enter on the cell restores it
        hud.focus.clear();
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some(id),
            "Enter on a cell focuses the referenced object"
        );

        // n twice is idempotent (duplicate refused, status says so)
        let before = hud.nb.cells.len();
        crate::event::handle_key(&mut hud, key('n'));
        assert_eq!(
            hud.nb.cells.len(),
            before,
            "duplicate pin must not grow the notebook"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn x_deletes_only_on_the_second_press() {
        let root = temp_tree("delete");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        hud.tab = 15;
        crate::event::handle_key(&mut hud, key('n'));
        assert_eq!(hud.nb.cells.len(), 1);

        crate::event::handle_key(&mut hud, key('x'));
        assert_eq!(hud.nb.cells.len(), 1, "first x only arms the confirmation");
        assert!(
            hud.nb_status.contains("press x again"),
            "got: {}",
            hud.nb_status
        );
        crate::event::handle_key(&mut hud, key('x'));
        assert_eq!(hud.nb.cells.len(), 0, "second x deletes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nb_open_verb_switches_notebooks_and_the_selection_survives_a_restart() {
        let root = temp_tree("nb-open");
        // A second notebook exists on disk with a cell the default one lacks.
        let paths = physis_store::StorePaths::for_tree(&root);
        let work = paths.notebooks_dir().join("work.json");
        std::fs::create_dir_all(work.parent().unwrap()).unwrap();
        std::fs::write(
            &work,
            serde_json::to_string(&serde_json::json!({
                "id": "work",
                "cells": [{ "kind": "note", "text": "work notebook" }]
            }))
            .unwrap(),
        )
        .unwrap();

        let mut hud = Hud::load(&root, String::new()).unwrap();
        assert_eq!(
            hud.nb.id, "default",
            "a fresh HUD starts on the last selection (default here)"
        );
        hud.tab = 1;
        hud.search_query = ":nb open work".to_string();
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(hud.nb.id, "work", ":nb open must switch notebooks");
        assert_eq!(
            hud.nb.cells.len(),
            1,
            "the opened notebook's own cells load"
        );
        assert_eq!(hud.nb_sel, 0, "the selection cursor resets");

        // The selection was persisted: a fresh HUD starts on `work`.
        let restarted = Hud::load(&root, String::new()).unwrap();
        assert_eq!(
            restarted.nb.id, "work",
            "the last :nb open selection must survive a restart"
        );

        // An invalid id is refused by name and changes nothing. The nb verb
        // switches to the notebook tab, so the search tab is re-selected.
        hud.tab = 1;
        hud.search_query = ":nb open ../escape".to_string();
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(hud.nb.id, "work", "a refused open must not switch");
        assert!(
            hud.nb_status.contains("letters, digits"),
            "the refusal names the id rule: {}",
            hud.nb_status
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nb_add_verb_appends_and_saves_via_magic_textbox() {
        let root = temp_tree("nb-add");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 1; // Search tab → Enter dispatches the verb
        hud.search_query = ":nb add remember to check the embeds".to_string();
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(hud.nb.cells.len(), 1, "nb add must append a note cell");
        match &hud.nb.cells[0] {
            physis_notebook::Cell::Note { text, .. } => {
                assert_eq!(text, "remember to check the embeds");
            }
            other => panic!("expected a Note cell, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nb_pin_verb_pins_and_rm_verb_removes() {
        let root = temp_tree("nb-pin");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 1;
        let id = "file:src/lib.rs";

        hud.search_query = format!(":nb pin {id}");
        hud.tab = 1;
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(hud.nb.cells.len(), 1, "nb pin must add a ref cell");

        hud.search_query = ":nb rm 0".to_string();
        hud.tab = 1;
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(hud.nb.cells.len(), 0, "nb rm must delete the cell");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_packs_the_pinned_refs_within_the_ask_budget() {
        let root = temp_tree("ask");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        hud.tab = 15;
        crate::event::handle_key(&mut hud, key('n')); // pin one live ref
        assert!(crate::event::handle_key(&mut hud, key('a')));
        assert!(
            hud.nb_status.contains("ask packed"),
            "status reports the pack: {}",
            hud.nb_status
        );
        // The status names the budget actually used, never a guess.
        assert!(hud.nb_status.contains("refs"), "got: {}", hud.nb_status);

        // Empty notebook: honest message, not a fake pack. (A fresh load
        // would still hold the pin saved above — that is the persistence
        // working — so clear the cells to construct the empty case.)
        let mut empty = Hud::load(&root, String::new()).unwrap();
        empty.nb.cells.clear();
        empty.tab = 15;
        crate::event::handle_key(&mut empty, key('a'));
        assert!(
            empty.nb_status.contains("nothing pinned"),
            "got: {}",
            empty.nb_status
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cells_report_marks_live_stale_and_note_deterministically() {
        let root = temp_tree("report");
        let mut nb = notebook::Notebook::load(&root, "mix");
        nb.cells.push(notebook::Cell::Ref {
            id: "file:src/lib.rs".into(),
            note: Some("the world".into()),
            observed: None,
        });
        nb.cells.push(notebook::Cell::Ref {
            id: "file:gone.rs".into(),
            note: None,
            observed: None,
        });
        nb.cells.push(notebook::Cell::Note {
            id: None,
            text: "remember to look here".into(),
        });
        nb.save(&root).unwrap();

        let hud = Hud::load(&root, String::new()).unwrap();
        let a = notebook_cells_report(&hud, "mix");
        let b = notebook_cells_report(&hud, "mix");
        assert_eq!(a, b, "cell report is deterministic");
        assert!(
            a.contains("[live ] file:src/lib.rs  — the world"),
            "live ref labelled: {a}"
        );
        assert!(
            a.contains("[stale] file:gone.rs"),
            "stale ref named, not hidden: {a}"
        );
        assert!(
            a.contains("[note ] remember to look here"),
            "note labelled: {a}"
        );

        // Missing notebook id: empty default, not an error.
        let empty = notebook_cells_report(&hud, "never-created");
        assert!(empty.contains("(empty"), "got: {empty}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pin_edit_refresh_cycle_shows_changed_then_current() {
        let root = temp_tree("l09-cycle");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        let id = "file:src/lib.rs";
        hud.focus.set(physis_kernel::EntityId(id.into()));
        hud.tab = 15;

        // Pin via keyboard: baseline captured from the live world.
        assert!(crate::event::handle_key(&mut hud, key('n')));
        assert_eq!(hud.nb.cells.len(), 1);
        let base0 = hud.nb.cells[0].observed().map(|s| s.to_string());
        assert!(base0.is_some(), "pin must capture a fingerprint");
        assert_eq!(
            crate::app::ref_state(&hud, hud.nb.cells[0].observed(), id),
            "CURRENT",
            "fresh pin matches the world"
        );

        // Attach a thought.
        assert!(hud.nb.pin_note(id, "watch this function"));
        // Edit the file and re-observe → evidence seq moves → fingerprint differs.
        std::fs::write(root.join("src/lib.rs"), "pub fn a() { /* edited */ }\n").unwrap();
        let (rt, _found) =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .unwrap();
        hud.rt = rt;

        assert_eq!(
            crate::app::ref_state(&hud, hud.nb.cells[0].observed(), id),
            "CHANGED",
            "same-id edit with a stored baseline must show CHANGED"
        );
        let report = notebook_cells_report(&hud, "default");
        assert!(
            report.contains("[CHANGED]"),
            "report shows CHANGED: {report}"
        );

        // Explicit refresh (R) — not silent — updates baseline, keeps the note.
        hud.nb_sel = 0;
        assert!(crate::event::handle_key(&mut hud, key('R')));
        assert!(
            hud.nb_status.contains("baseline refreshed") || hud.nb_status.contains("CURRENT"),
            "refresh reports the new state: {}",
            hud.nb_status
        );
        assert_eq!(
            crate::app::ref_state(&hud, hud.nb.cells[0].observed(), id),
            "CURRENT",
            "explicit refresh re-baselines"
        );
        match &hud.nb.cells[0] {
            notebook::Cell::Ref { note, .. } => {
                assert_eq!(note.as_deref(), Some("watch this function"), "thought kept")
            }
            other => panic!("expected Ref, got {other:?}"),
        }

        // Deletion → MISSING even with a baseline.
        std::fs::remove_file(root.join("src/lib.rs")).unwrap();
        let (rt, _) =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .unwrap();
        hud.rt = rt;
        assert_eq!(
            crate::app::ref_state(&hud, hud.nb.cells[0].observed(), id),
            "MISSING",
            "deletion shows MISSING"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// L09: no silent auto-acknowledgment — UNKNOWN stays until explicit R.
    #[test]
    fn baseline_unknown_is_not_silently_acknowledged() {
        let root = temp_tree("l09-unknown");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        let id = "file:src/lib.rs";
        // Simulate a legacy cell: present in the world, baseline unknown.
        hud.focus.set(physis_kernel::EntityId(id.into()));
        hud.tab = 15;
        hud.nb.cells.push(notebook::Cell::Ref {
            id: id.into(),
            note: Some("legacy thought".into()),
            observed: None,
        });
        assert_eq!(
            crate::app::ref_state(&hud, None, id),
            "UNKNOWN",
            "no baseline → UNKNOWN, never auto-CURRENT"
        );
        // Persist so notebook_cells_report (disk-backed) sees the legacy shape.
        hud.nb.save(&root).unwrap();
        let report = notebook_cells_report(&hud, "default");
        assert!(report.contains("[UNKNOWN]"), "got: {report}");
        assert!(report.contains("legacy thought"), "thought kept: {report}");
        // Object → matching cells (derived scan, no second store).
        let hits = hud.nb.matching_cells(id);
        assert_eq!(hits, vec![0]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// L09: deletion of the object does not require a baseline to be visible.
    #[test]
    fn missing_shows_even_without_a_baseline() {
        let root = temp_tree("l09-missing");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.nb.cells.push(notebook::Cell::Ref {
            id: "file:never-existed.rs".into(),
            note: None,
            observed: None,
        });
        assert_eq!(
            crate::app::ref_state(&hud, None, "file:never-existed.rs"),
            "MISSING"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cells_report_reads_but_never_writes() {
        let root = temp_tree("readonly");
        let mut nb = notebook::Notebook::load(&root, "ro");
        nb.cells.push(notebook::Cell::Note {
            id: None,
            text: "x".into(),
        });
        nb.save(&root).unwrap();
        let path = physis_store::StorePaths::for_tree(&root)
            .notebooks_dir()
            .join("ro.json");
        let before = std::fs::read_to_string(&path).unwrap();
        let hud = Hud::load(&root, String::new()).unwrap();
        let _ = notebook_cells_report(&hud, "ro");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "report must not rewrite the file"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn verb(hud: &mut Hud, q: &str) -> bool {
        hud.tab = 1;
        hud.search_query = q.to_string();
        crate::event::handle_key(hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    #[test]
    fn nb_goal_then_point_then_scope_survives_a_save_and_reopen() {
        // NAT-01: graph focus -> reference notebook, keeping the goal, its point
        // and its scope across a restart.
        let root = temp_tree("goal-verbs");
        let mut hud = Hud::load(&root, String::new()).unwrap();

        assert!(
            verb(&mut hud, ":nb goal finish the parser without network"),
            "goal set"
        );
        assert!(verb(&mut hud, ":nb point file:src/lib.rs"), "pointed");
        assert!(verb(&mut hud, ":nb scope the happy path only"), "scoped");

        let text = {
            let report = notebook_cells_report(&hud, "");
            assert!(
                report.contains("GOAL finish the parser without network"),
                "{report}"
            );
            assert!(
                report.contains("→ file:src/lib.rs"),
                "point shown: {report}"
            );
            assert!(
                report.contains("[the happy path only]"),
                "scope shown: {report}"
            );
            assert!(
                report.contains("[live ]"),
                "a pointed goal is addressable: {report}"
            );
            report
        };
        assert_eq!(
            text,
            notebook_cells_report(&hud, ""),
            "report is deterministic"
        );

        // Reopen: a fresh load of the same tree must still know the goal.
        drop(hud);
        let reopened = Hud::load(&root, String::new()).unwrap();
        let report = notebook_cells_report(&reopened, "");
        assert!(
            report.contains("GOAL finish the parser without network"),
            "after reopen: {report}"
        );
        assert!(
            report.contains("→ file:src/lib.rs"),
            "point after reopen: {report}"
        );
        assert!(
            report.contains("[the happy path only]"),
            "scope after reopen: {report}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nb_point_repoints_a_goal_without_disturbing_its_words() {
        let root = temp_tree("goal-repoint");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        verb(&mut hud, ":nb goal keep the caller honest");
        verb(&mut hud, ":nb point file:src/lib.rs");
        verb(&mut hud, ":nb scope tests only");

        assert!(
            verb(&mut hud, ":nb point file:src/other.rs"),
            "re-point accepted"
        );
        let report = notebook_cells_report(&hud, "");
        assert!(
            report.contains("GOAL keep the caller honest"),
            "words intact: {report}"
        );
        assert!(
            report.contains("→ file:src/other.rs"),
            "new point: {report}"
        );
        assert!(report.contains("[tests only]"), "scope intact: {report}");
        assert!(
            !report.contains("file:src/lib.rs"),
            "old point gone: {report}"
        );

        // And clearing the point leaves it honest rather than live-but-absent.
        assert!(verb(&mut hud, ":nb point -"), "clear accepted");
        let cleared = notebook_cells_report(&hud, "");
        assert!(cleared.contains("→ (unpointed)"), "cleared: {cleared}");
        assert!(
            cleared.contains("[note ]"),
            "an unpointed goal reads as a note: {cleared}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pointing_or_scoping_before_a_goal_exists_says_so_and_writes_nothing() {
        let root = temp_tree("goal-absent");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        assert!(
            verb(&mut hud, ":nb point file:src/lib.rs"),
            "the verb is handled"
        );
        assert!(verb(&mut hud, ":nb scope anything"), "the verb is handled");
        assert!(
            hud.nb.goal().is_none(),
            "no goal may be invented by pointing at nothing"
        );
        assert_eq!(hud.nb.cells.len(), 0, "and no cell written");
        assert!(
            notebook_cells_report(&hud, "").contains("(empty"),
            "the notebook is still empty"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_deleted_object_stays_visible_in_the_notebook_after_reobserve() {
        // NAT-01 acceptance: "deleted/unresolved objects remain visible". A pin
        // is a record of attention, not a cache of existence — when the thing it
        // points at is deleted and the world is re-observed, the cell must still
        // be listed and must say so, rather than disappearing or reading live.
        let root = temp_tree("deleted");
        let mut nb = notebook::Notebook::load(&root, "gone");
        nb.cells.push(notebook::Cell::Ref {
            id: "file:src/lib.rs".into(),
            note: Some("was the entry point".into()),
            observed: None,
        });
        nb.save(&root).unwrap();

        let before = {
            let hud = Hud::load(&root, String::new()).unwrap();
            let report = notebook_cells_report(&hud, "gone");
            assert!(
                report.contains("[live ] file:src/lib.rs"),
                "precondition: the ref must be live before deletion: {report}"
            );
            report
        };
        assert!(
            before.contains("was the entry point"),
            "note travels with it"
        );

        std::fs::remove_file(root.join("src/lib.rs")).unwrap();
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("re-observe after the delete");

        let hud = Hud::load(&root, String::new()).unwrap();
        let after = notebook_cells_report(&hud, "gone");
        assert_eq!(
            after.matches("file:src/lib.rs").count(),
            1,
            "the cell must still be listed exactly once: {after}"
        );
        assert!(
            after.contains("[stale] file:src/lib.rs"),
            "a deleted object must read stale, never live: {after}"
        );
        assert!(
            after.contains("was the entry point"),
            "the note is why it was pinned and must survive: {after}"
        );

        // And the same report twice: a deleted object must not make the view
        // wobble between runs.
        assert_eq!(after, notebook_cells_report(&hud, "gone"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The dossier's outcome must be visible where the operator is, and shown as it
/// is. A `failed` or `unrun` verdict rendered as anything else would make the
/// HUD a second, softer source of truth than the record.
#[cfg(test)]
mod task_outcome_surface {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn enter(hud: &mut Hud, cmd: &str) -> String {
        hud.open_input(cmd);
        assert!(
            crate::event::handle_key(hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            "the command must be dispatched"
        );
        hud.magic_status.clone().unwrap_or_default()
    }

    fn write_outcome(root: &std::path::Path, id: &str, body: &str) {
        let dir = root.join("worktrees").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("outcome.json"), body).unwrap();
    }

    #[test]
    fn a_task_without_an_outcome_says_so_and_names_the_command() {
        let root = nb_temp_tree("no-outcome");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task task-001");
        assert!(status.contains("no outcome recorded"), "got: {status}");
        assert!(
            status.contains("physis task outcome"),
            "and it says how to record one: {status}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unrun_verdict_is_rendered_as_unrun() {
        let root = nb_temp_tree("unrun");
        write_outcome(
            &root,
            "task-002",
            r#"{"task_id":"task-002","revision":"seq:7","observed_seq":7,
                "changed_subjects":["file:src/lib.rs"],
                "checks":[{"name":"cargo test","status":"unrun","detail":null}],
                "verdict":"unrun"}"#,
        );
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task task-002");
        assert!(status.contains("verdict unrun"), "got: {status}");
        assert!(status.contains("1 subject(s)"), "got: {status}");
        assert!(status.contains("cargo test=unrun"), "got: {status}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_check_is_never_rendered_as_a_pass() {
        let root = nb_temp_tree("failed");
        write_outcome(
            &root,
            "task-003",
            r#"{"task_id":"task-003","revision":"seq:9","observed_seq":9,
                "changed_subjects":[],
                "checks":[{"name":"cargo test","status":"failed","detail":"boom"}],
                "verdict":"failed"}"#,
        );
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task task-003");
        assert!(status.contains("verdict failed"), "got: {status}");
        assert!(
            !status.contains("success") && !status.contains("passed"),
            "a failed outcome must not read as a pass: {status}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_outcome_is_reported_rather_than_shown_as_clean() {
        let root = nb_temp_tree("corrupt");
        write_outcome(&root, "task-004", "{not json");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task task-004");
        assert!(status.contains("unreadable"), "got: {status}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// `:task` with no id answers the standing question. Worst verdict first, and a
/// task with no outcome is named as such — never omitted, never shown as a pass.
#[cfg(test)]
mod task_list_surface {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn enter(hud: &mut Hud, cmd: &str) -> String {
        hud.open_input(cmd);
        assert!(crate::event::handle_key(
            hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        hud.magic_status.clone().unwrap_or_default()
    }

    fn write(root: &std::path::Path, id: &str, outcome: Option<&str>) {
        let dir = root.join("worktrees").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("task.json"),
            format!(
                r#"{{"id":"{id}","path":"worktrees/{id}","goal":"g","context":null,
                    "affected_entities":[],"expected_tests":[],"invariants":[],
                    "target":"file:src/lib.rs","target_source":"explicit",
                    "declared_checks":[],"checks_declared":false,"created_seq":null}}"#
            ),
        )
        .unwrap();
        if let Some(o) = outcome {
            std::fs::write(dir.join("outcome.json"), o).unwrap();
        }
    }

    #[test]
    fn listing_puts_the_worst_verdict_first_and_names_the_missing_outcome() {
        let root = nb_temp_tree("task-list");
        write(
            &root,
            "task-001",
            Some(
                r#"{"task_id":"task-001","revision":"seq:5","observed_seq":5,
                "changed_subjects":["file:src/lib.rs"],"excluded_subjects":0,
                "checks":[],"verdict":"failed","recorded_seq":9}"#,
            ),
        );
        write(
            &root,
            "task-002",
            Some(
                r#"{"task_id":"task-002","revision":"seq:6","observed_seq":6,
                "changed_subjects":[],"excluded_subjects":0,
                "checks":[],"verdict":"success","recorded_seq":9}"#,
            ),
        );
        write(&root, "task-003", None);

        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task");

        let failed = status.find("task-001").expect(status.as_str());
        let success = status.find("task-002").expect(status.as_str());
        let none = status.find("task-003").expect(status.as_str());
        assert!(
            failed < success && success < none,
            "worst first, got: {status}"
        );
        assert!(status.contains("failed"), "got: {status}");
        assert!(
            status.contains("no outcome"),
            "a task with no outcome says so: {status}"
        );
        assert!(
            !status.contains("success failed") && none > success,
            "order is the point: {status}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn listing_with_no_tasks_says_so() {
        let root = nb_temp_tree("task-none");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        let status = enter(&mut hud, ":task");
        assert!(status.contains("none under"), "got: {status}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
