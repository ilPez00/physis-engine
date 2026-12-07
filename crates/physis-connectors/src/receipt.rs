//! Ingest receipts: what was fetched, what was parsed, what was refused —
//! and why. The receipt is the honesty surface: counts are summed from the
//! parse result's own structure, never grepped from prose, and every refusal
//! reason is named.

use std::collections::BTreeMap;

use serde::Serialize;

/// One ingest run's evidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IngestReceipt {
    pub provider: String,
    pub layer: String,
    /// The URL the payload is attributed to (the live URL, or the URL
    /// recorded in the pinned payload on replay).
    pub url: String,
    pub from_cache: bool,
    /// True when the caller asked for parse-and-receipt only.
    pub dry_run: bool,
    pub bytes: usize,
    pub sha256: String,
    /// Records the parser produced before validation.
    pub parsed: usize,
    /// Records that became observation rows.
    pub accepted: usize,
    /// Records that could not become rows, by reason. Absence of a reason
    /// key means zero refusals of that kind — never a guessed number.
    pub refused: BTreeMap<String, usize>,
    /// ISO 8601 instant of the run.
    pub at: String,
    /// Whether the append-only log was written (`--dry-run` runs parse and
    /// receipt only).
    pub wrote_log: bool,
    /// The payload's content hash matched the last ingested hash: nothing
    /// new to append. Distinct from a dry-run and from an empty parse.
    pub unchanged: bool,
}

impl IngestReceipt {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// One-line human summary for stdout.
    pub fn summary(&self) -> String {
        let refused_total: usize = self.refused.values().sum();
        format!(
            "{}: parsed {} · accepted {} · refused {} · {} bytes · sha {}{}{}",
            self.subject_namespace(),
            self.parsed,
            self.accepted,
            refused_total,
            self.bytes,
            &self.sha256[..12],
            if self.from_cache {
                " · from-cache"
            } else {
                ""
            },
            if self.wrote_log {
                ""
            } else if self.dry_run {
                " · dry-run (log untouched)"
            } else if self.unchanged {
                " · unchanged payload (log untouched)"
            } else {
                " · no rows to append (log untouched)"
            },
        )
    }

    fn subject_namespace(&self) -> String {
        format!("{}/{}", self.provider, self.layer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_reports_dry_run_and_cache_honestly() {
        let receipt = IngestReceipt {
            provider: "usgs".into(),
            layer: "quakes".into(),
            url: "https://example.test".into(),
            from_cache: true,
            bytes: 1234,
            sha256: "ab".repeat(32),
            parsed: 10,
            accepted: 8,
            refused: BTreeMap::from([("no-coordinates".to_string(), 2)]),
            at: "2026-11-15T00:00:00Z".into(),
            wrote_log: false,
            unchanged: false,
            dry_run: true,
        };
        let s = receipt.summary();
        assert!(s.contains("from-cache"));
        assert!(s.contains("dry-run"));
        assert!(s.contains("refused 2"));
        assert!(s.contains("usgs/quakes"));
    }

    #[test]
    fn json_roundtrip_carries_refusal_reasons() {
        let receipt = IngestReceipt {
            provider: "usgs".into(),
            layer: "quakes".into(),
            url: "u".into(),
            from_cache: false,
            bytes: 1,
            sha256: "a".repeat(64),
            parsed: 3,
            accepted: 2,
            refused: BTreeMap::from([("bad-timestamp".to_string(), 1)]),
            at: "t".into(),
            wrote_log: true,
            unchanged: false,
            dry_run: false,
        };
        let json = receipt.to_json();
        assert!(json.contains("bad-timestamp"));
        assert!(json.contains("\"wrote_log\": true") || json.contains("\"wrote_log\":true"));
    }
}
