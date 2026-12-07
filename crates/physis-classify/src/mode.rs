//! The explicit map from the corpus's axes onto this tree's axes.
//!
//! The domain pack was written against a different mode vocabulary than
//! `semiotic_grid::MODES`. Only three names overlap (`CREATE`, `REST`,
//! `MAINTAIN`); the rest is a judgement call, so it is written down here, in one
//! table, with the reasoning — rather than sprinkled through the loader where
//! nobody would find it.
//!
//! A mode the table does not cover is **not** mapped to a default. [`map_mode`]
//! returns `None`, the corpus loader skips that entry, and a test fails if the
//! shipped corpus ever contains one. A default would be a quiet lie: every cell
//! count and every planner delta downstream would move with it and nothing would
//! say so.

/// One mapping row: the pack's mode, this tree's mode, and why.
pub struct ModeMapping {
    pub pack: &'static str,
    pub ours: &'static str,
    /// Why this mode and not its neighbour.
    pub why: &'static str,
}

/// The whole mapping, in the pack's own order of frequency.
pub const MAPPING: &[ModeMapping] = &[
    ModeMapping {
        pack: "COMMUNICATION",
        ours: "GUIDE",
        why: "conveying to another; the pack's most common mode (318 domains)",
    },
    ModeMapping {
        pack: "CREATE",
        ours: "CREATE",
        why: "same name, same sense: bringing something into being",
    },
    ModeMapping {
        pack: "MOTION",
        ours: "MOVE",
        why: "translation through space; the grid's MOVE is exactly this",
    },
    ModeMapping {
        pack: "COGNITION",
        ours: "LEARN",
        why: "acquiring or organising understanding, not generating options \
              (that would be BRAINSTORM)",
    },
    ModeMapping {
        pack: "MAINTAIN",
        ours: "MAINTAIN",
        why: "same name: keeping a thing in working order",
    },
    ModeMapping {
        pack: "REST",
        ours: "REST",
        why: "same name",
    },
    ModeMapping {
        pack: "SOCIAL",
        ours: "PLAY",
        why: "relating for its own sake; GUIDE would be instrumental, WORK would \
              be productive, neither is what the pack means",
    },
    ModeMapping {
        pack: "POSSESS",
        ours: "MAINTAIN",
        why: "holding and tending a belonging; the grid has no ownership mode and \
              MAINTAIN is the nearest action",
    },
    ModeMapping {
        pack: "STATIVE",
        ours: "SENSE",
        why: "being-in-a-state is observed, not performed; SENSE is the grid's \
              receptive mode",
    },
    ModeMapping {
        pack: "PERSUADE",
        ours: "GUIDE",
        why: "the one entry; guiding someone to a belief",
    },
    ModeMapping {
        pack: "TEACH",
        ours: "GUIDE",
        why: "the one entry; guiding someone to a skill",
    },
];

/// Map a pack mode onto a mode of this tree's axis. `None` means unmapped, and
/// the caller must skip the entry rather than pick something.
pub fn map_mode(pack: &str) -> Option<&'static str> {
    MAPPING.iter().find(|m| m.pack == pack).map(|m| m.ours)
}

/// Whether a corpus domain is on the active domain axis. `EXCHANGE` and
/// `DEFEND` are not: they arrive from the pack's own axis_kinds and have no cell
/// here, so they are excluded and counted instead of being folded into a
/// neighbouring domain.
pub fn on_axis(domain: &str) -> bool {
    physis_machines::semiotic_grid::DEFAULT_DOMAINS.contains(&domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_row_maps_onto_a_real_mode_of_the_axis() {
        for row in MAPPING {
            assert!(
                physis_machines::semiotic_grid::MODES.contains(&row.ours),
                "{} maps to {}, which is not a mode of the grid",
                row.pack,
                row.ours
            );
            assert!(!row.why.is_empty(), "{} has no reason", row.pack);
        }
    }

    #[test]
    fn an_unmapped_mode_is_not_guessed() {
        assert_eq!(map_mode("TELEPORT"), None);
    }

    #[test]
    fn the_domain_axis_admits_five_and_refuses_the_packs_strays() {
        assert!(on_axis("HEAL") && on_axis("STUDY"));
        assert!(!on_axis("EXCHANGE"));
        assert!(!on_axis("DEFEND"));
    }
}
