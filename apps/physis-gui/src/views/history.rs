use crate::app::GuiApp;
use eframe::egui;
use physis_config::env::{self, Env};

/// Position an event along the time axis, including single-time histories.
fn time_fraction(at: i64, first: i64, last: i64) -> f32 {
    if last <= first {
        0.5
    } else {
        ((at as f64 - first as f64) / (last as f64 - first as f64)).clamp(0.0, 1.0) as f32
    }
}

fn linked_to_decision(o: &physis_kernel::Observation, seq: u64) -> bool {
    (o.seq == seq && o.subject.starts_with("decision:"))
        || o.subject == format!("accepted:decision:{seq}")
        || o.subject == format!("rule-evidence:decision:{seq}")
}

fn linked_outcome_sequences(observations: &[physis_kernel::Observation], seq: u64) -> Vec<u64> {
    let subject = format!("accepted:decision:{seq}");
    observations
        .iter()
        .filter(|o| o.subject == subject)
        .filter_map(|o| {
            serde_json::from_str::<physis_runtime::cognition::AcceptedOutcome>(&o.body).ok()
        })
        .filter(|outcome| outcome.decision_seq == seq)
        .map(|outcome| outcome.outcome_seq)
        .collect()
}

/// History tab: the observation log, oldest first — seq, source, subject, when.
pub fn history(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("History");
    ui.separator();

    // Reversible Action History & Time-Travel Rollback (physis-act)
    render_action_transactions(ui, app);
    ui.separator();

    let all = &app.rt.as_ref().expect("runtime loaded").snap.observations;
    let state_id = ui.make_persistent_id("history_timeline_scope");
    let mut selected = ui
        .ctx()
        .data(|d| d.get_temp::<Option<u64>>(state_id))
        .flatten()
        .filter(|seq| {
            all.iter()
                .any(|o| o.seq == *seq && o.subject.starts_with("decision:"))
        })
        .or_else(|| {
            all.iter()
                .rev()
                .find(|o| o.subject.starts_with("decision:"))
                .map(|o| o.seq)
        });
    let mut project = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(state_id.with("project")))
        .unwrap_or(selected.is_none());
    ui.horizontal(|ui| {
        ui.radio_value(&mut project, true, "Project history");
        ui.radio_value(&mut project, false, "Selected decision");
        egui::ComboBox::from_id_salt("history_decision")
            .selected_text(
                selected
                    .map(|s| format!("Decision #{s}"))
                    .unwrap_or_else(|| "Select decision".into()),
            )
            .show_ui(ui, |ui| {
                for o in all.iter().filter(|o| o.subject.starts_with("decision:")) {
                    ui.selectable_value(&mut selected, Some(o.seq), format!("Decision #{}", o.seq));
                }
            });
    });
    ui.ctx().data_mut(|d| {
        d.insert_temp(state_id, selected);
        d.insert_temp(state_id.with("project"), project);
    });
    let outcome_sequences = selected
        .map(|seq| linked_outcome_sequences(all, seq))
        .unwrap_or_default();
    let obs: Vec<_> = all
        .iter()
        .filter(|o| {
            project
                || selected.is_some_and(|seq| linked_to_decision(o, seq))
                || outcome_sequences.contains(&o.seq)
        })
        .collect();
    let times: Vec<_> = obs.iter().map(|o| o.at.timestamp_millis()).collect();
    let event_id = state_id.with("event");
    let mut event = ui.ctx().data(|d| d.get_temp::<u64>(event_id));
    ui.label("Observation timeline · time →");
    if !project {
        ui.label("Only explicitly linked decision records are shown; unlinked events remain in project history.");
    }
    if let (Some(first), Some(last)) = (times.iter().min(), times.iter().max()) {
        let zoom_id = state_id.with("zoom");
        let mut zoom = ui.ctx().data(|d| d.get_temp::<f32>(zoom_id)).unwrap_or(1.0);
        ui.add(egui::Slider::new(&mut zoom, 1.0..=20.0).text("Timeline zoom"));
        ui.ctx().data_mut(|d| d.insert_temp(zoom_id, zoom));
        let width = ui.available_width().max(1.0) * zoom;
        egui::ScrollArea::horizontal()
            .id_salt("history_timeline_axis")
            .show(ui, |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::hover());
                ui.painter().line_segment(
                    [rect.left_center(), rect.right_center()],
                    egui::Stroke::new(1.0, ui.visuals().text_color()),
                );
                for o in &obs {
                    let x = egui::lerp(
                        rect.left()..=rect.right(),
                        time_fraction(o.at.timestamp_millis(), *first, *last),
                    );
                    let pos = egui::pos2(x, rect.center().y);
                    let hit = egui::Rect::from_center_size(pos, egui::vec2(10.0, 24.0));
                    let response = ui.interact(hit, event_id.with(o.seq), egui::Sense::click());
                    if response.clicked() {
                        event = Some(o.seq);
                    }
                    response.on_hover_text(format!(
                        "#{} · {} · {}",
                        o.seq,
                        o.at.to_rfc3339(),
                        o.subject
                    ));
                    ui.painter().circle_filled(
                        pos,
                        if event == Some(o.seq) { 4.0 } else { 2.0 },
                        crate::theme::ACCENT,
                    );
                }
            });
    }
    ui.ctx().data_mut(|d| {
        if let Some(seq) = event {
            d.insert_temp(event_id, seq);
        }
    });
    if let Some(o) = obs.iter().find(|o| Some(o.seq) == event) {
        ui.separator();
        ui.label(format!(
            "Selected #{} · {} · {}",
            o.seq,
            o.at.to_rfc3339(),
            o.subject
        ));
        ui.label(format!(
            "Source: {} · Actor: {}",
            o.source.0,
            o.produced_by.as_deref().unwrap_or("unknown")
        ));
        ui.label(&o.body);
    }
    if obs.is_empty() {
        crate::theme::empty_state(ui, "no observations yet", Some("physis observe ."));
    } else {
        ui.label(format!("{} observations", obs.len()));
        ui.separator();
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for o in &obs {
            ui.collapsing(
                format!(
                    "[{}] [{}] {}  {}",
                    o.seq,
                    o.source.0,
                    o.at.to_rfc3339(),
                    o.subject
                ),
                |ui| {
                    ui.label(format!(
                        "Actor: {}",
                        o.produced_by.as_deref().unwrap_or("unknown")
                    ));
                    ui.label(&o.body);
                },
            );
        }
    });
    if !project {
        let unlinked: Vec<_> = all
            .iter()
            .filter(|o| o.subject.starts_with("receipt:"))
            .filter(|o| !obs.iter().any(|shown| shown.seq == o.seq))
            .collect();
        ui.collapsing(format!("Unlinked receipts ({})", unlinked.len()), |ui| {
            ui.label("No recorded link to this decision; these receipts are not attributed to it.");
            for o in unlinked {
                ui.collapsing(
                    format!("[{}] {} · {}", o.seq, o.at.to_rfc3339(), o.subject),
                    |ui| {
                        ui.label(format!(
                            "Source: {} · Actor: {}",
                            o.source.0,
                            o.produced_by.as_deref().unwrap_or("unknown")
                        ));
                        ui.label(&o.body);
                    },
                );
            }
        });
    }
}

/// Live tab: the same observation log with an age line and a refresh button
/// that re-observes the tree (and immediately updates the graph and the
/// notebook CURRENT/CHANGED markers).
pub fn live(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Live");
    ui.separator();
    let (rev, n, age, obs) = {
        let rt = app.rt.as_ref().expect("runtime loaded");
        let rev = rt
            .snap
            .revision
            .as_deref()
            .unwrap_or("uncommitted")
            .to_string();
        let n = rt.snap.observations.len();
        let age = app
            .observed_at
            .map(|t| format!("{:.1}s ago", t.elapsed().as_secs_f32()))
            .unwrap_or_else(|| "not yet refreshed".into());
        let obs = rt
            .snap
            .observations
            .iter()
            .rev()
            .map(|o| {
                (
                    o.seq,
                    o.source.0.clone(),
                    o.subject.clone(),
                    o.at.format("%H:%M:%S%.3f").to_string(),
                )
            })
            .collect::<Vec<_>>();
        (rev, n, age, obs)
    };
    ui.horizontal(|ui| {
        ui.label(format!(
            "live observe (rev {rev}) · {n} observations · {age}"
        ));
        if ui.button("refresh").clicked() {
            app.do_observe();
        }
    });
    // S4: host inventory straight from the snapshot (no GUI-side cache).
    let host = {
        let rt = app.rt.as_ref().expect("runtime loaded");
        host_inventory(&rt.snap)
    };
    if !host.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(crate::theme::accent("host inventory (scan host / :host)"));
            let gated = env::system().get("PHYSIS_GUI_HOST_CONTROL").as_deref() == Some("1");
            // Two-click confirm: the first click stages the unit, the second
            // runs it. The gate is an explicit env flag, not a default.
            let services: Vec<String> = app
                .rt
                .as_ref()
                .map(|rt| {
                    rt.snap
                        .entities
                        .values()
                        .filter(|e| e.kind == "service")
                        .map(|e| {
                            e.id.0
                                .split_once(':')
                                .map(|(_, n)| n.to_string())
                                .unwrap_or_else(|| e.id.0.clone())
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(unit) = services.first() {
                let staged = app.pending_restart.as_deref() == Some(unit.as_str());
                let label = if staged {
                    format!("restart {}? click again", unit)
                } else {
                    format!("restart {}", unit)
                };
                let btn = ui.add_enabled(gated, egui::Button::new(label));
                if !gated {
                    btn.clone().on_hover_text(
                        "host control is off: set PHYSIS_GUI_HOST_CONTROL=1 to allow \
                         `systemctl --user restart <unit>`",
                    );
                } else if btn.clicked() {
                    if staged {
                        app.spawn_program(
                            "systemctl".to_string(),
                            vec!["--user".into(), "restart".into(), unit.clone()],
                            format!("host restart {unit}"),
                        );
                        app.pending_restart = None;
                    } else {
                        app.pending_restart = Some(unit.clone());
                        app.status = format!("host: click again to restart {unit}");
                    }
                }
            }
            if ui.button("scan host").clicked() {
                app.do_host_scan();
            }
        });
        let snap = &app.rt.as_ref().expect("runtime loaded").snap;
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let grid = egui::Grid::new("host_inventory_grid").striped(true);
        grid.show(ui, |ui| {
            for (kind, count, newest) in &host {
                ui.monospace(kind);
                ui.label(format!("{count}"));
                let seen = snap
                    .observations
                    .iter()
                    .find(|o| o.seq == *newest)
                    .map(|o| {
                        let age = (now_unix - o.at.timestamp()).max(0);
                        format!("last obs #{newest} · {age}s ago")
                    })
                    .unwrap_or_else(|| format!("last obs #{newest}"));
                ui.label(crate::theme::muted(&seen));
                ui.end_row();
            }
        });
    }
    ui.separator();
    if obs.is_empty() {
        ui.label("(no observations yet — run `physis observe`)");
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (seq, source, subject, at) in &obs {
                ui.label(format!("[{seq}] [{source}] {at}  {subject}"));
            }
        });
    }
}

/// S4: host inventory read from the snapshot itself (never a GUI cache) —
/// one row per host kind present, sorted by kind, with the entity count and
/// the newest observation sequence that claims any of them.
pub(crate) fn host_inventory(snap: &physis_query::Snapshot) -> Vec<(String, usize, u64)> {
    const HOST_KINDS: [&str; 5] = ["boot", "machine", "process", "service", "socket"];
    let mut rows = Vec::new();
    for kind in HOST_KINDS {
        let mut count = 0usize;
        let mut newest = 0u64;
        for e in snap.entities.values().filter(|e| e.kind == kind) {
            count += 1;
            if let Some(seq) = e.evidence.iter().max() {
                newest = newest.max(*seq);
            }
        }
        if count > 0 {
            rows.push((kind.to_string(), count, newest));
        }
    }
    rows
}

fn render_action_transactions(ui: &mut egui::Ui, app: &mut GuiApp) {
    crate::theme::section_head(
        ui,
        "Reversible Action History (physis-act)",
        crate::theme::ACCENT,
    );

    if app.act_tx_history.is_empty() {
        ui.label(crate::theme::muted("No recorded filesystem transactions yet. Executed operations leave persistent receipts here for deterministic rollback."));
        return;
    }

    egui::Frame::new()
        .fill(crate::theme::SURFACE)
        .corner_radius(crate::theme::RADIUS)
        .inner_margin(egui::Margin::same(crate::theme::SP_8 as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(crate::theme::accent(&format!(
                    "{} Transaction(s) on record",
                    app.act_tx_history.len()
                )));
                if crate::theme::small_btn(ui, "Undo Latest").clicked() {
                    match app.undo_tx(None) {
                        Ok(tx) => app.set_status(format!("undone transaction {}", tx.id)),
                        Err(e) => app.act_status = format!("undo failed: {e}"),
                    }
                }
            });

            ui.separator();

            let mut undo_id = None;
            egui::ScrollArea::vertical()
                .max_height(140.0)
                .show(ui, |ui| {
                    for tx in app.act_tx_history.iter().rev() {
                        ui.horizontal(|ui| {
                            let (badge_color, badge_text) = if tx.verified {
                                (crate::theme::SUCCESS, "VERIFIED")
                            } else {
                                (crate::theme::WARN, "UNVERIFIED")
                            };
                            ui.colored_label(badge_color, format!("[{badge_text}]"));
                            ui.label(crate::theme::mono(&tx.id));
                            ui.label(crate::theme::muted(&tx.at));
                            ui.label(&tx.description);

                            if tx.reversible {
                                if crate::theme::small_btn(ui, "Undo").clicked() {
                                    undo_id = Some(tx.id.clone());
                                }
                            } else {
                                ui.label(crate::theme::muted("(irreversible)"));
                            }
                        });
                    }
                });

            if let Some(id) = undo_id {
                match app.undo_tx(Some(&id)) {
                    Ok(_tx) => app.set_status(format!("undone transaction {id}")),
                    Err(e) => app.act_status = format!("undo failed: {e}"),
                }
            }
        });
}

#[cfg(test)]
mod timeline_tests {
    use super::{linked_outcome_sequences, linked_to_decision, time_fraction};

    #[test]
    fn time_axis_orders_events_and_handles_one_timestamp() {
        assert_eq!(time_fraction(10, 10, 20), 0.0);
        assert_eq!(time_fraction(15, 10, 20), 0.5);
        assert_eq!(time_fraction(20, 10, 20), 1.0);
        assert_eq!(time_fraction(10, 10, 10), 0.5);
    }

    #[test]
    fn decision_filter_requires_an_explicit_link() {
        let mut decision = physis_kernel::Observation::new("runtime", "decision:0");
        decision.seq = 7;
        assert!(linked_to_decision(&decision, 7));
        assert!(linked_to_decision(
            &physis_kernel::Observation::new("runtime", "accepted:decision:7"),
            7
        ));
        assert!(!linked_to_decision(
            &physis_kernel::Observation::new("runtime", "accepted:decision:70"),
            7
        ));
        assert!(!linked_to_decision(
            &physis_kernel::Observation::new("runtime", "task-outcome:7"),
            7
        ));
    }

    #[test]
    fn accepted_receipt_links_only_its_recorded_outcome() {
        let record = physis_kernel::Observation::new("runtime", "accepted:decision:7")
            .with_body(r#"{"decision_seq":7,"outcome_seq":42,"accepted":true,"state_digest":"s","task":"t","revision":"r","changed_subjects":[]}"#);
        assert_eq!(
            linked_outcome_sequences(std::slice::from_ref(&record), 7),
            vec![42]
        );
        assert!(linked_outcome_sequences(&[record], 70).is_empty());
        let bad =
            physis_kernel::Observation::new("runtime", "accepted:decision:7").with_body("invalid");
        assert!(linked_outcome_sequences(&[bad], 7).is_empty());
    }
}
