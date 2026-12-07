//! physis-platform — Palantir-like data platform layer (additive).
//!
//! Multi-tenancy, central catalog, RBAC. Depends only on `physis-kernel`
//! (ids) so it never drags the single-operator engine into platform builds.
//! Stores are separate from `physis-store`'s append-only log; this crate
//! never writes to that log.

pub mod auth;
pub mod catalog;
pub mod storage;
pub mod tenant;

pub use auth::{require, AuthContext, Permission, Role};
pub use catalog::{entry, Catalog, CatalogEntry, CatalogError, CatalogFilter, CatalogStore};
pub use storage::{InMemoryStore, JsonFileStore, PlatformStore};
pub use tenant::{Tenant, TenantId, TenantStore};
