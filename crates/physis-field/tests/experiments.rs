//! The required experiments, as executable tests.

use physis_field::bench;
use physis_field::demo;
use physis_field::field::{Field, FieldConfig, GraphDelta};
use physis_field::mapping::{map_structure, AnalogyKind};
use physis_field::{Assertion, Concept, Origin};

const CAP_INPUT: &str = "A small, round, yellow plastic bottle cap.";

#[test]
fn yellow_cap_candidates_carry_evidence_and_negatives_stay_out() {
    let mut f = Field::new(demo::yellow_cap());
    let r = f.activate_text(CAP_INPUT, &[], 12);
    assert!(
        r.seeds.contains(&"cap".to_string()),
        "the text resolves to the observed cap: {:?}",
        r.seeds
    );
    for id in [
        "sun",
        "wheel",
        "coin",
        "tennis_ball",
        "cell",
        "cell_nucleus",
    ] {
        let a = r.find(id).unwrap_or_else(|| panic!("{id} missing: {r:?}"));
        assert!(!a.support.is_empty(), "{id} has no why-path");
        let why = a.support[0].summary();
        assert!(
            why.contains("has_color") || why.contains("has_shape") || why.contains("contains"),
            "{id} support is unexpected: {why}"
        );
        assert!(a.confidence > 0.0, "{id} has no confidence");
    }
    for negative in ["mountain", "book", "database", "theorem"] {
        assert!(
            r.find(negative).is_none(),
            "negative control {negative} entered the foreground: {r:?}"
        );
    }
    // Ambiguous cases are allowed to appear, but they must be lower than the
    // two-property matches.
    let sun = r.find("sun").unwrap().strength;
    if let Some(moon) = r.find("moon") {
        assert!(moon.strength < sun, "moon must not outrank sun");
    }
}

#[test]
fn inhibition_suppresses_without_deleting_and_release_restores() {
    let mut f = Field::new(demo::yellow_cap());
    let before = f.activate_text(CAP_INPUT, &[], 12);
    assert!(before.find("sun").is_some());
    f.inhibit("sun", 2.0);
    let during = f.activate_text(CAP_INPUT, &[], 12);
    assert!(during.find("sun").is_none(), "sun must be suppressed");
    assert!(f.graph.has("sun"), "the node must survive");
    assert!(
        f.graph.incoming("q:color:yellow").len() >= 2,
        "the evidence edges must survive"
    );
    assert!(f.release("sun"));
    let after = f.activate_text(CAP_INPUT, &[], 12);
    assert!(after.find("sun").is_some(), "sun must be eligible again");
}

#[test]
fn atom_solar_is_structural_and_cell_solar_is_weak_with_mismatches() {
    let g = demo::cell_solar();
    let atom = map_structure(&g, "atom", "solar", 2, 24);
    assert!(matches!(
        atom.kind,
        AnalogyKind::Structural | AnalogyKind::Causal | AnalogyKind::Mixed
    ));
    let pairs: Vec<(&str, &str)> = atom
        .correspondences
        .iter()
        .map(|c| (c.source.as_str(), c.target.as_str()))
        .collect();
    assert!(pairs.contains(&("atom_nucleus", "sun")), "{pairs:?}");
    assert!(pairs.contains(&("electron", "planet")), "{pairs:?}");
    assert!(atom.score > 0.6, "score {}", atom.score);
    assert!(
        atom.mismatches
            .iter()
            .any(|m| m.reason.contains("opposed scale")),
        "the scale mismatch must be explicit: {:?}",
        atom.mismatches
    );

    let cell = map_structure(&g, "cell", "solar", 2, 24);
    assert!(cell.score < atom.score, "cell must be weaker than atom");
    assert!(
        cell.mismatches.len() >= 2,
        "weak analogy needs disanalogy: {:?}",
        cell.mismatches
    );
}

#[test]
fn opaque_labels_cannot_be_matched_by_surface_but_structure_is_recovered() {
    let g = demo::opaque_systems();
    let m = map_structure(&g, "A", "W", 2, 16);
    let expected = [("A", "W"), ("B", "X"), ("C", "Y"), ("D", "Z")];
    for (s, t) in expected {
        assert!(
            m.correspondences
                .iter()
                .any(|c| c.source == s && c.target == t && c.supported),
            "missing structural pair {s}↔{t}: {:?}",
            m.correspondences
        );
    }
    // The labels are disjoint; this is the negative control for similarity.
    assert!(!g.text("A").contains('W'));
    assert!(!g.text("B").contains('X'));
}

#[test]
fn two_stream_separates_confirmed_from_speculative() {
    let (phil, rust) = demo::two_streams();
    let g = demo::merge(&phil, &rust);
    let m = map_structure(&g, "change", "mutation", 2, 24);
    let has = |s: &str, t: &str| {
        m.correspondences
            .iter()
            .any(|c| c.source == s && c.target == t && c.supported)
    };
    assert!(has("change", "mutation"));
    assert!(has("identity", "state"));
    assert!(has("persistence", "ownership"));
    // The mapper does not promote drive-vs-constrain; it is retained as a
    // speculative label, not silently accepted.
    assert!(!has("contradiction", "dependency"));
}

#[test]
fn incremental_two_stream_update_keeps_both_streams_inspectable() {
    let (phil, rust) = demo::two_streams();
    let g = demo::merge(&phil, &rust);
    let mut f = Field::with_config(g, FieldConfig::default());
    f.activate(&["change"], &[], 12);
    let before = f.graph.assertions.len();
    let d = f.observe_delta(GraphDelta {
        add_concepts: vec![Concept::new("borrow_state", "borrow state", "concept")],
        add_assertions: vec![Assertion {
            subject: "borrow".into(),
            predicate: "requires".into(),
            object: "state".into(),
            origin: Origin::User,
            confidence: 1.0,
            source: "test".into(),
            evidence: vec!["user".into()],
        }],
        remove_keys: vec![],
    });
    assert_eq!(d.added_assertions, 1);
    assert!(f.graph.has("borrow_state"));
    let m = map_structure(&f.graph, "change", "mutation", 2, 24);
    assert!(!m.correspondences.is_empty());
    assert!(f.graph.assertions.len() > before);
}

#[test]
fn benchmark_shows_structural_arm_beats_surface_on_opaque_pairs() {
    let r = bench::run();
    let activation = r.arms.iter().find(|a| a.arm == "activation").unwrap();
    let complete = r.arms.iter().find(|a| a.arm == "complete").unwrap();
    assert_eq!(activation.structural_pairs, 0);
    assert_eq!(complete.structural_pairs, 4);
    assert_eq!(complete.structural_recall, 1.0);
    assert!(complete.supported_top8 >= 5);
    assert_eq!(complete.negatives_top5, 0);
    assert_eq!(r.llm_calls, 0);
    assert!(
        r.latency_median_ms < 100.0,
        "actual {}",
        r.latency_median_ms
    );
}

#[test]
fn combined_commonsense_has_the_rule_bridge_and_cell() {
    let g = demo::combined();
    assert!(
        g.assertions
            .iter()
            .any(|a| a.subject == "cell" && a.predicate == "has_shape"),
        "cell should get the inferred morphology edge"
    );
    let mut f = Field::new(g);
    f.config.top_k = 50;
    let r = f.activate_text(CAP_INPUT, &[], 50);
    let ids: Vec<&str> = r.active.iter().map(|a| a.id.as_str()).collect();
    println!("combined active: {ids:?}");
    for id in [
        "sun",
        "tennis_ball",
        "coin",
        "wheel",
        "cell",
        "cell_nucleus",
    ] {
        let a = r
            .find(id)
            .unwrap_or_else(|| panic!("{id} missing: {ids:?}"));
        assert!(!a.support.is_empty(), "{id} lacks a why-path");
        assert!(!a.sources.is_empty(), "{id} lacks a source");
    }
    let sun = r.find("sun").unwrap();
    assert!(
        sun.sources.len() >= 2,
        "sun should be corroborated: {:?}",
        sun.sources
    );
    assert!(sun.origins.contains(&Origin::Inferred));
    assert!(r.interpretations.iter().any(|i| i.concept == "bottle"));
}

#[test]
fn extended_nextkb_is_optional_and_attributed() {
    let g = demo::nextkb_extended();
    assert!(g.nodes.len() > 8_000, "nodes {}", g.nodes.len());
    assert!(
        g.assertions.len() >= 9_000,
        "assertions {}",
        g.assertions.len()
    );
    let source = g.sources.get("nextkb").expect("nextkb source");
    assert_eq!(source.license, "CC-BY-4.0");
    assert!(g.assertions.iter().all(|a| a.source == "nextkb"));
}
