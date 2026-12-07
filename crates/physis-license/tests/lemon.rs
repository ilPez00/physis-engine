//! Exhaustive license tests. No test contacts Lemon Squeezy — every remote
//! call goes through the `HttpPost` seam and is mocked here.

use physis_license::backend::{
    LemonSqueezyBackend, LicenseBackend, LsConfig, LS_ACTIVATE_URL, LS_CONFIG_DEFAULT,
};
use physis_license::HttpPost;
use physis_license::{
    load_cache, machine_fingerprint, write_cache, CachedEntitlement, License, LicenseSource,
};

struct MockHttp {
    status: u16,
    body: String,
}
impl HttpPost for MockHttp {
    fn post_json(
        &self,
        url: &str,
        _body: &str,
        _h: &[(&str, &str)],
    ) -> Result<(u16, String), String> {
        if url == LS_ACTIVATE_URL {
            return Ok((self.status, self.body.clone()));
        }
        Err(format!("unexpected url {url}"))
    }
}

fn ls_backend(status: u16, body: &str) -> LemonSqueezyBackend {
    LemonSqueezyBackend {
        http: Box::new(MockHttp {
            status,
            body: body.to_owned(),
        }),
        config: LsConfig {
            product_id: 1,
            store_id: 1,
            variant_id: None,
        },
    }
}

fn ls_body(
    product_id: u64,
    store_id: u64,
    activ: bool,
    license_status: &str,
    usage: u64,
    limit: u64,
) -> String {
    serde_json::json!({
        "activated": activ,
        "error": null,
        "license_key": { "status": license_status, "activation_usage": usage, "activation_limit": limit },
        "meta": { "product_id": product_id, "store_id": store_id, "variant_id": 2 },
    })
    .to_string()
}

#[test]
fn valid_activation_response_yields_license() {
    let b = ls_backend(200, &ls_body(1, 1, true, "active", 3, 10));
    let lic = b.activate("KSJK-XXXX").unwrap();
    assert_eq!(lic.source, LicenseSource::LemonSqueezy);
    assert!(lic.id.len() < 16, "key must be redacted, got {}", lic.id);
    assert_eq!(lic.entitlement.machines, 10);
}

#[test]
fn invalid_key_is_rejected() {
    let b = ls_backend(404, &ls_body(1, 1, false, "inactive", 0, 10));
    assert!(b.activate(" zdecy").is_err());
}

#[test]
fn key_for_somebody_elses_product_is_refused() {
    // right response shape, wrong store_id — must NOT unlock Physis
    let b = ls_backend(200, &ls_body(1, 999, true, "active", 0, 10));
    assert!(b.activate("KS").is_err());
}

#[test]
fn activation_limit_reached_is_reported() {
    let b = ls_backend(200, &ls_body(1, 1, true, "active", 10, 10));
    let lic = b.activate("KEY").unwrap();
    assert_eq!(lic.activation.as_ref().unwrap().activation_usage, 10);
    assert_eq!(lic.activation.as_ref().unwrap().activation_limit, 10);
}

#[test]
fn disabled_license_status_refused() {
    let b = ls_backend(200, &ls_body(1, 1, false, "disabled", 0, 10));
    assert!(b.activate("KEY").is_err());
}

#[test]
fn network_unavailable_reports_clean_error() {
    struct Down;
    impl HttpPost for Down {
        fn post_json(
            &self,
            _u: &str,
            _b: &str,
            _h: &[(&str, &str)],
        ) -> Result<(u16, String), String> {
            Err("connection refused".into())
        }
    }
    let b = LemonSqueezyBackend {
        http: Box::new(Down),
        config: LS_CONFIG_DEFAULT,
    };
    let e = b.activate("KEY").unwrap_err();
    assert!(e.contains("refused"));
}

// Both cache tests touch the same on-disk cache; rust runs tests in parallel
// threads in one process, so they must serialize.
static CACHE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static CACHE_CONFIG: std::sync::LazyLock<tempfile::TempDir> = std::sync::LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", dir.path());
    dir
});

#[test]
fn cache_roundtrip_and_grace() {
    let _g = CACHE_LOCK.lock().unwrap();
    std::sync::LazyLock::force(&CACHE_CONFIG);
    let lic = License {
        id: "KEY".into(),
        product: "physis-context".into(),
        edition: "commercial".into(),
        holder: None,
        source: LicenseSource::LemonSqueezy,
        entitlement: physis_license::Entitlement::default(),
        activation: None,
    };
    let c = CachedEntitlement {
        license: lic.clone(),
        validated_at: "2026-10-01".into(),
        grace_days_before_expiry: Some(30),
        // A cache written by `activate` has no envelope: it is keyed, not
        // filed, so there are no signed bytes to keep. That is exactly what
        // `cache_trust.rs` exercises as the unverifiable case.
        signed_envelope: None,
    };
    write_cache(&c).unwrap();
    let loaded = load_cache().unwrap();
    assert_eq!(loaded.license.id, "KEY");
    physis_license::clear_cache().unwrap();
    assert!(load_cache().is_none());
}

#[test]
fn corrupted_cache_is_clean_failure_not_crash() {
    let _g = CACHE_LOCK.lock().unwrap();
    std::sync::LazyLock::force(&CACHE_CONFIG);
    let p = physis_license::cache::cache_path().unwrap();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "truncated{").unwrap();
    assert!(load_cache().is_none());
}

#[test]
fn fingerprint_is_hashed_and_stable() {
    let a = machine_fingerprint();
    let b = machine_fingerprint();
    assert_eq!(a, b, "fingerprint must be stable");
    assert_eq!(a.len(), 32); // 16 bytes hex — not the raw machine-id
                             // different raw sources produce different fingerprints
    assert_ne!(
        physis_license::cache::fingerprint_from_raw("one"),
        physis_license::cache::fingerprint_from_raw("two")
    );
}
