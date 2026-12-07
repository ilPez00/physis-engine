//! MCP shim: the canonical server lives in `crates/physis-mcp` (plan
//! 2026-09-24). This module keeps `Cmd::Serve` wired; the previous inline
//! implementation (11 tools, protocol 2024-11-05, text-only results) was
//! MOVED into physis-mcp and upgraded — protocol 2025-06-18, structured
//! outputs, argument validation, resources, memory tools. No capability lost.

pub use physis_mcp;

/// Serve MCP over stdio, with the store redirect decided by the caller's
/// `Env` (branch-scoped worlds).
pub fn serve_with_env(
    root: &std::path::Path,
    env: &dyn physis_config::env::Env,
) -> anyhow::Result<()> {
    physis_mcp::serve_with_env(root, env)
}
