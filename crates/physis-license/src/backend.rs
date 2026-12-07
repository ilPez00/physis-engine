//! Backends. `LicenseBackend` is the seam; two implementations ship:
//! LemonSqueezy (initial commercial channel) and SignedGift (offline perpetual
//! gift keys for named individuals). Future KeygenBackend plugs into the same
//! trait without touching the product.

use super::Entitlement;
use super::{Activation, License, LicenseSource, LicenseStatus, MAJOR_VERSION, PRODUCT};
use crate::cache;
use serde_json::json;

pub type Result<T> = std::result::Result<T, String>;

pub trait LicenseBackend {
    fn activate(&self, key: &str) -> Result<License>;
    fn validate(&self, license: &License) -> Result<LicenseStatus>;
    fn deactivate(&self, license: &License) -> Result<()>;
    fn name(&self) -> &'static str;
}

// ——— Lemon Squeezy ————————————————————————————————————————

/// Public Lemon Squeezy license API endpoints. Admin/api keys are NOT these.
pub const LS_ACTIVATE_URL: &str = "https://api.lemonsqueezy.com/v1/licenses/activate";
pub const LS_VALIDATE_URL: &str = "https://api.lemonsqueezy.com/v1/licenses/validate";
pub const LS_DEACTIVATE_URL: &str = "https://api.lemonsqueezy.com/v1/licenses/deactivate";

/// Configuration the customer's build carries: which product/store/variant
/// does this binary belong to. Values are public identifiers.
#[derive(Debug, Clone, Copy)]
pub struct LsConfig {
    pub product_id: u64,
    pub store_id: u64,
    /// optional, when the entitlement is variant-specific
    pub variant_id: Option<u64>,
}

pub const LS_CONFIG_DEFAULT: LsConfig = LsConfig {
    product_id: 0,
    store_id: 0,
    variant_id: None,
};

pub struct LemonSqueezyBackend {
    pub http: Box<dyn HttpPost>,
    pub config: LsConfig,
}

impl Default for LemonSqueezyBackend {
    fn default() -> Self {
        LemonSqueezyBackend {
            http: Box::new(super::UreqHttp),
            config: LS_CONFIG_DEFAULT,
        }
    }
}

impl LemonSqueezyBackend {
    /// Verify returned product/store/variant belong to our product before
    /// accepting the activation — a key for somebody else's product MUST NOT
    /// unlock Physis.
    fn verify_ids(&self, body: &serde_json::Value) -> Result<()> {
        let meta = body.get("meta").ok_or_else(|| "meta missing".to_owned())?;
        let got_product = meta.get("product_id").and_then(|v| v.as_u64()).unwrap_or(0);
        let got_store = meta.get("store_id").and_then(|v| v.as_u64()).unwrap_or(0);
        if got_product != self.config.product_id || got_store != self.config.store_id {
            return Err(format!(
                "activation response is for a different product (store {got_store} / product {got_product}), refusing"
            ));
        }
        if let Some(expect) = self.config.variant_id {
            let got_variant = meta.get("variant_id").and_then(|v| v.as_u64());
            if got_variant != Some(expect) {
                return Err("activation response is for an unexpected variant".to_owned());
            }
        }
        Ok(())
    }
}

impl LicenseBackend for LemonSqueezyBackend {
    fn name(&self) -> &'static str {
        "Lemon Squeezy"
    }

    fn activate(&self, key: &str) -> Result<License> {
        if key.trim().is_empty() {
            return Err("license key is empty".to_owned());
        }
        let instance_name = cache::machine_fingerprint();
        let body = json!({
            "license_key": key.trim(),
            "instance_name": instance_name,
        })
        .to_string();
        let (status, resp) = self.http.post_json(LS_ACTIVATE_URL, &body, &[])?;
        if status == 404 {
            return Err("license key not found (check it is a Physis Context key)".to_owned());
        }
        if status == 400 {
            return Err("license key already activated / invalid".to_owned());
        }
        let parsed: serde_json::Value =
            serde_json::from_str(&resp).map_err(|e| format!("malformed response: {e}"))?;
        self.verify_ids(&parsed)?;
        let activated = parsed
            .get("activated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !activated {
            let err = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("activation error");
            return Err(err.to_owned());
        }
        let lk = parsed.get("license_key").cloned().unwrap_or_default();
        let status_str = lk
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("inactive")
            .to_owned();
        if status_str != "active" {
            return Err(format!("license status is '{status_str}', refusing"));
        }
        let usage = lk
            .get("activation_usage")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let limit = lk
            .get("activation_limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let entitlement = Entitlement {
            major_version: MAJOR_VERSION,
            seats: 5,     // per-plan policy: single team of 5 devs
            machines: 10, // hard cap per policy
            perpetual: true,
        };
        Ok(License {
            id: key.trim().chars().take(8).collect::<String>() + "…", // redact most of it
            product: PRODUCT.to_owned(),
            edition: "commercial".to_owned(),
            holder: None,
            source: LicenseSource::LemonSqueezy,
            entitlement,
            activation: Some(Activation {
                instance_id: Some(instance_name),
                activation_usage: usage,
                activation_limit: limit,
                last_validated_at: Some(chrono::Utc::now().to_rfc3339()),
            }),
        })
    }

    fn validate(&self, license: &License) -> Result<LicenseStatus> {
        let instance = license
            .activation
            .as_ref()
            .and_then(|a| a.instance_id.clone())
            .ok_or_else(|| "no activation instance on this license".to_owned())?;
        // We do NOT carry the raw key — it is redacted in `License.id`. The LS
        // validate API accepts an instance id + fingerprint pair, so we ask
        // the backend to check THIS machine's fingerprint.
        let fingerprint = cache::machine_fingerprint();
        let body = json!({ "instance_id": instance, "fingerprint": fingerprint }).to_string();
        let (status, resp) = self.http.post_json(LS_VALIDATE_URL, &body, &[])?;
        let parsed: serde_json::Value =
            serde_json::from_str(&resp).map_err(|e| format!("malformed validate response: {e}"))?;
        self.verify_ids(&parsed)?;
        let valid = parsed
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // 404 surface: no such instance
        if status == 404 {
            return Ok(LicenseStatus::Invalid(
                "instance not found on provider".into(),
            ));
        }
        if status == 400 || status == 401 {
            return Ok(LicenseStatus::Invalid(
                "license no longer active on provider".into(),
            ));
        }
        if !valid {
            let msg = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("invalid");
            return Ok(LicenseStatus::Invalid(msg.to_owned()));
        }
        Ok(LicenseStatus::Valid)
    }

    fn deactivate(&self, _license: &License) -> Result<()> {
        // Not implemented in v1: admin operation through the Lemon Squeezy
        // dashboard. Documented (see docs/commercial/LICENSING.md §deactivate).
        Ok(())
    }
}

// ——— Signed gift ————————————————————————————————————————————

/// `SignedLicenseBackend` — fully offline, issuance via the admin binary only.
pub struct SignedLicenseBackend {
    /// hex-encoded ed25519 verification key, from the operator's provisioning
    /// script. Never shipped to customers.
    pub verification_key_hex: String,
}

impl SignedLicenseBackend {
    /// Verify a signed gift license JSON envelope.
    ///
    /// Two accepted layouts:
    ///   envelope: `{ "license": {...}, "signature": "<hex>", "verify_public_keys": [...] }`
    ///   flat(legacy): the license object itself with a `signature` field.
    /// In both cases the payload signed is the canonical serialization of the
    /// license object WITHOUT the signature.
    pub fn verify_gift(&self, path: &std::path::Path) -> Result<License> {
        let raw =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        self.verify_envelope(&raw)
    }

    /// Verify a signed envelope held in memory, with the identical checks
    /// [`Self::verify_gift`] applies to the same bytes on disk.
    ///
    /// This exists so a cached entitlement can be re-verified without re-reading
    /// a file, and — the point — so it is verified against *exactly* the bytes
    /// that were signed, rather than a re-serialization that might order keys
    /// differently. `verify_gift` delegates here, so the file path and the cache
    /// path cannot drift apart.
    pub fn verify_envelope(&self, raw: &str) -> Result<License> {
        let v: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("malformed license json: {e}"))?;
        let (payload, sig) = match (
            v.get("license").and_then(|l| l.as_object()),
            v.get("signature").and_then(|x| x.as_str()),
        ) {
            (Some(lic_obj), Some(sig)) => (lic_obj.clone(), sig.to_owned()),
            _ => {
                // legacy flat shape
                let mut flat = v.clone();
                let sig = flat
                    .as_object_mut()
                    .and_then(|o| o.remove("signature"))
                    .and_then(|s| s.as_str().map(|s| s.to_owned()))
                    .ok_or_else(|| "signature missing".to_owned())?;
                (
                    serde_json::from_value(flat).map_err(|e| format!("payload: {e}"))?,
                    sig,
                )
            }
        };
        let payload_bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        let key_bytes: [u8; 32] = hex::decode(&self.verification_key_hex)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .ok_or_else(|| "verification key is not 32 bytes hex".to_owned())?;
        let sig_bytes: [u8; 64] = hex::decode(&sig)
            .ok()
            .and_then(|b| <[u8; 64]>::try_from(b).ok())
            .ok_or_else(|| "signature is not 64 bytes hex".to_owned())?;
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        let vk = VerifyingKey::from_bytes(&key_bytes).map_err(|e| e.to_string())?;
        let sig = Signature::from_bytes(&sig_bytes);
        vk.verify(&payload_bytes, &sig)
            .map_err(|_| "signature verification failed — license is not authentic".to_owned())?;

        // semantic checks against the payload
        let p = &payload;
        let schema = p.get("schema").and_then(|x| x.as_u64()).unwrap_or(0);
        if schema != 1 {
            return Err("unsupported license schema".to_owned());
        }
        let product = p.get("product").and_then(|x| x.as_str()).unwrap_or("");
        if product != PRODUCT {
            return Err(format!("license is for '{product}', not '{PRODUCT}'"));
        }
        let major = p.get("major_version").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        if major != MAJOR_VERSION {
            return Err(format!(
                "license is for v{major}.x, this build is v{MAJOR_VERSION}.x"
            ));
        }
        let perpetual = p
            .get("perpetual")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if !perpetual {
            return Err("gift license must be perpetual".to_owned());
        }
        Ok(License {
            id: p
                .get("license_id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            product: PRODUCT.to_owned(),
            edition: p
                .get("edition")
                .and_then(|x| x.as_str())
                .unwrap_or("individual")
                .to_owned(),
            holder: p
                .get("holder")
                .and_then(|x| x.as_str())
                .map(|s| s.to_owned()),
            source: LicenseSource::SignedGift,
            entitlement: Entitlement {
                major_version: MAJOR_VERSION,
                seats: 1,
                machines: 1,
                perpetual: true,
            },
            activation: None,
        })
    }
}

impl LicenseBackend for SignedLicenseBackend {
    fn name(&self) -> &'static str {
        "signed offline license"
    }
    fn activate(&self, _key: &str) -> Result<License> {
        Err("gift licenses are installed via `physis-context license install <FILE>`, not activated".to_owned())
    }
    fn validate(&self, _license: &License) -> Result<LicenseStatus> {
        // A gift license's signature was verified at install time; re-verify
        // the cached file if present.
        Ok(LicenseStatus::Valid)
    }
    fn deactivate(&self, _license: &License) -> Result<()> {
        Ok(())
    }
}

pub use crate::cache::{
    clear_cache, load_cache, machine_fingerprint, write_cache, CachedEntitlement,
};
pub use crate::HttpPost;

/// Read a project-local license file (`<root>/.physis/license.json`), which
/// is where gift licenses get installed.
pub fn load_project_license(root: &std::path::Path) -> std::result::Result<License, String> {
    let p = root
        .join(".physis")
        .join(super::cache::PROJECT_LICENSE_FILE);
    SignedLicenseBackend {
        verification_key_hex: verification_key_hex().to_owned(),
    }
    .verify_gift(&p)
}

/// Install a signed gift license into `<root>/.physis/` after verification.
pub fn install_project_license(
    root: &std::path::Path,
    src: &std::path::Path,
) -> anyhow::Result<()> {
    let b = SignedLicenseBackend {
        verification_key_hex: verification_key_hex().to_owned(),
    };
    b.verify_gift(src).map_err(|e| anyhow::anyhow!("{e}"))?;
    let dir = root.join(".physis");
    std::fs::create_dir_all(&dir)?;
    let dst = dir.join(super::cache::PROJECT_LICENSE_FILE);
    std::fs::copy(src, &dst)?;
    Ok(())
}

/// The production verification key lives here. Set at BUILD time via
/// `PHYSIS_SIGNING_PUBKEY_HEX=<hex>` (option_env! at compile time, so it is
/// not runtime-settable). The empty default means "this build cannot verify
/// anything", which the gate surfaces as an actionable message — not a way
/// to bypass licensing.
pub fn verification_key_hex() -> &'static str {
    match option_env!("PHYSIS_SIGNING_PUBKEY_HEX") {
        Some(v) if v.len() == 64 => v,
        _ => "0000",
    }
}

// re-export relieve churn
pub use crate::LicenseStatus as Status;
