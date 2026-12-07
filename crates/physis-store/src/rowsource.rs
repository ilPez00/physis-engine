//! RowSource contract: the kernel-side abstraction every adapter implements.
//! A RowSource produces rows from an external cursor; rows carry a stable PK
//! and source cursor so the kernel can dedupe + build Provenance (P14).
//! Defined in physis-store so P14 Provenance does not pull an adapter dep.

use physis_kernel::Observation;

/// One row from an external cursor. `key` is the stable PK within `table`;
/// `body` is the row payload (JSON text or a projection). `cursor` is an
/// opaque source cursor for ordering/idempotency.
#[derive(Debug, Clone)]
pub struct IndexedRow {
    pub table: String,
    pub key: String,
    pub cursor: String,
    pub body: String,
}

/// Adapter contract. `open` returns an iterator over stable, ordered rows;
/// `changed_since` returns only rows mutated after a watermark cursor
/// (P16). Rows carry a stable PK and source cursor so the kernel dedupes +
/// builds provenance (P14).
pub trait RowSource {
    type Cursor;
    /// Open a cursor over the source; rows must be deterministically ordered
    /// (so replay is stable) and stable-PK'd (idempotent re-ingest).
    fn open(
        cursor: &Self::Cursor,
    ) -> anyhow::Result<Box<dyn Iterator<Item = anyhow::Result<IndexedRow>>>>;
    /// Rows changed since `watermark` (a Revision cursor or stored stamp).
    /// Default = all rows (full scan); adapters override for `updated_at`
    /// compare or WAL tracking.
    fn changed_since(
        cursor: &Self::Cursor,
        watermark: &str,
    ) -> anyhow::Result<Box<dyn Iterator<Item = anyhow::Result<IndexedRow>>>> {
        let _ = (cursor, watermark);
        Err(anyhow::anyhow!(
            "changed_since not implemented for this RowSource"
        ))
    }
    /// Foreign-key / join relations discovered by the adapter, surfaced as
    /// kernel Relations (P18). Default: none. Adapters (sqlite FK list)
    /// override to emit `DerivedFrom`/`DependsOn` edges between row subjects.
    fn relations(cursor: &Self::Cursor) -> anyhow::Result<Vec<physis_kernel::Relation>> {
        let _ = cursor;
        Ok(Vec::new())
    }
}

/// Persist watermarks per (source, table) for incremental re-ingest (P16).
pub mod watermarks {
    use std::collections::BTreeMap;
    use std::path::Path;
    #[derive(Default, serde::Serialize, serde::Deserialize)]
    pub struct WatermarkLog(BTreeMap<String, String>);
    impl WatermarkLog {
        pub fn load(root: &Path) -> Self {
            let p = crate::StorePaths::for_tree(root).watermarks();
            let Ok(b) = std::fs::read_to_string(&p) else {
                return Self::default();
            };
            serde_json::from_str(&b).unwrap_or_default()
        }
        pub fn set(&mut self, key: &str, stamp: &str) {
            self.0.insert(key.to_string(), stamp.to_string());
        }
        pub fn get(&self, key: &str) -> Option<&str> {
            self.0.get(key).map(String::as_str)
        }
        pub fn save(&self, root: &Path) -> anyhow::Result<()> {
            let p = crate::StorePaths::for_tree(root).watermarks();
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(p, serde_json::to_string_pretty(self)?)?;
            Ok(())
        }
    }
}

/// Map an IndexedRow to an append-only Observation with provenance.
pub fn row_to_observation(row: &IndexedRow, adapter: &str) -> Observation {
    let table = &row.table;
    let row_key = &row.key;
    Observation::new(format!("{adapter}:{table}"), format!("{table}:{row_key}"))
        .with_body(row.body.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn row_to_observation_source_is_adapter_table() {
        let row = IndexedRow {
            table: "people".into(),
            key: "rowid:1".into(),
            cursor: "db".into(),
            body: "{}".into(),
        };
        let obs = row_to_observation(&row, "sqlite:test.db");
        assert_eq!(obs.source.0, "sqlite:test.db:people");
        assert_eq!(obs.subject, "people:rowid:1");
    }

    // P16: watermark persistence round-trips per (source, table).
    struct WStore;
    impl RowSource for WStore {
        type Cursor = String;
        fn open(
            _c: &Self::Cursor,
        ) -> anyhow::Result<Box<dyn Iterator<Item = anyhow::Result<IndexedRow>>>> {
            Ok(Box::new(std::iter::empty()))
        }
    }

    #[test]
    fn watermark_log_round_trip() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let mut log = watermarks::WatermarkLog::load(root);
        assert!(log.get("sqlite:test.db:people").is_none());
        log.set("sqlite:test.db:people", "rev-abc");
        log.save(root).unwrap();
        // reload -> persisted value
        let log2 = watermarks::WatermarkLog::load(root);
        assert_eq!(log2.get("sqlite:test.db:people"), Some("rev-abc"));
    }

    #[test]
    fn changed_since_default_is_not_implemented() {
        // A RowSource that overrides only open() inherits the default
        // changed_since -> Err (v1 full-scan fallback semantics).
        let r = WStore::changed_since(&"c".into(), "w");
        assert!(r.is_err());
    }
}
