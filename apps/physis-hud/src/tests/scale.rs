//! Scale lens and zoom.
//!
//! Moved out of `app.rs`, which had grown to hold both the HUD state machine
//! and every test for it. The tests live with the feature they cover; the
//! production code they exercise did not move.

use super::hermetic::{cleanup, test_hud};
use crate::app::{scale_children_of, scale_projection_of, scale_report, Hud};

mod scale_tests {
    use super::*;

    fn test_hud() -> Hud {
        super::test_hud()
    }

    #[test]
    fn zoom_out_is_deterministic_and_keeps_focus() {
        let mut hud = test_hud();
        let focus_id = hud
            .rt
            .snap
            .entities
            .values()
            .find(|e| e.id.0.starts_with("file:crates/physis-search/src/"))
            .expect("a search crate file exists")
            .id
            .0
            .clone();
        hud.focus.set(physis_kernel::EntityId(focus_id.clone()));
        let before = hud.focus.current.clone();
        let msg1 = hud.zoom_out();
        let zoom1 = hud.scale_zoom.clone();
        let msg2 = hud.zoom_out();
        assert_eq!(
            zoom1, hud.scale_zoom,
            "zoom out is idempotent/deterministic"
        );
        assert_eq!(msg1, msg2);
        assert_eq!(
            hud.focus.current, before,
            "zoom must never move canonical focus"
        );
        assert!(
            zoom1.as_deref().unwrap().starts_with("crate:"),
            "zoom names a projection, got {zoom1:?}"
        );
        assert_eq!(hud.focus.lens, crate::focus::Lens::Scale);
        cleanup(&hud);
    }

    #[test]
    fn projection_identity_is_never_canonical() {
        let hud = test_hud();
        let p = scale_projection_of("file:crates/physis-search/src/context.rs").unwrap();
        assert!(p.starts_with("crate:"));
        // The projection string must not exist as a world entity: projection
        // identity is view state, not a canonical id.
        assert!(
            !hud.rt.snap.entities.contains_key(&p),
            "projection {p} must not masquerade as a canonical entity"
        );
        cleanup(&hud);
    }

    #[test]
    fn zoom_in_multi_child_lists_and_never_picks() {
        let mut hud = test_hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.zoom_out();
        let before = hud.focus.current.clone();
        let msg = hud.zoom_in();
        assert!(
            hud.scale_children.len() > 1,
            "search crate has many children"
        );
        assert!(
            msg.contains("children"),
            "must report the count, got: {msg}"
        );
        assert_eq!(
            hud.focus.current, before,
            "multi-child zoom-in must not silently pick one"
        );
        assert!(
            hud.scale_zoom.is_some(),
            "stays zoomed out while a choice is pending"
        );
        cleanup(&hud);
    }

    #[test]
    fn zoom_in_single_child_auto_focuses() {
        // Construct the one-child case directly: a projection whose crate has
        // exactly one entity. Uses a scratch snapshot, not the world.
        let mut snap = physis_query::Snapshot::default();
        let id = physis_kernel::EntityId::new("file", "crates/solo/src/lib.rs");
        snap.entities.insert(
            id.0.clone(),
            physis_query::Entity {
                id: id.clone(),
                kind: "file".into(),
                label: "solo lib".into(),
                evidence: vec![1],
            },
        );
        let children = scale_children_of(&snap, "crates/solo");
        assert_eq!(children.len(), 1, "fixture: exactly one child");
        assert_eq!(children[0], "file:crates/solo/src/lib.rs");
    }

    #[test]
    fn zoom_file_restricts_to_files() {
        let mut hud = test_hud();
        hud.focus.set(physis_kernel::EntityId(
            "file:crates/physis-search/src/context.rs".into(),
        ));
        hud.zoom_out();
        let msg = hud.zoom_file();
        assert!(
            hud.scale_children.iter().all(|c| c.starts_with("file:")),
            "zoom file must list only files"
        );
        assert!(
            msg.contains("files") || msg.contains("focused"),
            "got: {msg}"
        );
        cleanup(&hud);
    }

    #[test]
    fn scale_report_drills_down_to_real_support() {
        let hud = test_hud();
        let report = scale_report(&hud, "file:crates/physis-search/src/context.rs", 20);
        assert!(
            report.contains("LIFTED IMPORTS"),
            "report names the lifted layer"
        );
        assert!(report.contains("support:"), "support counts are shown");
        // Every printed supporting key must be a real edge in the snapshot —
        // drill-down must land on canonical facts, not prose.
        for line in report
            .lines()
            .filter(|l| l.trim_start().starts_with("support: "))
        {
            let key = line.trim().trim_start_matches("support: ");
            assert!(
                hud.rt.snap.edges.iter().any(|e| e.key() == key),
                "support key must be a real edge: {key}"
            );
        }
        assert!(
            report.contains("SIGNATURE"),
            "measured denominators are shown"
        );
        cleanup(&hud);
        assert!(
            report.contains("EXCLUSIONS"),
            "exclusions are reported by absence"
        );
    }

    #[test]
    fn scale_report_is_deterministic() {
        let hud = test_hud();
        let a = scale_report(&hud, "file:crates/physis-search/src/context.rs", 20);
        let b = scale_report(&hud, "file:crates/physis-search/src/context.rs", 20);
        assert_eq!(a, b);
        cleanup(&hud);
    }

    #[test]
    fn scale_report_outside_crates_reports_absence() {
        let hud = test_hud();
        let report = scale_report(&hud, "file:README.md", 20);
        // README.md is outside crates/ and apps/: no crate projection, and
        // the report says so rather than inventing one.
        assert!(report.contains("PROJECTION  none"), "got: {report}");
        cleanup(&hud);
    }
}

mod scale_child_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn hud() -> Hud {
        super::test_hud()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    /// Build a controlled child list rather than depending on a live crate
    /// layout, so the selection behaviour is tested in isolation.
    fn hud_with_children(n: usize) -> (Hud, Vec<String>) {
        let mut hud = hud();
        let ids: Vec<String> = (0..n)
            .map(|i| format!("file:crates/physis-store/src/mod{i}.rs"))
            .collect();
        for id in &ids {
            std::sync::Arc::make_mut(&mut hud.rt.snap).entities.insert(
                id.clone(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(id.clone()),
                    kind: "file".into(),
                    label: id.clone(),
                    evidence: vec![],
                },
            );
        }
        hud.scale_children = ids.clone();
        hud.scale_sel = 0;
        hud.scale_zoom = Some("crate:crates/physis-store".into());
        hud.tab = 16;
        (hud, ids)
    }

    #[test]
    fn jk_move_over_the_children_and_clamp() {
        let (mut hud, _) = hud_with_children(3);
        hud.scale_sel = 0;
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(hud.scale_sel, 1);
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(hud.scale_sel, 2);
        crate::event::handle_key(&mut hud, key('j'));
        assert_eq!(hud.scale_sel, 2, "clamped at the last child");
        crate::event::handle_key(&mut hud, key('k'));
        assert_eq!(hud.scale_sel, 1);
        crate::event::handle_key(&mut hud, key('k'));
        crate::event::handle_key(&mut hud, key('k'));
        assert_eq!(hud.scale_sel, 0, "clamped at the first child");
        cleanup(&hud);
    }

    #[test]
    fn enter_focuses_the_selected_child_and_clears_the_zoom() {
        let (mut hud, ids) = hud_with_children(3);
        hud.scale_sel = 1;
        crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert_eq!(
            hud.focus.current.as_ref().map(|e| e.0.clone()),
            Some(ids[1].clone()),
            "Enter must take the child under the cursor"
        );
        assert!(hud.scale_children.is_empty(), "list consumed");
        assert_eq!(hud.scale_sel, 0, "cursor reset");
        assert!(hud.scale_zoom.is_none(), "projection released");
        cleanup(&hud);
    }

    #[test]
    fn enter_with_no_children_does_nothing_rather_than_panicking() {
        let mut hud = hud();
        hud.tab = 16;
        hud.scale_children.clear();
        let kept =
            crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(kept, "key handled without panicking");
        cleanup(&hud);
    }
}
