//! Tool dispatch, split by area.
//!
//! The MCP catalogue groups tools into functional areas (`find`, `object`,
//! `ops`, …) so an agent can pull one area at a time instead of the whole
//! catalogue. The dispatcher used to be one 2,000-line `match` in `tools.rs`,
//! which meant the file layout and the catalogue taxonomy were unrelated.
//!
//! Now each area module owns exactly the arms for its area and returns `None`
//! for names it does not handle, so the top-level dispatcher is a short route
//! table. Adding a tool to area X puts its arm in `X.rs`.
//!
//! The split is mechanical: the arm bodies are unchanged, only relocated. The
//! shared helpers the arms use (`s`, `n`, `b`, `rows_tool_strings`, …) stay in
//! `crate::tools` and are re-exported here for the area modules.

pub mod assistant;
pub mod cognition;
pub mod diff;
pub mod find;
pub mod interview;
pub mod language;
pub mod lens;
pub mod memory;
pub mod notebook;
pub mod object;
pub mod ontology;
pub mod ops;
pub mod reasoning;
pub mod relate;
pub mod semantic;
pub mod task;
pub mod workspace;

// Each area module imports the shared helpers it uses; the arm bodies are
// unchanged from the single-dispatcher version.
