//! The spatial world canvas: semantic zoom, multi-selection, and the staged
//! change panel.
//!
//! This is a projection over the one canonical `Snapshot`. Positions are
//! presentation state; ids are canonical; an edge drawn between two nodes is a
//! relation the snapshot already holds. Dropping a node from this view never
//! deletes it from the world.
//!
//! Semantic zoom is a projection, not a pile of synthetic boxes: `dive` asks
//! [`crate::semantics::children`] what the world actually contains one level
//! down and stops with a reason when there is no evidence. Geometric zoom is a
//! separate camera (`Ctrl`+wheel), so the two operations never hide each other.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use eframe::egui;
use physis_query::Snapshot;

use crate::app::GuiApp;
use crate::semantics::{self, Abstraction, ChildSet, Impact};
use crate::{graph, theme};

/// Layout is presentation only. The semantic order comes from the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorldLayout {
    #[default]
    Radial,
    Tree,
    List,
}

impl WorldLayout {
    fn label(self) -> &'static str {
        match self {
            WorldLayout::Radial => "radial",
            WorldLayout::Tree => "tree",
            WorldLayout::List => "list",
        }
    }

    pub fn as_str(self) -> &'static str {
        self.label()
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "tree" => WorldLayout::Tree,
            "list" => WorldLayout::List,
            _ => WorldLayout::Radial,
        }
    }
}

/// A bounded change, opened from a canonical id. The editor is the existing
/// symbol/file editor: its `stage_or_save` is the one path that writes through
/// `Runtime::write_object` / `Runtime::write_symbol`.
pub struct ActionState {
    pub id: String,
    pub editor: physis_editor::Editor,
    /// World revision at the moment the change was opened. A moved revision
    /// refuses the write instead of silently applying it to another world.
    pub revision: Option<String>,
    pub authorized: bool,
    pub impact: Impact,
}

/// Canvas state owned by `GuiApp` across frames.
#[derive(Default)]
pub struct CanvasState {
    /// Explicit semantic focus. `None` falls back to the selection, then the
    /// graph root, then the deterministic auto root.
    pub focus: Option<String>,
    /// Semantic path, oldest first. The last element is the focus.
    pub crumbs: Vec<String>,
    pub offset: egui::Vec2,
    /// Geometric zoom only. Semantic navigation never changes it.
    pub zoom: f32,
    pub layout: WorldLayout,
    pub hover: Option<String>,
    pub note: String,
    /// The magic textbox and its last deterministic answer.
    pub intent: String,
    pub report: Option<String>,
    pub action: Option<ActionState>,
    /// Cached child set, keyed by (snapshot pointer, parent).
    pub(crate) cache: Option<(usize, String, ChildSet)>,
    /// Last painted position of every visible node, by id (presentation only).
    pub positions: BTreeMap<String, egui::Pos2>,
    /// Highlighted dependency path (ids, focus first).
    pub path: Vec<String>,
    /// Show canonical-snapshot activation on the World canvas.
    pub field_on: bool,
    pub field_report: Option<physis_field::ActivationReport>,
    field: Option<physis_field::Field>,
    pub(crate) field_cache: Option<(usize, String)>,
}

impl CanvasState {
    pub fn new() -> Self {
        Self {
            zoom: 1.0,
            ..Default::default()
        }
    }
}

/// What the canvas is asking the app to do after the frame has been drawn.
enum Ask {
    Select(String),
    Add(String),
    Toggle(String),
    Dive(String),
    Up,
    Clear,
}

/// Where a world opens when the user has not chosen anything.
///
/// One function because two places need the same answer: the World view (to
/// paint) and world load (to publish a selection). Duplicating it is how the
/// World tab showed a focus while Relations — which reads
/// `workspace.selection` — said "no focus", so switching views lost the object.
///
/// A hub with no deeper evidence is a dead end, so prefer the first observed
/// file that actually has children. This is the automatic entry point, not a
/// correction of a user choice.
pub(crate) fn entry_focus(snap: &Snapshot) -> Option<String> {
    let root = graph::auto_root(snap)?;
    if !semantics::children(snap, &root).children.is_empty() {
        return Some(root);
    }
    snap.entities
        .values()
        .filter(|e| e.kind == "file")
        .find(|e| !semantics::children(snap, &e.id.0).children.is_empty())
        .map(|e| e.id.0.clone())
        .or(Some(root))
}

pub fn world(ui: &mut egui::Ui, app: &mut GuiApp) {
    let Some(rt) = app.rt.as_ref() else {
        crate::theme::empty_state(ui, "world not loaded", Some(":observe"));
        return;
    };

    // An explicit reference is a claim about *which object*, so it is never
    // silently swapped for another one: a missing target is reported by its own
    // id, and a leaf stays the leaf the user asked for.
    let explicit = app
        .canvas
        .focus
        .clone()
        .or_else(|| app.workspace.selection.clone())
        .or_else(|| app.focus.clone());
    let focus = match explicit {
        Some(id) => {
            if !rt.snap.entities.contains_key(&id) {
                crate::theme::empty_state(
                    ui,
                    &format!("{id} is unavailable in this world"),
                    Some("the reference is kept exactly; nothing is substituted"),
                );
                return;
            }
            if app.canvas.focus.is_none() {
                app.canvas.focus = Some(id.clone());
            }
            id
        }
        None => {
            let Some(focus) = entry_focus(&rt.snap) else {
                crate::theme::empty_state(
                    ui,
                    "the world is empty — nothing has been observed yet",
                    Some(":observe"),
                );
                return;
            };
            app.canvas.focus = Some(focus.clone());
            focus
        }
    };

    let key = Arc::as_ptr(&rt.snap) as usize;
    let cached = match &app.canvas.cache {
        Some((p, parent, set)) if *p == key && parent == &focus => Some(set.clone()),
        _ => None,
    };
    let set = match cached {
        Some(set) => set,
        None => {
            let set = semantics::children(&rt.snap, &focus);
            app.canvas.cache = Some((key, focus.clone(), set.clone()));
            set
        }
    };
    let focus_kind = rt
        .snap
        .entities
        .get(&focus)
        .map(|e| e.kind.clone())
        .unwrap_or_default();
    let level = Abstraction::from_kind(&focus_kind);
    let selected: Vec<String> = {
        let s = app.workspace.selected_ids();
        if s.is_empty() {
            // The semantic focus is the implicit selection on first paint, so
            // the inspector and `this` intents work before the user clicks.
            vec![focus.clone()]
        } else {
            s
        }
    };
    let primary = app
        .workspace
        .selection
        .clone()
        .or_else(|| Some(focus.clone()));
    let report = semantics::selection_report(&rt.snap, primary.as_deref(), &selected);
    let coverage = app.coverage.clone();
    let crumbs: Vec<String> = app
        .canvas
        .crumbs
        .iter()
        .filter(|id| rt.snap.entities.contains_key(*id))
        .cloned()
        .collect();
    // Everything the canvas needs from the snapshot is copied here, so the
    // rest of the frame can mutate view state without holding the world borrow.
    let ids: Vec<String> = std::iter::once(focus.clone())
        .chain(set.children.iter().cloned())
        .collect();
    let index: BTreeMap<String, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i))
        .collect();
    let node_kinds: Vec<String> = ids
        .iter()
        .map(|id| {
            rt.snap
                .entities
                .get(id)
                .map(|e| e.kind.clone())
                .unwrap_or_default()
        })
        .collect();
    let links: Vec<(usize, usize, physis_kernel::RelationType)> = rt
        .snap
        .edges
        .iter()
        .filter_map(|edge| {
            let a = *index.get(&edge.source.0)?;
            let b = *index.get(&edge.target.0)?;
            Some((a, b, edge.predicate))
        })
        .collect();

    if app.canvas.field_on {
        let key = (Arc::as_ptr(&rt.snap) as usize, focus.clone());
        if app.canvas.field_cache.as_ref() != Some(&key) {
            let graph = physis_field::ConceptGraph::from_snapshot(&rt.snap);
            let mut field = physis_field::Field::new(graph);
            field.config.top_k = 16;
            let report = field.activate(&[focus.as_str()], &[], 16);
            app.canvas.field = Some(field);
            app.canvas.field_report = Some(report);
            app.canvas.field_cache = Some(key);
        }
    }

    // ── header ──────────────────────────────────────────────────────────
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::accent("world"));
        if !crumbs.is_empty() {
            ui.label(theme::muted("›"));
            for (i, id) in crumbs.iter().enumerate() {
                let label = short_id(id, 28);
                if ui
                    .add(egui::Label::new(theme::muted(&label)).sense(egui::Sense::click()))
                    .on_hover_text(id)
                    .clicked()
                {
                    app.canvas_rewind(i);
                }
                if i + 1 < crumbs.len() {
                    ui.label(theme::muted("›"));
                }
            }
            ui.label(theme::muted("›"));
        }
        ui.label(egui::RichText::new(short_id(&focus, 42)).strong());
        ui.label(theme::muted(&format!(
            "[{} · {}]",
            focus_kind,
            level.label()
        )));
        ui.separator();
        ui.label(format!(
            "{} deeper · {} shown",
            set.children.len(),
            set.children.len() + 1
        ));
        if set.truncated > 0 {
            ui.colored_label(theme::KIND_TEST, format!("+{} not shown", set.truncated));
        }
        match &coverage {
            Some(c) if c.truncated => {
                ui.colored_label(theme::DANGER, "PARTIAL: discovery truncated");
            }
            Some(c) => {
                ui.label(theme::muted(&format!(
                    "{} files · {} structurally parsed",
                    c.files,
                    c.rust_files + c.parsed_files
                )));
                if c.refused_files > 0 {
                    ui.colored_label(
                        theme::KIND_TEST,
                        format!("{} refused: credential-like names", c.refused_files),
                    )
                    .on_hover_text(
                        "Named like a secret (.env, *.pem, id_rsa, …) and never read. Rename the file to import it on purpose.",
                    );
                }
            }
            None => {
                ui.label(theme::muted("coverage unknown — re-observe"));
            }
        }
        if app.stored_credential_rows > 0 {
            ui.colored_label(
                theme::DANGER,
                format!(
                    "{} stored row(s) name credential files",
                    app.stored_credential_rows
                ),
            )
            .on_hover_text(
                "Written by a scan that ran before credential refusal existed. The log is append-only: re-observe with an empty store to drop them.",
            );
        }
        if crate::theme::small_btn(ui, app.canvas.layout.label())
            .on_hover_text("cycle radial / tree / list")
            .clicked()
        {
            app.canvas.layout = match app.canvas.layout {
                WorldLayout::Radial => WorldLayout::Tree,
                WorldLayout::Tree => WorldLayout::List,
                WorldLayout::List => WorldLayout::Radial,
            };
        }
        if crate::theme::small_btn(ui, "up")
            .on_hover_text("semantic zoom out (Backspace)")
            .clicked()
        {
            app.canvas_up();
        }
        if crate::theme::small_btn(
            ui,
            if app.canvas.field_on {
                "field on"
            } else {
                "field"
            },
        )
        .on_hover_text("activation over the canonical snapshot")
        .clicked()
        {
            app.canvas.field_on = !app.canvas.field_on;
            app.canvas.field_cache = None;
            app.save_layout();
        }
        ui.label(theme::muted(&format!(
            "zoom {:.2} · semantic {}",
            app.canvas.zoom,
            level.label()
        )));
    });
    if let Some(note) = &set.note {
        ui.label(theme::muted(note));
    }

    // ── canvas ──────────────────────────────────────────────────────────
    // The viewport dominates by construction, not by hope.
    //
    // Measured on a 1300x850 window: the canvas took ~39% of the content area
    // while the drawer reserved 320px for a few lines of text, and the UX
    // contract requires the viewport to hold at least 65%. The drawer is a
    // ScrollArea with `max_height`, so capping it and giving the canvas the
    // remainder keeps both true: the viewport is always the majority, and the
    // drawer scrolls instead of squeezing it.
    // Both a viewport floor and a drawer floor, fitted to what is actually
    // there. A hard `max(260)` on the canvas overflowed a 500px window by ~92px
    // and pushed the drawer off-screen entirely — the console vanished rather
    // than shrinking. The split now divides the pane and only then applies
    // floors it can afford, so the sum always fits.
    let (canvas_h, drawer_h) = split_pane(ui.available_height());
    let (resp, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), canvas_h),
        egui::Sense::click_and_drag(),
    );
    let rect = resp.rect;
    if resp.dragged() {
        app.canvas.offset += resp.drag_delta();
    }
    // A faint grid says "this is a canvas", not "this is a dashboard".
    let mut x = rect.min.x;
    while x <= rect.max.x {
        painter.line_segment(
            [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
            egui::Stroke::new(0.5, theme::LINE.linear_multiply(0.35)),
        );
        x += 40.0;
    }
    let mut y = rect.min.y;
    while y <= rect.max.y {
        painter.line_segment(
            [egui::pos2(rect.min.x, y), egui::pos2(rect.max.x, y)],
            egui::Stroke::new(0.5, theme::LINE.linear_multiply(0.35)),
        );
        y += 40.0;
    }

    let pos = layout_positions(
        &ids,
        &set,
        rect,
        app.canvas.layout,
        app.canvas.zoom,
        app.canvas.offset,
    );
    app.canvas.positions = ids.iter().cloned().zip(pos.iter().copied()).collect();

    // Edges: only the ones whose both ends are on screen, drawn before nodes.
    let path_pairs: BTreeSet<(String, String)> = app
        .canvas
        .path
        .windows(2)
        .map(|w| (w[0].clone(), w[1].clone()))
        .collect();
    for (a, b, predicate) in &links {
        let (a, b) = (*a, *b);
        let highlighted = path_pairs.contains(&(ids[a].clone(), ids[b].clone()))
            || path_pairs.contains(&(ids[b].clone(), ids[a].clone()));
        let color =
            if highlighted {
                theme::ACCENT
            } else {
                match predicate {
                    physis_kernel::RelationType::Calls => theme::EDGE_CALLS,
                    physis_kernel::RelationType::Imports
                    | physis_kernel::RelationType::DependsOn => theme::EDGE_DEPENDS,
                    physis_kernel::RelationType::Contains
                    | physis_kernel::RelationType::Defines => theme::EDGE_CONTAINS,
                    _ => theme::EDGE_OTHER,
                }
            };
        let width = if highlighted { 2.4 } else { 1.0 };
        painter.line_segment([pos[a], pos[b]], egui::Stroke::new(width, color));
        // One arrowhead so direction is visible, not implied.
        if !highlighted {
            let dir = (pos[b] - pos[a]).normalized();
            let tip = pos[b] - dir * 10.0;
            let n = egui::vec2(-dir.y, dir.x) * 4.0;
            painter.add(egui::Shape::convex_polygon(
                vec![pos[b] - dir * 2.0, tip + n, tip - n],
                color,
                egui::Stroke::NONE,
            ));
        }
    }

    let hovered = resp.hover_pos().and_then(|p| nearest_node(&pos, p));
    app.canvas.hover = hovered.map(|i| ids[i].clone());

    for (i, id) in ids.iter().enumerate() {
        let is_focus = i == 0;
        let is_selected = app.workspace.selected.contains(id)
            || app.workspace.selection.as_deref() == Some(id.as_str());
        let is_primary = app.workspace.selection.as_deref() == Some(id.as_str());
        let kind = node_kinds[i].as_str();
        let activation = app
            .canvas
            .field_report
            .as_ref()
            .and_then(|r| r.find(id))
            .map(|a| a.strength);
        draw_node(
            &painter,
            pos[i],
            kind,
            id,
            is_focus,
            is_selected,
            is_primary,
            hovered == Some(i),
            app.canvas.zoom,
            activation,
        );
    }

    // ── input ───────────────────────────────────────────────────────────
    let mut ask: Option<Ask> = None;
    let mods = ui.input(|i| i.modifiers);
    if resp.double_clicked() {
        if let Some(i) = hovered {
            ask = Some(Ask::Dive(ids[i].clone()));
        }
    } else if resp.clicked() {
        if let Some(i) = hovered {
            let id = ids[i].clone();
            ask = Some(if mods.ctrl || mods.command {
                Ask::Toggle(id)
            } else if mods.shift {
                Ask::Add(id)
            } else {
                Ask::Select(id)
            });
        }
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if mods.ctrl || mods.command {
            if scroll.abs() > 1.0 {
                app.canvas.zoom = (app.canvas.zoom * (1.0 + scroll * 0.0015)).clamp(0.35, 4.0);
            }
        } else if scroll > 1.0 {
            ask = Some(match hovered {
                Some(i) if i > 0 => Ask::Dive(ids[i].clone()),
                _ => Ask::Up,
            });
        } else if scroll < -1.0 {
            ask = Some(Ask::Up);
        }
    }
    if !ui.ctx().egui_wants_keyboard_input() {
        let (enter, back, esc, plus, minus) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Backspace),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals),
                i.key_pressed(egui::Key::Minus),
            )
        });
        if enter {
            let target = hovered
                .map(|i| ids[i].clone())
                .or_else(|| app.workspace.selection.clone().filter(|s| s != &focus));
            if let Some(id) = target {
                ask = Some(Ask::Dive(id));
            }
        }
        if back {
            ask = Some(Ask::Up);
        }
        if esc {
            ask = Some(Ask::Clear);
        }
        if plus {
            app.canvas.zoom = (app.canvas.zoom * 1.1).clamp(0.35, 4.0);
        }
        if minus {
            app.canvas.zoom = (app.canvas.zoom / 1.1).clamp(0.35, 4.0);
        }
    }

    // ── drawer: ask, inspect, act ───────────────────────────────────────
    ui.separator();
    let mut run_intent = false;
    let mut open_action: Option<String> = None;
    let mut compile_for: Option<String> = None;
    let mut stage = false;
    let mut write = false;
    let mut cancel = false;
    let mut clear = false;

    egui::ScrollArea::vertical()
        .max_height(drawer_h)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::accent("ask"));
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut app.canvas.intent)
                        .hint_text("show what depends on this · what would break if I change this")
                        .desired_width((ui.available_width() - 120.0).max(180.0)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    run_intent = true;
                }
                if ui.button("run").clicked() {
                    run_intent = true;
                }
                if ui.button("clear").clicked() {
                    clear = true;
                }
            });
            if let Some(report) = &app.canvas.report {
                ui.add_space(3.0);
                ui.monospace(report);
            }
            ui.separator();

            if app.canvas.field_on {
                if let Some(r) = &app.canvas.field_report {
                    crate::theme::section_head(ui, "activation", theme::KIND_TEST);
                    ui.label(theme::muted(&format!(
                        "canonical snapshot · {} active · {} steps · {:.2} ms",
                        r.active.len(),
                        r.steps,
                        r.elapsed_ms
                    )));
                    for a in r.active.iter().take(8) {
                        let why = a
                            .support
                            .first()
                            .map(|p| p.summary())
                            .unwrap_or_else(|| "(seed)".into());
                        ui.label(theme::muted(&format!(
                            "{}  {:.3}  {}",
                            a.id, a.strength, why
                        )));
                    }
                }
            }
            crate::theme::section_head(ui, "selection", theme::ACCENT);
            if !app.canvas.note.is_empty() {
                ui.label(theme::muted(&app.canvas.note));
            }
            if report.ids.is_empty() {
                ui.label(theme::muted(
                    "nothing selected — click a node, Ctrl+click to add, Shift+click to extend",
                ));
            } else {
                ui.label(format!(
                    "{} object(s) · {} evidence seq(s){}",
                    report.ids.len(),
                    report.evidence,
                    if report.ambiguous.is_empty() {
                        String::new()
                    } else {
                        format!(" · {} ambiguous", report.ambiguous.len())
                    }
                ));
                if let Some(primary) = &report.primary {
                    let kind = report
                        .kinds
                        .iter()
                        .map(|(k, n)| format!("{k}×{n}"))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(short_id(primary, 46)).strong());
                        ui.label(theme::muted(&kind));
                        if ui.button("context").clicked() {
                            compile_for = Some(primary.clone());
                        }
                        if ui.button("stage change").clicked() {
                            open_action = Some(primary.clone());
                        }
                    });
                }
                if !report.tests.is_empty() {
                    ui.label(theme::muted(&format!(
                        "tests: {}",
                        report
                            .tests
                            .iter()
                            .take(6)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                if !report.callers.is_empty() {
                    ui.label(theme::muted(&format!(
                        "callers: {}",
                        report
                            .callers
                            .iter()
                            .take(6)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )));
                }
                if !report.paths.is_empty() {
                    for (to, path) in report.paths.iter().take(4) {
                        let hops = path
                            .iter()
                            .map(|h| {
                                format!(
                                    "{}--{}-->{}",
                                    short_id(&h.from, 18),
                                    h.predicate.as_str(),
                                    short_id(&h.to, 18)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("  ");
                        ui.label(theme::muted(&format!(
                            "path → {} ({} hop): {hops}",
                            short_id(to, 22),
                            path.len()
                        )));
                    }
                }
                if !report.outgoing.is_empty() || !report.incoming.is_empty() {
                    egui::CollapsingHeader::new(format!(
                        "relations ({} out · {} in{})",
                        report.outgoing.len(),
                        report.incoming.len(),
                        if report.truncated > 0 {
                            format!(" · {} cut", report.truncated)
                        } else {
                            String::new()
                        }
                    ))
                    .id_salt("world-relations")
                    .show(ui, |ui| {
                        for row in report.outgoing.iter().take(12) {
                            ui.label(theme::muted(&format!(
                                "→ {}  {}",
                                row.predicate,
                                short_id(&row.other, 40)
                            )));
                        }
                        for row in report.incoming.iter().take(12) {
                            ui.label(theme::muted(&format!(
                                "← {}  {}",
                                row.predicate,
                                short_id(&row.other, 40)
                            )));
                        }
                    });
                }
            }

            if let Some(action) = app.canvas.action.as_mut() {
                ui.separator();
                crate::theme::section_head(ui, "staged change", theme::KIND_TEST);
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(short_id(&action.id, 46)).strong());
                    ui.label(theme::muted(&format!(
                        "revision {}",
                        action.revision.as_deref().unwrap_or("unknown")
                    )));
                    if action.editor.dirty {
                        ui.colored_label(theme::WARN, "modified");
                    }
                });
                let resp = ui.add(
                    egui::TextEdit::multiline(&mut action.editor.buffer)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .code_editor(),
                );
                if resp.changed() {
                    action.editor.dirty = true;
                    action.editor.confirm = false;
                }
                if action.editor.dirty {
                    let (added, removed, preview) = action.editor.diff();
                    ui.label(theme::muted(&format!(
                        "diff: +{added}/-{removed} lines (preview, not a patch)"
                    )));
                    if !preview.is_empty() {
                        ui.monospace(preview);
                    }
                }
                ui.label(theme::muted(&action.editor.status));
                if !action.impact.callers.is_empty() {
                    ui.label(theme::muted(&format!(
                        "predicted callers: {}",
                        action
                            .impact
                            .callers
                            .iter()
                            .take(5)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )));
                }
                if !action.impact.tests.is_empty() {
                    ui.label(theme::muted(&format!(
                        "covering tests: {}",
                        action
                            .impact
                            .tests
                            .iter()
                            .take(5)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )));
                }
                if action.impact.truncated {
                    ui.label(theme::muted(&format!(
                        "dependents: {} shown (truncated)",
                        action.impact.dependents.len()
                    )));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut action.authorized, "authorize write");
                    if ui.button("stage").clicked() {
                        stage = true;
                    }
                    if ui
                        .add_enabled(action.authorized, egui::Button::new("write"))
                        .on_hover_text("writes through Runtime::write_symbol / write_object")
                        .clicked()
                    {
                        write = true;
                    }
                    if ui.button("cancel").clicked() {
                        cancel = true;
                    }
                });
            }
        });

    if run_intent {
        app.canvas_run_intent();
    }
    if let Some(id) = compile_for {
        app.compile_context_for(&id);
    }
    if let Some(id) = open_action {
        app.canvas_open_action(&id);
    }
    if stage {
        app.canvas_stage();
    }
    if write {
        app.canvas_write();
    }
    if cancel {
        app.canvas.action = None;
        app.canvas.note = "staged change discarded".into();
    }
    if clear {
        ask = Some(Ask::Clear);
    }
    match ask {
        Some(Ask::Select(id)) => app.canvas_select(id),
        Some(Ask::Add(id)) => app.canvas_add(id),
        Some(Ask::Toggle(id)) => app.canvas_toggle(id),
        Some(Ask::Dive(id)) => app.canvas_dive(id),
        Some(Ask::Up) => app.canvas_up(),
        Some(Ask::Clear) => app.canvas_clear(),
        None => {}
    }
}

/// Positions for `ids` (focus first). Pure and deterministic.
/// Which node a pointer is over. Radius, not "bounding box": the nodes are
/// circles, and two adjacent ones can be closer than their radii, so the
/// nearest wins rather than the first within range.
fn nearest_node(pos: &[egui::Pos2], p: egui::Pos2) -> Option<usize> {
    const RADIUS: f32 = 26.0;
    pos.iter()
        .enumerate()
        .map(|(i, q)| (i, q.distance(p)))
        .filter(|(_, d)| *d <= RADIUS)
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, _)| i)
}

fn layout_positions(
    ids: &[String],
    set: &ChildSet,
    rect: egui::Rect,
    layout: WorldLayout,
    zoom: f32,
    offset: egui::Vec2,
) -> Vec<egui::Pos2> {
    let n = ids.len().saturating_sub(1);
    let center = rect.center() + offset;
    let mut out = Vec::with_capacity(ids.len());
    match layout {
        WorldLayout::Radial => {
            out.push(center);
            let per_ring = 20usize;
            // Use more of the panel: the previous 0.28 of the SHORTER side
            // put a 3-node graph in a small hub while two thirds of the
            // viewport stayed empty.
            let base = (rect.width().min(rect.height()) * 0.34 * zoom).max(80.0);
            for i in 0..n {
                let ring = i / per_ring;
                let idx = i % per_ring;
                let count = per_ring.min(n.saturating_sub(ring * per_ring)).max(1);
                let angle =
                    std::f32::consts::TAU * (idx as f32) / (count as f32) + ring as f32 * 0.35;
                let r = base * (ring as f32 + 1.0);
                out.push(egui::pos2(
                    center.x + r * angle.cos(),
                    center.y + r * angle.sin(),
                ));
            }
        }
        WorldLayout::Tree => {
            out.push(egui::pos2(rect.min.x + 90.0 + offset.x, center.y));
            for i in 0..n {
                let col = i / 16;
                let row = i % 16;
                out.push(egui::pos2(
                    rect.min.x + 260.0 + col as f32 * 190.0 + offset.x,
                    rect.min.y + 50.0 + row as f32 * 30.0 + offset.y,
                ));
            }
        }
        WorldLayout::List => {
            out.push(egui::pos2(
                rect.min.x + 70.0 + offset.x,
                rect.min.y + 40.0 + offset.y,
            ));
            for i in 0..n {
                out.push(egui::pos2(
                    rect.min.x + 70.0 + offset.x,
                    rect.min.y + 76.0 + i as f32 * 30.0 + offset.y,
                ));
            }
        }
    }
    // Tree/list can overflow; `set` is capped, so this is bounded anyway.
    let _ = set;
    out
}

/// One typed node. The shape carries the kind; it is not an anonymous box.
#[allow(clippy::too_many_arguments)]
fn draw_node(
    painter: &egui::Painter,
    at: egui::Pos2,
    kind: &str,
    id: &str,
    is_focus: bool,
    is_selected: bool,
    is_primary: bool,
    hovered: bool,
    zoom: f32,
    activation: Option<f32>,
) {
    let r = (if is_focus { 13.0 } else { 9.0 }) * zoom.clamp(0.6, 2.2);
    let color = graph::kind_color(kind);
    let label = short_id(id, 34);
    match kind {
        "file" | "document" => {
            let rect = egui::Rect::from_center_size(at, egui::vec2(r * 2.2, r * 1.6));
            painter.rect_filled(rect, 3.0, color.linear_multiply(0.55));
            painter.rect_stroke(
                rect,
                3.0,
                egui::Stroke::new(1.2, color),
                egui::StrokeKind::Middle,
            );
            if kind == "document" {
                painter.line_segment(
                    [
                        egui::pos2(rect.max.x - 6.0, rect.min.y),
                        egui::pos2(rect.max.x - 6.0, rect.min.y + 6.0),
                    ],
                    egui::Stroke::new(1.0, color),
                );
            }
        }
        "symbol" => {
            painter.circle_filled(at, r, color.linear_multiply(0.6));
        }
        "test" => {
            let pts = vec![
                egui::pos2(at.x, at.y - r),
                egui::pos2(at.x + r, at.y),
                egui::pos2(at.x, at.y + r),
                egui::pos2(at.x - r, at.y),
            ];
            painter.add(egui::Shape::convex_polygon(
                pts,
                color.linear_multiply(0.55),
                egui::Stroke::new(1.2, color),
            ));
        }
        "package" | "dep" => {
            let rect = egui::Rect::from_center_size(at, egui::vec2(r * 2.4, r * 1.6));
            painter.rect_filled(rect, 2.0, color.linear_multiply(0.45));
            painter.rect_stroke(
                rect,
                2.0,
                egui::Stroke::new(1.6, color),
                egui::StrokeKind::Middle,
            );
            painter.rect_stroke(
                rect.expand(3.0),
                3.0,
                egui::Stroke::new(0.8, color.linear_multiply(0.7)),
                egui::StrokeKind::Middle,
            );
        }
        "service" => {
            let rect = egui::Rect::from_center_size(at, egui::vec2(r * 2.0, r * 1.4));
            painter.rect_filled(rect, r, color.linear_multiply(0.5));
            painter.rect_stroke(
                rect,
                r,
                egui::Stroke::new(1.2, color),
                egui::StrokeKind::Middle,
            );
        }
        "process" => {
            painter.circle_filled(at, r * 0.8, color.linear_multiply(0.7));
            painter.circle_stroke(at, r * 1.15, egui::Stroke::new(0.8, color));
        }
        "socket" => {
            let rect = egui::Rect::from_center_size(at, egui::vec2(r * 1.5, r * 1.5));
            painter.rect_filled(rect, 1.0, color.linear_multiply(0.45));
            painter.circle_filled(at, r * 0.35, color);
        }
        "machine" => {
            let rect = egui::Rect::from_center_size(at, egui::vec2(r * 2.6, r * 1.4));
            painter.rect_filled(rect, 2.0, color.linear_multiply(0.35));
            painter.rect_stroke(
                rect,
                2.0,
                egui::Stroke::new(1.4, color),
                egui::StrokeKind::Middle,
            );
        }
        _ => {
            painter.circle_filled(at, r, color.linear_multiply(0.6));
        }
    }
    if is_selected {
        painter.circle_stroke(at, r + 5.0, egui::Stroke::new(2.0, theme::ACCENT));
    }
    if is_primary {
        painter.circle_stroke(at, r + 8.0, egui::Stroke::new(1.0, theme::TEXT));
    }
    if let Some(a) = activation {
        let w = 1.0 + 2.5 * a.min(1.0);
        painter.circle_stroke(
            at,
            r + 3.0,
            egui::Stroke::new(w, theme::KIND_TEST.linear_multiply(0.8)),
        );
    }
    if zoom >= 0.55 {
        painter.text(
            egui::pos2(at.x, at.y + r + 11.0),
            egui::Align2::CENTER_TOP,
            label,
            // Node labels are content, not chrome: use the theme's small
            // size (11.5) rather than a hard-coded 10.5 that sits under it.
            egui::FontId::proportional(theme::TEXT_SMALL),
            if hovered || is_selected {
                theme::NODE_LABEL
            } else {
                theme::NODE_LABEL_DIM
            },
        );
    }
}

fn short_id(id: &str, n: usize) -> String {
    let s = id
        .split_once(':')
        .map(|(kind, rest)| format!("{kind}:{}", rest.rsplit("::").next().unwrap_or(rest)))
        .unwrap_or_else(|| id.to_string());
    if s.chars().count() <= n {
        s
    } else {
        format!(
            "{}…",
            s.chars().take(n.saturating_sub(1)).collect::<String>()
        )
    }
}

// ── app methods ─────────────────────────────────────────────────────────

impl GuiApp {
    fn snap(&self) -> Option<&Snapshot> {
        self.rt.as_ref().map(|rt| rt.snap.as_ref())
    }

    pub(crate) fn canvas_select(&mut self, id: String) {
        self.select(id.clone());
        self.canvas.focus = Some(id.clone());
        self.canvas.path.clear();
        self.canvas.report = None;
    }

    pub(crate) fn canvas_add(&mut self, id: String) {
        self.workspace.add_selected(&id);
        self.focus = Some(id.clone());
        self.workspace.selection = Some(id);
        self.inspector_open = true;
        self.inspector_entity = true;
        self.canvas.path.clear();
    }

    pub(crate) fn canvas_toggle(&mut self, id: String) {
        self.workspace.toggle_selected(&id);
        self.focus = self.workspace.selection.clone();
        self.canvas.path.clear();
    }

    pub(crate) fn canvas_clear(&mut self) {
        self.workspace.clear_selection();
        self.focus = None;
        self.canvas.path.clear();
        self.canvas.report = None;
    }

    pub(crate) fn canvas_dive(&mut self, id: String) {
        let Some(snap) = self.snap() else {
            return;
        };
        if !snap.entities.contains_key(&id) {
            self.canvas.note = format!("{id} is not in the current world");
            return;
        }
        let children = semantics::children(snap, &id);
        if children.children.is_empty() {
            self.canvas.note = children
                .note
                .unwrap_or_else(|| format!("no deeper evidence observed for {id}"));
            self.canvas_select(id);
            return;
        }
        let current = self
            .canvas
            .focus
            .clone()
            .or_else(|| self.workspace.selection.clone());
        if let Some(current) = current {
            if current != id && !self.canvas.crumbs.contains(&current) {
                self.canvas.crumbs.push(current);
            }
        }
        self.canvas.focus = Some(id.clone());
        self.canvas.cache = None;
        self.select(id);
        self.canvas.note = format!(
            "{} children at {}",
            children.children.len(),
            children.level.next().map(|l| l.label()).unwrap_or("deeper")
        );
        self.canvas.path.clear();
    }

    pub(crate) fn canvas_up(&mut self) {
        let Some(prev) = self.canvas.crumbs.pop() else {
            self.canvas.note = "already at the widest semantic level".into();
            return;
        };
        self.canvas.focus = Some(prev.clone());
        self.select(prev);
        self.canvas.cache = None;
        self.canvas.note = "zoom out".into();
    }

    pub(crate) fn canvas_rewind(&mut self, index: usize) {
        if index + 1 >= self.canvas.crumbs.len() {
            return;
        }
        let id = self.canvas.crumbs[index].clone();
        self.canvas.crumbs.truncate(index);
        self.canvas.focus = Some(id.clone());
        self.select(id);
        self.canvas.cache = None;
    }

    pub(crate) fn canvas_open_action(&mut self, id: &str) {
        let root = self.path.clone();
        let editor = if id.starts_with("symbol:") {
            physis_editor::Editor::open_symbol(&root, id)
        } else if id.starts_with("file:") {
            physis_editor::Editor::open(&root, id)
        } else {
            Err(anyhow::anyhow!(
                "a staged change needs a `file:` or `symbol:` object; `{id}` is neither"
            ))
        };
        let mut editor = match editor {
            Ok(e) => e,
            Err(e) => {
                self.canvas.note = format!("cannot stage {id}: {e}");
                return;
            }
        };
        editor.insert_mode = true;
        let impact = self
            .snap()
            .map(|s| semantics::impact(s, id))
            .unwrap_or_default();
        let revision = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
        self.canvas.action = Some(ActionState {
            id: id.to_string(),
            editor,
            revision,
            authorized: false,
            impact,
        });
        self.canvas.note =
            format!("staged {id} — edit, authorize, then write; nothing is written by opening");
    }

    pub(crate) fn canvas_stage(&mut self) {
        let Some(mut action) = self.canvas.action.take() else {
            return;
        };
        if action.editor.confirm {
            self.canvas.note = "already staged — authorize and write, or edit again".into();
            self.canvas.action = Some(action);
            return;
        }
        let root = self.path.clone();
        let Some(rt) = self.rt.as_ref() else {
            self.canvas.action = Some(action);
            return;
        };
        let (status, receipt) = action.editor.stage_or_save(&root, rt);
        self.status = status.clone();
        self.canvas.note = status;
        if receipt.is_some() {
            // Defensive: the first press must never write.
            self.canvas.action = None;
            self.note_receipt("staged change");
            self.do_observe();
            return;
        }
        self.canvas.action = Some(action);
    }

    pub(crate) fn canvas_write(&mut self) {
        let Some(mut action) = self.canvas.action.take() else {
            return;
        };
        if !action.authorized {
            self.canvas.note = "refused: tick `authorize write` first".into();
            self.canvas.action = Some(action);
            return;
        }
        if !action.editor.confirm {
            self.canvas.note = "refused: stage the diff before writing".into();
            self.canvas.action = Some(action);
            return;
        }
        let current = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
        if action.revision.is_some() && action.revision != current {
            self.canvas.note = format!(
                "refused: world revision moved {} → {} — reopen the change",
                action.revision.as_deref().unwrap_or("unknown"),
                current.as_deref().unwrap_or("unknown")
            );
            self.canvas.action = Some(action);
            return;
        }
        let root = self.path.clone();
        let Some(rt) = self.rt.as_ref() else {
            self.canvas.action = Some(action);
            return;
        };
        let (status, receipt) = action.editor.stage_or_save(&root, rt);
        self.status = status.clone();
        self.canvas.note = status;
        if let Some(receipt) = receipt {
            self.note_receipt("write");
            self.canvas.action = None;
            self.canvas.note = format!(
                "verified write · revision {} · +{} symbols / -{} symbols · +{} observations",
                receipt.new_revision.as_deref().unwrap_or("uncommitted"),
                receipt.added_symbols.len(),
                receipt.removed_symbols.len(),
                receipt.observations_added
            );
            self.do_observe();
        } else {
            self.canvas.action = Some(action);
        }
    }

    // ── intents ─────────────────────────────────────────────────────────

    fn resolve_target(&self, token: &str) -> Result<String, String> {
        let Some(snap) = self.snap() else {
            return Err("world not loaded".into());
        };
        let t = token.trim();
        let lower = t.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "this" | "it" | "these" | "them" | "selection" | "selected"
        ) {
            return self
                .workspace
                .selection
                .clone()
                .or_else(|| self.workspace.selected_ids().first().cloned())
                .or_else(|| self.canvas.focus.clone())
                .ok_or_else(|| "no selection to resolve `this` against".to_string());
        }
        if snap.entities.contains_key(t) {
            return Ok(t.to_string());
        }
        let mut exact: Vec<String> = snap
            .entities
            .values()
            .filter(|e| e.label.eq_ignore_ascii_case(t))
            .map(|e| e.id.0.clone())
            .collect();
        exact.sort();
        exact.dedup();
        match exact.len() {
            1 => return Ok(exact.remove(0)),
            0 => {}
            _ => {
                return Err(format!(
                    "ambiguous `{t}`: {} matches ({})",
                    exact.len(),
                    exact.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
                ))
            }
        }
        let mut suffix: Vec<String> = snap
            .entities
            .keys()
            .filter(|id| id.ends_with(&format!("::{t}")) || id.ends_with(&format!(":{t}")))
            .cloned()
            .collect();
        suffix.sort();
        suffix.dedup();
        match suffix.len() {
            1 => Ok(suffix.remove(0)),
            0 => Err(format!("could not resolve `{t}` to a canonical id")),
            _ => Err(format!(
                "ambiguous `{t}`: {} ids ({})",
                suffix.len(),
                suffix
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn resolve_many(&self, targets: &[String]) -> Result<Vec<String>, String> {
        if targets.is_empty() {
            let selected = self.workspace.selected_ids();
            if selected.is_empty() {
                if let Some(focus) = self.canvas.focus.clone() {
                    return Ok(vec![focus]);
                }
                return Err("no target: name an object or select one".into());
            }
            return Ok(selected);
        }
        let mut out = Vec::new();
        for t in targets {
            out.push(self.resolve_target(t)?);
        }
        out.dedup();
        Ok(out)
    }

    pub(crate) fn canvas_run_intent(&mut self) {
        let line = self.canvas.intent.trim().to_string();
        let parsed = crate::intent::parse(&line);
        let result = match parsed {
            crate::intent::Parsed::Unsupported {
                reason, nearest, ..
            } => Err(match nearest {
                Some(n) => format!("unsupported: {reason} (try `{n}`)"),
                None => format!("unsupported: {reason}"),
            }),
            crate::intent::Parsed::Intent(intent) => self.run_intent(intent),
        };
        match result {
            Ok(text) => self.canvas.report = Some(text),
            Err(e) => self.canvas.report = Some(format!("✗ {e}")),
        }
    }

    fn run_intent(&mut self, intent: crate::intent::Intent) -> Result<String, String> {
        use crate::intent::Intent;
        use physis_runtime::facade::LensService;

        let Some(rt) = self.rt.as_ref() else {
            return Err("world not loaded".into());
        };
        match intent {
            Intent::DependsOn { targets } => {
                let ids = self.resolve_many(&targets)?;
                let engine = physis_query::QueryEngine::new(&rt.snap);
                let mut out = vec![format!("depends-on · {}", ids.join(", "))];
                for id in &ids {
                    let deps = engine.depends_on(id);
                    let users = engine.used_by(id);
                    out.push(format!(
                        "\n{id}\n  depends on ({}): {}\n  used by ({}): {}",
                        deps.len(),
                        if deps.is_empty() {
                            "none observed".to_string()
                        } else {
                            deps.join(" · ")
                        },
                        users.len(),
                        if users.is_empty() {
                            "none observed".to_string()
                        } else {
                            users
                                .iter()
                                .take(12)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · ")
                        }
                    ));
                }
                Ok(out.join("\n"))
            }
            Intent::WhatBreaks { targets } => {
                let ids = self.resolve_many(&targets)?;
                let mut out = vec![format!("what-breaks · {}", ids.join(", "))];
                for id in &ids {
                    let impact = semantics::impact(&rt.snap, id);
                    out.push(format!(
                        "\n{id}\n  callers ({}): {}\n  tests ({}): {}\n  dependents ({}): {}",
                        impact.callers.len(),
                        if impact.callers.is_empty() {
                            "none observed".to_string()
                        } else {
                            impact
                                .callers
                                .iter()
                                .take(8)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · ")
                        },
                        impact.tests.len(),
                        if impact.tests.is_empty() {
                            "none observed".to_string()
                        } else {
                            impact
                                .tests
                                .iter()
                                .take(8)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · ")
                        },
                        impact.dependents.len(),
                        if impact.dependents.is_empty() {
                            "none observed".to_string()
                        } else {
                            impact
                                .dependents
                                .iter()
                                .take(12)
                                .map(|(id, d)| format!("{id}(+{d})"))
                                .collect::<Vec<_>>()
                                .join(" · ")
                        }
                    ));
                    if impact.truncated {
                        out.push("  (bounded walk: more dependents exist)".into());
                    }
                }
                Ok(out.join("\n"))
            }
            Intent::ShortestPath { from, to } => {
                let from = match from {
                    Some(t) => self.resolve_target(&t)?,
                    None => self
                        .workspace
                        .selection
                        .clone()
                        .ok_or_else(|| "name a starting object".to_string())?,
                };
                let to = match to {
                    Some(t) => self.resolve_target(&t)?,
                    None => {
                        let selected = self.workspace.selected_ids();
                        selected
                            .into_iter()
                            .find(|id| id != &from)
                            .ok_or_else(|| "name a destination object".to_string())?
                    }
                };
                match semantics::shortest_path(&rt.snap, &from, &to, 8) {
                    Some(path) => {
                        self.canvas.path = std::iter::once(from.clone())
                            .chain(path.iter().map(|h| h.to.clone()))
                            .collect();
                        Ok(format!(
                            "shortest path · {from} → {to} ({} hops)\n{}",
                            path.len(),
                            path.iter()
                                .map(|h| format!(
                                    "  {} --{}--> {}",
                                    h.from,
                                    h.predicate.as_str(),
                                    h.to
                                ))
                                .collect::<Vec<_>>()
                                .join("\n")
                        ))
                    }
                    None => {
                        self.canvas.path.clear();
                        Ok(format!(
                            "no observed dependency path from {from} to {to} (this is an absence, not a proof)"
                        ))
                    }
                }
            }
            Intent::WhyRelation { a, b } => {
                let a = match a {
                    Some(t) => self.resolve_target(&t)?,
                    None => self
                        .workspace
                        .selection
                        .clone()
                        .ok_or_else(|| "name the first object".to_string())?,
                };
                let b = match b {
                    Some(t) => self.resolve_target(&t)?,
                    None => self
                        .workspace
                        .selected_ids()
                        .into_iter()
                        .find(|id| id != &a)
                        .ok_or_else(|| "name the second object".to_string())?,
                };
                let mut rows = Vec::new();
                for edge in &rt.snap.edges {
                    let forward = edge.source.0 == a && edge.target.0 == b;
                    let reverse = edge.source.0 == b && edge.target.0 == a;
                    if forward || reverse {
                        rows.push(format!(
                            "  {} --{}--> {}  confidence {:.2} · evidence {:?}",
                            edge.source.0,
                            edge.predicate.as_str(),
                            edge.target.0,
                            edge.confidence,
                            edge.provenance
                        ));
                    }
                }
                if rows.is_empty() {
                    Ok(format!(
                        "no direct observed relation between {a} and {b} (absence, not proof)"
                    ))
                } else {
                    Ok(format!("why relation · {a} ↔ {b}\n{}", rows.join("\n")))
                }
            }
            Intent::CompileContext { targets } => {
                let ids = self.resolve_many(&targets)?;
                let query = ids.join(" ");
                let focus = ids.first().cloned();
                let compiled = rt.compile_context(&query, self.ctx_budget, focus.as_deref());
                let stats = compiled.stats.clone();
                self.ctx_query = query.clone();
                self.compiled = Some(compiled);
                Ok(format!(
                    "compile-context · {query}\n  budget {}/{} tokens · {} objects · truncated {}\n  strategies: {}",
                    stats.selected_tokens,
                    stats.budget,
                    stats.selected_objects,
                    stats.truncated,
                    stats.strategies.join(", ")
                ))
            }
            Intent::WhatChanged { target } => {
                let revision = rt.snap.revision.as_deref().unwrap_or("unknown");
                let mut out = vec![format!(
                    "what-changed · revision {revision} · base commit {} · dirty {}",
                    rt.snap.base_commit.as_deref().unwrap_or("unknown"),
                    rt.snap
                        .worktree_dirty
                        .map(|b| b.to_string())
                        .unwrap_or_else(|| "unknown".into())
                )];
                if let Some(target) = target {
                    let id = self.resolve_target(&target)?;
                    let mut rows = Vec::new();
                    for edge in &rt.snap.edges {
                        if edge.predicate == physis_kernel::RelationType::ChangedIn
                            && (edge.source.0 == id || edge.target.0 == id)
                        {
                            rows.push(format!(
                                "  {} --CHANGED_IN--> {}",
                                edge.source.0, edge.target.0
                            ));
                        }
                    }
                    if rows.is_empty() {
                        out.push(format!("  no CHANGED_IN evidence observed for {id}"));
                    } else {
                        out.push(format!("  {id}"));
                        out.extend(rows);
                    }
                }
                out.push("  recent observations:".into());
                for obs in rt.snap.observations.iter().rev().take(8) {
                    out.push(format!("  #{} {} {}", obs.seq, obs.source.0, obs.subject));
                }
                Ok(out.join("\n"))
            }
            Intent::Counterexample { targets } => {
                let ids = self.resolve_many(&targets)?;
                let mut rows = Vec::new();
                for edge in &rt.snap.edges {
                    if edge.predicate != physis_kernel::RelationType::Contradicts {
                        continue;
                    }
                    if ids
                        .iter()
                        .any(|id| &edge.source.0 == id || &edge.target.0 == id)
                    {
                        rows.push(format!(
                            "  {} --CONTRADICTS--> {}  evidence {:?}",
                            edge.source.0, edge.target.0, edge.provenance
                        ));
                    }
                }
                if rows.is_empty() {
                    Ok(format!(
                        "no CONTRADICTS edge observed for {} — a counterexample needs an observed claim; none can be invented",
                        ids.join(", ")
                    ))
                } else {
                    Ok(format!(
                        "counterexample · {}\n{}",
                        ids.join(", "),
                        rows.join("\n")
                    ))
                }
            }
            Intent::Evidence { targets } => {
                let ids = self.resolve_many(&targets)?;
                let mut out = vec![format!("evidence · {}", ids.join(", "))];
                for id in &ids {
                    let lens = rt.lens(id, "evidence", 20);
                    out.push(format!(
                        "\n{id}\n  lens: shown {} · excluded {} · incident {}",
                        lens.counts.shown, lens.counts.excluded, lens.counts.incident
                    ));
                    for row in lens.shown.iter().take(8) {
                        out.push(format!(
                            "  {} {} {}  evidence {:?}",
                            match row.direction {
                                physis_projection::Direction::In => "←",
                                _ => "→",
                            },
                            row.predicate.as_str(),
                            row.other.id.0,
                            row.evidence
                        ));
                    }
                    if !lens.excluded.is_empty() {
                        out.push(format!(
                            "  {} excluded (reasons kept in the lens)",
                            lens.excluded.len()
                        ));
                    }
                    let verify = rt.verify(id);
                    out.push(format!(
                        "  verification: {}",
                        physis_projection::status_word(verify.status)
                    ));
                    for leg in verify.legs.iter().take(6) {
                        out.push(format!(
                            "    {} [{}] {}",
                            leg.property,
                            physis_projection::status_word(leg.status),
                            leg.detail
                        ));
                    }
                }
                Ok(out.join("\n"))
            }
            Intent::Compare { a, b } => {
                let pair = match (a, b) {
                    (Some(a), Some(b)) if a == b => {
                        let selected = self.workspace.selected_ids();
                        let ids: Vec<String> = if selected.len() >= 2 {
                            selected
                        } else {
                            vec![self.resolve_target(&a)?]
                        };
                        (
                            ids[0].clone(),
                            ids.get(1).cloned().unwrap_or_else(|| ids[0].clone()),
                        )
                    }
                    (Some(a), Some(b)) => (self.resolve_target(&a)?, self.resolve_target(&b)?),
                    _ => {
                        let ids = self.workspace.selected_ids();
                        if ids.len() < 2 {
                            return Err("select two objects to compare".into());
                        }
                        (ids[0].clone(), ids[1].clone())
                    }
                };
                let mut out = vec![format!("compare · {} ↔ {}", pair.0, pair.1)];
                for id in [&pair.0, &pair.1] {
                    if let Some(e) = rt.snap.entities.get(id) {
                        out.push(format!(
                            "  {id}  [{}] {} · {} evidence",
                            e.kind,
                            e.label,
                            e.evidence.len()
                        ));
                    }
                }
                for edge in &rt.snap.edges {
                    if matches!(
                        edge.predicate,
                        physis_kernel::RelationType::EquivalentTo
                            | physis_kernel::RelationType::DiffersFrom
                            | physis_kernel::RelationType::SimilarTo
                    ) && ((edge.source.0 == pair.0 && edge.target.0 == pair.1)
                        || (edge.source.0 == pair.1 && edge.target.0 == pair.0))
                    {
                        out.push(format!(
                            "  relation: {} --{}--> {}  evidence {:?}",
                            edge.source.0,
                            edge.predicate.as_str(),
                            edge.target.0,
                            edge.provenance
                        ));
                    }
                }
                if out.len() == 3 {
                    out.push("  no EQUIVALENT_TO / DIFFERS_FROM / SIMILAR_TO edge observed".into());
                }
                Ok(out.join("\n"))
            }
            Intent::StageRepair { targets } => {
                let ids = self.resolve_many(&targets)?;
                let id = ids[0].clone();
                self.canvas_open_action(&id);
                Ok(format!(
                    "stage-repair · {id}\n  opened in the staged-change panel; nothing written"
                ))
            }
            Intent::Explain { targets } => {
                let ids = self.resolve_many(&targets)?;
                let id = ids[0].clone();
                let lens = rt.lens(&id, "structure", 24);
                let mut out = vec![format!(
                    "explain · {id}\n  kind {} · role {} · shown {} · excluded {} · incident {}",
                    lens.center.kind,
                    lens.role.label(),
                    lens.counts.shown,
                    lens.counts.excluded,
                    lens.counts.incident
                )];
                for row in lens.shown.iter().take(10) {
                    out.push(format!(
                        "  {} {} {}",
                        match row.direction {
                            physis_projection::Direction::In => "←",
                            _ => "→",
                        },
                        row.predicate.as_str(),
                        row.other.id.0
                    ));
                }
                let context = rt.context(&id, 240);
                out.push(format!(
                    "  context: {} relation(s), {} token(s)",
                    context.depends_on.len() + context.used_by.len(),
                    context.tokens
                ));
                Ok(out.join("\n"))
            }
        }
    }
}

/// Split the pane between the viewport and the drawer.
///
/// Floors are wishes; the squeeze is the truth. A hard floor on the canvas
/// overflowed a short pane and pushed the drawer off-screen entirely, so the
/// two are scaled together until their sum fits, and the result is what both
/// the view and the test use.
pub(crate) fn split_pane(available: f32) -> (f32, f32) {
    const GAP: f32 = 12.0;
    let available = available.max(120.0);
    // Below this there is not room for two regions at all, so the viewport wins
    // outright rather than splitting into two unusable slivers.
    //
    // Measured: a 700x450 window leaves 199px for this pane once the top bar,
    // mode tabs, breadcrumb, ribbon and sub-breadcrumb are drawn. An earlier
    // 220px cutoff therefore hid the console at the app's own minimum size —
    // 199px still fits 112px of viewport and a 77px drawer.
    if available < 150.0 {
        return (available, 0.0);
    }
    let want_drawer = (available * 0.32).clamp(96.0, 260.0);
    let want_canvas = (available - want_drawer - GAP).max(140.0);
    let total = want_canvas + want_drawer + GAP;
    let squeeze = if total > available {
        available / total
    } else {
        1.0
    };
    (want_canvas * squeeze, want_drawer * squeeze)
}

/// The viewport must dominate and the drawer must stay on screen, at every size
/// the window allows. The failure this prevents — a canvas floor overflowing a
/// short pane and pushing the drawer off-screen — is invisible in a tall window
/// and was shipped for exactly that reason.
#[cfg(test)]
mod split_tests {
    // One implementation, not two: the first version of this test carried its
    // own copy of the arithmetic, and when the view changed the copy did not —
    // the test then "failed" against code that was already correct.
    fn split(available: f32) -> (f32, f32) {
        super::split_pane(available)
    }

    /// Hit-testing decides what a click means. Two nodes 30px apart must each
    /// be reachable, and a click in empty space must select nothing — the
    /// failure mode is a click that silently grabs the wrong object.
    #[test]
    fn nearest_node_picks_the_node_under_the_pointer() {
        let pos = vec![
            egui::pos2(100.0, 100.0),
            egui::pos2(130.0, 100.0),
            egui::pos2(400.0, 400.0),
        ];
        assert_eq!(super::nearest_node(&pos, egui::pos2(102.0, 101.0)), Some(0));
        assert_eq!(super::nearest_node(&pos, egui::pos2(128.0, 100.0)), Some(1));
        // Between the two: the nearer one wins, and the flip is at the
        // midpoint (115), not at the edge of a bounding box.
        assert_eq!(super::nearest_node(&pos, egui::pos2(124.0, 100.0)), Some(1));
        assert_eq!(super::nearest_node(&pos, egui::pos2(113.0, 100.0)), Some(0));
        // Empty space selects nothing rather than the closest node on screen.
        assert_eq!(super::nearest_node(&pos, egui::pos2(250.0, 250.0)), None);
        assert_eq!(super::nearest_node(&[], egui::pos2(0.0, 0.0)), None);
    }

    #[test]
    fn canvas_and_drawer_always_fit_the_pane() {
        // 199 is not arbitrary: it is what a 700x450 window — the size the app
        // itself enforces as its minimum — leaves for this pane after the top
        // bar, mode tabs, breadcrumb, ribbon and sub-breadcrumb.
        for available in [120.0f32, 150.0, 199.0, 260.0, 420.0, 600.0, 900.0, 1400.0] {
            let (canvas, drawer) = split(available);
            // The gap scales with the squeeze, so the invariant is that the two
            // regions fit the pane, not that a fixed 12px survives at 120px.
            assert!(
                canvas + drawer <= available + 0.5,
                "at {available}: canvas {canvas} + drawer {drawer} exceeds the pane"
            );
            assert!(
                drawer == 0.0 || drawer >= 40.0,
                "at {available}: drawer {drawer} is neither hidden nor usable"
            );
            assert!(canvas >= 80.0, "at {available}: canvas {canvas} unusable");
            assert!(
                canvas > drawer,
                "at {available}: viewport must dominate ({canvas} vs {drawer})"
            );
        }
    }
}
