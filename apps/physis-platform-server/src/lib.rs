//! physis-platform-server — thin, std-only HTTP surface over the catalog.
//!
//! Authentication is a single API key (header `x-api-key`). The key maps to
//! one tenant and one role; there are no cookies and no sessions in v1.
//! Request handling is a pure function so it is testable without sockets.

use physis_platform::{
    AuthContext, Catalog, CatalogError, CatalogFilter, CatalogStore, Role, TenantId,
};

pub struct Config {
    pub api_key: String,
    pub tenant: String,
    pub role: Role,
}

pub struct Response {
    pub status: u16,
    pub body: String,
}

fn ctx(cfg: &Config) -> AuthContext {
    AuthContext {
        tenant_id: TenantId::new(cfg.tenant.clone()),
        role: cfg.role,
        actor: "api-key".into(),
    }
}

fn json(status: u16, body: impl serde::Serialize) -> Response {
    Response {
        status,
        body: serde_json::to_string(&body).unwrap_or_else(|_| "{}".into()),
    }
}

fn err(status: u16, msg: &str) -> Response {
    json(status, serde_json::json!({ "error": msg }))
}

fn catalog_error(error: CatalogError) -> Response {
    match error {
        CatalogError::NotFound(_) => err(404, "not found"),
        CatalogError::Duplicate(_) => err(409, "already exists"),
        CatalogError::PermissionDenied(_) | CatalogError::TenantMismatch(_) => {
            err(403, "forbidden")
        }
        CatalogError::Invalid(_) => err(400, "invalid catalog entry"),
        CatalogError::Io(_) => err(500, "catalog storage failed"),
    }
}

/// Handle one request. `path` is the raw path with query string stripped.
/// `api_key` is the value of the `x-api-key` header, if present.
pub fn handle(
    cfg: &Config,
    store: &mut CatalogStore,
    method: &str,
    path: &str,
    body: Option<&str>,
    api_key: Option<&str>,
) -> Response {
    if path == "/health" {
        return Response {
            status: 200,
            body: "ok".into(),
        };
    }
    if cfg.api_key.trim().is_empty() || api_key != Some(cfg.api_key.as_str()) {
        return err(401, "missing or invalid api key");
    }

    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    // /v1/<tenant>/catalog[/<id>]
    if parts.len() < 3 || parts[0] != "v1" || parts[2] != "catalog" {
        return err(404, "not found");
    }
    if parts[1] != cfg.tenant {
        return err(403, "key is not scoped to this tenant");
    }
    let auth = ctx(cfg);

    match (method, parts.len()) {
        ("GET", 3) => match store.list(
            &auth,
            &TenantId::new(cfg.tenant.clone()),
            &CatalogFilter::default(),
        ) {
            Ok(entries) => json(200, entries),
            Err(e) => catalog_error(e),
        },
        ("GET", 4) => {
            let id = parts[3];
            match store.lookup(&auth, &TenantId::new(cfg.tenant.clone()), id) {
                Ok(e) => json(200, e),
                Err(e) => catalog_error(e),
            }
        }
        ("POST", 3) => {
            let body = body.unwrap_or("");
            let entry: physis_platform::CatalogEntry = match serde_json::from_str(body) {
                Ok(e) => e,
                Err(e) => return err(400, &format!("bad body: {e}")),
            };
            match store.register(&auth, entry) {
                Ok(()) => json(201, serde_json::json!({ "ok": true })),
                Err(e) => catalog_error(e),
            }
        }
        ("DELETE", 4) => {
            let id = parts[3];
            match store.delete(&auth, &TenantId::new(cfg.tenant.clone()), id) {
                Ok(()) => json(200, serde_json::json!({ "ok": true })),
                Err(e) => catalog_error(e),
            }
        }
        _ => err(405, "method not allowed"),
    }
}
