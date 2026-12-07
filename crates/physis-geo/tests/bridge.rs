//! Canonical bridge contract: source namespace is identity; coordinates are not.
use physis_geo::{
    bridge::{canonical_subject, subject_key},
    GeoObservation,
};

fn report() -> GeoObservation {
    GeoObservation {
        id: "usgs:same".into(),
        layer: "quakes".into(),
        lat: 35.6,
        lon: 139.7,
        seq: 0,
        observed_at: "2026-11-11T00:00:00Z".into(),
        freshness_secs: 3600,
        label: Some("Fixture event".into()),
    }
}

#[test]
fn bridge_provider_and_native_id_define_identity_not_position_or_label() {
    let first = report();
    assert_eq!(
        canonical_subject("a", &first).unwrap(),
        "geo:a:quakes:usgs:same"
    );
    assert_ne!(
        canonical_subject("a", &first).unwrap(),
        canonical_subject("b", &first).unwrap()
    );
    let mut changed = first.clone();
    changed.lat = -20.0;
    changed.seq = 999;
    changed.label = Some("Revised label".into());
    assert_eq!(
        canonical_subject("a", &first).unwrap(),
        canonical_subject("a", &changed).unwrap()
    );
    assert_eq!(
        subject_key("a", "quakes", "usgs:same").unwrap(),
        canonical_subject("a", &first).unwrap()
    );
}

#[test]
fn bridge_refuses_ambiguous_namespaces_and_malformed_reports() {
    for provider in ["", "a:b", "../a", "a\n", " a"] {
        assert!(
            canonical_subject(provider, &report()).is_err(),
            "{provider:?}"
        );
    }
    let mut row = report();
    row.lat = f64::NAN;
    assert!(canonical_subject("a", &row).is_err());
    row = report();
    row.lon = 190.0;
    assert!(canonical_subject("a", &row).is_err());
    row = report();
    row.observed_at = "unknown".into();
    assert!(canonical_subject("a", &row).is_err());
    row = report();
    row.id = "".into();
    assert!(canonical_subject("a", &row).is_err());
    row = report();
    row.layer = "quakes:other".into();
    assert!(canonical_subject("a", &row).is_err());
    assert!(subject_key(&"a".repeat(65), "quakes", "id").is_err());
    assert!(subject_key("a", "quakes", &"x".repeat(513)).is_err());
    row = report();
    row.label = Some("x".repeat(1025));
    assert!(canonical_subject("a", &row).is_err());
}
