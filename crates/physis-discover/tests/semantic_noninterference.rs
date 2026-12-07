use physis_discover::semantic::{analyze_noninterference, NoninterferenceRequest, Verdict};

const A: &str = include_str!("fixtures/noninterference/A-baseline.rs");
const B: &str = include_str!("fixtures/noninterference/B-equivalent.rs");
const C: &str = include_str!("fixtures/noninterference/C-mutated.rs");

fn analyze(source: &str) -> physis_discover::semantic::Analysis {
    analyze_noninterference(NoninterferenceRequest {
        source_id: "fixture/src/lib.rs",
        source,
        target: "symbol:publish",
        secret_param: "secret",
        public_param: "public",
    })
}

#[test]
fn proves_equivalent_variants_and_witnesses_the_secret_leak() {
    let a = analyze(A);
    let b = analyze(B);
    let c = analyze(C);

    assert_eq!(a.verdict, Verdict::Proved);
    assert_eq!(b.verdict, Verdict::Proved);
    assert_eq!(a.data_dependencies, ["public"]);
    assert_eq!(b.data_dependencies, ["public"]);
    assert!(a.call_edges.iter().any(|edge| edge.callee == "normalize"));
    assert!(b.call_edges.iter().any(|edge| edge.callee == "normalize"));

    assert_eq!(c.verdict, Verdict::Violated);
    assert_eq!(c.data_dependencies, ["public", "secret"]);
    assert_eq!(
        c.counterexample,
        Some(physis_discover::semantic::Counterexample {
            public: 0,
            secret_a: 0,
            secret_b: 1,
            output_a: 7,
            output_b: 6,
        })
    );
    assert!(c.evidence.as_ref().is_some_and(|span| span.start_line > 0));
}

#[test]
fn unsupported_control_flow_and_external_calls_abstain() {
    let control_flow = analyze(
        "pub fn publish(secret: u32, public: u32) -> u32 {\n            if secret == 0 { public } else { public }\n        }",
    );
    assert_eq!(control_flow.verdict, Verdict::Unknown);
    assert!(control_flow
        .reason
        .as_deref()
        .unwrap()
        .contains("control flow"));

    let external_call =
        analyze("pub fn publish(secret: u32, public: u32) -> u32 { opaque(public) }");
    assert_eq!(external_call.verdict, Verdict::Unknown);
    assert!(external_call
        .reason
        .as_deref()
        .unwrap()
        .contains("unresolved call"));
}

#[test]
fn a_static_dependency_without_a_concrete_witness_is_unknown() {
    let cancellation = analyze(
        "pub fn publish(secret: u32, public: u32) -> u32 {\n            public ^ (secret ^ secret)\n        }",
    );
    assert_eq!(cancellation.verdict, Verdict::Unknown);
    assert!(cancellation
        .reason
        .as_deref()
        .unwrap()
        .contains("bounded concrete search found no witness"));
    assert!(cancellation.counterexample.is_none());
}

#[test]
fn identity_tracks_the_relevant_call_slice_not_unrelated_source() {
    let original = analyze(A);
    assert_eq!(original.analysis_id, analyze(A).analysis_id);

    let with_unrelated = format!("{A}\npub fn unrelated() -> u32 {{ 9 }}\n");
    let unrelated = analyze(&with_unrelated);
    assert_ne!(original.source_hash, unrelated.source_hash);
    assert_eq!(original.analysis_id, unrelated.analysis_id);

    let changed_callee = A.replace("wrapping_add(7)", "wrapping_add(8)");
    assert_ne!(original.analysis_id, analyze(&changed_callee).analysis_id);
}
