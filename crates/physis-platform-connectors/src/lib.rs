//! physis-platform-connectors — source adapters for the platform layer.
//!
//! A connector turns an external source into `RawAsset`s, which the caller
//! registers into a tenant's catalog. No shell, no arbitrary write paths.

pub mod connector;
pub mod jsonl;
pub mod rest;
pub mod sqlite;

pub use connector::{raw_to_entry, Connector, ConnectorError, RawAsset};
pub use jsonl::JsonlConnector;
pub use rest::RestConnector;
pub use sqlite::SqliteConnector;

/// Look up a connector by its `source_id`. Unknown sources are refused.
pub fn by_source_id(source_id: &str) -> Option<Box<dyn Connector>> {
    match source_id {
        "jsonl" => Some(Box::new(JsonlConnector)),
        "sqlite" => Some(Box::new(SqliteConnector)),
        "rest" => Some(Box::new(RestConnector)),
        _ => None,
    }
}
