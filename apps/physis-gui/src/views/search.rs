use crate::app::GuiApp;
use eframe::egui;

/// Search tab: BM25 query + result list; click a result to focus it.
pub fn search(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Search");
    if app.as_of.is_some() {
        ui.label(crate::theme::muted(
            "showing now — the as-of cut does not apply to search yet",
        ));
        ui.separator();
    }
    ui.separator();
    ui.horizontal(|ui| {
        let response = ui.text_edit_singleline(&mut app.search_query);
        let run = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if run || ui.button("search").clicked() {
            app.do_search();
        }
        if ui.button("clear").clicked() {
            app.search_query.clear();
            app.search_results.clear();
        }
    });
    ui.separator();
    ui.label(format!(
        "{} results for '{}'",
        app.search_results.len(),
        app.search_query
    ));
    let results: Vec<(String, String)> = app
        .search_results
        .iter()
        .map(|r| {
            let kind = r.entity_id.split(':').next().unwrap_or("");
            (
                r.entity_id.clone(),
                format!("{}  [{}]  {}", r.entity_id, kind, r.snippet),
            )
        })
        .collect();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (id, label) in &results {
            if ui.selectable_label(false, label.as_str()).clicked() {
                app.set_focus(id.clone());
            }
        }
        // The ask row: pack the hits into a budget and show the prompt the
        // language surface would be given. Deterministic — the packing is the
        // part that decides what the model is allowed to read.
        ui.add_space(crate::theme::SP_8);
        crate::theme::section_head(ui, "ask", crate::theme::WARN);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.snapshot_query)
                    .hint_text("question over these results")
                    .desired_width(300.0),
            );
            if crate::theme::small_btn(ui, "pack").clicked() {
                app.pack_search_ask();
            }
        });
        if let Some(text) = &app.snapshot_text {
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    ui.monospace(text);
                });
        }
        if results.is_empty() && !app.search_query.is_empty() {
            // S17: an empty state names the next action.
            crate::theme::empty_state(
                ui,
                "no matches for this query",
                Some("widen the query, then Enter"),
            );
        }
    });
}
