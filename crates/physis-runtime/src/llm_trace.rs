//! LLM thought-trace capture: what was asked, what came back, kept as evidence.
//!
//! This is the §1 envelope from
//! `docs/plans/2026-11-09-trace-capture-and-dialogue.md`, in its smallest
//! honest form: one append-only row per model round-trip, holding
//!
//! - the **prompt digest** (sha256) and byte count, never the prompt body —
//!   a prompt carries repository text, and the log is read by everything;
//! - the **reply**, redacted through the store's single credential scrubber
//!   and bounded, so a leaked secret cannot enter history and a runaway answer
//!   cannot make the log expensive;
//! - the provider label and latency, so "was a model involved, and how slow"
//!   is a field, not an inference.
//!
//! The reply is stored **raw**, not re-parsed: the parser is deterministic and
//! cheap, so `show` can re-apply it and a reader sees exactly what the model
//! said. Storing a parsed form would launder a wrong reply into a tidy one.
//!
//! Nothing here promotes a trace into a rule. Distillation into
//! `physis_cognition::Quarantine` stays a separate, explicit step: a captured
//! trace is evidence, never a capability.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use physis_kernel::Observation;
use physis_store::StorePaths;
use serde::{Deserialize, Serialize};

#[path = "llm_trace_ir.rs"]
pub mod ir;
use sha2::{Digest, Sha256};

/// File name under the store root.
pub const TRACE_FILE: &str = "llm-traces.jsonl";
/// Replies are bounded: a trace is a receipt, not an archive.
pub const MAX_REPLY_BYTES: usize = 4096;

/// One captured model round-trip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmTrace {
    pub seq: u64,
    pub at: String,
    /// Who asked (`cli`, `chat`, a test).
    pub actor: String,
    /// Provider/model label from the resolver, e.g. `ollama:gemma4:e2b`.
    pub backend: String,
    /// sha256 of the exact prompt sent. The body is deliberately absent.
    pub prompt_digest: String,
    pub prompt_bytes: usize,
    /// Redacted, bounded reply. Empty on transport failure.
    pub reply: String,
    pub reply_bytes: usize,
    /// True when the reply was cut at [`MAX_REPLY_BYTES`].
    pub truncated: bool,
    /// `reply` | `transport-error` | `unavailable`
    pub outcome: String,
    pub latency_ms: u64,
}

impl LlmTrace {
    /// sha256 of a reply, so "same answer twice" is checkable without diffing
    /// bodies.
    pub fn reply_digest(&self) -> String {
        digest(&self.reply)
    }
}

/// sha256 hex of `text`.
pub fn digest(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    format!("{:x}", h.finalize())
}

/// Path of the trace log for a store.
pub fn trace_log(paths: &StorePaths) -> PathBuf {
    paths.root.join(TRACE_FILE)
}

/// Redact through the store's single scrubber (one implementation, no drift).
fn redact(text: &str) -> String {
    let mut obs = Observation::new("llm-trace", "reply").with_body(text.to_string());
    physis_store::redact::scrub(&mut obs);
    obs.body
}

/// Append one trace. `reply: None` records a transport failure, because a
/// failed call is also something that happened and a gap would look like the
/// call was never made.
pub fn record(
    paths: &StorePaths,
    actor: &str,
    backend: &str,
    prompt: &str,
    reply: Option<&str>,
    latency_ms: u64,
) -> anyhow::Result<LlmTrace> {
    let path = trace_log(paths);
    let seq = load(&path).last().map(|t| t.seq + 1).unwrap_or(0);
    let raw = reply.unwrap_or("");
    let redacted = redact(raw);
    let truncated = raw.len() > MAX_REPLY_BYTES;
    let mut end = redacted.len().min(MAX_REPLY_BYTES);
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    let bounded = redacted[..end].to_string();
    let trace = LlmTrace {
        seq,
        at: chrono::Utc::now().to_rfc3339(),
        actor: actor.to_string(),
        backend: backend.to_string(),
        prompt_digest: digest(prompt),
        prompt_bytes: prompt.len(),
        reply_bytes: raw.len(),
        reply: bounded,
        truncated,
        outcome: if reply.is_some() {
            "reply".to_string()
        } else {
            "transport-error".to_string()
        },
        latency_ms,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    writeln!(f, "{}", serde_json::to_string(&trace)?)?;
    Ok(trace)
}

/// Record against a world root.
///
/// Surfaces (CLI, MCP) must not build `StorePaths` themselves — the facade
/// guard exists so a store-layout change is one edit, not a sweep — so this is
/// the entry point they use.
pub fn record_for_root(
    root: &Path,
    actor: &str,
    backend: &str,
    prompt: &str,
    reply: Option<&str>,
    latency_ms: u64,
) -> anyhow::Result<LlmTrace> {
    record(
        &StorePaths::for_tree(root),
        actor,
        backend,
        prompt,
        reply,
        latency_ms,
    )
}

/// Load every trace for a world root.
pub fn load_for_root(root: &Path) -> Vec<LlmTrace> {
    load(&trace_log(&StorePaths::for_tree(root)))
}

/// Load every trace (tolerates a torn tail, like the other append-only logs).
pub fn load(path: &Path) -> Vec<LlmTrace> {
    let Ok(f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_before_the_reply_byte_limit() {
        let paths = temp_paths("boundary");
        let raw = format!("{}sk-{}", "x".repeat(MAX_REPLY_BYTES - 16), "a".repeat(40));
        let trace = record(&paths, "test", "fake", "prompt", Some(&raw), 1).unwrap();
        assert!(
            !trace.reply.contains("sk-"),
            "credential fragment persisted"
        );
        assert!(trace.reply.len() <= MAX_REPLY_BYTES);
        let raw = format!("{}é", "x".repeat(MAX_REPLY_BYTES - 1));
        let trace = record(&paths, "test", "fake", "prompt", Some(&raw), 1).unwrap();
        assert!(
            trace.reply.len() <= MAX_REPLY_BYTES,
            "UTF-8 crossed byte limit"
        );
    }

    fn temp_paths(tag: &str) -> StorePaths {
        let p = std::env::temp_dir().join(format!("physis-trace-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        let paths = StorePaths::for_tree(&p);
        paths.ensure().unwrap();
        paths
    }

    #[test]
    fn a_trace_records_the_digest_not_the_prompt_and_redacts_the_reply() {
        let paths = temp_paths("digest");
        let prompt = "SECRET_SOURCE_TEXT=fn main(){}";
        let trace = record(
            &paths,
            "test",
            "stub:model",
            prompt,
            Some("use OPENAI_API_KEY=sk-live-abcdefghijklmnop please"),
            12,
        )
        .unwrap();
        assert_eq!(trace.prompt_digest, digest(prompt));
        assert_eq!(trace.prompt_bytes, prompt.len());
        let line = std::fs::read_to_string(trace_log(&paths)).unwrap();
        assert!(
            !line.contains("SECRET_SOURCE_TEXT"),
            "the prompt body must never be written: {line}"
        );
        assert!(
            !trace.reply.contains("sk-live-abcdefghijklmnop"),
            "{}",
            trace.reply
        );
        assert!(trace.reply.contains("token-shaped") || trace.reply.contains("<redacted"));
        assert_eq!(trace.outcome, "reply");
    }

    #[test]
    fn a_transport_failure_is_recorded_as_an_event() {
        let paths = temp_paths("error");
        let trace = record(&paths, "test", "stub:model", "q", None, 3).unwrap();
        assert_eq!(trace.outcome, "transport-error");
        assert!(trace.reply.is_empty());
        // The failure is still a row: a missing row would read as "never called".
        assert_eq!(load(&trace_log(&paths)).len(), 1);
    }

    #[test]
    fn replies_are_bounded_and_seq_is_monotonic() {
        let paths = temp_paths("bound");
        let long = "x".repeat(MAX_REPLY_BYTES + 100);
        let first = record(&paths, "a", "m", "p1", Some(&long), 1).unwrap();
        let second = record(&paths, "b", "m", "p2", Some("ok"), 1).unwrap();
        assert!(first.truncated);
        assert_eq!(first.reply.len(), MAX_REPLY_BYTES);
        assert_eq!(first.reply_bytes, MAX_REPLY_BYTES + 100);
        assert_eq!((first.seq, second.seq), (0, 1));
        assert_eq!(load(&trace_log(&paths)).len(), 2);
    }
}
