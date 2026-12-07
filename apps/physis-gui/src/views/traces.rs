//! Execution evidence: the traces runs leave behind and the failures they
//! recorded.
//!
//! Two panels, because they answer two different questions. A trace says *what
//! happened* — spans, timing, the scores that measured it. A fixture says *can
//! I run that failure again* — the act and the ladder, with the verdict the
//! ladder derived. Neither panel infers anything the log does not carry: a
//! trace is "failed" only when a score or a span says so, and a fixture shows
//! the recurrence count instead of a guess about flakiness.
//!
//! Selection lives in egui's own memory rather than on `GuiApp`: it is view
//! state, and nothing outside this pane needs it.

use crate::app::GuiApp;
use eframe::egui;

/// Rows shown before the pane says how many it is hiding. The log is
/// append-only and unbounded, so every list here is capped and says so.
const LIMIT: usize = 40;

pub fn traces(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Execution evidence");
    ui.label(crate::theme::muted(
        "traces are written by `decide` (with sys1_trace_log) and by every `solve`; \
         a fixture is written when a solve run does not succeed",
    ));
    ui.separator();

    let Some(rt) = app.rt.as_ref() else {
        ui.label(dim("no world loaded"));
        return;
    };
    let observations = &rt.snap.observations;

    let failed_only_id = ui.make_persistent_id("traces_failed_only");
    let mut failed_only: bool = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(failed_only_id))
        .unwrap_or(false);

    let mut all = physis_cognition::trace::traces_in(observations);
    all.reverse(); // newest first
    let total = all.len();
    if failed_only {
        all.retain(verdict_failed);
    }
    all.truncate(LIMIT);
    let cases = physis_task::fixture::cases(observations);

    // ── recorded failures ───────────────────────────────────────────────
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("RECORDED FAILURES").strong());
        ui.label(dim(format!("{}", cases.len())));
    });
    if cases.is_empty() {
        ui.label(crate::theme::muted(
            "none — no solve run has failed in this world, so there is nothing to regress against",
        ));
    } else {
        let mut ordered = cases;
        ordered.sort_by_key(|c| c.fixture.recorded_ms);
        ordered.reverse();
        for case in ordered.iter().take(20) {
            let f = &case.fixture;
            let head = format!(
                "{}  x{}  {}/{}",
                f.constraint.target,
                case.times,
                verdict_word(f.expected_verdict),
                if f.expected_check.is_empty() {
                    "-"
                } else {
                    &f.expected_check
                },
            );
            egui::CollapsingHeader::new(head)
                .id_salt(("fixture", &f.id))
                .show(ui, |ui| {
                    ui.label(dim(format!("act: {}", f.constraint.execute.join(" "))));
                    ui.label(dim(format!("wanted: {}", f.constraint.desired_state)));
                    ui.horizontal(|ui| {
                        ui.label(dim(format!("at {}", f.revision)));
                        ui.label(dim(format!("trace:{}", f.trace_id)));
                    });
                    if ui
                        .button(format!("open {}", f.constraint.target))
                        .on_hover_text(
                            "replay is a mutating operator action: `physis fixture replay`",
                        )
                        .clicked()
                    {
                        let id = format!("file:{}", f.constraint.target);
                        if !app.jump_to_source(&id) {
                            app.status = format!("{id} is not a file in this world");
                        }
                    }
                });
        }
    }

    ui.add_space(8.0);
    ui.separator();

    // ── agent sessions ─────────────────────────────────────────────────
    // The session ledger is in the same log the rest of this pane reads, so it
    // belongs here rather than behind a new tab: one more thing the run left
    // behind, answerable without a terminal.
    sessions_panel(ui, app);

    ui.add_space(8.0);
    ui.separator();

    // ── execution traces ────────────────────────────────────────────────
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("TRACES").strong());
        ui.label(dim(format!("{} shown of {}", all.len().min(total), total)));
        ui.checkbox(&mut failed_only, "failed only")
            .on_hover_text("a trace counts as failed only when a verification score said so");
    });
    ui.ctx()
        .data_mut(|d| d.insert_temp(failed_only_id, failed_only));

    if all.is_empty() {
        ui.label(crate::theme::muted(
            "no traces — run `physis solve` in this tree, or turn on sys1_trace_log for `decide`",
        ));
        return;
    }

    let sel_id = ui.make_persistent_id("traces_selected");
    let mut selected: Option<String> = ui
        .ctx()
        .data(|d| d.get_temp::<Option<String>>(sel_id))
        .flatten();

    for t in &all {
        let failed = verdict_failed(t);
        let label = format!(
            "{} {} · {}ms · {} spans",
            t.name,
            t.id,
            t.duration_ms,
            t.spans.len()
        );
        let mut text = egui::RichText::new(label);
        text = if failed {
            text.color(crate::theme::DANGER)
        } else {
            text.color(crate::theme::SUCCESS)
        };
        if ui
            .selectable_label(selected.as_deref() == Some(t.id.as_str()), text)
            .clicked()
        {
            selected = Some(t.id.clone());
        }
    }
    ui.ctx()
        .data_mut(|d| d.insert_temp(sel_id, selected.clone()));

    if let Some(id) = selected {
        if let Some(t) = all.iter().find(|t| t.id == id) {
            ui.separator();
            ui.label(egui::RichText::new(format!("trace:{}", t.id)).strong());
            if let Some(rev) = &t.revision {
                ui.label(dim(format!("revision {rev}")));
            }
            if !t.output.is_empty() {
                ui.label(format!("output: {}", t.output));
            }
            if let Some(e) = &t.error {
                ui.colored_label(crate::theme::DANGER, format!("{}: {}", e.kind, e.message));
            }
            for s in &t.scores {
                ui.colored_label(
                    if s.value == 0.0 {
                        crate::theme::DANGER
                    } else {
                        crate::theme::SUCCESS
                    },
                    format!(
                        "score {} = {} ({}) [{}]",
                        s.name,
                        s.value,
                        s.kind.as_str(),
                        s.source
                    ),
                );
            }
            ui.add_space(4.0);
            for span in ordered_spans(t) {
                let depth = depth_of(t, span);
                ui.horizontal(|ui| {
                    ui.add_space(12.0 * depth as f32);
                    ui.label(
                        egui::RichText::new(format!("[{}] {}", span.kind.as_str(), span.name))
                            .color(crate::theme::MUTED),
                    );
                    ui.label(format!("{}ms", span.duration_ms));
                    if !span.output.is_empty() {
                        ui.label(span.output.clone());
                    }
                    if let Some(e) = &span.error {
                        ui.colored_label(crate::theme::DANGER, &e.kind);
                    }
                });
                for s in &span.scores {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0 * depth as f32 + 12.0);
                        ui.colored_label(
                            if s.value == 0.0 {
                                crate::theme::DANGER
                            } else {
                                crate::theme::SUCCESS
                            },
                            format!(
                                "{}: {}",
                                s.name,
                                s.label.clone().unwrap_or(s.value.to_string())
                            ),
                        );
                    });
                }
            }
        }
    }
}

/// `theme::muted` takes `&str`; every call here builds a `String`.
fn dim(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text.into()).color(crate::theme::MUTED)
}

fn verdict_word(v: physis_task::Verdict) -> &'static str {
    match v {
        physis_task::Verdict::Success => "success",
        physis_task::Verdict::Failed => "failed",
        physis_task::Verdict::Unrun => "unrun",
        physis_task::Verdict::Unverifiable => "unverifiable",
    }
}

/// A trace is failed only when a score or a span says so. There is no verdict
/// field to read, so this is the whole rule.
/// The session ledger: what each delegated run did, and where it would resume.
///
/// Reads the same observations the rest of this pane reads. A session with a
/// checkpoint can be picked up after a restart; one with only a harness handle
/// depends on the harness remembering, and the panel says which is which rather
/// than showing one reassuring number.
fn sessions_panel(ui: &mut egui::Ui, app: &GuiApp) {
    let Some(rt) = app.rt.as_ref() else {
        return;
    };
    let summaries = physis_agent::session::list_sessions(&rt.paths).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("AGENT SESSIONS").strong());
        ui.label(dim(format!("{}", summaries.len())));
    });
    if summaries.is_empty() {
        ui.label(crate::theme::muted(
            "none — `/agent <id> <task>` opens one for every delegation; \
             `physis session start` does it from the CLI",
        ));
        return;
    }
    for s in summaries.iter().take(LIMIT) {
        let record = physis_agent::session::load_session(&rt.paths, &s.id)
            .ok()
            .flatten();
        let mut line = format!(
            "{} · {} · {} card(s) · {} receipt(s)",
            s.id, s.actor, s.cards, s.receipts
        );
        if let Some(f) = record.as_ref().and_then(|r| r.finished.as_ref()) {
            line.push_str(&format!(
                " · finished · {} attributed / {} unattributed",
                f.observations, f.unattributed
            ));
        }
        let text = egui::RichText::new(line);
        let text = if record.as_ref().is_some_and(|r| r.is_finished()) {
            text.color(crate::theme::SUCCESS)
        } else {
            text
        };
        ui.label(text).on_hover_text(&s.goal);
        // The resume point is the reason a session outlives a restart, so it is
        // shown, not hidden behind a click: a checkpoint means Physis can pick
        // the work up; its absence means only the harness can.
        match record.as_ref().and_then(|r| r.latest_checkpoint()) {
            Some(cp) => ui.label(dim(format!(
                "  resumes from #{} · revision {} · {} · {} action(s)",
                cp.seq, cp.revision, cp.worktree, cp.actions
            ))),
            None if record.as_ref().is_some_and(|r| !r.is_finished()) => ui.label(
                crate::theme::muted("  no Physis checkpoint — only the harness can resume this"),
            ),
            None => ui.label(dim("  finished")),
        };
    }
    if summaries.len() > LIMIT {
        ui.label(dim(format!(
            "{} more not shown — the log is append-only and every list here is capped",
            summaries.len() - LIMIT
        )));
    }
}

fn verdict_failed(t: &physis_cognition::TraceRecord) -> bool {
    t.scores.iter().any(|s| s.value == 0.0) || t.spans.iter().any(|s| s.error.is_some())
}

fn ordered_spans(t: &physis_cognition::TraceRecord) -> Vec<&physis_cognition::SpanRecord> {
    let mut spans: Vec<&physis_cognition::SpanRecord> = t.spans.iter().collect();
    spans.sort_by_key(|s| s.started_at_ms);
    spans
}

/// Nesting depth walked through `parent_span_id`, never inferred from order.
fn depth_of(t: &physis_cognition::TraceRecord, span: &physis_cognition::SpanRecord) -> usize {
    let mut depth = 0;
    let mut cursor = span.parent_span_id.as_deref();
    while let Some(parent) = cursor {
        if depth >= t.spans.len() {
            break; // a hand-edited log could carry a cycle; stop, do not hang
        }
        depth += 1;
        cursor = t
            .spans
            .iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.parent_span_id.as_deref());
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_cognition::{ErrorInfo, FeedbackScore, SpanKind, SpanRecord, TraceRecord};

    fn trace(spans: Vec<SpanRecord>, scores: Vec<FeedbackScore>) -> TraceRecord {
        TraceRecord {
            id: "t".into(),
            name: "solve".into(),
            started_at_ms: 0,
            duration_ms: 1,
            revision: None,
            decision_seq: None,
            input: String::new(),
            output: String::new(),
            error: None,
            scores,
            spans,
        }
    }

    fn span(id: &str, parent: Option<&str>, at: u128) -> SpanRecord {
        SpanRecord {
            id: id.into(),
            trace_id: "t".into(),
            parent_span_id: parent.map(|p| p.to_string()),
            name: id.into(),
            kind: SpanKind::Act,
            started_at_ms: at,
            duration_ms: 1,
            input: String::new(),
            output: String::new(),
            error: None,
            usage: Default::default(),
            scores: Vec::new(),
        }
    }

    #[test]
    fn a_trace_is_failed_only_when_a_score_or_a_span_says_so() {
        let clean = trace(Vec::new(), Vec::new());
        assert!(
            !verdict_failed(&clean),
            "no evidence of failure is not failure"
        );

        let scored = trace(
            Vec::new(),
            vec![FeedbackScore::verified("verified-task-success", false, "x")],
        );
        assert!(verdict_failed(&scored));

        let mut errored = span("act", None, 1);
        errored.error = Some(ErrorInfo::new("solve:spawn-failed", "no binary"));
        assert!(verdict_failed(&trace(vec![errored], Vec::new())));
    }

    #[test]
    fn nesting_depth_comes_from_the_stored_parent_not_from_row_order() {
        // Deliberately out of order: the child is listed before its parent.
        let t = trace(
            vec![span("child", Some("root"), 5), span("root", None, 1)],
            Vec::new(),
        );
        let ordered = ordered_spans(&t);
        assert_eq!(ordered[0].id, "root", "ordered by when each span opened");
        assert_eq!(depth_of(&t, ordered[0]), 0);
        assert_eq!(depth_of(&t, ordered[1]), 1);
    }

    /// The panel is only worth having if the ledger it reads is really in the
    /// observed world's store. This pins the read path, not the pixels.
    #[test]
    fn the_session_panel_reads_the_world_store_it_is_given() {
        let dir = std::env::temp_dir().join(format!("physis-gui-sessions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = physis_runtime::StorePaths::for_tree(&dir);
        physis_agent::session::start_session(
            &paths,
            "gui-vis",
            "show me in the pane",
            "opencode",
            "/tmp/wt",
            "rev-1",
            None,
        )
        .unwrap();
        let listed = physis_agent::session::list_sessions(&paths).unwrap();
        assert_eq!(listed.len(), 1, "the pane's source must see the session");
        assert_eq!(listed[0].id, "gui-vis");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cyclic_log_stops_instead_of_hanging() {
        let t = trace(
            vec![span("a", Some("b"), 1), span("b", Some("a"), 2)],
            Vec::new(),
        );
        assert!(depth_of(&t, &t.spans[0]) <= t.spans.len());
    }
}
