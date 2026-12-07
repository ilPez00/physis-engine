use super::catalog::CatalogError;
use super::tenant::{TenantId, SYSTEM_TENANT};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Role {
    Viewer,
    Editor,
    Admin,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Read,
    Write,
    ManageUsers,
    SystemAdmin,
}

impl Role {
    pub fn has(self, perm: Permission) -> bool {
        match self {
            Role::Viewer => matches!(perm, Permission::Read),
            Role::Editor => matches!(perm, Permission::Read | Permission::Write),
            Role::Admin => matches!(
                perm,
                Permission::Read | Permission::Write | Permission::ManageUsers
            ),
            Role::System => matches!(perm, Permission::SystemAdmin),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub tenant_id: TenantId,
    pub role: Role,
    pub actor: String,
}

/// Check that `ctx` holds `perm`. Returns `PermissionDenied` otherwise.
pub fn require(ctx: &AuthContext, perm: Permission) -> Result<(), CatalogError> {
    if !ctx.role.has(perm) {
        return Err(CatalogError::PermissionDenied(format!(
            "role {:?} lacks {:?}",
            ctx.role, perm
        )));
    }
    Ok(())
}

/// Tenant isolation: a non-system caller may only touch their own tenant.
/// The system role may only touch the system tenant (it cannot read tenant data).
pub fn can_access_tenant(ctx: &AuthContext, tenant: &TenantId) -> bool {
    if ctx.role == Role::System {
        return tenant.0 == SYSTEM_TENANT;
    }
    ctx.tenant_id == *tenant
}
