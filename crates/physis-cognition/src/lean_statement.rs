//! Submitted Lean statements: the only input the apodeixis leg accepts.
//!
//! The lean leg never auto-generates a proof — a toolchain smoke check proves
//! `True`, not the symbol (the defect the gate caught, fixed in `92cdece70`).
//! A statement is a Lean 4 file in the repo whose marker line names the one
//! symbol it is about; submitting records that binding in the observation log
//! (same pattern as `causal:<id>` — no second append-only store). The file
//! itself is git-tracked, so a statement travels with the repo, and the
//! observation travels with the world: both are portable under a future
//! physis-link world share.

use serde::{Deserialize, Serialize};

use physis_kernel::Observation;

/// One submitted statement: a git-tracked Lean file bound to one symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeanStatement {
    /// The symbol the marker names, `symbol:<path>::<name>`.
    pub symbol: String,
    /// Repo-relative path of the `.lean` file.
    pub path: String,
    /// Full sha256 hex of the statement file bytes at submission time. The
    /// verify leg re-hashes and refuses stale submissions rather than proving
    /// a different object than the one submitted.
    pub digest: String,
    /// Full sha256 hex of the symbol's source file at submission time. A
    /// statement proves about a version of the symbol: when the source
    /// changes, the submission is stale even though the statement file is
    /// untouched. `None` on rows recorded before source pinning existed —
    /// the leg sends those back for resubmission rather than trusting them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<String>,
    /// Unix millis of the submission.
    pub submitted_at: u64,
    /// Who submitted it (actor name, as with causal records).
    pub submitted_by: String,
}

impl LeanStatement {
    /// The append-only form: one `lean_statement:<digest16>` observation with
    /// the binding as props and the marker line as the body — the body is a
    /// pointer to the file, never a copy of its content.
    pub fn to_observation(&self) -> Observation {
        Observation::new(
            "lean",
            format!(
                "lean_statement:{}",
                &self.digest[..16.min(self.digest.len())]
            ),
        )
        .with_body(format!("-- physis:symbol {}", self.symbol))
        .prop("symbol", self.symbol.clone())
        .prop("path", self.path.clone())
        .prop("digest", self.digest.clone())
        .prop(
            "source_digest",
            self.source_digest.clone().unwrap_or_default(),
        )
        .prop("submitted_at", self.submitted_at.to_string())
        .prop("submitted_by", self.submitted_by.clone())
    }
}

/// The `lean_statement:` subject this record is stored under.
pub fn lean_statement_subject(digest: &str) -> String {
    format!("lean_statement:{}", &digest[..16.min(digest.len())])
}

/// Parse the marker out of a Lean file's text. The marker is a line comment
/// of the form `-- physis:symbol <id>`; anything else is not a binding. The
/// id may be written bare (`path::name`) or fully qualified (`symbol:path::name`);
/// the bare form is normalised, so the recorded binding is always the full
/// entity id. Whether the symbol exists in the world is the verify leg's
/// question, not the submitter's.
pub fn statement_marker(text: &str) -> Option<String> {
    let raw = text
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("-- physis:symbol "))?
        .trim()
        .to_string();
    if raw.contains(' ') {
        return None;
    }
    let id = match raw.strip_prefix("symbol:") {
        Some(rest) => rest.to_string(),
        None => raw,
    };
    if id.is_empty() || !id.contains("::") {
        return None;
    }
    Some(format!("symbol:{id}"))
}

/// Every submitted statement in the log, in log order.
pub fn lean_statements_in(observations: &[Observation]) -> Vec<LeanStatement> {
    observations
        .iter()
        .filter(|o| o.subject.starts_with("lean_statement:"))
        .filter_map(|o| {
            let symbol = o.props.get("symbol")?;
            let path = o.props.get("path")?;
            let digest = o.props.get("digest")?;
            let submitted_at = o.props.get("submitted_at")?.parse().ok()?;
            // source_digest is empty on pre-pinning rows: kept as None so the
            // leg can name the reason instead of silently dropping the row.
            let source_digest = o.props.get("source_digest").cloned();
            Some(LeanStatement {
                symbol: symbol.clone(),
                path: path.clone(),
                digest: digest.clone(),
                source_digest: match source_digest {
                    Some(d) if !d.is_empty() => Some(d),
                    _ => None,
                },
                submitted_at,
                submitted_by: o
                    .props
                    .get("submitted_by")
                    .cloned()
                    .unwrap_or_else(|| "unknown".into()),
            })
        })
        .collect()
}

/// The latest submission for one symbol — the one the leg verifies against.
/// Later submissions supersede earlier ones; log order is the tiebreak.
pub fn latest_lean_statement(observations: &[Observation], symbol: &str) -> Option<LeanStatement> {
    lean_statements_in(observations)
        .iter()
        .rev()
        .find(|s| s.symbol == symbol)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-local sha256 hex: cognition's default deps are kernel-only by
    /// invariant, so the real digest helper lives with the callers (CLI,
    /// projection) and the tests here just need stable bytes.
    fn file_digest(bytes: &[u8]) -> String {
        // djb2-stand-in would break round-trip realism; instead hash by
        // repeating a fixed pattern per differing byte — no, keep it honest:
        // the tests only need "same bytes -> same string, different bytes ->
        // different string", which a position-sensitive fold gives.
        let mut acc: u64 = 0xcbf29ce484222325;
        for (i, b) in bytes.iter().enumerate() {
            acc = (acc ^ (*b as u64).wrapping_add(i as u64)).wrapping_mul(0x100000001b3);
        }
        format!("{acc:064x}")
    }

    fn obs_with(props: &[(&str, &str)]) -> Observation {
        let mut o = Observation::new("lean", "lean_statement:test");
        for (k, v) in props {
            o = o.prop(*k, *v);
        }
        o
    }

    #[test]
    fn marker_requires_the_symbol_shape() {
        assert_eq!(
            statement_marker("-- physis:symbol symbol:src/lib.rs::id"),
            Some("symbol:src/lib.rs::id".to_string())
        );
        // The bare form is accepted and normalised to the full entity id.
        assert_eq!(
            statement_marker("-- physis:symbol src/lib.rs::id"),
            Some("symbol:src/lib.rs::id".to_string())
        );
        assert_eq!(statement_marker("-- physis:symbol src/lib.rs"), None);
        assert_eq!(statement_marker("-- physis:symbol symbol:x y"), None);
        assert_eq!(statement_marker("-- physis:symbol symbol:a::b extra"), None);
        assert_eq!(statement_marker("theorem p : True := trivial"), None);
        // Indented markers count: the file may bind inside a section comment.
        assert_eq!(
            statement_marker("  -- physis:symbol a.rs::f"),
            Some("symbol:a.rs::f".to_string())
        );
    }

    #[test]
    fn digest_is_stable_hex() {
        let d = file_digest(b"#check True\n");
        assert_eq!(d.len(), 64);
        assert!(d.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(d, file_digest(b"#check True\n"));
        assert_ne!(d, file_digest(b"#check False\n"));
    }

    #[test]
    fn round_trip_through_the_log() {
        let s = LeanStatement {
            symbol: "symbol:crates/x/src/lib.rs::f".into(),
            path: "crates/x/statements/f.lean".into(),
            digest: file_digest(b"-- physis:symbol symbol:crates/x/src/lib.rs::f\n"),
            source_digest: None,
            submitted_at: 1_700_000_000_000,
            submitted_by: "operator".into(),
        };
        let obs = s.to_observation();
        assert!(obs.subject.starts_with("lean_statement:"));
        assert_eq!(obs.subject.len(), "lean_statement:".len() + 16);
        // A row missing a prop is not a statement and is skipped, never guessed.
        let incomplete = obs_with(&[
            ("symbol", "symbol:other::g"),
            ("path", "p"),
            ("digest", "d"),
        ]);
        let back = lean_statements_in(&[incomplete, obs]);
        assert_eq!(back, vec![s]);
    }

    #[test]
    fn a_pre_pinning_row_is_kept_with_no_source_pin() {
        let o = obs_with(&[
            ("symbol", "symbol:a.rs::f"),
            ("path", "a.lean"),
            ("digest", "d"),
            ("submitted_at", "1"),
        ]);
        let s = latest_lean_statement(&[o], "symbol:a.rs::f").unwrap();
        assert_eq!(
            s.source_digest, None,
            "the leg must see why resubmission is due"
        );
    }

    #[test]
    fn latest_submission_supersedes_earlier_ones() {
        let mk = |digest: &str| {
            LeanStatement {
                symbol: "symbol:a.rs::f".into(),
                path: "a.lean".into(),
                digest: digest.into(),
                source_digest: None,
                submitted_at: 1,
                submitted_by: "operator".into(),
            }
            .to_observation()
        };
        let log = vec![mk("first"), mk("second")];
        assert_eq!(
            latest_lean_statement(&log, "symbol:a.rs::f").map(|s| s.digest),
            Some("second".to_string())
        );
        assert_eq!(latest_lean_statement(&log, "symbol:a.rs::absent"), None);
    }
}
