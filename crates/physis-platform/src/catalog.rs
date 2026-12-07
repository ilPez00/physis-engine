use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::auth::{can_access_tenant, require, AuthContext};
use crate::tenant::{Tenant, TenantId, TenantStore};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub tenant_id: TenantId,
    pub kind: String,
    pub source_ref: String,
    pub owner: String,
    pub tags: Vec<String>,
    pub props: BTreeMap<String, String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct CatalogFilter {
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub owner: Option<String>,
    pub prop: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    NotFound(String),
    Duplicate(String),
    PermissionDenied(String),
    TenantMismatch(String),
    Invalid(String),
    Io(String),
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CatalogError::NotFound(s) => write!(f, "not found: {s}"),
            CatalogError::Duplicate(s) => write!(f, "duplicate: {s}"),
            CatalogError::PermissionDenied(s) => write!(f, "permission denied: {s}"),
            CatalogError::TenantMismatch(s) => write!(f, "tenant mismatch: {s}"),
            CatalogError::Invalid(s) => write!(f, "invalid: {s}"),
            CatalogError::Io(s) => write!(f, "io: {s}"),
        }
    }
}
impl std::error::Error for CatalogError {}

/// Catalog contract. Implementations must enforce tenant isolation and RBAC.
pub trait Catalog {
    fn register(&mut self, ctx: &AuthContext, entry: CatalogEntry) -> Result<(), CatalogError>;
    fn lookup(
        &self,
        ctx: &AuthContext,
        tenant: &TenantId,
        id: &str,
    ) -> Result<CatalogEntry, CatalogError>;
    fn list(
        &self,
        ctx: &AuthContext,
        tenant: &TenantId,
        filter: &CatalogFilter,
    ) -> Result<Vec<CatalogEntry>, CatalogError>;
    fn delete(
        &mut self,
        ctx: &AuthContext,
        tenant: &TenantId,
        id: &str,
    ) -> Result<(), CatalogError>;
}

/// In-memory (optionally file-backed) catalog store.
pub struct CatalogStore {
    path: Option<PathBuf>,
    // Keep the stable sidecar locked across snapshot inode replacements.
    _writer: Option<std::fs::File>,
    tenants: TenantStore,
    /// tenant -> (entry_id -> entry)
    entries: BTreeMap<TenantId, BTreeMap<String, CatalogEntry>>,
}

impl CatalogStore {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            _writer: None,
            tenants: TenantStore::new(),
            entries: BTreeMap::new(),
        }
    }

    /// Open an existing snapshot, or an empty catalog if it does not exist.
    /// Invalid or unreadable snapshots are errors, never silent resets.
    /// The parent must exist; this holds an exclusive advisory writer lock until drop.
    pub fn with_path(path: PathBuf) -> Result<Self, CatalogError> {
        let path = store_path(&path)?;
        let writer = lock_writer(&path)?;
        let mut store = Self {
            path: Some(path.clone()),
            _writer: Some(writer),
            tenants: TenantStore::new(),
            entries: BTreeMap::new(),
        };
        match std::fs::read(&path) {
            Ok(data) => {
                // Serde text can echo stored props; keep the diagnostic generic.
                let snap: CatalogSnapshot = serde_json::from_slice(&data).map_err(|_| {
                    CatalogError::Invalid("catalog snapshot is not valid JSON".into())
                })?;
                store.tenants = snap.tenants;
                store.entries = snap.entries;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(CatalogError::Io(e.to_string())),
        }
        Ok(store)
    }

    pub fn tenants(&self) -> &TenantStore {
        &self.tenants
    }

    /// Trusted bootstrap access. Call `flush` to persist tenant-only changes.
    pub fn tenants_mut(&mut self) -> &mut TenantStore {
        &mut self.tenants
    }

    /// Validate the entire batch before publishing one snapshot. Empty batches do no I/O.
    pub fn register_batch(
        &mut self,
        ctx: &AuthContext,
        batch: Vec<CatalogEntry>,
    ) -> Result<(), CatalogError> {
        require(ctx, crate::auth::Permission::Write)?;
        if batch.is_empty() {
            return Ok(());
        }
        let mut entries = self.entries.clone();
        let now = Utc::now().timestamp();
        for mut entry in batch {
            if !can_access_tenant(ctx, &entry.tenant_id) {
                return Err(CatalogError::TenantMismatch(format!(
                    "caller {} cannot register into tenant {}",
                    ctx.tenant_id.0, entry.tenant_id.0
                )));
            }
            if !self.tenants.tenants.contains_key(&entry.tenant_id) {
                return Err(CatalogError::Invalid(format!(
                    "unknown tenant: {}",
                    entry.tenant_id.0
                )));
            }
            if entry.id.trim().is_empty() {
                return Err(CatalogError::Invalid("empty id".into()));
            }
            let bucket = entries.entry(entry.tenant_id.clone()).or_default();
            if bucket.contains_key(&entry.id) {
                return Err(CatalogError::Duplicate(entry.id.clone()));
            }
            if entry.created_at == 0 {
                entry.created_at = now;
            }
            entry.updated_at = now;
            bucket.insert(entry.id.clone(), entry);
        }
        self.commit_entries(entries)
    }

    pub fn flush(&self) -> Result<(), CatalogError> {
        match &self.path {
            Some(path) => self.save_to(path),
            None => Ok(()),
        }
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), CatalogError> {
        let path = store_path(path)?;
        let _writer = if self.path.as_ref() == Some(&path) {
            None
        } else {
            Some(lock_writer(&path)?)
        };
        self.save_entries(&path, &self.entries)
    }

    fn save_entries(
        &self,
        path: &std::path::Path,
        entries: &BTreeMap<TenantId, BTreeMap<String, CatalogEntry>>,
    ) -> Result<(), CatalogError> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let snap = CatalogSnapshot {
            tenants: self.tenants.clone(),
            entries: entries.clone(),
        };
        let write = || -> Result<(), Box<dyn std::error::Error>> {
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(tmp.as_file_mut(), &snap)?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            Ok(())
        };
        write().map_err(|e| CatalogError::Io(e.to_string()))
    }

    fn commit_entries(
        &mut self,
        entries: BTreeMap<TenantId, BTreeMap<String, CatalogEntry>>,
    ) -> Result<(), CatalogError> {
        if let Some(path) = &self.path {
            self.save_entries(path, &entries)?;
        }
        self.entries = entries;
        Ok(())
    }
}

fn store_path(path: &std::path::Path) -> Result<PathBuf, CatalogError> {
    let name = path
        .file_name()
        .ok_or_else(|| CatalogError::Invalid("catalog requires a file name".into()))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let path = std::fs::canonicalize(parent)
        .map_err(|e| CatalogError::Io(e.to_string()))?
        .join(name);
    refuse_symlink(&path)?;
    Ok(path)
}

fn refuse_symlink(path: &std::path::Path) -> Result<(), CatalogError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(CatalogError::Invalid(
            "catalog and writer lock must not be symlinks".into(),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CatalogError::Io(e.to_string())),
    }
}

fn lock_writer(path: &std::path::Path) -> Result<std::fs::File, CatalogError> {
    let mut lock = path.as_os_str().to_owned();
    lock.push(".lock");
    refuse_symlink(std::path::Path::new(&lock))?;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)
        .map_err(|e| CatalogError::Io(format!("catalog writer lock: {e}")))?;
    file.try_lock()
        .map_err(|e| CatalogError::Io(format!("catalog writer lock: {e}")))?;
    Ok(file)
}

#[derive(Serialize, Deserialize)]
struct CatalogSnapshot {
    tenants: TenantStore,
    entries: BTreeMap<TenantId, BTreeMap<String, CatalogEntry>>,
}

// TenantStore needs Serialize/Deserialize for snapshot. Add impls.
impl serde::Serialize for TenantStore {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.tenants.serialize(serializer)
    }
}
impl<'de> serde::Deserialize<'de> for TenantStore {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tenants = BTreeMap::<TenantId, Tenant>::deserialize(deserializer)?;
        Ok(TenantStore { tenants })
    }
}

impl Catalog for CatalogStore {
    fn register(&mut self, ctx: &AuthContext, entry: CatalogEntry) -> Result<(), CatalogError> {
        self.register_batch(ctx, vec![entry])
    }

    fn lookup(
        &self,
        ctx: &AuthContext,
        tenant: &TenantId,
        id: &str,
    ) -> Result<CatalogEntry, CatalogError> {
        if !can_access_tenant(ctx, tenant) {
            return Err(CatalogError::TenantMismatch(format!(
                "caller {} cannot read tenant {}",
                ctx.tenant_id.0, tenant.0
            )));
        }
        require(ctx, crate::auth::Permission::Read)?;
        self.entries
            .get(tenant)
            .and_then(|b| b.get(id))
            .cloned()
            .ok_or_else(|| CatalogError::NotFound(format!("{tenant:?}:{id}")))
    }

    fn list(
        &self,
        ctx: &AuthContext,
        tenant: &TenantId,
        filter: &CatalogFilter,
    ) -> Result<Vec<CatalogEntry>, CatalogError> {
        if !can_access_tenant(ctx, tenant) {
            return Err(CatalogError::TenantMismatch(format!(
                "caller {} cannot list tenant {}",
                ctx.tenant_id.0, tenant.0
            )));
        }
        require(ctx, crate::auth::Permission::Read)?;
        let bucket = match self.entries.get(tenant) {
            Some(b) => b,
            None => return Ok(vec![]),
        };
        let out: Vec<CatalogEntry> = bucket
            .values()
            .filter(|e| {
                if let Some(k) = &filter.kind {
                    if e.kind != *k {
                        return false;
                    }
                }
                if let Some(t) = &filter.tag {
                    if !e.tags.iter().any(|x| x == t) {
                        return false;
                    }
                }
                if let Some(o) = &filter.owner {
                    if e.owner != *o {
                        return false;
                    }
                }
                if let Some((k, v)) = &filter.prop {
                    if e.props.get(k) != Some(v) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();
        Ok(out)
    }

    fn delete(
        &mut self,
        ctx: &AuthContext,
        tenant: &TenantId,
        id: &str,
    ) -> Result<(), CatalogError> {
        if !can_access_tenant(ctx, tenant) {
            return Err(CatalogError::TenantMismatch(format!(
                "caller {} cannot delete in tenant {}",
                ctx.tenant_id.0, tenant.0
            )));
        }
        require(ctx, crate::auth::Permission::Write)?;
        let mut entries = self.entries.clone();
        let bucket = entries
            .get_mut(tenant)
            .ok_or_else(|| CatalogError::NotFound(format!("{tenant:?}:{id}")))?;
        if bucket.remove(id).is_none() {
            return Err(CatalogError::NotFound(format!("{tenant:?}:{id}")));
        }
        self.commit_entries(entries)
    }
}

/// Convenience: build a CatalogEntry with sensible defaults.
pub fn entry(
    tenant: TenantId,
    id: impl Into<String>,
    kind: impl Into<String>,
    source_ref: impl Into<String>,
    owner: impl Into<String>,
) -> CatalogEntry {
    CatalogEntry {
        id: id.into(),
        tenant_id: tenant,
        kind: kind.into(),
        source_ref: source_ref.into(),
        owner: owner.into(),
        tags: vec![],
        props: BTreeMap::new(),
        created_at: 0,
        updated_at: 0,
    }
}
