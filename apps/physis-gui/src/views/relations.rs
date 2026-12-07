use crate::app::GuiApp;
use eframe::egui;
use std::collections::BTreeMap;

/// Relations tab: focus entity + outgoing/incoming relations, optional edge filter.
pub fn relations(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Relations");
    if let Some(cut) = app.as_of {
        ui.label(crate::theme::muted(&format!(
            "as of seq {cut} — the world as it stood, not now"
        )));
        ui.separator();
    }
    ui.separator();

    // Compute everything we need to render into owned structures while
    // borrowing `app` immutably, so the render closures can borrow `app`
    // mutably (set_focus) without a borrow conflict.
    let (focus_disp, outgoing, incoming, edge_filter) = {
        let snap = app.view_snap();
        let focus_id = app.workspace.selection.as_deref();
        let focus_disp = match focus_id {
            Some(id) => match snap.entities.get(id) {
                Some(e) => format!("id: {} · kind: {} · label: {}", e.id.0, e.kind, e.label),
                None => format!("{id} — MISSING from snapshot"),
            },
            None => "no focus — type an entity id in the command box, or click a search result."
                .to_string(),
        };
        let mut outgoing: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut incoming: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let pred_filter = app.edge_filter.as_deref();
        for edge in &snap.edges {
            if pred_filter.is_none_or(|p| edge.predicate.as_str() == p) {
                if let Some(focus) = focus_id {
                    if edge.source.0 == focus {
                        outgoing
                            .entry(edge.predicate.as_str().to_string())
                            .or_default()
                            .push(edge.target.0.clone());
                    }
                    if edge.target.0 == focus {
                        incoming
                            .entry(edge.predicate.as_str().to_string())
                            .or_default()
                            .push(edge.source.0.clone());
                    }
                }
            }
        }
        (
            focus_disp,
            outgoing,
            incoming,
            pred_filter.map(|p| p.to_string()),
        )
    };

    ui.label(&focus_disp);
    if let Some(pred) = &edge_filter {
        ui.colored_label(crate::theme::NOTE, format!("edge filter: {pred}"));
    }
    ui.separator();

    ui.label("outgoing (focus → target)");
    if outgoing.is_empty() {
        ui.label(crate::theme::muted(
            "no outgoing relations observed — pick another object, or observe the tree again",
        ));
    } else {
        for (pred, targets) in &outgoing {
            ui.collapsing(format!("{pred} · {}", targets.len()), |ui| {
                for target in targets {
                    let label =
                        format!("→ {}  [{}]", target, target.split(':').next().unwrap_or(""));
                    if ui.selectable_label(false, label).clicked() {
                        app.set_focus(target.clone());
                    }
                }
            });
        }
    }
    ui.separator();
    ui.label("incoming (source → focus)");
    if incoming.is_empty() {
        ui.label(crate::theme::muted(
            "no incoming relations observed — pick another object, or observe the tree again",
        ));
    } else {
        for (pred, sources) in &incoming {
            ui.collapsing(format!("{pred} · {}", sources.len()), |ui| {
                for source in sources {
                    let label =
                        format!("{}  [{}] →", source, source.split(':').next().unwrap_or(""));
                    if ui.selectable_label(false, label).clicked() {
                        app.set_focus(source.clone());
                    }
                }
            });
        }
    }
}
