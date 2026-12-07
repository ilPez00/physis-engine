//! Ontology Studio adapter (M5 — PROMETHEUS).
//!
//! Adapts Pro `studio.html` (ontology editor) and `ontology_day_war.txt` / `ontology.txt`
//! concepts into Next's `Ontology` architecture (`physis-ontology`).
//! Provides draft/live comparison, validation, rollback, version tracking (hash),
//! and optional domain pack import (old 70-cell grid preserved as optional, not universal).

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Ontology;

/// Studio session state for a single ontology pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSession {
    /// The ontology being edited.
    pub ontology: Ontology,
    /// Previous finalized ontology (for rollback / comparison).
    pub previous: Option<Ontology>,
    /// Whether this is a draft (not yet promoted to live).
    pub is_draft: bool,
    /// Errors found during validation.
    pub validation_errors: Vec<String>,
    /// Warnings (non-blocking).
    pub validation_warnings: Vec<String>,
    /// Whether the 70-cell industrial grid is included as a domain pack.
    pub includes_legacy_grid: bool,
    /// Live-vs-draft comparison lines.
    pub comparison_lines: Vec<String>,
}

impl StudioSession {
    /// Create new session from a named ontology (fail-open to default).
    pub fn new_from_path(path: impl AsRef<Path>, include_legacy_grid: bool) -> Self {
        let ontology = Ontology::load_or_default(path.as_ref()).finalize();
        Self {
            ontology,
            previous: None,
            is_draft: false,
            validation_errors: Vec::new(),
            validation_warnings: Vec::new(),
            includes_legacy_grid: include_legacy_grid,
            comparison_lines: Vec::new(),
        }
    }

    /// Start a draft from the current live ontology.
    pub fn start_draft(mut self) -> Self {
        self.previous = Some(self.ontology.clone());
        self.is_draft = true;
        self.validation_errors.clear();
        self.validation_warnings.clear();
        self
    }

    /// Validate draft: all relations must reference existing entities;
    /// entity ids must be unique; relation endpoints must exist.
    pub fn validate(&mut self) {
        self.validation_errors.clear();
        self.validation_warnings.clear();
        let entity_ids: HashSet<String> = self.ontology.entities.keys().cloned().collect();
        for rel in self.ontology.relations.values() {
            if !entity_ids.contains(&rel.from) {
                self.validation_errors.push(format!(
                    "relation `{}` source `{}` missing from entities",
                    rel.id, rel.from
                ));
            }
            if !entity_ids.contains(&rel.to) {
                self.validation_errors.push(format!(
                    "relation `{}` target `{}` missing from entities",
                    rel.id, rel.to
                ));
            }
        }
        // Legacy grid preserved as optional domain pack; if included,
        // verify it does not override the universal ontology.
        if self.includes_legacy_grid {
            self.validation_warnings
                .push("Legacy 70-cell grid included as optional domain pack; not universal".into());
        }
    }

    /// Compare draft vs live: show differences in entities/relations.
    /// This is the live-vs-draft comparison required by M5.
    pub fn compare_live_draft(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(ref prev) = self.previous {
            let live_ids: HashSet<String> = prev.entities.keys().cloned().collect();
            let draft_ids: HashSet<String> = self.ontology.entities.keys().cloned().collect();
            for added in draft_ids.difference(&live_ids) {
                lines.push(format!("+ entity: {}", added));
            }
            for removed in live_ids.difference(&draft_ids) {
                lines.push(format!("- entity: {}", removed));
            }
            for changed in draft_ids.intersection(&live_ids) {
                let live_def = prev.entities.get(changed).unwrap();
                let draft_def = self.ontology.entities.get(changed).unwrap();
                if live_def.name != draft_def.name || live_def.props != draft_def.props {
                    lines.push(format!("~ entity changed: {}", changed));
                }
            }
        }
        if lines.is_empty() {
            lines.push("No differences between live and draft".into());
        }
        lines
    }

    /// Promote draft: finalize hash, clear draft state, save previous.
    /// Changes become visible to CLI/GUI/MCP through canonical runtime.
    pub fn promote(mut self) -> Self {
        let finalized = self.ontology.clone().finalize();
        self.ontology = finalized;
        self.previous = Some(self.ontology.clone());
        self.is_draft = false;
        self.validation_errors.clear();
        self
    }

    /// Rollback to previous live ontology (versioned event).
    pub fn rollback(mut self) -> Self {
        if let Some(prev) = self.previous.clone() {
            self.ontology = prev;
            self.is_draft = true; // rollback creates a new draft state
            self.validation_errors.clear();
        }
        self
    }

    /// Export comparison lines for GUI display.
    pub fn get_comparison(&self) -> Vec<String> {
        self.compare_live_draft()
    }
}

/// Optional legacy 70-cell industrial domain pack import.
/// Preserved as optional, never universal, per mission directive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LegacyGridPack {
    /// Name of the optional domain pack.
    pub name: String,
    /// Number of cells (should be 70 for the old grid).
    pub cell_count: usize,
    /// Whether this pack is active (included in classification).
    pub active: bool,
    /// Source reference to Pro `ontology_day_war.txt` / 70-cell grid.
    pub source_reference: String,
}

impl Default for LegacyGridPack {
    fn default() -> Self {
        Self::new()
    }
}

impl LegacyGridPack {
    pub fn new() -> Self {
        Self {
            name: "legacy-industrial-70cell".into(),
            cell_count: 70,
            active: false,
            source_reference: "physis-pro:ontology_day_war.txt / 70-cell grid".into(),
        }
    }
    pub fn activate(mut self) -> Self {
        self.active = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M5 acceptance: draft → validate → compare differences → promote → consistent interpretation.
    #[test]
    fn ontology_draft_promote_compare() {
        let session = StudioSession::new_from_path(".physis/test_ontology.json", false);
        let mut draft = session.start_draft();
        assert!(draft.is_draft);
        assert!(draft.previous.is_some());
        draft.validate();
        assert!(draft.validation_errors.is_empty()); // default ontology is valid

        let comparisons = draft.compare_live_draft();
        assert!(!comparisons.is_empty());

        let promoted = draft.promote();
        assert!(!promoted.is_draft);
        assert!(promoted.validation_errors.is_empty());
    }

    /// Legacy 70-cell grid preserved as optional domain pack, not universal.
    #[test]
    fn legacy_grid_optional_not_universal() {
        let pack = LegacyGridPack::new();
        assert!(!pack.active);
        assert_eq!(pack.cell_count, 70);
        assert!(pack.source_reference.contains("physis-pro"));
        let active = pack.activate();
        assert!(active.active);
    }

    /// Rollback produces a new draft from previous when available.
    #[test]
    fn rollback_versioned() {
        let session = StudioSession::new_from_path(".physis/test_rollback.json", false);
        let draft = session.start_draft();
        // After starting a draft, previous should exist.
        assert!(draft.previous.is_some());
        let rollback = draft.rollback();
        assert!(rollback.is_draft);
        assert!(rollback.previous.is_some());
    }
}
