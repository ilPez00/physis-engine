//! Voice transcripts: timestamped entries in the open world, searchable, auto-categorized (editable).

use crate::app::GuiApp;
use eframe::egui;
use physis_runtime::Runtime;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn load_entries(rt: &Runtime) -> Vec<(u64, String, String)> {
    let mut cats: BTreeMap<u64, String> = BTreeMap::new();
    for o in &rt.snap.observations {
        if o.source.0 == "voice-category" {
            if let Ok(id) = o.subject.parse::<u64>() {
                if let Ok(body) = serde_json::from_str::<serde_json::Value>(&o.body) {
                    if let (Some(cat), Some(src)) = (
                        body.get("category").and_then(|c| c.as_str()),
                        body.get("source").and_then(|s| s.as_str()),
                    ) {
                        if matches!(src, "human" | "model") {
                            cats.insert(id, format!("{cat} [{src}]"));
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for o in &rt.snap.observations {
        if o.source.0 == "voice" && o.subject == "transcript" {
            let cat = cats
                .get(&o.seq)
                .cloned()
                .unwrap_or_else(|| "uncategorized".into());
            out.push((o.seq, o.at.to_rfc3339(), format!("{cat} · {}", o.body)));
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

pub fn voice(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Voice transcripts");
    ui.label(crate::theme::muted(
        "Timestamped in the open world · categories editable · original text never overwritten",
    ));
    ui.separator();
    let path = app.path.clone();
    let rt = match Runtime::load(&path) {
        Ok(r) => r,
        Err(e) => {
            ui.label(format!("world load failed: {e}"));
            return;
        }
    };

    ui.collapsing("Record with local Whisper (push to talk)", |ui| {
        let mut model_str_edit = String::new();
        let mut secs_val: u32 = 5;
        ui.horizontal(|ui| {
            ui.label("Whisper model:");
            ui.text_edit_singleline(&mut model_str_edit);
            if ui.button("Browse").clicked() {
                // browse disabled; paste path manually
            }
        });
        ui.horizontal(|ui| {
            ui.label("Seconds:");
            ui.add(egui::Slider::new(&mut secs_val, 1..=20));
        });
        if ui.button("Record & transcribe").clicked() {
            let model = if model_str_edit.is_empty() {
                None
            } else {
                Some(PathBuf::from(&model_str_edit))
            };
            if let Ok(tx) = physis_interface::transcribe_local(model.as_deref(), secs_val as u8) {
                match rt.record_voice_transcript(&tx) {
                    Ok(id) => {
                        ui.label(format!("Recorded voice:{id}"));
                    }
                    Err(e) => {
                        ui.label(format!("failed to index: {e}"));
                    }
                }
            } else {
                ui.label("record failed");
            }
        }
        ui.label(crate::theme::muted("Uses arecord + whisper-cli on PATH."));
    });

    ui.separator();
    let mut query = String::new();
    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.text_edit_singleline(&mut query);
    });
    ui.separator();
    let entries = load_entries(&rt);
    for (id, ts, full) in entries {
        if !query.is_empty() {
            let qq = query.to_lowercase();
            if !full.to_lowercase().contains(&qq) && !ts.contains(&qq) {
                continue;
            }
        }
        egui::CollapsingHeader::new(format!("voice:{id} · {ts}"))
            .default_open(false)
            .show(ui, |ui| {
                for o in &rt.snap.observations {
                    if o.seq == id && o.source.0 == "voice" && o.subject == "transcript" {
                        ui.label("Transcript:");
                        ui.monospace(&o.body);
                        break;
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Category:");
                    let mut cat = String::new();
                    ui.text_edit_singleline(&mut cat);
                    if ui.button("Set as human edit").clicked() && !cat.trim().is_empty() {
                        let _ = rt.set_voice_category(id, cat.trim(), "human");
                    }
                    if ui.button("Set as model suggestion").clicked() && !cat.trim().is_empty() {
                        let _ = rt.set_voice_category(id, cat.trim(), "model");
                    }
                });
                ui.label(crate::theme::muted(
                    "Edits/moves are recorded as new observation events; transcript remains intact.",
                ));
            });
    }
    ui.separator();
    ui.label(crate::theme::muted(
        "Add via CLI: physis jarvis --listen --index-voice --path <world>",
    ));
}
