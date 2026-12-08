use crate::app::GuiApp;
use crate::app::Tab;
use eframe::egui;

/// The most recently observed files, newest first — the editor's open list.
/// Pure, so the ordering is testable without a GUI.
pub(crate) fn recent_files(snap: &physis_query::Snapshot, limit: usize) -> Vec<String> {
    let mut files: Vec<(u64, String)> = snap
        .entities
        .values()
        .filter(|e| e.kind == "file")
        .map(|e| {
            (
                e.evidence.iter().max().copied().unwrap_or(0),
                e.id.0.clone(),
            )
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    files.into_iter().take(limit).map(|(_, id)| id).collect()
}

/// Editor tab strip label: the id without its `file:`/`symbol:` prefix, so a
/// symbol buffer reads `src/lib.rs::beta` and a file buffer `src/lib.rs`. Two
/// buffers of one file stay distinguishable, which is the whole point of
/// keying tabs by scope rather than by path.
pub(crate) fn tab_label(id: &str) -> String {
    id.strip_prefix("file:")
        .or_else(|| id.strip_prefix("symbol:"))
        .unwrap_or(id)
        .to_string()
}

/// Which canonical write path a save will take. Named in the status line and
/// the receipt, because the two paths have different blast radii.
pub(crate) fn write_path(scope: Option<&physis_editor::EditScope>) -> &'static str {
    match scope {
        Some(physis_editor::EditScope::Symbol { .. }) => "write_symbol",
        _ => "write_object",
    }
}

/// BTreeMap keys keep the picker ordered by path then name, with no second index.
fn symbol_candidates(snap: &physis_query::Snapshot, focus: Option<&str>) -> Vec<String> {
    let orig_focus = focus.map(|id| snap.original_id(id));
    let rel = orig_focus.and_then(|orig| {
        orig.strip_prefix("file:").or_else(|| {
            orig.strip_prefix("symbol:")
                .and_then(|s| s.rsplit_once("::").map(|(path, _)| path))
        })
    });
    let prefix = rel.map(|path| format!("symbol:{path}::"));
    snap.entities
        .keys()
        .filter(|id| {
            // Match on originals (handles carry no `symbol:` prefix);
            // return current ids.
            let oid = snap.original_id(id);
            oid.starts_with("symbol:") && prefix.as_ref().is_none_or(|p| oid.starts_with(p))
        })
        .cloned()
        .collect()
}

/// Editor tab: open a `file:` object, edit the text, write through the
/// canonical path (2-press: stage, then confirm). The machine's view of the
/// same file — live state, symbols, relation edges — sits beside the buffer,
/// and a successful write re-observes the tree so the graph and the notebook
/// markers see the change immediately. No path here bypasses
/// `physis_editor::Editor::stage_or_save` → `Runtime::write_object`.
pub fn editor(ui: &mut egui::Ui, app: &mut GuiApp) {
    // The mind-reading touch: an empty editor opens what the machine is
    // already pointing at. One click less, and never a wrong file — the
    // focus is an object the user chose.
    if app.eds.is_empty() {
        if let Some(id) = app.workspace.selection.clone() {
            if id.starts_with("file:") || id.starts_with("symbol:") {
                open_editor(app, &id);
            }
        }
    }
    ui.heading("Editor");
    ui.separator();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.ed_open_input)
                .hint_text("file:path/to/file.rs")
                .desired_width(320.0),
        );
        let input = app.ed_open_input.trim().to_string();
        if ui
            .add_enabled(!input.is_empty(), egui::Button::new("open"))
            .clicked()
        {
            open_editor(app, &input);
        }
        let focus = app.workspace.selection.clone();
        if ui
            .add_enabled(focus.is_some(), egui::Button::new("open focus"))
            .clicked()
        {
            if let Some(id) = focus {
                open_editor(app, &id);
            }
        }
    });
    // The tab strip: every open file, the front one marked, each closable.
    let tabs = app.ed_tabs();
    if !tabs.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for (i, id) in tabs.iter().enumerate() {
                let front = i == app.ed_active;
                let label = if front {
                    crate::theme::accent(&tab_label(id))
                } else {
                    egui::RichText::new(tab_label(id)).color(crate::theme::INK_SOFT)
                };
                if ui
                    .add(egui::Button::new(label))
                    .on_hover_text(format!(
                        "scope: {id}; saves via {}",
                        if id.starts_with("symbol:") {
                            "Runtime::write_symbol"
                        } else {
                            "Runtime::write_object"
                        }
                    ))
                    .clicked()
                {
                    app.ed_active = i;
                }
                if crate::theme::small_btn(ui, "✕").clicked() {
                    app.ed_close(i);
                }
            }
        });
        ui.separator();
    }
    // Symbol picker: what this open buffer's file already defines, click to
    // open one (the world snapshot is the only source; no second index).
    let candidates = app
        .rt
        .as_ref()
        .map(|rt| symbol_candidates(&rt.snap, app.workspace.selection.as_deref()))
        .unwrap_or_default();
    if !candidates.is_empty() {
        ui.separator();
        crate::theme::section_head(ui, "symbols", crate::theme::ACCENT);
        ui.label(crate::theme::muted("click to open"));
        egui::ScrollArea::vertical()
            .id_salt("symbol-picker")
            .max_height(120.0)
            .show(ui, |ui| {
                for id in &candidates {
                    if ui.selectable_label(false, id).clicked() {
                        open_editor(app, id);
                    }
                }
            });
    }
    if !app.eds.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("find:");
            let find_response = ui.add(
                egui::TextEdit::singleline(&mut app.ed_find_query)
                    .hint_text("find text")
                    .desired_width(200.0),
            );
            if find_response.changed() {
                app.find_next();
            }
            if ui.button("next").clicked() {
                app.find_next();
            }
            if ui.button("prev").clicked() {
                app.find_prev();
            }
            if !app.ed_find_matches.is_empty() {
                ui.label(format!(
                    "{}/{}",
                    app.ed_find_index.saturating_add(1),
                    app.ed_find_matches.len()
                ));
            }
            ui.label("replace:");
            ui.add(
                egui::TextEdit::singleline(&mut app.ed_find_replace)
                    .hint_text("replace text")
                    .desired_width(200.0),
            );
            if ui.button("replace all").clicked() {
                app.replace_all();
            }
        });
    }
    if !app.ed_open_status.is_empty() {
        ui.label(&app.ed_open_status);
    }
    let Some(ed) = app.eds.get(app.ed_active) else {
        ui.separator();
        ui.label(
            "open a `file:` or `symbol:` object to edit it — the write goes through \
             Runtime::write_object (file) or Runtime::write_symbol (symbol) \
             (stage, then confirm).",
        );
        ui.add_space(6.0);
        crate::theme::section_head(ui, "recent files", crate::theme::ACCENT);
        let recents = app
            .rt
            .as_ref()
            .map(|rt| recent_files(&rt.snap, 12))
            .unwrap_or_default();
        if recents.is_empty() {
            // `rt` is None when the world could not be loaded at all, which is
            // not the same state as a world with nothing observed in it.
            let msg = if app.rt.is_none() {
                "no runtime loaded — nothing was observed"
            } else {
                "none observed yet"
            };
            ui.label(crate::theme::muted(msg));
        }
        for id in recents {
            if ui
                .add(egui::Label::new(crate::theme::mono(&id)).sense(egui::Sense::click()))
                .on_hover_text("open in the editor")
                .clicked()
            {
                open_editor(app, &id);
            }
        }
        return;
    };
    let id = ed.id.clone().unwrap_or_default();
    let (dirty, confirm) = (ed.dirty, ed.confirm);
    // Which path a save takes. The two paths have different blast radii, so
    // the surface never leaves it to be inferred. Computed before the closure
    // below so the editor borrow does not cross `app`.
    let saving_path = write_path(ed.scope.as_ref());
    let insert = app.editor_insert;
    ui.horizontal(|ui| {
        ui.monospace(&id);
        ui.label(crate::theme::muted(&format!("saves via {saving_path}")));
        if dirty {
            ui.label(egui::RichText::new("dirty ●").color(crate::theme::DANGER));
        } else {
            ui.label(egui::RichText::new("clean").color(crate::theme::SUCCESS));
        }
        ui.separator();
        if confirm {
            ui.label(egui::RichText::new("write staged").color(crate::theme::WARN));
        } else {
            ui.label("local edits");
        }
        ui.separator();
        if insert {
            ui.label(crate::theme::accent("INSERT"));
        } else {
            ui.label(crate::theme::muted("NORMAL"));
        }
        ui.separator();
        // The context budget this file's packets use (mouse path for the
        // compile/agent verbs, same switch the notebook cells carry).
        let budget = app.budget_for(&id);
        if ui
            .button(if budget == 0 {
                "ctx off".to_string()
            } else {
                format!("ctx {budget}")
            })
            .on_hover_text("context budget for this file: lean → full → off")
            .clicked()
        {
            app.cycle_budget(&id);
        }
    });
    ui.horizontal(|ui| {
        if insert {
            if ui.button("Esc → normal").clicked() {
                app.editor_insert = false;
            }
        } else {
            if ui.button("i → insert").clicked() {
                app.editor_insert = true;
            }
        }
        ui.label("stage · write · diff · reload · discard · h/j/k/l scroll");
    });
    let root = app.root().to_path_buf();
    let mut reobserve = false;
    let mut pick: Option<String> = None;

    // Mode keys are only meaningful when a text field does NOT have focus,
    // so typing `i` in the find box (or anywhere) never enters Insert mode.
    let typing_elsewhere = ui.memory(|m| m.focused().is_some());
    let key_i = !typing_elsewhere && ui.input(|i| i.key_pressed(egui::Key::I));
    let key_esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    // The editor borrow spans the widgets below, so the receipt travels out
    // through a local cell instead of touching `app` inside it.
    let action_receipt: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    ui.columns(2, |cols| {
        // Left: the buffer and the write actions.
        if let Some(ed) = app.eds.get_mut(app.ed_active) {
            let line_count = ed.buffer.lines().count();
            let line_numbers_text: String = (1..=line_count)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            cols[0].columns(2, |inner| {
                // Line numbers column — right-aligned, read-only, same row count as buffer.
                egui::ScrollArea::vertical()
                    .max_height(f32::INFINITY)
                    .show(&mut inner[0], |ui| {
                        ui.monospace(&line_numbers_text);
                    });
                if insert {
                    let response = inner[1].add(
                        egui::TextEdit::multiline(&mut ed.buffer)
                            .code_editor()
                            .desired_rows(26)
                            .desired_width(f32::INFINITY),
                    );
                    if response.changed() {
                        ed.dirty = ed.buffer != ed.original;
                        ed.confirm = false;
                        ed.diff_preview = None;
                    }
                    // Esc leaves Insert mode only while the buffer itself is
                    // focused (Esc in the find box must not yank the mode).
                    if key_esc && response.has_focus() {
                        app.editor_insert = false;
                    }
                } else {
                    // NORMAL mode: read view with G7 token colors (keywords,
                    // strings, comments, numbers) over the plain monospace color.
                    egui::ScrollArea::vertical().max_height(f32::INFINITY).show(
                        &mut inner[1],
                        |ui| {
                            ui.label(crate::highlight::layout_job(&ed.buffer));
                        },
                    );
                    if key_i {
                        app.editor_insert = true;
                    }
                }
            });
            cols[0].horizontal(|ui| {
                // Blast radius at the moment of commit: the staged state must
                // say what the write can reach, not only that it is staged.
                if ed.confirm && ed.dirty {
                    if let Some(rt) = app.rt.as_ref() {
                        let rows = blast_radius(&rt.snap.edges, &id);
                        let colour = if rows.is_empty() {
                            crate::theme::SUCCESS
                        } else {
                            crate::theme::WARN
                        };
                        let label = format!("blast radius: {} incoming", rows.len());
                        let top = rows
                            .iter()
                            .take(6)
                            .map(|(p, s)| format!("{p}  ← {s}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.label(egui::RichText::new(label).color(colour))
                            .on_hover_text(if top.is_empty() {
                                "no observed dependents for this object".to_string()
                            } else {
                                format!("{top}\n(staged — nothing written yet)")
                            });
                    }
                }
                let save_label = if ed.confirm {
                    "confirm write"
                } else {
                    "stage write"
                };
                if ui
                    .add_enabled(ed.dirty, egui::Button::new(save_label))
                    .clicked()
                {
                    if let Some(rt) = app.rt.as_ref() {
                        let write_path = write_path(ed.scope.as_ref());
                        let (note, receipt) = ed.stage_or_save(&root, rt);
                        match receipt {
                            // S17: the status line names the action *and* its
                            // receipt — the engine's own numbers, not a vibe.
                            Some(r) => {
                                *action_receipt.borrow_mut() = Some(format!(
                                    "wrote {id} via {write_path} · {} bytes · +{} −{} symbols · +{} observation(s) · rev {}",
                                    r.bytes_written,
                                    r.added_symbols.len(),
                                    r.removed_symbols.len(),
                                    r.observations_added,
                                    r.new_revision.as_deref().unwrap_or("(none)")
                                ));
                                reobserve = true;
                            }
                            None => {
                                // Staged, not written: the engine says so.
                                *action_receipt.borrow_mut() = Some(note);
                            }
                        }
                    }
                }
                if ui.button("diff").clicked() {
                    let (added, removed, preview) = ed.diff();
                    ed.diff_preview = Some(format!("+{added}/-{removed}\n{preview}"));
                }
                if ui.button("reload").clicked() {
                    ed.reload(&root);
                }
                if ui.button("discard").clicked() {
                    ed.discard();
                }
            });
            if !ed.status.is_empty() {
                cols[0].label(&ed.status);
            }
            if let Some(preview) = &ed.diff_preview {
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(&mut cols[0], |ui| {
                        ui.monospace(preview);
                    });
            }
        }

        // Right: what the machine knows about this file right now.
        let ctx = {
            let Some(rt) = app.rt.as_ref() else { return };
            crate::world::file_context(rt, &id)
        };
        cols[1].label("machine view");
        cols[1].separator();
        cols[1].label(&ctx.state);
        cols[1].separator();
        cols[1].label(format!("symbols defined ({})", ctx.symbols.len()));
        for s in ctx.symbols.iter().take(20) {
            cols[1].label(s);
        }
        if ctx.symbols.len() > 20 {
            cols[1].label(format!("… {} more", ctx.symbols.len() - 20));
        }
        cols[1].separator();
        cols[1].label(format!("depends on ({})", ctx.outgoing.len()));
        for (predicate, other) in ctx.outgoing.iter().take(15) {
            if cols[1]
                .selectable_label(false, format!("{predicate}  {other}"))
                .clicked()
            {
                pick = Some(other.clone());
            }
        }
        if ctx.outgoing.len() > 15 {
            cols[1].label(format!("… {} more", ctx.outgoing.len() - 15));
        }
        cols[1].separator();
        cols[1].label(format!("depended on by ({})", ctx.incoming.len()));
        for (predicate, other) in ctx.incoming.iter().take(15) {
            if cols[1]
                .selectable_label(false, format!("{predicate}  {other}"))
                .clicked()
            {
                pick = Some(other.clone());
            }
        }
        if ctx.incoming.len() > 15 {
            cols[1].label(format!("… {} more", ctx.incoming.len() - 15));
        }
        cols[1].separator();
        if cols[1].button("compile context for this file").clicked() {
            app.ctx_query = id.clone();
            app.do_compile();
        }
        if let Some(compiled) = app.compiled.as_ref().filter(|c| c.query == id) {
            cols[1].label(format!(
                "compiled: {}/{} objects · {}/{} tokens",
                compiled.stats.selected_objects,
                compiled.stats.candidate_objects,
                compiled.stats.selected_tokens,
                compiled.stats.budget
            ));
        }
    });

    if let Some(id) = pick {
        app.set_focus(id);
    }
    // The status line names the last action and its receipt (S17).
    if let Some(msg) = action_receipt.borrow_mut().take() {
        app.set_status(msg);
    }
    if reobserve {
        app.do_observe();
    }
}

pub(crate) fn open_editor(app: &mut GuiApp, id: &str) {
    if app.ed_open(id) {
        app.tab = Tab::Editor;
    }
}

/// Incoming edges that make an edit to `id` consequential. DEFINES/OWNED_BY
/// are containment, not impact, and are deliberately excluded.
pub(crate) fn blast_radius(edges: &[physis_kernel::Relation], id: &str) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = edges
        .iter()
        .filter(|r| r.target.0 == id)
        .filter_map(|r| match r.predicate.as_str() {
            p @ ("CALLS" | "MAY_CALL" | "IMPORTS" | "DEPENDS_ON") => {
                Some((p.to_string(), r.source.0.clone()))
            }
            _ => None,
        })
        .collect();
    rows.sort();
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};

    #[test]
    fn symbol_picker_scopes_focus_and_lists_the_world_without_a_buffer() {
        let mut snap = physis_query::Snapshot::default();
        for id in [
            "symbol:z.rs::zeta",
            "symbol:a.rs::beta",
            "symbol:a.rs::alpha",
            "file:a.rs",
            "test:a.rs::a_test",
        ] {
            snap.entities.insert(
                id.into(),
                physis_query::Entity {
                    id: EntityId(id.into()),
                    kind: id.split(':').next().unwrap().into(),
                    label: id.into(),
                    evidence: vec![],
                },
            );
        }
        let focused = vec!["symbol:a.rs::alpha", "symbol:a.rs::beta"];
        assert_eq!(symbol_candidates(&snap, Some("file:a.rs")), focused);
        assert_eq!(
            symbol_candidates(&snap, Some("symbol:a.rs::alpha")),
            focused
        );
        assert_eq!(
            symbol_candidates(&snap, None),
            vec![
                "symbol:a.rs::alpha",
                "symbol:a.rs::beta",
                "symbol:z.rs::zeta"
            ]
        );
        assert!(symbol_candidates(&snap, Some("file:missing.rs")).is_empty());
    }

    fn rel(src: &str, p: RelationType, dst: &str) -> Relation {
        Relation {
            source: EntityId(src.to_string()),
            predicate: p,
            target: EntityId(dst.to_string()),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    #[test]
    fn blast_radius_counts_impact_and_ignores_containment() {
        let id = "file:a.rs";
        let edges = vec![
            rel("symbol:x", RelationType::Calls, id),
            rel("package:p", RelationType::DependsOn, id),
            rel("file:b.rs", RelationType::Imports, id),
            rel("file:a.rs", RelationType::Defines, id), // containment: excluded
            rel(id, RelationType::Calls, "symbol:y"),    // outgoing: excluded
        ];
        let rows = blast_radius(&edges, id);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|(p, s)| p != "DEFINES" && s != id));
        assert_eq!(rows[0].0, "CALLS"); // sorted: CALLS < DEPENDS_ON < IMPORTS
    }

    #[test]
    fn blast_radius_is_empty_for_an_isolated_object() {
        assert!(blast_radius(&[], "file:none.rs").is_empty());
    }

    #[test]
    fn tab_label_states_the_scope() {
        // Two buffers of one file must not read the same in the strip.
        assert_eq!(tab_label("file:src/lib.rs"), "src/lib.rs");
        assert_eq!(tab_label("symbol:src/lib.rs::beta"), "src/lib.rs::beta");
        assert!(!tab_label("file:src/lib.rs").contains("::"));
        assert!(tab_label("symbol:src/lib.rs::beta").contains("::"));
        assert_eq!(tab_label("weird:id"), "weird:id");
    }

    #[test]
    fn status_names_the_write_path() {
        use physis_editor::EditScope;
        let file = EditScope::File {
            rel: std::path::PathBuf::from("src/lib.rs"),
        };
        let symbol = EditScope::Symbol {
            rel: std::path::PathBuf::from("src/lib.rs"),
            name: "beta".into(),
        };
        assert_eq!(write_path(Some(&file)), "write_object");
        assert_eq!(write_path(Some(&symbol)), "write_symbol");
        // Nothing open: the file path is the historical default.
        assert_eq!(write_path(None), "write_object");
    }
}
