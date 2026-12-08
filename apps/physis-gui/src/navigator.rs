//! World navigator: a hierarchical projection of the same world, not a
//! separate database. Files group by directory; symbols appear under the
//! selected file; machines, notebooks and tasks sit alongside. Clicking sets
//! the shared selection, so the canvas and inspector follow.
//!
//! The file/symbol tree is built in one pass over the snapshot and cached by
//! snapshot identity, so a 100k-entity world does not rebuild it every frame.

use crate::app::GuiApp;
use eframe::egui;
use physis_runtime::Runtime;
use std::collections::BTreeMap;

struct FileEntry {
    id: String,
    name: String,
    syms: Vec<(String, String)>,
}

/// The derived tree, cached by snapshot pointer in `GuiApp`.
pub(crate) struct NavigatorTree {
    dirs: BTreeMap<String, Vec<FileEntry>>,
}

/// Is this file entity part of the tree the navigator was opened on?
///
/// Scope to the active tree: drop entities from foreign roots (absolute paths)
/// and build/vendor artifacts. The store is shared across observations, so the
/// navigator must not list another repository's `target/debug` as this
/// project's.
fn in_scope(rel: &str) -> bool {
    !(rel.starts_with('/')
        || rel.starts_with("..")
        || rel.starts_with('.')
        || rel.contains("/.")
        || rel.starts_with("target/")
        || rel.contains("/target/")
        || rel.contains("/node_modules/")
        || rel.starts_with("node_modules/")
        || rel.starts_with("dist/")
        || rel.contains("/dist/"))
}

impl NavigatorTree {
    /// One pass: classify every entity as a file or a symbol/test of a file.
    pub(crate) fn build(rt: &Runtime) -> Self {
        let mut file_rels: Vec<String> = Vec::new();
        let mut syms_by_file: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for id in rt.snap.entities.keys() {
            // Classify by the ORIGINAL id: under opaque renaming the
            // keys are handles and the tree would build empty.
            let orig = rt.snap.original_id(id);
            if let Some(rel) = orig.strip_prefix("file:") {
                file_rels.push(rel.to_string());
            } else if let Some(rest) = orig
                .strip_prefix("symbol:")
                .or_else(|| orig.strip_prefix("test:"))
            {
                if let Some((rel, name)) = rest.rsplit_once("::") {
                    syms_by_file
                        .entry(rel.to_string())
                        .or_default()
                        .push((id.clone(), name.to_string()));
                }
            }
        }
        file_rels.sort();
        let mut dirs: BTreeMap<String, Vec<FileEntry>> = BTreeMap::new();
        for rel in file_rels {
            if !in_scope(&rel) {
                continue;
            }
            let (dir, name) = match rel.rsplit_once('/') {
                Some((d, n)) => (d.to_string(), n.to_string()),
                None => (String::from("."), rel.clone()),
            };
            let mut syms = syms_by_file.remove(&rel).unwrap_or_default();
            syms.sort_by(|a, b| a.1.cmp(&b.1));
            dirs.entry(dir).or_default().push(FileEntry {
                id: format!("file:{rel}"),
                name,
                syms,
            });
        }
        Self { dirs }
    }
}

/// A deferred navigation action, applied after the render borrow ends.
enum NavClick {
    File(String),
    Focus(String),
    Fleet(String),
    Notebook(String),
    Task(String),
    ToggleFavorite,
}

/// Render the navigator into the left sidebar.
pub fn navigator(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.label(egui::RichText::new("navigator").strong());
    ui.add_space(2.0);

    // Search filter (ephemeral).
    let mut q = app
        .workspace
        .nav_filters
        .get("q")
        .cloned()
        .unwrap_or_default();
    let resp = ui.text_edit_singleline(&mut q);
    if resp.changed() {
        app.workspace.nav_filters.insert("q".into(), q.clone());
    }
    let filter = q.to_lowercase();
    ui.add_space(4.0);

    // Ensure the tree is cached for this snapshot (built once, not per frame).
    if let Some(rt) = app.rt.as_ref() {
        let ptr = std::sync::Arc::as_ptr(&rt.snap) as usize;
        let stale = app
            .nav_cache
            .as_ref()
            .map(|(p, _)| *p != ptr)
            .unwrap_or(true);
        if stale {
            app.nav_cache = Some((ptr, NavigatorTree::build(rt)));
        }
    }

    // Snapshot the small control data so the render only borrows the tree.
    let selection = app.workspace.selection.clone();
    let favorites = app.workspace.favorites.clone();
    let fleet_ids: Vec<String> = app.fleet.iter().map(|n| n.id.clone()).collect();
    let nb_list = app.nb_list.clone();
    let nb_current = app.nb.id.clone();
    let tasks = physis_task::list_tasks(app.root());

    let mut action: Option<NavClick> = None;

    // Back / favorites toggles.
    ui.horizontal(|ui| {
        if ui.button("◀").on_hover_text("back").clicked() {
            if let Some(prev) = app.workspace.go_back() {
                app.set_focus(prev.clone());
            }
        }
        if let Some(sel) = selection.clone() {
            let fav = favorites.iter().any(|f| f == &sel);
            if ui
                .button(if fav { "favorited" } else { "favorite" })
                .on_hover_text(if fav { "unfavorite" } else { "favorite" })
                .clicked()
            {
                action = Some(NavClick::ToggleFavorite);
            }
        }
    });

    // Favorites.
    if !favorites.is_empty() {
        ui.add_space(2.0);
        ui.label(egui::RichText::new("favorites").strong());
        for f in &favorites {
            let sel = selection.as_deref() == Some(f.as_str());
            if ui.selectable_label(sel, short(f, 30)).clicked() {
                action = Some(NavClick::Focus(f.clone()));
            }
        }
    }

    // Breadcrumb for the current selection.
    if let Some(sel) = &selection {
        ui.label(egui::RichText::new(format!("› {}", short(sel, 36))).weak());
        ui.add_space(2.0);
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);

        // ── Files, grouped by directory ──────────────────────────────────
        if let Some((_, tree)) = app.nav_cache.as_ref() {
            if !tree.dirs.is_empty() {
                ui.label(egui::RichText::new("files").strong());
                let force_open = !filter.is_empty();
                for (dir, files) in &tree.dirs {
                    let has_selection = files
                        .iter()
                        .any(|fe| Some(fe.id.as_str()) == selection.as_deref());
                    egui::CollapsingHeader::new(elide(dir, 34))
                        .id_salt(format!("dir:{dir}"))
                        .open(if force_open { Some(true) } else { None })
                        .default_open(has_selection && !force_open)
                        .show(ui, |ui| {
                            for fe in files {
                                let label_match =
                                    filter.is_empty() || fe.name.to_lowercase().contains(&filter);
                                let sym_match = fe
                                    .syms
                                    .iter()
                                    .any(|(_, n)| n.to_lowercase().contains(&filter));
                                if !label_match && !sym_match {
                                    continue;
                                }
                                let selected = selection.as_deref() == Some(fe.id.as_str());
                                let mut text = fe.name.clone();
                                if !fe.syms.is_empty() {
                                    text = format!("{}  ({})", fe.name, fe.syms.len());
                                }
                                if ui.selectable_label(selected, text).clicked() {
                                    action = Some(NavClick::File(fe.id.clone()));
                                }
                                if selected {
                                    for (sid, name) in &fe.syms {
                                        if !filter.is_empty()
                                            && !name.to_lowercase().contains(&filter)
                                        {
                                            continue;
                                        }
                                        let sel = selection.as_deref() == Some(sid.as_str());
                                        ui.indent("sym", |ui| {
                                            if ui.selectable_label(sel, elide(name, 30)).clicked() {
                                                action = Some(NavClick::Focus(sid.clone()));
                                            }
                                        });
                                    }
                                }
                            }
                        });
                }
            }
        }

        // ── Machines (fleet) ─────────────────────────────────────────────
        if !fleet_ids.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new("machines").strong());
            for id in &fleet_ids {
                let fid = format!("fleet:{id}");
                let sel = selection.as_deref() == Some(fid.as_str());
                if ui.selectable_label(sel, id).clicked() {
                    action = Some(NavClick::Fleet(id.clone()));
                }
            }
        }

        // ── Notebooks ────────────────────────────────────────────────────
        if !nb_list.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new("notebooks").strong());
            for nb in &nb_list {
                let sel = nb_current == *nb;
                if ui.selectable_label(sel, nb).clicked() {
                    action = Some(NavClick::Notebook(nb.clone()));
                }
            }
        }

        // ── Tasks ────────────────────────────────────────────────────────
        if !tasks.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new("tasks").strong());
            for t in &tasks {
                let verdict = match t.verdict {
                    Some(physis_task::Verdict::Success) => "ok",
                    Some(physis_task::Verdict::Failed) => "FAIL",
                    Some(physis_task::Verdict::Unrun) => "unrun",
                    Some(physis_task::Verdict::Unverifiable) => "unverif",
                    None => "—",
                };
                if !filter.is_empty()
                    && !t.id.to_lowercase().contains(&filter)
                    && !t.goal.to_lowercase().contains(&filter)
                {
                    continue;
                }
                let sel = selection.as_deref() == Some(t.id.as_str());
                if ui
                    .selectable_label(sel, format!("{verdict}  {}", t.id))
                    .clicked()
                {
                    action = Some(NavClick::Task(t.id.clone()));
                }
            }
        }
    });

    // Apply the deferred action now the tree borrow has ended.
    match action {
        Some(NavClick::File(id)) => {
            app.set_focus(id.clone());
            app.graph.root = Some(id);
            app.graph.cache = None;
        }
        Some(NavClick::Focus(id)) => app.set_focus(id),
        Some(NavClick::Fleet(id)) => app.focus_fleet(&id),
        Some(NavClick::Notebook(id)) => {
            app.nb = physis_notebook::Notebook::load(app.root(), &id);
            app.nb_selected = Some(0);
        }
        Some(NavClick::Task(id)) => {
            app.select(id);
        }
        Some(NavClick::ToggleFavorite) => {
            if let Some(sel) = app.workspace.selection.clone() {
                app.workspace.toggle_favorite(&sel);
                app.save_layout();
            }
        }
        None => {}
    }
}

fn short(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        format!("{}…", chars[..n].iter().collect::<String>())
    }
}

/// Middle-elide a path so rows never wrap: keep the head and the tail.
fn elide(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        return s.to_string();
    }
    let head = n * 2 / 3;
    let tail = n - head - 1;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_roots_and_build_artifacts_are_out_of_scope() {
        for rel in [
            "/abs/path.rs",
            "../escape.rs",
            ".git/config",
            "a/.hidden.rs",
            "target/debug/physis",
            "apps/physis-gui/target/release/physis",
            "node_modules/left-pad/index.js",
            "vendor/node_modules/left-pad/index.js",
            "dist/bundle.js",
            "apps/physis-web/dist/bundle.js",
        ] {
            assert!(!in_scope(rel), "{rel} must be out of scope");
        }
    }

    #[test]
    fn the_projects_own_sources_are_in_scope() {
        for rel in [
            "src/main.rs",
            "apps/physis-gui/src/lib.rs",
            "crates/physis-act/src/lib.rs",
            "tests/invariants/mod.rs",
            "README.md",
        ] {
            assert!(in_scope(rel), "{rel} must be in scope");
        }
    }
}
