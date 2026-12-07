//! Observation: what happened or was seen. Never a claim of truth.
//!
//! Salvage provenance: `physis-core@3a7321a src/observe.rs` (master 1007-line
//! variant: bucket/event/watcher, interval semantics, provenance-in-record,
//! `watch_fs`/`watch_git`/`watch_shell`) reconciled with the `e367328` slim
//! fork. Receipt: `migrations/receipts/observation_log.yaml`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Free-form bucket: `fs`, `git`, `cargo`, `rust`, `terminal`, `model`…
/// New sources are new strings, not migrations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObservationSource(pub String);

/// One thing seen. Flat body on purpose: structure is imposed later by the
/// layer above, and may be imposed differently tomorrow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// Monotonic per-log sequence; the address claims cite.
    pub seq: u64,
    pub at: DateTime<Utc>,
    /// How long it went on. None = an instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub source: ObservationSource,
    /// What was seen: a path, a command, a commit hash, a symbol.
    pub subject: String,
    #[serde(default)]
    pub body: String,
    /// Which watcher produced this (walk-back address for claims).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produced_by: Option<String>,
    /// Typed facts about what was seen, alongside the free-text body.
    ///
    /// `body` is prose written by a producer; these are fields a consumer can
    /// check. Empty is the default, so a log written before this field existed
    /// deserializes unchanged, and an observation that carries nothing new
    /// serializes exactly as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, String>,
}

impl Observation {
    pub fn new(source: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            seq: 0,
            at: Utc::now(),
            duration_ms: None,
            source: ObservationSource(source.into()),
            subject: subject.into(),
            body: String::new(),
            produced_by: None,
            props: BTreeMap::new(),
        }
    }
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }
    pub fn lasting(mut self, duration_ms: u64) -> Self {
        self.duration_ms = if duration_ms > 0 {
            Some(duration_ms)
        } else {
            None
        };
        self
    }
    pub fn by(mut self, watcher: impl Into<String>) -> Self {
        self.produced_by = Some(watcher.into());
        self
    }
    /// Record one typed fact. Values are strings because the log is text and a
    /// consumer that needs a number parses it; the alternative is a second
    /// schema the log would have to carry.
    pub fn prop(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.props.insert(key.into(), value.into());
        self
    }
    /// The typed fact `key`, if this observation recorded one.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.props.get(key).map(String::as_str)
    }
    /// Interval overlap: answers "what was happening while X" as a query.
    pub fn overlaps(&self, other: &Observation) -> bool {
        let end = |o: &Observation| o.at.timestamp_millis() + o.duration_ms.unwrap_or(0) as i64;
        self.at.timestamp_millis() < end(other) && other.at.timestamp_millis() < end(self)
    }
}

/// Rank of a recorded `class` label. Unknown is `u8::MAX` (fail closed): a
/// label nobody recognizes must not read as the least restrictive one. Absent
/// is a different answer and stays absent — "unknown" is not "public".
pub fn recorded_class_rank(class: &str) -> u8 {
    match class.to_ascii_lowercase().as_str() {
        "public" => 0,
        "internal" => 1,
        "restricted" => 2,
        "secret" => 3,
        _ => u8::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unrecognized_class_outranks_every_known_one() {
        assert!(recorded_class_rank("Secret!") > recorded_class_rank("secret"));
        assert_eq!(recorded_class_rank("restricted"), 2);
    }

    /// The compatibility claim, tested rather than asserted: a line written
    /// before `props` existed must load unchanged, and must not gain the field
    /// when it is written again.
    #[test]
    fn a_log_line_written_before_props_still_deserializes() {
        let line = r#"{"seq":1,"at":"2026-11-04T00:00:00Z","source":"fs","subject":"file:a.rs","body":"bytes:1"}"#;
        let observation: Observation = serde_json::from_str(line).expect("old line must load");
        assert!(observation.props.is_empty());
        let rewritten = serde_json::to_string(&observation).unwrap();
        assert!(
            !rewritten.contains("props"),
            "empty props must not be written: {rewritten}"
        );
    }

    /// And the new field survives the log round trip with its values intact.
    #[test]
    fn props_survive_a_round_trip() {
        let observation = Observation::new("world", "write|src/lib.rs")
            .prop("path", "src/lib.rs")
            .prop("bytes", "1182");
        let line = serde_json::to_string(&observation).unwrap();
        let back: Observation = serde_json::from_str(&line).unwrap();
        assert_eq!(back.get("path"), Some("src/lib.rs"));
        assert_eq!(back.get("bytes"), Some("1182"));
        assert_eq!(back.get("action_id"), None);
    }
}
