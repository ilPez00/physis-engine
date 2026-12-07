//! Notebook composition surface (Demonstration C): marking two cells,
//! deterministic operation discovery, and the confirmed merge/link actions
//! with their provenance observations.

use crate::app::Hud;
use crate::event::handle_key;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn temp_tree(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "physis-nb-compose-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.rs"), "//! parser budget\npub fn a() {}\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "//! parser overflow\npub fn b() {}\n").unwrap();
    physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default()).unwrap();
    dir
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn marked_hud(name: &str) -> Hud {
    let root = temp_tree(name);
    let mut hud = Hud::load(&root, String::new()).unwrap();
    hud.tab = 15;
    assert!(hud.nb.add_note("parser budget see file:src/a.rs"));
    assert!(hud.nb.add_note("parser overflow see file:src/b.rs"));
    handle_key(&mut hud, key(' '));
    handle_key(&mut hud, key('j'));
    handle_key(&mut hud, key(' '));
    hud
}

#[test]
fn space_marks_two_cells_and_c_discovers_operations() {
    let mut hud = marked_hud("basic");
    assert_eq!(hud.nb_marks, vec![0, 1]);
    assert!(handle_key(&mut hud, key('c')));
    let r = hud.compose_report.as_ref().expect("report discovered");
    assert!(
        r.lexical.shared.contains(&"parser".to_string()),
        "shared: {:?}",
        r.lexical.shared
    );
    assert!(r.ops.iter().any(|o| o.id == "merge" && o.mutates));
    assert!(
        hud.nb_status.contains("compose cell 0 × cell 1"),
        "status: {}",
        hud.nb_status
    );
}

#[test]
fn selection_is_capped_at_two_and_space_unmarks() {
    let root = temp_tree("cap");
    let mut hud = Hud::load(&root, String::new()).unwrap();
    hud.tab = 15;
    hud.nb.add_note("one");
    hud.nb.add_note("two");
    hud.nb.add_note("three");
    for _ in 0..3 {
        handle_key(&mut hud, key(' '));
        handle_key(&mut hud, key('j'));
    }
    assert_eq!(hud.nb_marks, vec![0, 1], "third mark refused");
    assert!(hud.nb_status.contains("full"), "status: {}", hud.nb_status);
    // Unmark the first and the free slot opens.
    hud.nb_sel = 0;
    handle_key(&mut hud, key(' '));
    assert_eq!(hud.nb_marks, vec![1]);
    hud.nb_sel = 2;
    handle_key(&mut hud, key(' '));
    assert_eq!(hud.nb_marks, vec![1, 2]);
}

#[test]
fn compose_refuses_with_fewer_than_two_marks() {
    let root = temp_tree("one-mark");
    let mut hud = Hud::load(&root, String::new()).unwrap();
    hud.tab = 15;
    hud.nb.add_note("see file:src/a.rs");
    handle_key(&mut hud, key(' '));
    handle_key(&mut hud, key('c'));
    assert!(hud.compose_report.is_none());
    assert!(
        hud.nb_status.contains("needs 2"),
        "status: {}",
        hud.nb_status
    );
}

#[test]
fn merge_requires_second_press_and_records_provenance() {
    let mut hud = marked_hud("merge");
    handle_key(&mut hud, key('c'));
    let before = hud.nb.cells.len();
    handle_key(&mut hud, key('m'));
    assert_eq!(hud.compose_pending, Some("merge"), "first press arms only");
    assert_eq!(hud.nb.cells.len(), before, "no write before confirmation");
    handle_key(&mut hud, key('m'));
    assert_eq!(hud.compose_pending, None);
    assert_eq!(hud.nb.cells.len(), before + 1, "one merged note appended");
    assert!(
        hud.nb_status.contains("merged cell 0 + cell 1"),
        "status: {}",
        hud.nb_status
    );
    let paths = physis_store::StorePaths::for_tree(&hud.root);
    let (obs, _torn) = physis_store::load_observations(&paths.observations());
    assert!(
        obs.iter()
            .any(|o| o.source.0 == "notebook" && o.subject == "merge|cell 0|cell 1"),
        "provenance observation missing"
    );
}

#[test]
fn link_records_provenance_without_changing_the_notebook() {
    let mut hud = marked_hud("link");
    handle_key(&mut hud, key('c'));
    let before = hud.nb.cells.len();
    handle_key(&mut hud, key('g'));
    handle_key(&mut hud, key('g'));
    assert_eq!(hud.nb.cells.len(), before, "link does not mutate cells");
    assert!(
        hud.nb_status.contains("linked cell 0 and cell 1"),
        "status: {}",
        hud.nb_status
    );
    let paths = physis_store::StorePaths::for_tree(&hud.root);
    let (obs, _torn) = physis_store::load_observations(&paths.observations());
    assert!(obs
        .iter()
        .any(|o| o.source.0 == "notebook" && o.subject == "link|cell 0|cell 1"));
}

#[test]
fn deleting_a_marked_cell_purges_and_reindexes_the_selection() {
    let mut hud = marked_hud("delete");
    hud.nb_sel = 0;
    handle_key(&mut hud, key('x')); // arm
    handle_key(&mut hud, key('x')); // confirm
    assert_eq!(hud.nb_marks, vec![0], "mark 1 shifts down to 0");
    assert!(hud.compose_report.is_none());
    assert_eq!(hud.nb.cells.len(), 1);
}

#[test]
fn two_notes_on_one_object_collapse_to_revision_compare() {
    let root = temp_tree("same-object");
    let mut hud = Hud::load(&root, String::new()).unwrap();
    hud.tab = 15;
    hud.nb.add_note("first see file:src/a.rs");
    hud.nb.add_note("second see file:src/a.rs");
    handle_key(&mut hud, key(' '));
    handle_key(&mut hud, key('j'));
    handle_key(&mut hud, key(' '));
    handle_key(&mut hud, key('c'));
    let r = hud.compose_report.as_ref().unwrap();
    assert!(r.same_object);
    let ids: Vec<&str> = r.ops.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, vec!["compare_revisions", "inspect"]);
    assert!(r.ops.iter().all(|o| !o.mutates));
}
