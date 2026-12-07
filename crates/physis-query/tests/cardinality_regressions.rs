use physis_kernel::Observation;
use physis_ontology::Ontology;
use physis_query::build_snapshot_with_ontology;

fn observation(source: &str, subject: &str, seq: u64) -> Observation {
    let mut observation = Observation::new(source, subject).by("regression");
    observation.seq = seq;
    observation
}

fn schema(cardinality: &str) -> Ontology {
    Ontology::new("cardinality-regressions")
        .entity("physis:symbol", "Symbol", ["id"], "symbol")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            cardinality,
        )
        .finalize()
}

#[test]
fn repeated_evidence_is_not_multiple_values() {
    let ontology = Ontology::new("one-definition")
        .entity("physis:file", "File", ["id"], "file")
        .entity("physis:symbol", "Symbol", ["id"], "symbol")
        .relation(
            "physis:defines",
            "DEFINES",
            "physis:file",
            "physis:symbol",
            "1",
        )
        .finalize();
    let snapshot = build_snapshot_with_ontology(
        &[
            observation("rust", "lib.rs#1:fn a", 1),
            observation("rust", "lib.rs#1:fn a", 2),
        ],
        None,
        None,
        Some(&ontology),
    );
    assert_eq!(snapshot.edges.len(), 1);
    assert!(
        snapshot.contradictions.is_empty(),
        "{:?}",
        snapshot.contradictions
    );
}

#[test]
fn counts_enforce_nonfunctional_upper_bounds() {
    let snapshot = build_snapshot_with_ontology(
        &[
            observation("host", "rel|CALLS|symbol:a|symbol:b", 1),
            observation("host", "rel|CALLS|symbol:a|symbol:c", 2),
            observation("host", "rel|CALLS|symbol:a|symbol:d", 3),
        ],
        None,
        None,
        Some(&schema("0..2")),
    );
    assert_eq!(
        snapshot
            .contradictions
            .iter()
            .filter(|v| v.predicate == "calls")
            .count(),
        1
    );
}

#[test]
fn required_properties_with_zero_values_are_checked() {
    let snapshot = build_snapshot_with_ontology(
        &[observation("rust", "lib.rs#1:fn a", 1)],
        None,
        None,
        Some(&schema("1")),
    );
    assert!(
        snapshot
            .contradictions
            .iter()
            .any(|v| v.predicate == "calls"),
        "{:?}",
        snapshot.contradictions
    );
}

#[cfg(feature = "owl")]
#[test]
fn inferred_values_are_checked_too() {
    let mut ontology = schema("0..1");
    ontology
        .relations
        .get_mut("physis:calls")
        .unwrap()
        .transitive = true;
    let snapshot = build_snapshot_with_ontology(
        &[
            observation("host", "rel|CALLS|symbol:a|symbol:b", 1),
            observation("host", "rel|CALLS|symbol:b|symbol:c", 2),
        ],
        None,
        None,
        Some(&ontology.finalize()),
    );
    assert_eq!(snapshot.edges.len(), 3);
    assert_eq!(
        snapshot
            .contradictions
            .iter()
            .filter(|v| v.predicate == "calls")
            .count(),
        1
    );
}
