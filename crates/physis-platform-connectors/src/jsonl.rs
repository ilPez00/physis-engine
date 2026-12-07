use std::collections::BTreeMap;

use serde::Deserialize;

use super::connector::{Connector, ConnectorError, RawAsset};

/// Reads a JSON-Lines file: one JSON object per line.
///
/// Required per line: `id`, `kind`. Optional: `source_ref`, `owner`,
/// `tags` (array of strings), `props` (object of string values).
#[derive(Debug, Default, Clone, Copy)]
pub struct JsonlConnector;

#[derive(Deserialize)]
struct Line {
    id: String,
    kind: String,
    #[serde(default)]
    source_ref: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    props: BTreeMap<String, String>,
}

impl Connector for JsonlConnector {
    fn source_id(&self) -> &str {
        "jsonl"
    }

    fn discover(&self, config: &str) -> Result<Vec<RawAsset>, ConnectorError> {
        let data = std::fs::read_to_string(config)
            .map_err(|e| ConnectorError::Io(format!("{config}: {e}")))?;
        let mut out = Vec::new();
        for (n, line) in data.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parsed: Line = serde_json::from_str(line)
                .map_err(|e| ConnectorError::Malformed(format!("line {}: {e}", n + 1)))?;
            if out.len() == 1000 {
                return Err(ConnectorError::Malformed(
                    "JSONL source exceeds 1,000 assets; discovery refused, not truncated".into(),
                ));
            }
            out.push(RawAsset {
                id: parsed.id,
                kind: parsed.kind,
                source_ref: parsed.source_ref,
                owner: parsed.owner,
                tags: parsed.tags,
                props: parsed.props,
            });
        }
        Ok(out)
    }
}
