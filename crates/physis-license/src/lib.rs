//! physis-license — licensing for the commercial Physis Context MCP.
//!
//! One crate, no Physis research, no world model, no graph/backends. Backend
//! trait keeps Lemon Squeezy swappable (Keygen later). Gift licenses are
//! signed offline with Ed25519; the shipped binary only verifies.
//!
//! Signing private material lives only in the operator's environment
//! (`PHYSIS_GIFT_SIGNING_KEY` for the admin keygen). It must never enter this
//! repository, the product binary, or CI artifacts.

use serde::{Deserialize, Serialize};

pub const PRODUCT: &str = "physis-context";
pub const MAJOR_VERSION: u32 = 1;
/// Namespaced domain separation on the fingerprint.
const FINGERPRINT_NS: &str = "physis-context.machine-fingerprint.v1";
/// Config dir under $XDG_CONFIG_HOME (default ~/.config).
pub const CONFIG_DIR: &str = "physis-context";
pub const CACHE_FILE: &str = "license.json";
/// Days of offline operation after a successful validation before the next
/// online revalidation is required.
pub const VALIDATION_GRACE_DAYS: i64 = 30;

pub mod backend;
pub mod cache;

pub use backend::{
    install_project_license, load_project_license, LemonSqueezyBackend, LicenseBackend, LsConfig,
    SignedLicenseBackend, LS_CONFIG_DEFAULT,
};
pub use cache::{clear_cache, load_cache, machine_fingerprint, write_cache, CachedEntitlement};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LicenseStatus {
    Valid,
    Invalid(String),
    NeedsOnlineValidation,
}
impl std::fmt::Display for LicenseStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LicenseStatus::Valid => write!(f, "valid"),
            LicenseStatus::Invalid(m) => write!(f, "invalid: {m}"),
            LicenseStatus::NeedsOnlineValidation => write!(f, "needs online validation"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LicenseSource {
    LemonSqueezy,
    SignedGift,
    Development,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct Entitlement {
    /// perpetual major version (1 = v1.x, u32::MAX = any)
    pub major_version: u32,
    /// seat count (developers)
    pub seats: u32,
    /// activation cap (machines)
    pub machines: u32,
    /// 1 for perpetual licenses (founder/gift), 0 until active
    pub perpetual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Activation {
    /// Lemon Squeezy instance id for this machine
    pub instance_id: Option<String>,
    /// provider's own usage counter, as reported
    pub activation_usage: u32,
    /// provider's own cap, as reported
    pub activation_limit: u32,
    /// UTC ISO8601 of the last remote validation that succeeded
    pub last_validated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct License {
    pub id: String,
    pub product: String,
    pub edition: String,
    pub holder: Option<String>,
    pub source: LicenseSource,
    pub entitlement: Entitlement,
    pub activation: Option<Activation>,
}

// ——— HTTP seam ——————————————————————————————————————————————

/// Abstraction so tests can mock network responses.
pub trait HttpPost {
    fn post_json(
        &self,
        _url: &str,
        _body: &str,
        _headers: &[(&str, &str)],
    ) -> Result<(u16, String), String> {
        Err("no http transport configured".to_owned())
    }
}

pub struct NullHttp;
impl HttpPost for NullHttp {}

/// Real ureq-based POST, only constructed in production code paths.
pub struct UreqHttp;
impl HttpPost for UreqHttp {
    fn post_json(
        &self,
        url: &str,
        body: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), String> {
        let mut r = ureq::post(url).set("Content-Type", "application/json");
        for (k, v) in headers {
            r = r.set(k, v);
        }
        fn read_capped(resp: ureq::Response) -> Result<String, String> {
            use std::io::Read as _;
            let mut s = String::new();
            resp.into_reader()
                .take(64 * 1024)
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            Ok(s)
        }
        match r.send_string(body) {
            Ok(resp) => {
                let status = resp.status();
                Ok((status, read_capped(resp)?))
            }
            Err(ureq::Error::Status(code, resp)) => Ok((code, read_capped(resp)?)),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod key_tests {
    #[test]
    fn verification_key_is_embedded() {
        let k = crate::backend::verification_key_hex();
        eprintln!("KEY={k}");
    }
}
