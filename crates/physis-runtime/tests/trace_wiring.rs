//! The trace layer is only worth anything if it is actually written and can be
//! pointed back at the run it describes. These tests assert the wiring, not the
//! data model (that lives in `physis-cognition`'s own tests).

use std::collections::BTreeMap;

use physis_kernel::Observation;
use physis_runtime::cognition::{OptionCandidate, State};
use physis_runtime::Runtime;
use physis_store::StorePaths;

fn tree_with_trace_log(on: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".physis")).unwrap();
    std::fs::write(
        dir.path().join(".physis").join("config.json"),
        format!("{{\"sys1_trace_log\": {on}}}"),
    )
    .unwrap();
    dir
}

fn observations(root: &std::path::Path) -> Vec<Observation> {
    let paths = StorePaths::for_tree(root);
    physis_store::load_observations(&paths.observations()).0
}

fn state(description: &str) -> State {
    State {
        description: description.into(),
        refs: Vec::new(),
        metrics: BTreeMap::new(),
    }
}

#[test]
fn decide_writes_the_trace_only_when_the_flag_is_on() {
    let off = tree_with_trace_log(false);
    let rt = Runtime::load(off.path()).unwrap();
    assert!(!rt.config.sys1_trace_log);
    rt.decide(state("service(k3s)=running"), vec![]);
    assert!(
        !observations(off.path())
            .iter()
            .any(|o| o.subject.starts_with("trace:")),
        "the flag is off, so nothing about the decision belongs in the log"
    );

    let on = tree_with_trace_log(true);
    let rt = Runtime::load(on.path()).unwrap();
    assert!(rt.config.sys1_trace_log);
    rt.decide(state("service(k3s)=running"), vec![]);
    assert!(
        observations(on.path())
            .iter()
            .any(|o| o.subject.starts_with("trace:")),
        "the flag is on, so the decision is traced"
    );
}

#[test]
fn the_trace_cites_the_decision_seq_the_store_assigned() {
    let dir = tree_with_trace_log(true);
    let rt = Runtime::load(dir.path()).unwrap();
    rt.decide(
        state("service(k3s)=running"),
        vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart the service".into(),
            tags: vec![],
        }],
    );

    let obs = observations(dir.path());
    let decision = obs
        .iter()
        .find(|o| o.subject.starts_with("decision:"))
        .expect("a decision observation");
    let trace_obs = obs
        .iter()
        .find(|o| o.subject.starts_with("trace:"))
        .expect("a trace observation");
    let trace: physis_cognition::TraceRecord = serde_json::from_str(&trace_obs.body).unwrap();

    assert_eq!(
        trace.decision_seq,
        Some(decision.seq),
        "the trace must cite the seq the store assigned, not the one it predicted"
    );
    assert_eq!(trace_obs.subject, format!("trace:{}", trace.id));
}

#[test]
fn the_decision_span_nests_under_the_trace_and_records_what_it_chose() {
    let dir = tree_with_trace_log(true);
    let rt = Runtime::load(dir.path()).unwrap();
    let decided = rt.decide(state("service(k3s)=running"), vec![]);

    let trace: physis_cognition::TraceRecord = observations(dir.path())
        .iter()
        .filter(|o| o.subject.starts_with("trace:"))
        .find_map(|o| serde_json::from_str(&o.body).ok())
        .expect("a trace observation");

    assert_eq!(trace.spans.len(), 1, "one cascade span");
    let span = &trace.spans[0];
    assert_eq!(span.trace_id, trace.id);
    assert_eq!(
        span.parent_span_id, None,
        "the first span hangs off the trace"
    );
    assert_eq!(span.kind, physis_cognition::SpanKind::Decide);
    assert!(
        span.output.contains(&decided.decision.backend),
        "the span says which backend decided: {}",
        span.output
    );
    assert!(
        span.error.is_none(),
        "a successful decision carries no error"
    );
}
