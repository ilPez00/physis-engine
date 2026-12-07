//! Editor: the write loop, key routing, and staged saves.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use crate::app::{spine_telemetry, Hud, SpineTelemetry};

mod editor_loop_tests {
    use super::Hud;

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-editor-loop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/scratch/src")).unwrap();
        std::fs::write(
            dir.join("crates/scratch/Cargo.toml"),
            "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("crates/scratch/src/lib.rs"), "pub fn a() {}\n").unwrap();
        dir
    }

    #[test]
    fn graph_editor_write_observe_graph_roundtrip() {
        let root = temp_tree("roundtrip");
        // A fresh tree has an empty store: observe it first, exactly as
        // `physis observe` does, so the world exists before the loop starts.
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("observe temp tree");
        let mut hud = Hud::load(&root, "lib.rs".to_string()).expect("temp tree loads");
        let id = "file:crates/scratch/src/lib.rs";
        assert!(
            hud.rt.snap.entities.contains_key(id),
            "world has the file entity"
        );

        // focus the object, exactly as a search or graph selection would
        hud.focus.set(physis_kernel::EntityId(id.to_string()));
        let focus_before = hud.focus.current.clone();

        // open the editor on the focused object (the :edit path)
        hud.editor = physis_editor::Editor::open(&hud.root, id).expect("editor opens");
        assert!(hud.editor.buffer.contains("pub fn a"));

        // change and stage
        hud.editor.insert_char('x');
        let (_, rec) = hud.editor.stage_or_save(&hud.root, &hud.rt);
        assert!(rec.is_none(), "first Enter stages only");

        // confirm: write through the canonical path
        let (msg, rec) = hud.editor.stage_or_save(&hud.root, &hud.rt);
        let rec = rec.expect("second Enter writes");
        assert!(msg.contains("wrote"), "got: {msg}");

        // re-observe the world (what event.rs does after a receipt)
        let obs_before = hud.rt.snap.observations.len();
        hud.rt = physis_runtime::Runtime::load(&root).expect("reload");
        assert!(
            hud.rt.snap.observations.len() >= obs_before,
            "write must not shrink the observation log"
        );
        assert!(rec.bytes_written > 0);

        // graph refresh: the file is still a world entity, the focus is
        // unchanged, and the new content is on disk.
        assert!(
            hud.rt.snap.entities.contains_key(id),
            "file still in the graph after write"
        );
        assert_eq!(
            hud.focus.current, focus_before,
            "focus survives the write loop"
        );
        let disk = std::fs::read_to_string(root.join("crates/scratch/src/lib.rs")).unwrap();
        assert!(disk.ends_with('x'), "written content is on disk: {disk:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn path_escape_is_refused_at_the_editor_boundary() {
        let root = temp_tree("escape");
        let hud = Hud::load(&root, String::new()).expect("temp tree loads");
        assert!(physis_editor::Editor::open(&hud.root, "file:../../../etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}

mod editor_key_tests {
    use super::Hud;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-editor-key-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "original\n").unwrap();
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .unwrap();
        dir
    }

    #[test]
    fn r_key_reloads_after_external_change() {
        let root = temp_tree("reload-key");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.editor = physis_editor::Editor::open(&hud.root, "file:src/lib.rs").unwrap();
        hud.tab = 17;
        hud.editor.insert_char('x');
        std::fs::write(root.join("src/lib.rs"), "external\n").unwrap();
        let handled = crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        );
        assert!(handled, "editor consumes r");
        assert_eq!(
            hud.editor.buffer, "external\n",
            "r picked up the external change"
        );
        assert!(!hud.editor.dirty);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn q_still_quits_while_editor_open_in_normal_mode_and_inserts_in_insert_mode() {
        let root = temp_tree("q-key");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.editor = physis_editor::Editor::open(&hud.root, "file:src/lib.rs").unwrap();
        hud.tab = 17;
        // Normal mode: q is not consumed → global quit binding sees it.
        assert!(!crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
        ));
        // Insert mode: q inserts text and is consumed.
        crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        );
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
        ));
        assert!(hud.editor.buffer.contains('q'), "q inserted in insert mode");
        let _ = std::fs::remove_dir_all(&root);
    }
}

mod editor_event_tests {
    use super::{spine_telemetry, Hud};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-ed-events-{name}-{}", std::process::id()));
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
    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    #[test]
    fn edit_verb_opens_the_focused_file_in_the_editor_tab() {
        let root = temp_tree("open");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        hud.tab = 1;
        hud.search_query = ":edit".into();
        assert!(crate::event::handle_key(&mut hud, enter()));
        assert_eq!(hud.tab, 17, "editor opens on its tab");
        assert_eq!(hud.editor.id.as_deref(), Some("file:src/lib.rs"));
        assert!(
            hud.editor.buffer.contains("pub fn a"),
            "buffer holds the file"
        );
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some("file:src/lib.rs"),
            "opening the editor must not move focus"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_verb_refuses_non_file_focus_cleanly() {
        let root = temp_tree("refuse");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("package:demo".into()));
        hud.tab = 1;
        hud.search_query = ":edit".into();
        crate::event::handle_key(&mut hud, enter());
        assert_ne!(hud.tab, 17, "no editor for a package");
        assert!(
            hud.magic_status
                .as_deref()
                .unwrap_or("")
                .contains("not a file"),
            "status explains, got: {:?}",
            hud.magic_status
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_enter_write_through_the_event_handler_refreshes_the_world() {
        let root = temp_tree("write");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:src/lib.rs".into()));
        hud.editor = physis_editor::Editor::open(&hud.root, "file:src/lib.rs").unwrap();
        hud.tab = 17;
        // insert mode, type "new"
        crate::event::handle_key(&mut hud, key('i'));
        for c in "new".chars() {
            crate::event::handle_key(&mut hud, key(c));
        }
        assert!(hud.editor.dirty);
        let disk_before = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();

        // first Enter: stage only
        crate::event::handle_key(&mut hud, enter());
        assert!(hud.editor.confirm, "first Enter stages");
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            disk_before,
            "staging must not write"
        );

        // second Enter: canonical write + world refresh, focus preserved
        crate::event::handle_key(&mut hud, enter());
        assert!(!hud.editor.dirty, "clean after write");
        let disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
        assert!(disk.contains("new"), "content on disk: {disk:?}");
        assert!(
            hud.rt.snap.entities.contains_key("file:src/lib.rs"),
            "world refreshed with the file still present"
        );
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some("file:src/lib.rs")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn spine_telemetry_counts_events_memory_and_observations() {
        use physis_kernel::Observation;
        let observations: Vec<Observation> = vec![
            Observation::new(String::from("process:abc"), String::from("file:a.rs")),
            Observation::new(String::from("memory"), String::from("entity:thing")),
            Observation::new(String::from("memory"), String::from("entity:other")),
            Observation::new(String::from("exec"), String::from("executor:mirrord")),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut o)| {
            o.seq = (i + 1) as u64;
            o
        })
        .collect();
        let snap = physis_query::build_snapshot(&observations, Some("t".into()), None);
        let t = spine_telemetry(&snap);
        assert_eq!(
            t,
            super::SpineTelemetry {
                event_seq_high: 4,
                observations: 4,
                memory_decisions: 2,
                executor: Some("mirrord".to_string()),
            }
        );
        // Stripped subject form: exec obs carries the routed executor verbatim.
        assert_eq!(t.executor.as_deref(), Some("mirrord"));
    }
}

mod editor_scope_tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn temp_tree(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "physis-editor-scope-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/scratch/src")).unwrap();
        std::fs::write(
            dir.join("crates/scratch/Cargo.toml"),
            "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/scratch/src/lib.rs"),
            "pub fn a() {}\npub fn b() {}\n",
        )
        .unwrap();
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .expect("observe temp tree");
        dir
    }

    #[test]
    fn hud_editor_shows_symbol_scope() {
        let root = temp_tree("scope");
        let ed = physis_editor::Editor::open_symbol(&root, "symbol:crates/scratch/src/lib.rs::a")
            .expect("symbol opens");
        let text = render_to_text(100, 30, |f| {
            let area = ratatui::layout::Rect::new(0, 0, 100, 30);
            physis_hud_module::HudModule::<()>::render(&ed, &(), area, f)
        });
        assert!(
            text.contains("symbol scope"),
            "buffer header names the symbol scope:\n{text}"
        );
        assert!(
            text.contains("symbol:crates/scratch/src/lib.rs::a"),
            "buffer header names the symbol id:\n{text}"
        );
        assert!(
            text.contains("write_symbol(crates/scratch/src/lib.rs::a)"),
            "status line names the write path:\n{text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn render_to_text(width: u16, height: u16, f: impl FnOnce(&mut ratatui::Frame)) -> String {
        let backend = TestBackend::new(width, height);
        let mut term = Terminal::new(backend).expect("terminal");
        term.draw(f).expect("draw");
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
}
