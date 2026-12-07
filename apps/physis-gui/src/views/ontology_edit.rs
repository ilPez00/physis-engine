//! Local draft editor; only Runtime/Act can promote or undo a schema.
use eframe::egui;
use physis_runtime::ontology_edit::{Ontology, StudioSession};

use crate::app::GuiApp;

#[derive(Default)]
pub(crate) struct OntologyDraftState {
    text: String,
    baseline: Option<Ontology>,
    status: String,
    action_id: Option<String>,
    pending: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    rollback_pending: bool,
    armed_content: Option<String>,
}

fn validate_draft(text: &str, baseline: &Ontology) -> Result<(Ontology, Vec<String>), String> {
    if text.len() > 1024 * 1024 {
        return Err("Draft exceeds 1 MiB".into());
    }
    let draft: Ontology = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut session = StudioSession {
        ontology: draft,
        previous: Some(baseline.clone()),
        is_draft: true,
        validation_errors: vec![],
        validation_warnings: vec![],
        includes_legacy_grid: false,
        comparison_lines: vec![],
    };
    session.validate();
    if !session.validation_errors.is_empty() {
        return Err(session.validation_errors.join("; "));
    }
    let diff = session.compare_live_draft();
    Ok((session.ontology, diff))
}

pub(crate) fn ontology_draft(ui: &mut egui::Ui, app: &mut GuiApp, live: &Ontology) {
    if let Some(rx) = &app.ontology_draft.pending {
        match rx.try_recv() {
            Ok(Ok(id)) => {
                app.ontology_draft.status =
                    format!("Verified Act transaction {id}. Reload the draft to see live schema.");
                app.ontology_draft.action_id = if app.ontology_draft.rollback_pending {
                    None
                } else {
                    Some(id)
                };
                app.ontology_draft.rollback_pending = false;
                app.ontology_draft.pending = None;
            }
            Ok(Err(err)) => {
                app.ontology_draft.status = format!("Operation failed: {err}");
                app.ontology_draft.rollback_pending = false;
                app.ontology_draft.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                app.ontology_draft.status =
                    "Operation status unknown; inspect Act history before retrying.".into();
                app.ontology_draft.rollback_pending = false;
                app.ontology_draft.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    ui.collapsing("Ontology draft · schema definitions", |ui| {
        ui.label(
            "Drafts stay in this window until promoted. Classification rules are not modified.",
        );
        if ui.button("Start draft from live schema").clicked() {
            app.ontology_draft.text = serde_json::to_string_pretty(live).unwrap_or_default();
            app.ontology_draft.baseline = Some(live.clone().finalize());
            app.ontology_draft.armed_content = None;
            app.ontology_draft.status.clear();
        }
        let Some(baseline) = app.ontology_draft.baseline.clone() else {
            return;
        };
        ui.label(format!("Draft base hash: {}", baseline.hash));
        if live.clone().finalize().hash != baseline.hash {
            ui.colored_label(
                crate::theme::DANGER,
                "Live schema changed; promotion will be refused. Start a new draft.",
            );
        }
        let changed = ui
            .add(
                egui::TextEdit::multiline(&mut app.ontology_draft.text)
                    .desired_rows(10)
                    .code_editor(),
            )
            .changed();
        if changed {
            app.ontology_draft.armed_content = None;
        }
        match validate_draft(&app.ontology_draft.text, &baseline) {
            Err(error) => {
                ui.colored_label(crate::theme::DANGER, error);
            }
            Ok((draft, diff)) => {
                ui.label("Validated definition diff (not a classification replay):");
                for line in diff {
                    ui.label(line);
                }
                let armed = app.ontology_draft.armed_content.as_deref()
                    == Some(app.ontology_draft.text.as_str());
                if ui
                    .add_enabled(
                        app.ontology_draft.pending.is_none(),
                        egui::Button::new(if armed {
                            "Confirm promotion"
                        } else {
                            "Preview promotion"
                        }),
                    )
                    .clicked()
                {
                    if !armed {
                        app.ontology_draft.armed_content = Some(app.ontology_draft.text.clone());
                    } else {
                        app.ontology_draft.armed_content = None;
                        let root = app.path.clone();
                        let expected = baseline.hash.clone();
                        let wake = ui.ctx().clone();
                        let (tx, rx) = std::sync::mpsc::channel();
                        std::thread::spawn(move || {
                            let result = physis_runtime::Runtime::load(&root)
                                .and_then(|rt| rt.promote_ontology(&draft, &expected))
                                .map(|r| r.action_id)
                                .map_err(|e| e.to_string());
                            let _ = tx.send(result);
                            wake.request_repaint();
                        });
                        app.ontology_draft.pending = Some(rx);
                        app.ontology_draft.status = "Promoting…".into();
                    }
                }
            }
        }
        if let Some(id) = app.ontology_draft.action_id.clone() {
            if ui
                .add_enabled(
                    app.ontology_draft.pending.is_none(),
                    egui::Button::new("Roll back last promotion"),
                )
                .clicked()
            {
                let root = app.path.clone();
                let wake = ui.ctx().clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let result = physis_runtime::Runtime::load(&root)
                        .and_then(|rt| rt.rollback_ontology(&id))
                        .map(|r| r.id)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(result);
                    wake.request_repaint();
                });
                app.ontology_draft.pending = Some(rx);
                app.ontology_draft.rollback_pending = true;
                app.ontology_draft.status = "Rolling back…".into();
            }
        }
        if !app.ontology_draft.status.is_empty() {
            ui.label(&app.ontology_draft.status);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_validates_definition_changes_without_publishing() {
        let live = Ontology::new("world")
            .entity("a", "A", ["id"], "entity")
            .finalize();
        let draft = live.clone().relation("bad", "Bad", "a", "missing", "n");
        assert!(validate_draft(&serde_json::to_string(&draft).unwrap(), &live).is_err());
        let draft = live.clone().entity("b", "B", ["id"], "entity");
        let (_, diff) = validate_draft(&serde_json::to_string(&draft).unwrap(), &live).unwrap();
        assert!(diff.iter().any(|line| line == "+ entity: b"));
    }
}
