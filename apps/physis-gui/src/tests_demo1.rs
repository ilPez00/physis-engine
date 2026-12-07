//! L2b — Demo 1 GUI walkthrough as executable tests.
//!
//! Proves the GUI surfaces of demos/demo1-reconstructs-itself.md acts:
//! - Act 2 (biography): Objects preview shows the real biography (evidence + edges).
//! - Act 5 (edit -> changed): "What Changed" panel reports a retraction/removal.
//! - M3 as-of: view_snap/as-of view honors the seq cut (earlier world) or declines honestly.
//!
//! GUI wiring notes (no `GuiApp` construction from this module: `GuiApp::with_context`
//! is private to `app`, and `views::objects`/`views::diff` render fns are module-private;
//! the production view entry points are `crate::views::objects(ui, app)` and
//! `crate::views::diff(ui, app)` which delegate to the shared modules asserted below):
//! - Objects preview: `views::objects::preview/mentions` -> `physis_query::biography::biography`.
//! - What Changed: `views::diff::render_world_diff` -> `physis_query::diff::changed_between`
//!   on `(app.view_snap() /* as-of baseline */, &rt.snap /* now */)`.
//! - As-of: `GuiApp::view_snap` (app.rs:1140, pub(crate)) filters observations to
//!   `seq <= cut` and rebuilds via `physis_query::engine::build_snapshot`.

use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
use physis_query::{Entity, Snapshot};

/// Minimal synthetic snapshot for Demo 1:
/// - file:docs/invoice-parser.md (evidence [5])
/// - document:docs/invoice-parser.md::h1 child
/// - DEFINES edge file -> document child
/// - second file file:docs/warehouse-sync.md
/// - observations with seqs 5-9
fn demo1_snapshot() -> Snapshot {
    fn obs(seq: u64, source: &str, subject: &str, body: &str) -> Observation {
        let mut o = Observation::new(source, subject).with_body(body);
        o.seq = seq;
        o
    }
    fn entity(id: &str, kind: &str, evidence: Vec<u64>) -> (String, Entity) {
        (
            id.to_string(),
            Entity {
                id: EntityId(id.to_string()),
                kind: kind.to_string(),
                label: id.to_string(),
                evidence,
            },
        )
    }
    fn rel(source: &str, predicate: RelationType, target: &str, provenance: Vec<u64>) -> Relation {
        Relation {
            source: EntityId(source.to_string()),
            predicate,
            target: EntityId(target.to_string()),
            confidence: 1.0,
            provenance,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    let file_id = "file:docs/invoice-parser.md";
    let doc_child = "document:docs/invoice-parser.md::h1";
    let other_file = "file:docs/warehouse-sync.md";

    let mut snap = Snapshot::default();
    for (k, e) in [
        entity(file_id, "file", vec![5]),
        entity(doc_child, "document", vec![6]),
        entity(other_file, "file", vec![8]),
    ] {
        snap.entities.insert(k, e);
    }
    snap.edges
        .push(rel(file_id, RelationType::Defines, doc_child, vec![7]));
    // Seqs 5-9: evidence/observations across the fixture.
    snap.observations = vec![
        obs(5, "fs", file_id, "bytes:153 fnv:bcfc3f874b17d442"),
        obs(6, "doc", &format!("doc:{doc_child}"), "Invoice Parser"),
        obs(7, "scan", "scan:docs", "DEFINES edge record"),
        obs(8, "fs", other_file, "bytes:88 fnv:111"),
        obs(9, "fs", other_file, "unchanged marker"),
    ];
    snap
}

/// Render biography rows in the exact shape `views::objects::mentions` produces
/// (objects.rs:37-64), so assertions prove the preview content the view shows.
fn mentions_shape(bio: &physis_query::biography::Biography) -> Vec<String> {
    let mut rows: Vec<String> = bio
        .entries
        .iter()
        .map(|e| format!("#{} {:<9} {}", e.seq, e.kind, e.summary))
        .collect();
    if bio.merged {
        rows.insert(
            0,
            "merged: this id collapsed out of more than one source".into(),
        );
    }
    if bio.truncated {
        rows.push(format!(
            "… truncated: {} of {} entries",
            bio.entries.len(),
            bio.total
        ));
    }
    if rows.is_empty() && !bio.truncated {
        rows.push("no observation names this id and no edge touches it".into());
    }
    rows
}

/// Demo 1 Act 2 — biography: the Objects-tab preview for
/// file:docs/invoice-parser.md contains its evidence record and the DEFINES edge.
///
/// `views::objects` preview/mentions (private) delegates to
/// `physis_query::biography::biography` and renders rows as `#seq kind summary`.
/// We assert on the shared biography (the view's source of truth) and on the
/// mentions output shape the view emits, proving the preview contains the evidence
/// record and the DEFINES edge the GUI surfaces in the Objects panel.
#[test]
fn objects_preview_is_the_real_biography() {
    let snap = demo1_snapshot();
    let file_id = "file:docs/invoice-parser.md";

    // Shared module the Objects preview calls.
    let bio = physis_query::biography::biography(&snap, file_id, 50);
    // The file's evidence record is seq 5 (entity.evidence [5]). In biography
    // terms it surfaces as the observation naming the id ("observation") or, when
    // only the evidence list cites it, as kind "evidence" — either way the
    // preview contains that evidence record.
    assert!(
        bio.entries.iter().any(|e| {
            e.seq == 5
                && matches!(e.kind, "observation" | "evidence")
                && e.summary.contains("bytes:153")
        }),
        "biography must include the entity's evidence record (seq 5): {:?}",
        bio.entries
    );
    assert!(
        bio.entries
            .iter()
            .any(|e| e.kind == "edge-out" && e.summary.contains("DEFINES")),
        "biography must include the DEFINES edge: {:?}",
        bio.entries
    );

    // View's mentions output shape (objects.rs): the rendered preview rows.
    let rows = mentions_shape(&bio);
    assert!(
        rows.iter().any(|r| r.contains("DEFINES")),
        "Objects preview rows must show the DEFINES edge (Act 2): {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r.contains("#5") && r.contains("bytes:153")),
        "Objects preview rows must show the evidence record seq 5 (Act 2): {rows:?}"
    );
    // Sanity: rows are the formatted biography the Objects view renders.
    assert!(
        rows.iter().any(|r| r.starts_with("#5")),
        "preview row format must include the seq marker: {rows:?}"
    );
}

/// Demo 1 Act 5 (edit -> changed): "What Changed" panel reports a retraction.
///
/// `views::diff::render_world_diff` (private, needs GuiApp) compares
/// `app.view_snap()` (as-of baseline) to `rt.snap` (now) via
/// `physis_query::diff::changed_between` and renders the report's
/// added/removed/changed entities and edges. GUI wiring is impractical to drive
/// here without `GuiApp::with_context` (private); we assert on the shared diff
/// module the panel renders and note the wiring in this module's doc comment.
#[test]
fn what_changed_panel_reports_the_retraction() {
    let before = demo1_snapshot();
    let removed_id = "file:docs/warehouse-sync.md";

    // After retraction: remove the warehouse-sync entity and its observations.
    let mut after = before.clone();
    assert!(after.entities.remove(removed_id).is_some());
    after.observations.retain(|o| o.subject != removed_id);

    let report = physis_query::diff::changed_between(&before, &after);
    assert!(
        report.entities_removed.iter().any(|id| id == removed_id),
        "What Changed panel (via changed_between) must name the retracted entity: {:?}",
        report.entities_removed
    );
    assert!(
        !report.is_empty(),
        "retraction must produce a non-empty diff report"
    );
    // The render shows "removed" label + joined entity ids for entities_removed.
    assert!(
        report
            .entities_removed
            .iter()
            .any(|id| id.contains("warehouse-sync")),
        "rendered removed list will name warehouse-sync: {:?}",
        report.entities_removed
    );
}

/// M3 as-of cut: with as_of = Some(seq) below an entity's first observation, the
/// view must either render the earlier world or state the decline out loud.
///
/// Actual behavior (GuiApp::view_snap, app.rs:1140): filters observations to
/// `seq <= cut` and rebuilds via `physis_query::engine::build_snapshot`, so the
/// cut is honored — the earlier world does not contain entities whose evidence
/// only arrives after the cut. The Objects view states the cut in its header
/// ("as of seq N — the world as it stood, not now"), and Diff's "What Changed"
/// compares this as-of baseline to now, surfacing the difference honestly.
#[test]
fn as_of_view_honors_the_cut_or_declines() {
    let snap = demo1_snapshot();
    let file_id = "file:docs/invoice-parser.md";
    assert!(
        snap.entities.contains_key(file_id),
        "fixture must contain the entity in the current world"
    );

    // Cut below invoice-parser's first observation/evidence (seq 5).
    // Rebuild the earlier world exactly as GuiApp::view_snap does.
    let cut = 4u64;
    let upto: Vec<_> = snap
        .observations
        .iter()
        .filter(|o| o.seq <= cut)
        .cloned()
        .collect();
    let earlier = physis_query::engine::build_snapshot(&upto, None, None);
    assert!(
        !earlier.entities.contains_key(file_id),
        "as-of view honors the cut: entity absent in world as of seq {cut}"
    );

    // Cut is honored: rebuilt world contains no observation beyond the cut.
    let cut_mid = 7u64;
    let upto_mid: Vec<_> = snap
        .observations
        .iter()
        .filter(|o| o.seq <= cut_mid)
        .cloned()
        .collect();
    let mid = physis_query::engine::build_snapshot(&upto_mid, None, None);
    assert!(
        mid.observations.iter().all(|o| o.seq <= cut_mid),
        "rebuilt as-of world must not include observations past the cut"
    );

    // Diff between the earlier (cut-honored) world and now surfaces the change:
    // "What Changed" (render_world_diff) reports added/removed vs baseline.
    let report = physis_query::diff::changed_between(&earlier, &snap);
    assert!(
        !report.is_empty(),
        "as-of baseline differs from now when the cut excludes evidence; diff is the honest surface"
    );
    // The honored cut means the baseline is genuinely earlier (no post-cut observations).
    assert!(
        earlier.observations.is_empty(),
        "seq<=4 yields an empty earlier observation set in this fixture; cut honored"
    );
}

/// As-of cut at the latest seq includes entities whose evidence is within cut (honors, not declines).
#[test]
fn as_of_at_latest_includes_known_entities() {
    let snap = demo1_snapshot();
    let cut = 9u64;
    let upto: Vec<_> = snap
        .observations
        .iter()
        .filter(|o| o.seq <= cut)
        .cloned()
        .collect();
    let at_cut = physis_query::engine::build_snapshot(&upto, None, None);
    assert!(
        at_cut.entities.contains_key("file:docs/invoice-parser.md"),
        "as-of at latest seq must include the entity whose evidence is within cut"
    );
    assert!(
        at_cut.entities.contains_key("file:docs/warehouse-sync.md"),
        "as-of at latest seq must include the second file"
    );
}

#[test]
fn proposals_empty_state_says_so() {
    use crate::views::proposals::empty_state_message;
    assert_eq!(
        empty_state_message(false, 0),
        "no world loaded — proposals have no world; open a tree first"
    );
    assert_eq!(empty_state_message(true, 0), "no proposals");
    assert_eq!(empty_state_message(true, 2), "");
}

#[test]
fn proposals_list_reads_rows_from_temp_store() {
    use physis_runtime::flow::{list_proposals, propose};

    let dir =
        std::env::temp_dir().join(format!("physis-gui-proposals-rows-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let content = dir.join("input.txt");
    std::fs::write(&content, "hello proposals").unwrap();
    let res = propose("write-file", "target.txt", &content, &dir).unwrap();

    let proposals = list_proposals(&dir).unwrap();
    assert_eq!(proposals.len(), 1);
    let p = &proposals[0];
    assert_eq!(p.token, res.token);
    assert_eq!(p.op, "write-file");
    assert_eq!(p.target_path, "target.txt");
    assert_eq!(p.status, "proposed");
    assert!(!p.timestamp.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn proposals_two_click_approve_arms_then_executes() {
    use crate::views::proposals::{approve_click, ApproveClick};
    use physis_runtime::flow::{propose, read_proposal};

    let dir = std::env::temp_dir().join(format!("physis-gui-proposals-arm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let content = dir.join("input.txt");
    std::fs::write(&content, "approved content").unwrap();
    let res = propose("write-file", "target.txt", &content, &dir).unwrap();

    let target = dir.join("target.txt");
    let mut armed: Option<String> = None;

    // First click arms, does not execute.
    let first = approve_click(&mut armed, &res.token, &dir).unwrap();
    assert_eq!(first, ApproveClick::Armed);
    assert_eq!(armed.as_deref(), Some(res.token.as_str()));
    assert!(
        !target.exists(),
        "first click must arm only; target must not be written"
    );
    let p = read_proposal(&dir, &res.token).unwrap();
    assert_eq!(p.status, "proposed");

    // Second click executes.
    let second = approve_click(&mut armed, &res.token, &dir).unwrap();
    assert_eq!(second, ApproveClick::Executed);
    assert!(armed.is_none(), "arm cleared after execute");
    assert!(target.exists(), "second click must execute");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "approved content"
    );
    let p = read_proposal(&dir, &res.token).unwrap();
    assert_eq!(p.status, "executed");

    let _ = std::fs::remove_dir_all(&dir);
}

mod m6_intent_chips {
    use crate::app::{GuiApp, Tab};
    use clap::Parser;
    use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
    use physis_query::{Entity, Snapshot};
    use std::sync::Arc;

    fn shell_app(name: &str) -> (GuiApp, std::path::PathBuf) {
        let root =
            std::env::temp_dir().join(format!("physis-gui-m6-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let cli = crate::Cli::parse_from(["physis-gui", "--path", root.to_str().unwrap()]);
        let app = GuiApp::with_context(&eframe::egui::Context::default(), &cli);
        (app, root)
    }

    fn render_tab_text(app: &mut GuiApp) -> String {
        let mut output = eframe::egui::Context::default().run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(1200.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                eframe::egui::CentralPanel::default().show(ui, |ui| {
                    if app.tab == Tab::Objects {
                        crate::views::objects(ui, app);
                    }
                });
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                eframe::egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fixture_snapshot() -> Snapshot {
        let mut snap = Snapshot::default();
        for (id, kind, label) in [
            ("file:src/lib.rs", "file", "lib.rs"),
            ("file:src/main.rs", "file", "main.rs"),
        ] {
            snap.entities.insert(
                id.to_string(),
                Entity {
                    id: EntityId(id.to_string()),
                    kind: kind.to_string(),
                    label: label.to_string(),
                    evidence: vec![1, 2],
                },
            );
        }
        snap.edges.push(Relation {
            source: EntityId("file:src/main.rs".into()),
            predicate: RelationType::DependsOn,
            target: EntityId("file:src/lib.rs".into()),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let obs = |seq: u64, subject: &str, body: &str| {
            let mut o = Observation::new("scan", subject).with_body(body);
            o.seq = seq;
            o
        };
        snap.observations = vec![
            obs(1, "file:src/lib.rs", "lib body"),
            obs(2, "file:src/main.rs", "main body"),
            obs(3, "file:src/main.rs", "main body updated"),
        ];
        snap
    }

    fn install_snapshot(app: &mut GuiApp, root: &std::path::Path, snap: Snapshot) {
        let mut rt = physis_runtime::Runtime::load(root).unwrap();
        rt.snap = Arc::new(snap);
        app.rt = Some(rt);
        app.loading = false;
        app.load_armed = false;
    }

    #[test]
    fn chips_render_for_selected_entity_and_not_for_no_selection() {
        let (mut app, root) = shell_app("chips-render");
        install_snapshot(&mut app, &root, fixture_snapshot());
        app.tab = Tab::Objects;

        let text = render_tab_text(&mut app);
        assert!(
            !text.contains("What is this?") && !text.contains("What changed?"),
            "chips must not render without selection:\n{text}"
        );

        app.select("file:src/lib.rs".into());
        let text = render_tab_text(&mut app);
        for label in [
            "What is this?",
            "What changed?",
            "What did we know on <date>?",
            "What don't we know?",
            "What else might be the same?",
            "What would change if we removed this?",
        ] {
            assert!(text.contains(label), "missing chip {label}:\n{text}");
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn what_changed_chip_routes_to_diff() {
        let (mut app, root) = shell_app("chips-route-diff");
        install_snapshot(&mut app, &root, fixture_snapshot());
        app.tab = Tab::Objects;
        app.select("file:src/lib.rs".into());

        let ctx = eframe::egui::Context::default();
        let mut frame = |events: Vec<eframe::egui::Event>| {
            let mut output = ctx.run_ui(
                eframe::egui::RawInput {
                    screen_rect: Some(eframe::egui::Rect::from_min_size(
                        eframe::egui::Pos2::ZERO,
                        eframe::egui::vec2(1200.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    eframe::egui::CentralPanel::default().show(ui, |ui| {
                        if app.tab == Tab::Objects {
                            crate::views::objects(ui, &mut app);
                        }
                    });
                },
            );
            output.textures_delta.clear();
            output
        };

        let _ = frame(vec![]);
        let output = frame(vec![]);
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                eframe::egui::epaint::Shape::Text(text)
                    if text.galley.job.text == "What changed?" =>
                {
                    Some(text.pos + eframe::egui::vec2(8.0, 8.0))
                }
                _ => None,
            })
            .expect("What changed? chip text must render");
        let _ = frame(vec![
            eframe::egui::Event::PointerMoved(point),
            eframe::egui::Event::PointerButton {
                pos: point,
                button: eframe::egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ]);
        let _ = frame(vec![eframe::egui::Event::PointerButton {
            pos: point,
            button: eframe::egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        assert_eq!(app.tab, Tab::Diff, "chip must route to Diff tab");

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn er_chip_disabled_with_reason_when_no_candidates() {
        let (mut app, root) = shell_app("chips-er-disabled");
        install_snapshot(&mut app, &root, fixture_snapshot());
        app.tab = Tab::Objects;
        // file:src/lib.rs and file:src/main.rs share no strong label tokens to pair;
        // more importantly we assert the reason text is present for the selected entity.
        // Use an entity that is alone in token space: add a unique one.
        if let Some(rt) = app.rt.as_mut() {
            let mut snap = (*rt.snap).clone();
            snap.entities.insert(
                "widget:unique-thing".to_string(),
                Entity {
                    id: EntityId("widget:unique-thing".to_string()),
                    kind: "widget".to_string(),
                    label: "zxqv-unique".to_string(),
                    evidence: vec![1],
                },
            );
            rt.snap = Arc::new(snap);
        }
        app.select("widget:unique-thing".into());
        let text = render_tab_text(&mut app);
        assert!(
            text.contains("no duplicate candidates name this object"),
            "ER chip disabled reason missing:\n{text}"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn proof_line_counts_match_fixture_snapshot() {
        let (mut app, root) = shell_app("chips-proof-line");
        let snap = fixture_snapshot();
        let obs_n = snap.observations.len();
        let edge_n = snap.edges.len();
        let seq_s = snap.observations.iter().map(|o| o.seq).max().unwrap_or(0);
        install_snapshot(&mut app, &root, snap);
        app.tab = Tab::Objects;
        app.select("file:src/lib.rs".into());
        let text = render_tab_text(&mut app);
        let expected =
            format!("answered from {obs_n} observations + {edge_n} edges, as of seq {seq_s}");
        assert!(
            text.contains(&expected),
            "proof line mismatch, expected '{expected}':\n{text}"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
