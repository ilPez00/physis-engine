//! Editor tests.
//!
//! Moved out of `lib.rs` when the editor became its own crate: buffer, cursor
//! and staging rules, exercised directly with no terminal and no `Hud`.

use super::*;

fn ed(text: &str) -> Editor {
    Editor {
        id: Some("file:scratch.txt".into()),
        scope: Some(EditScope::File {
            rel: PathBuf::from("scratch.txt"),
        }),
        original: text.to_string(),
        buffer: text.to_string(),
        cursor: text.len(),
        dirty: false,
        insert_mode: false,
        confirm: false,
        status: String::new(),
        diff_preview: None,
        loaded_hash: content_hash(text),
        undo_stack: Vec::new(),
    }
}

/// The regression: Left/Right moved by whole **bytes**, so on multibyte
/// text the cursor landed inside a code point and the next insert panicked
/// with "byte index is not a char boundary".
#[test]
fn char_movement_never_lands_inside_a_character() {
    let mut e = ed("héllo→");
    // Walk to the very start one character at a time.
    for expected in ["héllo", "héll", "hél", "hé", "h", ""] {
        e.move_cursor_char(-1);
        assert!(
            e.buffer.is_char_boundary(e.cursor),
            "cursor {} split a character in {expected:?}",
            e.cursor
        );
    }
    assert_eq!(e.cursor, 0);
    assert_eq!(e.buffer, "héllo→", "movement must not alter the buffer");

    // And back to the end.
    for _ in 0..6 {
        e.move_cursor_char(1);
        assert!(e.buffer.is_char_boundary(e.cursor));
    }
    assert_eq!(e.cursor, e.buffer.len());
}

#[test]
fn inserting_after_char_movement_over_multibyte_text_does_not_panic() {
    let mut e = ed("é→");
    e.move_cursor_char(-1); // before the arrow
    e.move_cursor_char(-1); // before the é
    e.insert_char('x');
    assert_eq!(e.buffer, "xé→");
}

#[test]
fn insert_snaps_to_a_boundary_even_if_the_cursor_was_corrupt() {
    // Defensive path: a cursor forced onto a non-boundary must not panic.
    let mut e = ed("é");
    e.cursor = 1; // inside the 2-byte é
    e.insert_char('x');
    assert_eq!(e.buffer, "xé", "snapped to the nearest boundary");
}

/// Up/Down moved by a hardcoded ±80 bytes, which is only a line for a file
/// whose lines are exactly 80 bytes.
#[test]
fn line_movement_walks_actual_lines() {
    let text = "aaaa\nbbbb\ncccc\n";
    assert_eq!(text.len(), 15);
    let mut e = ed(text);
    e.cursor = text.len(); // end, just past the final newline

    e.move_line(-1);
    assert_eq!(e.cursor, 10, "start of cccc");

    e.move_line(-1);
    assert_eq!(e.cursor, 5, "start of bbbb");

    e.move_line(-1);
    assert_eq!(e.cursor, 0, "start of aaaa");

    // Up at the first line clamps rather than underflowing.
    e.move_line(-1);
    assert_eq!(e.cursor, 0);

    // And back down, preserving the column.
    e.cursor = 2;
    e.move_line(1);
    assert_eq!(e.cursor, 7, "column 2 of bbbb");
    e.move_line(1);
    assert_eq!(e.cursor, 12, "column 2 of cccc");
    // Down at the last line clamps at the end.
    e.move_line(1);
    assert_eq!(e.cursor, text.len());
}

#[test]
fn line_movement_preserves_a_short_column_on_long_lines() {
    let text = "a-very-long-line-here\nshort\n";
    let short_at = text.find("short").unwrap();
    let mut e = ed(text);
    // Column 5 of the long line (start 0 + 5).
    e.cursor = 5;
    e.move_line(1);
    // "short" is 5 chars, so column 5 lands just past it, before the newline.
    assert_eq!(e.cursor, short_at + 5);
    assert_eq!(&text[e.cursor..], "\n");
}

#[test]
fn line_movement_over_multibyte_lines_stays_on_a_boundary() {
    let text = "héllo→\nsecond\n";
    let mut e = ed(text);
    e.cursor = text.find("second").unwrap();
    e.move_line(-1);
    assert!(text.is_char_boundary(e.cursor));
    e.move_line(1);
    assert!(text.is_char_boundary(e.cursor));
}
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn temp_tree(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-editor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    dir
}

#[test]
fn open_refuses_non_file_and_escape() {
    let root = temp_tree("open-refuse");
    assert!(
        Editor::open(&root, "symbol:x").is_err(),
        "only file ids open"
    );
    assert!(
        Editor::open(&root, "file:../secret").is_err(),
        "path escape refused"
    );
    assert!(Editor::open(&root, "file:src/lib.rs").is_ok());
}

#[test]
fn edits_mark_dirty_and_discard_restores() {
    let root = temp_tree("dirty");
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    assert!(!ed.dirty);
    ed.insert_char('x');
    assert!(ed.dirty, "editing marks dirty");
    ed.discard();
    assert!(!ed.dirty, "discard restores baseline");
    assert_eq!(ed.buffer, ed.original);
}

#[test]
fn editing_does_not_write_until_confirmed() {
    let root = temp_tree("no-write");
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    ed.insert_char('x');
    // No save call: the disk must be untouched. Rendering and editing are
    // not mutations.
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert_eq!(on_disk, "pub fn a() {}\n", "editing alone must not write");
    // First Enter stages only.
    let (msg, rec) = ed.stage_or_save(&root, &rt);
    assert!(rec.is_none(), "first Enter must not write");
    assert!(msg.contains("Enter again"), "got: {msg}");
    assert!(msg.contains("write_object"), "got: {msg}");
    assert_eq!(
        std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
        "pub fn a() {}\n"
    );
}

#[test]
fn confirmed_save_writes_through_runtime_and_reports_receipt() {
    let root = temp_tree("save");
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    ed.insert_char('n');
    ed.insert_char('e');
    ed.insert_char('w');
    let _ = ed.stage_or_save(&root, &rt);
    let (msg, rec) = ed.stage_or_save(&root, &rt);
    let rec = rec.expect("second Enter writes");
    assert!(msg.contains("wrote"), "got: {msg}");
    assert!(!ed.dirty, "clean after write");
    assert_eq!(
        ed.buffer, ed.original,
        "baseline updated to written content"
    );
    assert!(rec.bytes_written > 0);
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(on_disk.ends_with("new"), "content on disk: {on_disk:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn symbol_staging_names_the_symbol_write_path() {
    let root = temp_tree("sym-stage");
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() -> u8 {\n    1\n}\n",
    )
    .unwrap();
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open_symbol(&root, "symbol:src/lib.rs::alpha").unwrap();
    ed.buffer = "pub fn alpha() -> u8 {\n    2\n}\n".to_string();
    ed.dirty = true;
    let (msg, rec) = ed.stage_or_save(&root, &rt);
    assert!(rec.is_none(), "first Enter must not write");
    assert!(msg.contains("Enter again"), "got: {msg}");
    assert!(msg.contains("write_symbol"), "got: {msg}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stale_write_is_refused_not_overwritten() {
    let root = temp_tree("stale");
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    ed.insert_char('x');
    // External change after open.
    std::fs::write(root.join("src/lib.rs"), "externally changed\n").unwrap();
    let _ = ed.stage_or_save(&root, &rt);
    let (msg, rec) = ed.stage_or_save(&root, &rt);
    assert!(rec.is_none(), "stale write must not happen");
    assert!(msg.contains("changed on disk"), "got: {msg}");
    assert_eq!(
        std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
        "externally changed\n",
        "the external content is what stays on disk"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reload_picks_up_external_change() {
    let root = temp_tree("reload");
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    std::fs::write(root.join("src/lib.rs"), "fresh\n").unwrap();
    ed.reload(&root);
    assert_eq!(ed.buffer, "fresh\n");
    assert!(!ed.dirty);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn undo_restores_edits_and_never_touches_disk() {
    let root = temp_tree("undo");
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    let disk_before = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    ed.insert_char('x');
    ed.insert_char('y');
    assert_eq!(ed.undo_stack.len(), 2);
    assert_eq!(ed.undo(), "undo (1 left)");
    assert!(
        ed.buffer.ends_with('x') && !ed.buffer.ends_with("xy"),
        "one step back"
    );
    assert_eq!(ed.undo(), "undo (0 left)");
    assert_eq!(ed.buffer, ed.original, "two steps back to the baseline");
    assert!(!ed.dirty, "dirty recomputed from the buffer, not assumed");
    assert_eq!(
        ed.undo(),
        "nothing to undo",
        "empty stack is an honest no-op"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
        disk_before,
        "undo must never write"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn undo_is_bounded_and_cleared_by_save() {
    let root = temp_tree("undo-cap");
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    for _ in 0..(UNDO_CAP + 25) {
        ed.insert_char('z');
    }
    assert_eq!(ed.undo_stack.len(), UNDO_CAP, "stack is capped");
    // Save clears history: undo must not silently walk back past a write.
    let _ = ed.stage_or_save(&root, &rt);
    let (_, rec) = ed.stage_or_save(&root, &rt);
    assert!(rec.is_some(), "the write happened");
    assert!(
        ed.undo_stack.is_empty(),
        "history is not valid across a canonical write"
    );
    assert_eq!(ed.undo(), "nothing to undo");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn u_key_undoes_only_in_normal_mode() {
    let root = temp_tree("undo-key");
    let mut ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    // insert mode: u is text
    ed.insert_mode = true;
    assert!(ed.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)));
    assert!(ed.buffer.ends_with('u'), "in insert mode u is a character");
    // normal mode: u undoes
    ed.insert_mode = false;
    assert!(ed.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)));
    assert!(!ed.buffer.ends_with('u'), "in normal mode u undoes it");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn report_is_deterministic() {
    let root = temp_tree("report");
    let ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    assert_eq!(ed.report(), ed.report());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn symbol_scope_buffer_holds_only_the_symbol() {
    // Two functions defined; opening one symbol must load exactly its bytes.
    let root = temp_tree("sym-buffer");
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    alpha() + 1\n}\n",
    )
    .unwrap();
    let ed = Editor::open_symbol(&root, "symbol:src/lib.rs::beta").unwrap();
    assert_eq!(
        ed.buffer, "pub fn beta() -> u8 {\n    alpha() + 1\n}",
        "symbol buffer must contain exactly its own definition"
    );
    assert!(
        !ed.buffer.contains("pub fn alpha"),
        "neighbouring symbol not inside buffer"
    );
    assert_eq!(
        ed.buffer, ed.original,
        "baseline equals the symbol's own bytes"
    );
    assert!(matches!(
        ed.scope,
        Some(EditScope::Symbol { name, .. }) if name == "beta"
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn symbol_scope_save_leaves_surrounding_bytes_identical() {
    let root = temp_tree("sym-save");
    let file = "pub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    alpha() + 1\n}\n";
    std::fs::write(root.join("src/lib.rs"), file).unwrap();
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let mut ed = Editor::open_symbol(&root, "symbol:src/lib.rs::beta").unwrap();
    ed.buffer = "pub fn beta() -> u8 {\n    2\n}\n".to_string();
    ed.dirty = true;
    ed.confirm = true;
    let (_msg, rec) = ed.stage_or_save(&root, &rt);
    let rec = rec.expect("symbol save writes");
    assert!(rec.bytes_written > 0);
    // Surrounding bytes must be untouched: alpha's definition intact.
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let span = physis_discover::symbol_span("src/lib.rs", file, "beta").unwrap();
    assert_eq!(
        on_disk,
        format!("{}{}{}", &file[..span.start], ed.buffer, &file[span.end..])
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn symbol_scope_refuses_unknown_symbol() {
    let root = temp_tree("sym-missing");
    std::fs::write(root.join("src/lib.rs"), "pub fn alpha() -> u8 {}\n").unwrap();
    let err = Editor::open_symbol(&root, "symbol:src/lib.rs::nope");
    assert!(err.is_err(), "unknown symbol must not open");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn symbol_scope_refuses_a_file_that_moved() {
    let root = temp_tree("sym-move");
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() -> u8 {\n    1\n}\n",
    )
    .unwrap();
    let mut ed = Editor::open_symbol(&root, "symbol:src/lib.rs::alpha").unwrap();
    ed.buffer = "pub fn alpha() -> u8 { 3 }".into();
    ed.dirty = true;
    // Change the file under the open symbol.
    std::fs::write(root.join("src/lib.rs"), "pub fn beta() -> u8 {\n    2\n}\n").unwrap();
    ed.confirm = true;
    let (msg, rec) = ed.stage_or_save(&root, &rt_helper(&root));
    assert!(rec.is_none(), "stale symbol write must be refused");
    assert!(
        msg.contains("refused") && msg.contains("`r` reload"),
        "{msg}"
    );
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert_eq!(
        on_disk, "pub fn beta() -> u8 {\n    2\n}\n",
        "file stays as moved"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn file_scope_behaviour_is_unchanged() {
    let root = temp_tree("file-scope");
    std::fs::write(root.join("src/lib.rs"), "pub fn alpha() -> u8 {}\n").unwrap();
    let rt = physis_runtime::Runtime::load(&root).unwrap();
    let ed = Editor::open(&root, "file:src/lib.rs").unwrap();
    assert!(matches!(ed.scope, Some(EditScope::File { .. })));
    let _ = std::fs::remove_dir_all(&root);
    let _ = rt;
}

fn rt_helper(root: &Path) -> physis_runtime::Runtime {
    physis_runtime::Runtime::load(root).unwrap()
}

#[test]
fn symbol_scope_refuses_reads_outside_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("secret.rs");
    std::fs::write(&outside, "pub fn secret() {}\n").unwrap();
    for id in [
        "symbol:../secret.rs::secret".to_string(),
        format!("symbol:{}::secret", outside.display()),
    ] {
        assert!(
            Editor::open_symbol(&root, &id).is_err(),
            "outside read accepted: {id}"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link.rs")).unwrap();
        assert!(
            Editor::open_symbol(&root, "symbol:link.rs::secret").is_err(),
            "symlink read escaped the workspace"
        );
    }
}

#[cfg(unix)]
#[test]
fn symbol_scope_parses_the_same_path_separator_as_runtime() {
    let root = temp_tree("symbol-path-separator");
    std::fs::write(root.join("src/a::b.rs"), "pub fn alpha() {}\n").unwrap();
    let editor = Editor::open_symbol(&root, "symbol:src/a::b.rs::alpha").unwrap();
    assert_eq!(editor.buffer, "pub fn alpha() {}");
}
