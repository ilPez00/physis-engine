//! Signed gift-license tests: verify signature checks are real, that a
//! modified payload or signature fails, and that a malformed/mismatched
//! product/version is refused.

use ed25519_dalek::{Signer, SigningKey};
use std::path::PathBuf;
use tempfile::tempdir;

use physis_license::{LicenseSource, SignedLicenseBackend};

fn backend() -> SignedLicenseBackend {
    // deterministic test key — never used in production
    let seed: [u8; 32] = {
        let mut s = [9u8; 32];
        s[0] = 7;
        s
    };
    let sk = SigningKey::from_bytes(&seed);
    SignedLicenseBackend {
        verification_key_hex: hex::encode(sk.verifying_key().as_bytes()),
    }
}

fn sign_key() -> SigningKey {
    let mut s = [9u8; 32];
    s[0] = 7;
    SigningKey::from_bytes(&s)
}

fn write_gift(path: &PathBuf, payload: serde_json::Value, sig_hex: Option<String>) {
    let payload_bytes = serde_json::to_vec(&payload).unwrap();
    let sig = sig_hex
        .unwrap_or_else(|| hex::encode(sign_key().sign(payload_bytes.as_slice()).to_bytes()));
    use serde_json::json;
    // envelope shape produced by `physis-license-admin issue`
    let envelope = json!({"license": payload, "signature": sig, "verify_public_keys": [hex::encode(sign_key().verifying_key().as_bytes())]});
    std::fs::write(path, serde_json::to_vec(&envelope).unwrap()).unwrap();
}

fn base_payload() -> serde_json::Value {
    serde_json::json!({
        "schema":1,"license_id":"GIFT-001","product":"physis-context",
        "edition":"individual","holder":"Andrea","type":"founders-gift",
        "major_version":1,"perpetual":true,"issued_at":chrono::Utc::now().to_rfc3339()
    })
}

fn gift_payload(mut mods: serde_json::Value) -> serde_json::Value {
    let mut payload = base_payload();
    if let Some(obj) = mods.as_object_mut() {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }
    payload
}

#[test]
fn valid_gift_license_loads() {
    let d = tempdir().unwrap();
    let p = d.path().join("andrea.physis-license");
    write_gift(&p, base_payload(), None);
    let lic = backend().verify_gift(&p).unwrap();
    assert_eq!(lic.source, LicenseSource::SignedGift);
    assert_eq!(lic.entitlement.seats, 1);
}

#[test]
fn modified_payload_fails() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    // sign the HONEST payload, then tamper with the holder in the written
    // file while keeping the original signature — this is the attack the
    // verifier must catch.
    let honest = base_payload();
    let sig = hex::encode(
        sign_key()
            .sign(serde_json::to_vec(&honest).unwrap().as_slice())
            .to_bytes(),
    );
    let mut tampered = honest;
    tampered["holder"] = serde_json::json!("Someone Else");
    write_gift(&p, tampered, Some(sig));
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn tampered_signature_fails_with_honest_payload() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(&p, base_payload(), Some("aa".repeat(64)));
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn wrong_signature_fails() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(&p, base_payload(), Some("00".repeat(64)));
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn wrong_public_key_fails() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(&p, base_payload(), None);
    let mut b = backend();
    b.verification_key_hex = "00".repeat(32);
    assert!(b.verify_gift(&p).is_err());
}

#[test]
fn malformed_json_fails() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    std::fs::write(&p, "truncated{").unwrap();
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn wrong_product_refused() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(
        &p,
        gift_payload(serde_json::json!({"product":"someone-else"})),
        None,
    );
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn wrong_major_version_refused() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(
        &p,
        gift_payload(serde_json::json!({"major_version":2})),
        None,
    );
    assert!(backend().verify_gift(&p).is_err());
}

#[test]
fn non_perpetual_gift_refused() {
    let d = tempdir().unwrap();
    let p = d.path().join("x.physis-license");
    write_gift(
        &p,
        gift_payload(serde_json::json!({"perpetual":false})),
        None,
    );
    assert!(backend().verify_gift(&p).is_err());
}
