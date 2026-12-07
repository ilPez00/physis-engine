use std::path::Path;

use crate::app::GuiApp;
use eframe::egui;

/// What the proposals panel says when it cannot show proposals.
pub(crate) fn empty_state_message(has_world: bool, count: usize) -> &'static str {
    if !has_world {
        "no world loaded — proposals have no world; open a tree first"
    } else if count == 0 {
        "no proposals"
    } else {
        ""
    }
}

/// Result of a click on the approve control: first click arms, second executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApproveClick {
    Armed,
    Executed,
}

/// Handle the two-click approve arm pattern. Returns `Armed` on the first
/// click (no execution), or `Executed` when the armed proposal is confirmed and
/// executed successfully. On execution failure the arm is cleared and the error
/// is returned.
pub(crate) fn approve_click(
    armed: &mut Option<String>,
    token: &str,
    world: &Path,
) -> Result<ApproveClick, String> {
    if armed.as_deref() == Some(token) {
        *armed = None;
        physis_runtime::flow::approve(token, world, true, Some("gui"))
            .map(|_| ApproveClick::Executed)
            .map_err(|e| e.to_string())
    } else {
        *armed = Some(token.to_string());
        Ok(ApproveClick::Armed)
    }
}

/// Proposals tab: approve→execute→verify surface over `physis act` receipts.
pub fn proposals(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Proposals");
    ui.separator();

    let has_world = app.rt.is_some();
    if !has_world {
        let msg = empty_state_message(false, 0);
        ui.label(crate::theme::muted(msg));
        return;
    }

    let world = app.path.clone();
    let proposals = match physis_runtime::flow::list_proposals(&world) {
        Ok(p) => p,
        Err(e) => {
            ui.colored_label(
                crate::theme::DANGER,
                format!("failed to read proposals: {e}"),
            );
            return;
        }
    };

    let msg = empty_state_message(true, proposals.len());
    if !msg.is_empty() {
        crate::theme::empty_state(ui, msg, Some("run `physis flow propose ...` to create one"));
        return;
    }

    ui.label(crate::theme::muted(&format!(
        "{} proposal(s) · store: {}",
        proposals.len(),
        physis_runtime::flow::proposals_dir(&world).display()
    )));
    ui.separator();

    let mut to_approve: Option<String> = None;
    let mut to_disarm = false;
    let mut to_verify: Option<String> = None;

    egui::ScrollArea::vertical()
        .id_salt("proposals-list")
        .show(ui, |ui| {
            for proposal in &proposals {
                let token = proposal.token.clone();
                let armed = app.flow_approve_arm.as_deref() == Some(token.as_str());
                let age = physis_runtime::flow::format_age(&proposal.timestamp);
                let can_verify = proposal.status == "executed" || proposal.status == "verified";

                egui::Frame::new()
                    .fill(crate::theme::SURFACE)
                    .corner_radius(crate::theme::RADIUS)
                    .inner_margin(egui::Margin::same(crate::theme::SP_8 as i8))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(crate::theme::mono(&token));
                            ui.label(crate::theme::muted(&proposal.op));
                            ui.label(crate::theme::mono(&proposal.target_path));
                            ui.label(crate::theme::muted(&proposal.status));
                            ui.label(crate::theme::muted(&age));
                        });
                        ui.horizontal(|ui| {
                            if proposal.status == "proposed" {
                                if armed {
                                    if ui
                                        .add(
                                            egui::Button::new("click again to confirm")
                                                .fill(crate::theme::WARN),
                                        )
                                        .on_hover_text("confirm approval and execute this proposal")
                                        .clicked()
                                    {
                                        to_approve = Some(token.clone());
                                    }
                                    if crate::theme::small_btn(ui, "cancel").clicked() {
                                        to_disarm = true;
                                    }
                                } else if crate::theme::small_btn(ui, "Approve").clicked() {
                                    app.flow_approve_arm = Some(token.clone());
                                }
                            }
                            if can_verify && crate::theme::small_btn(ui, "Verify").clicked() {
                                to_verify = Some(token.clone());
                            }
                        });
                        if let Some(res) = app.flow_verify.get(&token) {
                            let text = physis_runtime::flow::format_verify(res);
                            let color = if res.verdict == "MATCH" {
                                crate::theme::SUCCESS
                            } else {
                                crate::theme::DANGER
                            };
                            ui.colored_label(color, text);
                        }
                    });
                ui.add_space(crate::theme::SP_4);
            }
        });

    if to_disarm {
        app.flow_approve_arm = None;
    }
    if let Some(token) = to_approve {
        match approve_click(&mut app.flow_approve_arm, &token, &world) {
            Ok(ApproveClick::Executed) => {
                app.status = format!("approved and executed proposal {token}");
            }
            Ok(ApproveClick::Armed) => {}
            Err(e) => {
                app.flow_approve_arm = None;
                app.status = format!("approve failed: {e}");
            }
        }
    }
    if let Some(token) = to_verify {
        match physis_runtime::flow::verify(&token, &world) {
            Ok(res) => {
                app.status = format!(
                    "verify {token}: {}",
                    physis_runtime::flow::format_verify(&res)
                );
                app.flow_verify.insert(token, res);
            }
            Err(e) => {
                app.status = format!("verify failed: {e}");
            }
        }
    }
}
