//! Persistent prompt-prefix sessions: the append-only side of a provider
//! prompt cache.
//!
//! [`physis_search::SessionPrefix`] renders the bytes; this module keeps them
//! across process boundaries so turn N+1 starts where turn N ended. State is
//! one small JSON file per session under `<store>/session-prefix/`, written
//! atomically.
//!
//! Nothing here talks to a provider. `reuse_ratio` is a byte accounting of the
//! prompt — the share a prefix cache *can* reuse. Only the provider's own
//! usage fields can report an actual cache hit, and that number comes back
//! through `physis cache-usage`, never from here.

use std::path::Path;

use anyhow::{bail, Context, Result};
use physis_search::cache_stable::SessionPrefix;
use serde::{Deserialize, Serialize};

/// Upper bound on committed history. Past it the session refuses new packet
/// lines (reported as `cap_reached`) rather than silently dropping committed
/// evidence or quietly starting a new lineage.
pub const MAX_HISTORY_BYTES: usize = 1 << 20; // 1 MiB

#[derive(Serialize, Deserialize, Default)]
struct Persisted {
    history: String,
    last_prompt: String,
    /// The world id this lineage's header was pinned to. Empty in files written
    /// before this field existed; those re-pin to the current world once.
    #[serde(default)]
    world: String,
}

/// What one advance of a session prefix produced.
#[derive(Debug, Clone, Serialize)]
pub struct SessionAdvance {
    pub session: String,
    pub generation: String,
    pub prefix_hash: String,
    /// The full prompt for this turn (cacheable prefix + volatile suffix).
    pub prompt: String,
    pub prompt_bytes: usize,
    /// `prompt_bytes` minus this turn's volatile suffix — the bytes a later
    /// turn can reuse.
    pub prefix_bytes: usize,
    /// Length of this turn's volatile suffix (clock + query).
    pub volatile_bytes: usize,
    /// Leading bytes this prompt shares with the previous turn's prompt.
    pub shared_bytes_with_previous: usize,
    /// `shared_bytes_with_previous / prompt_bytes`. A byte accounting, not a
    /// provider cache-hit rate.
    pub reuse_ratio: f32,
    pub lines_added: usize,
    pub first_turn: bool,
    /// The persisted state existed but did not parse; the lineage restarted.
    pub recovered_from_corrupt: bool,
    /// History is at `MAX_HISTORY_BYTES`; new packet lines were refused.
    pub cap_reached: bool,
    /// Observation-log position this turn was compiled against.
    pub world: String,
    /// The observation-log position moved since the previous turn. The old
    /// prefix stays reusable (it is append-only); this says the world it was
    /// built against has moved.
    pub world_changed: bool,
    /// The metrics row landed in the cache ledger. Best effort: a failed
    /// ledger write never fails the turn, but it is reported, not hidden.
    pub ledgered: bool,
}

/// Content address of the observation-log position: row count plus last seq.
/// The log is append-only, so the pair is monotonic and a full 10 MB hash is
/// never needed to notice that the world moved.
pub fn world_position(snap: &physis_query::Snapshot) -> String {
    let last = snap.observations.last().map(|o| o.seq).unwrap_or(0);
    format!("obs{}@{}", snap.observations.len(), last)
}

/// Session ids become file names, so the charset is closed deliberately —
/// anything else (separators, dots-only, empties) is refused, never escaped.
pub fn sanitize_session(name: &str) -> Result<&str> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        bail!("invalid session name `{name}`: use 1-64 chars of [A-Za-z0-9._-]");
    }
    Ok(name)
}

/// Advance one session: commit the packet's lines, append the volatile turn
/// suffix, persist atomically, and report how much of the prompt repeats the
/// previous turn.
///
/// `world` is the header id the lineage starts on (event-log revision). It is
/// **pinned** on the first turn: since every observe that changes a file
/// appends events, the revision moves on a normal world mutation, and a header
/// that followed it rebuilt the "stable" prefix from scratch — the cache this
/// module exists to protect never hit. `world_pos` is the observation-log
/// position each turn was compiled against and is appended as a marker line,
/// so the prompt still records the moves without the header moving.
pub fn advance(
    store_root: &Path,
    world: &str,
    world_pos: &str,
    session: &str,
    cc: &physis_search::CompiledContext,
    now: &str,
    query: &str,
) -> Result<SessionAdvance> {
    let session = sanitize_session(session)?;
    let dir = store_root.join("session-prefix");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("cannot create session dir {}", dir.display()))?;
    let path = dir.join(format!("{session}.json"));

    let (prior, recovered_from_corrupt) = match std::fs::read_to_string(&path) {
        Ok(body) => match serde_json::from_str::<Persisted>(&body) {
            Ok(p) => (p, false),
            Err(_) => (Persisted::default(), true),
        },
        Err(_) => (Persisted::default(), false),
    };
    let first_turn = prior.last_prompt.is_empty();

    // Pin the header to the lineage's first world id (see the doc comment).
    let world = if prior.world.is_empty() {
        world
    } else {
        prior.world.as_str()
    };

    let mut sp = SessionPrefix::restore(world, session, &prior.history);
    let world_changed = sp.note_world(world_pos);
    let mut cap_reached = false;
    let lines_added = if sp.stats().history_bytes < MAX_HISTORY_BYTES {
        sp.push_packet(cc)
    } else {
        cap_reached = true;
        0
    };

    let prompt = sp.next_prompt(now, query);
    let volatile_bytes = SessionPrefix::turn_suffix(now, query).len();
    let shared_bytes_with_previous = prompt
        .bytes()
        .zip(prior.last_prompt.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let reuse_ratio = if prompt.is_empty() {
        0.0
    } else {
        shared_bytes_with_previous as f32 / prompt.len() as f32
    };

    let persisted = Persisted {
        history: sp.history().to_string(),
        last_prompt: prompt.clone(),
        world: world.to_string(),
    };
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&persisted)?)
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("cannot commit {}", path.display()))?;

    // Metrics row: best effort by contract — a full disk must not fail the
    // turn, so the outcome is reported rather than raised.
    let ledgered = crate::cache_report::append_ledger(
        store_root,
        &crate::cache_report::PrefixLedgerRow {
            ts: now_seconds(),
            kind: "chat".into(),
            session: session.to_string(),
            prompt_bytes: prompt.len(),
            prefix_bytes: prompt.len().saturating_sub(volatile_bytes),
            shared_bytes: shared_bytes_with_previous,
            reuse_ratio,
            lines_added,
        },
    )
    .is_ok();

    Ok(SessionAdvance {
        session: session.to_string(),
        generation: sp.generation(),
        prefix_hash: sp.prefix_hash(),
        prompt_bytes: prompt.len(),
        prefix_bytes: prompt.len().saturating_sub(volatile_bytes),
        volatile_bytes,
        prompt,
        shared_bytes_with_previous,
        reuse_ratio,
        lines_added,
        first_turn,
        recovered_from_corrupt,
        cap_reached,
        world: world_pos.to_string(),
        world_changed: world_changed && !first_turn,
        ledgered,
    })
}

/// Wall-clock seconds for the ledger row (when it was recorded).
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_names_are_a_closed_charset() {
        assert!(sanitize_session("default").is_ok());
        assert!(sanitize_session("run.2026-10-24_a").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "../x", "with space", "nul\0"] {
            assert!(sanitize_session(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(sanitize_session(&"x".repeat(65)).is_err());
    }
}
