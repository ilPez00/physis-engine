use super::connector::{Connector, ConnectorError, RawAsset};

/// Read-only table/view metadata discovery, enabled with feature `sqlite`.
/// The path is selected by a trusted operator, never supplied by an HTTP route.
#[derive(Debug, Default, Clone, Copy)]
pub struct SqliteConnector;

impl Connector for SqliteConnector {
    fn source_id(&self) -> &str {
        "sqlite"
    }

    #[cfg(not(feature = "sqlite"))]
    fn discover(&self, _config: &str) -> Result<Vec<RawAsset>, ConnectorError> {
        Err(ConnectorError::Unsupported(
            "sqlite discovery requires the sqlite feature".into(),
        ))
    }

    #[cfg(feature = "sqlite")]
    fn discover(&self, config: &str) -> Result<Vec<RawAsset>, ConnectorError> {
        use rusqlite::{Connection, OpenFlags};
        use std::collections::BTreeMap;
        use std::io::Read;

        let io = |e: std::io::Error| ConnectorError::Io(e.to_string());
        let schema = |e: rusqlite::Error| ConnectorError::Malformed(format!("SQLite schema: {e}"));
        if !std::fs::symlink_metadata(config)
            .map_err(io)?
            .file_type()
            .is_file()
        {
            return Err(ConnectorError::Malformed(
                "SQLite source must be a regular file, not a symlink".into(),
            ));
        }
        let path = std::fs::canonicalize(config).map_err(io)?;
        let database = path
            .to_str()
            .ok_or_else(|| ConnectorError::Malformed("SQLite path is not UTF-8".into()))?;
        let mut header = Vec::new();
        std::fs::File::open(&path)
            .map_err(io)?
            .take(20)
            .read_to_end(&mut header)
            .map_err(io)?;
        if !header.is_empty() {
            if header.len() != 20 || &header[..16] != b"SQLite format 3\0" {
                return Err(ConnectorError::Malformed("invalid SQLite header".into()));
            }
            // Read-only SQLite can still write WAL sidecars; refuse before SQLite opens it.
            if header[18] == 2 || header[19] == 2 {
                return Err(ConnectorError::Unsupported(
                    "SQLite WAL sources require a stable rollback-journal snapshot".into(),
                ));
            }
            if header[18] != 1 || header[19] != 1 {
                return Err(ConnectorError::Malformed(
                    "unsupported SQLite file format version".into(),
                ));
            }
        }
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| ConnectorError::Io(e.to_string()))?;
        // shortcut: no pagination; refuse more than 1,000 assets until a consumer needs it.
        let mut statement = connection
            .prepare(
                "SELECT name, type FROM main.sqlite_schema
             WHERE type IN ('table', 'view') AND name NOT GLOB 'sqlite_*'
             ORDER BY type, name LIMIT 1001",
            )
            .map_err(schema)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(schema)?;
        let mut assets = Vec::new();
        for row in rows {
            let (name, sqlite_type) = row.map_err(schema)?;
            if assets.len() == 1000 {
                return Err(ConnectorError::Malformed(
                    "SQLite source exceeds 1,000 assets; discovery refused, not truncated".into(),
                ));
            }
            let id = physis_kernel::stable_id(&["sqlite", database, &sqlite_type, &name]);
            assets.push(RawAsset {
                id: format!("sqlite:{id}"),
                kind: "dataset".into(),
                source_ref: database.into(),
                owner: String::new(),
                tags: vec![],
                props: BTreeMap::from([
                    ("database".into(), database.into()),
                    ("sqlite_type".into(), sqlite_type),
                    ("name".into(), name),
                ]),
            });
        }
        Ok(assets)
    }
}
