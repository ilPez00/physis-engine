use crate::app::GuiApp;
use crate::app::UiMode;
use eframe::egui;
use physis_config::RuntimeConfig;

/// Architecture tab: `rt.architecture()` counts in a grid, plus the
/// package list.
pub fn architecture(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Architecture");
    ui.separator();
    let arch = {
        let rt = app.rt.as_ref().expect("runtime loaded");
        rt.architecture()
    };
    egui::Grid::new("architecture_grid")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            ui.label("packages");
            ui.label(arch.packages.len().to_string());
            ui.end_row();
            ui.label("modules");
            ui.label(arch.modules.to_string());
            ui.end_row();
            ui.label("symbols");
            ui.label(arch.symbols.to_string());
            ui.end_row();
            ui.label("tests");
            ui.label(arch.tests.to_string());
            ui.end_row();
            ui.label("entities");
            ui.label(arch.entities.to_string());
            ui.end_row();
            ui.label("relations");
            ui.label(arch.relations.to_string());
            ui.end_row();
            ui.label("observations");
            ui.label(arch.observations.to_string());
            ui.end_row();
            ui.label("revision");
            ui.label(arch.revision.clone().unwrap_or_else(|| "-".into()));
            ui.end_row();
        });
    ui.separator();
    ui.label("packages:");
    for p in &arch.packages {
        ui.label(p);
    }
}

/// Modules tab: `rt.registry().modules()` — id, name, version, category,
/// status.
pub fn modules(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Modules");
    ui.separator();
    let rows = {
        let rt = app.rt.as_ref().expect("runtime loaded");
        rt.registry()
            .modules()
            .map(|m| {
                (
                    m.id.clone(),
                    m.name.clone(),
                    m.version.clone(),
                    m.category.clone(),
                    format!("{:?}", m.status),
                )
            })
            .collect::<Vec<_>>()
    };
    ui.label(format!("{} modules", rows.len()));
    ui.separator();
    egui::Grid::new("modules_grid")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            ui.label("id");
            ui.label("name");
            ui.label("version");
            ui.label("category");
            ui.label("status");
            ui.end_row();
            for (id, name, version, category, status) in &rows {
                ui.label(id);
                ui.label(name);
                ui.label(version);
                ui.label(category);
                ui.label(status);
                ui.end_row();
            }
        });
}

/// Tasks tab: worktree dirs created by delegated work.
pub fn tasks(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Tasks");
    ui.separator();
    let summaries = physis_task::list_tasks(app.root());
    ui.label(format!("{} tasks", summaries.len()));
    ui.separator();
    if summaries.is_empty() {
        ui.label("(no worktrees yet — delegate work to create one)");
    } else {
        for s in &summaries {
            let verdict = match s.verdict {
                Some(physis_task::Verdict::Success) => "✓",
                Some(physis_task::Verdict::Failed) => "✗",
                Some(physis_task::Verdict::Unrun) => "○",
                Some(physis_task::Verdict::Unverifiable) => "?",
                None => "·",
            };
            ui.horizontal(|ui| {
                ui.label(format!("{verdict} {}", s.id));
                ui.label(crate::theme::muted(&s.goal));
                if !s.target.is_empty() {
                    ui.label(crate::theme::muted(&format!("target: {}", s.target)));
                }
                if s.changed > 0 {
                    ui.label(crate::theme::muted(&format!("changed: {}", s.changed)));
                }
                if s.has_outcome {
                    ui.label(crate::theme::muted("outcome"));
                }
            });
        }
    }
}

/// Tools tab: the registered MCP tool catalogue (physis-agent).
pub fn tools(ui: &mut egui::Ui, _app: &mut GuiApp) {
    ui.heading("Tools");
    ui.separator();
    ui.label("registered MCP tool catalogue:");
    for (name, desc) in physis_agent::TOOLS {
        ui.label(format!("{name} — {desc}"));
    }
}

/// Settings tab: editable runtime knobs, saved to
/// `<root>/.physis/config.json` on Save. Invalid values are rejected per
/// row; nothing is written until Save succeeds.
pub fn settings(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Settings");
    ui.separator();
    engine_panel(ui, app);
    ui.separator();
    app.edit_hotkeys(ui);
    egui::CollapsingHeader::new("Runtime & display settings").show(ui, |ui| {
    ui.label(format!(
        "config file: {}",
        physis_config::RuntimeConfig::path_for(app.root()).display()
    ));
    ui.separator();
    let mut save = false;
    let bool_keys = ["escalation", "escalation_remote", "sys1_trace_log"];
    for (key, value) in app.cfg_edit.iter_mut() {
        ui.horizontal(|ui| {
            ui.label(key.as_str());
            if bool_keys.contains(&key.as_str()) {
                let mut checked = value == "true";
                if ui.checkbox(&mut checked, "").changed() {
                    *value = checked.to_string();
                }
            } else {
                let response = ui.text_edit_singleline(value);
                if response.changed() && value.is_empty() {
                    *value = String::new();
                }
            }
            ui.label(format!("  [{}]", kind_of(key)));
        });
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("save").clicked() {
            save = true;
        }
        if ui.button("reset").clicked() {
            app.cfg_edit = settings_rows(&app.cfg);
            app.cfg_status = String::new();
        }
    });
    if save {
        let mut next = app.cfg.clone();
        let mut bad: Option<String> = None;
        for (key, value) in &app.cfg_edit {
            if let Err(e) = next.set(key, value) {
                bad = Some(format!("{key}: {e}"));
                break;
            }
        }
        match bad {
            Some(e) => app.cfg_status = format!("invalid: {e}"),
            None => match next.save(&physis_config::RuntimeConfig::path_for(app.root())) {
                Ok(()) => {
                    app.cfg = next;
                    app.ctx_budget = app.cfg.ctx_budget;
                    app.cfg_status =
                        "saved → .physis/config.json (ctx_budget live in Context tab)".into();
                }
                Err(e) => app.cfg_status = format!("save failed: {e}"),
            },
        }
    }
    if !app.cfg_status.is_empty() {
        ui.label(&app.cfg_status);
    }

    ui.separator();
    // UI depth: the same controls as the top-panel toggle, plus what each
    // mode shows.
    crate::theme::section_head(ui, "interface", crate::theme::ACCENT);
    ui.label(format!("depth: {} — simple shows the core tabs (Overview, Search, Context, Notebook, Editor, File Manager, Terminal, Settings, Help); advanced shows all.", app.mode.as_str()));
    ui.horizontal(|ui| {
        if ui.radio(app.mode == UiMode::Simple, "simple").clicked() {
            app.set_mode(UiMode::Simple);
        }
        if ui.radio(app.mode == UiMode::Advanced, "advanced").clicked() {
            app.set_mode(UiMode::Advanced);
        }
    });
    ui.horizontal(|ui| {
        ui.label("density:");
        if ui
            .radio(app.density == crate::theme::Density::Comfort, "comfort")
            .clicked()
        {
            app.set_density(crate::theme::Density::Comfort);
        }
        if ui
            .radio(app.density == crate::theme::Density::Compact, "compact")
            .clicked()
        {
            app.set_density(crate::theme::Density::Compact);
        }
    });

    ui.separator();
    });
    ui.separator();
    crate::theme::section_head(ui, "commands", crate::theme::ACCENT);
    ui.label(crate::command::hint());
    ui.label("prefix `:` runs a verb, `/` runs a relations filter, a bare `kind:id` focuses that entity, anything else searches.");
    usage_section(ui, app);
}

/// S8 GUI half: read-only view of the MCP usage ledger when present.
/// The file is append-only jsonl written by the MCP server (one summary row
/// per session); this reads the newest 20 rows and never writes.
fn usage_section(ui: &mut egui::Ui, app: &GuiApp) {
    ui.separator();
    crate::theme::section_head(ui, "usage (MCP ledger)", crate::theme::WARN);
    let path = app.root().join(".physis-next/mcp-usage.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        ui.label(crate::theme::muted(&format!(
            "no ledger yet — it appears after an MCP session ({})",
            path.display()
        )));
        return;
    };
    if text.trim().is_empty() {
        ui.label(crate::theme::muted("ledger is empty"));
        return;
    }
    let total = text.lines().count();
    ui.label(crate::theme::muted(&format!(
        "{} · newest first, up to 20 of {total}",
        path.display()
    )));
    egui::ScrollArea::vertical()
        .max_height(240.0)
        .show(ui, |ui| {
            for row in text.lines().rev().take(20) {
                ui.monospace(row);
            }
        });
}

pub(crate) fn settings_rows(cfg: &RuntimeConfig) -> Vec<(String, String)> {
    vec![
        ("query_limit".into(), cfg.query_limit.to_string()),
        ("ctx_budget".into(), cfg.ctx_budget.to_string()),
        ("diff_depth".into(), cfg.diff_depth.to_string()),
        ("history_limit".into(), cfg.history_limit.to_string()),
        ("embed_dim".into(), cfg.embed_dim.to_string()),
        (
            "compiled_min_rate".into(),
            cfg.compiled_min_rate.to_string(),
        ),
        (
            "compiled_min_replays".into(),
            cfg.compiled_min_replays.to_string(),
        ),
        ("sys1_backend".into(), cfg.sys1_backend.clone()),
        ("sys1_model".into(), cfg.sys1_model.clone()),
        ("sys1_device".into(), cfg.sys1_device.clone()),
        ("sys1_quant".into(), cfg.sys1_quant.clone()),
        ("sys1_accept".into(), cfg.sys1_accept.to_string()),
        ("sys1_escalate".into(), cfg.sys1_escalate.to_string()),
        ("lang_backend".into(), cfg.lang_backend.clone()),
        ("escalation".into(), cfg.escalation.to_string()),
        (
            "escalation_remote".into(),
            cfg.escalation_remote.to_string(),
        ),
        ("model_path".into(), cfg.model_path.clone()),
        ("ollama_url".into(), cfg.ollama_url.clone()),
        ("llm_model".into(), cfg.llm_model.clone()),
        ("sys1_trace_log".into(), cfg.sys1_trace_log.to_string()),
    ]
}

fn kind_of(key: &str) -> &'static str {
    match key {
        "sys1_accept" | "compiled_min_rate" => "Float",
        "escalation" | "escalation_remote" | "sys1_trace_log" => "Bool",
        "query_limit"
        | "ctx_budget"
        | "diff_depth"
        | "history_limit"
        | "embed_dim"
        | "compiled_min_replays" => "Num",
        _ => "Str",
    }
}

/// Invariants tab: one row per `tests/invariants/*.rs` file (excluding
/// mod.rs). Status DEFINED = file present; verdicts come from
/// `cargo test --test invariants`.
pub fn invariants(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Invariants");
    ui.separator();
    let dir = app.root().join("tests/invariants");
    let reports: Vec<(String, String)> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                e.path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(String::from)
            })
            .filter(|name| name.ends_with(".rs") && name != "mod.rs")
            .map(|name| {
                let stem = name.trim_end_matches(".rs").to_string();
                (stem, format!("{}", dir.join(&name).display()))
            })
            .collect(),
        // A missing directory is the honest empty state. Failing to read a
        // directory that is there is not, and must not be reported as
        // "0 invariant files" with advice to run a test that will find nothing.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            ui.label(format!("cannot read {}: {e}", dir.display()));
            return;
        }
    };
    ui.label(format!("{} invariant files", reports.len()));
    ui.separator();
    if reports.is_empty() {
        ui.label("(no tests/invariants/*.rs — run `cargo test --test invariants`)");
    }
    for (id, detail) in &reports {
        ui.label(format!("{id}  ·  DEFINED  ·  {detail}"));
    }
}

/// Checks tab: typed-relation violations the fold found against the active
/// ontology (report-only). CLI equivalent: `physis ontology-check`.
pub fn checks(ui: &mut egui::Ui, app: &mut GuiApp) {
    let Some(rt) = app.rt.as_ref() else {
        let (heading, message) = checks_state(false, 0);
        ui.heading(heading);
        ui.separator();
        ui.label(message);
        return;
    };
    let violations = rt.snap.contradictions.clone();
    let (heading, empty) = checks_state(true, violations.len());
    ui.heading(heading);
    ui.label(format!("{} typed-relation violation(s)", violations.len()));
    ui.separator();
    if !empty.is_empty() {
        ui.label(empty);
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for violation in &violations {
            // A synthesized diagnostic (`seq 0`) is not an observation-backed
            // claim; saying so is the difference between evidence and a guess
            // (ONT-07).
            let mark = if violation.seq == 0 {
                "inference diagnostic · "
            } else {
                ""
            };
            ui.label(format!(
                "{mark}{} · {} → {} · {} (#{})",
                violation.predicate,
                violation.source,
                violation.target,
                violation.reason,
                violation.seq
            ));
        }
    });
}

/// Memory tab: remembered outcomes from the same `Runtime::recall` the CLI,
/// MCP and HUD use, with citation staleness. Lexical ranking; semantic is
/// opt-in on the other surfaces.
pub fn memory(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Memory");
    ui.separator();
    let Some(rt) = app.rt.as_ref() else {
        ui.label("no world loaded — remembered outcomes have no data; open a tree first");
        return;
    };
    let rows = rt.recall("", 50, true, None, false);
    ui.label(format!(
        "{} note(s) · embedder {} · lexical ranking (semantic is opt-in via CLI/MCP)",
        rows.len(),
        rt.embedder_label()
    ));
    ui.separator();
    if rows.is_empty() {
        ui.label("no remembered outcomes yet (`physis remember`)");
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for row in &rows {
            ui.label(memory_line(row));
        }
    });

    ui.separator();
    ui.heading("Cache economics (estimate)");
    let store_root = app.root().join(".physis-next");
    let (ledger_rows, skipped) = physis_runtime::read_ledger(&store_root);
    let rates = physis_search::rates_for("deepseek-v4-flash").unwrap();
    let report = physis_runtime::summarize(
        &ledger_rows,
        skipped,
        "deepseek-v4-flash",
        rates.hit_per_mtok,
        rates.miss_per_mtok,
        false,
    );
    ui.label(format!(
        "rows {} · skipped {} · reuse chat {:.1}% · handoff {:.1}% · est. saved ${:.4}",
        report.rows,
        report.skipped_lines,
        report.chat.reuse_ratio * 100.0,
        report.handoff.reuse_ratio * 100.0,
        report.estimated_saved_usd
    ));
    ui.label("token/dollar columns are estimates (4 bytes/token), not provider telemetry");
}

/// One rendered note. Split out so the formatting rule (stale citations are
/// never hidden) is testable without a window.
fn memory_line(row: &physis_runtime::RecallRow) -> String {
    let mut line = format!(
        "#{} {} {} · {}d · {}",
        row.seq, row.outcome, row.actor, row.age_days, row.text
    );
    if !row.stale.is_empty() {
        line.push_str(&format!(" · STALE {}", row.stale.join(",")));
    }
    line
}

/// The Checks heading and empty-state text, split from the egui calls so the
/// absent-data / zero-violation distinction is testable without a window.
///
/// `world_loaded=false` is absent data, not agreement; an empty report states
/// the reasoning mode so "no rows" cannot be read as "the reasoner found
/// nothing" (ONT-07).
pub(crate) fn checks_state(world_loaded: bool, total: usize) -> (String, String) {
    let mode = if physis_query::REASONING_MODE == "reasoning=owl" {
        "reasoning: owl"
    } else {
        "reasoning: typed — no inference diagnostics exist"
    };
    if !world_loaded {
        return (
            "Checks".into(),
            "no world loaded — checks have no data; open a tree first".into(),
        );
    }
    let heading = format!("Checks — {total} typed-relation violation(s) · {mode}");
    let empty = if total == 0 {
        format!(
            "no typed-relation violations — every folded edge fits the active ontology ({mode})"
        )
    } else {
        String::new()
    };
    (heading, empty)
}

/// Ontologies tab: the canonical ontology — search entities/relations and
/// list schemas.
pub fn ontologies(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Ontologies");
    ui.separator();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.ontology_query)
                .hint_text("search entity or relation")
                .desired_width(320.0),
        );
        if ui.button("search").clicked() {}
    });
    let onto = app
        .rt
        .as_ref()
        .map(|rt| rt.ontology())
        .unwrap_or_else(physis_ontology::Ontology::canonical);
    ui.label(format!("schemas: {}", onto.schemas().len()));
    ui.separator();
    ui.label("schemas:");
    for s in onto.schemas() {
        ui.label(s);
    }
    if !app.ontology_query.is_empty() {
        ui.separator();
        let hits: Vec<&str> = onto.search(&app.ontology_query);
        ui.label(format!(
            "{} matches for '{}'",
            hits.len(),
            app.ontology_query
        ));
        for h in &hits {
            ui.label(*h);
        }
        if let Some(focus) = &app.workspace.selection {
            let rels: Vec<&physis_ontology::RelDef> = onto.related(focus);
            if !rels.is_empty() {
                ui.separator();
                ui.label(format!("relations of {focus}:"));
                for r in &rels {
                    ui.label(format!("{r:?}"));
                }
            }
        }
    }
}

/// Scale tab: file/symbol → crate projection report for one canonical id,
/// measured against the live snapshot — lifted imports, precision/recall,
/// compression, exclusions. Enter `crate:dir` for a projection view.
pub fn scale(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Scale");
    ui.separator();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.scale_id)
                .hint_text("canonical id or crate:dir")
                .desired_width(320.0),
        );
        let id = app.scale_id.trim().to_string();
        if ui.button("report").clicked() && !id.is_empty() {
            if let Some(rt) = app.rt.as_ref() {
                app.scale_report = Some(crate::world::scale_report(&rt.snap, &id));
            }
        }
        if ui.button("focus").clicked() {
            if let Some(rt) = app.rt.as_ref() {
                if let Some(fid) = app.workspace.selection.clone() {
                    app.scale_id = fid.clone();
                    app.scale_report = Some(crate::world::scale_report(&rt.snap, &fid));
                }
            }
        }
    });
    if !app.scale_id.is_empty() && app.scale_report.is_none() {
        ui.label("enter an id and press report.");
    }
    if let Some(report) = &app.scale_report {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.monospace(report);
        });
    }
}

/// The engine launcher: one place to see whether the HTTP surface is up, and one
/// pair of buttons. Observation is explicit — a `refresh` you press, not a
/// connect attempt on every frame, because a 150 ms probe per frame is a stall
/// dressed as a status line.
pub fn engine_panel(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.label(egui::RichText::new("engine").strong());
    let status = app.engine.status.label();
    let port = app.engine.port();
    ui.horizontal(|ui| {
        ui.label("physis-service");
        ui.label(egui::RichText::new(status).monospace());
        ui.label(format!("port {port}"));
    });
    if !app.engine.note.is_empty() {
        ui.label(egui::RichText::new(app.engine.note.clone()).small().weak());
    }
    ui.horizontal(|ui| {
        let running = matches!(app.engine.status, crate::engine::Status::Running(_));
        let external = matches!(app.engine.status, crate::engine::Status::External(_));
        if ui
            .add_enabled(!running && !external, egui::Button::new("start"))
            .clicked()
        {
            let root = app.root().to_path_buf();
            app.engine.start(&root);
        }
        if ui.add_enabled(running, egui::Button::new("stop")).clicked() {
            app.engine.stop();
        }
        if ui.button("refresh").clicked() {
            app.engine.refresh();
        }
    });
    if matches!(app.engine.status, crate::engine::Status::External(_)) {
        ui.label(
            egui::RichText::new(
                "another process owns the port; stop it with `systemctl --user stop physis-engine`",
            )
            .small()
            .weak(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::checks_state;

    #[test]
    fn absent_data_is_not_agreement() {
        let (_, empty) = checks_state(false, 0);
        assert!(empty.contains("no world loaded"), "{empty}");
        assert!(!empty.contains("agrees"), "{empty}");
    }

    #[test]
    fn zero_violations_states_the_reasoning_mode() {
        let (heading, empty) = checks_state(true, 0);
        assert!(
            heading.contains("0 typed-relation violation(s)"),
            "{heading}"
        );
        assert!(empty.contains("no typed-relation violations"), "{empty}");
        assert!(empty.contains("reasoning:"), "{empty}");
    }

    #[test]
    fn memory_line_shows_stale_citations_and_hides_empty_ones() {
        let mut row = physis_runtime::RecallRow {
            seq: 7,
            at: "2026-11-05T00:00:00Z".into(),
            actor: "agent".into(),
            outcome: "success".into(),
            text: "fixed src/lib.rs".into(),
            age_days: 2,
            stale: vec![],
            supersedes: None,
            superseded_by: vec![],
            conflicts_with: vec![],
        };
        let clean = super::memory_line(&row);
        assert!(clean.contains("#7 success agent"), "{clean}");
        assert!(!clean.contains("STALE"), "{clean}");
        row.stale = vec!["src/gone.rs".into()];
        let stale = super::memory_line(&row);
        assert!(stale.contains("STALE src/gone.rs"), "{stale}");
    }

    #[test]
    fn a_nonempty_report_has_no_empty_state_text() {
        let (heading, empty) = checks_state(true, 3);
        assert!(
            heading.contains("3 typed-relation violation(s)"),
            "{heading}"
        );
        assert!(empty.is_empty(), "{empty}");
    }
}
