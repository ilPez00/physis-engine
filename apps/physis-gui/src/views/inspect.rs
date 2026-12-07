//! Object-local inspection; only transient UI caches live here.
use eframe::egui;
use physis_runtime::inspection::{AttentionReport, ObjectInspection};

use crate::app::GuiApp;

#[derive(Default)]
pub(crate) struct InspectorState {
    pub open: bool,
    key: Option<(String, Option<String>, usize)>,
    report: Option<Result<ObjectInspection, String>>,
    pending: Option<std::sync::mpsc::Receiver<Result<ObjectInspection, String>>>,
    attention: Option<AttentionReport>,
    reviewer: String,
    category: String,
    evidence: String,
    correction_pending: Option<std::sync::mpsc::Receiver<Result<u64, String>>>,
    correction_status: String,
}

pub(crate) fn inspect(ui: &mut egui::Ui, app: &mut GuiApp) {
    let Some(id) = app.focus.as_ref() else {
        ui.label("Select an object to inspect its recorded history.");
        return;
    };
    let Some(rt) = app.rt.as_ref() else {
        return;
    };
    let key = (
        id.clone(),
        rt.snap.revision.clone(),
        rt.snap.observations.len(),
    );
    let refresh = ui.button("Refresh recorded history").clicked();
    if (refresh || app.inspector.key.as_ref() != Some(&key)) && app.inspector.pending.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        let root = app.path.clone();
        let selected = id.clone();
        let wake = ui.ctx().clone();
        std::thread::spawn(move || {
            let result = physis_runtime::Runtime::load(&root)
                .and_then(|rt| rt.inspect_object(&selected, 30))
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            wake.request_repaint();
        });
        // At most one read worker. Obsolete results are discarded below.
        app.inspector.pending = Some(rx);
        app.inspector.report = None;
        app.inspector.key = Some(key.clone());
    }
    if let Some(rx) = &app.inspector.pending {
        match rx.try_recv() {
            Ok(report) => {
                if app.inspector.key.as_ref() == Some(&key) {
                    app.inspector.report = Some(report);
                }
                app.inspector.pending = None;
                ui.ctx().request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                app.inspector.report = Some(Err("Inspector worker disconnected".into()));
                app.inspector.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.label("Loading recorded evidence…");
            }
        }
    }
    let next = match app.inspector.report.as_ref() {
        Some(Ok(report)) => render_report(ui, report),
        Some(Err(error)) => {
            ui.colored_label(crate::theme::DANGER, error);
            None
        }
        None => None,
    };
    if let Some(id) = next {
        app.set_focus(id);
    }
    correction_controls(ui, app);
}

fn correction_controls(ui: &mut egui::Ui, app: &mut GuiApp) {
    use physis_kernel::epistemic::{CorrectionAction, UserEvidence};
    use physis_runtime::corrections::CorrectionRequest;
    if let Some(rx) = &app.inspector.correction_pending {
        match rx.try_recv() {
            Ok(Ok(seq)) => {
                app.inspector.correction_status =
                    format!("Assertion #{seq} recorded; classifier unchanged.");
                app.inspector.key = None;
                app.inspector.correction_pending = None;
            }
            Ok(Err(e)) => {
                app.inspector.correction_status = format!("Correction refused: {e}");
                app.inspector.correction_pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                app.inspector.correction_status =
                    "Correction worker disconnected; inspect history before retrying.".into();
                app.inspector.correction_pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    let Some(id) = app.focus.clone() else {
        return;
    };
    let rows = match &app.inspector.report {
        Some(Ok(report)) if report.id == id => report.corrections.clone(),
        _ => Vec::new(),
    };
    let mut pending: Option<CorrectionRequest> = None;
    ui.collapsing("Human correction assertions", |ui| {
        ui.label(
            "Self-declared reviewer; assertions do not update the classifier or certify truth.",
        );
        ui.horizontal(|ui| {
            ui.label("Reviewer (human:name)");
            ui.text_edit_singleline(&mut app.inspector.reviewer);
        });
        ui.horizontal(|ui| {
            ui.label("Proposed category");
            ui.text_edit_singleline(&mut app.inspector.category);
        });
        ui.horizontal(|ui| {
            ui.label("Evidence note");
            ui.text_edit_singleline(&mut app.inspector.evidence);
        });
        let evidence = if app.inspector.evidence.trim().is_empty() {
            vec![]
        } else {
            vec![UserEvidence {
                source: "human assertion".into(),
                claim: app.inspector.evidence.trim().into(),
                confidence: 0.5,
                contradicts: false,
            }]
        };
        ui.horizontal_wrapped(|ui| {
            for (label, action) in [
                ("Confirm", CorrectionAction::Confirm),
                ("Reject", CorrectionAction::Reject),
                ("Uncertain", CorrectionAction::Uncertain),
                (
                    "Propose category",
                    CorrectionAction::ProposeCorrectedCategory,
                ),
            ] {
                if ui
                    .add_enabled(
                        app.inspector.correction_pending.is_none(),
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    pending = Some(CorrectionRequest {
                        target: id.clone(),
                        action,
                        corrected_category: (action == CorrectionAction::ProposeCorrectedCategory)
                            .then(|| app.inspector.category.trim().to_owned()),
                        reviewer: app.inspector.reviewer.trim().into(),
                        user_evidence: evidence.clone(),
                        supersedes: None,
                    });
                }
            }
        });
        for row in &rows {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "#{} · {} · {} · not applied",
                    row.seq,
                    row.request.action.label(),
                    row.request.reviewer
                ));
                if row.request.action != CorrectionAction::Rollback
                    && ui
                        .add_enabled(
                            app.inspector.correction_pending.is_none(),
                            egui::Button::new(format!("Withdraw #{}", row.seq)),
                        )
                        .clicked()
                {
                    pending = Some(CorrectionRequest {
                        target: id.clone(),
                        action: CorrectionAction::Rollback,
                        corrected_category: None,
                        reviewer: app.inspector.reviewer.trim().into(),
                        user_evidence: vec![],
                        supersedes: Some(row.seq),
                    });
                }
            });
        }
        if !app.inspector.correction_status.is_empty() {
            ui.label(&app.inspector.correction_status);
        }
    });
    if let Some(request) = pending {
        let (tx, rx) = std::sync::mpsc::channel();
        let root = app.path.clone();
        let wake = ui.ctx().clone();
        std::thread::spawn(move || {
            let result = physis_runtime::Runtime::load(&root)
                .and_then(|rt| rt.record_correction(&request))
                .map(|c| c.seq)
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            wake.request_repaint();
        });
        app.inspector.correction_pending = Some(rx);
        app.inspector.correction_status = "Recording assertion…".into();
    }
}

fn render_report(ui: &mut egui::Ui, report: &ObjectInspection) -> Option<String> {
    let mut next = None;
    ui.label(format!(
        "{} · revision {}",
        report.id,
        report.revision.as_deref().unwrap_or("unknown")
    ));
    if !report.exists {
        ui.label("Object absent from current snapshot. Recorded history may still exist.");
    }
    if report.event_log_truncated || report.snapshot_stale {
        ui.colored_label(
            crate::theme::DANGER,
            "INCOMPLETE / STALE history. Refresh the world before acting.",
        );
    }
    if report.recorded_justifications.is_empty() {
        ui.label("Why: UNKNOWN — no explicit justification recorded.");
    }
    for reason in &report.recorded_justifications {
        ui.label(format!("Recorded justification: {reason}"));
    }
    ui.collapsing(
        format!("Causal timeline · {} recorded events", report.events.len()),
        |ui| {
            for event in &report.events {
                ui.collapsing(
                    format!("{} · event #{} · {}", event.at, event.seq, event.actor),
                    |ui| {
                        ui.label(
                            event
                                .recorded_justification
                                .as_deref()
                                .unwrap_or("Justification unknown"),
                        );
                        ui.label(format!("Evidence observations: {:?}", event.evidence));
                        for id in &event.affected_objects {
                            if ui.button(id).clicked() {
                                next = Some(id.clone());
                            }
                        }
                    },
                );
            }
        },
    );
    ui.collapsing(format!("Producing actions / receipts · {}", report.actions.len()), |ui| {
        for action in &report.actions {
            ui.collapsing(format!("{} · receipt {}", action.at, action.id), |ui| {
                ui.label(&action.description);
                ui.label(if action.verified { "VERIFIED: Act recorded successful post-action checks (not a timeless guarantee)." } else { "UNVERIFIED: Act did not verify this action." });
                ui.monospace(&action.observed);
                for id in &action.affected_objects { if ui.button(id).clicked() { next = Some(id.clone()); } }
            });
        }
        if report.actions.is_empty() { ui.label("No producing action receipt recorded for this object."); }
    });
    ui.collapsing(
        format!("Evidence · {} observations", report.observations.len()),
        |ui| {
            for observation in &report.observations {
                ui.collapsing(
                    format!(
                        "#{} · {} · {}",
                        observation.seq, observation.at, observation.source
                    ),
                    |ui| {
                        ui.label(&observation.subject);
                        ui.monospace(&observation.body);
                        if observation.body_truncated {
                            ui.label("Excerpt truncated.");
                        }
                    },
                );
            }
        },
    );
    ui.label("Relationships below are recorded graph edges, not independently verified claims.");
    if report.truncated {
        ui.label("Bounded report: additional records omitted.");
    }
    next
}

pub(crate) fn attention(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.collapsing("World Attention · read-only discovery", |ui| {
        if ui.button("Scan recorded failures (1000 observations / 100 ms)").clicked() {
            if let Some(rt) = &app.rt { app.inspector.attention = Some(rt.attention(Default::default())); }
        }
        if let Some(report) = &app.inspector.attention {
            ui.label(format!("{} observations scanned · {} proposals · revision {}", report.observations_scanned, report.proposals.len(), report.revision.as_deref().unwrap_or("unknown")));
            if app.rt.as_ref().is_some_and(|rt| rt.snap.revision != report.revision) { ui.label("STALE: rescan after world revision changed."); }
            for proposal in &report.proposals {
                ui.collapsing(&proposal.id, |ui| {
                    ui.label(&proposal.hypothesis);
                    ui.label(format!("Evidence: {}", proposal.triggering_evidence.join(", ")));
                    ui.label(&proposal.suggested_action);
                    for criterion in &proposal.verification_criteria { ui.label(criterion); }
                    ui.label("Not approved or executed. Use existing runtime preview/approval before acting.");
                });
            }
            if report.proposals.is_empty() { ui.label("No failed exec receipt found within this scan budget. Not a clean-world verdict."); }
            if report.truncated { ui.label("Scan budget reached; older evidence not examined."); }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_renders_real_runtime_report_headlessly() {
        let root = tempfile::tempdir().unwrap();
        let rt = physis_runtime::Runtime::load(root.path()).unwrap();
        let report = rt.inspect_object("file:unknown", 10).unwrap();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(render_report(ui, &report).is_none());
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
    }
}
