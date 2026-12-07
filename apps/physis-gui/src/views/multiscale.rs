//! Bounded navigation over an exact SCC partition of recorded CALLS edges.
use std::sync::mpsc;

use eframe::egui;
use physis_kernel::{compression::CompressedGraph, RelationType};
use physis_query::Snapshot;

use crate::app::GuiApp;

type ProjectionResult = Result<(Option<String>, usize, CompressedGraph), String>;

#[derive(Default)]
pub(crate) struct MultiscaleState {
    result: Option<ProjectionResult>,
    pending: Option<mpsc::Receiver<ProjectionResult>>,
    community: Option<String>,
    group_offset: usize,
    member_offset: usize,
}

fn project(snap: &Snapshot) -> Result<CompressedGraph, String> {
    if snap.entities.len() > 100_000 {
        return Err("World exceeds 100000-node projection limit".into());
    }
    let nodes: Vec<_> = snap.entities.keys().cloned().collect();
    let edges: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Calls)
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect();
    if edges.len() > 1_000_000 {
        return Err("CALLS edges exceed 1000000-edge projection limit".into());
    }
    if edges
        .iter()
        .any(|(a, b)| !snap.entities.contains_key(a) || !snap.entities.contains_key(b))
    {
        return Err("CALLS edge endpoint missing from snapshot".into());
    }
    let groups = CompressedGraph::condense_scc(&nodes, &edges);
    let typed: Vec<_> = edges
        .into_iter()
        .map(|(a, b)| (a, b, "CALLS".to_string()))
        .collect();
    CompressedGraph::try_from_partition(&nodes, groups, "SCC CALLS", &typed)
}

pub(crate) fn multiscale(ui: &mut egui::Ui, app: &mut GuiApp) {
    if let Some(rx) = &app.multiscale.pending {
        match rx.try_recv() {
            Ok(result) => {
                app.multiscale.result = Some(result);
                app.multiscale.pending = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.multiscale.result = Some(Err("Projection worker disconnected".into()));
                app.multiscale.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    let mut focus = None;
    ui.collapsing("World communities · CALLS SCC", |ui| {
        ui.label(
            "Structural groups are projections of CALLS, not inferred similarity or new entities.",
        );
        if ui
            .add_enabled(
                app.multiscale.pending.is_none(),
                egui::Button::new("Build / refresh communities"),
            )
            .clicked()
        {
            if let Some(rt) = &app.rt {
                let snap = rt.snap.clone();
                let wake = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let result =
                        project(&snap).map(|g| (snap.revision.clone(), snap.observations.len(), g));
                    let _ = tx.send(result);
                    wake.request_repaint();
                });
                app.multiscale.pending = Some(rx);
                app.multiscale.result = None;
                app.multiscale.community = None;
            }
        }
        if app.multiscale.pending.is_some() {
            ui.label("Building projection in background…");
        }
        match &app.multiscale.result {
            Some(Err(e)) => {
                ui.colored_label(crate::theme::DANGER, e);
            }
            Some(Ok((revision, observations, graph))) => {
                if app.rt.as_ref().is_some_and(|rt| {
                    rt.snap.revision != *revision || rt.snap.observations.len() != *observations
                }) {
                    ui.colored_label(
                        crate::theme::DANGER,
                        "STALE projection — refresh before navigating.",
                    );
                    return;
                }
                ui.label(format!(
                    "{} objects · {} SCCs · ratio {:.2}; exact CALLS triples retained",
                    graph.member_mapping.len(),
                    graph.supernodes.len(),
                    graph.compression_ratio
                ));
                if let Some(id) = &app.multiscale.community {
                    if ui.button("Back to communities").clicked() {
                        app.multiscale.community = None;
                        app.multiscale.member_offset = 0;
                        return;
                    }
                    if let Some(members) = graph.expand(id) {
                        ui.label(format!("Community {id}: {} source objects", members.len()));
                        for member in members.iter().skip(app.multiscale.member_offset).take(25) {
                            if ui.button(member).clicked() {
                                focus = Some(member.clone());
                            }
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Previous objects").clicked() {
                                app.multiscale.member_offset =
                                    app.multiscale.member_offset.saturating_sub(25);
                            }
                            if ui.button("Next objects").clicked()
                                && app.multiscale.member_offset + 25 < members.len()
                            {
                                app.multiscale.member_offset += 25;
                            }
                        });
                    }
                } else {
                    for (id, node) in graph
                        .supernodes
                        .iter()
                        .skip(app.multiscale.group_offset)
                        .take(25)
                    {
                        if ui
                            .button(format!("{} · {} objects", node.label, node.members.len()))
                            .clicked()
                        {
                            app.multiscale.community = Some(id.clone());
                            app.multiscale.member_offset = 0;
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Previous communities").clicked() {
                            app.multiscale.group_offset =
                                app.multiscale.group_offset.saturating_sub(25);
                        }
                        if ui.button("Next communities").clicked()
                            && app.multiscale.group_offset + 25 < graph.supernodes.len()
                        {
                            app.multiscale.group_offset += 25;
                        }
                    });
                }
            }
            None => {}
        }
    });
    if let Some(id) = focus {
        if let Some(old) = app.graph.root.as_ref().filter(|old| *old != &id) {
            app.graph.history.push(old.clone());
        }
        app.graph.root = Some(id.clone());
        app.set_focus(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_snapshot_is_an_exact_empty_projection() {
        let graph = project(&Snapshot::default()).unwrap();
        assert!(graph.verify_reversibility());
        assert!(graph.supernodes.is_empty());
    }
}
