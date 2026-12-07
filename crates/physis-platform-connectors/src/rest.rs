use super::connector::{Connector, ConnectorError, RawAsset};

/// Generic REST connector stub.
///
/// shortcut: needs an HTTP client dependency; upgrade when a consumer names
/// a real endpoint. Refuses honestly until then.
#[derive(Debug, Default, Clone, Copy)]
pub struct RestConnector;

impl Connector for RestConnector {
    fn source_id(&self) -> &str {
        "rest"
    }

    fn discover(&self, _config: &str) -> Result<Vec<RawAsset>, ConnectorError> {
        Err(ConnectorError::Unsupported(
            "rest connector not implemented; use jsonl for now".into(),
        ))
    }
}
