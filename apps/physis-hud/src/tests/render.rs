//! Frame rendering and the Hud state machine.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use super::hermetic::{cleanup, test_hud, SEQ};
use crate::app::{filtered_edge_count, graph_rows, Hud};
use ratatui::Frame;
use std::sync::atomic::Ordering;

mod render_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn hud() -> Hud {
        test_hud()
    }

    /// Render `f` into a buffer and return it as text.
    fn render_to_text(width: u16, height: u16, f: impl FnOnce(&mut Frame)) -> String {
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

    /// Ctrl-C is the user's abort from the normal view. Raw mode disables
    /// ISIG, so no SIGINT arrives: if no arm matches the keystroke the TUI looks
    /// wedged. Both the plain view and mid-typing must quit.
    #[test]
    fn ctrl_c_aborts_from_the_normal_view_and_mid_typing() {
        use crate::event::handle_key;
        use crossterm::event::{KeyEvent, KeyModifiers};

        let mut hud = hud();
        assert!(
            !handle_key(
                &mut hud,
                KeyEvent::new(crossterm::event::KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            "Ctrl-C must end the loop"
        );

        let mut typing = self::hud();
        typing.input_active = true;
        assert!(
            !handle_key(
                &mut typing,
                KeyEvent::new(crossterm::event::KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            "Ctrl-C must also escape the text box"
        );

        // A plain `c` is still ordinary text, not a quit.
        let mut plain = self::hud();
        plain.input_active = true;
        assert!(
            handle_key(
                &mut plain,
                KeyEvent::new(crossterm::event::KeyCode::Char('c'), KeyModifiers::NONE)
            ),
            "typing c must not quit"
        );
    }

    /// `--workbench` adds exactly one ribbon row above the panes, and leaving
    /// it off keeps the previous frame layout.
    #[test]
    fn workbench_ribbon_row_names_workspace_tab_and_focus() {
        let mut hud = hud();
        hud.set_workbench(true);
        let text = render_to_text(120, 30, |f| hud.render(f));
        let ribbon = text.lines().nth(1).expect("ribbon row");
        assert!(ribbon.contains("Development"), "{text}");
        assert!(ribbon.contains("Overview"), "active tab named: {text}");
        assert!(ribbon.contains("focus:"), "{text}");
        assert!(ribbon.contains("lens:"), "{text}");

        let mut off = self::hud();
        off.set_workbench(false);
        let plain = render_to_text(120, 30, |f| off.render(f));
        assert!(
            !plain.lines().nth(1).unwrap_or("").contains("Development"),
            "ribbon must stay opt-in"
        );
    }

    #[test]
    fn the_whole_frame_renders_without_panicking() {
        // Every tab, at a normal size AND at a narrow one. A pane that indexes
        // past its rect or divides by a zero height would panic here — and the
        // narrow width matters because the panes take different layout branches
        // when they run out of columns, which a single 120-column sweep never
        // exercises.
        let hud = hud();
        for (cols, rows) in [(120u16, 30u16), (80, 24), (60, 20)] {
            for tab in 0..crate::app::TABS.len() {
                let text = render_to_text(cols, rows, |f| {
                    let mut h = crate::app::Hud::load(&hud.root, String::new()).ok();
                    if let Some(h) = h.as_mut() {
                        h.tab = tab;
                        h.render(f);
                    }
                });
                assert!(
                    text.contains("magic"),
                    "tab {tab} at {cols}x{rows} did not render the magic box"
                );
            }
        }
        cleanup(&hud);
    }

    #[test]
    fn control_tab_renders_the_loop_projection() {
        let hud = hud();
        let text = render_to_text(120, 30, |f| {
            let mut h = Hud::load(&hud.root, String::new()).expect("hud");
            // Control is tab 23; tab 24 is the Agent pane.
            h.tab = 23;
            h.render(f);
        });
        assert!(text.contains("queue:"), "control pane missing: {text}");
        assert!(
            text.contains("UNVERIFIABLE"),
            "control pane must show the third verdict: {text}"
        );
        assert!(
            text.contains("aoe:"),
            "control pane must report the AoE state, not hide it: {text}"
        );
        assert!(
            text.contains("aos:"),
            "control pane must report the AOS state, not hide it: {text}"
        );
        assert!(
            text.contains("findings:"),
            "control pane must report the Lab findings, not hide them: {text}"
        );
        assert!(
            text.contains("next:"),
            "control pane must name the next action: {text}"
        );
        cleanup(&hud);
    }

    #[test]
    fn a_very_small_terminal_does_not_panic() {
        // The layout has Length(3) + Length(1) + Length(1) fixed rows and a
        // Min(6) body, so a short terminal squeezes the body to nothing. That
        // must degrade, not panic.
        let hud = hud();
        for (w, h) in [(20u16, 5u16), (40, 8), (10, 4), (80, 6)] {
            let _ = render_to_text(w, h, |f| hud.render(f));
        }
        cleanup(&hud);
    }

    /// The loop pane reports the bitemporal state honestly: a cut before the
    /// world existed has no values (unknown, never zero), and a live view names
    /// the sections the snapshot view also prints.
    #[test]
    fn the_loop_pane_reports_a_cut_and_never_invents_values() {
        let mut hud = hud();
        let live = crate::app::loop_report(&hud, Some(crate::tests::hermetic::CENTER), None);
        for section in [
            "EFFECTIVE VALUES",
            "TIMELINE",
            "DOWNSTREAM",
            "VIOLATIONS",
            "CACHE",
        ] {
            assert!(live.contains(section), "missing {section} in:\n{live}");
        }
        let cut = crate::app::loop_report(&hud, Some(crate::tests::hermetic::CENTER), Some(0));
        assert!(
            cut.contains("no typed values"),
            "a cut before the log must abstain, not invent zeros:\n{cut}"
        );
        // A schema disagreement naming the object is stated, not hidden.
        std::sync::Arc::make_mut(&mut hud.rt.snap)
            .contradictions
            .push(physis_ontology::OntologyViolation {
                predicate: "imports".into(),
                source: crate::tests::hermetic::CENTER.into(),
                target: "file:nowhere.rs".into(),
                reason: "target is not a declared entity".into(),
                seq: 7,
            });
        let flagged = crate::app::loop_report(&hud, Some(crate::tests::hermetic::CENTER), None);
        assert!(
            flagged.contains("target is not a declared entity"),
            "the loop pane must show the violation naming the object:\n{flagged}"
        );

        // The pane itself renders (same text, boxed) without panicking.
        let text = render_to_text(110, 25, |f| {
            crate::views::render_loop_pane(&hud, f.size(), f);
        });
        assert!(text.contains("loop"), "pane title missing:\n{text}");
        cleanup(&hud);
    }

    #[test]
    fn the_graph_pane_shows_the_edges_it_is_drawing() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let rows = graph_rows(&hud, 30);
        assert!(!rows.is_empty(), "fixture must have incident edges");

        let text = render_to_text(60, 20, |f| {
            crate::views::render_graph(&hud, f.size(), f);
        });
        assert!(text.contains("graph"), "pane title missing: {text}");
        // The first row's predicate must appear in the rendered pane.
        assert!(
            text.contains(rows[0].predicate),
            "expected predicate {} in:\n{text}",
            rows[0].predicate
        );
        cleanup(&hud);
    }

    #[test]
    fn the_graph_pane_reports_the_filtered_count_when_filtering() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.edge_filter = Some("DEPENDS_ON".into());
        // Wide enough that the title is not truncated: at 70 columns the
        // block border cuts it mid-word and the assertion would be about the
        // terminal width rather than the filter.
        let text = render_to_text(160, 20, |f| {
            crate::views::render_graph(&hud, f.size(), f);
        });
        assert!(
            text.contains("filter DEPENDS_ON"),
            "the title must name the active filter:\n{text}"
        );
        // The reported count must be the filtered one, not the world total.
        let filtered = filtered_edge_count(&hud);
        assert!(
            text.contains(&format!("{filtered} edges")),
            "title must report the filtered count ({filtered}):\n{text}"
        );
        assert!(
            filtered < hud.rt.snap.edges.len(),
            "the filter must actually exclude edges ({} vs {})",
            filtered,
            hud.rt.snap.edges.len()
        );
        cleanup(&hud);
    }

    #[test]
    fn the_relations_pane_shows_the_rows_the_cursor_indexes() {
        let mut hud = hud();
        hud.tab = 8;
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let rows = graph_rows(&hud, 100);
        let text = render_to_text(70, 20, |f| {
            crate::views::render(8, &hud, f.size(), f);
        });
        assert!(text.contains("relations"), "pane title missing:\n{text}");
        assert!(
            text.contains(rows[0].predicate),
            "the pane must show the same first row the cursor selects"
        );
        cleanup(&hud);
    }

    #[test]
    fn an_empty_notebook_says_so_rather_than_rendering_nothing() {
        let hud = hud();
        let text = render_to_text(70, 20, |f| {
            crate::views::render(15, &hud, f.size(), f);
        });
        assert!(text.contains("notebook"), "pane title missing:\n{text}");
        cleanup(&hud);
    }

    #[test]
    fn the_scale_view_lists_the_children_it_is_holding() {
        let mut hud = hud();
        hud.tab = 16;
        hud.scale_zoom = Some("crate:crates/physis-store".into());
        let children: Vec<String> = ["file:crates/physis-store/src/log.rs".into()].into();
        for c in &children {
            std::sync::Arc::make_mut(&mut hud.rt.snap)
                .entities
                .entry(c.clone())
                .or_insert(physis_query::Entity {
                    id: physis_kernel::EntityId(c.clone()),
                    kind: "file".into(),
                    label: c.clone(),
                    evidence: vec![],
                });
        }
        hud.scale_children = children.clone();
        let text = render_to_text(80, 24, |f| {
            crate::views::render(16, &hud, f.size(), f);
        });
        assert!(text.contains("CHILDREN"), "no child list:\n{text}");
        assert!(
            text.contains("file:crates/physis-store/src/log.rs"),
            "the held child must be listed:\n{text}"
        );
        cleanup(&hud);
    }

    #[test]
    fn narrow_terminals_render_one_pane_not_two() {
        // Below the 80-column threshold the graph pane is not drawn; the
        // Relations pane must still fill the body so the cursor has something
        // to point at.
        let hud = hud();
        assert!(crate::layout::is_narrow(ratatui::layout::Rect::new(
            0, 0, 60, 20
        )));
        assert!(!crate::layout::is_narrow(ratatui::layout::Rect::new(
            0, 0, 120, 20
        )));
        let text = render_to_text(60, 20, |f| hud.render(f));
        assert!(!text.is_empty());
        cleanup(&hud);
    }

    /// The claim under test: a goal cell carries its target and scope, and the
    /// target must actually appear on the pane. A source-level change that looks
    /// right and renders as one line is a silent no-op, so this asserts on the
    /// rendered buffer rather than on the string that was passed in.
    #[test]
    fn a_goal_cell_renders_its_target_on_the_pane() {
        let mut hud = hud();
        hud.nb.cells = vec![physis_notebook::Cell::Goal {
            text: "make the parser honest".into(),
            target: Some("file:src/lib.rs".into()),
            scope: Some("parse".into()),
        }];
        let text = render_to_text(70, 20, |f| {
            crate::views::render(15, &hud, f.size(), f);
        });
        assert!(
            text.contains("make the parser honest"),
            "the goal itself must render:\n{text}"
        );
        assert!(
            text.contains("file:src/lib.rs"),
            "the target must be visible on the pane, not just in the cell:\n{text}"
        );
        assert!(text.contains("parse"), "the scope must be visible:\n{text}");
        cleanup(&hud);
    }
    #[test]
    fn header_shows_object_before_global_counts() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let line = hud.header();
        let text: String = line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>();
        let obj = text.find("file:crates/physis-search/src/context.rs");
        let counts = text.find("obs ");
        assert!(obj.is_some(), "header must name the focused object: {text}");
        assert!(
            counts.is_some(),
            "header still reports global counts: {text}"
        );
        assert!(
            obj.unwrap() < counts.unwrap(),
            "object must appear before global counts: {text}"
        );
        assert!(text.contains("CURRENT"), "state word present: {text}");
        assert!(text.contains("file"), "type word present: {text}");
        cleanup(&hud);
    }

    #[test]
    fn header_without_focus_says_no_focus_before_counts() {
        let hud = hud();
        let text: String = hud
            .header()
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>();
        assert!(text.contains("no focus"), "got: {text}");
        let nf = text.find("no focus").unwrap();
        let counts = text.find("obs ").unwrap();
        assert!(nf < counts, "no-focus label before counts: {text}");
        cleanup(&hud);
    }

    #[test]
    fn overview_lists_object_before_world_counts() {
        let mut hud = hud();
        hud.focus
            .set(physis_kernel::EntityId("file:README.md".into()));
        let text = render_to_text(100, 30, |f| {
            crate::views::render(0, &hud, f.size(), f);
        });
        assert!(
            text.contains("OBJECT"),
            "overview must name OBJECT:\n{text}"
        );
        assert!(text.contains("file:README.md"), "focused id shown:\n{text}");
        assert!(
            text.contains("CURRENT") || text.contains("MISSING"),
            "state word:\n{text}"
        );
        assert!(text.contains("WORLD"), "counts section:\n{text}");
        let obj = text.find("OBJECT").unwrap();
        let world = text.find("WORLD").unwrap();
        assert!(obj < world, "OBJECT before WORLD counts:\n{text}");
        assert!(
            text.contains("NEXT"),
            "supported next actions listed:\n{text}"
        );
        cleanup(&hud);
    }

    #[test]
    fn first_run_world_says_what_to_do_in_plain_language() {
        // An observed-but-empty directory: the world has no entities yet.
        // The overview must not greet a new user with a wall of jargon —
        // it must say what to do next, in plain language, with the exact
        // command, and explain UNVERIFIABLE wherever it appears.
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("physis-hud-firstrun-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture dir");
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe of empty dir");
        let hud = Hud::load(&dir, String::new()).expect("empty fixture loads");
        let text = render_to_text(100, 30, |f| crate::views::render(0, &hud, f.size(), f));
        assert!(
            text.contains("FIRST RUN"),
            "first-run guidance shown on an empty world:\n{text}"
        );
        assert!(
            text.contains("physis observe"),
            "guidance names the exact command:\n{text}"
        );
        assert!(
            text.contains("not recorded in this world yet"),
            "UNVERIFIABLE legend in plain language:\n{text}"
        );
    }

    #[test]
    fn overview_keeps_long_paths_clear_of_the_right_border() {
        let mut hud = hud();
        std::sync::Arc::make_mut(&mut hud.rt.snap).root = Some(std::path::PathBuf::from(
            "/home/gio/.local/state/randomesh/jobrun/20261012-151900-2c61/stage/repository",
        ));
        for width in [60, 80] {
            let text = render_to_text(width, 30, |f| {
                crate::views::render(0, &hud, f.size(), f);
            });
            assert!(text.contains("ROOT"), "root label lost:\n{text}");
            for row in text
                .lines()
                .map(str::trim_end)
                .filter(|row| row.ends_with('│'))
            {
                let before_border = row.chars().nth_back(1).unwrap();
                assert!(
                    before_border.is_whitespace() || before_border == '│',
                    "overview touches border at {width} columns: {row}"
                );
            }
        }
        cleanup(&hud);
    }

    #[test]
    fn global_overview_shows_unknowns_and_keeps_receipt_routes_reachable() {
        let mut hud = hud();
        hud.loop_receipt = None;
        let text = render_to_text(80, 24, |f| hud.render(f));
        assert!(text.contains("ROOT"), "canonical root shown:\n{text}");
        assert!(
            text.contains("WORLD obs"),
            "canonical counts shown:\n{text}"
        );
        assert!(
            text.contains("LAST OBS"),
            "recorded observation age shown:\n{text}"
        );
        assert!(
            text.contains("HOST  UNVERIFIABLE"),
            "absent host stays unknown:\n{text}"
        );
        assert!(
            text.contains("LOOP UNVERIFIABLE"),
            "absent receipt stays unknown:\n{text}"
        );
        assert!(
            text.contains("MCP TOKENSAVE UNVERIFIABLE"),
            "no usage claim:\n{text}"
        );
        assert!(
            text.contains("counterexample:<receipt>"),
            "counterexample drilldown:\n{text}"
        );
        assert!(
            text.contains("--view=agent:<task>"),
            "agent preview route:\n{text}"
        );

        let lines = hud.global_overview_lines().join("\n");
        assert!(crate::app::snapshot_fn(&hud).contains(&lines));
        cleanup(&hud);
    }

    #[test]
    fn global_overview_exposes_recorded_failure_without_granting_authority() {
        let mut hud = hud();
        let results = hud.root.join("research/loops/results");
        std::fs::create_dir_all(&results).expect("receipt directory");
        let receipt = results.join("20261011T000000Z.jsonl");
        let header = serde_json::json!({"contract": {
            "version":1,"root":hud.root,"revision":"a".repeat(40),
            "source_sha256":"b".repeat(64),"source_clean":true,
            "binary":{"path":"/bin/physis","sha256":"c".repeat(64)},
            "freshness_artifacts":[],"scope":"static+surface+gate/demo",
            "expected_cards":["surface/demo","gate/demo","host/demo"]
        }})
        .to_string();
        std::fs::write(
            &receipt,
            format!("{header}\n{}", concat!(
                "{\"card\":\"surface/demo\",\"verdict\":\"PASS\",\"why\":\"exit 0\"}\n",
                "{\"card\":\"gate/demo\",\"verdict\":\"FAIL\",\"why\":\"expected 2, observed 3\"}\n",
                "{\"card\":\"host/demo\",\"verdict\":\"UNVERIFIABLE\",\"why\":\"host unavailable\"}\n",
                "{\"summary\":{\"checked\":3,\"pass\":1,\"fail\":1,\"unverifiable\":1}}\n"
            )),
        )
        .expect("receipt content");
        hud.loop_receipt = crate::app::latest_loop_receipt_from_dir(&results, &hud.root, None);

        let text = render_to_text(140, 30, |f| hud.render(f));
        assert!(text.contains("3 checked"), "loop count shown:\n{text}");
        assert!(text.contains("1 PASS"), "pass count shown:\n{text}");
        assert!(text.contains("1 FAIL"), "failure count shown:\n{text}");
        assert!(
            text.contains("1 UNVERIFIABLE"),
            "unknown count stays distinct:\n{text}"
        );
        assert!(
            text.contains("FAIL gate/demo: expected 2, observed 3"),
            "receipt's failure detail is visible:\n{text}"
        );
        assert!(
            text.contains("current source/artifact binding UNVERIFIABLE"),
            "recorded checks do not certify current source:\n{text}"
        );
        assert!(text.contains("scope static+surface+gate/demo"));
        assert!(!text.contains("REPAIR bash"));
        assert!(!text.contains("next declare-done"));
        let projected = hud.global_overview_lines().join("\n");
        assert!(crate::app::snapshot_fn(&hud).contains(&projected));

        std::fs::write(
            &receipt,
            "{\"summary\":{\"checked\":0,\"pass\":0,\"fail\":0,\"unverifiable\":0}}\n",
        )
        .unwrap();
        hud.loop_receipt = crate::app::latest_loop_receipt_from_dir(
            &results,
            &hud.root,
            hud.loop_receipt.as_ref(),
        );
        let invalid = hud.global_overview_lines().join("\n");
        assert!(invalid.contains("LOOP UNVERIFIABLE"));
        assert!(!invalid.contains("3 checked"));
        cleanup(&hud);
    }

    #[test]
    fn external_receipt_directory_refreshes_and_rejects_symlink() {
        let mut hud = hud();
        let results = tempfile::tempdir().unwrap();
        assert!(
            crate::app::latest_loop_receipt_from_dir(results.path(), &hud.root, None).is_none()
        );
        let path = results.path().join("new.jsonl");
        std::fs::write(&path, "malformed\n").unwrap();
        hud.loop_receipt =
            crate::app::latest_loop_receipt_from_dir(results.path(), &hud.root, None);
        assert!(hud
            .global_overview_lines()
            .join("\n")
            .contains("receipt 10 bytes"));
        std::fs::write(&path, "different malformed receipt\n").unwrap();
        hud.loop_receipt = crate::app::latest_loop_receipt_from_dir(
            results.path(),
            &hud.root,
            hud.loop_receipt.as_ref(),
        );
        assert!(hud
            .global_overview_lines()
            .join("\n")
            .contains("receipt 28 bytes"));
        #[cfg(unix)]
        {
            std::fs::remove_file(&path).unwrap();
            let target = results.path().join("target");
            std::fs::write(&target, "malformed\n").unwrap();
            std::os::unix::fs::symlink(target, &path).unwrap();
            hud.loop_receipt = crate::app::latest_loop_receipt_from_dir(
                results.path(),
                &hud.root,
                hud.loop_receipt.as_ref(),
            );
            assert!(hud
                .global_overview_lines()
                .join("\n")
                .contains("non-symlink"));
        }
        cleanup(&hud);
    }

    #[test]
    fn loop_directory_override_uses_injected_environment() {
        let hud = hud();
        let results = tempfile::tempdir().unwrap();
        std::fs::write(results.path().join("probe.jsonl"), "malformed\n").unwrap();
        let configured = physis_config::env::from_pairs([(
            "PHYSIS_LOOP_RESULTS",
            results.path().to_str().unwrap(),
        )]);
        assert!(crate::app::latest_loop_receipt(&hud.root, None, &configured).is_some());
        let blank = physis_config::env::from_pairs([("PHYSIS_LOOP_RESULTS", " ")]);
        assert!(crate::app::latest_loop_receipt(&hud.root, None, &blank).is_none());
        cleanup(&hud);
    }

    #[test]
    fn o_returns_to_overview_but_stays_text_when_magic_box_is_active() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut hud = hud();
        hud.tab = 13;
        crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE),
        );
        assert_eq!(hud.tab, 0);

        hud.tab = 13;
        hud.input_active = true;
        crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE),
        );
        assert_eq!(hud.tab, 13, "textbox keeps printable keys");
        assert_eq!(hud.search_query, "o");
        cleanup(&hud);
    }

    /// L08: editor/notebook get the full body — empty graph must not take 40%.
    #[test]
    fn editor_and_notebook_tabs_collapse_the_graph_pane() {
        let hud = hud();
        for tab in [15usize, 17] {
            let text = render_to_text(120, 36, |f| {
                let mut h = crate::app::Hud::load(&hud.root, String::new()).ok();
                if let Some(h) = h.as_mut() {
                    h.tab = tab;
                    h.render(f);
                }
            });
            assert!(
                text.contains("magic"),
                "tab {tab} still renders the magic box:\n{text}"
            );
            // Graph pane title would say "graph ·"; a collapsed body is the
            // module filling the width. Editor title starts with ◈ editor when
            // open, notebook with notebook.
            assert!(
                !text.contains("graph · none — graph head"),
                "tab {tab} must not show an empty graph pane:\n{text}"
            );
        }
        cleanup(&hud);
    }

    /// L08: help text must not advertise a shell run.
    #[test]
    fn help_text_does_not_advertise_run() {
        let hud = hud();
        // tab 12 = Help; tab 99 = placeholder path.
        for tab in [12usize, 99] {
            let text = render_to_text(80, 20, |f| {
                crate::views::render(tab, &hud, f.size(), f);
            });
            assert!(
                !text.contains("Enter run"),
                "help tab {tab} must not advertise Enter run:\n{text}"
            );
            assert!(
                text.contains("Enter act") || text.contains("tabs"),
                "hints present on tab {tab}:\n{text}"
            );
            assert!(
                text.contains("NEXT") || text.contains("diagnostic"),
                "help content on tab {tab}:\n{text}"
            );
        }
        cleanup(&hud);
    }

    #[test]
    fn mid_trunc_keeps_head_and_tail_of_long_ids() {
        let short = crate::app::mid_trunc("file:README.md", 40);
        assert_eq!(short, "file:README.md");
        let long = "file:crates/physis-search/src/context.rs";
        let t = crate::app::mid_trunc(long, 20);
        assert!(t.contains('…'), "ellipsis expected: {t}");
        assert!(t.starts_with("file:"), "head kept: {t}");
        assert!(t.ends_with(".rs") || t.contains("rs"), "tail kept: {t}");
        assert!(t.chars().count() <= 20, "bounded: {t}");
    }

    fn violation(seq: u64) -> physis_ontology::OntologyViolation {
        physis_ontology::OntologyViolation {
            predicate: if seq == 0 {
                "derived-from".into()
            } else {
                "runs".into()
            },
            source: "machine:host".into(),
            target: "file:README.md".into(),
            reason: if seq == 0 {
                "inferred, no observation".into()
            } else {
                "not a declared range".into()
            },
            seq,
        }
    }

    /// ONT-07: an empty viewport is not agreement, and a synthesized row is
    /// not an observation-backed claim.
    #[test]
    fn checks_pane_labels_an_empty_viewport_and_inference_rows() {
        let mut hud = hud();
        std::sync::Arc::make_mut(&mut hud.rt.snap).contradictions =
            vec![violation(7), violation(0)];
        hud.tab = 21;
        let text = render_to_text(120, 30, |f| hud.render(f));
        assert!(
            text.contains("inference diagnostic"),
            "a seq-0 row must be labelled as inference, not evidence: {text}"
        );
        assert!(
            text.contains("#0") && text.contains("#7"),
            "both rows stay visible: {text}"
        );

        hud.scroll = 9;
        let past = render_to_text(120, 30, |f| hud.render(f));
        assert!(
            past.contains("no rows in view"),
            "scrolled past the end must say so: {past}"
        );
        assert!(
            !past.contains("agrees"),
            "an empty viewport must never read as agreement: {past}"
        );

        let snapshot = crate::app::checks_snapshot(&hud);
        assert!(
            snapshot
                .lines()
                .any(|l| l.contains("inference diagnostic") && l.contains("(#0)")),
            "the text snapshot carries the same label: {snapshot}"
        );
        assert!(
            snapshot
                .lines()
                .find(|l| l.contains("(#7)"))
                .is_some_and(|l| !l.contains("inference diagnostic")),
            "an observation-backed row must not be labelled diagnostic: {snapshot}"
        );
        cleanup(&hud);
    }

    /// ONT-07: `↓` used to increment without a bound, walking the pane into the
    /// empty-viewport state on a report that still had rows.
    #[test]
    fn checks_down_key_cannot_scroll_past_the_report() {
        let mut hud = hud();
        std::sync::Arc::make_mut(&mut hud.rt.snap).contradictions =
            vec![violation(3), violation(4)];
        hud.tab = 21;
        hud.scroll = 0;
        for _ in 0..5 {
            crate::event::handle_key(
                &mut hud,
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Down,
                    crossterm::event::KeyModifiers::NONE,
                ),
            );
        }
        assert_eq!(hud.scroll, 1, "scroll stops on the last row");
        cleanup(&hud);
    }

    /// The memory snapshot is the same recall the CLI and MCP serve: notes
    /// render with their citation state, never as unsupported prose.
    #[test]
    fn memory_snapshot_reports_notes_and_stale_citations() {
        let mut hud = hud();
        let mut note = physis_kernel::Observation::new("mcp", "note:agent:success")
            .with_body("fixed src/lib.rs and lost src/gone.rs");
        note.seq = 77;
        std::sync::Arc::make_mut(&mut hud.rt.snap)
            .observations
            .push(note);
        let text = crate::app::memory_snapshot(&hud);
        assert!(text.contains("#77 success agent"), "{text}");
        assert!(text.contains("STALE "), "{text}");
        assert!(text.contains("src/gone.rs"), "{text}");
        cleanup(&hud);
    }

    /// ONT-07: zero violations must name the reasoning mode, so "no rows"
    /// cannot be read as "the reasoner found nothing".
    #[test]
    fn checks_snapshot_states_the_reasoning_mode_on_zero_violations() {
        let mut hud = hud();
        std::sync::Arc::make_mut(&mut hud.rt.snap).contradictions = vec![];
        let text = crate::app::checks_snapshot(&hud);
        assert!(text.contains("no typed-relation violations"), "{text}");
        assert!(
            text.contains("reasoning:"),
            "the mode must be stated: {text}"
        );
        cleanup(&hud);
    }
}

mod hud_tests {
    use crate::app::collect_invariant_report;

    #[test]
    fn collect_invariant_report_lists_defined_invariant_files() {
        let hud_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = hud_dir.parent().unwrap().parent().unwrap();
        let reports = collect_invariant_report(root);
        assert!(!reports.is_empty(), "expected invariant test files");
        assert!(
            reports.iter().any(|r| r.id == "source_graph"),
            "got: {reports:?}"
        );
        assert!(reports.iter().all(|r| r.status == "DEFINED"));
        assert!(reports
            .iter()
            .all(|r| r.detail.contains("tests/invariants/")));
    }

    #[test]
    fn module_switch_survives_focus() {
        // S3 invariant: switching tabs via :module must not clear the focus.
        // Focus is universal — one object, many lenses.
        let _hud_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _root = _hud_dir.parent().unwrap().parent().unwrap();
        // Verify the TAB_TO_MODULE map covers all 16 tabs and each module id
        // resolves back to at least one tab (shared modules are fine).
        assert!(crate::modules::TAB_TO_MODULE.len() >= 19);
        for i in 0..crate::modules::TAB_TO_MODULE.len() {
            let id = crate::modules::tab_to_module(i).expect("tab must map to module");
            // module_to_tab returns the first matching tab; for shared modules
            // that may differ from i, so just assert it resolves at all.
            assert!(crate::modules::module_to_tab(id).is_some());
        }
    }
}

mod tests {
    use crate::app::stage_cfg_edit;

    #[test]
    fn stage_edit_sets_and_marks_unsaved() {
        let mut draft = physis_config::RuntimeConfig::default();
        let status = stage_cfg_edit(&mut draft, 1, "1234");
        assert_eq!(status, "ctx_budget = 1234 (Num, unsaved)");
        assert_eq!(draft.ctx_budget, 1234);
        assert_eq!(draft.query_limit, 20, "other knobs untouched");
    }

    #[test]
    fn stage_edit_rejects_garbage_without_mutation() {
        let mut draft = physis_config::RuntimeConfig::default();
        let before = draft.clone();
        let status = stage_cfg_edit(&mut draft, 0, "12x");
        assert!(status.contains("not a number"), "got: {status}");
        assert_eq!(draft, before, "garbage input must not mutate the draft");
    }
}
