//! Read-only access to the controlled language subset.

use eframe::egui;
use physis_runtime::language::{SourceLanguage, MAX_PROOF_STEPS};
use physis_runtime::Runtime;

#[derive(Clone)]
struct LabState {
    source: String,
    language: SourceLanguage,
    result: Option<String>,
}

impl Default for LabState {
    fn default() -> Self {
        Self {
            source: String::new(),
            language: SourceLanguage::En,
            result: None,
        }
    }
}

/// Inspect or infer without recording observations or invoking a model.
pub fn language(ui: &mut egui::Ui, rt: &Runtime) {
    let id = ui.make_persistent_id("language_lab");
    let mut state = ui
        .ctx()
        .data_mut(|d| d.get_temp::<LabState>(id).unwrap_or_default());
    let old_source = state.source.clone();
    let old_language = state.language;

    ui.heading("Language Lab");
    ui.label("Read-only controlled-grammar experiment; general language is not yet supported here. Nothing is saved or sent to a model.");
    ui.horizontal_wrapped(|ui| {
        ui.label("Input:");
        ui.selectable_value(&mut state.language, SourceLanguage::En, "English");
        ui.selectable_value(&mut state.language, SourceLanguage::It, "Italian");
        ui.selectable_value(&mut state.language, SourceLanguage::Formal, "Formal");
    });
    ui.add(
        egui::TextEdit::multiline(&mut state.source)
            .hint_text("Enter text, or load the example")
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    let mut analyze = false;
    ui.horizontal_wrapped(|ui| {
        if ui.button("Load English example").clicked() {
            state.language = SourceLanguage::En;
            state.source = "Socrates is human. All humans are mortal.".into();
        }
        analyze = ui
            .add_enabled(
                !state.source.trim().is_empty(),
                egui::Button::new("Analyze"),
            )
            .clicked();
    });
    if state.source != old_source || state.language != old_language {
        state.result = None;
    }
    if analyze {
        state.result = Some(match rt.language_inspect(&state.source, state.language) {
            Ok(analysis) if analysis.complete => rt
                .language_infer(&state.source, state.language, MAX_PROOF_STEPS)
                .map(|result| result.render())
                .unwrap_or_else(|e| format!("Inference unavailable: {e}")),
            Ok(analysis) => format!(
                "Unsupported or incomplete input; no inference was performed.\n{}",
                analysis.render()
            ),
            Err(e) => format!("Cannot analyze input: {e}"),
        });
    }
    if let Some(result) = &state.result {
        ui.separator();
        ui.label("Result (conditional on the supplied statements, not verified facts):");
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(egui::RichText::new(result).monospace());
        });
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, state));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &egui::Context, rt: &Runtime, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| language(ui, rt));
            },
        );
        output.textures_delta.clear();
        output
    }

    fn click(ctx: &egui::Context, rt: &Runtime, label: &str) {
        let output = frame(ctx, rt, vec![]);
        let position = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .expect("button rendered");
        for pressed in [true, false] {
            frame(
                ctx,
                rt,
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn user_can_test_supported_and_unsupported_language_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let rt = Runtime::load(root.path()).unwrap();
        let before = std::fs::read(rt.paths.observations()).ok();
        let ctx = egui::Context::default();
        click(&ctx, &rt, "Load English example");
        click(&ctx, &rt, "Analyze");
        let output = frame(&ctx, &rt, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("Mortal(socrates)"))));
        click(&ctx, &rt, "Socrates is human. All humans are mortal.");
        let edited = frame(&ctx, &rt, vec![egui::Event::Text(" ? ".into())]);
        assert!(!edited.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("DERIVED"))), "editing must clear the old result");
        click(&ctx, &rt, "Analyze");
        let unsupported = frame(&ctx, &rt, vec![]);
        assert!(unsupported.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("Unsupported or incomplete input"))));
        assert!(!unsupported.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("DERIVED"))));
        assert_eq!(std::fs::read(rt.paths.observations()).ok(), before);
    }
}
