use crate::app::GuiApp;
use eframe::egui;
use physis_cognition::render_trace;

/// Interview tab: output of `:q` / `:arch` / `:prim` / `:quiz` / `:cheat`.
pub fn interview(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Interview");
    ui.separator();
    ui.label("run `:q <question>`, `:arch <problem>`, `:prim <id>`, `:quiz <track>`, `:cheat <track>` from the command box.");
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        if app.interview_text.is_empty() {
            ui.label(crate::theme::muted(
                "no output yet — ask above, or run `:q <question>` from the command box",
            ));
        } else {
            ui.monospace(&app.interview_text);
        }
    });
}

/// Cognition tab: interpret a line as a primitive program, run it through the
/// cascade, and render the full execution trace (goal, interpretation, program
/// steps, evidence, candidates with scores, backend, escalation, selected value,
/// latency/cost, confidence). Type `:cog <line>` style text or just a plain
/// question — `run` executes `rt.run_textbox_program`.
pub fn cog(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Cognition");
    ui.separator();
    ui.horizontal(|ui| {
        let response = ui.text_edit_singleline(&mut app.cog_line);
        let run = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if run || ui.button("run").clicked() {
            app.do_cog();
        }
        if ui.button("clear").clicked() {
            app.cog_line.clear();
            app.cog_trace = None;
            app.cog_status = String::new();
        }
    });
    ui.separator();
    if let Some(t) = &app.cog_trace {
        // S6: decision timeline — one row per step, tier badge + score.
        ui.horizontal(|ui| {
            ui.label(crate::theme::accent(&format!("goal: {}", t.goal)));
            ui.separator();
            ui.label(crate::theme::muted(&format!(
                "confidence {:.2} ({}) · backend {} · {}ms",
                t.confidence, t.confidence_source, t.backend, t.latency_ms
            )));
        });
        ui.separator();
        for row in timeline_rows(t) {
            ui.horizontal(|ui| {
                let color = match row.badge {
                    "T0a" => crate::theme::ACCENT,
                    "T1" => crate::theme::SUCCESS,
                    "T2" => crate::theme::WARN,
                    _ => crate::theme::MUTED,
                };
                ui.monospace("│");
                ui.label(egui::RichText::new(row.badge).color(color).strong());
                ui.label(&row.title);
                if let Some(s) = row.score {
                    ui.label(crate::theme::muted(&format!("score {s:.2}")));
                }
                ui.label(crate::theme::muted(&row.detail));
            });
        }
        ui.collapsing("full trace", |ui| {
            ui.monospace(render_trace(t));
        });
    } else if !app.cog_status.is_empty() {
        ui.label(&app.cog_status);
    } else {
        ui.label("type a line and press run — e.g. `cog what calls src/lib.rs`");
    }
    ui.separator();
    packages(ui, app);
}

/// Cognitive packages (read-only): imported packages grouped by
/// `name@version` tag from observation props — the same grouping
/// `physis package list` renders. Claims carried by a package are
/// never promoted to evidence by being displayed here.
fn packages(ui: &mut egui::Ui, app: &GuiApp) {
    ui.heading("Cognitive packages");
    // The contract, in the surface: imported claims stay claims.
    ui.label(crate::theme::muted(
        "package claims are content only — never promoted to evidence",
    ));
    let Some(rt) = &app.rt else {
        ui.label(crate::theme::muted("no world loaded"));
        return;
    };
    let summaries = package_summaries(&rt.snap);
    if summaries.is_empty() {
        ui.label(crate::theme::muted(
            "no cognitive packages imported — `physis package import <manifest>`",
        ));
        return;
    }
    let total_items: usize = summaries.iter().map(|s| s.2).sum();
    ui.label(crate::theme::muted(&format!(
        "{} package(s), {total_items} items imported",
        summaries.len()
    )));
    egui::ScrollArea::vertical()
        .max_height(160.0)
        .show(ui, |ui| {
            for (name, version, count) in &summaries {
                ui.horizontal(|ui| {
                    ui.monospace(format!("{name}@{version}"));
                    ui.label(crate::theme::muted(&format!("{count} items")));
                });
            }
        });
}

/// `[(name, version, item_count)]` grouped by the `package` prop tag
/// (`name@version`) observations carry — pure over the snapshot.
pub(crate) fn package_summaries(snap: &physis_query::Snapshot) -> Vec<(String, String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for obs in &snap.observations {
        if let Some(tag) = obs.props.get("package").map(|p| p.as_str()) {
            *counts.entry(tag.to_string()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .map(|(tag, n)| match tag.split_once('@') {
            Some((name, version)) => (name.to_string(), version.to_string(), n),
            None => (tag, String::new(), n),
        })
        .collect()
}

/// One row of the S6 cognition timeline.
#[derive(Debug, PartialEq)]
pub(crate) struct TimelineRow {
    pub badge: &'static str,
    pub title: String,
    pub score: Option<f32>,
    pub detail: String,
}

/// S6 tier badge for a step, from its declared cost class and backend:
/// T0a = compiled-rule replay (free, crystallized), T0 = deterministic free
/// work, T1 = embedding class (cost ≤ 40), T2 = model class (causal/SmolLM).
/// Deterministic, and mirrors the `T0a/T1/T2/T0` cascade vocabulary.
pub(crate) fn tier_badge(step: &physis_cognition::StepTrace) -> &'static str {
    let b = step.backend.to_ascii_lowercase();
    if step.cost_class == 0 {
        if b.contains("compiled") || b.contains("replay") {
            "T0a"
        } else {
            "T0"
        }
    } else if step.cost_class <= 40 && !b.contains("causal") && !b.contains("smo") {
        "T1"
    } else {
        "T2"
    }
}

/// S6: the trace as timeline rows (pure). Every step appears; the score is
/// the step's confidence after it ran.
pub(crate) fn timeline_rows(t: &physis_cognition::CognitionTrace) -> Vec<TimelineRow> {
    t.steps
        .iter()
        .map(|s| TimelineRow {
            badge: tier_badge(s),
            title: s.primitive.clone(),
            score: Some(s.confidence_after),
            detail: format!(
                "{}ms · cost {} · {}{}{}",
                s.duration_ms,
                s.cost_class,
                s.backend,
                if s.evidence_consumed.is_empty() {
                    String::new()
                } else {
                    format!(" · ev {}", s.evidence_consumed.len())
                },
                s.fallback
                    .as_deref()
                    .map(|f| format!(" · fallback {f}"))
                    .unwrap_or_default(),
            ),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_summaries_group_by_tag_and_skip_untagged() {
        let mut snap = physis_query::Snapshot::default();
        let tagged = |tag: &str| {
            let mut o = physis_kernel::Observation::new("cognitive-package", "package:x");
            o.props.insert("package".to_string(), tag.to_string());
            o
        };
        snap.observations.push(tagged("alpha@1.0.0"));
        snap.observations.push(tagged("alpha@1.0.0"));
        snap.observations.push(tagged("beta@2.1"));
        snap.observations
            .push(physis_kernel::Observation::new("test", "plain"));
        assert_eq!(
            package_summaries(&snap),
            vec![
                ("alpha".to_string(), "1.0.0".to_string(), 2),
                ("beta".to_string(), "2.1".to_string(), 1),
            ]
        );
        assert!(package_summaries(&physis_query::Snapshot::default()).is_empty());
    }
}
