use crate::app::GuiApp;
use crate::app::Tab;
use eframe::egui;

/// Notebook tab: cells over the world (pin/note/goal), state markers, and
/// the deterministic Q7 snapshot. Machinery: `physis_notebook`; nothing here
/// stores content — cells point at canonical ids.
pub fn notebook(ui: &mut egui::Ui, app: &mut GuiApp) {
    // Pinch / ctrl-scroll zoom for notebook content.
    let input = ui.input(|i| i.clone());
    if input.zoom_delta() != 1.0 {
        app.nb_zoom = (app.nb_zoom * input.zoom_delta()).clamp(0.5, 3.0);
        app.save_layout();
    }
    if input.modifiers.ctrl && input.smooth_scroll_delta.y != 0.0 {
        let factor = if input.smooth_scroll_delta.y > 0.0 {
            1.1
        } else {
            1.0 / 1.1
        };
        app.nb_zoom = (app.nb_zoom * factor).clamp(0.5, 3.0);
        app.save_layout();
    }

    // Scale text styles and spacing by the zoom factor.
    let zoom = app.nb_zoom;
    {
        let style = ui.style_mut();
        for font in style.text_styles.values_mut() {
            font.size *= zoom;
        }
        style.spacing.item_spacing *= zoom;
        style.spacing.button_padding *= zoom;
    }

    ui.heading("Notebook");
    ui.separator();

    // S3 selector: every valid notebook under the store, loaded in place.
    ui.horizontal(|ui| {
        ui.label("notebook:");
        let ids = app.nb_list.clone();
        let mut sel = app.nb.id.clone();
        egui::ComboBox::from_id_salt("nb_selector")
            .selected_text(sel.clone())
            .show_ui(ui, |ui| {
                for id in &ids {
                    ui.selectable_value(&mut sel, id.clone(), id);
                }
            });
        if sel != app.nb.id {
            let root = app.root().to_path_buf();
            app.nb = physis_notebook::Notebook::load(&root, &sel);
            app.nb_status = format!("loaded notebook {sel}");
            app.nb_selected = None;
        }
        if ui.button("refresh list").clicked() {
            app.nb_list = physis_notebook::list_notebooks(app.root());
            app.nb_status = format!("{} notebooks under the store", app.nb_list.len());
        }
    });

    // Goal row.
    let goal_exists = app.nb.goal().is_some();
    ui.horizontal(|ui| {
        ui.label("goal:");
        ui.add(
            egui::TextEdit::singleline(&mut app.nb_goal)
                .hint_text("what this notebook is for")
                .desired_width(420.0),
        );
        if ui.button("set").clicked() {
            let text = app.nb_goal.clone();
            app.nb_status = if app.nb.set_goal(&text) {
                "goal set".into()
            } else {
                "goal refused (empty or too long)".into()
            };
        }
        let focus = app.workspace.selection.clone();
        if ui
            .add_enabled(
                goal_exists && focus.is_some(),
                egui::Button::new("point at focus"),
            )
            .clicked()
        {
            if let Some(id) = focus {
                app.nb_status = if app.nb.point_goal(Some(&id)) {
                    format!("goal pointed at {id}")
                } else {
                    "point refused: no goal cell".into()
                };
            }
        }
    });
    if let Some(physis_notebook::Cell::Goal { target, scope, .. }) = app.nb.goal() {
        ui.label(format!(
            "goal target: {} · scope: {}",
            target.as_deref().unwrap_or("(unpointed)"),
            scope.as_deref().unwrap_or("(none)")
        ));
    }
    ui.separator();

    // Three columns, left to right: the cells, the cell you are looking at,
    // and the ask. Every command verb has a button here, so the notebook can
    // be driven without typing.
    let mut remove: Option<usize> = None;
    let mut pick: Option<String> = None;
    let mut move_cell: Option<(usize, usize)> = None;
    let mut rebaseline: Option<String> = None;
    let mut edit_cell: Option<(usize, String)> = None;
    let mut compile_ctx: Option<String> = None;
    let mut ask_agent: Option<String> = None;
    let mut jump_source: Option<String> = None;
    let mut show_callers: Option<String> = None;
    let mut select_cell: Option<usize> = None;

    ui.columns(2, |cols| {
        // ── column 1: the cells ───────────────────────────────────────
        let ui = &mut cols[0];
        crate::theme::section_head_with(
            ui,
            "cells",
            crate::theme::ACCENT,
            Some(&format!("{} of {}", app.nb.cells.len(), physis_notebook::MAX_CELLS)),
        );
        ui.horizontal(|ui| {
            let focus = app.workspace.selection.clone();
            let pin_label = match &focus {
                Some(id) => format!("pin focus ({})", id.split(':').next().unwrap_or("")),
                None => "pin focus".to_string(),
            };
            if ui
                .add_enabled(focus.is_some(), egui::Button::new(pin_label))
                .clicked()
            {
                app.pin_focus();
            }
            if ui.button("save").clicked() {
                let path = app.root().to_path_buf();
                app.nb_status = match app.nb.save(&path) {
                    Ok(()) => format!(
                        "saved {} cells → {}",
                        app.nb.cells.len(),
                        physis_notebook::notebook_path(&path, &app.nb.id).display()
                    ),
                    Err(e) => format!("save failed: {e}"),
                };
            }
            if ui.button("reload").clicked() {
                let path = app.root().to_path_buf();
                let id = app.nb.id.clone();
                app.nb = physis_notebook::Notebook::load(&path, &id);
                app.nb_status = "reloaded from disk".into();
                app.nb_selected = None;
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.nb_note)
                    .hint_text("note text")
                    .desired_width(180.0),
            );
            if ui.button("+ note").clicked() {
                let text = app.nb_note.clone();
                app.nb_status = if app.nb.add_note(&text) {
                    app.nb_note.clear();
                    "note added".into()
                } else {
                    "note refused (empty, too long, or notebook full)".into()
                };
            }
        });
        // S15: a step is a textbox program in the shipped grammar. `run steps`
        // executes them in cell order and stops at the first failure.
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.nb_step_input)
                    .hint_text("step program")
                    .desired_width(150.0),
            );
            if ui
                .button("+ step")
                .on_hover_text("add a runnable step (cell order is run order)")
                .clicked()
            {
                let program = app.nb_step_input.clone();
                app.nb_status = if app.nb.add_step(&program) {
                    app.nb_step_input.clear();
                    "step added".into()
                } else {
                    "step refused (empty, too long, or notebook full)".into()
                };
            }
            if ui
                .button("run steps")
                .on_hover_text("run every step in order; the first FAIL stops the run")
                .clicked()
            {
                app.run_steps();
            }
        });
        if !app.nb_status.is_empty() {
            ui.label(crate::theme::muted(&app.nb_status));
        }
        if let Err(errors) = physis_notebook::validate(&app.nb) {
            for e in errors {
                ui.colored_label(crate::theme::WARN, format!("invalid: {e}"));
            }
        }
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() * 0.55)
            .show(ui, |ui| {
                if app.nb.cells.is_empty() {
                    crate::theme::empty_state(
                        ui,
                        "this notebook is empty",
                        Some("focus an object on the graph, then pin focus"),
                    );
                }
                let last = app.nb.cells.len().saturating_sub(1);
                for (i, cell) in app.nb.cells.iter().enumerate() {
                    let selected = app.nb_selected == Some(i);
                    let (_inner, dropped) = ui.dnd_drop_zone(egui::Frame::default(), |ui| {
                        let row_resp = ui.horizontal(|ui| {
                            // Drag source: grip handle makes the cell draggable.
                            let _drag_resp = ui.dnd_drag_source(egui::Id::unique(i), i, |ui| {
                                ui.label("\u{2261}").on_hover_text("drag to reorder");
                            });
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(3.0, 16.0), egui::Sense::hover());
                            if selected {
                                ui.painter().rect_filled(rect, 0.0, crate::theme::ACCENT);
                            }
                            ui.label(format!("{:>3}.", i + 1));
                        if i > 0 && crate::theme::small_btn(ui, "\u{2191}").clicked() {
                            move_cell = Some((i, i - 1));
                        }
                        if i < last && crate::theme::small_btn(ui, "\u{2193}").clicked() {
                            move_cell = Some((i, i + 1));
                        }
                        match cell {
                            physis_notebook::Cell::Ask { question, .. } => {
                                ui.label(crate::theme::mono(&format!("Q {question}")));
                                ui.label(crate::theme::muted("a transcript entry"));
                            }
                            c @ physis_notebook::Cell::Ref { id, note, .. } => {
                                let state = app
                                    .rt
                                    .as_ref()
                                    .map(|rt| crate::world::ref_state(rt, None, id))
                                    .unwrap_or("UNKNOWN");
                                let color = match state {
                                    "CURRENT" => crate::theme::REF_CURRENT,
                                    "CHANGED" => crate::theme::REF_CHANGED,
                                    "MISSING" => crate::theme::REF_MISSING,
                                    _ => egui::Color32::GRAY,
                                };
                                ui.colored_label(color, format!("[{state}]"));
                                if ui
                                    .selectable_label(
                                        selected,
                                        egui::RichText::new(format!("\u{25c8} {id}"))
                                            .color(crate::theme::INK_SOFT),
                                    )
                                    .clicked()
                                {
                                    select_cell = Some(i);
                                    pick = notebook_click_target(c);
                                }
                                if let Some(n) = note {
                                    ui.label(crate::theme::muted(&format!("\u{2014} {n}")));
                                }
                            }
                            physis_notebook::Cell::Note { text, .. } => {
                                ui.label(crate::theme::muted(&format!("\u{270e} {text}")));
                            }
                            physis_notebook::Cell::Step { program, .. } => {
                                ui.label(crate::theme::muted(&format!("\u{25b6} {program}")));
                            }
                            physis_notebook::Cell::Goal { text, .. } => {
                                ui.label(crate::theme::muted(&format!("\u{25ce} GOAL {text}")));
                            }
                        }
                        if crate::theme::small_btn(ui, "x").clicked() {
                            remove = Some(i);
                        }
                    });
                    row_resp.response.context_menu(|ui| {
                        if ui.button("compile context").clicked() {
                            if let physis_notebook::Cell::Ref { id, .. } = &app.nb.cells[i] {
                                compile_ctx = Some(id.clone());
                            }
                        }
                        if ui.button("ask agent").clicked() {
                            if let physis_notebook::Cell::Ref { id, .. } = &app.nb.cells[i] {
                                ask_agent = Some(id.clone());
                            }
                        }
                        if ui.button("show callers").clicked() {
                            if let physis_notebook::Cell::Ref { id, .. } = &app.nb.cells[i] {
                                show_callers = Some(id.clone());
                            }
                        }
                        if ui.button("jump to source").clicked() {
                            if let physis_notebook::Cell::Ref { id, .. } = &app.nb.cells[i] {
                                jump_source = Some(id.clone());
                            }
                        }
                        if ui.button("move up").clicked() && i > 0 {
                            move_cell = Some((i, i - 1));
                        }
                        if ui.button("move down").clicked() && i < last {
                            move_cell = Some((i, i + 1));
                        }
                        if ui.button("remove").clicked() {
                            remove = Some(i);
                        }
                    });
                });
            // Handle drop: reorder cells.
            if let Some(src) = dropped {
                let src_idx = *src;
                if src_idx != i {
                    move_cell = Some((src_idx, i));
                }
            }
        } // close for loop
    }); // close ScrollArea

        // ── column 2: the selected cell ───────────────────────────────
        let ui = &mut cols[1];
        crate::theme::section_head(ui, "cell", crate::theme::SUCCESS);
        // Clone the cell: the detail column mutates app while it renders.
        let selected_cell = app.nb_selected.and_then(|i| app.nb.cells.get(i)).cloned();
        match selected_cell {
            None => {
                ui.label(crate::theme::muted("select a cell on the left"));
            }
            Some(cell) => {
                match cell {
                    physis_notebook::Cell::Ask {
                        question,
                        cite,
                        answer,
                        model_reply,
                    } => {
                        ui.label(crate::theme::accent("a question this notebook asked"));
                        ui.label(crate::theme::mono(question.as_str()));
                        ui.label(crate::theme::muted(answer.as_str()));
                        super::cite_chips(ui, app, cite.as_slice());
                        if let Some(m) = model_reply {
                            ui.label(crate::theme::muted(&format!("model view: {m}")));
                        }
                    }
                    physis_notebook::Cell::Ref { id, note, observed } => {
                        let state = app
                            .rt
                            .as_ref()
                            .map(|rt| crate::world::ref_state(rt, observed.as_deref(), &id))
                            .unwrap_or("UNKNOWN");
                        let color = match state {
                            "CURRENT" => crate::theme::REF_CURRENT,
                            "CHANGED" => crate::theme::REF_CHANGED,
                            "MISSING" => crate::theme::REF_MISSING,
                            _ => egui::Color32::GRAY,
                        };
                        ui.colored_label(color, format!("[{state}]"));
                        ui.label(crate::theme::mono(&id));
                        if let Some(n) = note {
                            ui.label(format!("\u{2014} {n}"));
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("focus").clicked() {
                                pick = Some(id.clone());
                            }
                            if ui.button("re-baseline").clicked() {
                                rebaseline = Some(id.clone());
                            }
                            if ui.button("compile context").clicked() {
                                compile_ctx = Some(id.clone());
                            }
                            if ui.button("ask agent").clicked() {
                                ask_agent = Some(id.clone());
                            }
                        });
                        // The light insight: one step program against this
                        // object, its receipt kept as the cell's note.
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.nb_insight_program)
                                    .hint_text(format!("e.g. callers {id}"))
                                    .desired_width(240.0),
                            );
                            if crate::theme::small_btn(ui, "run insight")
                                .on_hover_text("run one step program on this source")
                                .clicked()
                            {
                                app.run_insight();
                            }
                        });
                        // Context budget for this cell: how many tokens a
                        // packet for it may carry.
                        let budget = app.budget_for(&id);
                        ui.horizontal(|ui| {
                            ui.label(crate::theme::muted("context budget:"));
                            if ui
                                .button(if budget == 0 {
                                    "off".to_string()
                                } else {
                                    format!("{budget}")
                                })
                                .on_hover_text("cycle: lean \u{2192} full \u{2192} off")
                                .clicked()
                            {
                                app.cycle_budget(&id);
                            }
                        });
                    }
                    physis_notebook::Cell::Note { text, .. } => {
                        if let Some(i) = app.nb_selected {
                            if app.nb_edit_cell == Some(i) {
                                // Inline edit: Enter saves, Esc cancels.
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut app.nb_edit_text)
                                        .hint_text("note text")
                                        .desired_width(240.0),
                                );
                                if response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    edit_cell = Some((i, app.nb_edit_text.clone()));
                                    app.nb_edit_cell = None;
                                }
                                if response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                                {
                                    app.nb_edit_cell = None;
                                }
                                ui.horizontal(|ui| {
                                    if ui.button("save").clicked() {
                                        edit_cell = Some((i, app.nb_edit_text.clone()));
                                        app.nb_edit_cell = None;
                                    }
                                    if ui.button("cancel").clicked() {
                                        app.nb_edit_cell = None;
                                    }
                                });
                            } else {
                                ui.label(&text);
                                if ui.button("edit").clicked() {
                                    app.nb_edit_cell = Some(i);
                                    app.nb_edit_text = text.clone();
                                }
                            }
                        }
                    }
                    physis_notebook::Cell::Step { program, note } => {
                        ui.label(crate::theme::mono(&program));
                        if let Some(n) = note {
                            ui.label(crate::theme::muted(&format!("\u{2014} {n}")));
                        }
                        ui.label(crate::theme::muted(
                            "a step runs through the shipped textbox grammar; every run appends its receipt",
                        ));
                        if ui.button("run all steps").clicked() {
                            app.run_steps();
                        }
                    }
                    physis_notebook::Cell::Goal {
                        text,
                        target,
                        scope,
                    } => {
                        ui.label(crate::theme::accent(&format!("GOAL {text}")));
                        ui.label(crate::theme::muted(&format!(
                            "target: {} · scope: {}",
                            target.as_deref().unwrap_or("(unpointed)"),
                            scope.as_deref().unwrap_or("(none)")
                        )));
                    }
                }
            }
        }

        // ── ask: deterministic snapshot ───────────────────────────────
        let ui = &mut cols[1];
        ui.separator();
        crate::theme::section_head(ui, "ask", crate::theme::WARN);
        ui.separator();
        ui.label("ask (deterministic snapshot — BM25 hits packed to budget)");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.snapshot_query)
                    .hint_text("question or keywords")
                    .desired_width(360.0),
            );
            ui.add(
                egui::DragValue::new(&mut app.snapshot_budget)
                    .range(16..=20000)
                    .speed(10)
                    .prefix("budget "),
            );
            if ui.button("snapshot").clicked() {
                if let Some(rt) = app.rt.as_ref() {
                    app.snapshot_text = Some(crate::world::notebook_snapshot_text(
                        rt,
                        &app.snapshot_query,
                        app.snapshot_budget,
                    ));
                }
            }
        });
        if let Some(text) = &app.snapshot_text {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.monospace(text);
            });
        }

        // ── chat: deterministic first, the language surface second ──────
        ui.add_space(crate::theme::SP_8);
        crate::theme::section_head(ui, "chat", crate::theme::ACCENT);
        ui.add(
            egui::TextEdit::singleline(&mut app.nb_question)
                .hint_text("ask about the pinned sources")
                .desired_width(360.0),
        );
        ui.horizontal(|ui| {
            if crate::theme::small_btn(ui, "answer")
                .on_hover_text("the machine's own answer, with its evidence")
                .clicked()
            {
                app.ask_notebook();
            }
            if crate::theme::small_btn(ui, "ask model")
                .on_hover_text("the model's view — a view, not evidence")
                .clicked()
            {
                app.ask_notebook_model();
            }
            // Which registered adapter answers. Only the installed ones are
            // offered; an absent harness is not offered, so the choice cannot
            // be a lie.
            egui::ComboBox::from_id_salt("nb_adapter")
                .selected_text(if app.nb_adapter.is_empty() {
                    "first available".to_string()
                } else {
                    app.nb_adapter.clone()
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut app.nb_adapter, String::new(), "first available");
                    for (id, _, avail, _) in physis_registry::available_adapters() {
                        if !avail {
                            continue;
                        }
                        ui.selectable_value(&mut app.nb_adapter, id.to_string(), id);
                    }
                });
        });
        if let Some(answer) = &app.nb_answer {
            ui.add_space(crate::theme::SP_4);
            ui.label(crate::theme::accent("the machine says"));
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .show(ui, |ui| {
                    ui.monospace(answer);
                });
        }
        if app.nb_llm.is_some() {
            ui.label(crate::theme::muted("the language surface is answering…"));
        } else if !app.nb_llm_label.is_empty() {
            ui.label(crate::theme::muted(&format!(
                "model view from {} — not evidence",
                app.nb_llm_label
            )));
        }
        // The transcript: every question this notebook has asked.
        let asks: Vec<(String, Vec<String>, String, Option<String>)> = app
            .nb
            .asks()
            .iter()
            .filter_map(|c| match c {
                physis_notebook::Cell::Ask {
                    question,
                    cite,
                    answer,
                    model_reply,
                } => Some((
                    question.clone(),
                    cite.clone(),
                    answer.clone(),
                    model_reply.clone(),
                )),
                _ => None,
            })
            .collect();
        if asks.is_empty() {
            crate::theme::empty_state(ui, "no questions asked yet", Some("pin a source, then ask"));
        }
        for (question, cite, answer, model_reply) in asks {
            ui.add_space(crate::theme::SP_8);
            ui.label(crate::theme::mono(&format!("Q {question}")));
            ui.label(crate::theme::muted(&answer));
            super::cite_chips(ui, app, &cite);
            if let Some(m) = model_reply {
                ui.label(crate::theme::muted(&format!("model view: {m}")));
            }
        }
    });

    if let Some(i) = select_cell {
        app.nb_selected = Some(i);
    }
    if let Some(i) = remove {
        app.nb.remove(i);
        app.nb_status = format!("removed cell {}", i + 1);
        if app.nb_edit_cell == Some(i) {
            app.nb_edit_cell = None;
        } else if let Some(ec) = app.nb_edit_cell {
            if ec > i {
                app.nb_edit_cell = Some(ec - 1);
            }
        }
        if app.nb_selected == Some(i) {
            app.nb_selected = None;
        }
    }
    if let Some((from, to)) = move_cell {
        app.nb.move_cell(from, to);
        if app.nb_edit_cell == Some(from) {
            app.nb_edit_cell = Some(to);
        } else if let Some(ec) = app.nb_edit_cell {
            if ec > from && ec <= to {
                app.nb_edit_cell = Some(ec - 1);
            } else if ec < from && ec >= to {
                app.nb_edit_cell = Some(ec + 1);
            }
        }
        if let Some(sel) = app.nb_selected {
            if sel == from {
                app.nb_selected = Some(to);
            } else if sel > from && sel <= to {
                app.nb_selected = Some(sel - 1);
            } else if sel < from && sel >= to {
                app.nb_selected = Some(sel + 1);
            }
        }
    }
    if let Some((i, new_text)) = edit_cell {
        if let Some(physis_notebook::Cell::Note { text, .. }) = app.nb.cells.get_mut(i) {
            *text = new_text;
        }
    }
    if let Some(id) = rebaseline {
        if let Some(rt) = app.rt.as_ref() {
            let baseline = crate::world::ref_fingerprint(rt, &id);
            app.nb.set_baseline(&id, baseline);
        }
    }
    if let Some(id) = pick {
        // A Ref row click focuses the object and re-roots the graph at it;
        // the Relations tab keeps the old navigation habit.
        app.dive_to(id);
        app.tab = Tab::Relations;
    }
    if let Some(id) = compile_ctx {
        app.ctx_query = id;
        app.jump_tab(Tab::Context);
        app.do_compile();
    }
    if let Some(id) = show_callers {
        app.select(id);
        app.tab = Tab::Relations;
    }
    if let Some(id) = jump_source {
        app.jump_to_source(&id);
    }
    if let Some(id) = ask_agent {
        // Prefill and stop: the first Enter previews, the second launches —
        // the same two-step gesture the command box has everywhere.
        let goal = app
            .nb
            .goal()
            .and_then(|c| match c {
                physis_notebook::Cell::Goal { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_else(|| format!("notebook {}", app.nb.id));
        let cells: Vec<String> = app
            .nb
            .cells
            .iter()
            .filter_map(|c| c.object_id().map(str::to_string))
            .collect();
        app.prefill_command(format!(
            "/agent {goal} \u{00b7} pins: {} \u{00b7} start from {id}",
            cells.join(" ")
        ));
        app.nb_status =
            "agent prefill staged \u{2014} Enter to preview, Enter again to launch".into();
    }
}

/// S3 pure part: the dive target of a notebook cell row click. Ref rows
/// navigate to their object; note and goal rows do not navigate.
pub(crate) fn notebook_click_target(cell: &physis_notebook::Cell) -> Option<String> {
    match cell {
        physis_notebook::Cell::Ref { id, .. } => Some(id.clone()),
        physis_notebook::Cell::Ask { .. } => None,
        physis_notebook::Cell::Note { .. }
        | physis_notebook::Cell::Goal { .. }
        | physis_notebook::Cell::Step { .. } => None,
    }
}
