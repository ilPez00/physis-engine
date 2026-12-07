use physis_reasoning::semantic::{Assertion, AssertionStatus, TmsError, TruthMaintenance};

fn observed(t: &mut TruthMaintenance, key: &str) {
    t.assert_observed(Assertion::observed(key, "A", "CALLS", "B"));
}

#[test]
fn unknown_and_stale_are_not_support() {
    for status in [AssertionStatus::Unknown, AssertionStatus::Stale] {
        let mut t = TruthMaintenance::new();
        observed(&mut t, "p");
        t.assertions.get_mut("p").unwrap().status = status;
        assert!(!t.is_supported("p"));
        assert!(t.derive("r", "c", vec!["p".into()], None).is_err());
    }
}

#[test]
fn indirect_cycles_rejected_but_alternative_support_allowed() {
    let mut t = TruthMaintenance::new();
    observed(&mut t, "a");
    observed(&mut t, "alternative");
    t.derive("r1", "b", vec!["a".into()], None).unwrap();
    assert!(t.derive("cycle", "a", vec!["b".into()], None).is_err());
    t.derive("alternative", "b", vec!["alternative".into()], None)
        .unwrap();
}

#[test]
fn diamond_retraction_converges_and_reassertion_restores() {
    let mut t = TruthMaintenance::new();
    observed(&mut t, "root");
    for branch in ["a", "z"] {
        t.derive(branch, branch, vec!["root".into()], None).unwrap();
        t.derive(branch, "m", vec![branch.into()], None).unwrap();
    }
    t.retract("root");
    assert!(!t.is_supported("m"));
    observed(&mut t, "root");
    assert!(t.is_supported("m"));
}

#[test]
fn explanation_resolves_premise_evidence() {
    let mut t = TruthMaintenance::new();
    let mut a = Assertion::observed("p", "A", "CALLS", "B");
    a.evidence = vec![42];
    t.assert_observed(a);
    t.derive("r", "c", vec!["p".into()], Some("revision-1".into()))
        .unwrap();
    assert_eq!(t.explain("c").unwrap().evidence, vec![42]);
}

#[test]
fn closure_terminates_on_cycles_and_returns_finite_witnesses() {
    let edges = vec![("a".into(), "b".into()), ("b".into(), "a".into())];
    let paths = TruthMaintenance::transitive_closure(&edges);
    assert_eq!(paths.len(), 2);
    assert!(paths.iter().all(|(a, b, path)| a != b && path.len() == 1));
}

#[test]
fn serialized_justifications_survive_reload_and_retract_incrementally() {
    let mut t = TruthMaintenance::new();
    for key in ["ab", "bc", "ad", "dc"] {
        observed(&mut t, key);
    }
    t.derive(
        "path1",
        "ac",
        vec!["ab".into(), "bc".into()],
        Some("r1".into()),
    )
    .unwrap();
    t.derive(
        "path2",
        "ac",
        vec!["ad".into(), "dc".into()],
        Some("r1".into()),
    )
    .unwrap();
    let serialized = serde_json::to_vec(&t).unwrap();
    let mut restored: TruthMaintenance = serde_json::from_slice(&serialized).unwrap();
    restored.retract("bc");
    assert!(restored.is_supported("ac"));
    assert_eq!(
        restored.explain("ac").unwrap().invalid_justifications.len(),
        1
    );
    restored.retract("dc");
    assert!(!restored.is_supported("ac"));
    observed(&mut restored, "bc");
    assert!(restored.is_supported("ac"));
    assert!(restored
        .history
        .iter()
        .any(|event| event.assertion == "ac" && event.status == AssertionStatus::Retracted));
}

#[test]
fn independent_support_chain_is_local_replayable_and_not_refutation() {
    let mut t = TruthMaintenance::new();
    for (key, evidence) in [("a", 11), ("b", 22), ("z", 99)] {
        let mut assertion = Assertion::observed(key, key, "CALLS", "target");
        assertion.evidence = vec![evidence];
        assertion.revision = Some("fixture-r1".into());
        t.assert_observed(assertion);
    }
    for premise in ["a", "b"] {
        t.derive(
            premise,
            "c",
            vec![premise.into()],
            Some("fixture-r1".into()),
        )
        .unwrap();
    }
    t.derive("chain", "d", vec!["c".into()], Some("fixture-r1".into()))
        .unwrap();
    assert!(
        matches!(
            t.derive("circular", "a", vec!["d".into()], None),
            Err(TmsError::Cycle(_))
        ),
        "circular support must be rejected as a cycle"
    );

    let original = serde_json::to_vec(&t).unwrap();
    let explanation = serde_json::to_value(t.explain_bounded("c", 16).unwrap()).unwrap();
    t.retract("z");
    assert!(t.is_supported("c") && t.is_supported("d"));
    assert_eq!(
        serde_json::to_value(t.explain_bounded("c", 16).unwrap()).unwrap(),
        explanation
    );

    t.retract("a");
    assert!(t.is_supported("c") && t.is_supported("d"));
    assert_eq!(t.explain_bounded("d", 16).unwrap().evidence, vec![22]);
    t.retract("b");
    assert!(
        !t.is_supported("c") && !t.is_supported("d"),
        "last support lost: c and d must both become unsupported"
    );
    for key in ["c", "d"] {
        assert_eq!(t.assertions[key].status, AssertionStatus::Retracted);
        assert!(t
            .history
            .iter()
            .any(|event| event.assertion == key && event.status == AssertionStatus::Retracted));
    }

    let old: TruthMaintenance = serde_json::from_slice(&original).unwrap();
    assert!(old.is_supported("c") && old.is_supported("d"));
    assert_eq!(old.explain_bounded("d", 16).unwrap().evidence, vec![11, 22]);
    assert_eq!(old.assertions["b"].revision.as_deref(), Some("fixture-r1"));
    assert_eq!(serde_json::to_vec(&old).unwrap(), original);

    t.assert_observed(old.assertions["b"].clone());
    assert!(t.is_supported("c") && t.is_supported("d"));
    assert_eq!(t.explain_bounded("d", 16).unwrap().evidence, vec![22]);
}
