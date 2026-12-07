//! Tests for the HUD, grouped by the feature they cover.
//!
//! These lived inside `app.rs`, which had grown to 3,585 lines holding both
//! the HUD state machine and every test for it. Splitting them out means a
//! failure names the feature, and `app.rs` can be read for what it does
//! rather than for what it proves.
//!
//! Each file tests production code that did **not** move.

mod agent_async;
mod agent_exec;
mod architecture;
mod command_palette;
mod compose;
mod counterexample;
mod document_work;
mod editor;
mod graph;
mod help_verb;
pub(crate) mod hermetic;
mod language;
mod module_cycling;
mod notebook;
mod object_link;
mod render;
mod scale;
mod setup_report;
mod shell;
mod textbox;
