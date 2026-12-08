//! Two user destinations; existing views remain tools, not primary navigation.

use crate::app::{GuiApp, Tab};
use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Workspace,
    Activity,
}

impl Tab {
    pub(crate) fn area(self) -> Area {
        match self {
            Self::History
            | Self::Diff
            | Self::Tasks
            | Self::Traces
            | Self::Invariants
            | Self::Live => Area::Activity,
            _ => Area::Workspace,
        }
    }
}

/// Ribbon tab. Two task groups are enough to prove the grammar: Inspect acts on
/// the selection, View changes which existing view is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RibbonTab {
    Inspect,
    View,
    /// Evidence work: the object's history, its typed relations, and what it
    /// contributes to the trace record. Kept separate from View because these
    /// change which question is being asked, not which projection is shown.
    Evidence,
}

impl RibbonTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Inspect => "Inspect",
            Self::View => "View",
            Self::Evidence => "Evidence",
        }
    }
}

/// The horizontal workbench ribbon: workspace, task tabs, then the actions of
/// the active tab. Every button here calls an existing action; none is a
/// placeholder, and the group does not reorder when the selection changes.
pub(crate) fn ribbon(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::accent("Development"))
            .on_hover_text("workspace: which operations are offered. One at a time.");
        ui.separator();
        for tab in [RibbonTab::Inspect, RibbonTab::View, RibbonTab::Evidence] {
            if ui
                .selectable_label(app.ribbon_tab == tab, tab.label())
                .clicked()
            {
                app.ribbon_tab = tab;
            }
        }
        ui.separator();
        match app.ribbon_tab {
            RibbonTab::Inspect => {
                if crate::theme::small_btn(ui, "Compile context")
                    .on_hover_text("bounded packet for the selected object")
                    .clicked()
                    && app.compile_selected_context()
                {
                    app.wb_dock_open = true;
                }
                let results = if app.wb_dock_open {
                    "Hide results"
                } else {
                    "Results"
                };
                if crate::theme::small_btn(ui, results).clicked() {
                    app.wb_dock_open = !app.wb_dock_open;
                }
            }
            RibbonTab::View => {
                for (tab, label) in [
                    (crate::app::Tab::Objects, "Objects"),
                    (crate::app::Tab::Relations, "Relations"),
                    (crate::app::Tab::Search, "Search"),
                ] {
                    if crate::theme::small_btn(ui, label).clicked() {
                        app.jump_tab(tab);
                    }
                }
            }
            RibbonTab::Evidence => {
                // These read the selected object. With no selection they are
                // disabled rather than jumping to a view that would show a root
                // the user never picked.
                let has_selection = evidence_enabled(app);
                for (tab, label, hint) in [
                    (
                        crate::app::Tab::History,
                        "History",
                        "observations recorded for this object",
                    ),
                    (
                        crate::app::Tab::Relations,
                        "Relations",
                        "typed edges in and out of this object",
                    ),
                    (
                        crate::app::Tab::Traces,
                        "Traces",
                        "execution traces that name this object",
                    ),
                ] {
                    let btn = crate::theme::small_btn_enabled(ui, label, has_selection);
                    let btn = if has_selection {
                        btn.on_hover_text(hint)
                    } else {
                        btn.on_hover_text("select one object first")
                    };
                    if btn.clicked() {
                        app.jump_tab(tab);
                    }
                }
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .selectable_label(false, "Leave workbench")
                .on_hover_text("close the ribbon and dock; the world and selection stay")
                .clicked()
            {
                app.workbench = false;
                app.wb_dock_open = false;
            }
        });
    });
}

/// True when the Evidence family has a target to work on. The ribbon asks this
/// so a command that needs a selection is shown unavailable rather than
/// jumping to a view that would display an unrelated root.
pub(crate) fn evidence_enabled(app: &GuiApp) -> bool {
    app.workspace.selection.is_some()
}

/// The collapsible results dock: the selection-bound packet sits under the
/// viewport instead of replacing it. Only the packet's own sections are drawn.
pub(crate) fn workbench_dock(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.horizontal(|ui| {
        ui.label(crate::theme::accent("workbench"));
        if let Some(scope) = app.workbench_scope() {
            ui.label(crate::theme::muted(&scope));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if crate::theme::small_btn(ui, "×")
                .on_hover_text("close the results dock (the packet is kept)")
                .clicked()
            {
                app.wb_dock_open = false;
            }
        });
    });
    egui::ScrollArea::vertical()
        .id_salt("workbench_dock_scroll")
        .show(ui, |ui| {
            for line in app.workbench_dock_lines() {
                ui.label(line);
            }
        });
}

pub(crate) fn header(ui: &mut egui::Ui, app: &mut GuiApp) {
    let area = app.tab.area();
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::accent("Physis"));
        let project = app
            .path
            .file_name()
            .unwrap_or(app.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        ui.menu_button(format!("{project} ▾"), |ui| {
            ui.label(app.path.display().to_string());
            if ui.button("Open project…").clicked() {
                app.open_bar = true;
                ui.close();
            }
            for path in app.recent_dirs.clone() {
                if ui.button(&path).clicked() {
                    app.open_project(path.into());
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Observe project").clicked() {
                app.do_observe();
                ui.close();
            }
            if ui.button("Observe local host").clicked() {
                app.do_host_scan();
                ui.close();
            }
        });
        ui.separator();
        if ui
            .selectable_label(area == Area::Workspace, "Workspace")
            .clicked()
        {
            app.activate_area(Area::Workspace);
        }
        if ui
            .selectable_label(area == Area::Activity, "Activity")
            .clicked()
        {
            app.activate_area(Area::Activity);
        }
        ui.separator();
        // Global as-of scrubber (magic track M3): one cut driving every
        // view that reads `view_snap`. Views that must be now-only say so.
        if app.rt.is_some() {
            let max_seq = app
                .rt
                .as_ref()
                .map(|rt| rt.snap.observations.iter().map(|o| o.seq).max().unwrap_or(0))
                .unwrap_or(0);
            if max_seq > 0 {
                let mut at = app.as_of.unwrap_or(max_seq);
                let label = if app.as_of.is_some() {
                    format!("as of seq {at}")
                } else {
                    "now".to_string()
                };
                let resp = ui.add(
                    egui::Slider::new(&mut at, 0..=max_seq)
                        .text(label)
                        .smallest_positive(1.0),
                );
                if resp.changed() {
                    app.as_of = if at >= max_seq { None } else { Some(at) };
                }
                if ui.button("⏵ now").on_hover_text("back to the present").clicked() {
                    app.as_of = None;
                }
                ui.separator();
            }
        }
        if ui
            .button("Search / commands…")
            .on_hover_text(format!("{} · every tool remains searchable", app.keymap.binding(crate::hotkeys::Action::CommandBox, "Ctrl+K")))
            .clicked()
        {
            app.open_palette();
        }
        if ui
            .selectable_label(app.sidebar_visible, "Library")
            .clicked()
        {
            app.sidebar_visible = !app.sidebar_visible;
            app.focus_mode = false;
        }
        if ui.selectable_label(app.inspector_open, "Details").clicked() {
            app.inspector_open = !app.inspector_open;
            app.inspector_entity = app.tab != Tab::Paper;
        }
        ui.menu_button("Tools", |ui| {
            for (tab, label) in [
                (Tab::Paper, "Paper"),
                (Tab::World, "Connections"),
                (Tab::Field, "Reference field"),
                (Tab::Notebook, "Notebook"),
                (Tab::Editor, "Code editor"),
                (Tab::FileManager, "Files"),
                (Tab::Terminal, "Terminal"),
                (Tab::Context, "Compile context"),
                (Tab::Architect, "Investigate"),
            ] {
                if ui.button(label).clicked() {
                    app.jump_tab(tab);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Quick view").clicked() {
                app.overlay_open = !app.overlay_open;
                ui.close();
            }
            if ui.add_enabled(!app.eds.is_empty(), egui::Button::new("Code beside page")).on_hover_text("Uses the same open editor buffer; review and save through the existing write path").clicked() {
                app.editor_pinned = true; app.tab = Tab::Paper; app.inspector_open = false; ui.close();
            }
            if ui.button("Assistant context").clicked() {
                app.chat_open = !app.chat_open;
                ui.close();
            }
            if app.term_master.is_some() {
                ui.menu_button("Close terminal session…", |ui| {
                    ui.label("Closes the shell. Finish running commands before closing it.");
                    if ui.button("Close shell").clicked() { app.term_master = None; ui.close(); }
                });
            }
            if ui.button("Settings & diagnostics").clicked() {
                app.jump_tab(Tab::Settings);
                ui.close();
            }
            ui.menu_button("All tools", |ui| {
                for (caption, tabs) in Tab::GROUPS {
                    ui.label(crate::theme::muted(caption));
                    for tab in tabs {
                        if ui.button(tab.name()).clicked() {
                            app.jump_tab(*tab);
                            ui.close();
                        }
                    }
                }
                if ui.button("Help").clicked() {
                    app.jump_tab(Tab::Help);
                    ui.close();
                }
            });
        });
    });
    if app.open_bar {
        ui.horizontal(|ui| {
            ui.label("Project path");
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.observe_path)
                    .desired_width((ui.available_width() - 120.0).max(100.0)),
            );
            if ui.button("Open").clicked()
                || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                let path = app.observe_path.trim().to_string();
                if !path.is_empty() {
                    app.open_project(path.into());
                }
            }
            if ui.button("Cancel").clicked() {
                app.open_bar = false;
            }
        });
    }
    if area == Area::Workspace && app.tab != Tab::Paper {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back to paper").clicked() {
                app.tab = Tab::Paper;
            }
            ui.label(crate::theme::muted(app.tab.name()));
            if matches!(app.tab, Tab::World | Tab::Field) {
                ui.small(
                    if app.tab == Tab::Field && app.field_view.source != "world" {
                        "Reference knowledge · not observed project evidence"
                    } else {
                        "Observed project connections"
                    },
                );
            }
        });
    }
}

pub(crate) fn activity(ui: &mut egui::Ui, app: &mut GuiApp) {
    egui::CollapsingHeader::new("World status & diagnostics").show(ui, |ui| app.pulse_bar(ui));
    ui.horizontal_wrapped(|ui| {
        ui.heading("Activity");
        if app.paper_view.busy() {
            ui.spinner();
            ui.label("Page work running in background");
        }
        if let Some(progress) = app.agent_progress() {
            ui.label(progress);
        }
        ui.menu_button("Reports", |ui| {
            for tab in [
                Tab::Tasks,
                Tab::Diff,
                Tab::Traces,
                Tab::Invariants,
                Tab::Live,
            ] {
                if ui.button(tab.name()).clicked() {
                    app.tab = tab;
                    ui.close();
                }
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("Filter activity");
        ui.text_edit_singleline(&mut app.activity_filter);
    });
    let query = app.activity_filter.trim().to_lowercase();
    let mut reveal = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        for receipt in app.receipts.rows() {
            let text = format!("{} · {}", receipt.action, receipt.detail);
            if !query.is_empty() && !text.to_lowercase().contains(&query) {
                continue;
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.small(format!(
                    "{} ago · this session",
                    receipt.age(std::time::SystemTime::now())
                ));
                ui.strong(&receipt.action);
            });
            ui.label(&receipt.detail);
            if receipt.action == "paper" && ui.button("Reveal page").clicked() {
                reveal = Some(None);
            }
        }
        if let Some(rt) = &app.rt {
            for observation in rt
                .snap
                .observations
                .iter()
                .rev()
                .filter(|o| {
                    query.is_empty()
                        || format!("{} {} {}", o.source.0, o.subject, o.body)
                            .to_lowercase()
                            .contains(&query)
                })
                .take(100)
            {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.small(observation.at.format("%Y-%m-%d %H:%M UTC").to_string());
                    ui.strong(&observation.source.0);
                });
                ui.label(&observation.subject);
                ui.label(observation.body.chars().take(400).collect::<String>());
                if rt.snap.entities.contains_key(&observation.subject)
                    && ui.button("Reveal in workspace").clicked()
                {
                    reveal = Some(Some(observation.subject.clone()));
                }
            }
        }
    });
    if let Some(id) = reveal {
        self::reveal(app, id);
    }
    ui.small("Latest 100 matching world observations. Session actions are shown above; history stays on disk.");
}

pub(crate) fn reveal(app: &mut GuiApp, id: Option<String>) {
    if let Some(id) = id {
        app.select(id.clone());
        app.canvas.focus = Some(id);
        app.tab = Tab::World;
    } else {
        // Clearing the reveal returns to the workspace home view
        // (the graph by default), never a blank document page.
        app.tab = app.workspace_view;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_legacy_view_remains_reachable_in_two_areas() {
        // 35 = the 34 tabs before `dev-gui-viewspec-lens` + the WorldLab lens
        // tab. Deliberately bumped in the same slice that added it, so a tab
        // cannot appear without this count moving.
        assert_eq!(Tab::ALL.len(), 35);
        for tab in Tab::ALL {
            assert!(matches!(tab.area(), Area::Workspace | Area::Activity));
            assert_eq!(Tab::from_name(tab.name()), Some(tab));
        }
        for tab in [Tab::Paper, Tab::World, Tab::Field, Tab::Editor] {
            assert_eq!(tab.area(), Area::Workspace);
        }
        for tab in [Tab::History, Tab::Diff, Tab::Tasks] {
            assert_eq!(tab.area(), Area::Activity);
        }
    }
}
