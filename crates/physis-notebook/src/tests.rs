//! Notebook tests, at the crate level.
//!
//! These moved here from the HUD when the notebook became its own crate. They
//! previously ran through `Hud` and the key handler, so testing a JSON cell
//! format required a terminal application. Now they exercise the notebook
//! directly — which is the point of the extraction.

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "physis-nb-crate-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn clean(p: &std::path::Path) {
    let _ = std::fs::remove_dir_all(p);
}

fn nb(id: &str) -> Notebook {
    Notebook {
        id: id.into(),
        cells: vec![],
        updated_at: None,
    }
}

#[test]
fn cells_survive_a_save_and_load() {
    let root = tmp("roundtrip");
    let mut n = nb("default");
    assert!(n.pin("file:a.rs"));
    assert!(n.add_note("why this matters"));
    n.save(&root).expect("save");

    let back = Notebook::load(&root, "default");
    assert_eq!(back.cells.len(), 2, "both cells persisted");
    assert_eq!(back.cells, n.cells, "the round trip is lossless");

    clean(&root);
}

#[test]
fn save_stamps_updated_at_and_it_survives_the_round_trip() {
    // The notebook reached into the HUD for this timestamp
    // (`crate::app::now_rfc3339`). Owning the clock is what let the crate stand
    // alone, and it must not silently regress to None.
    let root = tmp("stamp");
    let mut n = nb("default");
    n.pin("file:a.rs");
    n.save(&root).expect("save");

    assert!(
        n.updated_at.is_some(),
        "save must stamp updated_at in memory"
    );
    assert!(
        Notebook::load(&root, "default").updated_at.is_some(),
        "and it must survive the round trip"
    );

    clean(&root);
}

#[test]
fn a_missing_notebook_loads_empty_rather_than_failing() {
    let root = tmp("missing");
    let n = Notebook::load(&root, "never-written");
    assert!(n.cells.is_empty());
    assert_eq!(n.id, "never-written");
    clean(&root);
}

#[test]
fn a_corrupt_notebook_fails_clean_instead_of_crashing() {
    // A hand-edited or truncated file must not take the product down; it loads
    // as empty so the user can reactivate.
    let root = tmp("corrupt");
    let p = notebook_path(&root, "broken");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "{ this is not json").unwrap();

    let n = Notebook::load(&root, "broken");
    assert!(n.cells.is_empty(), "a corrupt notebook loads empty");
    clean(&root);
}

#[test]
fn ids_become_file_names_and_are_validated() {
    assert!(validate_id("default").is_ok());
    assert!(validate_id("work-2").is_ok());
    assert!(validate_id("").is_err(), "empty id rejected");
    assert!(validate_id("../escape").is_err(), "traversal rejected");
    assert!(validate_id("has space").is_err(), "space rejected");
    assert!(
        validate_id(&"x".repeat(64)).is_err(),
        "over-long id rejected"
    );
}

#[test]
fn an_invalid_id_loads_as_default_rather_than_becoming_a_file_name() {
    let root = tmp("badid");
    let n = Notebook::load(&root, "../escape");
    assert_eq!(n.id, "default", "a hostile id must not become a path");
    clean(&root);
}

#[test]
fn validate_rejects_an_unnamed_notebook() {
    // `Notebook::default()` carries an empty id, which becomes a file name —
    // so validate must refuse it rather than write something surprising.
    assert!(
        validate(&Notebook::default()).is_err(),
        "an empty id must not validate: it becomes the file name"
    );
}

#[test]
fn validate_reports_every_problem_at_once() {
    let n = Notebook {
        id: "ok".into(),
        cells: vec![
            Cell::Ref {
                id: String::new(),
                note: None,
                observed: None,
            },
            Cell::Note {
                id: None,
                text: "  ".into(),
            },
        ],
        updated_at: None,
    };
    let errs = validate(&n).expect_err("must be invalid");
    assert!(
        errs.len() >= 2,
        "one error per round-trip is how ten cells become ten round-trips: {errs:?}"
    );
}

#[test]
fn pinning_is_idempotent_and_bounded() {
    let mut n = Notebook::default();
    assert!(n.pin("file:a.rs"));
    assert!(!n.pin("file:a.rs"), "pinning twice is a no-op");
    assert_eq!(n.cells.len(), 1);

    for i in 0..MAX_CELLS {
        n.pin(&format!("file:f{i}.rs"));
    }
    assert_eq!(n.cells.len(), MAX_CELLS);
    assert!(
        !n.pin("file:one-too-many.rs"),
        "the notebook is bounded at MAX_CELLS"
    );
}

#[test]
fn add_note_refuses_what_validate_would_reject() {
    // A named notebook: `Notebook::default()` has an empty id, which validate
    // rejects for reasons unrelated to the note.
    let mut n = nb("default");
    assert!(!n.add_note(""), "empty rejected");
    assert!(!n.add_note("   "), "whitespace-only rejected");
    assert!(
        !n.add_note(&"x".repeat(MAX_NOTE_CHARS + 1)),
        "over-long rejected"
    );
    assert_eq!(n.cells.len(), 0, "nothing was added");

    assert!(n.add_note("a real note"));
    assert!(validate(&n).is_ok(), "and it validates");
}

#[test]
fn pin_note_attaches_and_clears() {
    let mut n = nb("default");
    n.pin("file:a.rs");
    assert!(n.pin_note("file:a.rs", "why this matters"));
    assert!(matches!(
        &n.cells[0],
        Cell::Ref { id, note: Some(note), .. } if id == "file:a.rs" && note == "why this matters"
    ));

    assert!(n.pin_note("file:a.rs", ""));
    assert!(matches!(&n.cells[0], Cell::Ref { note: None, .. }));
}

#[test]
fn pin_note_on_an_unpinned_object_pins_it_carrying_the_note() {
    let mut n = nb("default");
    assert!(n.pin_note("file:never-pinned.rs", "note"));
    assert!(matches!(
        &n.cells[0],
        Cell::Ref { id, note: Some(note), .. }
            if id == "file:never-pinned.rs" && note == "note"
    ));
}

#[test]
fn pin_note_refuses_an_over_long_note() {
    let mut n = nb("default");
    n.pin("file:a.rs");
    assert!(!n.pin_note("file:a.rs", &"x".repeat(MAX_NOTE_CHARS + 1)));
    assert!(
        matches!(&n.cells[0], Cell::Ref { note: None, .. }),
        "the refused note must not have been stored"
    );
}

#[test]
fn remove_reports_the_cell_and_its_bounds() {
    let mut n = nb("default");
    n.pin("file:a.rs");
    assert!(n.add_note("note"));
    assert!(n.remove(0).is_some(), "index 0 exists");
    assert!(n.remove(9).is_none(), "out of range is None");
    assert_eq!(n.cells.len(), 1);
}

#[test]
fn persistence_follows_the_store_override() {
    // The notebook must live wherever the store does, or a hermetic test run
    // would leave files in the tree it is observing.
    let root = tmp("store");
    let redirected = tmp("store-redirect");
    let env = physis_config::env::from_pairs([(
        physis_store::STORE_DIR_ENV,
        redirected.to_str().unwrap(),
    )]);
    let mut n = nb("default");
    n.pin("file:a.rs");
    n.save_with(&root, &env).expect("save under the override");

    let p = notebook_path_with(&root, &env, "default");
    assert!(
        p.starts_with(&redirected),
        "the notebook must land under the redirected store, got {}",
        p.display()
    );
    assert!(!p.starts_with(&root), "and never in the scanned tree");

    clean(&root);
    clean(&redirected);
}

// --- NAT-01: the goal, and re-pointing / re-scoping it ---------------------

#[test]
fn a_goal_round_trips_through_the_file_with_its_point_and_scope() {
    let root = tmp("goal-round-trip");
    let mut n = nb("g1");
    assert!(
        n.set_goal("ship the reader without a network call"),
        "set goal"
    );
    assert!(n.point_goal(Some("file:src/lib.rs")), "point it");
    assert!(n.scope_goal("the parsing path only"), "scope it");

    n.save(&root).expect("a validated goal saves");

    let back = Notebook::load(&root, "g1");
    match back.goal().expect("goal survives the round trip") {
        Cell::Goal {
            text,
            target,
            scope,
        } => {
            assert_eq!(text, "ship the reader without a network call");
            assert_eq!(target.as_deref(), Some("file:src/lib.rs"));
            assert_eq!(scope.as_deref(), Some("the parsing path only"));
        }
        other => panic!("expected a Goal cell, got {other:?}"),
    }
    assert!(validate(&back).is_ok(), "a well-formed goal validates");
    clean(&root);
}

#[test]
fn a_notebook_written_before_goals_still_loads() {
    // The compatibility claim, as a test: an old file with only refs and notes
    // must load unchanged, because a goal is an added variant rather than a
    // changed format.
    let raw = r#"{"id":"old","cells":[
        {"kind":"ref","id":"file:src/lib.rs","note":"was here"},
        {"kind":"note","text":"plain"}],"updated_at":"2026-01-01T00:00:00+00:00"}"#;
    let n: Notebook = serde_json::from_str(raw).expect("old file parses");
    assert_eq!(n.cells.len(), 2);
    assert!(n.goal().is_none(), "and has no goal");
    assert!(validate(&n).is_ok());
}

#[test]
fn restating_the_goal_leaves_its_point_and_scope_alone() {
    let mut n = nb("g2");
    n.set_goal("first wording");
    n.point_goal(Some("symbol:src/lib.rs::observed"));
    n.scope_goal("narrow");
    assert!(n.set_goal("second wording"), "re-state");
    match n.goal().unwrap() {
        Cell::Goal {
            text,
            target,
            scope,
        } => {
            assert_eq!(text, "second wording", "the words changed");
            assert_eq!(
                target.as_deref(),
                Some("symbol:src/lib.rs::observed"),
                "the point did not"
            );
            assert_eq!(scope.as_deref(), Some("narrow"), "the scope did not");
        }
        other => panic!("expected a Goal cell, got {other:?}"),
    }
}

#[test]
fn re_pointing_moves_the_goal_and_clearing_it_makes_it_unaddressable() {
    let mut n = nb("g3");
    n.set_goal("find the caller");
    n.point_goal(Some("file:crates/a.rs"));
    assert_eq!(n.goal().unwrap().object_id(), Some("file:crates/a.rs"));
    assert!(n.point_goal(Some("file:crates/b.rs")), "re-point");
    assert_eq!(n.goal().unwrap().object_id(), Some("file:crates/b.rs"));
    assert!(n.point_goal(None), "clear the point");
    assert_eq!(
        n.goal().unwrap().object_id(),
        None,
        "an unpointed goal addresses nothing, so it cannot report live"
    );
    assert!(!n.point_goal(Some("   ")), "a blank target is refused");
}

#[test]
fn pointing_or_scoping_without_a_goal_is_refused_rather_than_inventing_one() {
    let mut n = nb("g4");
    assert!(!n.point_goal(Some("file:src/lib.rs")), "no goal yet");
    assert!(!n.scope_goal("anything"), "no goal yet");
    assert!(
        n.cells.is_empty(),
        "and nothing was created behind the user's back"
    );
}

#[test]
fn validate_refuses_the_goal_shapes_it_could_not_save() {
    let mut n = nb("g5");
    n.set_goal("real goal");
    n.goal_mut().unwrap();
    // Empty text.
    let mut bad = n.clone();
    if let Cell::Goal { text, .. } = bad.goal_mut().unwrap() {
        *text = "   ".into();
    }
    assert!(
        validate(&bad)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("empty goal")),
        "an empty goal must be reported"
    );
    // Blank target: present but addressing nothing.
    let mut blank = n.clone();
    if let Cell::Goal { target, .. } = blank.goal_mut().unwrap() {
        *target = Some("  ".into());
    }
    assert!(
        validate(&blank)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("target is blank")),
        "a blank target must be reported, or the report calls it live"
    );
    // Over-long scope.
    let mut long = n.clone();
    if let Cell::Goal { scope, .. } = long.goal_mut().unwrap() {
        *scope = Some("x".repeat(MAX_NOTE_CHARS + 1));
    }
    assert!(validate(&long)
        .unwrap_err()
        .iter()
        .any(|e| e.contains("scope over")));
}

#[test]
fn the_cell_budget_still_counts_a_goal() {
    let mut n = nb("g6");
    for i in 0..MAX_CELLS {
        n.add_note(&format!("n{i}"));
    }
    assert!(!n.set_goal("one too many"), "a full notebook takes no goal");
    assert_eq!(n.cells.len(), MAX_CELLS);
    assert_eq!(n.goal().map(|_| ()), None, "and no goal was smuggled in");
}

#[test]
fn legacy_json_without_observed_loads_as_baseline_unknown() {
    let root = tmp("legacy");
    let p = notebook_path(&root, "default");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        r#"{
  "id": "default",
  "cells": [
    {"kind": "ref", "id": "file:old.rs", "note": "thought from before"},
    {"kind": "note", "text": "freeform"}
  ]
}"#,
    )
    .unwrap();
    let n = Notebook::load(&root, "default");
    assert_eq!(n.cells.len(), 2);
    match &n.cells[0] {
        Cell::Ref { id, note, observed } => {
            assert_eq!(id, "file:old.rs");
            assert_eq!(note.as_deref(), Some("thought from before"));
            assert_eq!(*observed, None, "legacy cells must not invent a baseline");
        }
        other => panic!("expected Ref, got {other:?}"),
    }
    assert_eq!(n.cells[0].observed(), None);
    clean(&root);
}

#[test]
fn pin_with_baseline_roundtrips_and_set_baseline_preserves_the_note() {
    let root = tmp("baseline");
    let mut n = nb("default");
    assert!(n.pin_with_baseline("file:a.rs", Some("kind:file:12:label".into())));
    assert!(n.pin_note("file:a.rs", "keep me"));
    n.save(&root).unwrap();

    let mut back = Notebook::load(&root, "default");
    assert_eq!(
        back.cells[0].observed(),
        Some("kind:file:12:label"),
        "baseline survives the round trip"
    );
    assert!(back.set_baseline("file:a.rs", Some("kind:file:99:label".into())));
    match &back.cells[0] {
        Cell::Ref { note, observed, .. } => {
            assert_eq!(note.as_deref(), Some("keep me"), "thought preserved");
            assert_eq!(observed.as_deref(), Some("kind:file:99:label"));
        }
        other => panic!("expected Ref, got {other:?}"),
    }
    assert!(!back.set_baseline("file:missing.rs", Some("x".into())));
    clean(&root);
}

#[test]
fn matching_cells_is_a_derived_scan_not_a_store() {
    let mut n = nb("default");
    n.pin("file:a.rs");
    n.pin("file:b.rs");
    n.pin_with_baseline("file:a.rs", Some("fp".into())); // no-op duplicate
                                                         // pin is idempotent; add a second ref to a.rs via pin_note path
    assert!(n.pin_note("file:a.rs", "note"));
    // only one cell for a.rs (pin idempotent, pin_note updates existing)
    assert_eq!(n.matching_cells("file:a.rs"), vec![0]);
    assert_eq!(n.matching_cells("file:b.rs"), vec![1]);
    assert!(n.matching_cells("file:zz.rs").is_empty());
}

// --- V19: persisted, addressable note identity ----------------

#[test]
fn note_id_survives_edit_reorder_restart() {
    let root = tmp("identity");
    let mut n = nb("default");
    assert!(n.add_note("first"));
    assert!(n.add_note("second"));
    let id = n.note_id(0).expect("a new note is born keyed").to_string();

    // Edit the text: the id is the cell's own, not its content.
    if let Cell::Note { text, .. } = &mut n.cells[0] {
        *text = "edited wording".into();
    }
    // Reorder: the id travels with the cell.
    assert!(n.move_cell(0, 1), "move within bounds");
    assert_eq!(
        n.note_id(1),
        Some(id.as_str()),
        "the id survives the move in memory"
    );

    n.save(&root).expect("save");

    let back = Notebook::load(&root, "default");
    assert_eq!(
        back.note_id(1),
        Some(id.as_str()),
        "and the edit, the reorder and the restart"
    );
    match &back.cells[1] {
        Cell::Note { text, .. } => assert_eq!(text, "edited wording"),
        other => panic!("expected a Note at 1, got {other:?}"),
    }
    clean(&root);
}

#[test]
fn identical_note_text_has_distinct_ids() {
    let root = tmp("distinct");
    let mut n = nb("default");
    assert!(n.add_note("same words"));
    assert!(n.add_note("same words"));

    let a = n.note_id(0).unwrap().to_string();
    let b = n.note_id(1).unwrap().to_string();
    assert_ne!(a, b, "two equal texts are two different objects");

    n.save(&root).expect("save");
    let back = Notebook::load(&root, "default");
    assert_ne!(
        back.note_id(0),
        back.note_id(1),
        "and they stay distinct on disk and after restart"
    );
    clean(&root);
}

#[test]
fn legacy_unkeyed_note_loads_and_gains_id_on_save() {
    let root = tmp("legacy-key");
    let p = notebook_path(&root, "default");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        r#"{
  "id": "default",
  "cells": [
    {"kind": "ref", "id": "file:old.rs"},
    {"kind": "note", "text": "from before identity"}
  ]
}"#,
    )
    .unwrap();

    // The legacy cell loads preserved and still unkeyed — a
    // read does not mutate.
    let mut n = Notebook::load(&root, "default");
    assert!(
        matches!(&n.cells[1], Cell::Note { id: None, .. }),
        "an unkeyed note must load as None, not invent an id"
    );
    assert_eq!(n.note_id(1), None);

    // The migration happens on the save path: the id is
    // assigned when it becomes durable, and the in-memory
    // copy sees it too.
    n.save(&root).expect("save");
    let assigned = n
        .note_id(1)
        .map(|s| s.to_string())
        .expect("save keys the note");

    let back = Notebook::load(&root, "default");
    assert_eq!(
        back.note_id(1),
        Some(assigned.as_str()),
        "the assigned id persists and reloads stable"
    );
    assert!(
        matches!(&back.cells[0], Cell::Ref { .. }),
        "only notes were keyed; the ref keeps its shape"
    );

    clean(&root);
}

#[test]
fn move_cell_and_swap_cells_reorder_within_bounds() {
    let mut n = nb("default");
    assert!(n.pin("file:a.rs"));
    assert!(n.add_note("note"));
    assert!(n.pin("file:b.rs"));

    assert!(n.move_cell(0, 2), "move in bounds");
    assert_eq!(
        n.cells[2].object_id(),
        Some("file:a.rs"),
        "the moved cell landed at the target position"
    );
    assert_eq!(
        n.cells[1].object_id(),
        Some("file:b.rs"),
        "the cells between shifted to close the gap"
    );

    assert!(n.swap_cells(0, 1), "swap in bounds");
    assert!(
        matches!(&n.cells[1], Cell::Note { .. }),
        "the swap exchanged the cells"
    );
    assert_eq!(n.cells[0].object_id(), Some("file:b.rs"));

    assert!(!n.move_cell(3, 0), "from out of range is refused");
    assert!(!n.move_cell(0, 3), "to out of range is refused");
    assert!(!n.swap_cells(0, 3), "swap out of range is refused");
    assert_eq!(n.cells.len(), 3, "a refused move or swap changes nothing");
}

// --- S3: notebook listing and the pure reorder helper -----------------------

#[test]
fn reorder_roundtrips_and_refuses_out_of_bounds() {
    let mut n = nb("default");
    assert!(n.pin("file:a.rs"));
    assert!(n.add_note("middle"));
    assert!(n.pin("file:c.rs"));

    assert!(reorder(&mut n.cells, 0, 2), "forward move");
    let order: Vec<Option<&str>> = n.cells.iter().map(|c| c.object_id()).collect();
    assert_eq!(order, vec![None, Some("file:c.rs"), Some("file:a.rs")]);
    assert!(reorder(&mut n.cells, 2, 0), "the inverse move");
    let order: Vec<Option<&str>> = n.cells.iter().map(|c| c.object_id()).collect();
    assert_eq!(order, vec![Some("file:a.rs"), None, Some("file:c.rs")]);

    assert!(!reorder(&mut n.cells, 3, 0));
    assert!(!reorder(&mut n.cells, 0, 3));
    assert_eq!(n.cells.len(), 3, "refusals change nothing");
}

#[test]
fn list_notebooks_returns_valid_ids_sorted_and_skips_the_rest() {
    let root = tmp("list");
    let redirected = tmp("list-redirect");
    let env = physis_config::env::from_pairs([(
        physis_store::STORE_DIR_ENV,
        redirected.to_str().unwrap(),
    )]);
    for id in ["zeta", "alpha", "alpha"] {
        let mut n = nb(id);
        n.add_note("x");
        n.save_with(&root, &env).expect("save");
    }
    let dir = physis_store::StorePaths::for_tree_with(&root, &env).notebooks_dir();
    // Names that must be filtered out: no .json suffix, invalid id, a dir.
    std::fs::write(dir.join("notes.txt"), "{}").unwrap();
    std::fs::write(dir.join("bad id.json"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("sub.json")).unwrap();

    let listed = list_notebooks_with(&root, &env);
    assert_eq!(listed, vec!["alpha".to_string(), "zeta".to_string()]);

    clean(&root);
    clean(&redirected);
}

// --- S15: runnable steps ---------------------------------------------------

#[test]
fn step_cells_are_additive_roundtrip_and_reorder() {
    let root = tmp("steps");
    let mut n = nb("default");
    assert!(n.add_step("what depends on symbol:src/lib.rs::queue"));
    assert!(n.add_note("after the probe"));
    assert!(n.add_step("state of file:src/lib.rs"));
    assert_eq!(
        n.steps(),
        vec![
            "what depends on symbol:src/lib.rs::queue",
            "state of file:src/lib.rs"
        ],
        "steps come back in cell order"
    );
    // [step A, note, step B] → move A past both → [note, step B, step A]
    assert!(n.move_cell(0, 2), "a step is a normal cell for reordering");
    assert_eq!(
        n.steps(),
        vec![
            "state of file:src/lib.rs",
            "what depends on symbol:src/lib.rs::queue"
        ],
        "reordering moves the run order with the cells"
    );
    n.save(&root).expect("save");
    let back = Notebook::load(&root, "default");
    assert_eq!(back.cells, n.cells, "step cells survive JSON");
    assert_eq!(back.steps(), n.steps());
    clean(&root);
}

#[test]
fn add_step_refuses_empty_and_over_limit() {
    let mut n = nb("default");
    assert!(!n.add_step("   "), "an empty program is refused");
    assert!(
        !n.add_step(&"x".repeat(MAX_PROGRAM_CHARS + 1)),
        "an over-long program is refused"
    );
    assert!(n.add_step("state of file:src/lib.rs"));
    assert_eq!(n.steps().len(), 1);
}

#[test]
fn validate_flags_an_empty_step_program() {
    let mut n = nb("default");
    n.cells.push(Cell::Step {
        program: "  ".into(),
        note: None,
    });
    let errs = validate(&n).expect_err("must be rejected");
    assert!(
        errs.iter().any(|e| e.contains("empty step program")),
        "{errs:?}"
    );
}

#[test]
fn a_legacy_notebook_still_loads_without_steps() {
    let root = tmp("legacy-nostep");
    let mut n = nb("default");
    assert!(n.pin("file:src/lib.rs"));
    assert!(n.add_note("only ref and note"));
    n.save(&root).expect("save");
    let back = Notebook::load(&root, "default");
    assert!(back.steps().is_empty(), "no steps invented on load");
    assert_eq!(back.cells.len(), 2);
    clean(&root);
}

#[test]
fn the_last_selection_persists_atomically_and_falls_back_to_default() {
    let root = tmp("selection");
    // Nothing recorded yet: the default.
    assert_eq!(last_selection(&root), "default");
    // A selection is recorded and read back.
    set_last_selection(&root, "work").expect("record work");
    assert_eq!(last_selection(&root), "work");
    // The write is atomic: no temp file survives beside the selection.
    let selected = selection_path_with(&root, &physis_config::env::system());
    assert!(selected.exists());
    assert!(
        !selected.parent().unwrap().read_dir().unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("physis-tmp")),
        "no temp file survives the atomic rename"
    );
    // An invalid id is refused by name and records nothing.
    let err = set_last_selection(&root, "../escape").expect_err("an invalid id is refused");
    assert!(err.to_string().contains("letters, digits"), "{err}");
    assert_eq!(
        last_selection(&root),
        "work",
        "a refused selection changes nothing"
    );
    // A corrupt selection file falls back to default instead of breaking load.
    std::fs::write(&selected, "../../nope\n").unwrap();
    assert_eq!(last_selection(&root), "default");
    clean(&root);
}
