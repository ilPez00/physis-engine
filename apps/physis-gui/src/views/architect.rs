use crate::app::GuiApp;
use eframe::egui;

/// Architect Q&A view backed by physis-interview: deterministic, corpus-driven,
/// cache-aware. No LLM required for the default path.
pub fn architect(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(ui, "Architect", crate::theme::ACCENT);
    ui.horizontal(|ui| {
        ui.label("question:");
        ui.add(egui::TextEdit::singleline(&mut app.architect_query).desired_width(400.0));
        if crate::theme::small_btn(ui, "ask").clicked()
            || ui.input(|i| i.key_pressed(egui::Key::Enter))
        {
            run_ask(app);
        }
    });
    ui.horizontal(|ui| {
        ui.label("budget:");
        ui.add(egui::DragValue::new(&mut app.architect_budget).range(64..=4096));
    });

    if !app.architect_answer.is_empty() {
        ui.separator();
        let arch_clone = app.architect_arch.clone();
        if let Some(arch) = &arch_clone {
            ui.group(|ui| {
                ui.label(egui::RichText::new("recipe").strong());
                match &arch.recipe {
                    Some(r) => {
                        ui.label(r);
                    }
                    None => {
                        ui.label(crate::theme::muted(
                            "no recipe matched — composed from retrieved primitives",
                        ));
                    }
                }
                if !arch.note.is_empty() {
                    ui.label(crate::theme::muted(&arch.note));
                }
                if !arch.flow.is_empty() {
                    ui.label(egui::RichText::new("flow").strong());
                    for line in &arch.flow {
                        ui.monospace(line);
                    }
                }
                if !arch.steps.is_empty() {
                    ui.label(egui::RichText::new("steps").strong());
                    for (id, why) in &arch.steps {
                        ui.horizontal(|ui| {
                            let idc = id.clone();
                            if ui.button(id).clicked() && !app.jump_to_source(&idc) {
                                app.compile_context_for(&idc);
                            }
                            ui.label(crate::theme::muted(why));
                        });
                    }
                }
                if !arch.properties.is_empty() {
                    ui.label(egui::RichText::new("properties").strong());
                    for p in &arch.properties {
                        ui.label(format!("• {p}"));
                    }
                }
                if !arch.q.failure_modes.is_empty() {
                    ui.label(egui::RichText::new("failure modes").strong());
                    for fm in &arch.q.failure_modes {
                        ui.label(format!("• {fm}"));
                    }
                }
            });
            ui.separator();
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.monospace(&app.architect_answer);
        });
    } else {
        crate::theme::empty_state(ui, "no answer yet", Some(":arch <question>"));
    }
}

fn run_ask(app: &mut GuiApp) {
    use physis_interview::InterviewIndex;
    let corpus = match physis_interview::Corpus::load_for_tree(app.root()) {
        Ok(c) => c,
        Err(e) => {
            app.architect_answer = format!("corpus unavailable: {e}");
            app.architect_arch = None;
            return;
        }
    };
    let index = InterviewIndex::build(&corpus);
    let opts = physis_interview::ComposeOptions {
        budget: app.architect_budget,
        ..Default::default()
    };
    let (arch, text) = physis_interview::answer_arch(&corpus, &index, &app.architect_query, &opts);
    app.architect_answer = text;
    app.architect_arch = Some(arch);
}
