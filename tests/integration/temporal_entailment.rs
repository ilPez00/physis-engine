//! Integration: the temporal-entailment contract, pinned at the full runtime
//! surface.
//!
//! The R3 defect (a derived edge borrowing a witness's first-seen time as its
//! `valid_from`, repaired in `compose_derived_temporal`) was reported once and
//! then could not be reproduced — which is exactly the situation a regression
//! pin exists to end. These tests drive the same path a real world uses:
//! ontology file on disk under `.physis/ontology.json`, observations appended
//! to the log through `physis_store`, `Runtime::load`, engine snapshot. Any
//! reintroduction of the old semantics fails here loudly, with no unit-test
//! helper in between to mask it.
//!
//! Requires the `owl` feature (`cargo test -p physis-tests --features owl`).

#[cfg(feature = "owl")]
mod owl {
    use chrono::TimeZone;
    use physis_kernel::Observation;
    use physis_runtime::Runtime;
    use physis_store::StorePaths;

    /// The unit tests' `calls_ontology()`, rebuilt from the public builder so
    /// the fixture exercises the real serialization round-trip instead of
    /// importing a test helper.
    fn fixture_ontology() -> physis_ontology::Ontology {
        let mut ontology = physis_ontology::Ontology::new("temporal-fixture")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        ontology
            .relations
            .get_mut("physis:calls")
            .unwrap()
            .transitive = true;
        ontology.finalize()
    }

    fn windowed_rel(
        seq_at: chrono::DateTime<chrono::Utc>,
        subject: &str,
        body: &str,
    ) -> Observation {
        // The fold admits `rel|` triples only from host sources
        // (`is_host_source`) — an unknown source falls through the match and
        // derives nothing, which is the boundary doing its job. The fixture
        // is a canonical-log producer, so it writes as `host`.
        let mut o = Observation::new("host", subject);
        o.at = seq_at;
        o.body = body.to_string();
        o
    }

    fn utc(y: i32, m: u32, d: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    fn derived_edge(rt: &Runtime) -> &physis_kernel::Relation {
        rt.snap
            .edges
            .iter()
            .find(|e| {
                e.source.0 == "symbol:m1:a" && e.target.0 == "symbol:m1:c" && e.derivation.is_some()
            })
            .expect("transitive entailment must fire over the two premise edges")
    }

    /// The pin: declared-window premises bound the derived edge through the
    /// full pipeline — the composed window is the intersection of the
    /// premises' windows, never permanent and never a witness timestamp.
    #[test]
    #[cfg(feature = "owl")]
    fn derived_edge_composes_the_premise_intersection_through_the_real_runtime_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".physis")).unwrap();
        std::fs::write(
            root.join(".physis/ontology.json"),
            serde_json::to_string(&fixture_ontology()).unwrap(),
        )
        .unwrap();

        let paths = StorePaths::for_tree(root);
        physis_store::append_observations(
            &paths,
            [
                windowed_rel(
                    utc(2026, 11, 1),
                    "rel|CALLS|symbol:m1:a|symbol:m1:b",
                    r#"{"valid_from": "2026-11-01T00:00:00Z", "valid_until": "2026-12-15T00:00:00Z"}"#,
                ),
                windowed_rel(
                    utc(2026, 11, 2),
                    "rel|CALLS|symbol:m1:b|symbol:m1:c",
                    r#"{"valid_from": "2026-11-15T00:00:00Z", "valid_until": "2026-12-01T00:00:00Z"}"#,
                ),
            ],
        )
        .unwrap();

        let rt = Runtime::load(root).unwrap();
        let derived = derived_edge(&rt);
        assert_eq!(
            derived.temporal.valid_from,
            Some(utc(2026, 11, 15)),
            "the composed start is the later premise's declared start"
        );
        assert_eq!(
            derived.temporal.valid_until,
            Some(utc(2026, 12, 1)),
            "the composed end is the earlier premise's declared end (exclusive)"
        );
        assert_eq!(
            derived.temporal.expired_at, None,
            "expiry is an observation about a recorded claim, not something an entailment inherits"
        );
        let prov: Vec<u64> = derived.provenance.clone();
        assert!(
            prov.contains(&0) && prov.contains(&1),
            "provenance cites both witness seqs, got {prov:?}"
        );
    }

    /// The old-defect tripwire: windowless premises. The old first-seen stamp
    /// backfilled the derived edge's `valid_from` from the EARLIEST witness
    /// seq's observation time (seq 1, T1). The repaired contract composes the
    /// later premise's first-seen (seq 2, T2). The two differ by a full day,
    /// so a reintroduction flips this assertion instead of passing silently.
    #[test]
    #[cfg(feature = "owl")]
    fn windowless_derived_edge_starts_at_the_later_premise_not_the_earliest_witness() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".physis")).unwrap();
        std::fs::write(
            root.join(".physis/ontology.json"),
            serde_json::to_string(&fixture_ontology()).unwrap(),
        )
        .unwrap();

        let paths = StorePaths::for_tree(root);
        physis_store::append_observations(
            &paths,
            [
                windowed_rel(utc(2026, 11, 1), "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
                windowed_rel(utc(2026, 11, 2), "rel|CALLS|symbol:m1:b|symbol:m1:c", ""),
            ],
        )
        .unwrap();

        let rt = Runtime::load(root).unwrap();
        let derived = derived_edge(&rt);
        assert_eq!(
            derived.temporal.valid_from,
            Some(utc(2026, 11, 2)),
            "composed from the premises' effective windows, not the earliest witness's time"
        );
        assert_eq!(derived.temporal.valid_until, None);
    }
}
