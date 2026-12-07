use crate::app::GuiApp;
use eframe::egui;

/// Diff & Action tab: staged action pre-flight previews and reversible mutations,
/// plus structural git diff between two revisions. Click an entry to focus it.
pub fn diff(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Diff & Action Center");
    ui.separator();

    // 1. Action Staging Dock (physis-act integration)
    render_action_staging_dock(ui, app);
    ui.separator();

    // 1b. Action scrubber (undo timeline + revert-to-here).
    crate::views::act_scrubber(ui, app);
    ui.separator();

    // 2. World diff (magic track M2): what changed between an as-of seq and now.
    render_world_diff(ui, app);
    ui.separator();

    // 3. Git Revision Diff
    render_git_diff(ui, app);
}

fn render_action_staging_dock(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(
        ui,
        "Staged Actions & Pre-Flight Verification",
        crate::theme::ACCENT,
    );

    if app.act_staged_previews.is_empty() {
        ui.label(crate::theme::muted("No pending actions staged in queue. Mutations from agents or editor appear here for verification before execution."));
        return;
    }

    let mut all_ok = true;
    let mut any_destructive = false;

    egui::Frame::new()
        .fill(crate::theme::SURFACE)
        .corner_radius(crate::theme::RADIUS)
        .inner_margin(egui::Margin::same(crate::theme::SP_8 as i8))
        .show(ui, |ui| {
            let mut to_remove: Option<usize> = None;
            for (idx, preview) in app.act_staged_previews.clone().iter().enumerate() {
                ui.horizontal(|ui| {
                    let (badge_color, badge_text) = match &preview.op {
                        physis_act::Op::WriteFile { .. } => (crate::theme::ACCENT, "WRITE"),
                        physis_act::Op::Mkdir { .. } => (crate::theme::SUCCESS, "MKDIR"),
                        physis_act::Op::Move { .. } => (crate::theme::WARN, "MOVE"),
                        physis_act::Op::Copy { .. } => (crate::theme::WARN, "COPY"),
                        physis_act::Op::Delete { .. } => (crate::theme::DANGER, "DELETE"),
                        physis_act::Op::AppendLog { .. } => (crate::theme::ACCENT, "APPEND"),
                    };
                    ui.colored_label(badge_color, format!("[{badge_text}]"));
                    ui.label(crate::theme::mono(preview.op.target()));

                    if preview.destructive {
                        any_destructive = true;
                        ui.colored_label(crate::theme::DANGER, "DESTRUCTIVE");
                    }

                    if !preview.ok() {
                        all_ok = false;
                        ui.colored_label(crate::theme::DANGER, "BLOCKED");
                    }
                    if crate::theme::small_btn(ui, "remove").clicked() {
                        to_remove = Some(idx);
                    }
                });
                if !preview.blockers.is_empty() {
                    for b in &preview.blockers {
                        ui.label(
                            egui::RichText::new(format!("  ↳ blocker: {b}"))
                                .color(crate::theme::DANGER)
                                .size(crate::theme::TEXT_SMALL),
                        );
                    }
                }
            }
            if let Some(idx) = to_remove {
                app.remove_staged_op(idx);
            }

            ui.separator();

            ui.horizontal(|ui| {
                if any_destructive {
                    ui.checkbox(&mut app.act_authorized, "Authorize destructive ops");
                }

                let can_exec = all_ok && (!any_destructive || app.act_authorized);
                let btn = egui::Button::new(
                    egui::RichText::new(format!(
                        "Execute {} staged op(s)",
                        app.act_staged_previews.len()
                    ))
                    .strong(),
                );

                if ui.add_enabled(can_exec, btn).clicked() {
                    match app.execute_staged_ops() {
                        Ok(receipts) => {
                            app.set_status(format!("executed {} op(s)", receipts.len()));
                        }
                        Err(e) => {
                            app.act_status = format!("execution failed: {e}");
                        }
                    }
                }

                if crate::theme::small_btn(ui, "Clear Queue").clicked() {
                    app.clear_staged_ops();
                }
            });

            if !app.act_status.is_empty() {
                ui.label(&app.act_status);
            }
        });
}

fn render_git_diff(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(ui, "Structural Git Diff", crate::theme::MUTED);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.diff_from)
                .hint_text("from (e.g. HEAD~1)")
                .desired_width(200.0),
        );
        ui.label("..");
        ui.add(
            egui::TextEdit::singleline(&mut app.diff_to)
                .hint_text("to (e.g. HEAD)")
                .desired_width(200.0),
        );
        if ui.button("diff").clicked() {
            let from = app.diff_from.trim().to_string();
            let to = app.diff_to.trim().to_string();
            if let Some(rt) = app.rt.as_ref() {
                match rt.diff(&from, &to) {
                    Ok(report) => {
                        app.diff = Some(report);
                        app.diff_status = "diff done".into();
                    }
                    Err(e) => {
                        app.diff = None;
                        app.diff_status = format!("diff failed: {e}");
                    }
                }
            }
        }
    });
    if !app.diff_status.is_empty() {
        ui.label(&app.diff_status);
    }
    let mut pick: Option<String> = None;
    {
        let Some(report) = app.diff.as_ref() else {
            ui.label(crate::theme::muted(
                "no diff yet — set a range above and press diff",
            ));
            return;
        };
        ui.label(format!(
            "{} files  {} → {}",
            report.files.len(),
            report.from,
            report.to
        ));
        ui.label(&report.stat);
        ui.separator();
        ui.label(format!("added symbols ({})", report.added.len()));
        for a in &report.added {
            let id = format!("symbol:{}", a.replace('#', "::"));
            if ui.selectable_label(false, a.as_str()).clicked() {
                pick = Some(id.clone());
            }
        }
        ui.separator();
        ui.label(format!("removed symbols ({})", report.removed.len()));
        for r in &report.removed {
            let id = format!("symbol:{}", r.replace('#', "::"));
            if ui.selectable_label(false, r.as_str()).clicked() {
                pick = Some(id.clone());
            }
        }
        ui.separator();
        ui.label(format!("affected ({})", report.affected.len()));
        for a in &report.affected {
            ui.label(a);
        }
    }
    if let Some(id) = pick {
        app.set_focus(id);
    }
}

/// World diff (magic track M2): the identity-based difference between the
/// world as of a chosen observation sequence and the current snapshot,
/// via the shared `physis_query::diff` so the GUI cannot drift from the CLI.
fn render_world_diff(ui: &mut eframe::egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(ui, "What Changed", crate::theme::ACCENT);
    let Some(rt) = app.rt.as_ref() else {
        ui.label(crate::theme::muted("no world loaded — open a tree first"));
        return;
    };
    let report = {
        let snap = app.view_snap();
        physis_query::diff::changed_between(&snap, &rt.snap)
    };
    if report.is_empty() {
        ui.label(crate::theme::muted("no change: the two states agree"));
        return;
    }
    egui::Grid::new("world-diff")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            if !report.entities_added.is_empty() {
                ui.label(crate::theme::muted("added"));
                ui.label(report.entities_added.join(", "));
                ui.end_row();
            }
            if !report.entities_removed.is_empty() {
                ui.label(crate::theme::muted("removed"));
                ui.label(report.entities_removed.join(", "));
                ui.end_row();
            }
            if !report.entities_changed.is_empty() {
                ui.label(crate::theme::muted("changed"));
                ui.label(report.entities_changed.join(", "));
                ui.end_row();
            }
            for e in report.edges_added.iter().take(20) {
                ui.label(crate::theme::muted("edge+"));
                ui.label(format!("{} --{}--> {}", e.source, e.predicate, e.target));
                ui.end_row();
            }
            for e in report.edges_removed.iter().take(20) {
                ui.label(crate::theme::muted("edge-"));
                ui.label(format!("{} --{}--> {}", e.source, e.predicate, e.target));
                ui.end_row();
            }
        });
    let hidden_e =
        report.edges_added.len().saturating_sub(20) + report.edges_removed.len().saturating_sub(20);
    if hidden_e > 0 {
        ui.label(crate::theme::muted(&format!(
            "… +{hidden_e} more edge changes"
        )));
    }
    if let Some(from) = report.observations_new_from {
        ui.label(crate::theme::muted(&format!(
            "observations: {} new, from seq {}",
            report.observations_new_count, from
        )));
    }
}
