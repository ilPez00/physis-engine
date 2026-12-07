//! Reading a harness's event stream into session events.
//!
//! A delegation is only evidence if the calls the agent made are recorded, not
//! summarised after the fact. This module turns one JSON line from a harness's
//! stream into zero or one [`ToolCall`]; the caller appends it as
//! `SessionEvent::Action`.
//!
//! Shapes here are measured, not assumed. `opencode run --format json` emits
//! (2026-12-01, 1.19.3):
//!
//! ```json
//! {"type":"tool_use","sessionID":"ses_…","part":{"type":"tool","tool":"bash",
//!  "callID":"call-…","state":{"status":"completed","input":{"command":"…"},
//!  "title":"echo hello > made.txt","metadata":{"exit":0}}}}
//! ```
//!
//! An unknown shape is not an error: an adapter may emit events this module has
//! never seen, and refusing the whole run over one unrecognised line would turn
//! a working delegation into a failed one. It returns `None` and the caller keeps
//! reading.

/// One tool call a harness reported, reduced to what a session records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// Harness id for the call, when the stream carries one.
    pub call_id: Option<String>,
    /// Tool name as the harness spells it (`bash`, `edit`, `read`, …).
    pub tool: String,
    /// One line naming what the call did: the command, the path, the query.
    pub summary: String,
    /// Whether the call finished, failed, or was still running when observed.
    pub status: String,
}

/// Parse one line of a harness stream.
///
/// `None` means "not a tool call, or a shape this module does not recognise" —
/// which is a normal thing for a stream to contain, not a failure.
pub fn tool_call_from_line(line: &str) -> Option<ToolCall> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    // Only `tool_use` carries a completed call. `step_start`/`step_finish`/`text`
    // are conversation furniture and are deliberately not actions: a session
    // records what the agent DID, not that it was thinking.
    if value.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
        return None;
    }
    let part = value.get("part")?;
    let tool = part.get("tool").and_then(|v| v.as_str())?.to_string();
    let call_id = part
        .get("callID")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let state = part.get("state");
    let status = state
        .and_then(|s| s.get("status"))
        .and_then(|v| v.as_str())
        .unwrap_or("reported")
        .to_string();
    // The `title` is the harness's own one-line rendering of the call and is the
    // best summary available without per-tool knowledge; `input` is the fallback
    // for a shape that does not carry a title.
    let summary = state
        .and_then(|s| s.get("title"))
        .and_then(|v| v.as_str())
        .filter(|t| !t.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            state.and_then(|s| s.get("input")).and_then(|input| {
                let text: String = input.to_string().chars().take(160).collect();
                (text != "null" && !text.trim().is_empty()).then_some(text)
            })
        })
        .unwrap_or_else(|| tool.clone());
    Some(ToolCall {
        call_id,
        tool,
        summary,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact line a real `opencode` run emitted, copied from the capture in
    /// `research/loops/results/2026-12-01-agent-session-gap-map/`.
    const REAL: &str = r#"{"type":"tool_use","timestamp":1796154489136,"sessionID":"ses_dccd9a3b4ffeQnyLhPTAZQw9jF","part":{"type":"tool","tool":"bash","callID":"call-d519adb8-6a83-48a4-aa15-273b9849af5a","state":{"status":"completed","input":{"command":"echo hello > made.txt"},"output":"(no output)","metadata":{"output":"(no output)","exit":0,"truncated":false},"title":"echo hello > made.txt","time":{"start":1796154489070,"end":1796154489132}},"id":"prt_2332678e300192XXVG1YGC5fFc","sessionID":"ses_dccd9a3b4ffeQnyLhPTAZQw9jF","messageID":"msg_233266175001gXnd4fbuQqC7t0"}}"#;

    #[test]
    fn a_real_tool_use_line_becomes_one_call() {
        let call = tool_call_from_line(REAL).expect("a tool_use line must parse");
        assert_eq!(call.tool, "bash");
        assert_eq!(call.summary, "echo hello > made.txt");
        assert_eq!(call.status, "completed");
        assert_eq!(
            call.call_id.as_deref(),
            Some("call-d519adb8-6a83-48a4-aa15-273b9849af5a")
        );
    }

    #[test]
    fn conversation_furniture_is_not_an_action() {
        for line in [
            r#"{"type":"step_start","sessionID":"s"}"#,
            r#"{"type":"step_finish","sessionID":"s"}"#,
            r#"{"type":"text","part":{"type":"text","text":"done"}}"#,
        ] {
            assert!(
                tool_call_from_line(line).is_none(),
                "a session records what the agent did, not that it was thinking: {line}"
            );
        }
    }

    #[test]
    fn a_shape_this_module_does_not_know_is_none_not_an_error() {
        for line in [
            "not json at all",
            "[openrtk] rtk binary not found in PATH — plugin disabled",
            r#"{"type":"something_new","part":{}}"#,
            r#"{"type":"tool_use"}"#,
            r#"{"type":"tool_use","part":{"state":{"status":"x"}}}"#,
        ] {
            assert!(tool_call_from_line(line).is_none(), "{line}");
        }
    }

    /// A call the stream announced but never resolved is still a call: the
    /// record says the agent invoked it and that the outcome was not reported.
    /// Dropping it would make the action count depend on how far the run got
    /// before it was interrupted.
    #[test]
    fn a_call_with_no_reported_outcome_is_still_recorded() {
        let call = tool_call_from_line(r#"{"type":"tool_use","part":{"tool":"bash"}}"#).unwrap();
        assert_eq!(call.tool, "bash");
        assert_eq!(call.status, "reported");
        assert_eq!(
            call.summary, "bash",
            "no title, so the tool name is all that is known"
        );
    }

    #[test]
    fn a_call_without_a_title_falls_back_to_its_input() {
        let line = r#"{"type":"tool_use","part":{"tool":"edit","state":{"status":"running","input":{"path":"src/lib.rs"}}}}"#;
        let call = tool_call_from_line(line).unwrap();
        assert_eq!(call.tool, "edit");
        assert_eq!(call.status, "running");
        assert_eq!(call.summary, r#"{"path":"src/lib.rs"}"#);
        assert_eq!(call.call_id, None);
    }
}
