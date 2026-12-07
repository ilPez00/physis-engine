use physis_ontology::Ontology;

#[test]
fn every_semantic_field_changes_the_hash() {
    let original = Ontology::canonical();
    let mut cardinality = original.clone();
    cardinality
        .relations
        .get_mut("physis:calls")
        .unwrap()
        .cardinality = "1".into();
    assert_ne!(original.hash, cardinality.finalize().hash);
    let mut id_kind = original.clone();
    id_kind.entities.get_mut("physis:symbol").unwrap().id_kind = "different".into();
    assert_ne!(original.hash, id_kind.finalize().hash);
}

#[test]
fn imported_hash_is_recomputed() {
    let mut value = serde_json::to_value(Ontology::canonical()).unwrap();
    value["hash"] = "untrusted-stale-hash".into();
    let loaded = Ontology::from_json_str(&value.to_string()).unwrap();
    assert_ne!(loaded.hash, "untrusted-stale-hash");
    assert_eq!(loaded.hash, loaded.clone().finalize().hash);
}

#[test]
fn exported_shapes_target_subjects_and_never_terminate_inside_a_property() {
    let shapes = Ontology::canonical().to_shacl();
    assert!(shapes.contains("sh:targetSubjectsOf"));
    assert!(!shapes.contains("sh:minCount 0 ."));
    assert!(!shapes.contains("sh:targetClass <http://physis.dev/ontology#service> ;\n    sh:property [\n        sh:path <http://physis.dev/ontology#runs>"));
}

#[test]
fn generated_types_include_both_runs_ranges() {
    let declarations = Ontology::canonical().to_typescript();
    let runs: Vec<&str> = declarations
        .lines()
        .filter(|line| line.contains("predicate: \"RUNS\""))
        .collect();
    assert!(
        runs.iter().any(|line| line.contains("\"process\"")),
        "{runs:?}"
    );
    assert!(
        runs.iter().any(|line| line.contains("\"service\"")),
        "{runs:?}"
    );
}

#[test]
fn endpoint_value_enumerations_and_patterns_are_not_ignored() {
    let mut json = serde_json::to_value(Ontology::canonical()).unwrap();
    json["relations"]["physis:calls"]["to_values"] = serde_json::json!(["symbol:lib.rs::allowed"]);
    json["relations"]["physis:calls"]["from_pattern"] = serde_json::json!("^symbol:src/");
    let ontology = Ontology::from_json_str(&json.to_string()).unwrap();
    assert!(ontology
        .validate_edge(
            "CALLS",
            "symbol:src/a.rs::run",
            "symbol:lib.rs::allowed",
            "",
            1
        )
        .is_none());
    assert!(ontology
        .validate_edge(
            "CALLS",
            "symbol:src/a.rs::run",
            "symbol:lib.rs::other",
            "",
            1
        )
        .is_some());
    assert!(ontology
        .validate_edge(
            "CALLS",
            "symbol:tests/a.rs::run",
            "symbol:lib.rs::allowed",
            "",
            1
        )
        .is_some());
    let shapes = ontology.to_shacl();
    assert!(shapes.contains("sh:in"));
    assert!(shapes.contains("sh:pattern"));
}

#[test]
fn invalid_patterns_and_cardinalities_are_rejected_at_load() {
    let mut json = serde_json::to_value(Ontology::canonical()).unwrap();
    json["relations"]["physis:calls"]["to_pattern"] = serde_json::json!("[");
    assert!(Ontology::from_json_str(&json.to_string()).is_err());
    json["relations"]["physis:calls"]
        .as_object_mut()
        .unwrap()
        .remove("to_pattern");
    for invalid in ["nonsense", "3..1", "-1", "1..oops"] {
        json["relations"]["physis:calls"]["cardinality"] = serde_json::json!(invalid);
        assert!(
            Ontology::from_json_str(&json.to_string()).is_err(),
            "{invalid}"
        );
    }
}
