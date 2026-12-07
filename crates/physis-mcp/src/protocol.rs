//! JSON-RPC / MCP protocol handling. MCP `2025-06-18` over newline-delimited
//! stdio. Pure over (Server, request) so the whole protocol is testable
//! without a live pipe.

use std::path::{Path, PathBuf};

use physis_config::env::Env;
use physis_runtime::Runtime;
use serde_json::{json, Value};

use crate::ledger::UsageLedger;
use crate::schema::Access;
use crate::{resources, tools};

/// MCP protocol revision this server speaks (plan §2).
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// The MCP notification for "a resource set changed".
///
/// The method name is fixed by the spec (`notifications/resources/list_changed`,
/// snake_case, no `$/` prefix). The server previously emitted
/// `$/mcp/resources/listChanged`, which is not an MCP method at all — a
/// conformant client silently ignores it and never learns about the change.
pub fn resources_list_changed() -> Value {
    json!({"method": "notifications/resources/list_changed", "params": {}})
}

/// Drain queued notifications in FIFO order.
pub fn drain_outbox(server: &mut Server) -> Vec<Value> {
    std::mem::take(&mut server.outbox)
}

/// Human label for the active surface tier, echoed in `tools/list`.
fn surface_label(mode: &str) -> &'static str {
    match mode.trim() {
        "" | "full" => "full",
        "core" | "minimal" => "core",
        "native" => "native",
        "engineering" => "engineering",
        m if m.starts_with("area:") => "area",
        _ => "full",
    }
}

pub struct Server {
    pub rt: Runtime,
    pub root: PathBuf,
    /// Outbound notifications queued by tools (subscriptions, list-changed).
    pub outbox: Vec<Value>,
    /// Per-process tool usage counters. Persisted once on drop.
    pub ledger: UsageLedger,
    /// Per-process tool options that are not derived from the world
    /// (`physis serve --relate-store`). Default = today's resolution.
    pub options: crate::tools::ToolOptions,
}

impl Server {
    pub fn load(root: &Path) -> anyhow::Result<Self> {
        Self::load_with_env(root, &physis_config::env::system())
    }

    /// As [`load`](Self::load), with the store redirect decided by the
    /// caller's `Env` (branch-scoped worlds).
    pub fn load_with_env(root: &Path, env: &dyn physis_config::env::Env) -> anyhow::Result<Self> {
        Ok(Self {
            rt: Runtime::load_with_env(root, env)?,
            root: root.to_path_buf(),
            outbox: Vec::new(),
            ledger: UsageLedger::new(),
            options: crate::tools::ToolOptions::default(),
        })
    }

    /// Attach per-process tool options (`physis serve --relate-store <path>`).
    ///
    /// Builder form on purpose: the handle carries the option, so no global
    /// and no environment variable can change what a tool reads underneath a
    /// client. Callers that do not opt in keep the default resolution.
    pub fn with_options(mut self, options: crate::tools::ToolOptions) -> Self {
        self.options = options;
        self
    }

    /// Handle one JSON-RPC message; `None` for notifications.
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let method = msg.get("method")?.as_str()?;
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => Some(Self::ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    // Only advertise what is actually implemented. This server
                    // has no `resources/subscribe` handler and never emits
                    // `notifications/tools/list_changed` (the catalogue is fixed
                    // for the process lifetime), so claiming those capabilities
                    // makes a conformant client subscribe and then receive
                    // -32601. `resources.listChanged` IS honored: tools that
                    // change a resource set queue the notification.
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "resources": {"subscribe": false, "listChanged": true},
                    },
                    "serverInfo": {"name": "physis", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Physis semantic operating interface: search/context over a snapshot, observation memory, registered-adapter delegation. For repository questions call physis.explore or physis.search before grep/read: they return a bounded packet with receipts, and you should reuse what the packet contains instead of re-reading those files. All results carry structured data (structuredContent).",
                }),
            )),
            // `notifications/cancelled` is accepted and ignored: the stdio
            // transport is single-threaded and handles one message to
            // completion, so no request can ever be in flight to cancel.
            "notifications/initialized" | "notifications/cancelled" => None,
            "ping" => Some(Self::ok(id, json!({}))),
            "tools/list" => {
                // Surface mode: PHYSIS_MCP_SURFACE selects a tier.
                //   unset | full      -> the whole catalogue (back-compat)
                //   core | minimal   -> the minimum agent loop
                //   engineering     -> seven read-only structural tools
                //   area:<name>      -> core plus one functional area
                // Nothing is hidden: `physis.describe` pages the rest back in
                // within the same session. Surface selection is discovery only;
                // it does not gate `tools/call` or change access classes.
                let mode = physis_config::env::system().get_or("PHYSIS_MCP_SURFACE", "");
                let selected = tools::tools_with_mode(&mode);
                // Deprecated aliases stay callable but are not advertised:
                // two names for one behavior costs catalogue bytes every turn
                // and makes the model choose between them.
                let tl: Vec<Value> = selected
                    .iter()
                    .filter(|t| !tools::is_deprecated(t.name))
                    .map(tools::tool_json)
                    .collect();
                Some(Self::ok(
                    id,
                    json!({"tools": tl, "surface": surface_label(&mode), "count": tl.len()}),
                ))
            }
            "tools/describe" => {
                // Non-standard but widely useful: fetch one tool's full
                // definition without paying for the catalogue. An agent on a
                // narrow surface uses this to check one capability.
                let name = msg
                    .pointer("/params/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let selected = tools::tools_with_mode(
                    &physis_config::env::system().get_or("PHYSIS_MCP_SURFACE", ""),
                );
                match selected.iter().find(|t| t.name == name) {
                    Some(t) => Some(Self::ok(id, tools::tool_json(t))),
                    None => Some(Self::ok(
                        id,
                        json!({"error": format!("no tool {name} on the active surface"),
                               "hint": "call tools/list, or physis.describe for the area index"}),
                    )),
                }
            }
            "tools/call" => {
                let name = msg
                    .pointer("/params/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let args = msg
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let request_bytes = serde_json::to_vec(msg.get("params").unwrap_or(&Value::Null))
                    .map(|v| v.len())
                    .unwrap_or(0);
                let mut outcome = tools::call_with_options(
                    &mut self.rt,
                    &self.root,
                    name,
                    &args,
                    Some(&self.ledger),
                    &self.options,
                );
                // Tokensave: opt-in compact display arm (keys once, pipe rows;
                // GCF concept via CodeGraphContext, MIT). structuredContent is
                // never touched, and the display changes only when it shrinks.
                let before_compact = outcome.text.len();
                let (compact, explicit) =
                    crate::compact::chosen(&args, crate::compact::requested());
                if !outcome.is_error && compact {
                    // An explicit `format=compact` gets the format it asked
                    // for; the env switch keeps the shrink-if-smaller rule.
                    outcome.text = if explicit {
                        crate::compact::render(&outcome.structured, &outcome.text)
                    } else {
                        crate::compact::render_if_smaller(&outcome.structured, &outcome.text)
                    };
                }
                let compact_savings = before_compact.saturating_sub(outcome.text.len());
                self.ledger
                    .record(name, request_bytes, &outcome, compact_savings);
                // Drain any notifications the tool queued (subscriptions/list-changed).
                if let Some(first) = outcome.notification.take() {
                    self.outbox.push(first);
                }
                Some(Self::ok(
                    id,
                    json!({
                        "content": [{"type": "text", "text": outcome.text}],
                        "structuredContent": outcome.structured,
                        "isError": outcome.is_error,
                    }),
                ))
            }
            "resources/list" => Some(Self::ok(id, resources::list(&self.rt, &self.root))),
            "resources/templates/list" => {
                let l = resources::list(&self.rt, &self.root);
                Some(Self::ok(
                    id,
                    json!({"resourceTemplates": l["resourceTemplates"]}),
                ))
            }
            "resources/read" => {
                let uri = msg
                    .pointer("/params/uri")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                match resources::read(&self.rt, &self.root, uri) {
                    Ok(v) => Some(Self::ok(id, v)),
                    Err(e) => Some(Self::err(id, -32002, &e)),
                }
            }
            other => Some(Self::err(id, -32601, &format!("method not found: {other}"))),
        }
    }

    fn ok(id: Value, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    }
    fn err(id: Value, code: i64, message: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.ledger.append_summary(&self.root);
    }
}

/// Report every tool's declared access class (security self-description).
pub fn access_matrix() -> Vec<(&'static str, Access)> {
    tools::tools().iter().map(|t| (t.name, t.access)).collect()
}

#[cfg(test)]
mod surface_label_tests {
    use super::surface_label;

    #[test]
    fn engineering_surface_has_its_own_protocol_label() {
        assert_eq!(surface_label("engineering"), "engineering");
        assert_eq!(surface_label(" full "), "full");
        assert_eq!(surface_label("area:object"), "area");
    }
}
