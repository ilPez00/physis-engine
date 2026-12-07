//! Tamper-evident transparency log for derived edges (emergence.md: "sign
//! every derived edge into an append-only merkle log and a buyer can verify
//! your graph without trusting you. Nobody in the world-model space does
//! this and it's the single cheapest credibility upgrade available").
//!
//! A linear merkle chain: entry *i* hashes `prev_hash || index || payload`,
//! so any tampering with history breaks the chain at the first tampered
//! entry. The exported artifact is plain text (hex hashes + payload lines)
//! so a third party can re-verify the chain without trusting us, and the
//! payload is the canonical edge encoding already used by `export-relate`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// One entry in the transparency log: the payload and its chained hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransparencyEntry {
    /// Position in the chain, 0-based.
    pub index: u64,
    /// Hex-encoded sha256(prev_hash || index || payload).
    pub hash: String,
    /// The canonical payload this entry commits to.
    pub payload: String,
}

fn entry_hash(prev_hash: &str, index: u64, payload: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(prev_hash.as_bytes());
    hasher.update(index.to_be_bytes());
    hasher.update(payload.as_bytes());
    let bytes = hasher.finalize();
    bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
}

/// Canonical payload for one derived edge: endpoints, predicate and the
/// observation seqs that prove it.
pub fn edge_payload(source: &str, predicate: &str, target: &str, provenance: &[u64]) -> String {
    let provs: Vec<String> = provenance.iter().map(|s| s.to_string()).collect();
    format!("{source}|{predicate}|{target}|{}", provs.join(","))
}

/// Build a transparency log over canonical edge payloads. Entries chain via
/// sha256; the returned vector is the log, entry 0 first.
pub fn build_log<'a, I>(payloads: I) -> Vec<TransparencyEntry>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut log = Vec::new();
    let mut prev_hash = "0".repeat(64);
    for (index, payload) in payloads.into_iter().enumerate() {
        let hash = entry_hash(&prev_hash, index as u64, payload);
        prev_hash = hash.clone();
        log.push(TransparencyEntry {
            index: index as u64,
            hash,
            payload: payload.to_string(),
        });
    }
    log
}

/// Verify a transparency log's hash chain. Returns `Ok(head)` with the
/// final chain hash, or `Err(index)` for the first entry whose stored hash
/// does not match the recomputed chain hash.
pub fn verify_chain(log: &[TransparencyEntry]) -> Result<String, usize> {
    let mut prev_hash = "0".repeat(64);
    for (index, entry) in log.iter().enumerate() {
        let expect = entry_hash(&prev_hash, entry.index, &entry.payload);
        if expect != entry.hash || entry.index != index as u64 {
            return Err(index);
        }
        prev_hash = entry.hash.clone();
    }
    Ok(prev_hash)
}

/// Render the log as a plain-text artifact a third party can re-verify:
/// one `index hash payload` line per entry, so re-verification needs only
/// sha256, not this crate.
pub fn render(log: &[TransparencyEntry]) -> String {
    let mut o = String::new();
    for e in log {
        o.push_str(&format!("{} {} {}\n", e.index, e.hash, e.payload));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_chain_verifies_to_the_genesis_hash() {
        let log: Vec<TransparencyEntry> = build_log(std::iter::empty());
        assert!(log.is_empty());
        let head = verify_chain(&log).unwrap();
        assert_eq!(head, "0".repeat(64));
    }

    #[test]
    fn chain_hashes_are_deterministic_and_chained() {
        let payloads = [edge_payload("file:a", "DEFINES", "file:b", &[7])];
        let log = build_log(payloads.iter().map(|s| s.as_str()));
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].index, 0);
        let log2 = build_log(payloads.iter().map(|s| s.as_str()));
        assert_eq!(log[0].hash, log2[0].hash);
    }

    #[test]
    fn chain_order_matters_for_the_hash() {
        let a = build_log(["p1", "p2"]);
        let b = build_log(["p2", "p1"]);
        assert_ne!(a[0].hash, b[0].hash);
        assert_ne!(a[1].hash, b[1].hash);
    }

    #[test]
    fn verify_chain_accepts_a_clean_log() {
        let log = build_log(["p1", "p2", "p3"]);
        assert!(verify_chain(&log).is_ok());
    }

    #[test]
    fn tampering_is_detected_at_the_first_broken_entry() {
        let log = build_log(["p1", "p2", "p3"]);
        let mut tampered = log.clone();
        tampered[1].payload = "p2-TAMPERED".to_string();
        assert_eq!(verify_chain(&tampered), Err(1));
        // entry 0 is untouched, entry 2's stored hash no longer matches the
        // recomputed chain either — but the first break is what we report.
        assert!(verify_chain(&tampered[1..]) == Err(0));
    }

    #[test]
    fn index_gaps_are_detected() {
        let log = build_log(["p1", "p2"]);
        let mut tampered = log.clone();
        tampered.remove(0);
        assert_eq!(verify_chain(&tampered), Err(0), "index mismatch at 0");
    }

    #[test]
    fn render_produces_reverifiable_lines() {
        let log = build_log(["p1", "p2"]);
        let text = render(&log);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let parts: Vec<&str> = lines[0].splitn(3, ' ').collect();
        assert_eq!(parts[0], "0");
        assert_eq!(parts[2], "p1");
    }
}
