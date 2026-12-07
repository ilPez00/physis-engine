use physis_runtime::document_evidence::*;

fn fragment(source: &str, value: Value, polarity: bool) -> Fragment {
    Fragment {
        citation: Citation {
            entity_id: format!("file:{source}"),
            source_revision: "sha256:abc".into(),
            start_byte: 0,
            end_byte: 10,
            start_line: 1,
            end_line: 1,
        },
        world_revision: "world:1".into(),
        claims: vec![Claim {
            subject: "entity:cpu".into(),
            predicate: "frequency".into(),
            context: "baseline".into(),
            value,
            polarity,
        }],
    }
}

fn number(n: &str, unit: &str) -> Value {
    Value::Number {
        decimal: n.into(),
        unit: unit.into(),
    }
}

#[test]
fn exact_decimal_comparison_and_provenance() {
    let a = fragment("a", number("9007199254740993.000", "Hz"), true);
    let mut b = fragment("b", number("9007199254740993", "Hz"), true);
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    b.claims[0].value = number("9007199254740992.999", "Hz");
    let out = compare(&a, &b, 10).unwrap();
    assert_eq!(out.candidates.len(), 1);
    assert_eq!(out.candidates[0].reason, Reason::UnequalNumbers);
    assert_eq!(out.candidates[0].left, a.citation);
    assert_eq!(out.candidates[0].right, b.citation);
    assert_eq!(
        (out.candidates[0].left_claim, out.candidates[0].right_claim),
        (0, 0)
    );
    assert!(!out.truncated);
    let reverse = compare(&b, &a, 10).unwrap();
    assert_eq!(reverse.candidates[0].left, b.citation);
    assert_eq!(reverse.candidates[0].right, a.citation);
    let zero = fragment("a", number("-0.000", "Hz"), true);
    let zero2 = fragment("b", number("+000.0", "Hz"), true);
    assert!(compare(&zero, &zero2, 10).unwrap().candidates.is_empty());
}

#[test]
fn opposite_polarity_requires_identical_proposition() {
    let a = fragment("a", Value::Text("enabled".into()), true);
    let mut b = fragment("b", Value::Text("enabled".into()), false);
    assert_eq!(
        compare(&a, &b, 10).unwrap().candidates[0].reason,
        Reason::OppositePolarity
    );
    b.claims[0].value = Value::Text("disabled".into());
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    let n = fragment("a", number("1.0", "Hz"), true);
    let m = fragment("b", number("1", "Hz"), false);
    assert_eq!(
        compare(&n, &m, 10).unwrap().candidates[0].reason,
        Reason::OppositePolarity
    );
    let m = fragment("b", number("2", "Hz"), false);
    assert!(compare(&n, &m, 10).unwrap().candidates.is_empty());
}

#[test]
fn unrelated_or_unknown_context_abstains() {
    let a = fragment("a", number("1", "Hz"), true);
    let mut b = fragment("b", number("2", "ms"), true);
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    b.claims[0].value = number("2", "Hz");
    b.claims[0].subject = "entity:other".into();
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    b.claims[0].subject = a.claims[0].subject.clone();
    b.claims[0].context = "other".into();
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    b.claims[0].context = "baseline".into();
    b.world_revision = "world:2".into();
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
    b.world_revision = a.world_revision.clone();
    b.citation.entity_id = a.citation.entity_id.clone();
    b.citation.source_revision = "sha256:def".into();
    assert!(compare(&a, &b, 10).unwrap().candidates.is_empty());
}

#[test]
fn invalid_input_is_rejected_and_results_report_truncation() {
    let a = fragment("a", number("1", "Hz"), true);
    let mut b = fragment("b", number("2", "Hz"), true);
    b.claims.push(b.claims[0].clone());
    let out = compare(&a, &b, 1).unwrap();
    assert_eq!(out.candidates.len(), 1);
    assert!(out.truncated);
    b.citation.end_byte = 0;
    assert!(compare(&a, &b, 1).is_err());
    b.citation.end_byte = 10;
    b.claims[0].value = number("1e3", "Hz");
    assert!(compare(&a, &b, 1).is_err());
    b.claims[0].value = number("2", "");
    assert!(compare(&a, &b, 1).is_err());
    b.claims[0].value = number("2", "Hz");
    b.claims[0].context = "".into();
    assert!(compare(&a, &b, 1).is_err());
    b.claims[0].context = "x".repeat(1025);
    assert!(compare(&a, &b, 1).is_err());
    assert!(compare(&a, &a, 0).is_err());
    b.claims[0].context = "baseline".into();
    b.citation.entity_id = "file:".into();
    assert!(compare(&a, &b, 1).is_err());
    b.citation.entity_id = "file:b".into();
    b.claims[0].value = number("2", "unknown");
    assert!(compare(&a, &b, 1).is_err());
    b.claims[0].value = number("2", "Hz");
    b.claims = vec![b.claims[0].clone(); 65];
    assert!(compare(&a, &b, 1).is_err());
}
