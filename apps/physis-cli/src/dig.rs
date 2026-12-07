//! `physis dig` — recover a file's exact bytes from the backup repository.
//!
//! The world model knows *what* and *when* (fs rows, tombstones); the backup
//! repository's snapshot manifests know *where the content is* (content-
//! addressed 64 KiB chunks). Nothing joined them. This module is the join:
//! path + size against the newest snapshot manifest that holds the file,
//! reassembled chunk-by-chunk with every hash verified. Absence is a finding,
//! never a guess.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// What the world model knows about a path's last life.
#[derive(Debug, Default, Clone)]
pub struct WorldFact {
    /// Sequence of the last `fs` row for the path, if the world has one.
    pub last_seen_seq: Option<u64>,
    /// Size in bytes from that row, when the body was read.
    pub size: Option<u64>,
    /// Sequence of the `removed:file:<rel>` tombstone, if the file is gone.
    pub tombstone_seq: Option<u64>,
}

/// A successful recovery: exact bytes plus the provenance to trust them.
#[derive(Debug)]
pub struct DigReport {
    /// Snapshot manifest the bytes came from, e.g. `snapshots/20261113T01….json.gz`.
    pub source_snapshot: String,
    pub size: u64,
    /// Sequence of the world's last `fs` row for the path, when known.
    pub last_seen_seq: Option<u64>,
    pub tombstone_seq: Option<u64>,
    pub bytes: Vec<u8>,
}

/// Why a path could not be recovered.
#[derive(Debug)]
pub enum DigError {
    /// No snapshot manifest contained the path (with a matching size, when
    /// the world supplied one). Names the span searched.
    NotFound {
        snapshots_searched: usize,
        oldest: Option<String>,
        newest: Option<String>,
    },
}

impl std::fmt::Display for DigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DigError::NotFound {
                snapshots_searched,
                oldest,
                newest,
            } => write!(
                f,
                "not in any retained snapshot (searched {snapshots_searched}, span {}..{})",
                oldest.as_deref().unwrap_or("<none>"),
                newest.as_deref().unwrap_or("<none>")
            ),
        }
    }
}

impl std::error::Error for DigError {}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Snapshot manifests newest-first (timestamp names sort lexicographically).
fn snapshot_names(repo: &Path) -> Result<Vec<String>> {
    let dir = repo.join("snapshots");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .with_context(|| format!("no snapshot dir at {}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".json.gz"))
        .collect();
    names.sort();
    names.reverse();
    Ok(names)
}

fn read_manifest(repo: &Path, name: &str) -> Result<Value> {
    let path = repo.join("snapshots").join(name);
    let raw = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let mut gz = flate2::read::GzDecoder::new(raw.as_slice());
    let mut json = Vec::new();
    gz.read_to_end(&mut json)
        .with_context(|| format!("decompress {}", path.display()))?;
    serde_json::from_slice(&json).with_context(|| format!("parse {}", path.display()))
}

/// Reassemble one file record from its chunks, verifying every hash.
/// Refuses — naming the offending hash — on any mismatch.
fn reassemble(repo: &Path, rel: &str, record: &Value) -> Result<Vec<u8>> {
    let chunks = record["chunks"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .map(|c| c.as_str().map(str::to_string))
                .collect::<Option<Vec<String>>>()
        })
        .context("file record has no chunk list")?;
    let expected_sha = record["sha256"]
        .as_str()
        .context("file record has no sha256")?
        .to_string();
    let expected_size = record["size"].as_u64().context("file record has no size")?;

    let mut bytes = Vec::with_capacity(expected_size as usize);
    for chunk in &chunks {
        let path = repo.join("chunks").join(chunk);
        let data = std::fs::read(&path).with_context(|| format!("read chunk {chunk}"))?;
        let actual = sha256_hex(&data);
        if &actual != chunk {
            bail!(
                "chunk hash mismatch: {chunk} holds {actual} — refusing to emit unverified bytes"
            );
        }
        bytes.extend_from_slice(&data);
    }
    let actual = sha256_hex(&bytes);
    if actual != expected_sha {
        bail!("file hash mismatch for {rel}: manifest says {expected_sha}, chunks reassemble to {actual}");
    }
    if bytes.len() as u64 != expected_size {
        bail!(
            "size mismatch for {rel}: manifest says {expected_size}, reassembled {}",
            bytes.len()
        );
    }
    Ok(bytes)
}

/// Recover `rel` from the backup repository, preferring the newest snapshot
/// that contains it with the size the world recorded (when known).
pub fn dig(repo: &Path, rel: &str, fact: &WorldFact) -> Result<DigReport> {
    let names = snapshot_names(repo)?;
    let searched = names.len();
    for name in &names {
        let manifest = read_manifest(repo, name)?;
        let Some(record) = manifest["files"].get(rel) else {
            continue;
        };
        let record_size = record["size"].as_u64().unwrap_or(0);
        if let Some(want) = fact.size {
            if record_size != want {
                // Same path, different content generation: keep looking for a
                // snapshot of exactly the bytes the world last saw.
                continue;
            }
        }
        let bytes = reassemble(repo, rel, record)?;
        return Ok(DigReport {
            source_snapshot: format!("snapshots/{name}"),
            size: bytes.len() as u64,
            last_seen_seq: fact.last_seen_seq,
            tombstone_seq: fact.tombstone_seq,
            bytes,
        });
    }
    Err(anyhow::Error::new(DigError::NotFound {
        snapshots_searched: searched,
        oldest: names.last().cloned(),
        newest: names.first().cloned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &[u8] = b"Invoice alpha\nEUR 18000 for plumbing\n";

    /// A fixture repository: one snapshot manifest + one chunk holding BODY.
    fn fixture_repo(tag: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir {tag}"));
        let repo = dir.path();
        std::fs::create_dir_all(repo.join("snapshots")).unwrap();
        std::fs::create_dir_all(repo.join("chunks")).unwrap();
        let chunk_sha = sha256_hex(BODY);
        std::fs::write(repo.join("chunks").join(&chunk_sha), BODY).unwrap();
        let manifest = serde_json::json!({
            "format": 1,
            "root": "/tmp/fixture",
            "files": {
                "notes/invoice.txt": {
                    "chunks": [chunk_sha],
                    "size": BODY.len(),
                    "sha256": sha256_hex(BODY),
                    "mode": 0o600,
                }
            }
        });
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        serde_json::to_writer(&mut gz, &manifest).unwrap();
        std::fs::write(
            repo.join("snapshots/20260101T000000000000Z.json.gz"),
            gz.finish().unwrap(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn dig_recovers_exact_bytes_and_names_the_snapshot() {
        let dir = fixture_repo("recover");
        let report = dig(
            dir.path(),
            "notes/invoice.txt",
            &WorldFact {
                last_seen_seq: Some(9),
                size: Some(BODY.len() as u64),
                tombstone_seq: Some(12),
            },
        )
        .unwrap();
        assert_eq!(report.bytes, BODY);
        assert_eq!(
            report.source_snapshot,
            "snapshots/20260101T000000000000Z.json.gz"
        );
        assert_eq!(report.tombstone_seq, Some(12));
    }

    #[test]
    fn dig_refuses_a_corrupt_chunk_instead_of_emitting_unverified_bytes() {
        let dir = fixture_repo("corrupt");
        let repo = dir.path();
        // Flip one byte inside the chunk.
        let chunk_sha = sha256_hex(BODY);
        let path = repo.join("chunks").join(&chunk_sha);
        let mut data = std::fs::read(&path).unwrap();
        data[0] ^= 0xff;
        std::fs::write(&path, data).unwrap();

        let err = dig(repo, "notes/invoice.txt", &WorldFact::default()).unwrap_err();
        assert!(
            err.to_string().contains("chunk hash mismatch") && err.to_string().contains(&chunk_sha),
            "{err}"
        );
    }

    #[test]
    fn dig_reports_absence_as_a_finding_with_the_span_searched() {
        let dir = fixture_repo("absent");
        let err = dig(dir.path(), "never/existed.txt", &WorldFact::default()).unwrap_err();
        let down = err.downcast_ref::<DigError>().expect("typed absence");
        match down {
            DigError::NotFound {
                snapshots_searched,
                oldest,
                newest,
            } => {
                assert_eq!(*snapshots_searched, 1);
                assert_eq!(oldest.as_deref(), Some("20260101T000000000000Z.json.gz"));
                assert_eq!(newest.as_deref(), Some("20260101T000000000000Z.json.gz"));
            }
        }
    }

    #[test]
    fn dig_skips_snapshots_whose_size_differs_from_the_worlds_record() {
        let dir = fixture_repo("sizemiss");
        let repo = dir.path();
        // A second, newer snapshot holds the same path at a different size.
        let other = b"a different generation\n";
        let chunk_sha = sha256_hex(other);
        std::fs::write(repo.join("chunks").join(&chunk_sha), other).unwrap();
        let manifest = serde_json::json!({
            "format": 1,
            "files": {
                "notes/invoice.txt": {
                    "chunks": [chunk_sha],
                    "size": other.len(),
                    "sha256": sha256_hex(other),
                    "mode": 0o600,
                }
            }
        });
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        serde_json::to_writer(&mut gz, &manifest).unwrap();
        std::fs::write(
            repo.join("snapshots/20260201T000000000000Z.json.gz"),
            gz.finish().unwrap(),
        )
        .unwrap();

        // The world saw 24 bytes; the newer snapshot holds 23 → the older
        // snapshot with the matching size wins.
        let report = dig(
            repo,
            "notes/invoice.txt",
            &WorldFact {
                size: Some(BODY.len() as u64),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.bytes, BODY);
        assert_eq!(
            report.source_snapshot,
            "snapshots/20260101T000000000000Z.json.gz"
        );
    }
}
