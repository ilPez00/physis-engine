//! physis-store: append-only JSONL logs under `.physis-next/`.
//!
//! Layout: `observations.jsonl`, `events.jsonl`, `revisions.jsonl`.
//! Reads take the valid prefix and report a truncated tail instead of
//! failing: a torn last line is crash evidence, not data loss.

pub mod log;
pub mod psychopomp;
pub mod redact;
pub mod revision;
pub mod rowsource;
pub mod transparency;

// `StorePaths::for_tree_with` takes `&dyn physis_config::env::Env`, so
// the environment abstraction is already part of this crate's public
// API. Re-exported here so a caller that resolves a store through an
// injected `Env` (e.g. physis-task's ambient capture) does not need a
// second, direct dependency on physis-config to name the trait.
pub use physis_config::env;

pub use log::{
    append_event, append_events, append_observation, append_observation_if, append_observations,
    append_observations_if, load_events, load_events_since, load_observations, with_session,
    ConsumerCursor, StorePaths, STORE_DIR_ENV,
};
pub use revision::{
    commit_event, commit_event_with_provenance, materialize, replay_twice_equal, revision_for,
    Snapshot,
};
pub use rowsource::{row_to_observation, IndexedRow, RowSource};
