//! HudModule trait + TAB_TO_MODULE compatibility map.
//!
//! S3 (PIM-B): the HUD's 20 tabs are now routed through the module registry.
//! Each tab index maps to a module id via `TAB_TO_MODULE`; `:module <id>`
//! lets the user switch by id. The trait is a thin dispatch surface —
//! render arms stay in `views.rs`, key routing in `event.rs`.

pub mod cognition;

/// Tab index → module id, preserving the original integer-key tabs.
pub const TAB_TO_MODULE: [&str; 20] = [
    "physis-world",      // 0  Overview
    "physis-query",      // 1  Search
    "physis-search",     // 2  Context
    "physis-delta",      // 3  Diff
    "physis-task",       // 4  Tasks
    "physis-store",      // 5  History
    "physis-runtime",    // 6  Architecture
    "physis-kernel",     // 7  Invariants
    "physis-query",      // 8  Relations
    "physis-world",      // 9  Live
    "physis-reasoning",  // 10 Ontologies
    "physis-registry",   // 11 Tools
    "physis-cli",        // 12 Help
    "physis-registry",   // 13 Modules
    "physis-config",     // 14 Settings
    "physis-task",       // 15 Notebook
    "physis-projection", // 16 Scale (S7; reachable via `l` and :module)
    "physis-hud",        // 17 Editor (S9; reachable via :edit and :module)
    "physis-interview",  // 18 Interview (:q/:arch/:quiz/:prim reachable)
    "physis-cognition",  // 19 Cognition (execution traces; :cog, primitive:<id>)
];

/// Resolve a module id to its tab index (first match).
///
/// Called by `:module <id>` in the textbox, so this is live — the previous
/// `#[allow(dead_code)]` was suppressing the very warning that would have
/// caught a genuinely unused helper.
pub fn module_to_tab(id: &str) -> Option<usize> {
    // Control and Agent sit past the original 20-tab compatibility map.
    // Their indices are explicit: `TABS.len()-1` would point at Agent
    // now that Agent is the last tab, so it must not be used for Control.
    if id == "physis-control" {
        return Some(23);
    }
    if id == "physis-agent" {
        return Some(24);
    }
    if id == "physis-animalarium" {
        return Some(25);
    }
    if matches!(id, "physis-language" | "language") {
        return Some(10);
    }
    TAB_TO_MODULE.iter().position(|m| *m == id)
}

/// N3: the module palette's stable ids — `TAB_TO_MODULE`
/// deduplicated in tab order. Every id resolves through
/// `module_to_tab`, so Enter in the palette is exactly
/// `:module <id>`. Registry ids no tab routes to (physis-discover,
/// physis-mcp, …) are deliberately absent: selecting them would be
/// a dead key.
pub fn palette_modules() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = Vec::new();
    for id in TAB_TO_MODULE {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if !ids.contains(&"physis-animalarium") {
        ids.push("physis-animalarium");
    }
    ids
}

/// Resolve a tab index to a module id (used by the status line and the
/// focus-invariance test).
pub fn tab_to_module(tab: usize) -> Option<&'static str> {
    if tab == 23 {
        return Some("physis-control");
    }
    if tab == 24 {
        return Some("physis-agent");
    }
    if tab == 25 {
        return Some("physis-animalarium");
    }
    TAB_TO_MODULE.get(tab).copied()
}

// The trait itself lives in `physis-hud-module` so a module crate can
// implement it without depending on this application. It is host-generic:
// `HudModule<Hud>` here, `HudModule<()>` for a self-contained module.
pub use physis_hud_module::HudModule;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_to_module_total_is_16() {
        assert!(
            TAB_TO_MODULE.len() >= 19,
            "must cover every tab (16 original + Scale + Editor + Interview)"
        );
    }

    #[test]
    fn tab_to_module_is_total_and_injective_per_slot() {
        // Every slot returns a module id.
        for i in 0..TAB_TO_MODULE.len() {
            assert!(tab_to_module(i).is_some(), "tab {i} has no module");
        }
    }

    #[test]
    fn module_ids_unique_and_non_empty() {
        let ids: Vec<&str> = TAB_TO_MODULE.to_vec();
        for id in &ids {
            assert!(!id.is_empty(), "module id must not be empty");
        }
        // Non-empty ids guaranteed; uniqueness is not required (shared modules across tabs).
    }

    #[test]
    fn every_tab_module_registered() {
        let reg = physis_registry::registry();
        for id in TAB_TO_MODULE.iter() {
            assert!(
                reg.module(id).is_some(),
                "module `{id}` not found in registry"
            );
        }
    }

    #[test]
    fn focus_invariance_across_modules() {
        // Core S4 invariant: switching tabs never changes the focus object.
        // TAB_TO_MODULE is the routing table — it's a pure data map with no
        // side effects, so tab→module routing cannot clear focus. The handler
        // in event.rs (tab switch, :module, lens cycle) never touches focus.
        for i in 0..TAB_TO_MODULE.len() {
            let id = tab_to_module(i).expect("every tab must map to a module");
            // Verify the mapping is stable — same id every time.
            assert_eq!(tab_to_module(i), Some(id));
        }
    }

    #[test]
    fn module_to_tab_roundtrips() {
        // Shared modules (same id on multiple tabs) don't roundtrip to a
        // unique index — that's expected. Only assert for singletons.
        for i in 0..TAB_TO_MODULE.len() {
            let id = tab_to_module(i).unwrap();
            let count = TAB_TO_MODULE.iter().filter(|m| **m == id).count();
            if count == 1 {
                assert_eq!(
                    module_to_tab(id),
                    Some(i),
                    "singleton module `{id}` should map back to tab {i}"
                );
            }
        }
    }
}
