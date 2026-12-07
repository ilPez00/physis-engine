use std::path::PathBuf;

use crate::catalog::CatalogStore;

/// Persistence boundary for the platform. Implementations decide where the
/// catalog lives (memory, file, future: DB). The catalog itself stays
/// agnostic and calls into this only through `CatalogStore`.
pub trait PlatformStore: Send + Sync {
    fn load(&self) -> Result<CatalogStore, String>;
    fn save(&self, store: &CatalogStore) -> Result<(), String>;
}

/// In-memory store: no persistence. Default for tests and ephemeral runs.
pub struct InMemoryStore;

impl PlatformStore for InMemoryStore {
    fn load(&self) -> Result<CatalogStore, String> {
        Ok(CatalogStore::in_memory())
    }
    fn save(&self, _store: &CatalogStore) -> Result<(), String> {
        Ok(())
    }
}

/// JSON snapshots with an exclusive advisory writer guard and atomic replacement.
/// shortcut: paths/sidecars require a stable trusted directory; use a database for hostile or multi-writer deployments.
pub struct JsonFileStore {
    pub path: PathBuf,
}

impl PlatformStore for JsonFileStore {
    fn load(&self) -> Result<CatalogStore, String> {
        CatalogStore::with_path(self.path.clone()).map_err(|e| e.to_string())
    }
    fn save(&self, store: &CatalogStore) -> Result<(), String> {
        store.save_to(&self.path).map_err(|e| e.to_string())
    }
}
