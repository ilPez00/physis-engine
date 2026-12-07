//! The coordinate system for classification — the "semiotic grid".
//!
//! Two axes: **domain** (what the work is for) and **mode** (what is being done).
//! A cell is a domain×mode pair, and a record lands in exactly one.
//!
//! ## The domain axis is open; the count is a default, not a law
//!
//! The default pack is five domains × fourteen modes = seventy cells. Nothing in
//! that says seventy is a property of the world: `PHYSIS_DOMAINS` overrides the
//! domain axis for a deployment whose content is not
//! heal/construct/fabricate/bond/study, and every cell derived from the axis
//! follows. Modes are deliberately *not* overridable here — one axis moving at a
//! time is what makes a shift measurable.
//!
//! Two properties are worth keeping from the measurement this came from: both
//! axes carve (each class beats its own permutation null), and neither count is
//! justified by that — the null says "these classes are real", not "there are
//! five of them".

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// The default domain axis.
pub const DEFAULT_DOMAINS: [&str; 5] = ["HEAL", "CONSTRUCT", "FABRICATE", "BOND", "STUDY"];

/// The mode axis.
pub const MODES: [&str; 14] = [
    "LIFT",
    "REST",
    "WALK",
    "WORK",
    "CREATE",
    "LEARN",
    "DESTROY",
    "SENSE",
    "GUIDE",
    "PLAY",
    "BRAINSTORM",
    "MAINTAIN",
    "MOVE",
    "PLAN",
];

/// Parse an override spec into the axis. The pure half of "the axis is
/// open": the caller (a surface, which may read `PHYSIS_DOMAINS`) passes the
/// spec in, so the axis stays a dependency instead of process-global state.
pub fn domains_from(spec: Option<&str>) -> Vec<String> {
    let fallback = || DEFAULT_DOMAINS.iter().map(|d| d.to_string()).collect();
    match spec {
        Some(v) if !v.trim().is_empty() => {
            let list: Vec<String> = v
                .split(',')
                .map(|d| d.trim().to_uppercase())
                .filter(|d| !d.is_empty())
                .collect();
            if list.is_empty() {
                fallback()
            } else {
                list
            }
        }
        _ => fallback(),
    }
}

/// How many cells an axis describes. **Not necessarily seventy.**
pub fn cell_count(domains: &[String]) -> usize {
    domains.len() * MODES.len()
}

/// Whether a cell is on the axis it is being reported against.
pub fn is_canonical(domains: &[String], domain: &str, mode: &str) -> bool {
    domains.iter().any(|d| d == domain) && MODES.contains(&mode)
}

/// A classified record: which cell, and with what confidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub domain: String,
    pub mode: String,
    pub score: f32,
}

impl Cell {
    /// The grid key a report rolls up by.
    pub fn key(&self) -> String {
        format!("{}×{}", self.domain, self.mode)
    }

    /// A confident cell is coherent; a weak one is inert; an unscored one never
    /// landed in a cell at all.
    pub fn coherence(&self) -> Coherence {
        if self.score <= 0.0 {
            -1
        } else if self.score < 0.5 {
            0
        } else {
            1
        }
    }
}

/// One observation per classified record.
pub fn observations(records: &[(String, Cell)]) -> Vec<Observation> {
    records
        .iter()
        .map(|(id, cell)| {
            primitive(
                "semiotic_grid",
                "cell",
                id,
                cell.coherence(),
                format!("{} → {} (score {:.2})", id, cell.key(), cell.score),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_axis_is_open_and_the_default_is_seventy_cells() {
        assert_eq!(domains_from(Some("MAKE, TRADE")), vec!["MAKE", "TRADE"]);
        assert_eq!(cell_count(&domains_from(Some("MAKE, TRADE"))), 28);
        // The default pack is what is stable, not seventy.
        let default = domains_from(None);
        assert_eq!(cell_count(&default), 70);
        assert!(is_canonical(&default, "STUDY", "LEARN"));
        assert!(!is_canonical(&default, "TRADE", "LEARN"));
        assert!(!is_canonical(&default, "STUDY", "DAYDREAM"));
    }

    #[test]
    fn the_three_coherence_verdicts_follow_the_score() {
        let cell = |score: f32| Cell {
            domain: "STUDY".into(),
            mode: "LEARN".into(),
            score,
        };
        assert_eq!(cell(0.8).coherence(), 1);
        assert_eq!(cell(0.8).key(), "STUDY×LEARN");
        assert_eq!(cell(0.2).coherence(), 0);
        assert_eq!(cell(0.0).coherence(), -1, "never landed in a cell");
    }
}
