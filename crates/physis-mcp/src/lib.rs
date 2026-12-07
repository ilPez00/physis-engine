//! physis-mcp — the canonical Physis MCP server.
//!
//! Thin protocol projection over Runtime/services (plan:
//! docs/plans/2026-09-24-mcp-canonical.md). No domain logic lives here: every
//! tool arm is a typed call into physis-runtime / physis-agent /
//! physis-registry / physis-store. Replaces apps/physis-cli/src/mcp.rs
//! (moved, not deleted) and merges the PROLIVE system-serve surface.

pub mod bridge;
pub mod compact;
pub mod contract;
pub mod diagnose;
pub mod health;
pub mod ledger;
mod memory;
#[cfg(test)]
mod prometheus_tests;
mod protocol;
pub mod relate;
pub mod resources;
pub mod schema;
#[cfg(test)]
mod tests;
// Public so the CLI can dispatch through the same function the MCP server does.
// Parity between the two surfaces then costs one implementation instead of two
// that drift: every CLI verb that mirrors a tool calls `tools::call`.
pub mod tools;
pub mod transport;

pub use protocol::{access_matrix, resources_list_changed, Server, PROTOCOL_VERSION};
pub use schema::{Hit, SearchResponse, ToolOutcome};
pub use tools::ToolOptions;
pub use transport::{
    serve, serve_http, serve_http_with_env, serve_http_with_options, serve_with_env,
    serve_with_options,
};
