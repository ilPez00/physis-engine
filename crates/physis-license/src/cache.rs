//! Stable anonymous machine fingerprint + local entitlement cache.

use crate::backend::SignedLicenseBackend;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Hashed machine fingerprint. Never sends the raw machine-id.
/// SHA256(product_namespace || stable_identifier)→32hex.
pub fn machine_fingerprint() -> String {
    let raw = std::fs::read_to_string("/etc/machine-id")
        .or_else(|_| std::fs::read_to_string("/proc/sys/kernel/random/boot_id"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| {
            // container / unusual env: cgroup path is stable for this
            // container's lifetime; fallback to hostname otherwise.
            std::fs::read_to_string("/proc/self/cgroup")
                .map(|c| {
                    c.lines()
                        .next()
                        .and_then(|l| l.split(':').nth(2).map(|s| s.to_owned()))
                        .unwrap_or_else(hostname)
                })
                .unwrap_or_else(|_| hostname())
        });
    fingerprint_from_raw(&raw)
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned())
}

pub fn fingerprint_from_raw(raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(super::FINGERPRINT_NS.as_bytes());
    h.update(b"||");
    h.update(raw.as_bytes());
    hex::encode(&h.finalize()[..16])
}

/// Cache path under the platform config dir, e.g.
/// ~/.config/physis-context/license.json
pub fn cache_path() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            home_dir()
                .map(|h| h.join(".config"))
                .unwrap_or_else(|| PathBuf::from("."))
        });
    let dir = base.join(super::CONFIG_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(super::CACHE_FILE))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

/// Cached entitlement. `status` mirrors the backend's verdict on last check;
/// `validated_at` is a UTC ISO8601.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntitlement {
    pub license: super::License,
    pub validated_at: String,
    pub grace_days_before_expiry: Option<i64>,
    /// The signed envelope exactly as it was verified at install time.
    ///
    /// Without it a cache cannot be re-checked: `License` keeps the *parsed*
    /// payload and drops the signature, so after the install there was nothing
    /// left to verify against. That made the user-level cache an integrity
    /// boundary rather than a cryptographic one — anyone able to write this file
    /// granted themselves entitlement.
    ///
    /// `None` on every cache written before this field existed. Those caches
    /// still load (breaking a paying customer's product on upgrade is worse than
    /// the gap they carry), and [`load_cache_checked`] tells the caller which
    /// case it got so it can say so out loud.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_envelope: Option<String>,
}

pub fn load_cache() -> Option<CachedEntitlement> {
    let p = cache_path()?;
    let raw = std::fs::read_to_string(&p).ok()?;
    // A corrupted cache must fail clean (delete + report missing), not crash
    // the product: the customer can reactivate.
    match serde_json::from_str::<CachedEntitlement>(&raw) {
        Ok(e) => Some(e),
        Err(_) => {
            let _ = std::fs::remove_file(&p);
            None
        }
    }
}

/// Outcome of [`load_cache_checked`].
#[derive(Debug, Clone, PartialEq)]
pub enum CacheTrust {
    /// The cache carried a signed envelope and it verified against this build's
    /// verification key.
    Verified,
    /// The cache predates envelope retention, so it cannot be verified. It was
    /// verified once at install; re-running `license install --user` upgrades it.
    LegacyUnverifiable,
}

/// [`load_cache`], but says whether what it loaded can be re-verified.
///
/// A tampered cache — one whose envelope does not verify — is **dropped**, not
/// returned: it is exactly the case the signature exists to catch, and leaving
/// it on disk would mean the next call trusted it again.
pub fn load_cache_checked(verification_key_hex: &str) -> (Option<CachedEntitlement>, CacheTrust) {
    let Some(cached) = load_cache() else {
        return (None, CacheTrust::LegacyUnverifiable);
    };
    let Some(raw) = cached.signed_envelope.as_deref() else {
        return (Some(cached), CacheTrust::LegacyUnverifiable);
    };
    let backend = SignedLicenseBackend {
        verification_key_hex: verification_key_hex.to_owned(),
    };
    match backend.verify_envelope(raw) {
        // Adopt what the envelope says, discarding the cache's parsed copy.
        // Verifying the envelope and then returning the cached struct would let
        // a hand-edited `license` field ride along untouched — the signature
        // would be checked while the tampered value was what got used. This is
        // the version that actually closes the hole.
        Ok(verified) => (
            Some(CachedEntitlement {
                license: verified,
                ..cached
            }),
            CacheTrust::Verified,
        ),
        Err(_) => {
            let _ = clear_cache();
            (None, CacheTrust::LegacyUnverifiable)
        }
    }
}

pub fn write_cache(e: &CachedEntitlement) -> anyhow::Result<PathBuf> {
    let p = cache_path().ok_or_else(|| anyhow::anyhow!("no config dir"))?;
    std::fs::write(&p, serde_json::to_vec(e)?).map_err(|e| anyhow::anyhow!("write cache: {e}"))?;
    Ok(p)
}

pub fn clear_cache() -> anyhow::Result<()> {
    if let Some(p) = cache_path() {
        std::fs::remove_file(&p).map_err(|e| anyhow::anyhow!("remove cache: {e}"))?;
    }
    Ok(())
}

/// Project-local license filename (gift installs).
pub const PROJECT_LICENSE_FILE: &str = "license.json";
