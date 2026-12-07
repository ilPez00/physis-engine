//! Domains: the one list both shells read, shown honestly on the native side.
//!
//! The web UI serves `/ui/<domain>` pages; this view is the native counterpart,
//! not a second invented catalogue. It says what a domain owns in *this* world
//! and, when the domain is gated, shows the refusal instead of an empty table —
//! an empty list and "not available" are different claims.

use eframe::egui;

use crate::app::GuiApp;

pub fn domains(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Domains");
    ui.label(crate::theme::muted(
        "One list, read by the native window and the web pages at /ui/<domain>.",
    ));
    ui.separator();

    let counts = app.rt.as_ref().map(|rt| {
        let mut by_kind: std::collections::BTreeMap<&str, usize> =
            std::collections::BTreeMap::new();
        for entity in rt.snap.entities.values() {
            *by_kind.entry(entity.kind.as_str()).or_insert(0) += 1;
        }
        by_kind
    });

    egui::ScrollArea::vertical().show(ui, |ui| {
        for domain in physis_config::domains::DOMAINS {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(domain.title).strong());
                ui.label(crate::theme::muted(domain.name));
            });
            match domain.status {
                physis_config::domains::Status::Refused(why) => {
                    ui.colored_label(crate::theme::DANGER, why);
                    ui.label(crate::theme::muted(
                        "The surface exists and refuses: this is not an empty world.",
                    ));
                }
                physis_config::domains::Status::Live => {
                    if domain.kinds.is_empty() {
                        ui.label(crate::theme::muted(
                            "no domain kind declared — its page queries generic objects; open Objects or the graph",
                        ));
                    } else {
                        ui.horizontal(|ui| {
                            for kind in domain.kinds {
                                let count = counts
                                    .as_ref()
                                    .and_then(|c| c.get(kind).copied())
                                    .unwrap_or(0);
                                ui.label(format!("{kind}: {count} object(s)"));
                                if count > 0 && ui.button(format!("show {kind}")).clicked() {
                                    crate::views::objects_set_filter(ui, kind);
                                    app.tab = crate::app::Tab::Objects;
                                }
                            }
                        });
                    }
                }
            }
            ui.add_space(6.0);
        }
    });
}
