use crate::protocol::Server;
use serde_json::{json, Value};

fn call(server: &mut Server, name: &str, args: Value) -> Value {
    let response = server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap();
    assert_eq!(response["result"]["isError"], false, "{response}");
    response["result"]["structuredContent"].clone()
}

#[test]
fn prometheus_inspector_is_the_runtime_report_not_a_second_history() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "fn before() {}\n").unwrap();
    let (rt, _) = physis_runtime::Runtime::observe(dir.path(), &Default::default()).unwrap();
    let receipt = rt.write_object("file:a.rs", "fn after() {}\n").unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    let expected =
        serde_json::to_value(server.rt.inspect_object("file:a.rs", 30).unwrap()).unwrap();
    let actual = call(
        &mut server,
        "physis.object.inspect",
        json!({"id":"file:a.rs"}),
    );
    // Both reports are built at call time, and the synthesized event for a
    // write observation carries `now()`. Compare everything except that
    // timestamp: the report's content, not the clock, is the contract.
    fn strip_times(v: &mut Value) {
        match v {
            Value::Object(map) => {
                map.remove("at");
                for (_, child) in map.iter_mut() {
                    strip_times(child);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(strip_times),
            _ => {}
        }
    }
    let (mut actual, mut expected) = (actual, expected);
    strip_times(&mut actual);
    strip_times(&mut expected);
    assert_eq!(actual, expected);
    assert!(actual["actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"].as_str() == receipt.action_id.as_deref()));
    // No fabricated justifications: the report lists exactly the causes its
    // events actually carry, no more.
    let cited = actual["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["recorded_justification"].is_string())
        .count();
    assert_eq!(
        actual["recorded_justifications"].as_array().unwrap().len(),
        cited
    );
}

#[test]
fn prometheus_real_failed_process_receipt_produces_traceable_read_only_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let request = physis_exec::ExecRequest {
        intent: "Prometheus failure fixture".into(),
        caps: vec!["process.local".into()],
        command: vec!["false".into()],
        ..Default::default()
    };
    let mut plan = physis_exec::plan(&request).unwrap();
    plan.will_execute = true;
    let outcome =
        physis_exec::run_plan(&plan, std::time::Duration::from_secs(2), dir.path()).unwrap();
    assert_eq!(outcome.outcome.exit_code, Some(1));
    let receipt = physis_exec::world::record_action_receipt(dir.path(), &plan, &outcome);
    assert_eq!(receipt.verdict, physis_kernel::Verdict::Fail);
    let mut server = Server::load(dir.path()).unwrap();
    let observation = server
        .rt
        .snap
        .observations
        .iter()
        .find(|o| o.subject == format!("receipt:{}", receipt.id()))
        .unwrap();
    let source = format!("observation:{}", observation.seq);
    let report = call(&mut server, "physis.semantic.attention", json!({}));
    assert_eq!(report["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["proposals"][0]["triggering_evidence"],
        json!([source])
    );
    assert_eq!(report["proposals"][0]["approved"], false);
    assert_eq!(report["execution_supported"], false);
    let zero = call(
        &mut server,
        "physis.semantic.attention",
        json!({"max_duration_ms":0}),
    );
    assert!(zero["proposals"].as_array().unwrap().is_empty());
}

#[test]
fn prometheus_unknown_predicate_is_refused_not_silently_calls() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    let response = server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"physis.semantic.compress","arguments":{"predicate":"invented"}}})).unwrap();
    assert_eq!(response["result"]["isError"], true);
}

#[test]
fn prometheus_correction_is_durable_reported_assertion_and_rollback_is_a_new_event() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(dir.path(), &Default::default()).unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    let request = json!({"request": {"target":"file:a.rs", "action":"Uncertain", "corrected_category":null,
        "reviewer":"human:operator", "user_evidence":[], "supersedes":null}});
    let created = call(&mut server, "physis.object.correct", request);
    assert_eq!(created["applied"], false);
    let seq = created["seq"].as_u64().unwrap();
    let rollback = call(
        &mut server,
        "physis.object.correct",
        json!({"request": {"target":"file:a.rs", "action":"Rollback", "corrected_category":null,
        "reviewer":"human:operator", "user_evidence":[], "supersedes":seq}}),
    );
    assert!(rollback["seq"].as_u64().unwrap() > seq);
    let mut reopened = Server::load(dir.path()).unwrap();
    let history = call(
        &mut reopened,
        "physis.object.corrections",
        json!({"id":"file:a.rs"}),
    );
    assert_eq!(history["corrections"].as_array().unwrap().len(), 2);
    assert_eq!(history["corrections"][1]["request"]["supersedes"], seq);
    assert_eq!(history["corrections"][1]["applied"], false);
}

#[test]
fn prometheus_ontology_promotion_is_visible_to_the_runtime_and_mcp_and_can_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".physis")).unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    let before = server.rt.ontology();
    let draft = physis_ontology::Ontology::new("fixture-world")
        .entity("type:gizmo", "Gizmo", ["id"], "entity")
        .finalize();
    let promoted = call(
        &mut server,
        "physis.ontology.publish",
        json!({"draft": draft, "expected_hash":before.hash}),
    );
    let id = promoted["action_id"].as_str().unwrap();
    assert_eq!(server.rt.ontology().name, "fixture-world");
    let entity = call(
        &mut server,
        "physis.ontology.entity",
        json!({"id":"type:gizmo"}),
    );
    assert_eq!(entity["entity"]["name"], "Gizmo");
    let rollback = call(
        &mut server,
        "physis.ontology.rollback",
        json!({"action_id":id}),
    );
    assert_eq!(rollback["undo_of"], id);
    assert_eq!(server.rt.ontology().name, before.name);
}

fn fragment(entity: &str, value: &str, polarity: bool) -> Value {
    json!({
        "citation": {"entity_id": entity, "source_revision": "r1", "start_byte": 0, "end_byte": 5, "start_line": 1, "end_line": 1},
        "world_revision": "w1",
        "claims": [{"subject": "drug:x", "predicate": "dose", "context": "adult",
                    "value": {"kind": "number", "value": {"decimal": value, "unit": "mg"}},
                    "polarity": polarity}]
    })
}

#[test]
fn prometheus_corpus_comparator_compares_only_entities_the_world_observed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "dose 5 mg\n").unwrap();
    let (_, _) = physis_runtime::Runtime::observe(dir.path(), &Default::default()).unwrap();
    let mut server = Server::load(dir.path()).unwrap();

    let numeric = call(
        &mut server,
        "physis.corpus.contradictions",
        json!({"left": fragment("file:a.md", "5", true), "right": fragment("file:a.md", "10", true)}),
    );
    assert_eq!(numeric["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(numeric["candidates"][0]["reason"], "unequal_numbers");
    assert_eq!(numeric["truncated"], false);
    assert_eq!(numeric["citation_verification"], "entity_exists_only");
    assert_eq!(numeric["claims_verified"], false);

    let polarity = call(
        &mut server,
        "physis.corpus.contradictions",
        json!({"left": fragment("file:a.md", "5", true), "right": fragment("file:a.md", "5", false)}),
    );
    assert_eq!(polarity["candidates"][0]["reason"], "opposite_polarity");

    let response = server
        .handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"physis.corpus.contradictions",
            "arguments":{"left": fragment("file:never-observed.md", "5", true),
                         "right": fragment("file:a.md", "10", true)}}}),
        )
        .unwrap();
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(response["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("not in this world"));
}
