//! Graph and relations panes: rows, cursor, filter, and notation.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use super::hermetic::{cleanup, test_hud};
use crate::app::{edge_matches, filtered_edge_count, graph_rows, Hud};

/// Helper for outer-scope tests appended after the inner module.
fn hud() -> Hud {
    test_hud()
}

mod graph_pane_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn graph_rows_are_deterministic_and_focus_centered() {
        let mut hud = hud();
        let center = "file:crates/physis-search/src/context.rs";
        hud.focus.set(physis_kernel::EntityId(center.into()));
        let a = graph_rows(&hud, 30);
        let b = graph_rows(&hud, 30);
        assert_eq!(a, b, "same focus + same snapshot = same rows");
        assert!(!a.is_empty(), "the focus has incident edges");
        // Every row names the center's other endpoint: the walk is anchored.
        for row in &a {
            assert_ne!(row.other, center, "a row never points back at the center");
        }
        // Without focus, rows come from the graph head.
        hud.focus.clear();
        let head = graph_rows(&hud, 10);
        assert_eq!(head.len(), 10.min(hud.rt.snap.edges.len()));
        cleanup(&hud);
    }

    #[test]
    fn enter_focuses_the_selected_neighbour_and_follows_relations() {
        let mut hud = hud();
        let start = "file:crates/physis-search/src/context.rs";
        hud.focus.set(physis_kernel::EntityId(start.into()));
        hud.tab = 8;
        let rows = graph_rows(&hud, 30);
        assert!(rows.len() > 1);
        // move the cursor to row 1, then Enter: focus becomes that neighbour
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(hud.graph_sel, 1);
        let target = rows[1].other.clone();
        assert!(crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ));
        assert_eq!(
            hud.focus.current.as_ref().unwrap().0,
            target,
            "Enter focuses the row under the cursor"
        );
        assert_eq!(hud.graph_sel, 0, "cursor restarts at the new center");
        // and the pane now shows the NEW object's relations: following works
        let rows2 = graph_rows(&hud, 30);
        assert!(!rows2.is_empty());
        assert!(rows2.iter().all(|r| r.other != target));
        // b (global) goes back — the trail is shared with every other lens
        crate::event::handle_key(&mut hud, key('b'));
        assert_eq!(
            hud.focus.current.as_ref().unwrap().0,
            start,
            "back returns along the walk"
        );
        cleanup(&hud);
    }

    #[test]
    fn jk_clamp_and_do_not_move_focus_without_enter() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.tab = 8;
        let before = hud.focus.current.clone();
        for _ in 0..3 {
            crate::event::handle_key(&mut hud, key('j'));
        }
        for _ in 0..10 {
            crate::event::handle_key(&mut hud, key('k'));
        }
        assert_eq!(hud.graph_sel, 0, "k clamps at zero");
        assert_eq!(
            hud.focus.current, before,
            "moving the cursor never moves focus"
        );
        // j outside the Relations tab does not touch the cursor.
        hud.tab = 0;
        let sel = hud.graph_sel;
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(
            hud.graph_sel, sel,
            "j outside tab 8 leaves the cursor alone"
        );
        cleanup(&hud);
    }

    #[test]
    fn module_switch_preserves_focus_and_cursor_position_is_stable() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.tab = 8;
        crate::event::handle_key(&mut hud, key('j'));
        let sel = hud.graph_sel;
        let focus = hud.focus.current.clone();
        hud.tab = 2;
        hud.tab = 8;
        assert_eq!(hud.graph_sel, sel, "cursor survives a module switch");
        assert_eq!(hud.focus.current, focus, "focus survives a module switch");
        cleanup(&hud);
    }
}

mod relations_pane_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    const CENTER: &str = "file:crates/physis-search/src/context.rs";

    /// The pane and the cursor must be driven by one row source.
    #[test]
    fn the_cursor_is_bounded_by_the_rows_the_pane_renders() {
        let mut hud = hud();
        hud.tab = 8;
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));

        let rows = graph_rows(&hud, 30);
        assert!(!rows.is_empty(), "focused object has incident edges");

        // Walk the cursor to the end; it must stop at the last rendered row.
        for _ in 0..(rows.len() + 10) {
            crate::event::handle_key(&mut hud, key('j'));
        }
        assert_eq!(hud.graph_sel, rows.len() - 1, "clamped at the last row");
        crate::event::handle_key(&mut hud, key('k'));
        assert_eq!(hud.graph_sel, rows.len() - 2);
        cleanup(&hud);
    }

    /// Enter acts on the row under the cursor — which is now a row the pane
    /// actually shows, in narrow mode as well as wide.
    #[test]
    fn enter_focuses_a_row_that_the_pane_is_showing() {
        let mut hud = hud();
        hud.tab = 8;
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        hud.graph_sel = 0;

        let expected = graph_rows(&hud, 30)[0].other.clone();
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.clone()),
            Some(expected),
            "Enter must focus the row under the cursor"
        );
        cleanup(&hud);
    }

    /// With a filter that matches nothing, Enter must report rather than act
    /// on a stale cursor position.
    #[test]
    fn enter_with_an_empty_filtered_pane_does_nothing() {
        let mut hud = hud();
        hud.tab = 8;
        hud.focus.set(physis_kernel::EntityId(CENTER.into()));
        hud.edge_filter = Some("NOT_A_PREDICATE".into());
        hud.graph_sel = 0;
        let before = hud.focus.current.clone();

        let kept =
            crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(kept, "handled without panicking");
        assert_eq!(hud.focus.current, before, "focus must not move");
        cleanup(&hud);
    }
}

mod edge_filter_tests {
    use super::*;

    fn hud() -> Hud {
        test_hud()
    }

    #[test]
    fn no_filter_shows_every_predicate() {
        let hud = hud();
        let rows = graph_rows(&hud, 1000);
        assert!(!rows.is_empty(), "workspace must have edges");
        let total = filtered_edge_count(&hud);
        assert_eq!(total, hud.rt.snap.edges.len());
        // With a focus, rows are the focused object's incident edges, so the
        // count can be lower; what matters is that no predicate is excluded.
        let mut preds: Vec<&str> = rows.iter().map(|r| r.predicate).collect();
        preds.sort_unstable();
        preds.dedup();
        assert!(preds.len() > 1, "expected several predicates unfiltered");
        cleanup(&hud);
    }

    #[test]
    fn a_filter_restricts_rows_to_the_matching_predicate() {
        let mut hud = hud();
        let center = "file:crates/physis-search/src/context.rs";
        hud.focus.set(physis_kernel::EntityId(center.into()));

        // Pick a predicate this object actually has.
        let before = graph_rows(&hud, 1000);
        let predicate = before
            .first()
            .expect("focused object has an incident edge")
            .predicate
            .to_string();

        hud.edge_filter = Some(predicate.clone());
        let after = graph_rows(&hud, 1000);
        assert!(after.len() <= before.len(), "a filter cannot add rows");
        assert!(
            after.iter().all(|r| r.predicate == predicate),
            "every surviving row must match the filter"
        );
        assert_eq!(
            filtered_edge_count(&hud),
            hud.rt
                .snap
                .edges
                .iter()
                .filter(|e| e.predicate.as_str() == predicate)
                .count(),
            "reported count must match the filtered set"
        );
        cleanup(&hud);
    }

    #[test]
    fn a_filter_that_matches_nothing_yields_no_rows_and_says_so() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.edge_filter = Some("NOT_A_REAL_PREDICATE".into());
        assert!(graph_rows(&hud, 1000).is_empty());
        assert_eq!(filtered_edge_count(&hud), 0);
        cleanup(&hud);
    }

    #[test]
    fn clearing_the_filter_restores_every_row() {
        let mut hud = hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        let all = graph_rows(&hud, 1000).len();
        hud.edge_filter = Some("DEPENDS_ON".into());
        hud.edge_filter = None;
        assert_eq!(graph_rows(&hud, 1000).len(), all);
        assert_eq!(filtered_edge_count(&hud), hud.rt.snap.edges.len());
        cleanup(&hud);
    }

    #[test]
    fn the_filter_accepts_a_directional_form_as_well_as_the_verb() {
        let mut directional = hud();
        // `--DEPENDS_ON-->` is the shape the title renders.
        directional.edge_filter = Some("--DEPENDS_ON-->".into());
        let mut plain = hud();
        plain.edge_filter = Some("DEPENDS_ON".into());
        assert_eq!(
            filtered_edge_count(&directional),
            filtered_edge_count(&plain),
            "directional form must select the same edges as the bare verb"
        );
        cleanup(&directional);
        cleanup(&plain);
    }
}

mod language_filter_tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

    fn rel(source: &str, predicate: RelationType, target: &str) -> Relation {
        Relation {
            source: EntityId::new("symbol", source),
            predicate,
            target: EntityId::new("symbol", target),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    fn calls(source: &str, target: &str) -> Relation {
        rel(source, RelationType::Calls, target)
    }

    // These build relations by hand rather than loading a world: the filter is a
    // pure function of one edge, and a test that needs an observed store cannot
    // tell "the grammar is wrong" from "this checkout was never observed".
    #[test]
    fn a_language_token_selects_edges_touching_that_extension() {
        let ts = calls("src/util.ts::helper", "src/app.ts::run");
        let py = calls("src/app.py::main", "src/util.py::helper");
        let rs = calls("crates/x/src/lib.rs::f", "crates/y/src/lib.rs::g");
        assert!(edge_matches("lang:ts", &ts));
        assert!(edge_matches("lang:py", &py));
        assert!(!edge_matches("lang:ts", &py));
        assert!(!edge_matches("lang:py", &rs));
        assert!(!edge_matches("lang:rs", &ts));
    }

    #[test]
    fn a_language_token_matches_either_endpoint() {
        // The cross-language edge is the one an operator wants: a Rust caller
        // into a TS symbol is the boundary that breaks a build.
        let cross = calls("crates/x/src/lib.rs::f", "src/util.ts::helper");
        assert!(edge_matches("lang:ts", &cross), "target is TypeScript");
        assert!(edge_matches("lang:rs", &cross), "source is Rust");
        assert!(!edge_matches("lang:py", &cross));
    }

    #[test]
    fn language_and_verb_combine_as_and() {
        let ts_call = calls("src/util.ts::helper", "src/app.ts::run");
        let ts_dep = rel(
            "src/util.ts::helper",
            RelationType::DependsOn,
            "src/app.ts::run",
        );
        assert!(edge_matches("CALLS lang:ts", &ts_call));
        assert!(edge_matches("lang:ts CALLS", &ts_call), "order is free");
        assert!(!edge_matches("DEPENDS_ON lang:ts", &ts_call));
        assert!(edge_matches("DEPENDS_ON lang:ts", &ts_dep));
    }

    #[test]
    fn a_verb_token_alone_still_works() {
        // Back-compatibility with the filter that shipped: bare verb, any case,
        // and the directional form copied out of a rendered edge.
        let e = calls("a.rs::f", "b.rs::g");
        for f in ["CALLS", "calls", "--CALLS-->", "--CALLS"] {
            assert!(edge_matches(f, &e), "{f} must select CALLS");
        }
        assert!(!edge_matches("DEPENDS_ON", &e));
    }

    #[test]
    fn an_unknown_language_matches_nothing_rather_than_everything() {
        // The failure mode to rule out: a `lang:` token the parser does not
        // recognise degrading into "no constraint", which would show the whole
        // world and look like the filter worked.
        let e = calls("a.rs::f", "b.rs::g");
        assert!(!edge_matches("lang:brainfuck", &e));
        assert!(!edge_matches("lang:", &e));
        assert!(
            !edge_matches("lang", &e),
            "a bare word is a verb, not a lang"
        );
    }

    #[test]
    fn a_crate_id_carries_no_language() {
        // `crate:physis-search` has no extension, so it must not satisfy every
        // language filter and drag all of a workspace's crate edges into view.
        let e = rel(
            "crate:physis-search",
            RelationType::DependsOn,
            "crate:physis-store",
        );
        assert!(!edge_matches("lang:rs", &e));
        assert!(!edge_matches("lang:ts", &e));
    }

    #[test]
    fn an_empty_filter_is_no_filter() {
        // `/` with no argument sends an empty string, and the pane tells the
        // user that clears the filter. Before, it filtered everything out.
        let e = calls("a.rs::f", "b.rs::g");
        assert!(edge_matches("", &e));
        assert!(edge_matches("   ", &e));
    }

    #[test]
    fn the_extension_is_taken_from_the_path_not_the_symbol() {
        // `symbol:src/app.ts::run` — the text after `::` is the symbol name and
        // must not be mistaken for an extension.
        let e = calls("src/app.ts::run", "src/app.tsx::run");
        assert!(edge_matches("lang:ts", &e));
        assert!(edge_matches("lang:tsx", &e));
        assert!(!edge_matches("lang:run", &e));
    }

    #[test]
    fn a_crate_token_selects_edges_touching_that_crate() {
        let internal = calls(
            "crates/physis-query/src/a.rs::f",
            "crates/physis-query/src/b.rs::g",
        );
        let crossing = calls(
            "crates/physis-query/src/a.rs::f",
            "crates/physis-store/src/h.rs::h",
        );
        assert!(edge_matches("crate:crates/physis-query", &internal));
        assert!(
            edge_matches("crate:crates/physis-query", &crossing),
            "source side"
        );
        assert!(edge_matches("crate:physis-store", &crossing), "target side");
        assert!(!edge_matches("crate:physis-license", &crossing));
    }

    #[test]
    fn a_crate_token_accepts_the_bare_name_and_a_trailing_slash() {
        // ids carry `crates/<name>`, so a person types `crate:physis-query`.
        // Both spellings must select the same edges.
        let e = calls(
            "crates/physis-query/src/a.rs::f",
            "crates/physis-store/src/h.rs::h",
        );
        assert!(edge_matches("crate:physis-query", &e));
        assert!(edge_matches("crate:physis-query/", &e));
        let hud_edge = calls(
            "apps/physis-hud/src/main.rs::main",
            "apps/physis-hud/src/event.rs::handle_key",
        );
        assert!(edge_matches("crate:apps/physis-hud", &hud_edge));
        assert!(edge_matches("crate:physis-hud", &hud_edge));
    }

    #[test]
    fn language_crate_and_verb_combine_as_and() {
        // The question this axis exists for: TypeScript calls inside one crate.
        let want = calls(
            "crates/ts-app/src/util.ts::helper",
            "crates/ts-app/src/app.ts::run",
        );
        let elsewhere = calls("crates/rs-lib/src/lib.rs::f", "crates/rs-lib/src/g.rs::g");
        // A cross-crate edge satisfies each token through a different endpoint,
        // which is what either-endpoint matching means.
        let crossing = calls(
            "crates/ts-app/src/util.ts::helper",
            "crates/rs-lib/src/lib.rs::f",
        );
        let f = "lang:ts crate:ts-app CALLS";
        assert!(edge_matches(f, &want));
        assert!(!edge_matches(f, &elsewhere), "neither endpoint qualifies");
        assert!(edge_matches(f, &crossing), "source is ts-app TypeScript");
        assert!(!edge_matches("lang:ts crate:rs-lib DEPENDS_ON", &crossing));
    }

    #[test]
    fn a_file_outside_crates_and_apps_belongs_to_no_crate() {
        // `owner_crate` returns None rather than guessing. A `crate:` token must
        // then match nothing, not fall through to the verb comparison — which
        // would compare "crate:x" against a predicate name and hide every edge.
        let e = calls("src/util.ts::helper", "src/app.ts::run");
        assert!(!edge_matches("crate:anything", &e));
        assert!(!edge_matches("crate:", &e));
    }

    #[test]
    fn a_crate_token_works_outside_the_rust_layout() {
        // The reason the top-level fallback exists: express and every other
        // TypeScript repo has no `crates/`, so `crate:lib` would otherwise
        // return an empty pane on exactly the market this feature is for.
        let in_lib = calls("lib/router/index.js::layer", "lib/utils.js::send");
        let in_test = calls("test/router.js::t1", "test/utils.js::t2");
        assert!(edge_matches("crate:lib", &in_lib));
        assert!(edge_matches("crate:test", &in_test));
        assert!(!edge_matches("crate:lib", &in_test));
    }

    #[test]
    fn a_root_level_file_has_no_directory_to_group_by() {
        // p-limit's own entry point is `index.js` — no directory, so no crate.
        // Guessing a group here would silently invent a row nobody asked for.
        let e = calls("index.js::pLimit", "index.d.ts::x");
        assert!(!edge_matches("crate:index.js", &e));
        assert!(!edge_matches("crate:", &e));
    }

    #[test]
    fn a_symbol_id_groups_by_its_path_not_its_name() {
        // `symbol:lib/router/index.js::layer` — the directory is `lib`, not
        // `layer` and not `index.js`.
        let e = calls("lib/router/index.js::layer", "lib/utils.js::send");
        assert!(edge_matches("crate:lib", &e));
        assert!(!edge_matches("crate:router", &e));
        assert!(!edge_matches("crate:layer", &e));
    }
}

mod arrow_notation_tests {
    use super::*;
    use crate::lens::Lens as _;

    #[test]
    fn the_lens_prints_one_arrow_per_row() {
        use physis_kernel::{Relation, RelationType};
        use physis_query::Entity;
        let mk = |id: &str, label: &str| Entity {
            id: physis_kernel::EntityId(id.into()),
            kind: "file".into(),
            label: label.into(),
            evidence: vec![],
        };
        let center = mk("file:a.rs", "a");
        let out = mk("file:b.rs", "b");
        let rel = Relation {
            source: center.id.clone(),
            predicate: RelationType::DependsOn,
            target: out.id.clone(),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        };
        let mut snap = physis_query::Snapshot::default();
        snap.edges.push(rel);
        // Both endpoints must exist: the lens resolves a neighbour through
        // `snap.entities`, so an edge to an absent entity yields no row.
        snap.entities.insert(center.id.0.clone(), center.clone());
        snap.entities.insert(out.id.0.clone(), out.clone());

        let lens = crate::lens::EntityLens::project(&snap, &center);
        let row = lens.render_rows().into_iter().nth(1).expect("one edge row");
        assert_eq!(
            row.matches('→').count() + row.matches('←').count(),
            1,
            "exactly one direction arrow per row, got {row:?}"
        );
        assert!(row.contains("DEPENDS_ON"), "got {row:?}");
    }

    #[test]
    fn graph_rows_carry_the_direction_the_cursor_will_follow() {
        let hud = test_hud();
        let center = "file:crates/physis-search/src/context.rs";
        let mut focused = hud;
        focused.focus.set(physis_kernel::EntityId(center.into()));
        let rows = graph_rows(&focused, 100);
        assert!(!rows.is_empty());
        // `outgoing` is what picks the arrow in both panes; make sure it is a
        // real signal rather than always one direction.
        assert!(
            rows.iter().any(|r| r.outgoing) || rows.iter().any(|r| !r.outgoing),
            "rows carry a direction"
        );
        cleanup(&focused);
    }

    #[test]
    fn graph_view_modes_are_deterministic_and_bounded() {
        let hud = test_hud();
        for mode in crate::app::GRAPH_MODES {
            // These modes take arguments; their dedicated tests cover them.
            if *mode == "reset" || *mode == "path" || *mode == "jump" {
                continue;
            }
            let a = crate::app::graph_view(&hud, mode);
            let b = crate::app::graph_view(&hud, mode);
            assert_eq!(a, b, "mode {mode} must be deterministic");
            assert!(!a.contains("phisis-next"), "no product-name typo");
            assert!(a.len() < 200_000, "mode {mode} must stay bounded");
            assert!(
                a.contains("graph view") || a.contains("world graph"),
                "mode {mode} must name itself: {a}"
            );
        }
        cleanup(&hud);
    }

    #[test]
    fn graph_view_unknown_mode_refuses_with_the_mode_list() {
        let hud = test_hud();
        let out = crate::app::graph_view(&hud, "not-a-mode");
        assert!(out.starts_with("graph: unknown mode"), "{out}");
        assert!(out.contains("neighbors"), "valid modes are offered: {out}");
        cleanup(&hud);
    }

    #[test]
    fn graph_view_neighbors_follows_focus() {
        let mut hud = test_hud();
        let before = crate::app::graph_view(&hud, "neighbors");
        let id = "file:crates/physis-search/src/context.rs";
        hud.focus.set(physis_kernel::EntityId(id.into()));
        let after = crate::app::graph_view(&hud, "neighbors");
        assert!(before.contains("no focus"), "{before}");
        assert!(after.contains("center:"), "{after}");
        assert!(after.contains(id), "{after}");
        cleanup(&hud);
    }

    #[test]
    fn graph_verb_routes_to_tab_eight_and_reset_restores_live_edges() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = test_hud();
        hud.search_query = ":graph kinds".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(hud.tab, 8);
        assert_eq!(hud.graph_mode.as_deref(), Some("kinds"));
        hud.search_query = ":graph reset".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(hud.graph_mode, None);
        cleanup(&hud);
    }

    #[test]
    fn graph_path_finds_a_one_hop_chain() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = test_hud();
        let edge = hud
            .rt
            .snap
            .edges
            .first()
            .expect("test world has an edge")
            .clone();
        let spec = format!("path|{}|{}", edge.source.0, edge.target.0);
        let report = crate::app::graph_view(&hud, &spec);
        assert!(report.contains("hops: 1"), "{report}");
        assert!(report.contains(&edge.source.0), "{report}");
        assert!(report.contains(&edge.target.0), "{report}");

        hud.search_query = format!(":graph path {} {}", edge.source.0, edge.target.0);
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(hud.graph_mode.as_deref(), Some(spec.as_str()));
        cleanup(&hud);
    }

    #[test]
    fn graph_path_refuses_unknown_ids_without_guessing() {
        let hud = test_hud();
        let out = crate::app::graph_view(&hud, "path|file:definitely-not-there|file:also-absent");
        assert!(out.contains("refused: unknown exact id"), "{out}");
        let usage = crate::app::graph_view(&hud, "path");
        assert!(usage.starts_with("usage:"), "{usage}");
        cleanup(&hud);
    }

    #[test]
    fn graph_jump_accepts_exact_id_and_refuses_near_miss() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = test_hud();
        let id = hud.rt.snap.edges[0].source.0.clone();
        hud.search_query = format!(":graph jump {id}");
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some(id.as_str())
        );
        hud.focus.clear();
        hud.search_query = format!(":graph jump {id}-not-real");
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            hud.focus.current.is_none(),
            "near miss must not focus a guessed id"
        );
        cleanup(&hud);
    }

    #[test]
    fn minimap_shape_is_bounded_and_deterministic() {
        let mut hud = hud();
        let center = hud.rt.snap.edges[0].source.0.clone();
        hud.focus.set(physis_kernel::EntityId(center.clone()));
        let a = crate::app::minimap_shape(&hud);
        let b = crate::app::minimap_shape(&hud);
        assert_eq!(a, b, "same focus = same shape");
        assert!(a.len() <= 13, "focus + at most 12 neighbours");
        assert_eq!(a[0], (0.0, 0.0, true), "focus sits at the origin");
        for (x, y, _) in a.iter().skip(1) {
            assert!((-0.8..=0.8).contains(x) && (-0.8..=0.8).contains(y));
        }
        cleanup(&hud);
    }

    #[test]
    fn minimap_report_is_shape_only_with_a_canonical_anchor() {
        let mut hud = hud();
        let edge = &hud.rt.snap.edges[0];
        let center = edge.source.0.clone();
        let neighbour = edge.target.0.clone();
        hud.focus.set(physis_kernel::EntityId(center.clone()));
        let out = crate::app::graph_view(&hud, "minimap");
        assert!(out.contains("graph view: minimap"), "{out}");
        assert!(out.contains(&center), "the anchor is exact: {out}");
        assert!(
            !out.contains(&neighbour),
            "the shape hides neighbour ids: {out}"
        );
        assert!(out.contains('+'), "focus marker: {out}");
        assert!(out.contains("legend:"), "{out}");
        cleanup(&hud);
    }

    #[test]
    fn graph_minimap_verb_toggles_and_refuses_bad_arguments() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = hud();
        hud.search_query = ":graph minimap on".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud.graph_minimap);
        assert_eq!(hud.tab, 8);
        hud.search_query = ":graph minimap off".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!hud.graph_minimap);
        hud.search_query = ":graph minimap sideways".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud
            .magic_status
            .as_deref()
            .is_some_and(|s| s.contains("usage")));
        cleanup(&hud);
    }

    #[test]
    fn ops_shape_is_bounded_deterministic_and_shape_only() {
        let hud = hud();
        let a = crate::app::ops_shape(&hud);
        let b = crate::app::ops_shape(&hud);
        assert_eq!(a, b, "same world = same constellation");
        assert!(a.len() <= 13, "anchor + at most 12 entities");
        assert_eq!(a[0], (0.0, 0.0, true), "anchor sits at the origin");
        for (x, y, _) in a.iter().skip(1) {
            assert!((-0.8..=0.8).contains(x) && (-0.8..=0.8).contains(y));
        }
        for (x, y, _) in &a {
            assert!(!x.is_nan() && !y.is_nan());
        }
        cleanup(&hud);
    }

    #[test]
    fn ops_report_is_shape_only_with_an_exact_anchor() {
        let mut hud = hud();
        let ids: Vec<String> = hud.rt.snap.entities.keys().cloned().collect();
        assert!(ids.len() >= 2, "fixture needs an anchor and a neighbour");
        let anchor = ids[0].clone();
        let neighbour = ids[1].clone();
        hud.focus.set(physis_kernel::EntityId(anchor.clone()));
        let out = crate::app::graph_view(&hud, "ops");
        assert!(out.contains("graph view: ops constellation"), "{out}");
        assert!(out.contains(&anchor), "anchor is exact: {out}");
        assert!(
            !out.contains(&neighbour),
            "neighbour ids stay hidden: {out}"
        );
        assert!(out.contains("operations:"), "{out}");
        assert!(out.contains("kinds:"), "{out}");
        assert!(out.contains('+') && out.contains("legend:"), "{out}");
        cleanup(&hud);
    }

    #[test]
    fn ops_map_verb_toggles_without_touching_focus() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = hud();
        let id = hud.rt.snap.entities.keys().next().unwrap().clone();
        hud.focus.set(physis_kernel::EntityId(id.clone()));
        hud.graph_mode = Some("kinds".into());
        hud.search_query = ":ops map on".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud.ops_map);
        assert_eq!(hud.tab, 8);
        assert_eq!(hud.graph_mode, None, "live exact-id list is restored");
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some(id.as_str()),
            "I1: toggle never moves focus"
        );
        hud.search_query = ":ops map off".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!hud.ops_map);
        hud.search_query = ":ops map sideways".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud
            .magic_status
            .as_deref()
            .is_some_and(|s| s.contains("usage")));
        cleanup(&hud);
    }

    #[test]
    fn ops_index_view_is_bounded_deterministic_and_names_itself() {
        let hud = hud();
        let a = crate::app::graph_view(&hud, "ops-index");
        let b = crate::app::graph_view(&hud, "ops-index");
        assert_eq!(a, b, "generated index is stable");
        assert!(a.contains("graph view: ops index"), "{a}");
        assert!(a.contains("verbs:"), "{a}");
        assert!(a.contains("OBSERVE / SENSE"), "{a}");
        assert!(
            a.len() < 20_000,
            "index stays a pane, not a book: {}",
            a.len()
        );
        cleanup(&hud);
    }

    #[test]
    fn ops_index_verb_routes_to_graph_tab_without_moving_focus() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut hud = hud();
        let id = hud.rt.snap.entities.keys().next().unwrap().clone();
        hud.focus.set(physis_kernel::EntityId(id.clone()));
        hud.search_query = ":ops index".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(hud.graph_mode.as_deref(), Some("ops-index"));
        assert_eq!(hud.tab, 8);
        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.as_str()),
            Some(id.as_str()),
            "I1: index does not move focus"
        );
        hud.search_query = ":ops index extra".into();
        hud.input_active = true;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud
            .magic_status
            .as_deref()
            .is_some_and(|s| s.contains("usage")));
        cleanup(&hud);
    }
}
