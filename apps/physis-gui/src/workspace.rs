//! Shared workspace state for the Physis GUI.
//!
//! Single source of truth for the world, the current selection, the active
//! project, navigation history, and panel layout. Views read from here instead
//! of poking `GuiApp` fields directly, so the same selection/revision flows
//! through every surface (graph, inspector, navigator, command bar).

use std::collections::BTreeSet;
use std::path::PathBuf;

/// UI depth. Simple hides advanced tabs; Advanced shows everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiMode {
    Simple,
    Advanced,
}

impl UiMode {
    pub fn as_str(self) -> &'static str {
        match self {
            UiMode::Simple => "simple",
            UiMode::Advanced => "advanced",
        }
    }
    pub fn is_simple(self) -> bool {
        self == UiMode::Simple
    }
}

/// Collapsible panel layout, persisted across sessions.
#[derive(Clone, Debug)]
pub struct PanelLayout {
    pub sidebar_width: f32,
    pub context_width: f32,
    pub sidebar_collapsed: bool,
    pub inspector_collapsed: bool,
    pub workbench_collapsed: bool,
    pub workbench_height: f32,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            sidebar_width: 220.0,
            context_width: 320.0,
            sidebar_collapsed: false,
            inspector_collapsed: false,
            workbench_collapsed: false,
            workbench_height: 200.0,
        }
    }
}

/// The single shared workspace state. `GuiApp` owns one of these.
pub struct WorkspaceState {
    /// The world revision we last observed (for cache invalidation).
    pub revision: Option<String>,
    /// The single selected entity id. Replaces the old `focus` field.
    pub selection: Option<String>,
    /// Every selected entity id. `selection` is the primary; this set is what
    /// multi-object intents and context compilation read. A plain click
    /// replaces it; Ctrl/Shift add or toggle.
    pub selected: BTreeSet<String>,
    /// Navigation history for back/forward.
    pub nav_history: Vec<String>,
    /// Active project root.
    pub active_project: PathBuf,
    /// UI depth.
    pub mode: UiMode,
    /// Panel layout.
    pub panel_layout: PanelLayout,
    /// Graph filters (cut predicates/kinds).
    pub graph_filters: crate::graph::GraphFilters,
    /// Navigator favorites (persisted), most recent first.
    pub favorites: Vec<String>,
    /// Navigator filters (search query, kind toggles).
    pub nav_filters: std::collections::BTreeMap<String, String>,
}

impl WorkspaceState {
    pub fn new(
        active_project: PathBuf,
        favorites: Vec<String>,
        graph_filters: crate::graph::GraphFilters,
    ) -> Self {
        Self {
            revision: None,
            selection: None,
            selected: BTreeSet::new(),
            nav_history: Vec::new(),
            active_project,
            mode: UiMode::Advanced,
            panel_layout: PanelLayout::default(),
            graph_filters,
            nav_filters: std::collections::BTreeMap::new(),
            favorites,
        }
    }

    /// Select an entity, pushing the previous selection onto history. A plain
    /// selection is the whole selection: multi-select is explicit.
    pub fn select(&mut self, id: String) {
        if let Some(prev) = self.selection.clone() {
            if prev != id {
                self.nav_history.push(prev);
            }
        }
        self.selection = Some(id.clone());
        self.selected.clear();
        self.selected.insert(id);
    }

    /// Restore references without inventing navigation-history events.
    pub(crate) fn restore_selection(&mut self, primary: Option<String>, selected: Vec<String>) {
        self.selection = primary;
        self.selected = selected.into_iter().collect();
        self.selected.extend(self.selection.iter().cloned());
    }

    /// Add an id to the selection without replacing the primary.
    pub fn add_selected(&mut self, id: &str) {
        self.selected.insert(id.to_string());
    }

    /// Toggle an id in the selection. When the primary is removed, the first
    /// remaining id becomes primary; an empty set means no selection.
    pub fn toggle_selected(&mut self, id: &str) {
        if !self.selected.remove(id) {
            self.selected.insert(id.to_string());
        }
        if self.selection.as_deref() == Some(id) {
            self.selection = self.selected.iter().next().cloned();
        }
    }

    /// Drop every selection. Visual state only; the world is untouched.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selected.clear();
    }

    /// Selected ids in canonical (BTree) order.
    pub fn selected_ids(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    /// Go back one selection.
    pub fn go_back(&mut self) -> Option<String> {
        self.nav_history.pop()
    }

    /// Toggle a favorite (idempotent). Returns true when favorited.
    pub fn toggle_favorite(&mut self, id: &str) -> bool {
        if let Some(i) = self.favorites.iter().position(|f| f == id) {
            self.favorites.remove(i);
            false
        } else {
            self.favorites.insert(0, id.to_string());
            self.favorites.truncate(20);
            true
        }
    }

    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorites.iter().any(|f| f == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_pushes_history_and_go_back_pops() {
        let mut w = WorkspaceState::new(PathBuf::from("/tmp"), Vec::new(), Default::default());
        w.select("a".into());
        w.select("b".into());
        w.select("c".into());
        assert_eq!(w.selection.as_deref(), Some("c"));
        assert_eq!(w.nav_history, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(w.go_back(), Some("b".to_string()));
        assert_eq!(w.go_back(), Some("a".to_string()));
        assert_eq!(w.go_back(), None);
    }

    #[test]
    fn re_selecting_same_id_does_not_push_history() {
        let mut w = WorkspaceState::new(PathBuf::from("/tmp"), Vec::new(), Default::default());
        w.select("a".into());
        w.select("a".into());
        assert!(w.nav_history.is_empty());
    }

    #[test]
    fn favorites_toggle_idempotently() {
        let mut w = WorkspaceState::new(PathBuf::from("/tmp"), Vec::new(), Default::default());
        assert!(w.toggle_favorite("file:x"));
        assert!(w.is_favorite("file:x"));
        assert!(!w.toggle_favorite("file:x"));
        assert!(!w.is_favorite("file:x"));
        assert_eq!(w.favorites.len(), 0);
    }

    #[test]
    fn multi_selection_adds_toggles_and_clears() {
        let mut w = WorkspaceState::new(PathBuf::from("/tmp"), Vec::new(), Default::default());
        w.select("a".into());
        assert_eq!(w.selected_ids(), vec!["a".to_string()]);
        w.add_selected("b");
        assert_eq!(w.selected_ids(), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(w.selection.as_deref(), Some("a"));
        w.toggle_selected("b");
        assert_eq!(w.selected_ids(), vec!["a".to_string()]);
        w.toggle_selected("a");
        assert!(w.selected.is_empty());
        assert_eq!(w.selection, None);
        w.select("c".into());
        w.clear_selection();
        assert!(w.selected.is_empty());
        assert_eq!(w.selection, None);
    }
}
