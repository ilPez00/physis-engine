use std::collections::BTreeMap;

use physis_platform::{CatalogEntry, TenantId};

/// One asset discovered by a connector, before it is registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawAsset {
    pub id: String,
    pub kind: String,
    pub source_ref: String,
    pub owner: String,
    pub tags: Vec<String>,
    pub props: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorError {
    Unsupported(String),
    Malformed(String),
    Io(String),
}

impl std::fmt::Display for ConnectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectorError::Unsupported(s) => write!(f, "unsupported: {s}"),
            ConnectorError::Malformed(s) => write!(f, "malformed: {s}"),
            ConnectorError::Io(s) => write!(f, "io: {s}"),
        }
    }
}
impl std::error::Error for ConnectorError {}

/// A source adapter. `config` is connector-specific (a path, a URL, a JSON
/// blob); connectors must not interpret it as a shell command.
pub trait Connector {
    fn source_id(&self) -> &str;
    fn discover(&self, config: &str) -> Result<Vec<RawAsset>, ConnectorError>;
}

/// Map a discovered asset into a catalog entry for one tenant.
pub fn raw_to_entry(tenant: &TenantId, raw: RawAsset) -> CatalogEntry {
    CatalogEntry {
        id: raw.id,
        tenant_id: tenant.clone(),
        kind: raw.kind,
        source_ref: raw.source_ref,
        owner: raw.owner,
        tags: raw.tags,
        props: raw.props,
        created_at: 0,
        updated_at: 0,
    }
}
