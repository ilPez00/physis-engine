mod surface {
    use crate::app::Hud;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    const POLICY: &str = "# Retirement policy\n\nEmployees may carry over five unused days.\n\
                          Carryover expires at the end of the first quarter of the following year.\n";
    const API: &str = "# API design notes\n\nWe chose cursor pagination over offset pagination\nbecause offsets drift when rows are deleted concurrently.\n";
    const ONCALL: &str =
        "# Oncall runbook\n\nPage the secondary after fifteen minutes of no acknowledgement.\n";

    /// git init and one commit, so file mtimes and the tree fingerprint are real
    /// rather than an artifact of a directory someone just created.
    fn init_git(root: &std::path::Path) {
        let run = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .expect("git runs")
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "--quiet"]);
        run(&["add", "-A"]);
        run(&[
            "-c",
            "user.email=docs@example.invalid",
            "-c",
            "user.name=docs",
            "commit",
            "--quiet",
            "-m",
            "corpus",
        ]);
    }

    fn corpus(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("physis-docs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("retirement-policy.md"), POLICY).unwrap();
        std::fs::write(dir.join("api-design.md"), API).unwrap();
        std::fs::write(dir.join("oncall.md"), ONCALL).unwrap();
        init_git(&dir);
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .unwrap();
        dir
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    /// Esc is its own key code. Sending it as `Char(ESC)` makes the editor insert
    /// a control character, which is a test that lies to itself.
    fn esc() -> KeyEvent {
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    }

    fn enter(hud: &mut Hud) {
        assert!(
            crate::event::handle_key(hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            "Enter must be handled"
        );
    }

    fn query(hud: &mut Hud, text: &str) {
        hud.open_input(text);
        enter(hud);
    }

    /// Step 1 — find a document by what it says, not by where it lives.
    #[test]
    fn a_document_is_findable_by_its_own_words() {
        let root = corpus("find");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        query(&mut hud, "floating");
        // "floating" appears only in the policy document's prose.
        query(&mut hud, "five unused days");
        assert!(
            hud.search_results
                .iter()
                .any(|r| r.entity_id == "file:retirement-policy.md"),
            "a phrase from a document body must find that document, got: {:?}",
            hud.search_results
                .iter()
                .map(|r| &r.entity_id)
                .collect::<Vec<_>>()
        );

        let mut other = Hud::load(&root, String::new()).unwrap();
        query(&mut other, "no acknowledgement");
        assert!(
            other
                .search_results
                .iter()
                .any(|r| r.entity_id == "file:oncall.md"),
            "each document is findable by its own content, got: {:?}",
            other
                .search_results
                .iter()
                .map(|r| &r.entity_id)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Step 2 — change a document's text, and have the change enter the world.
    #[test]
    fn a_document_can_be_edited_and_the_edit_needs_two_presses() {
        let root = corpus("edit");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.focus
            .set(physis_kernel::EntityId("file:retirement-policy.md".into()));
        query(&mut hud, ":edit");
        assert!(
            hud.editor.buffer.contains("carry over five"),
            "the editor must open the focused document, got: {}",
            hud.editor.status
        );

        // Save is Enter, and only while the editor tab owns the keyboard — both
        // facts the test has to respect or it is testing nothing.
        assert_eq!(hud.tab, 17, ":edit must move to the editor tab");
        let path = root.join("retirement-policy.md");
        let before = std::fs::read_to_string(&path).unwrap();
        enter(&mut hud);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "the first press stages a preview and writes nothing"
        );

        // Type it, rather than assigning the buffer: the editor tracks `dirty`
        // itself, and a test that reaches past its API is testing nothing.
        let amendment = "Amended: carryover is capped at three days.";
        crate::event::handle_key(&mut hud, key('i'));
        assert!(hud.editor.insert_mode, "i must enter insert mode");
        for c in amendment.chars() {
            crate::event::handle_key(&mut hud, key(c));
        }
        crate::event::handle_key(&mut hud, esc());
        assert!(!hud.editor.insert_mode, "Esc must leave insert mode");

        enter(&mut hud);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "and the first press on a real edit still only stages"
        );
        enter(&mut hud);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(amendment),
            "the confirmed edit must reach the document, got:\n{written}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Step 3 — remember what a document is for, across a restart.
    #[test]
    fn a_document_can_be_pinned_with_a_goal_and_survives_a_reopen() {
        let root = corpus("remember");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 15;
        hud.focus
            .set(physis_kernel::EntityId("file:api-design.md".into()));
        crate::event::handle_key(&mut hud, key('n'));
        assert_eq!(
            hud.nb.cells.len(),
            1,
            "a document must be pinnable like any object"
        );

        query(&mut hud, ":nb goal choose cursor pagination over offsets");
        assert!(
            hud.nb
                .cells
                .iter()
                .any(|c| matches!(c, physis_notebook::Cell::Goal { .. })),
            "a goal must be settable with a document in focus: {:?}",
            hud.nb.cells
        );

        let reopened = Hud::load(&root, String::new()).unwrap();
        assert!(
            reopened
                .nb
                .cells
                .iter()
                .any(|c| matches!(c, physis_notebook::Cell::Goal { .. })),
            "the goal must survive a reopen, not live only in memory"
        );
        assert!(
            reopened
                .nb
                .cells
                .iter()
                .any(|c| c.object_id() == Some("file:api-design.md")),
            "and the pinned document must still be there"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Step 4 — the read path, which used to be empty.
    ///
    /// Measured 2026-10-05: a document's context packet was DEPENDS ON, USED BY,
    /// RELATED TESTS and RECENT CHANGES, all blank, with none of the prose — so
    /// "what does this policy say about X?" had nothing to answer from, while
    /// search already found the document by its own words. Retrieval worked and
    /// reading did not.
    ///
    /// The operator directed that this be fixed rather than left as a recorded
    /// gap, on the grounds that the commercial MCP boundary is their call and not
    /// a wall. Done additively: a document packet gains a bounded `document`
    /// section, and a code packet is byte-identical to before.
    #[test]
    fn a_documents_own_text_is_in_its_context_packet() {
        let root = corpus("context");
        let hud = Hud::load(&root, String::new()).unwrap();
        let packet = hud.rt.context("file:retirement-policy.md", 1200);
        assert!(
            packet
                .document
                .join("\n")
                .contains("carry over five unused days"),
            "the document's own sentences must reach its packet: {:?}",
            packet.document
        );
        assert!(
            packet.document.join("\n").contains("first quarter"),
            "including the sentence that answers the question: {:?}",
            packet.document
        );
        assert!(
            !packet.document_truncated,
            "a short document is not a truncated one"
        );

        // And the reverse, which is what keeps this additive: a source file gets
        // no document section, because its context is symbols and relations.
        let code = corpus("context-code");
        std::fs::create_dir_all(code.join("src")).unwrap();
        std::fs::write(code.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        let rt =
            physis_runtime::Runtime::observe(&code, &physis_discover::DiscoverConfig::default())
                .unwrap();
        assert!(
            rt.0.context("file:src/lib.rs", 1200).document.is_empty(),
            "code packets must be unchanged by this"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&code);
    }
}
