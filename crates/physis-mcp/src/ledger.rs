//! Per-session MCP usage ledger.
//!
//! The ledger is deliberately small and boring: per tool name, count the calls
//! and the bytes that crossed the protocol boundary. It never stores arguments,
//! tool output, file bodies, or secrets. One bounded summary row per session is
//! appended to `.physis-next/mcp-usage.jsonl`; the file is append-only and is
//! never rewritten.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::schema::ToolOutcome;

#[derive(Debug, Default, Clone)]
struct ToolUsage {
    calls: u64,
    request_bytes: u64,
    text_bytes: u64,
    structured_bytes: u64,
    compact_savings: u64,
}

#[derive(Debug, Clone)]
pub struct UsageLedger {
    session_id: String,
    started_at_unix: u64,
    tools: BTreeMap<String, ToolUsage>,
}

impl Default for UsageLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageLedger {
    pub fn new() -> Self {
        let started_at_unix = now_unix();
        Self {
            session_id: format!("mcp-{}-{started_at_unix}", std::process::id()),
            started_at_unix,
            tools: BTreeMap::new(),
        }
    }

    /// Record one `tools/call`. `compact_savings` is the byte reduction actually
    /// achieved by the compact display arm, or zero when it was not used.
    pub fn record(
        &mut self,
        tool: &str,
        request_bytes: usize,
        outcome: &ToolOutcome,
        compact_savings: usize,
    ) {
        let entry = self.tools.entry(tool.to_string()).or_default();
        entry.calls += 1;
        entry.request_bytes += request_bytes as u64;
        entry.text_bytes += outcome.text.len() as u64;
        entry.structured_bytes += serde_json::to_vec(&outcome.structured)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        entry.compact_savings += compact_savings as u64;
    }

    /// What this session has cost so far: calls, bytes and the tool that
    /// spent the most. Measured, not estimated.
    pub fn budget(&self) -> serde_json::Value {
        let totals = self.totals();
        let (top_tool, top_calls) = self
            .tools
            .iter()
            .max_by_key(|(name, t)| (t.calls, name.as_str()))
            .map(|(name, t)| (name.clone(), t.calls))
            .unwrap_or_else(|| (String::new(), 0));
        serde_json::json!({
            "calls": totals["calls"],
            "request_bytes": totals["request_bytes"],
            "text_bytes": totals["text_bytes"],
            "structured_bytes": totals["structured_bytes"],
            "compact_savings": totals["compact_savings"],
            "top_tool": top_tool,
            "top_tool_calls": top_calls,
            "session_id": self.session_id,
        })
    }

    pub fn calls(&self) -> u64 {
        self.tools.values().map(|t| t.calls).sum()
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    fn totals(&self) -> Value {
        let mut calls = 0;
        let mut request_bytes = 0;
        let mut text_bytes = 0;
        let mut structured_bytes = 0;
        let mut compact_savings = 0;
        for t in self.tools.values() {
            calls += t.calls;
            request_bytes += t.request_bytes;
            text_bytes += t.text_bytes;
            structured_bytes += t.structured_bytes;
            compact_savings += t.compact_savings;
        }
        json!({
            "calls": calls,
            "request_bytes": request_bytes,
            "text_bytes": text_bytes,
            "structured_bytes": structured_bytes,
            "compact_savings": compact_savings,
        })
    }

    /// Authoritative current-session table. `rows` is shaped for the compact
    /// display arm; the totals remain top-level so a client can read either.
    pub fn structured(&self) -> Value {
        let rows: Vec<Value> = self
            .tools
            .iter()
            .map(|(tool, t)| {
                json!({
                    "tool": tool,
                    "calls": t.calls,
                    "request_bytes": t.request_bytes,
                    "text_bytes": t.text_bytes,
                    "structured_bytes": t.structured_bytes,
                    "compact_savings": t.compact_savings,
                })
            })
            .collect();
        let totals = self.totals();
        json!({
            "source": "session",
            "session_id": self.session_id,
            "started_at_unix": self.started_at_unix,
            "calls": totals["calls"],
            "request_bytes": totals["request_bytes"],
            "text_bytes": totals["text_bytes"],
            "structured_bytes": totals["structured_bytes"],
            "compact_savings": totals["compact_savings"],
            "totals": totals,
            "rows": rows,
        })
    }

    pub fn text(&self) -> String {
        let totals = self.totals();
        let mut out = format!(
            "session {} calls={} request={}B text={}B structured={}B compact_saved={}B\n",
            self.session_id,
            totals["calls"],
            totals["request_bytes"],
            totals["text_bytes"],
            totals["structured_bytes"],
            totals["compact_savings"],
        );
        for (tool, t) in &self.tools {
            out.push_str(&format!(
                "{tool} calls={} request={}B text={}B structured={}B compact_saved={}B\n",
                t.calls, t.request_bytes, t.text_bytes, t.structured_bytes, t.compact_savings
            ));
        }
        out
    }

    pub fn outcome(&self) -> ToolOutcome {
        ToolOutcome::ok(self.structured(), self.text())
    }

    /// Append one summary row for this session. No bodies, no arguments, no
    /// secrets: counts and byte totals only.
    pub fn append_summary(&self, root: &Path) -> std::io::Result<()> {
        if self.calls() == 0 {
            return Ok(());
        }
        let path = log_path(root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|(tool, t)| {
                json!({
                    "tool": tool,
                    "calls": t.calls,
                    "request_bytes": t.request_bytes,
                    "text_bytes": t.text_bytes,
                    "structured_bytes": t.structured_bytes,
                    "compact_savings": t.compact_savings,
                })
            })
            .collect();
        let row = json!({
            "session_id": self.session_id,
            "started_at_unix": self.started_at_unix,
            "ended_at_unix": now_unix(),
            "calls": self.calls(),
            "request_bytes": self.totals()["request_bytes"],
            "text_bytes": self.totals()["text_bytes"],
            "structured_bytes": self.totals()["structured_bytes"],
            "compact_savings": self.totals()["compact_savings"],
            "tools": tools,
        });
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", serde_json::to_string(&row)?)?;
        Ok(())
    }
}

/// The usage surface. Over MCP it reports the live session; through the CLI
/// (no live ledger) it reports the most recent bounded history.
pub fn usage_outcome(ledger: Option<&UsageLedger>, root: &Path) -> ToolOutcome {
    if let Some(ledger) = ledger {
        return ledger.outcome();
    }
    let rows = history_rows(root);
    let count = rows.len();
    let structured = json!({
        "source": "history",
        "rows": rows,
        "count": count,
        "note": "live per-session usage is available from the MCP server; this reads the bounded summary log",
    });
    let text = if count == 0 {
        "no recorded MCP usage sessions".to_string()
    } else {
        format!("{count} recorded MCP usage sessions (newest first)")
    };
    ToolOutcome::ok(structured, text)
}

pub fn log_path(root: &Path) -> PathBuf {
    log_path_with(root, &physis_config::env::system())
}

/// [`log_path`] under an injected environment (Law 7: the process environment
/// is not an invisible input; hermetic tests can redirect the ledger).
pub fn log_path_with(root: &Path, env: &dyn physis_config::env::Env) -> PathBuf {
    if let Some(p) = env.get("PHYSIS_MCP_USAGE_LOG") {
        return PathBuf::from(p);
    }
    root.join(".physis-next/mcp-usage.jsonl")
}

fn history_rows(root: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(log_path(root)) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .take(100)
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The recorded budget across the S8 summary log: calls, bytes and the tool
/// that spent the most. Bounded to the last 100 session rows.
pub fn history_budget(root: &Path) -> serde_json::Value {
    use std::collections::BTreeMap;
    let rows = history_rows(root);
    let mut calls = 0u64;
    let mut request_bytes = 0u64;
    let mut text_bytes = 0u64;
    let mut structured_bytes = 0u64;
    let mut per_tool: BTreeMap<String, u64> = BTreeMap::new();
    for row in &rows {
        calls += row["calls"].as_u64().unwrap_or(0);
        request_bytes += row["request_bytes"].as_u64().unwrap_or(0);
        text_bytes += row["text_bytes"].as_u64().unwrap_or(0);
        structured_bytes += row["structured_bytes"].as_u64().unwrap_or(0);
        if let Some(items) = row["rows"].as_array() {
            for item in items {
                let name = item["tool"].as_str().unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                *per_tool.entry(name.to_string()).or_insert(0) +=
                    item["calls"].as_u64().unwrap_or(0);
            }
        }
    }
    let (top_tool, top_calls) = per_tool
        .iter()
        .max_by_key(|(name, calls)| (**calls, name.as_str()))
        .map(|(name, calls)| (name.clone(), *calls))
        .unwrap_or_default();
    serde_json::json!({
        "source": "history",
        "sessions": rows.len(),
        "calls": calls,
        "request_bytes": request_bytes,
        "text_bytes": text_bytes,
        "structured_bytes": structured_bytes,
        "top_tool": top_tool,
        "top_tool_calls": top_calls,
    })
}

/// Attach the session budget to a tool outcome.
///
/// The guide is the agentic-operations hook: an agent that asks "what should
/// I do" also gets "what has this session cost so far", measured from the
/// same ledger that records every call.
pub fn attach_session_budget(
    o: &mut crate::schema::ToolOutcome,
    ledger: &UsageLedger,
    root: &Path,
) {
    let live = ledger.budget();
    // The guide is often the first call of a session, so a live ledger of
    // zero calls says nothing useful. Fall back to the recorded S8 history —
    // the same source `physis.usage` reads — and label which one it is.
    let budget = if live["calls"].as_u64().unwrap_or(0) > 0 {
        live
    } else {
        history_budget(root)
    };
    o.structured["session_budget"] = budget.clone();
    let line = format!(
        "session budget: {} call(s), {}B request, {}B text, {}B structured, top tool {} ({} call(s))",
        budget["calls"],
        budget["request_bytes"],
        budget["text_bytes"],
        budget["structured_bytes"],
        budget["top_tool"],
        budget["top_tool_calls"],
    );
    o.text.push('\n');
    o.text.push_str(&line);
    o.text.push('\n');
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_budget_counts_calls_bytes_and_top_tool() {
        use crate::schema::ToolOutcome;
        let mut ledger = UsageLedger::new();
        let ok = ToolOutcome::ok(serde_json::json!({"rows": []}), "guide".to_string());
        ledger.record("physis.search", 120, &ok, 0);
        ledger.record("physis.search", 120, &ok, 0);
        ledger.record("physis.observe", 40, &ok, 0);

        let budget = ledger.budget();
        assert_eq!(budget["calls"], 3, "every call counts");
        assert_eq!(budget["top_tool"], "physis.search", "the busiest tool");
        assert_eq!(budget["top_tool_calls"], 2);
        assert!(budget["request_bytes"].as_u64().unwrap() >= 280);

        let mut outcome = ok.clone();
        attach_session_budget(&mut outcome, &ledger, std::path::Path::new("/nonexistent"));
        assert_eq!(outcome.structured["session_budget"]["calls"], 3);
        assert!(
            outcome.text.contains("session budget"),
            "the guide text names the budget: {}",
            outcome.text
        );
        assert!(outcome.text.contains("physis.search"), "{}", outcome.text);
    }

    use super::*;

    fn outcome(text: &str, structured: Value) -> ToolOutcome {
        ToolOutcome::ok(structured, text.to_string())
    }

    #[test]
    fn counts_calls_and_byte_accounting() {
        let mut ledger = UsageLedger::new();
        let out = outcome(
            "row one\nrow two\n",
            json!({"rows":[{"id":"file:a.rs"},{"id":"file:b.rs"}]}),
        );
        ledger.record("physis.search", 42, &out, 0);
        ledger.record("physis.search", 8, &out, 3);
        ledger.record("physis.context", 10, &out, 0);

        let s = ledger.structured();
        assert_eq!(s["calls"], 3);
        assert_eq!(s["request_bytes"], 60);
        assert_eq!(s["text_bytes"], out.text.len() as u64 * 3);
        assert_eq!(s["compact_savings"], 3);
        assert_eq!(s["rows"].as_array().unwrap().len(), 2);
        let search = s["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["tool"] == "physis.search")
            .unwrap();
        assert_eq!(search["calls"], 2);
        assert_eq!(search["compact_savings"], 3);
    }

    #[test]
    fn summary_is_append_only_and_contains_no_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = UsageLedger::new();
        ledger.record(
            "physis.read",
            11,
            &outcome(
                "SECRET_BODY_SHOULD_NOT_APPEAR",
                json!({"body":"SECRET_BODY_SHOULD_NOT_APPEAR"}),
            ),
            0,
        );
        ledger.append_summary(dir.path()).unwrap();
        ledger.append_summary(dir.path()).unwrap();

        let path = log_path(dir.path());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "history was rewritten: {text}");
        assert!(!text.contains("SECRET_BODY_SHOULD_NOT_APPEAR"));
        let row: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(row["calls"], 1);
        assert!(row["tools"].as_array().unwrap()[0].get("tool").is_some());
        assert!(row["tools"].as_array().unwrap()[0].get("text").is_none());
    }

    #[test]
    fn history_is_newest_first_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = UsageLedger::new();
        first.record("physis.search", 1, &outcome("x", json!({})), 0);
        first.append_summary(dir.path()).unwrap();
        let mut second = UsageLedger::new();
        second.record("physis.context", 2, &outcome("y", json!({})), 0);
        second.append_summary(dir.path()).unwrap();

        let usage = usage_outcome(None, dir.path());
        assert_eq!(usage.structured["count"], 2);
        assert_eq!(
            usage.structured["rows"][0]["tools"][0]["tool"],
            "physis.context"
        );
    }
}
