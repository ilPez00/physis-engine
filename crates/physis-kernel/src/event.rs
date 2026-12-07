//! Events + revisions. New evidence creates state; history is replayable.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::delta::Delta;
use crate::ids::stable_id;

/// Who/what caused the event: `human:gio`, `watcher:scan`, `agent:opencode`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActorId(pub String);

/// Content-addressed revision: sha of the canonical event prefix.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RevisionId(pub String);

impl RevisionId {
    pub fn of_event_prefix(canonical: &str) -> Self {
        Self(stable_id(&["revision", canonical]))
    }
}

/// Event provenance: answers "which source, which row, which model version".
/// All fields optional except `source` and `recorded_at` so existing events
/// remain valid and replay-stable; physis-pro adopts this struct later
/// (clean-room against physis-pro src/ledger.rs CauseEvent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// Origin: `human:gio`, `watcher:scan`, `agent:opencode`, `mcp:physis.object.patch`.
    pub source: String,
    /// Optional owning table/ledger (e.g. observation log, event log).
    pub table: Option<String>,
    /// Optional row key within that table.
    pub row_key: Option<String>,
    /// Optional cursor watermark the producer was consistent with.
    pub watermark: Option<String>,
    /// Optional model version that produced evidence (if any).
    pub model_stamp: Option<String>,
    /// Optional ontology version the classification used.
    pub ontology_version: Option<String>,
    pub recorded_at: DateTime<Utc>,
}

/// One state-changing event. The delta is the change; `cause` is why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub actor: ActorId,
    #[serde(default)]
    pub cause: String,
    pub delta: Delta,
    /// Observation seqs evidencing this event.
    #[serde(default)]
    pub evidence: Vec<u64>,
    /// Durable provenance for the event (None = pre-provenance; replay-stable).
    #[serde(default)]
    pub provenance: Option<Provenance>,
}

/// A named point in history: the revision id + the event seq it covers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub id: RevisionId,
    pub event_seq: u64,
    pub at: DateTime<Utc>,
}
