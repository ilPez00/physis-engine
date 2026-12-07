use serde::{Deserialize, Serialize};

/// Isolated namespace. Every catalog entry, connector and user belongs to
/// exactly one tenant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TenantId(pub String);

impl TenantId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tenant {
    pub id: TenantId,
    pub name: String,
    pub created_at: i64,
}

/// System tenant id used for platform administration. It cannot read tenant
/// data (enforced in `auth`).
pub const SYSTEM_TENANT: &str = "__system__";

#[derive(Debug, Default, Clone)]
pub struct TenantStore {
    pub tenants: std::collections::BTreeMap<TenantId, Tenant>,
}

impl TenantStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, tenant: Tenant) -> Result<(), String> {
        if self.tenants.contains_key(&tenant.id) {
            return Err(format!("tenant already exists: {}", tenant.id.0));
        }
        self.tenants.insert(tenant.id.clone(), tenant);
        Ok(())
    }

    pub fn get(&self, id: &TenantId) -> Option<&Tenant> {
        self.tenants.get(id)
    }

    pub fn list(&self) -> Vec<&Tenant> {
        self.tenants.values().collect()
    }

    pub fn remove(&mut self, id: &TenantId) -> Result<(), String> {
        if id.0 == SYSTEM_TENANT {
            return Err("cannot remove system tenant".into());
        }
        if self.tenants.remove(id).is_none() {
            return Err(format!("tenant not found: {}", id.0));
        }
        Ok(())
    }
}
