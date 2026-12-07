//! Model weight-artifact provenance: which file a descriptor points at and the
//! digest of its bytes.
//!
//! The registry says what a model *claims* to be; this records the artifact the
//! claim names. Remote paths are reported as `remote` with no digest rather than
//! downloading weights, and an unreadable path is `missing`, never an invented
//! hash.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelArtifact {
    pub model_id: String,
    pub path: String,
    /// `local_file`, `remote`, or `missing`.
    pub kind: String,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
    pub note: Option<String>,
}

fn is_remote(path: &str) -> bool {
    [
        "http://",
        "https://",
        "ollama://",
        "hf://",
        "s3://",
        "gs://",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

pub fn artifact_for_path(model_id: &str, path: &str) -> ModelArtifact {
    if is_remote(path) {
        return ModelArtifact {
            model_id: model_id.to_string(),
            path: path.to_string(),
            kind: "remote".into(),
            bytes: None,
            sha256: None,
            note: Some("remote weights: digest is not computed against a local file".into()),
        };
    }
    let mut file = match File::open(Path::new(path)) {
        Ok(file) => file,
        Err(e) => {
            return ModelArtifact {
                model_id: model_id.to_string(),
                path: path.to_string(),
                kind: "missing".into(),
                bytes: None,
                sha256: None,
                note: Some(format!("cannot open: {e}")),
            }
        }
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Err(e) => {
                return ModelArtifact {
                    model_id: model_id.to_string(),
                    path: path.to_string(),
                    kind: "missing".into(),
                    bytes: Some(total),
                    sha256: None,
                    note: Some(format!("read failed after {total} bytes: {e}")),
                }
            }
        }
    }
    ModelArtifact {
        model_id: model_id.to_string(),
        path: path.to_string(),
        kind: "local_file".into(),
        bytes: Some(total),
        sha256: Some(
            hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        ),
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_file_records_bytes_and_sha256() {
        let path = std::env::temp_dir().join(format!(
            "physis-model-artifact-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, b"abc").unwrap();
        let art = artifact_for_path("m", path.to_str().unwrap());
        assert_eq!(art.kind, "local_file");
        assert_eq!(art.bytes, Some(3));
        assert_eq!(
            art.sha256.as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(art.note, None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn remote_and_missing_never_invent_a_digest() {
        let remote = artifact_for_path("m", "ollama://nomic-embed-text:latest");
        assert_eq!(remote.kind, "remote");
        assert_eq!(remote.sha256, None);
        assert!(remote.note.is_some());

        let missing = artifact_for_path("m", "/nonexistent/weights.bin");
        assert_eq!(missing.kind, "missing");
        assert_eq!(missing.sha256, None);
        assert!(missing.note.is_some());
    }
}
