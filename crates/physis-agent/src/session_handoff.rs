//! Session lineage for agent handoff packets: byte-stable reuse across
//! launches, with the packet JSON ordered stable-head / volatile-tail
//! ([`HandoffPacket`] puts `task` last, so every later handoff of one
//! session extends the previous prompt bytes instead of rewriting them).
//!
//! Persisted one small JSON file per session under
//! `<store>/session-prefix/handoff-<session>.json` — the same store the
//! chat-session prefixes use, distinct namespace: `handoff-` prefix.
//! Metrics are byte accounting only (like all receipts here): nothing
//! provider-side (a hit rate) can be claimed from this file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::HandoffPacket;

/// Cap on persisted packet bytes. Past it, the lineage for this turn is
/// not persisted (`persisted == false`) and the next turn computes against
/// the last real handoff — reuse is always counted against a packet that
/// actually launched, never a ghost smaller than the store will keep.
pub const MAX_HANDOFF_PACKET_BYTES: usize = 256 * 1024;

/// Byte-level reuse of one handoff packet against the session's previous
/// packet. `first_turn` means no prior packet was on record for the
/// session (or the record was unreadable and recovered).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoffAdvance {
    pub session: String,
    pub first_turn: bool,
    /// Length of the byte prefix the current packet shares with the
    /// previous launched packet of this session (0 on first turn).
    pub shared_bytes_with_previous: usize,
    /// `shared_bytes_with_previous / packet_bytes`, 0.0 on first turn or
    /// when the packet is empty. Byte accounting, not a provider hit rate.
    pub reuse_ratio: f32,
    /// Current packet bytes in full (the canonical JSON the launch submits).
    pub packet_bytes: usize,
    /// Whether this call persisted the packet as the session's latest handoff.
    pub persisted: bool,
    /// The metrics row landed in the shared cache ledger (best effort; a
    /// failed write is reported, never raised).
    pub ledgered: bool,
    /// True when a prior record existed but could not be parsed — the
    /// session restarts from a fresh first turn rather than crashing.
    pub recovered_from_corrupt: bool,
}

#[derive(Serialize, Deserialize)]
struct PersistedHandoff {
    /// World revision the last launched packet was compiled against — kept
    /// for operators reading the file; the packet bytes carry it anyway.
    revision: String,
    /// The last launched packet's canonical JSON, stored whole so the next
    /// turning computes a real byte prefix, not a re-derived approximation.
    last_packet: String,
}

fn handoff_path(store_root: &Path, session: &str) -> std::io::Result<std::path::PathBuf> {
    let dir = store_root.join("session-prefix");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("handoff-{session}.json")))
}

/// Length of the leading run of bytes two slices share.
pub fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn measure(
    session: &str,
    packet: &HandoffPacket,
    prior: Option<&str>,
    recovered: bool,
) -> HandoffAdvance {
    let bytes = packet.to_bytes();
    let packet_bytes = bytes.len();
    let (shared, first_turn) = match prior {
        None => (0, true),
        Some(p) => (common_prefix_len(p.as_bytes(), &bytes), false),
    };
    let reuse_ratio = if packet_bytes == 0 {
        0.0
    } else {
        shared as f32 / packet_bytes as f32
    };
    HandoffAdvance {
        session: session.to_string(),
        first_turn,
        shared_bytes_with_previous: shared,
        reuse_ratio,
        packet_bytes,
        persisted: false,
        ledgered: false,
        recovered_from_corrupt: recovered,
    }
}

fn read_persisted(store_root: &Path, session: &str) -> Option<(Option<String>, bool)> {
    // (last_packet, recovered)
    let path = handoff_path(store_root, session).ok()?;
    match std::fs::read_to_string(&path) {
        Ok(body) => match serde_json::from_str::<PersistedHandoff>(&body) {
            Ok(p) => Some((Some(p.last_packet), false)),
            Err(_) => Some((None, true)),
        },
        Err(_) => None,
    }
}

/// Read-only reuse peek: never writes. Used by previews to show what the
/// launch *would* report without advancing the session.
pub fn peek_handoff_reuse(
    store_root: &Path,
    session: &str,
    packet: &HandoffPacket,
) -> Result<HandoffAdvance> {
    let session = physis_runtime::session_prefix::sanitize_session(session)?.to_string();
    let prior = read_persisted(store_root, &session);
    Ok(match prior {
        // (Some(None), recovered) covers both a corrupt record and an empty
        // one: either way the honest answer is a fresh first turn.
        None => measure(&session, packet, None, false),
        Some((last, rec)) => measure(&session, packet, last.as_deref(), rec),
    })
}

/// Advance the session: measure against the previous launched packet, then
/// persist this packet as the session's latest. Called by `launch_packet`
/// AFTER the adapter run, so a failed launch never ghosts its bytes into
/// the lineage.
pub fn advance_handoff(
    store_root: &Path,
    session: &str,
    packet: &HandoffPacket,
) -> Result<HandoffAdvance> {
    let session = physis_runtime::session_prefix::sanitize_session(session)?.to_string();
    let prior = read_persisted(store_root, &session);
    let mut adv = measure(
        &session,
        packet,
        prior.as_ref().and_then(|(l, _)| l.as_deref()),
        prior.as_ref().map(|(_, r)| *r).unwrap_or(false),
    );

    let bytes = packet.to_bytes();
    if bytes.len() > MAX_HANDOFF_PACKET_BYTES {
        adv.persisted = false;
        return Ok(adv);
    }
    let path = handoff_path(store_root, &session)
        .map_err(|e| anyhow::anyhow!("cannot create session dir {}: {e}", store_root.display()))?;
    let persisted = PersistedHandoff {
        revision: packet.revision.clone(),
        last_packet: String::from_utf8_lossy(&bytes).into_owned(),
    };
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&persisted)?)
        .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| anyhow::anyhow!("cannot commit {}: {e}", path.display()))?;
    adv.persisted = true;

    // The prefix is everything except the volatile task value: serialize the
    // same packet with an empty task and take that length. Exact, not guessed.
    let mut empty_task = packet.clone();
    empty_task.task = String::new();
    let prefix_bytes = empty_task.to_bytes().len();
    adv.ledgered = physis_runtime::cache_report::append_ledger(
        store_root,
        &physis_runtime::cache_report::PrefixLedgerRow {
            ts: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            kind: "handoff".into(),
            session: session.clone(),
            prompt_bytes: adv.packet_bytes,
            prefix_bytes,
            shared_bytes: adv.shared_bytes_with_previous,
            reuse_ratio: adv.reuse_ratio,
            // A handoff packet commits no packet lines; the count stays 0 so
            // the two families remain comparable in the report.
            lines_added: 0,
        },
    )
    .is_ok();
    Ok(adv)
}

/// The receipt lines `launch_packet` appends: stable vocabulary so agents
/// can parse them, values are the honest byte accounting above.
pub fn receipt_lines(adv: &HandoffAdvance) -> Vec<String> {
    vec![
        format!("handoff-session: {}", adv.session),
        format!(
            "handoff-reuse: {:.1}% ({} of {} B shared with previous launch){}",
            adv.reuse_ratio * 100.0,
            adv.shared_bytes_with_previous,
            adv.packet_bytes,
            if adv.first_turn {
                " [first turn — paid full bytes]"
            } else {
                ""
            }
        ),
    ]
}

type Result<T> = std::result::Result<T, anyhow::Error>;

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(task: &str, revision: &str) -> HandoffPacket {
        crate::test_packet(task, revision)
    }

    #[test]
    fn first_turn_is_zero_then_reuse_is_real() {
        let root = tempfile_dir("first-turn");
        let p1 = packet("turn one", "rev-1");
        let a1 = advance_handoff(&root, "t", &p1).unwrap();
        assert!(a1.first_turn);
        assert_eq!(a1.reuse_ratio, 0.0);

        let p2 = packet("turn two, task text changed", "rev-1");
        let a2 = advance_handoff(&root, "t", &p2).unwrap();
        assert!(!a2.first_turn);
        assert!(a2.reuse_ratio > 0.9, "got {:.3}", a2.reuse_ratio);
        assert!(a2.persisted);
    }

    #[test]
    fn world_move_drops_the_prefix_at_the_revision_field() {
        let root = tempfile_dir("world-move");
        let p1 = packet("same task", "rev-1");
        advance_handoff(&root, "w", &p1).unwrap();
        let p2 = packet("same task", "rev-2");
        let moved = advance_handoff(&root, "w", &p2).unwrap();
        // The world moved between the launch that is on record (rev-1) and
        // this one (rev-2): the shared prefix is cut at the revision field.
        let same = packet("same task", "rev-2");
        let stable = peek_handoff_reuse(&root, "w", &same).unwrap();
        assert!(
            stable.shared_bytes_with_previous > moved.shared_bytes_with_previous,
            "a no-move turn must share more bytes than a world-moved one"
        );
    }

    #[test]
    fn sessions_do_not_leak_between_lineages() {
        let root = tempfile_dir("sessions");
        advance_handoff(&root, "a", &packet("task", "rev")).unwrap();
        let b = peek_handoff_reuse(&root, "b", &packet("task", "rev")).unwrap();
        assert!(
            b.first_turn,
            "a separate session starts from zero, not A's packet"
        );
    }

    #[test]
    fn corrupt_record_recovers_and_restarts() {
        let root = tempfile_dir("corrupt");
        let dir = root.join("session-prefix");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("handoff-c.json"), "not json").unwrap();
        let a = advance_handoff(&root, "c", &packet("task", "rev")).unwrap();
        assert!(a.recovered_from_corrupt || a.first_turn);
        assert!(
            a.persisted,
            "the corrupt record must be repaired by the write"
        );
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("physis-agent-handoff-{tag}",));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
