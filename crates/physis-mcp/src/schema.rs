//! Typed response schemas — the structured-output contract (P0, plan §3).
//!
//! Every MCP tool returns a `ToolOutcome`: machine-readable `structured` JSON
//! is the authoritative result; `text` is a human convenience rendering. No
//! tool may flatten structured data into `items.join("\n")` alone.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// One structured hit from any retrieval tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub object_id: String,
    pub kind: String,
    pub label: String,
    pub score: f64,
    pub excerpt: String,
    /// Incident edge rows for this object (`src --PRED--> dst`), when cheap.
    #[serde(default)]
    pub relations: Vec<String>,
    #[serde(default)]
    pub provenance: Value,
}

/// Retrieval response shared by `physis.search` / `physis.find`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    /// Which retrieval path ran: `exact | substring | graph | bm25 | auto-rrf`.
    pub method: String,
    /// Representation honestly claimed: `lexical`, `structural`, `lexical+structural`.
    /// Never `semantic` unless an embedding-backed stage actually ran.
    pub representation: String,
    pub hits: Vec<Hit>,
    pub truncated: bool,
    /// Degraded-mode note when applicable (e.g. no semantic embedder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One observation row (the memory surface).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservationRow {
    pub seq: u64,
    pub at: String,
    pub source: String,
    pub subject: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produced_by: Option<String>,
}

/// Machine-readable error class.
///
/// An agent can act on `code`; the human message alone forces it to guess
/// whether a failure is worth retrying. The key distinction this fixes:
/// `not_found` and `invalid_argument` were both bare `isError: true` strings,
/// so "you asked for something that does not exist" and "you called it wrong"
/// were indistinguishable to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// Arguments failed validation before dispatch.
    InvalidArgument,
    /// The requested object/tool/uri does not exist. Not retryable as-is.
    NotFound,
    /// The object exists but is corrupt or fails its own validation. Neither
    /// retryable nor "not present": the caller must repair or replace it.
    InvalidNotebook,
    /// A required capability is not built or not enabled in this binary.
    /// Retryable only after a rebuild or a config change.
    Unavailable,
    /// A workspace-boundary or policy refusal (path escape, unsafe executor).
    Refused,
    /// The environment failed (store IO, subprocess, timeout).
    Environment,
    /// An internal error; the message carries the detail.
    Internal,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::InvalidArgument => "invalid_argument",
            ErrorCode::NotFound => "not_found",
            ErrorCode::InvalidNotebook => "invalid_notebook",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::Refused => "refused",
            ErrorCode::Environment => "environment",
            ErrorCode::Internal => "internal",
        }
    }

    /// Whether repeating the identical call could plausibly succeed.
    pub fn retryable(&self) -> bool {
        matches!(self, ErrorCode::Environment)
    }
}

/// Result envelope for every tool call.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub structured: Value,
    pub text: String,
    pub is_error: bool,
    /// Optional MCP notification (`notifications/resources/list_changed`) queued
    /// by a mutating/external tool when a resource set changes as a side
    /// effect. The protocol layer drains this into the server outbox.
    #[allow(dead_code)]
    pub notification: Option<Value>,
}

impl ToolOutcome {
    pub fn ok(structured: Value, text: String) -> Self {
        Self {
            structured,
            text,
            is_error: false,
            notification: None,
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        let m = message.into();
        Self {
            structured: json!({"error": m, "code": ErrorCode::Internal.as_str(),
                "retryable": ErrorCode::Internal.retryable()}),
            text: m,
            is_error: true,
            notification: None,
        }
    }
    /// A classified error. `hint` names the next action when there is one;
    /// recovery hints are the difference between a client that retries and a
    /// client that gives up.
    pub fn err_code(code: ErrorCode, message: impl Into<String>, hint: Option<&str>) -> Self {
        let m = message.into();
        let mut structured = json!({
            "error": m,
            "code": code.as_str(),
            "retryable": code.retryable(),
        });
        if let Some(h) = hint {
            structured["hint"] = json!(h);
        }
        let text = match hint {
            Some(h) => format!("{m}\n{h}"),
            None => m,
        };
        Self {
            structured,
            text,
            is_error: true,
            notification: None,
        }
    }
    /// Render rows as text lines (convenience only — structured is authoritative).
    ///
    /// The authoritative list shape lives in `tools::rows_tool`, which also
    /// injects the structured rows. This helper stays for the single-row and
    /// non-list cases; new list tools should call `tools::rows_tool` so a list
    /// can never ship with its data only in the text arm.
    pub fn with_count(mut structured: Value, count: usize) -> Self {
        structured["count"] = json!(count);
        Self {
            structured,
            text: String::new(),
            is_error: false,
            notification: None,
        }
    }
}

/// Access class every tool must declare (security model, plan §23).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    Mutating,
    Destructive,
    External,
}

impl Access {
    pub fn as_str(&self) -> &'static str {
        match self {
            Access::ReadOnly => "readonly",
            Access::Mutating => "mutating",
            Access::Destructive => "destructive",
            Access::External => "external",
        }
    }
}
