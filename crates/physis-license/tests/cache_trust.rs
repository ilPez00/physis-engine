//! Cache-trust tests. The user-level entitlement cache used to be trusted
//! outright: `License` keeps the parsed payload and drops the signature, so
//! nothing was left to re-check, and anyone able to write the cache file
//! granted themselves entitlement.
//!
//! These pin the fixed behaviour and, deliberately, the compatibility behaviour
//! for caches that predate envelope retention.
//!
//! **One test, on purpose.** The cache location comes from `XDG_CONFIG_HOME`,
//! which is process-global. Four tests running in parallel would each point it
//! somewhere else and race over one cache file — I wrote it that way first and
//! two tests failed for reasons that had nothing to do with the cache. The
//! assertions are a sequence over one directory, so that is how they read.

use ed25519_dalek::{Signer, SigningKey};
use physis_license::cache::{
    cache_path, load_cache_checked, write_cache, CacheTrust, CachedEntitlement,
};
use physis_license::{License, SignedLicenseBackend};
use serde_json::json;

fn signing_key() -> SigningKey {
    let mut s = [9u8; 32];
    s[0] = 7;
    SigningKey::from_bytes(&s)
}

fn verification_key_hex() -> String {
    hex::encode(signing_key().verifying_key().as_bytes())
}

fn backend() -> SignedLicenseBackend {
    SignedLicenseBackend {
        verification_key_hex: verification_key_hex(),
    }
}

fn payload() -> serde_json::Value {
    json!({
        "schema": 1,
        "license_id": "CACHE-TRUST-1",
        "product": "physis-context",
        "edition": "individual",
        "holder": "cache trust",
        "perpetual": true,
        "major_version": 1,
    })
}

/// The exact bytes an install keeps: a signed envelope, verbatim.
fn signed_envelope() -> String {
    let p = payload();
    let bytes = serde_json::to_vec(&p).unwrap();
    let sig = hex::encode(signing_key().sign(bytes.as_slice()).to_bytes());
    serde_json::to_string(&json!({ "license": p, "signature": sig })).unwrap()
}

fn genuine_license() -> License {
    backend()
        .verify_envelope(&signed_envelope())
        .expect("envelope verifies")
}

fn write_cache_with(envelope: Option<String>, lic: License) -> std::path::PathBuf {
    write_cache(&CachedEntitlement {
        license: lic,
        validated_at: "2026-10-04T00:00:00Z".to_string(),
        grace_days_before_expiry: None,
        signed_envelope: envelope,
    })
    .expect("cache written");
    cache_path().expect("cache path")
}

#[test]
fn a_user_cache_is_only_as_trusted_as_its_signature() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var("XDG_CONFIG_HOME", dir.path());
    let key = verification_key_hex();

    // 1. What the installer writes now: an envelope that verifies every load.
    let path = write_cache_with(Some(signed_envelope()), genuine_license());
    let (cached, trust) = load_cache_checked(&key);
    assert!(cached.is_some(), "an authentic cache must load");
    assert_eq!(
        trust,
        CacheTrust::Verified,
        "an authentic cache is Verified"
    );

    // 2. Edit the cache's parsed `license` field and leave the signature alone.
    //    This is what someone with write access would try. The load may succeed —
    //    the signature is genuine — but the value that comes back must be the one
    //    the envelope attests to, so the edit buys nothing.
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["license"]["edition"] = json!("platinum");
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    let (cached, trust) = load_cache_checked(&key);
    assert_eq!(
        trust,
        CacheTrust::Verified,
        "the signature itself is still genuine"
    );
    let cached = cached.expect("an authentic envelope still loads");
    assert_eq!(
        cached.license.edition, "individual",
        "an edited cache field must be discarded in favour of what the signed envelope says"
    );

    // 3. Now break the signature itself. This must be refused and the cache
    //    dropped, so the next call cannot trust it either.
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut sig = v["signed_envelope"].as_str().unwrap().to_owned();
    sig = sig.replace("\"signature\":\"", "\"signature\":\"00");
    v["signed_envelope"] = json!(sig);
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    let (cached, _) = load_cache_checked(&key);
    assert!(
        cached.is_none(),
        "a cache whose signature does not verify must be refused"
    );
    assert!(
        !path.exists(),
        "a cache that fails verification must be dropped, not left for the next call to trust"
    );

    // 4. A well-formed envelope signed by a key this build does not trust.
    let mut other = [3u8; 32];
    other[0] = 1;
    let rogue = SigningKey::from_bytes(&other);
    let p = payload();
    let bytes = serde_json::to_vec(&p).unwrap();
    let rogue_envelope = json!({
        "license": p,
        "signature": hex::encode(rogue.sign(bytes.as_slice()).to_bytes()),
    })
    .to_string();
    write_cache_with(Some(rogue_envelope), genuine_license());
    let (cached, _) = load_cache_checked(&key);
    assert!(
        cached.is_none(),
        "an envelope from another signer must be refused"
    );

    // 5. Compatibility, not endorsement: a cache written before this field
    //    existed still works, because breaking a paying install on upgrade is
    //    worse than the gap it carries — and the gap closes with one offline
    //    command. It is reported as unverifiable so the product can say so.
    write_cache_with(None, genuine_license());
    let (cached, trust) = load_cache_checked(&key);
    assert!(cached.is_some(), "a pre-existing cache must keep working");
    assert_eq!(
        trust,
        CacheTrust::LegacyUnverifiable,
        "and must be reported as unverifiable"
    );
}
