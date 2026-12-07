use crate::app::GuiApp;
use eframe::egui;

/// Fleet cockpit: configured aion nodes, probe status, add/remove.
pub fn fleet(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(ui, "Fleet Cockpit", crate::theme::ACCENT);
    let nodes = app.fleet.clone();
    if nodes.is_empty() {
        crate::theme::empty_state(ui, "no nodes configured", Some(".physis/aion-nodes.json"));
    } else {
        for node in &nodes {
            let status = app.fleet_status.get(&node.id).cloned();
            let dot = match &status {
                Some(s) if s.is_live() => "●",
                Some(_) => "○",
                None => "·",
            };
            let node_id = node.id.clone();
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{dot} {}  {}",
                    node.id,
                    physis_fleet::addr_of(node)
                ));
                if let Some(s) = &status {
                    ui.label(crate::theme::muted(&s.state));
                    if let Some(h) = &s.hostname {
                        ui.label(crate::theme::muted(h));
                    }
                    if !s.tasks.is_empty() {
                        ui.label(crate::theme::muted(&format!(
                            "tasks: {}",
                            s.tasks.join(", ")
                        )));
                    }
                }
                let probing_this = app.fleet_probing_one.as_deref() == Some(node_id.as_str());
                if app.fleet_probing {
                    // probe-all in flight: disable single probes
                } else if probing_this {
                    ui.label(crate::theme::muted("probing…"));
                } else if crate::theme::small_btn(ui, "probe").clicked() {
                    app.probe_node(&node_id);
                }
            });
        }
    }
    ui.separator();
    if app.fleet_probing {
        ui.label(crate::theme::muted("probing…"));
    } else if crate::theme::small_btn(ui, "probe all").clicked() {
        app.start_fleet_probe_all();
    }
    if crate::theme::small_btn(ui, "refresh config").clicked() {
        app.refresh_fleet();
    }
}
