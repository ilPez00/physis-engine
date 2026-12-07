//! The corpus: the pack's domains, mapped onto this tree's axes.
//!
//! Loaded from the JSON in `data/` (embedded, so the crate has no runtime path
//! dependency and a test runs the same bytes the binary ships). Two entries are
//! excluded and counted rather than remapped — see [`crate::mode::on_axis`] —
//! and an entry whose mode is not in the mapping table is excluded too, which a
//! test turns into a hard failure rather than a quiet drop.
//!
//! ## What the pack's `mode` field is worth (measured, not assumed)
//!
//! Not much, in places, and that is reported rather than smoothed:
//! `machine_ontology` files "Spindle & Tooling", "Axis & Positioning" and
//! "Workpiece Fixturing" as `COMMUNICATION`, and `natural_ontology` files
//! "Coolant & Lubrication" as `MOTION`. Five of the 37 packs are mode
//! monocultures (≥70 % one mode, ≥5 entries) — `cybersecurity`, `data_science`,
//! `home_maintenance`, `language_learning`, `outdoors_sports` — so their cell
//! is almost entirely the domain. [`Corpus::monoculture`] returns them and
//! `/api/v1/stats` counts them; nothing remaps them, because a correction this
//! crate invented would be indistinguishable from data.

use std::sync::OnceLock;

use serde::Deserialize;

use crate::mode::{map_mode, on_axis};

/// One domain from the pack, already mapped onto this tree's axes.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub category: String,
    /// The grid domain (`HEAL`, `CONSTRUCT`, ...).
    pub domain: String,
    /// The grid mode, mapped from the pack's vocabulary.
    pub mode: String,
    /// What the pack called it. Kept so a mapping dispute can be checked
    /// against the source instead of against this crate.
    pub mode_pack: String,
    pub axis_kind: String,
    pub unit: String,
    pub hints: Vec<String>,
    /// Which pack file the entry came from (file stem). Kept so corpus quality
    /// can be reported per pack instead of as one aggregate nobody can act on.
    pub source: String,
}

/// A whole pack, plus what had to be left out to get here.
#[derive(Debug, Clone, Default)]
pub struct Corpus {
    pub entries: Vec<Entry>,
    /// Entries whose domain is off the active axis (`EXCHANGE`, `DEFEND`).
    pub off_axis: usize,
    /// Entries whose mode the mapping table does not cover. Must be zero for
    /// the shipped corpus; the count exists so a future pack cannot drop
    /// entries invisibly.
    pub unmapped: usize,
    /// Files folded in, for the same reason.
    pub documents: usize,
}

/// A pack file whose entries are nearly all one mode: 70 % or more across at
/// least five entries. Its mode carries little information, so a cell taken from
/// it is mostly the domain. Reported, never silently corrected.
#[derive(Debug, Clone, PartialEq)]
pub struct Monoculture {
    pub source: String,
    pub mode: String,
    pub share: f32,
    pub entries: usize,
}

#[derive(Deserialize)]
struct Doc {
    #[serde(default)]
    domains: Vec<RawDomain>,
}

#[derive(Deserialize)]
struct RawDomain {
    name: String,
    #[serde(default)]
    category: String,
    domain: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    axis_kind: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    hints: Vec<String>,
}

impl Corpus {
    /// Fold one JSON document into the corpus.
    pub fn push_document(&mut self, text: &str) -> Result<(), String> {
        self.push_named_document("", text)
    }

    /// Fold one JSON document, tagging its entries with the file they came from.
    pub fn push_named_document(&mut self, source: &str, text: &str) -> Result<(), String> {
        let doc: Doc = serde_json::from_str(text).map_err(|e| format!("corpus json: {e}"))?;
        self.documents += 1;
        for d in doc.domains {
            if !on_axis(&d.domain) {
                self.off_axis += 1;
                continue;
            }
            let Some(mode) = map_mode(&d.mode) else {
                self.unmapped += 1;
                continue;
            };
            self.entries.push(Entry {
                name: d.name,
                category: d.category,
                domain: d.domain,
                mode: mode.to_string(),
                mode_pack: d.mode,
                axis_kind: d.axis_kind,
                unit: d.unit,
                hints: d.hints,
                source: source.to_string(),
            });
        }
        Ok(())
    }

    /// Parse several documents.
    pub fn from_documents(docs: &[&str]) -> Result<Self, String> {
        let mut c = Self::default();
        for d in docs {
            c.push_document(d)?;
        }
        Ok(c)
    }

    /// Pack files whose mode axis is close to constant. See [`Monoculture`].
    pub fn monoculture(&self) -> Vec<Monoculture> {
        let mut by_source: std::collections::BTreeMap<
            &str,
            std::collections::BTreeMap<&str, usize>,
        > = std::collections::BTreeMap::new();
        for e in &self.entries {
            *by_source
                .entry(e.source.as_str())
                .or_default()
                .entry(e.mode.as_str())
                .or_default() += 1;
        }
        let mut out = Vec::new();
        for (source, modes) in by_source {
            let total: usize = modes.values().sum();
            if total < 5 {
                continue;
            }
            let (mode, count) = modes
                .into_iter()
                .max_by_key(|(_, n)| *n)
                .unwrap_or_default();
            let share = count as f32 / total as f32;
            if share >= 0.7 {
                out.push(Monoculture {
                    source: source.to_string(),
                    mode: mode.to_string(),
                    share,
                    entries: total,
                });
            }
        }
        out
    }

    /// The cell an entry occupies, as the classifier would report it.
    pub fn cell_key(&self, i: usize) -> String {
        let e = &self.entries[i];
        format!("{}×{}", e.domain, e.mode)
    }

    /// Text an entry is scored against: its name and its hints, which is what
    /// the pack's authoring intended to be matched.
    pub fn haystack(&self, i: usize) -> String {
        let e = &self.entries[i];
        let mut s = String::with_capacity(64);
        s.push_str(&e.name);
        for h in &e.hints {
            s.push(' ');
            s.push_str(h);
        }
        s
    }
}

/// The corpus this crate ships, parsed once.
pub fn embedded() -> &'static Corpus {
    static CORPUS: OnceLock<Corpus> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let mut c = Corpus::default();
        // SOURCES carries the text, DOCUMENT_NAMES the stem: zip in that order.
        for (text, source) in SOURCES.iter().zip(DOCUMENT_NAMES.iter()) {
            c.push_named_document(source, text)
                .expect("the embedded corpus parses");
        }
        c
    })
}

/// File stem for each entry in [`SOURCES`], in the same order.
pub const DOCUMENT_NAMES: &[&str] = &[
    "abstract_ontology.json",
    "agent_ontology.json",
    "business_entrepreneurship_ontology.json",
    "category_ontology.json",
    "creative_writing_ontology.json",
    "cybersecurity_ontology.json",
    "data_science_ontology.json",
    "devops_ontology.json",
    "engineering_ontology.json",
    "grid_fill_ontology.json",
    "health_fitness_ontology.json",
    "home_maintenance_ontology.json",
    "industrial_semiconductor_ontology.json",
    "italian_industrial_ontology.json",
    "language_learning_ontology.json",
    "learning_education_ontology.json",
    "machine_ontology.json",
    "mindfulness_spirituality_ontology.json",
    "mode_anchors_ontology.json",
    "music_ontology.json",
    "natural_ontology.json",
    "nutrition_cooking_ontology.json",
    "office_ontology.json",
    "ontology_facets.example.json",
    "outdoors_sports_ontology.json",
    "personal_finance_ontology.json",
    "praxis_ontology.json",
    "productivity_ontology.json",
    "relationships_ontology.json",
    "science_research_ontology.json",
    "semiotic_ontology.json",
    "social_ontology.json",
    "software_dev_ontology.json",
    "space_ontology.json",
    "time_ontology.json",
    "travel_ontology.json",
    "visual_arts_ontology.json",
];

/// Every data file, embedded. Generated from `data/`: a new file needs a line
/// here, and the count test below fails until it has one.
pub const SOURCES: &[&str] = &[
    include_str!("../data/abstract_ontology.json"),
    include_str!("../data/agent_ontology.json"),
    include_str!("../data/business_entrepreneurship_ontology.json"),
    include_str!("../data/category_ontology.json"),
    include_str!("../data/creative_writing_ontology.json"),
    include_str!("../data/cybersecurity_ontology.json"),
    include_str!("../data/data_science_ontology.json"),
    include_str!("../data/devops_ontology.json"),
    include_str!("../data/engineering_ontology.json"),
    include_str!("../data/grid_fill_ontology.json"),
    include_str!("../data/health_fitness_ontology.json"),
    include_str!("../data/home_maintenance_ontology.json"),
    include_str!("../data/industrial_semiconductor_ontology.json"),
    include_str!("../data/italian_industrial_ontology.json"),
    include_str!("../data/language_learning_ontology.json"),
    include_str!("../data/learning_education_ontology.json"),
    include_str!("../data/machine_ontology.json"),
    include_str!("../data/mindfulness_spirituality_ontology.json"),
    include_str!("../data/mode_anchors_ontology.json"),
    include_str!("../data/music_ontology.json"),
    include_str!("../data/natural_ontology.json"),
    include_str!("../data/nutrition_cooking_ontology.json"),
    include_str!("../data/office_ontology.json"),
    include_str!("../data/ontology_facets.example.json"),
    include_str!("../data/outdoors_sports_ontology.json"),
    include_str!("../data/personal_finance_ontology.json"),
    include_str!("../data/praxis_ontology.json"),
    include_str!("../data/productivity_ontology.json"),
    include_str!("../data/relationships_ontology.json"),
    include_str!("../data/science_research_ontology.json"),
    include_str!("../data/semiotic_ontology.json"),
    include_str!("../data/social_ontology.json"),
    include_str!("../data/software_dev_ontology.json"),
    include_str!("../data/space_ontology.json"),
    include_str!("../data/time_ontology.json"),
    include_str!("../data/travel_ontology.json"),
    include_str!("../data/visual_arts_ontology.json"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_corpus_loads_and_matches_its_measured_size() {
        let c = embedded();
        assert_eq!(c.documents, 37, "37 files were copied");
        assert_eq!(c.entries.len(), 968, "970 domains minus 2 off-axis");
        assert_eq!(c.off_axis, 2, "EXCHANGE and DEFEND have no cell here");
        assert_eq!(c.unmapped, 0, "every pack mode is in the mapping table");
        assert_eq!(SOURCES.len(), c.documents, "a file has no SOURCES line");
    }

    #[test]
    fn every_entry_lands_in_a_real_cell() {
        let c = embedded();
        for e in &c.entries {
            assert!(on_axis(&e.domain), "{} off axis", e.name);
            assert!(
                physis_machines::semiotic_grid::MODES.contains(&e.mode.as_str()),
                "{} has mode {}",
                e.name,
                e.mode
            );
            assert!(!e.hints.is_empty(), "{} has no hints to match", e.name);
        }
    }

    #[test]
    fn the_packs_mode_monocultures_are_reported() {
        let c = embedded();
        let mono = c.monoculture();
        // Measured 2026-11-10: five packs have ≥70 % one mode over ≥5 entries.
        assert_eq!(
            mono.len(),
            5,
            "expected the five measured monocultures, got {mono:?}"
        );
        for m in &mono {
            assert!(m.share >= 0.7);
            assert!(m.entries >= 5);
        }
        assert!(
            !mono
                .iter()
                .any(|m| m.source.starts_with("machine_ontology")),
            "machine_ontology is 54 % one mode, under the 70 % bar: {mono:?}"
        );
    }

    #[test]
    fn an_off_axis_domain_is_counted_not_folded() {
        let mut c = Corpus::default();
        c.push_document(
            r#"{"domains":[{"name":"Currency","domain":"EXCHANGE","mode":"CREATE","hints":["usd"]}]}"#,
        )
        .expect("parses");
        assert_eq!(c.off_axis, 1);
        assert!(c.entries.is_empty());
    }

    #[test]
    fn an_unmapped_mode_is_counted_not_guessed() {
        let mut c = Corpus::default();
        c.push_document(
            r#"{"domains":[{"name":"Teleport","domain":"STUDY","mode":"TELEPORT","hints":["x"]}]}"#,
        )
        .expect("parses");
        assert_eq!(c.unmapped, 1);
        assert!(c.entries.is_empty());
    }
}
