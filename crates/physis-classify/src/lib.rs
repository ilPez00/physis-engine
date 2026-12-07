//! Scoring text into a cell of the semiotic grid — and refusing when it cannot.
//!
//! The grid is the coordinate system (`physis_machines::semiotic_grid`): a
//! domain says what the work is for, a mode says what is being done, and a cell
//! is the pair. This crate is the half that was missing: given text, which cell
//! does it land in, and how sure is that.
//!
//! ## The corpus, and where it came from
//!
//! `data/` holds the domain pack from the retired engine: 37 JSON files, 970
//! domains, 7,376 hints. It was copied verbatim on operator instruction
//! (2026-11-10) — the repository is private for now and the licensing question
//! is deferred, deliberately and on the record. Two consequences are visible in
//! code rather than hidden in a comment:
//!
//! - **The mode axis is the pack's, not ours.** The pack uses
//!   `COMMUNICATION, CREATE, COGNITION, MOTION, MAINTAIN, REST, SOCIAL, POSSESS,
//!   STATIVE, PERSUADE, TEACH`; `semiotic_grid::MODES` is a different 14. The
//!   mapping is one explicit table in [`mode`], and a test fails if the corpus
//!   contains a mode it does not cover — no silent fallback.
//! - **Two entries carry a domain off the axis** (`EXCHANGE`, `DEFEND`). They are
//!   excluded and counted, not remapped: inventing a cell for them would put
//!   fabricated structure into every report that reads the grid.
//!
//! ## The refusal that makes this a classifier and not a random number
//!
//! A nearest-neighbour over 970 domains always returns *something*. So:
//!
//! - a **degraded** embedder (random projection, no semantics) cannot measure
//!   similarity, and the answer is [`Outcome::Degraded`] — not a cell;
//! - text whose best score is under [`FLOOR`] is `unknown×unknown`, because the
//!   least-bad cell is still a claim;
//! - empty text is refused before any embedding happens.
//!
//! `planner::CellOutcome::is_covered` depends on exactly this: `unknown` never
//! counts as covered, at any score.

pub mod classify;
pub mod corpus;
pub mod mode;
pub mod refine;

pub use classify::{classify, Outcome, Prepared, Scored, FLOOR};
pub use corpus::{embedded, Corpus, Entry};
pub use mode::{map_mode, on_axis, ModeMapping};
pub use refine::{refine, vote, Declination, Pass, Refined, Stop};

/// One grid cell: a domain and a mode, both from the active axes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Cell {
    pub domain: String,
    pub mode: String,
}

impl Cell {
    pub fn key(&self) -> String {
        format!("{}×{}", self.domain, self.mode)
    }
}
