//! Integration: the cross-domain causal demonstration (milestone 4).
//!
//! One fold, three domains: live USGS quake rows, a live open-meteo weather
//! row, and operator-declared `rel|` operations. The acceptance contract:
//!
//! 1. live connector rows become world entities (quake + weather);
//! 2. declared operations fold into edges **only** when their shape matches
//!    a measured lane — the others are recorded refusals, not silences;
//! 3. the `causes` edge count across the whole snapshot is **zero**: the
//!    fold structurally declines causation it has no evidence for, so
//!    co-occurrence stays what it is — an observation, never a cause;
//! 4. every entity's evidence cites the log rows that produced it.

use physis_kernel::Observation;
use physis_query::build_snapshot;

fn row(seq: u64, source: &str, subject: &str, body: &str) -> Observation {
    let mut o = Observation::new(source, subject)
        .with_body(body)
        .by("crossdomain-demo");
    o.seq = seq;
    o
}

/// The connector's real shape: the body `id` carries the provider prefix
/// (`usgs:{event_id}`), which is what makes the doubled subject
/// `geo:usgs:quakes:usgs:{event_id}` bridge-canonical.
fn quake_row(seq: u64, id: &str, label: &str) -> Observation {
    row(
        seq,
        "connector:usgs",
        &format!("geo:usgs:quakes:usgs:{id}"),
        &serde_json::json!({
            "id": format!("usgs:{id}"), "layer": "quakes",
            "lat": 38.216, "lon": 14.239,
            "seq": 0, "observed_at": "2026-11-12T02:03:10Z",
            "freshness_secs": 3600, "label": label
        })
        .to_string(),
    )
}

fn weather_row(seq: u64) -> Observation {
    let mut o = row(
        seq,
        "connector:open-meteo",
        "ext:open-meteo:weather:38.2200,15.2400",
        "",
    );
    o.props.insert("temperature_2m".into(), "17.4".into());
    o.props.insert("wind_speed_10m".into(), "5.1".into());
    o
}

#[test]
fn crossdomain_demo_one_fold_three_domains_zero_causes() {
    let rows = vec![
        // Domain 1: live USGS quakes near the Aeolian Islands (real events
        // ingested 2026-11-17; fixture rows carry the same shapes).
        quake_row(1, "us7000txgq", "M4.6 54 km WNW of Malfa, Italy"),
        quake_row(2, "us7000tyrc", "M4.2 58 km WNW of Malfa, Italy"),
        // Domain 2: live open-meteo weather at the depot coordinates.
        weather_row(3),
        // Domain 3: declared operations. Two lane-valid (logistics lanes the
        // adapters actually measure), two lane-refused (place→asset
        // CONTAINS, org→asset DEPENDS_ON), one causation attempt.
        row(
            4,
            "host",
            "rel|STOCKED_AT|location:depot-milazzo|item:crate-aeolian-1",
            "",
        ),
        row(
            5,
            "host",
            "rel|REQUIRES|job:freight-run-1|item:crate-aeolian-1",
            "",
        ),
        row(
            6,
            "host",
            "rel|CONTAINS|place:milazzo|asset:depot-milazzo",
            "",
        ),
        row(
            7,
            "host",
            "rel|DEPENDS_ON|org:tyrrhenian-freight|asset:depot-milazzo",
            "",
        ),
        row(
            8,
            "host",
            "rel|CAUSES|geo:usgs:quakes:usgs:us7000txgq|job:freight-run-1",
            "",
        ),
    ];

    let snap = build_snapshot(&rows, None, None);

    // 1. Live rows are world objects, evidence-cited.
    let quake = &snap.entities["geo:usgs:quakes:usgs:us7000txgq"];
    assert_eq!(quake.kind, "geo");
    assert_eq!(quake.label, "M4.6 54 km WNW of Malfa, Italy");
    // Evidence [1, 8]: the live row produced it, and the declared CAUSES
    // attempt (row 8) cites it as an endpoint — the citation is honest even
    // though the edge itself is refused.
    assert_eq!(quake.evidence, vec![1, 8]);
    assert_eq!(
        snap.entities["geo:usgs:quakes:usgs:us7000tyrc"].evidence,
        vec![2]
    );
    let weather = &snap.entities["ext:open-meteo:weather:38.2200,15.2400"];
    assert_eq!(weather.kind, "ext");
    assert_eq!(weather.evidence, vec![3]);

    // 2. Declared operations: lane-valid shapes fold into edges with the
    //    declaring row as provenance; lane-refused shapes do not, and the
    //    refusal is a named contradiction, not a silence.
    let stocked = snap
        .edges
        .iter()
        .find(|e| e.predicate.as_str() == "STOCKED_AT")
        .expect("lane-valid declared STOCKED_AT must fold");
    assert_eq!(stocked.source.0, "location:depot-milazzo");
    assert_eq!(stocked.target.0, "item:crate-aeolian-1");
    assert!(
        stocked.provenance.contains(&4),
        "provenance cites the declaring row"
    );
    let requires = snap
        .edges
        .iter()
        .find(|e| e.predicate.as_str() == "REQUIRES")
        .expect("lane-valid declared REQUIRES must fold");
    assert!(requires.provenance.contains(&5));

    for (pred, from, to) in [
        ("CONTAINS", "place:milazzo", "asset:depot-milazzo"),
        (
            "DEPENDS_ON",
            "org:tyrrhenian-freight",
            "asset:depot-milazzo",
        ),
    ] {
        assert!(
            !snap.edges.iter().any(|e| {
                e.predicate.as_str() == pred && e.source.0 == from && e.target.0 == to
            }),
            "{pred} {from} -> {to} has no measured lane and must not fold"
        );
        assert!(
            snap.contradictions.iter().any(|v| {
                v.predicate.to_lowercase().replace('-', "_") == pred.to_lowercase()
                    && v.source == from
                    && v.target == to
                    && v.reason.contains("lane refusal")
            }),
            "the {pred} refusal is recorded: {:?}",
            snap.contradictions
        );
    }

    // 3. The acceptance line: zero causes edges across the whole snapshot.
    //    The CAUSES attempt (row 8) is refused — `Causes` has no measured
    //    lanes — so co-occurrence of a quake, weather and a freight job in
    //    one world is reported as observation only.
    let causes = snap
        .edges
        .iter()
        .filter(|e| e.predicate.as_str() == "CAUSES")
        .count();
    assert_eq!(
        causes, 0,
        "no fabricated causation: the fold declines CAUSES"
    );
    assert!(
        snap.contradictions
            .iter()
            .any(|v| v.predicate == "causes" && v.seq == 8),
        "the CAUSES refusal names its row: {:?}",
        snap.contradictions
    );

    // 4. Declared entities exist because the declaring rows cite them.
    for id in [
        "location:depot-milazzo",
        "item:crate-aeolian-1",
        "job:freight-run-1",
        "place:milazzo",
        "asset:depot-milazzo",
        "org:tyrrhenian-freight",
    ] {
        assert!(
            snap.entities.contains_key(id),
            "{id} derived from its declaring row"
        );
    }
}
