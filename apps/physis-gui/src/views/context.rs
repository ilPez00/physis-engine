use crate::app::GuiApp;
use eframe::egui;
use physis_runtime::facade::LensService;

/// Context tab: budgeted context compilation with per-object receipts.
pub fn context(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Context (hard-budget compile)");
    ui.separator();
    // Seed from the current selection the first time this tab is opened with
    // an empty box. The workbench already compiles a selection-driven packet
    // from the ribbon, so arriving here with an empty query while an object is
    // selected was a dead end that looked like the selection had been lost.
    if app.ctx_query.is_empty() {
        if let Some(id) = app.workspace.selection.clone() {
            app.ctx_query = id;
        }
    }
    ui.horizontal(|ui| {
        ui.text_edit_singleline(&mut app.ctx_query);
        ui.add(
            egui::DragValue::new(&mut app.ctx_budget)
                .range(1..=1_000_000)
                .speed(100)
                .prefix("budget "),
        );
        if ui.button("compile").clicked() {
            app.do_compile();
        }
    });
    ui.separator();
    if let Some(compiled) = &app.compiled {
        egui::ScrollArea::vertical().show(ui, |ui| render_compiled(ui, compiled));
    } else {
        ui.label("enter a query and budget, then press compile.");
    }
}

fn render_compiled(ui: &mut egui::Ui, compiled: &physis_search::CompiledContext) {
    let stats = &compiled.stats;
    ui.label("This is Physis's retrieval decision, not an explanation of a model's reasoning or proof of correctness.");
    ui.label("The list covers retrieved candidates, not the entire world. Coverage and freshness are not established here.");
    egui::Grid::new("context_stats")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("query");
            ui.label(&compiled.query);
            ui.end_row();
            ui.label("embedder");
            ui.label(format!(
                "{} (semantic: {})",
                compiled.embedder_label, compiled.embedder_semantic
            ));
            ui.end_row();
            ui.label("budget (estimated tokens)");
            ui.label(stats.budget.to_string());
            ui.end_row();
            ui.label("selected objects");
            ui.label(stats.selected_objects.to_string());
            ui.end_row();
            ui.label("selected tokens (estimated)");
            ui.label(stats.selected_tokens.to_string());
            ui.end_row();
            ui.label("candidate tokens (estimated)");
            ui.label(stats.candidate_tokens.to_string());
            ui.end_row();
            ui.label("utilization");
            ui.label(format!("{:.1}%", stats.utilization * 100.0));
            ui.end_row();
            ui.label("budget exclusions");
            ui.label(stats.truncated.to_string());
            ui.end_row();
            ui.label("strategies reported");
            ui.label(if stats.strategies.is_empty() {
                "none".to_string()
            } else {
                stats.strategies.join(", ")
            });
            ui.end_row();
        });

    ui.separator();
    ui.heading("Compiled text");
    ui.label("This is the compiler's text, not an agent handoff. A client may send different or additional data.");
    if compiled.assembled.is_empty() {
        ui.label("no text selected");
    } else {
        ui.monospace(&compiled.assembled);
    }

    ui.separator();
    if compiled.candidates.is_empty() {
        ui.label("no retrieved candidates");
        return;
    }
    for (selected, title) in [(true, "Included"), (false, "Omitted")] {
        let count = compiled
            .candidates
            .iter()
            .filter(|c| c.selected == selected)
            .count();
        ui.heading(format!("{title} ({count})"));
        for c in compiled
            .candidates
            .iter()
            .filter(|c| c.selected == selected)
        {
            ui.collapsing(
                format!(
                    "{} [{}] {} — {}",
                    c.id,
                    c.kind,
                    c.label,
                    candidate_reason(c)
                ),
                |ui| {
                    ui.label(format!("{} estimated tokens", c.tokens));
                    ui.label("Candidate body (not necessarily part of the compiled text):");
                    ui.monospace(&c.body);
                },
            );
        }
    }
}

fn candidate_reason(c: &physis_search::ContextCandidate) -> String {
    use physis_search::Reason;
    match &c.reason {
        Some(Reason::ExactMatch) => "exact match".into(),
        Some(Reason::Ranked { rank, fused_score }) if *rank == usize::MAX => {
            format!("rank unavailable (fused score {fused_score:.3})")
        }
        Some(Reason::Ranked { rank, fused_score }) => {
            format!("rank {rank} (fused score {fused_score:.3})")
        }
        Some(Reason::Neighbor { predicate }) => format!("neighbour via {predicate}"),
        Some(Reason::DuplicateOf { of }) => format!("duplicate of {of}"),
        Some(Reason::BudgetExceeded { needed, remaining }) => {
            format!("over budget (needs {needed}, {remaining} left)")
        }
        Some(Reason::WindowClosed { window }) => format!("outside window ({window})"),
        Some(Reason::Lifted {
            transition,
            support,
        }) => {
            format!("lifted {transition} (support {support})")
        }
        Some(Reason::RepresentedBy { id }) => format!("represented by {id}"),
        Some(Reason::PatternRepresented { support }) => {
            format!("compressed pattern (support {support})")
        }
        Some(Reason::CacheHit {
            deps_ok,
            similarity,
        }) => {
            format!("cache hit (dependencies checked: {deps_ok}, similarity {similarity:.3})")
        }
        Some(Reason::CacheInvalidated {
            changed,
            similarity,
        }) => {
            format!(
                "cache invalidated (changed: {}, similarity {similarity:.3})",
                changed.join(", ")
            )
        }
        None => "reason not recorded".into(),
    }
}

/// The right-hand context panel: what is focused, what it touches, and the
/// sub-surfaces spawned inside it. The panel exists on every tab, so the
/// object you are working on never leaves the screen.
pub fn context_panel(ui: &mut egui::Ui, app: &mut GuiApp) {
    use crate::app::SpawnKind;
    // The selection-bound packet stays beside the object it was compiled for;
    // its scope is part of the line, so a stale result is visibly stale.
    if let Some(line) = app.workbench_line() {
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::theme::muted("workbench"));
            ui.label(line);
        });
    }
    if crate::theme::small_btn(ui, "Compile context")
        .on_hover_text("bounded packet for the selected object; opens the results dock")
        .clicked()
        && app.compile_selected_context()
    {
        app.wb_dock_open = true;
    }
    // ── fleet: configured aion nodes (not world entities) ──────────────
    let nodes = app.fleet.clone();
    let statuses = app.fleet_status.clone();
    if app.tab == crate::app::Tab::Fleet
        || app
            .focus
            .as_deref()
            .is_some_and(|id| id.starts_with("fleet:"))
    {
        if nodes.is_empty() {
            // Empty fleet is one quiet line, not a section that eats the rail.
            ui.horizontal(|ui| {
                ui.label(crate::theme::muted("fleet: none configured"));
                if crate::theme::small_btn(ui, "refresh")
                    .on_hover_text("reload .physis/aion-nodes.json (no network)")
                    .clicked()
                {
                    app.refresh_fleet();
                }
            });
            if let Some(err) = app.fleet_error.clone() {
                ui.colored_label(crate::theme::DANGER, err);
            }
        } else {
            crate::theme::section_head(ui, "fleet", crate::theme::KIND_MACHINE);
            if let Some(err) = app.fleet_error.clone() {
                ui.colored_label(crate::theme::DANGER, err);
            }
            for node in &nodes {
                let id = format!("fleet:{}", node.id);
                let dot = match statuses.get(&node.id) {
                    Some(s) if s.is_live() => "●",
                    Some(_) => "○",
                    None => "·",
                };
                let selected = app.workspace.selection.as_deref() == Some(id.as_str());
                let label = format!("{dot} {}  {}", node.id, physis_fleet::addr_of(node));
                if ui.selectable_label(selected, label).clicked() {
                    app.focus_fleet(&node.id);
                }
            }
            if crate::theme::small_btn(ui, "refresh fleet")
                .on_hover_text("reload .physis/aion-nodes.json (no network)")
                .clicked()
            {
                app.refresh_fleet();
            }
        }
        ui.add_space(6.0);
    }

    crate::theme::section_head(ui, "context", crate::theme::ACCENT);
    ui.add_space(2.0);

    let focus = app
        .workspace
        .selection
        .clone()
        .or_else(|| app.focus.clone());
    match focus {
        // A fleet focus never resolves against the snapshot.
        Some(ref id) if id.starts_with("fleet:") => {
            let nid = id.trim_start_matches("fleet:").to_string();
            match nodes.iter().find(|n| n.id == nid) {
                Some(node) => {
                    ui.label(crate::theme::mono(&format!("fleet:{}", node.id)));
                    ui.label(crate::theme::muted(&format!(
                        "aion node · {}",
                        physis_fleet::addr_of(node)
                    )));
                    match statuses.get(&nid) {
                        Some(st) if st.is_live() => {
                            ui.colored_label(crate::theme::SUCCESS, "live");
                            if let Some(h) = &st.hostname {
                                ui.label(crate::theme::muted(&format!("hostname {h}")));
                            }
                            if st.tasks.is_empty() {
                                ui.label(crate::theme::muted("no running tasks reported"));
                            } else {
                                ui.label(crate::theme::muted(&format!(
                                    "{} running task(s)",
                                    st.tasks.len()
                                )));
                                for task in &st.tasks {
                                    ui.label(crate::theme::muted(&format!("  ▶ {task}")));
                                }
                            }
                        }
                        Some(st) => {
                            ui.colored_label(crate::theme::DANGER, &st.state);
                        }
                        None => {
                            ui.label(crate::theme::muted(
                                "not probed yet — probe asks the node for /status",
                            ));
                        }
                    }
                    if ui.button("probe /status").clicked() {
                        app.probe_node(&nid);
                    }
                }
                None => {
                    ui.label(crate::theme::muted("that node is no longer configured"));
                }
            }
        }
        Some(id) => {
            let (kind, label, evidence) = app
                .rt
                .as_ref()
                .and_then(|rt| rt.snap.entities.get(&id))
                .map(|e| (e.kind.clone(), e.label.clone(), e.evidence.clone()))
                .unwrap_or_else(|| ("unknown".into(), id.clone(), Vec::new()));
            ui.label(crate::theme::mono(&id));
            ui.label(crate::theme::muted(&format!(
                "{kind} · {label} · {} observation(s)",
                evidence.len()
            )));
            // Blast radius: what calls it, what covers it.
            if let Some(rt) = app.rt.as_ref() {
                let b = crate::world::blast(&rt.snap, &id);
                ui.label(crate::theme::muted(&format!(
                    "callers {} · tests {}",
                    b.callers, b.tests
                )));
                for caller in &b.top {
                    ui.label(crate::theme::muted(&format!("  ↳ {caller}")));
                }
                // Dependencies (depends_on) from the engine.
                let deps = rt.engine().depends_on(&id);
                if !deps.is_empty() {
                    ui.label(crate::theme::muted("depends on:"));
                    for d in deps.iter().take(8) {
                        ui.label(crate::theme::muted(&format!("  → {d}")));
                    }
                }
                let used = rt.engine().used_by(&id);
                if !used.is_empty() && used.len() > b.top.len() {
                    ui.label(crate::theme::muted(&format!("used by: {}", used.len())));
                }
                // Verification (symbols only): per-leg proof status.
                if id.starts_with("symbol:") {
                    let v = rt.verify(&id);
                    ui.label(crate::theme::muted("verification:"));
                    for line in v.render() {
                        ui.label(crate::theme::muted(&format!("  {line}")));
                    }
                }
            }
            // Provenance: observations backing this entity.
            if let Some(rt) = app.rt.as_ref() {
                let obs: Vec<&physis_kernel::Observation> = rt
                    .snap
                    .observations
                    .iter()
                    .filter(|o| evidence.contains(&o.seq))
                    .collect();
                if !obs.is_empty() {
                    ui.add_space(2.0);
                    ui.label(crate::theme::muted("provenance:"));
                    for o in obs.iter().take(6) {
                        ui.label(crate::theme::muted(&format!("  #{} {}", o.seq, o.subject)));
                    }
                }
                // Incident relations.
                let rels: Vec<&physis_kernel::Relation> = rt
                    .snap
                    .edges
                    .iter()
                    .filter(|r| r.source.0 == id || r.target.0 == id)
                    .collect();
                if !rels.is_empty() {
                    ui.add_space(2.0);
                    ui.label(crate::theme::muted(&format!("relations: {}", rels.len())));
                    for r in rels.iter().take(8) {
                        let other = if r.source.0 == id {
                            &r.target.0
                        } else {
                            &r.source.0
                        };
                        ui.label(crate::theme::muted(&format!(
                            "  {:?} {}",
                            r.predicate, other
                        )));
                    }
                }
            }
            ui.add_space(4.0);
            // Actions: everything the command verbs do, reachable by mouse.
            ui.horizontal_wrapped(|ui| {
                if ui.button("spawn context").clicked() {
                    app.spawn(SpawnKind::Context, &id, "");
                }
                if ui.button("spawn agent").clicked() {
                    app.ask_agent_about(&id);
                }
                if ui.button("spawn cell").clicked() {
                    app.spawn(SpawnKind::Cell, &id, "");
                }
                if ui.button("pin").clicked() {
                    app.pin_focus();
                }
                if ui.button("source").clicked() {
                    app.jump_to_source(&id);
                }
            });
        }
        None => {
            // Nothing is selected yet: show the canvas root so the rail is
            // never an empty slab. Cheap — identity only, no edge scan.
            let root = app
                .graph
                .auto_root_cache
                .as_ref()
                .and_then(|(_, r)| r.clone())
                .or_else(|| app.graph.root.clone());
            match root {
                Some(id) => {
                    let ident = app
                        .rt
                        .as_ref()
                        .and_then(|rt| rt.snap.entities.get(&id))
                        .map(|e| (e.kind.clone(), e.label.clone()));
                    ui.label(crate::theme::muted("canvas root"));
                    ui.label(crate::theme::mono(&id));
                    if let Some((kind, label)) = ident {
                        ui.label(crate::theme::muted(&format!("{kind} · {label}")));
                    }
                    ui.label(crate::theme::muted("select a node to inspect it"));
                }
                None => {
                    crate::theme::empty_state(
                        ui,
                        "nothing focused",
                        Some("click a node in the graph"),
                    );
                }
            }
        }
    }

    // Spawned sub-surfaces.
    if !app.spawned.is_empty() {
        ui.add_space(6.0);
        crate::theme::section_head(ui, "spawned", crate::theme::SUCCESS);
    }
    for index in 0..app.spawned.len() {
        let (kind, id, task) = {
            let s = &app.spawned[index];
            (s.kind, s.id.clone(), s.task.clone())
        };
        ui.add_space(4.0);
        egui::Frame::group(ui.style())
            .fill(crate::theme::RAISED)
            .stroke(egui::Stroke::new(1.0, crate::theme::LINE))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(crate::theme::accent(kind.label()));
                    ui.label(crate::theme::mono(&id));
                    if crate::theme::small_btn(ui, "✕").on_hover_text("close this spawn").clicked() {
                        app.unspawn(index);
                    }
                });
                match kind {
                    SpawnKind::Context => {
                        ui.label(crate::theme::muted(
                            "compile a context packet for this object; the agent handoff is separate",
                        ));
                        if ui.button("compile").clicked() {
                            app.compile_context_for(&id);
                        }
                        if app.ctx_query == id {
                            if let Some(packet) = &app.compiled {
                                ui.separator();
                                ui.label(crate::theme::muted(&format!(
                                    "{} candidate(s) · {} token(s) · {}",
                                    packet.candidates.len(),
                                    packet.assembled_tokens,
                                    packet.embedder_label
                                )));
                            }
                        }
                    }
                    SpawnKind::Agent => {
                        ui.label(crate::theme::muted(&task));
                        ui.horizontal(|ui| {
                            if ui.button("preview").clicked() {
                                let preview = app
                                    .rt
                                    .as_ref()
                                    .map(|rt| {
                                        crate::agent::agent_preview(
                                            rt,
                                            &id,
                                            &task,
                                            app.ctx_budget,
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        "world not loaded — observe first".to_string()
                                    });
                                app.set_status(preview.clone());
                                if let Some(s) = app.spawned.get_mut(index) {
                                    s.task = task.clone();
                                }
                            }
                            if ui.button("launch").clicked() {
                                let ack = app.spawn_agent(&id, &task);
                                app.set_status(ack);
                            }
                        });
                    }
                    SpawnKind::Cell => {
                        let state = app
                            .rt
                            .as_ref()
                            .map(|rt| {
                                crate::world::ref_state(rt, None, &id).to_string()
                            })
                            .unwrap_or_else(|| "UNKNOWN".to_string());
                        ui.label(crate::theme::muted(&format!(
                            "notebook cell · {state}"
                        )));
                        if ui.button("pin").clicked() {
                            app.pin_focus();
                        }
                    }
                }
            });
    }
}

#[cfg(test)]
mod context_review_tests {
    use super::*;
    use physis_search::{CompileConfig, ContextCandidate, Reason};

    fn candidate(id: &str, selected: bool, reason: Option<Reason>) -> ContextCandidate {
        ContextCandidate {
            id: id.into(),
            kind: "file".into(),
            label: id.into(),
            body: format!("unassembled body of {id}"),
            tokens: 8,
            score_lexical: None,
            score_structural: None,
            score_semantic: None,
            score_exact: selected,
            fused_rank: None,
            fused_score: None,
            selected,
            reason,
        }
    }

    fn empty_packet() -> physis_search::CompiledContext {
        let snap = physis_query::Snapshot::default();
        physis_search::compile_context(
            &snap,
            &physis_query::QueryEngine::new(&snap),
            "question",
            None,
            &CompileConfig::default(),
        )
    }

    fn rendered_text(packet: &physis_search::CompiledContext) -> String {
        fn collect(shape: &egui::Shape, text: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => text.push(t.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, text);
                    }
                }
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 3000.0),
            )),
            ..Default::default()
        };
        let output = egui::Context::default().run_ui(input, |ui| render_compiled(ui, packet));
        let mut text = Vec::new();
        for shape in &output.shapes {
            collect(&shape.shape, &mut text);
        }
        output.drop_without_applying_deltas();
        text.join("\n")
    }

    #[test]
    fn review_renders_exact_packet_and_explains_recorded_omissions() {
        let mut packet = empty_packet();
        packet.assembled = "[file] file:included: compiled label".into();
        packet.candidates = vec![
            candidate("file:included", true, Some(Reason::ExactMatch)),
            candidate(
                "file:budget",
                false,
                Some(Reason::BudgetExceeded {
                    needed: 8,
                    remaining: 2,
                }),
            ),
            candidate("file:unknown", false, None),
        ];
        let text = rendered_text(&packet);
        for expected in [
            "Included (1)",
            "Omitted (2)",
            "[file] file:included: compiled label",
            "file:included",
            "exact match",
            "file:budget",
            "needs 8",
            "2 left",
            "file:unknown",
            "reason not recorded",
            "retrieved candidates",
            "not an explanation of a model",
            "not an agent handoff",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
        assert!(
            !text.contains("unassembled body of file:included"),
            "candidate body must not be presented as the assembled packet"
        );
    }

    #[test]
    fn review_renders_empty_packet_without_claiming_complete_coverage() {
        let text = rendered_text(&empty_packet());
        assert!(text.contains("no text selected"), "{text}");
        assert!(text.contains("no retrieved candidates"), "{text}");
        assert!(text.contains("not the entire world"), "{text}");
    }

    #[test]
    fn review_renders_real_compiler_selection_and_budget_exclusion() {
        let observation = physis_kernel::Observation::new("fs", "file:src/example.rs");
        let snap = physis_query::build_snapshot(&[observation], None, None);
        let engine = physis_query::QueryEngine::new(&snap);
        let compile = |budget| {
            physis_search::compile_context(
                &snap,
                &engine,
                "file:src/example.rs",
                None,
                &CompileConfig {
                    budget,
                    ..Default::default()
                },
            )
        };

        let included = compile(100);
        assert!(!included.assembled.is_empty());
        let text = rendered_text(&included);
        assert!(text.contains(&included.assembled), "{text}");
        assert!(text.contains("exact match"), "{text}");

        let omitted = compile(1);
        assert!(omitted.assembled.is_empty());
        let text = rendered_text(&omitted);
        assert!(text.contains("file:src/example.rs"), "{text}");
        assert!(text.contains("over budget"), "{text}");
        assert!(text.contains("no text selected"), "{text}");
    }
}
