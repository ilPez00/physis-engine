//! Structured evidence for deterministic receipts.
//!
//! Inspired by tpt-eidos Obligation/Report and tpt-e-trace-codec TraceEvent:
//! a value bundled with verification metadata. This is NOT
//! physis-reasoning::Evidence (which tracks claim polarity); this is a
//! kernel-level struct that holds verbatim, bounded evidence output and a
//! content hash — the raw input to contradiction analysis and receipt
//! verification.
//!
//! Salvage provenance: tpt-e-trace-codec `TraceEvent` (schema versioning);
//! tpt-e-invariant-checker `Violation` (flexible location tracking).

use serde::{Deserialize, Serialize};

/// Maximum lines retained in bounded evidence output.
/// Mirrors adapters/reality::MAX_LINES.
pub const MAX_EVIDENCE_LINES: usize = 60;

/// Maximum characters retained per evidence line.
pub const MAX_EVIDENCE_LINE_CHARS: usize = 500;

/// Kernel-level structured evidence for a receipt or contradiction.
///
/// Bundles a bounded snapshot of raw evidence with a deterministic hash
/// so downstream consumers (contradiction analysis, receipt comparison)
/// can compare fingerprints without re-reading raw output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    /// Origin: "probe", "observation", "receipt", "external_audit".
    pub source: String,
    /// Canonical, stable hash of the evidence content.
    pub content_hash: String,
    /// Verbatim-but-bounded output (each line clipped to MAX_EVIDENCE_LINE_CHARS).
    pub bounded_output: Vec<String>,
    /// Unix milliseconds when captured.
    pub timestamp: u64,
    /// Free-form metadata tags (machine, process, operator, etc.).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional structured location (file:line, cycle, revision) inspired by
    /// tpt-e-invariant-checker's Violation flexible location tracking.
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub cycle: Option<u64>,
}

impl Evidence {
    /// Create evidence from raw output, bounded and hashed deterministically.
    pub fn from_output(source: impl Into<String>, raw: &str) -> Self {
        use crate::ids::stable_id;
        let bounded = bound_lines(raw);
        let joined = bounded.join("\n");
        Evidence {
            source: source.into(),
            content_hash: stable_id(&["evidence", &joined]),
            bounded_output: bounded,
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            tags: Vec::new(),
            file: None,
            line: None,
            cycle: None,
        }
    }

    /// Builder: add metadata tags.
    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    /// Builder: add file/line location.
    pub fn at_location(mut self, file: impl Into<String>, line: u32) -> Self {
        self.file = Some(file.into());
        self.line = Some(line);
        self
    }

    /// Builder: add trace cycle.
    pub fn at_cycle(mut self, cycle: u64) -> Self {
        self.cycle = Some(cycle);
        self
    }

    /// Render to a bounded set of lines (≤ MAX_EVIDENCE_LINES, each ≤ MAX_EVIDENCE_LINE_CHARS).
    pub fn render_bounded(&self) -> Vec<String> {
        self.bounded_output.clone()
    }

    /// Verify the evidence is self-consistent (hash matches content).
    pub fn validate(&self) -> bool {
        use crate::ids::stable_id;
        let joined = self.bounded_output.join("\n");
        let expected = stable_id(&["evidence", &joined]);
        expected == self.content_hash
    }
}

/// Bound an arbitrary string to MAX_EVIDENCE_LINES lines, each clipped to
/// MAX_EVIDENCE_LINE_CHARS (mirrors adapters/reality::bound_lines).
pub fn bound_lines(s: &str) -> Vec<String> {
    s.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let l = l.trim_end();
            if l.chars().count() > MAX_EVIDENCE_LINE_CHARS {
                // Take MAX-1 chars so + ellipsis stays within limit
                format!(
                    "{}…",
                    l.chars()
                        .take(MAX_EVIDENCE_LINE_CHARS - 1)
                        .collect::<String>()
                )
            } else {
                l.to_string()
            }
        })
        .take(MAX_EVIDENCE_LINES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_hash_matches_content() {
        let e = Evidence::from_output("test", "error: foo\nbar line two");
        assert!(e.validate());
        assert_eq!(e.bounded_output.len(), 2);
    }

    #[test]
    fn evidence_bounds_long_lines() {
        let long = "x".repeat(MAX_EVIDENCE_LINE_CHARS + 50);
        let e = Evidence::from_output("test", &long);
        assert!(e.bounded_output[0].chars().count() <= MAX_EVIDENCE_LINE_CHARS);
        assert!(e.validate());
    }

    #[test]
    fn evidence_bounds_line_count() {
        let many = (0..200)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let e = Evidence::from_output("test", &many);
        assert!(e.bounded_output.len() <= MAX_EVIDENCE_LINES);
    }

    #[test]
    fn evidence_tamper_detected() {
        let mut e = Evidence::from_output("test", "hello");
        assert!(e.validate());
        // Tamper: change output without updating hash
        e.bounded_output[0] = "world".to_string();
        assert!(!e.validate(), "tampered evidence hash mismatch");
    }
}
