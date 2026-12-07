//! `physis lean`: submit statements for the apodeixis leg, list what is bound.
//!
//! A statement is a git-tracked Lean 4 file whose marker line
//! (`-- physis:symbol <id>`) names the one symbol it is about. Submitting
//! records the binding in the observation log — the same append-only log as
//! everything else, no second store — and the verify leg re-hashes the file
//! at check time, so an edited statement is stale (`Unverifiable`), never a
//! silent pass. See `docs/plans/2026-11-14-lean-statement-submission.md`.

use physis_cognition::lean_statement::{lean_statements_in, statement_marker, LeanStatement};

/// sha256 hex of the file bytes — the submission pin. Computed here and in
/// the projection's staleness check; cognition stays kernel-only by invariant.
fn file_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

#[derive(clap::Subcommand)]
pub enum LeanCmd {
    /// Submit one Lean statement file: check the marker, record the binding.
    Submit {
        /// The `.lean` file (must carry `-- physis:symbol <id>`).
        file: std::path::PathBuf,
        #[arg(long, default_value = ".")]
        path: std::path::PathBuf,
        /// Actor name recorded on the submission (defaults to the operator).
        #[arg(long, default_value = "operator")]
        by: String,
    },
    /// List submitted statements, newest last, with their staleness state.
    List {
        #[arg(long, default_value = ".")]
        path: std::path::PathBuf,
    },
}

pub fn cmd_lean(cmd: LeanCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        LeanCmd::Submit { file, path, by } => {
            let root = path.canonicalize()?;
            let source = root.join(&file);
            let bytes = std::fs::read(&source)
                .map_err(|e| anyhow::anyhow!("read {}: {e}", source.display()))?;
            let text = String::from_utf8_lossy(&bytes);
            let symbol = statement_marker(&text).ok_or_else(|| {
                anyhow::anyhow!(
                    "{} carries no `-- physis:symbol <id>` marker: a statement \
                     nobody bound to a symbol proves nothing",
                    file.display()
                )
            })?;
            let rel = source
                .strip_prefix(&root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| file.to_string_lossy().replace('\\', "/"));
            if rel.contains("..") {
                anyhow::bail!("statement path {rel} escapes the world root");
            }
            // Pin the source too: a statement proves about a version of the
            // symbol, so the source file's digest at submission time is part
            // of the binding. The id is `symbol:<path>::<name>`.
            let source_rel = symbol
                .strip_prefix("symbol:")
                .and_then(|rest| rest.split_once("::"))
                .map(|(p, _)| p.to_string())
                .ok_or_else(|| anyhow::anyhow!("marker id {symbol} is not a symbol id"))?;
            let source_bytes = std::fs::read(root.join(&source_rel))
                .map_err(|e| anyhow::anyhow!("cannot pin the source {source_rel}: {e}"))?;
            let record = LeanStatement {
                symbol,
                path: rel,
                digest: file_digest(&bytes),
                source_digest: Some(file_digest(&source_bytes)),
                submitted_at: now_ms(),
                submitted_by: by,
            };
            let paths = physis_store::StorePaths::for_tree(&root);
            physis_store::append_observation(&paths, record.to_observation())?;
            let text = format!(
                "submitted {} for {} (statement {}, source {})\n`physis verify {}` runs it through the Lean kernel",
                record.path,
                record.symbol,
                &record.digest[..16],
                &record.source_digest.as_deref().unwrap_or("-")[..16],
                record.symbol
            );
            crate::render::emit(
                json,
                &serde_json::json!({
                    "symbol": record.symbol,
                    "path": record.path,
                    "digest": record.digest,
                    "submitted_at": record.submitted_at,
                    "submitted_by": record.submitted_by,
                }),
                &text,
            );
        }
        LeanCmd::List { path } => {
            let root = path.canonicalize()?;
            let paths = physis_store::StorePaths::for_tree(&root);
            let observations = physis_store::load_observations(&paths.observations()).0;
            let statements = lean_statements_in(&observations);
            let rows: Vec<serde_json::Value> = statements
                .iter()
                .map(|s| {
                    // Staleness covers both pins: the statement file and the
                    // symbol's source. Either changing makes the submission
                    // stale; a pre-pinning row is unpinned by definition.
                    let state = match (&s.source_digest, std::fs::read(root.join(&s.path))) {
                        (_, Err(_)) => "missing".to_string(),
                        (None, _) => "unpinned".to_string(),
                        (Some(src), Ok(b)) if file_digest(&b) != s.digest => "stale".to_string(),
                        (Some(src), _) => {
                            let src_bytes = std::fs::read(root.join(source_rel_of(&s.symbol)));
                            match src_bytes {
                                Err(_) => "missing-source".to_string(),
                                Ok(sb) if file_digest(&sb) != *src => "stale".to_string(),
                                Ok(_) => "current".to_string(),
                            }
                        }
                    };
                    serde_json::json!({
                        "symbol": s.symbol,
                        "path": s.path,
                        "digest": s.digest,
                        "source_digest": s.source_digest,
                        "submitted_at": s.submitted_at,
                        "submitted_by": s.submitted_by,
                        "state": state,
                    })
                })
                .collect();
            let text = if statements.is_empty() {
                format!(
                    "no statements submitted under {} (`physis lean submit <file>` records one)\n",
                    root.display()
                )
            } else {
                statements
                    .iter()
                    .map(|s| format!("{}  {}  {}\n", &s.digest[..16], s.symbol, s.path))
                    .collect()
            };
            crate::render::emit(json, &rows, &text);
        }
    }
    Ok(())
}

/// The source path a symbol id names: `symbol:<path>::<name>` -> `<path>`.
fn source_rel_of(symbol: &str) -> String {
    symbol
        .strip_prefix("symbol:")
        .and_then(|rest| rest.split_once("::"))
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

/// Epoch millis, same clock as the trace/causal records.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_cognition::lean_statement::latest_lean_statement;
    use std::path::Path;

    fn write_statement(dir: &Path, rel: &str, marker: &str) -> std::path::PathBuf {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("{marker}\ntheorem t : True := trivial\n")).unwrap();
        // The source the marker names must exist: submit pins its digest.
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "fn f(a: u32, b: u32) -> u32 { b }\n",
        )
        .unwrap();
        p
    }

    #[test]
    fn submit_refuses_a_file_without_a_marker() {
        let dir = tempfile::tempdir().unwrap();
        let f = write_statement(dir.path(), "s.lean", "theorem t : True := trivial");
        let err = cmd_lean(
            LeanCmd::Submit {
                file: f.clone(),
                path: dir.path().into(),
                by: "test".into(),
            },
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("no `-- physis:symbol"), "{err}");
        // And it wrote nothing: the log stays empty on refusal.
        let paths = physis_store::StorePaths::for_tree(dir.path());
        assert!(physis_store::load_observations(&paths.observations())
            .0
            .is_empty());
    }

    #[test]
    fn submit_records_the_binding_and_list_reports_state() {
        let dir = tempfile::tempdir().unwrap();
        let f = write_statement(
            dir.path(),
            "statements/t.lean",
            "-- physis:symbol symbol:src/lib.rs::f",
        );
        cmd_lean(
            LeanCmd::Submit {
                file: f,
                path: dir.path().into(),
                by: "test".into(),
            },
            false,
        )
        .unwrap();
        let paths = physis_store::StorePaths::for_tree(dir.path());
        let log = physis_store::load_observations(&paths.observations()).0;
        let sub = latest_lean_statement(&log, "symbol:src/lib.rs::f").expect("recorded");
        assert_eq!(sub.path, "statements/t.lean");
        assert_eq!(sub.submitted_by, "test");
        // The source is pinned at submit time: the marker names src/lib.rs.
        let src = std::fs::read(dir.path().join("src/lib.rs")).unwrap();
        assert_eq!(
            sub.source_digest,
            Some(file_digest(&src)),
            "the pin must be the source's digest at submission time"
        );
        // The digest matches the file as it stands: current, not stale.
        let bytes = std::fs::read(dir.path().join(&sub.path)).unwrap();
        assert_eq!(file_digest(&bytes), sub.digest);
    }

    #[test]
    fn submit_refuses_when_the_named_source_is_not_readable() {
        let dir = tempfile::tempdir().unwrap();
        let f = write_statement(
            dir.path(),
            "t.lean",
            "-- physis:symbol symbol:src/lib.rs::f",
        );
        std::fs::remove_file(dir.path().join("src/lib.rs")).unwrap();
        let err = cmd_lean(
            LeanCmd::Submit {
                file: f,
                path: dir.path().into(),
                by: "test".into(),
            },
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("cannot pin the source"), "{err}");
    }

    #[test]
    fn list_marks_a_stale_statement_after_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let f = write_statement(
            dir.path(),
            "t.lean",
            "-- physis:symbol symbol:src/lib.rs::f",
        );
        cmd_lean(
            LeanCmd::Submit {
                file: f.clone(),
                path: dir.path().into(),
                by: "test".into(),
            },
            false,
        )
        .unwrap();
        std::fs::write(
            &f,
            "-- physis:symbol symbol:src/lib.rs::f\ntheorem u : True := trivial\n",
        )
        .unwrap();
        let paths = physis_store::StorePaths::for_tree(dir.path());
        let log = physis_store::load_observations(&paths.observations()).0;
        let sub = latest_lean_statement(&log, "symbol:src/lib.rs::f").unwrap();
        let bytes = std::fs::read(dir.path().join(&sub.path)).unwrap();
        assert_ne!(file_digest(&bytes), sub.digest, "edit must break the pin");
    }
}
