//! The workspace document lens (W4): a saved `WorkspaceSpec` mounted as a real
//! pane tree.
//!
//! A `ViewSpec` says what one view shows; the workspace document says how
//! several views are arranged. The workbench writes that document as the world
//! object `workspace:<id>` through `physis.workspace.save`; this module reads
//! the latest one, validates it against the native-GUI view registry, and
//! mounts each pane through the same `render_pane` path a clicked tab takes —
//! so a layout edited in the browser is what the GUI draws after a relaunch,
//! with no recompile and no second renderer.
//!
//! Read-only, like every other GUI surface: mounting an arrangement changes no
//! observation, and a document naming a view this GUI cannot draw is refused
//! whole at load, never mounted with a blank pane.

use crate::app::{GuiApp, Tab};
use eframe::egui;
use physis_projection::{
    PaneBinding, PaneDirection, PaneNode, WorkspaceInstance, WorkspaceSpec, NATIVE_GUI_VIEWS,
};
use physis_query::Snapshot;

/// Read the latest saved `workspace:<id>` and validate it. Missing id,
/// malformed JSON and an unknown pane view are named errors: the caller gets
/// one mounted document or one reason, never a partial tree.
pub(crate) fn saved_workspace(snap: &Snapshot, id: &str) -> Result<WorkspaceSpec, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("saved workspace id is empty".to_string());
    }
    let subject = format!("workspace:{id}");
    let Some(obs) = snap
        .observations
        .iter()
        .filter(|o| o.subject == subject)
        .max_by_key(|o| o.seq)
    else {
        return Err(format!("no saved workspace `{id}` in this world"));
    };
    let spec = WorkspaceSpec::parse(&obs.body)
        .map_err(|e| format!("saved workspace `{id}` is corrupt: {e}"))?;
    if let Err(refusals) = spec.validate(&NATIVE_GUI_VIEWS) {
        let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
        return Err(format!(
            "saved workspace `{id}` refused: {}",
            labels.join("; ")
        ));
    }
    Ok(spec)
}

/// The shared focus (workspace contract): the latest `focus` observation from
/// any surface. This is not the GUI's own selection — it is what the world says
/// is being looked at, so the workbench and the console and this window agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SharedFocus {
    pub id: String,
    pub surface: String,
    pub seq: u64,
}

impl SharedFocus {
    pub(crate) fn line(&self) -> String {
        format!(
            "shared focus · {} (from {}, #{})",
            self.id, self.surface, self.seq
        )
    }
}

/// The latest focus event, or `None` when no surface has focused anything.
/// Absent is reported as absent: the GUI never invents a focus to have one.
pub(crate) fn read_shared_focus(snap: &Snapshot) -> Option<SharedFocus> {
    let obs = snap
        .observations
        .iter()
        .filter(|o| o.source.0 == "focus")
        .max_by_key(|o| o.seq)?;
    Some(SharedFocus {
        id: obs.subject.clone(),
        surface: obs.get("surface").unwrap_or("unknown").to_string(),
        seq: obs.seq,
    })
}

/// The selection a workspace resolves against: the primary id first, then the
/// rest of the set, because `current_selection` focus is the first element.
fn selection(app: &GuiApp) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    if let Some(primary) = app.workspace.selection.clone() {
        ids.push(primary);
    }
    for id in &app.workspace.selected {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

/// Controls plus, when a document is mounted, the pane tree. Returns true when
/// a workspace is mounted, so the Lens tab stops before its single-view body.
pub(crate) fn workspace_lens(ui: &mut egui::Ui, app: &mut GuiApp) -> bool {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(crate::theme::muted("workspace document"));
            ui.add(
                egui::TextEdit::singleline(&mut app.workspace_id)
                    .hint_text("saved workspace id")
                    .desired_width(180.0),
            );
            if ui.button("load workspace").clicked() {
                match saved_workspace(&app.view_snap(), &app.workspace_id) {
                    Ok(spec) => {
                        app.workspace_status = format!(
                            "mounted `{}` · {} panes · save it in the workbench",
                            spec.id,
                            spec.pane_count()
                        );
                        app.workspace_id = spec.id.clone();
                        app.workspace_doc = Some(spec);
                    }
                    Err(error) => {
                        app.workspace_status = error;
                        app.workspace_doc = None;
                    }
                }
            }
            if app.workspace_doc.is_some() && ui.button("detach").clicked() {
                app.workspace_doc = None;
                app.workspace_status = "workspace detached; the lens is single-view again".into();
            }
        });
        if !app.workspace_status.is_empty() {
            ui.label(crate::theme::muted(&app.workspace_status.clone()));
        }
        match app.shared_focus.clone() {
            Some(focus) => ui.label(crate::theme::muted(&focus.line())),
            None => ui.label(crate::theme::muted(
                "shared focus · none set by any surface",
            )),
        };
    });

    let Some(spec) = app.workspace_doc.clone() else {
        return false;
    };
    ui.add_space(4.0);
    let instance = WorkspaceInstance::restore(
        &spec,
        selection(app),
        None,
        app.view_snap().revision.clone(),
    );
    let focus = instance.resolve_focus(&spec);
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::muted(&spec.title));
        ui.label(crate::theme::muted(&format!("· focus {}", focus.label())));
        if let Some(rev) = instance.world_revision.as_deref() {
            ui.label(crate::theme::muted(&format!("· world {rev}")));
        }
    });
    ui.separator();
    mount_node(ui, app, &spec.root);
    if !spec.dock.is_empty() {
        ui.separator();
        for pane in &spec.dock {
            pane_ui(ui, app, pane);
        }
    }
    true
}

/// Mount one node. A split's first child takes `ratio_permille`, the rest share
/// the remainder evenly; every pane is drawn through `render_pane`, the same
/// dispatcher a clicked tab uses.
fn mount_node(ui: &mut egui::Ui, app: &mut GuiApp, node: &PaneNode) {
    match node {
        PaneNode::Pane(pane) => pane_ui(ui, app, pane),
        PaneNode::Split {
            direction,
            ratio_permille,
            children,
        } => {
            if children.len() == 1 {
                mount_node(ui, app, &children[0]);
                return;
            }
            if children.is_empty() {
                return;
            }
            let horizontal = *direction == PaneDirection::Horizontal;
            let total = if horizontal {
                ui.available_width()
            } else {
                ui.available_height()
            };
            let spacing = if horizontal {
                ui.spacing().item_spacing.x
            } else {
                ui.spacing().item_spacing.y
            };
            let usable = (total - spacing * (children.len() as f32 - 1.0)).max(1.0);
            let first = (*ratio_permille as f32 / 1000.0).clamp(0.05, 0.95);
            let rest = (1.0 - first).max(0.0) / (children.len() as f32 - 1.0);
            let mut shares = vec![first];
            for _ in 1..children.len() {
                shares.push(rest);
            }
            if horizontal {
                ui.horizontal_top(|ui| {
                    for (child, share) in children.iter().zip(shares.iter()) {
                        let width = (usable * share).max(80.0);
                        let height = ui.available_height();
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| mount_node(ui, app, child),
                        );
                    }
                });
            } else {
                ui.vertical(|ui| {
                    for (child, share) in children.iter().zip(shares.iter()) {
                        let height = (usable * share).max(60.0);
                        let width = ui.available_width();
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| mount_node(ui, app, child),
                        );
                    }
                });
            }
        }
    }
}

/// One pane: its header (view, binding, behaviour) and the view body from the
/// tab dispatcher. A view with no renderer is said out loud — validation
/// already refused such a document, so this branch is a bug report, not a
/// silent blank.
fn pane_ui(ui: &mut egui::Ui, app: &mut GuiApp, pane: &PaneBinding) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(pane.view.clone()).strong());
            ui.label(crate::theme::muted(&format!("· {}", pane.binding)));
            ui.label(crate::theme::muted(&format!(
                "· {}",
                pane.behaviour.label()
            )));
        });
        match Tab::from_view_name(&pane.view) {
            Some(tab) => app.render_pane(ui, tab),
            None => {
                ui.label(
                    egui::RichText::new(format!("no renderer for view `{}`", pane.view))
                        .color(crate::theme::WARN),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::Observation;

    fn snap_with(subject: &str, body: &str) -> Snapshot {
        let mut snap = Snapshot::default();
        snap.observations
            .push(Observation::new("mcp", subject).with_body(body));
        snap
    }

    fn document() -> String {
        serde_json::json!({
            "id": "evidence",
            "title": "Evidence",
            "focus_source": "current_selection",
            "root": {"node":"split","direction":"horizontal","ratio_permille":600,
                "children":[
                    {"node":"pane","view":"objects","binding":"selection"},
                    {"node":"pane","view":"relations","binding":"focus"}
                ]},
            "dock": [{"view":"traces","binding":"world"}]
        })
        .to_string()
    }

    #[test]
    fn the_shared_focus_is_the_latest_focus_event() {
        let mut snap = Snapshot::default();
        assert_eq!(read_shared_focus(&snap), None, "absent is absent");
        let mut first = Observation::new("focus", "file:a.rs").prop("surface", "workbench");
        first.seq = 3;
        let mut second = Observation::new("focus", "file:b.rs").prop("surface", "console");
        second.seq = 9;
        snap.observations.push(first);
        snap.observations.push(second);
        let focus = read_shared_focus(&snap).expect("the latest event is the focus");
        assert_eq!(focus.id, "file:b.rs");
        assert_eq!(focus.surface, "console");
        assert_eq!(focus.seq, 9);
        // A focus event without a surface is reported as unknown, not guessed.
        let mut bare = Observation::new("focus", "file:c.rs");
        bare.seq = 12;
        snap.observations.push(bare);
        assert_eq!(
            read_shared_focus(&snap).map(|f| f.surface),
            Some("unknown".to_string())
        );
    }

    #[test]
    fn a_saved_workspace_loads_with_its_pane_tree() {
        let snap = snap_with("workspace:evidence", &document());
        let spec = saved_workspace(&snap, "evidence").expect("the saved document must load");
        assert_eq!(spec.pane_count(), 3);
        assert_eq!(spec.pane_views(), vec!["objects", "relations", "traces"]);
        // and every pane names a tab this GUI can mount
        for view in spec.pane_views() {
            assert!(Tab::from_view_name(&view).is_some(), "{view} has no tab");
        }
    }

    #[test]
    fn the_latest_save_wins() {
        let mut snap = snap_with("workspace:evidence", &document());
        let older = snap.observations[0].clone();
        let mut newer = Observation::new("mcp", "workspace:evidence")
            .with_body(document().replace("600", "700"));
        newer.seq = older.seq + 1;
        snap.observations.push(newer);
        let spec = saved_workspace(&snap, "evidence").expect("loads");
        match spec.root {
            PaneNode::Split { ratio_permille, .. } => {
                assert_eq!(ratio_permille, 700, "the newest save is the document")
            }
            _ => panic!("root must stay a split"),
        }
    }

    #[test]
    fn a_missing_corrupt_or_unknown_workspace_is_named() {
        let snap = snap_with("workspace:bad", "{not json");
        let missing = saved_workspace(&snap, "nope").expect_err("missing must be an error");
        assert!(missing.contains("no saved workspace `nope`"), "{missing}");
        let empty = saved_workspace(&snap, "  ").expect_err("empty id must be an error");
        assert!(empty.contains("empty"), "{empty}");
        let corrupt = saved_workspace(&snap, "bad").expect_err("corrupt must be an error");
        assert!(corrupt.contains("corrupt"), "{corrupt}");

        let unknown = document().replace("\"relations\"", "\"nonsense\"");
        let snap = snap_with("workspace:odd", &unknown);
        let refused = saved_workspace(&snap, "odd").expect_err("unknown view must refuse");
        assert!(refused.contains("nonsense"), "{refused}");
        assert!(refused.contains("refused"), "{refused}");
    }
}
