//! View renderers for the GUI tabs.
//! Each takes `&mut egui::Ui` plus the state it needs and renders one pane.

use crate::app::GuiApp;
use eframe::egui;

mod act_scrubber;
mod architect;
mod cog;
mod context;
mod diff;
mod domains;
mod editor;
pub mod field;
mod files;
mod fleet;
mod history;
mod notebook;
mod objects;
pub mod paper;
pub(crate) mod proposals;
mod relations;
mod search;
mod system;
pub(crate) mod theatre;
mod traces;
mod viewspec;
pub(crate) mod workspace;

pub use act_scrubber::act_scrubber;
pub use architect::architect;
pub use cog::{cog, interview};
pub use context::{context, context_panel};
pub use diff::diff;
pub use domains::domains;
pub use editor::editor;
pub(crate) use editor::open_editor;
pub use field::field_view;
pub use files::{file_manager, terminal};
pub use fleet::fleet;
pub use history::{history, live};
pub use notebook::notebook;
pub use objects::objects;
pub(crate) use objects::objects_set_filter;
pub use paper::paper;
pub use proposals::proposals;
pub use relations::relations;
pub use search::search;
pub(crate) use system::settings_rows;
pub use system::{
    architecture, checks, engine_panel, invariants, memory, modules, ontologies, scale, settings,
    tasks, tools,
};
pub use theatre::theatre;
pub use traces::traces;
pub use viewspec::viewspec;
pub(crate) use viewspec::LensOutcome;

/// S15: a step's verdict from its trace. PASS means the program produced
/// evidence or a selection; anything else is FAIL — an abstain is not a pass.
/// One citation chip: an entity id an answer rests on. Clicking it focuses
/// the object, so a claim is one click from its evidence.
pub(crate) fn cite_chips(ui: &mut egui::Ui, app: &mut GuiApp, cite: &[String]) {
    if cite.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::muted("evidence:"));
        for id in cite {
            let kind = id.split(':').next().unwrap_or("");
            let color = match kind {
                "file" => crate::theme::KIND_FILE,
                "symbol" => crate::theme::KIND_SYMBOL,
                "test" => crate::theme::KIND_TEST,
                "package" => crate::theme::KIND_PACKAGE,
                "module" => crate::theme::KIND_MODULE,
                "service" => crate::theme::KIND_SERVICE,
                "process" => crate::theme::KIND_PROCESS,
                "socket" => crate::theme::KIND_SOCKET,
                "machine" => crate::theme::KIND_MACHINE,
                "boot" => crate::theme::KIND_BOOT,
                _ => crate::theme::KIND_OTHER,
            };
            let label = egui::RichText::new(id.as_str())
                .color(color)
                .size(crate::theme::TEXT_SMALL);
            if ui
                .add(egui::Label::new(label).sense(egui::Sense::click()))
                .on_hover_text("focus this evidence")
                .clicked()
            {
                app.set_focus(id.clone());
            }
        }
    });
}

pub(crate) fn step_verdict(t: &physis_cognition::CognitionTrace) -> &'static str {
    if !t.evidence.is_empty() || t.execution.starts_with("selected:") {
        "PASS"
    } else {
        "FAIL"
    }
}

/// Help tab: command-box grammar + hint.
pub fn help(ui: &mut egui::Ui, text: &str) {
    ui.heading("Help / command box");
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.monospace(text);
    });
}

/// Shown when the world failed to load: an honest empty state, never a panic.
pub fn load_failed(ui: &mut egui::Ui, status: &str) {
    ui.heading("world not loaded");
    ui.separator();
    // The engine's own words, then the next action.
    ui.label(status);
    ui.separator();
    ui.label(crate::theme::muted(
        "Next: run `physis observe .` in a terminal, or type `:observe` in the command box to retry.",
    ));
}

/// S5: compact multi-root badge for the graph header — r0/r1 with the last
/// path component, never merged into one name.
pub(crate) fn roots_badge(roots: &[std::path::PathBuf]) -> String {
    let parts: Vec<String> = roots
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string());
            format!("r{i}:{name}")
        })
        .collect();
    format!("roots {}", parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The small-button ratchet: no view calls `ui.small_button(` directly.
    /// Chrome comes from `theme::small_btn`, so a toolbar button in one view
    /// and the same button in another cannot drift apart.
    #[test]
    fn small_button_ratchet_is_zero() {
        const FILES: &[(&str, &str)] = &[
            ("views/search.rs", include_str!("search.rs")),
            ("views/context.rs", include_str!("context.rs")),
            ("views/system.rs", include_str!("system.rs")),
            ("views/history.rs", include_str!("history.rs")),
            ("views/diff.rs", include_str!("diff.rs")),
            ("views/relations.rs", include_str!("relations.rs")),
            ("views/notebook.rs", include_str!("notebook.rs")),
            ("views/editor.rs", include_str!("editor.rs")),
            ("views/cog.rs", include_str!("cog.rs")),
            ("views/files.rs", include_str!("files.rs")),
            ("app.rs", include_str!("../app.rs")),
            ("graph.rs", include_str!("../graph.rs")),
        ];
        for (name, src) in FILES {
            assert!(
                !src.contains("ui.small_button("),
                "{name} still calls ui.small_button directly — use theme::small_btn"
            );
        }
    }
    use super::cog::{tier_badge, timeline_rows};
    use super::editor::recent_files;
    use super::files::dangerous_delete;
    use super::history::host_inventory;
    use super::notebook::notebook_click_target;

    #[test]
    fn dangerous_delete_removes_file_and_dir() {
        let dir = std::env::temp_dir().join(format!("physis-gui-fmtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(dir.join("f.txt"), b"x").unwrap();
        dangerous_delete(&dir.join("f.txt")).unwrap();
        assert!(!dir.join("f.txt").exists());
        dangerous_delete(&dir.join("nested")).unwrap();
        assert!(!dir.join("nested").exists());
        assert!(dangerous_delete(&dir.join("gone")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebook_click_target_navigates_only_refs() {
        let r = physis_notebook::Cell::Ref {
            id: "file:a.rs".into(),
            note: None,
            observed: None,
        };
        assert_eq!(notebook_click_target(&r).as_deref(), Some("file:a.rs"));
        let n = physis_notebook::Cell::Note {
            id: None,
            text: "x".into(),
        };
        assert!(notebook_click_target(&n).is_none());
        let g = physis_notebook::Cell::Goal {
            text: "g".into(),
            target: Some("file:b.rs".into()),
            scope: None,
        };
        assert!(notebook_click_target(&g).is_none());
    }

    #[test]
    fn step_verdict_distinguishes_pass_from_abstain() {
        let trace = |evidence: Vec<String>, execution: &str| physis_cognition::CognitionTrace {
            goal: "g".into(),
            interpretation: "i".into(),
            program: physis_cognition::PrimitiveProgram {
                goal: "g".into(),
                steps: vec![],
            },
            evidence,
            candidates: vec![],
            backend: "deterministic:none".into(),
            escalations: vec![],
            selected: None,
            execution: execution.into(),
            receipt: String::new(),
            latency_ms: 1,
            cost_note: "tier-0 free".into(),
            steps: vec![],
            confidence: 0.5,
            confidence_source: "none:no-decision".into(),
        };
        assert_eq!(step_verdict(&trace(vec![], "abstain:no evidence")), "FAIL");
        assert_eq!(
            step_verdict(&trace(vec!["file:a.rs".into()], "abstain")),
            "PASS",
            "evidence is a pass even when the line looks like an abstain"
        );
        assert_eq!(step_verdict(&trace(vec![], "selected:orthogonal")), "PASS");
    }

    #[test]
    fn recent_files_prefers_newest_evidence() {
        use physis_kernel::EntityId;
        use physis_query::Entity;
        let e = |kind: &str, key: &str, ev: u64| Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![ev],
        };
        let snap = physis_query::Snapshot {
            entities: vec![
                e("file", "src/old.rs", 3),
                e("file", "src/new.rs", 9),
                e("symbol", "src/sym", 11),
                e("file", "src/mid.rs", 5),
            ]
            .into_iter()
            .map(|e| (e.id.0.clone(), e))
            .collect(),
            edges: vec![],
            observations: vec![],
            revision: None,
            base_commit: None,
            worktree_dirty: None,
            root: None,
            ..Default::default()
        };
        assert_eq!(
            recent_files(&snap, 2),
            vec!["file:src/new.rs".to_string(), "file:src/mid.rs".to_string()],
            "newest evidence first, non-files excluded, limit honoured"
        );
    }

    #[test]
    fn roots_badge_lists_each_root_without_merging_names() {
        let roots = vec![
            std::path::PathBuf::from("/tmp/a/src"),
            std::path::PathBuf::from("/tmp/b/src"),
        ];
        let badge = roots_badge(&roots);
        assert!(badge.starts_with("roots r0:"), "{badge}");
        assert!(badge.contains("r1:"), "{badge}");
        assert_eq!(
            badge.matches("src").count(),
            2,
            "same leaf name twice: {badge}"
        );
    }

    #[test]
    fn host_inventory_reads_the_snapshot_by_kind() {
        use physis_kernel::EntityId;
        use physis_query::Entity;
        let e = |kind: &str, key: &str, ev: u64| Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![ev],
        };
        let snap = physis_query::Snapshot {
            entities: vec![
                e("service", "nginx.service", 3),
                e("service", "sshd.service", 9),
                e("process", "1234", 4),
                e("file", "a.rs", 2),
            ]
            .into_iter()
            .map(|e| (e.id.0.clone(), e))
            .collect(),
            edges: vec![],
            observations: vec![],
            revision: None,
            base_commit: None,
            worktree_dirty: None,
            root: None,
            ..Default::default()
        };
        let rows = host_inventory(&snap);
        assert_eq!(
            rows,
            vec![("process".to_string(), 1, 4), ("service".to_string(), 2, 9),],
            "reads the snapshot: per-kind counts, newest evidence, sorted by kind"
        );
    }

    #[test]
    fn tier_badges_follow_cost_class_and_backend() {
        let step = |cost: u8, backend: &str| physis_cognition::StepTrace {
            primitive: "p".into(),
            inputs: vec![],
            outputs: vec![],
            duration_ms: 1,
            cost_class: cost,
            confidence_before: 0.0,
            confidence_after: 1.0,
            evidence_consumed: vec![],
            evidence_produced: vec![],
            backend: backend.into(),
            fallback: None,
        };
        assert_eq!(tier_badge(&step(0, "deterministic:interpret")), "T0");
        assert_eq!(tier_badge(&step(0, "compiled:rule:7")), "T0a");
        assert_eq!(tier_badge(&step(33, "embed:mpnet")), "T1");
        assert_eq!(tier_badge(&step(135, "safetensors:coder")), "T2");
        assert_eq!(tier_badge(&step(1, "cascade:causal")), "T2");
    }

    #[test]
    fn timeline_rows_cover_every_step_with_scores() {
        let step = |name: &str, after: f32| physis_cognition::StepTrace {
            primitive: name.into(),
            inputs: vec![],
            outputs: vec![],
            duration_ms: 2,
            cost_class: 0,
            confidence_before: 0.0,
            confidence_after: after,
            evidence_consumed: vec![],
            evidence_produced: vec![],
            backend: "deterministic:interpret".into(),
            fallback: None,
        };
        let trace = physis_cognition::CognitionTrace {
            goal: "g".into(),
            interpretation: "i".into(),
            program: physis_cognition::PrimitiveProgram {
                goal: "g".into(),
                steps: vec![],
            },
            evidence: vec![],
            candidates: vec![],
            backend: "deterministic:none".into(),
            escalations: vec![],
            selected: None,
            execution: String::new(),
            receipt: String::new(),
            latency_ms: 4,
            cost_note: "tier-0 free".into(),
            steps: vec![step("interpret.compile", 0.4), step("decide.cascade", 0.9)],
            confidence: 0.9,
            confidence_source: "cascade:deterministic".into(),
        };
        let rows = timeline_rows(&trace);
        assert_eq!(rows.len(), 2, "every step appears");
        assert_eq!(rows[0].badge, "T0");
        assert_eq!(rows[0].score, Some(0.4));
        assert!(
            rows[1].detail.contains("cost 0"),
            "detail keeps the cost: {}",
            rows[1].detail
        );
    }
}
