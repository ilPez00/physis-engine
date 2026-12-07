//! Semantic-field tab: spatial activation, interpretations, inhibition, and
//! structural mappings over a real commonsense graph (NextKB + ConceptNet).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use eframe::egui;
use physis_field::demo;
use physis_field::field::{ActivationReport, Field};
use physis_field::graph::ConceptGraph;
use physis_field::mapping::{map_structure, Mapping};

use crate::app::GuiApp;

pub struct FieldView {
    pub field: Field,
    pub input: String,
    pub report: ActivationReport,
    pub inhibit: String,
    pub mapping: Option<Mapping>,
    pub mapping_label: String,
    pub status: String,
    pub source: String,
    pub spatial: bool,
    pub selected: Option<String>,
    world_key: Option<usize>,
}

impl Default for FieldView {
    fn default() -> Self {
        let input = "A small, round, yellow plastic bottle cap.".to_string();
        let mut field = Field::new(demo::combined());
        field.config.top_k = 20;
        let report = field.activate_text(&input, &[], 20);
        Self {
            field,
            input,
            report,
            inhibit: "sun".into(),
            mapping: None,
            mapping_label: String::new(),
            status: "NextKB (CC BY 4.0) + ConceptNet (CC BY-SA 4.0) · inferred rules labelled"
                .into(),
            source: "both".into(),
            spatial: true,
            selected: None,
            world_key: None,
        }
    }
}

impl FieldView {
    fn graph_for(source: &str) -> ConceptGraph {
        match source {
            "world" => ConceptGraph::new(),
            "demo" => demo::yellow_cap(),
            "nextkb" => demo::nextkb(),
            "nextkb-full" => demo::nextkb_extended(),
            "conceptnet" => demo::conceptnet(),
            _ => demo::combined(),
        }
    }

    pub(crate) fn reload(&mut self) {
        self.world_key = None;
        self.field = Field::new(Self::graph_for(&self.source));
        self.field.config.top_k = 20;
        self.report = self.field.activate_text(&self.input, &[], 20);
        self.selected = None;
        self.status = format!("source: {}", self.source);
    }

    fn reactivate(&mut self) {
        self.report = self.field.activate_text(&self.input, &[], 20);
    }
}

pub fn field_view(ui: &mut egui::Ui, app: &mut GuiApp) {
    let world = app.rt.as_ref().map(|rt| rt.snap.clone());
    let v = &mut app.field_view;
    if v.source == "world" {
        if let Some(snapshot) = &world {
            let key = std::sync::Arc::as_ptr(snapshot) as usize;
            if v.world_key != Some(key) {
                v.field = Field::new(ConceptGraph::from_snapshot(snapshot));
                v.field.config.top_k = 20;
                v.report = v.field.activate_text(&v.input, &[], 20);
                v.world_key = Some(key);
                v.selected = None;
                v.status = "Observed world snapshot · reference sources excluded".into();
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.heading("Semantic field");
        ui.separator();
        ui.label(crate::theme::muted("source"));
        egui::ComboBox::from_id_salt("field-source")
            .selected_text(&v.source)
            .show_ui(ui, |ui| {
                for s in ["both", "nextkb", "nextkb-full", "conceptnet", "demo"] {
                    if ui.selectable_label(v.source == s, s).clicked() && v.source != s {
                        v.source = s.into();
                        v.reload();
                    }
                }
            });
        if ui
            .button("current world")
            .on_hover_text("build the field from the canonical observed snapshot")
            .clicked()
        {
            if let Some(snap) = &world {
                v.field = Field::new(ConceptGraph::from_snapshot(snap));
                v.field.config.top_k = 20;
                v.report = v.field.activate_text(&v.input, &[], 20);
                v.source = "world".into();
                v.selected = None;
                v.status = format!(
                    "world snapshot · {} nodes · {} assertions",
                    v.field.graph.nodes.len(),
                    v.field.graph.assertions.len()
                );
            } else {
                v.status = "no world loaded".into();
            }
        }
        if ui
            .selectable_label(v.spatial, "spatial")
            .on_hover_text("activation layout")
            .clicked()
        {
            v.spatial = true;
        }
        if ui
            .selectable_label(!v.spatial, "table")
            .on_hover_text("evidence rows")
            .clicked()
        {
            v.spatial = false;
        }
    });
    ui.label(crate::theme::muted(
        "interpretations seed every matching concept; activation spreads over typed edges; inhibition is reversible",
    ));
    ui.separator();

    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::accent("input"));
        ui.add(
            egui::TextEdit::singleline(&mut v.input)
                .desired_width((ui.available_width() - 200.0).max(220.0)),
        );
        if ui.button("activate").clicked() {
            v.reactivate();
            v.status = format!(
                "{} active · {} steps · {:.2} ms",
                v.report.active.len(),
                v.report.steps,
                v.report.elapsed_ms
            );
        }
        if ui.button("snapshot").clicked() {
            let s = v.field.snapshot();
            v.status = format!(
                "{} nodes · {} assertions · {} inhibited · {} history",
                s.graph_nodes,
                s.graph_assertions,
                s.inhibition.len(),
                v.field.history().len()
            );
        }
    });

    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::accent("inhibit"));
        ui.add(egui::TextEdit::singleline(&mut v.inhibit).desired_width(140.0));
        if ui.button("apply").clicked() {
            v.field.inhibit(&v.inhibit.clone(), 2.0);
            v.reactivate();
            v.status = format!("inhibited `{}` (memory intact)", v.inhibit);
        }
        if ui.button("release").clicked() {
            let released = v.field.release(&v.inhibit.clone());
            v.reactivate();
            v.status = if released {
                format!("released `{}`; eligible again", v.inhibit)
            } else {
                format!("`{}` was not inhibited", v.inhibit)
            };
        }
        if ui.button("release all").clicked() {
            v.field.release_all();
            v.reactivate();
            v.status = "all inhibition released".into();
        }
    });

    if !v.report.interpretations.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::theme::muted("read as:"));
            for i in v.report.interpretations.iter().take(8) {
                let label = format!("{} ({:.2}, {})", i.label, i.score, i.source);
                if ui
                    .selectable_label(v.selected.as_deref() == Some(i.concept.as_str()), label)
                    .clicked()
                {
                    v.selected = Some(i.concept.clone());
                }
            }
        });
    }
    if !v.report.inhibited.is_empty() {
        ui.label(crate::theme::muted(&format!(
            "inhibited: {}",
            v.report.inhibited.join(", ")
        )));
    }

    if v.spatial {
        spatial(ui, v);
    } else {
        table(ui, v);
    }

    if let Some(id) = v.selected.clone() {
        if let Some(a) = v.report.find(&id).cloned() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.monospace(&a.id);
                ui.label(crate::theme::muted(&format!(
                    "{} · {} · strength {:.2} · conf {:.2}",
                    a.kind,
                    a.sources.join("+"),
                    a.strength,
                    a.confidence
                )));
                if ui.button("inhibit selected").clicked() {
                    v.field.inhibit(&id, 2.0);
                    v.reactivate();
                }
                if ui.button("release selected").clicked() {
                    v.field.release(&id);
                    v.reactivate();
                }
            });
            for p in a.support.iter().take(3) {
                ui.label(crate::theme::muted(&p.summary()));
            }
        }
    }

    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::accent("map"));
        if ui.button("atom ↔ solar").clicked() {
            let g = demo::cell_solar();
            v.mapping = Some(map_structure(&g, "atom", "solar", 2, 24));
            v.mapping_label = "atom ↔ solar".into();
        }
        if ui.button("cell ↔ solar").clicked() {
            let g = demo::cell_solar();
            v.mapping = Some(map_structure(&g, "cell", "solar", 2, 24));
            v.mapping_label = "cell ↔ solar".into();
        }
        if ui.button("two streams").clicked() {
            let (p, r) = demo::two_streams();
            let g = demo::merge(&p, &r);
            v.mapping = Some(map_structure(&g, "change", "mutation", 2, 24));
            v.mapping_label = "philosophy ↔ Rust".into();
        }
        if let Some(m) = &v.mapping {
            ui.label(crate::theme::muted(&format!(
                "{} · {} · score {:.2} · {} mismatches",
                v.mapping_label,
                m.kind.as_str(),
                m.score,
                m.mismatches.len()
            )));
        }
    });
    if let Some(m) = &v.mapping {
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                ui.monospace(m.explain());
            });
    }
    ui.label(crate::theme::muted(&v.status));
}

fn table(ui: &mut egui::Ui, v: &FieldView) {
    egui::ScrollArea::vertical()
        .max_height(300.0)
        .show(ui, |ui| {
            egui::Grid::new("field-active")
                .num_columns(6)
                .striped(true)
                .show(ui, |ui| {
                    for h in ["concept", "kind", "source", "activation", "conf", "why"] {
                        ui.label(crate::theme::muted(h));
                    }
                    ui.end_row();
                    for a in &v.report.active {
                        ui.monospace(&a.id);
                        ui.label(crate::theme::muted(&a.kind));
                        ui.label(crate::theme::muted(&a.sources.join("+")));
                        ui.add(
                            egui::ProgressBar::new((a.strength * 10.0).clamp(0.0, 1.0))
                                .desired_width(90.0)
                                .text(format!("{:.2}", a.strength)),
                        );
                        ui.label(format!("{:.2}", a.confidence));
                        let why = a
                            .support
                            .first()
                            .map(|p| p.summary())
                            .unwrap_or_else(|| "(seed)".into());
                        ui.label(crate::theme::muted(&why));
                        ui.end_row();
                    }
                });
        });
}

/// Activation layout: bounded nodes around the seeds, edges from the graph,
/// support path highlighted. This is a field view, not a second graph editor.
fn spatial(ui: &mut egui::Ui, v: &mut FieldView) {
    let mut active: BTreeMap<String, f32> = BTreeMap::new();
    for a in &v.report.active {
        active.insert(a.id.clone(), a.strength);
    }
    let seeds: BTreeSet<String> = v.report.seeds.iter().cloned().collect();
    let mut ring: BTreeMap<String, usize> = BTreeMap::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    for s in &seeds {
        ring.insert(s.clone(), 0);
        queue.push_back((s.clone(), 0));
    }
    for id in active.keys() {
        if !ring.contains_key(id) {
            ring.entry(id.clone()).or_insert(1);
            queue.push_back((id.clone(), 1));
        }
    }
    let mut incl: BTreeSet<String> = ring.keys().cloned().collect();
    while let Some((id, d)) = queue.pop_front() {
        if d >= 2 || incl.len() >= 90 {
            continue;
        }
        for (a, _) in v.field.graph.incident(&id) {
            let other = if a.subject == id {
                &a.object
            } else {
                &a.subject
            };
            if v.field.graph.has(other) && incl.len() < 90 && !incl.contains(other) {
                incl.insert(other.clone());
                ring.insert(other.clone(), d + 1);
                queue.push_back((other.clone(), d + 1));
            }
        }
    }
    let ids: Vec<String> = incl.into_iter().collect();
    let index: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let height = 320.0_f32.min(ui.available_height() * 0.55).max(220.0);
    let (resp, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let rect = resp.rect;
    let center = rect.center();
    let mut by_ring: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, id) in ids.iter().enumerate() {
        by_ring
            .entry(*ring.get(id).unwrap_or(&2))
            .or_default()
            .push(i);
    }
    let mut pos = vec![center; ids.len()];
    for (r, members) in by_ring {
        let radius = if r == 0 { 20.0 } else { 55.0 + r as f32 * 95.0 };
        let n = members.len().max(1);
        for (k, i) in members.into_iter().enumerate() {
            let a = std::f32::consts::TAU * k as f32 / n as f32 + r as f32 * 0.3;
            pos[i] = egui::pos2(center.x + radius * a.cos(), center.y + radius * a.sin());
        }
    }

    // Edges between included nodes; support path of the selection is thick.
    let selected_support: BTreeSet<(String, String)> = v
        .selected
        .as_ref()
        .and_then(|id| v.report.find(id))
        .map(|a| {
            a.support
                .iter()
                .flat_map(|p| p.hops.iter().map(|h| (h.from.clone(), h.to.clone())))
                .collect()
        })
        .unwrap_or_default();
    for a in &v.field.graph.assertions {
        let (Some(&i), Some(&j)) = (index.get(a.subject.as_str()), index.get(a.object.as_str()))
        else {
            continue;
        };
        let hot = selected_support.contains(&(a.subject.clone(), a.object.clone()))
            || selected_support.contains(&(a.object.clone(), a.subject.clone()));
        let color = if hot {
            crate::theme::ACCENT
        } else {
            match a.predicate.as_str() {
                "has_color" | "has_shape" | "has_material" => crate::theme::KIND_SYMBOL,
                "is_a" => crate::theme::EDGE_CONTAINS,
                "part_of" | "has_part" | "contains" => crate::theme::EDGE_DEPENDS,
                "causes" | "transforms" | "drives" => crate::theme::EDGE_CALLS,
                _ => crate::theme::EDGE_OTHER,
            }
        };
        painter.line_segment(
            [pos[i], pos[j]],
            egui::Stroke::new(if hot { 2.2 } else { 0.7 }, color),
        );
    }

    let hover = resp.hover_pos().and_then(|p| {
        pos.iter()
            .enumerate()
            .map(|(i, q)| (i, q.distance(p)))
            .filter(|(_, d)| *d <= 18.0)
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
    });
    for (i, id) in ids.iter().enumerate() {
        let strength = active.get(id).copied().unwrap_or(0.0);
        let r = if active.contains_key(id) {
            5.0 + (strength * 70.0).min(12.0)
        } else {
            3.0
        };
        let c = v
            .field
            .graph
            .get(id)
            .map(|x| match x.kind.as_str() {
                "quality" => crate::theme::NOTE,
                _ => crate::theme::KIND_SYMBOL,
            })
            .unwrap_or(crate::theme::INK_FAINT);
        painter.circle_filled(pos[i], r, c);
        if v.selected.as_deref() == Some(id.as_str()) || hover == Some(i) {
            painter.circle_stroke(
                pos[i],
                r + 4.0,
                egui::Stroke::new(1.5, crate::theme::ACCENT),
            );
        }
        if active.contains_key(id) || hover == Some(i) {
            painter.text(
                egui::pos2(pos[i].x, pos[i].y + r + 8.0),
                egui::Align2::CENTER_TOP,
                id,
                egui::FontId::proportional(9.5),
                crate::theme::NODE_LABEL,
            );
        }
    }
    if resp.clicked() {
        if let Some(i) = hover {
            v.selected = Some(ids[i].clone());
        }
    }
    let legend = format!(
        "{} seeds · {} nodes · {} active · {} inhibited",
        v.report.seeds.len(),
        ids.len(),
        v.report.active.len(),
        v.report.inhibited.len()
    );
    ui.label(crate::theme::muted(&legend));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_world_source_never_falls_back_to_reference_data() {
        let mut view = FieldView {
            source: "world".into(),
            ..FieldView::default()
        };
        view.reload();
        assert!(
            view.field.graph.nodes.is_empty(),
            "wait for canonical snapshot, never relabel imported references as world data"
        );
    }
}
