use crate::app::GuiApp;
use eframe::egui;

/// What the scrubber says when there is nothing to show: the message and the
/// hint to show under it.
///
/// A failed read is not an empty history. `history()` returns `Err` on a
/// corrupt transaction log, and reporting that as "no transactions yet" tells
/// the user their committed actions were recorded when they were not.
fn empty_history_text(
    history: &anyhow::Result<Vec<physis_act::Transaction>>,
) -> Option<(String, Option<&'static str>)> {
    match history {
        Ok(h) if h.is_empty() => Some((
            "no transactions yet".into(),
            Some(":write / :mkdir / :move"),
        )),
        Ok(_) => None,
        Err(e) => Some((format!("history unavailable: {e}"), None)),
    }
}

/// Reversible-action scrubber: timeline of committed transactions with a
/// playhead, per-row undo/redo, and revert-to-here.
pub fn act_scrubber(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(ui, "Action Scrubber", crate::theme::ACCENT);
    let engine = physis_act::ActEngine::new(app.root());
    let history = engine.history();
    if let Some((msg, hint)) = empty_history_text(&history) {
        crate::theme::empty_state(ui, &msg, hint);
        return;
    }
    let history = history.expect("empty_history_text returned None, so this is Ok");

    // Playhead selector.
    ui.horizontal(|ui| {
        ui.label(crate::theme::muted("playhead:"));
        let current = app.act_scrubber_playhead.clone();
        egui::ComboBox::from_id_salt("act_playhead")
            .selected_text(current.as_deref().unwrap_or("(latest)"))
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "(latest)").clicked() {
                    app.act_scrubber_playhead = None;
                }
                for tx in &history {
                    let label = format!("{} · {}", &tx.id[..tx.id.len().min(12)], tx.description);
                    if ui
                        .selectable_label(current.as_deref() == Some(tx.id.as_str()), label)
                        .clicked()
                    {
                        app.act_scrubber_playhead = Some(tx.id.clone());
                    }
                }
            });
        if crate::theme::small_btn(ui, "refresh").clicked() {
            app.reload_tx_history();
        }
    });

    ui.separator();

    // Group by day.
    let groups = physis_act::history_by_day(&history);
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (day, txs) in groups.iter().rev() {
            crate::theme::section_head(ui, day, crate::theme::INK_FAINT);
            for tx in txs {
                let selected = app.act_scrubber_playhead.as_deref() == Some(tx.id.as_str());
                let row = ui.horizontal(|ui| {
                    let status_color = match tx.status {
                        Some(physis_act::ActionStatus::Verified) => crate::theme::SUCCESS,
                        Some(physis_act::ActionStatus::Partial) => crate::theme::WARN,
                        Some(physis_act::ActionStatus::Unverified) => crate::theme::DANGER,
                        None => crate::theme::MUTED,
                    };
                    ui.colored_label(
                        status_color,
                        format!("[{}]", tx.id.chars().take(8).collect::<String>()),
                    );
                    ui.label(&tx.description);
                    if tx.reversible {
                        ui.label(crate::theme::muted("rev"));
                    } else {
                        ui.label(crate::theme::muted("irrev"));
                    }
                    ui.label(crate::theme::muted(&tx.at[11..19]));
                    if tx.undo_of.is_some() {
                        ui.label(crate::theme::muted("(undo)"));
                    }
                });
                if row.response.clicked() {
                    app.act_scrubber_playhead = Some(tx.id.clone());
                }
                let _ = selected;

                ui.horizontal(|ui| {
                    if tx.reversible && tx.undo_of.is_none() {
                        if crate::theme::small_btn(ui, "undo").clicked() {
                            let eng = physis_act::ActEngine::new(app.root());
                            match eng.undo(Some(&tx.id)) {
                                Ok(_) => {
                                    app.reload_tx_history();
                                    app.do_observe();
                                    app.set_status(format!("undone {}", tx.id));
                                }
                                Err(e) => app.set_status(format!("undo failed: {e}")),
                            }
                        }
                        // Preview undo.
                        let eng = physis_act::ActEngine::new(app.root());
                        if let Ok(pv) = eng.undo_preview(Some(&tx.id)) {
                            if !pv.ok() {
                                ui.label(crate::theme::muted(&format!(
                                    "blocked: {}",
                                    pv.blockers.join("; ")
                                )));
                            }
                        }
                    }
                    // Revert-to-here: undo everything newer than this tx.
                    if crate::theme::small_btn(ui, "revert-to-here").clicked() {
                        let eng = physis_act::ActEngine::new(app.root());
                        match eng.revert_to(&tx.id) {
                            Ok(_) => {
                                app.reload_tx_history();
                                app.do_observe();
                                app.set_status(format!("reverted to {}", tx.id));
                            }
                            Err(e) => app.set_status(format!("revert failed: {e}")),
                        }
                    }
                });
                ui.separator();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_history_is_honest_and_a_failed_read_is_not() {
        let (msg, hint) = empty_history_text(&Ok(Vec::new())).expect("empty history has a message");
        assert_eq!(msg, "no transactions yet");
        assert_eq!(hint, Some(":write / :mkdir / :move"));

        let broken = Err(anyhow::anyhow!(
            "invalid action history line 3: trailing comma"
        ));
        let (msg, hint) = empty_history_text(&broken).expect("a failed read has a message");
        assert!(msg.contains("history unavailable"), "got: {msg}");
        assert_eq!(hint, None);
    }
}
