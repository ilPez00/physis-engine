//! `physis biography` — the living biography of one object (magic track M1).
//!
//! The implementation lives in `physis-query` so the GUI and MCP surfaces
//! share it; this module is the CLI-facing re-export.

pub use physis_query::biography::{biography, Biography, BiographyEntry};
