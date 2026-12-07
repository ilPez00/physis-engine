//! The cache-stable prefix ledger: one JSONL row per advance, plus the
//! aggregation that turns rows into a spend/ROI report.
//!
//! Everything measured here is a byte count of the compiled prompt. Tokens
//! and dollars are ESTIMATES derived from bytes and the published price
//! table; they are labeled as such everywhere they surface. A provider cache
//! hit rate can only come from the provider's own usage fields (see
//! `physis cache-usage`).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One advance of either prefix family (chat compile or agent handoff).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrefixLedgerRow {
    /// Wall-clock seconds at write time (honest label: when it was recorded,
    /// not a compiled-in clock).
    pub ts: u64,
    /// `chat` for `compile --cache-stable`, `handoff` for a launched
    /// `/agent` handoff packet.
    pub kind: String,
    pub session: String,
    pub prompt_bytes: usize,
    pub prefix_bytes: usize,
    /// Bytes this prompt shares with the previous turn of the same session.
    pub shared_bytes: usize,
    pub reuse_ratio: f32,
    pub lines_added: usize,
}

fn ledger_path(store_root: &Path) -> PathBuf {
    store_root.join("session-prefix").join("ledger.jsonl")
}

/// Append one row. Best effort by contract: callers report whether it landed
/// (`ledgered`), they never fail the advance because of a metrics file.
pub fn append_ledger(store_root: &Path, row: &PrefixLedgerRow) -> std::io::Result<()> {
    let path = ledger_path(store_root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // shortcut: the ledger is append-only and never rotated; rotate when it
    // passes ~10 MB, which at ~150 B/row is tens of thousands of turns.
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let mut line = serde_json::to_string(row).map_err(std::io::Error::other)?;
    line.push('\n');
    f.write_all(line.as_bytes())
}

/// Read every parseable row, counting lines that were not JSON (a torn write
/// is reported, never silently treated as zero activity).
pub fn read_ledger(store_root: &Path) -> (Vec<PrefixLedgerRow>, usize) {
    let path = ledger_path(store_root);
    let Ok(body) = std::fs::read_to_string(&path) else {
        return (Vec::new(), 0);
    };
    let mut rows = Vec::new();
    let mut skipped = 0usize;
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<PrefixLedgerRow>(line) {
            Ok(r) => rows.push(r),
            Err(_) => skipped += 1,
        }
    }
    (rows, skipped)
}

/// Totals for one prefix family.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KindTotals {
    pub turns: usize,
    pub prompt_bytes: usize,
    pub prefix_bytes: usize,
    pub shared_bytes: usize,
    pub lines_added: usize,
    /// `shared_bytes / prompt_bytes`, recomputed on every add so the JSON
    /// carries the same number the text report prints.
    pub reuse_ratio: f32,
}

impl KindTotals {
    fn add(&mut self, r: &PrefixLedgerRow) {
        self.turns += 1;
        self.prompt_bytes += r.prompt_bytes;
        self.prefix_bytes += r.prefix_bytes;
        self.shared_bytes += r.shared_bytes;
        self.lines_added += r.lines_added;
        self.reuse_ratio = if self.prompt_bytes == 0 {
            0.0
        } else {
            self.shared_bytes as f32 / self.prompt_bytes as f32
        };
    }
}

/// Byte estimate used for the labeled token/dollar projection.
pub const ESTIMATED_BYTES_PER_TOKEN: f64 = 4.0;

/// The report. `measured` fields are byte counts; `estimated` fields are the
/// projection at [`ESTIMATED_BYTES_PER_TOKEN`] and the given price table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheReport {
    pub sessions: usize,
    pub rows: usize,
    pub skipped_lines: usize,
    pub chat: KindTotals,
    pub handoff: KindTotals,
    pub measured_shared_bytes: usize,
    pub estimated_shared_tokens: u64,
    /// USD the repeated bytes would have cost at the MISS rate minus what
    /// they cost at the HIT rate — input only, "would have", not a bill.
    pub estimated_saved_usd: f64,
    pub model: String,
    pub off_peak: bool,
    /// Explicit label so no consumer mistakes this for provider telemetry.
    pub basis: String,
}

/// Aggregate rows into a report. `rates` are the miss/hit input prices of one
/// model tier (DeepSeek table; other tiers are the caller's business).
pub fn summarize(
    rows: &[PrefixLedgerRow],
    skipped_lines: usize,
    model: &str,
    hit_per_mtok: f64,
    miss_per_mtok: f64,
    off_peak: bool,
) -> CacheReport {
    let mut chat = KindTotals::default();
    let mut handoff = KindTotals::default();
    let mut sessions = std::collections::BTreeSet::new();
    for r in rows {
        sessions.insert(r.session.clone());
        match r.kind.as_str() {
            "handoff" => handoff.add(r),
            _ => chat.add(r),
        }
    }
    let shared = chat.shared_bytes + handoff.shared_bytes;
    let tokens = (shared as f64 / ESTIMATED_BYTES_PER_TOKEN) as u64;
    let scale = if off_peak { 0.5 } else { 1.0 };
    let saved_usd = tokens as f64 / 1_000_000.0 * (miss_per_mtok - hit_per_mtok) * scale;
    CacheReport {
        sessions: sessions.len(),
        rows: rows.len(),
        skipped_lines,
        chat,
        handoff,
        measured_shared_bytes: shared,
        estimated_shared_tokens: tokens,
        estimated_saved_usd: saved_usd,
        model: model.to_string(),
        off_peak,
        basis: format!(
            "measured: prompt/prefix/shared bytes; estimated: tokens = shared_bytes/{ESTIMATED_BYTES_PER_TOKEN}, USD = tokens/1M * (miss {miss_per_mtok} - hit {hit_per_mtok}){}",
            if off_peak { " * 0.5 off-peak" } else { "" }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: &str, session: &str, prompt: usize, shared: usize) -> PrefixLedgerRow {
        PrefixLedgerRow {
            ts: 1,
            kind: kind.into(),
            session: session.into(),
            prompt_bytes: prompt,
            prefix_bytes: prompt.saturating_sub(50),
            shared_bytes: shared,
            reuse_ratio: shared as f32 / prompt as f32,
            lines_added: 1,
        }
    }

    #[test]
    fn ledger_round_trips_and_counts_corrupt_lines() {
        let dir = std::env::temp_dir().join("physis-ledger-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        append_ledger(&dir, &row("chat", "a", 1000, 800)).unwrap();
        append_ledger(&dir, &row("handoff", "b", 500, 400)).unwrap();
        let path = ledger_path(&dir);
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str("not json\n");
        std::fs::write(&path, body).unwrap();
        let (rows, skipped) = read_ledger(&dir);
        assert_eq!(rows.len(), 2, "two parseable rows");
        assert_eq!(skipped, 1, "the torn line is reported, not hidden");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summary_splits_kinds_and_prices_the_shared_bytes() {
        let rows = vec![
            row("chat", "a", 1000, 800),
            row("chat", "a", 1000, 900),
            row("handoff", "b", 400, 300),
        ];
        // flash: hit 0.006, miss 0.30 per Mtok
        let r = summarize(&rows, 0, "deepseek-v4-flash", 0.006, 0.30, false);
        assert_eq!(r.rows, 3);
        assert_eq!(r.sessions, 2, "session a counted once");
        assert_eq!(r.chat.turns, 2);
        assert_eq!(r.handoff.turns, 1);
        assert_eq!(r.measured_shared_bytes, 2000);
        assert_eq!(r.estimated_shared_tokens, 500);
        let expect = 500.0 / 1e6 * (0.30 - 0.006);
        assert!((r.estimated_saved_usd - expect).abs() < 1e-12);
        assert!(r.basis.contains("measured"), "basis must label the split");
    }

    #[test]
    fn empty_ledger_reports_zero_without_panicking() {
        let r = summarize(&[], 0, "deepseek-v4-flash", 0.006, 0.30, true);
        assert_eq!(r.rows, 0);
        assert_eq!(r.estimated_saved_usd, 0.0);
        assert_eq!(r.chat.reuse_ratio, 0.0);
    }
}
