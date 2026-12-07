//! Actual protocol calls exercise the same declared tools clients receive.
use physis_mcp::{tools, Server};
use serde_json::{json, Value};

fn call(server: &mut Server, name: &str, arguments: Value) -> Value {
    let response = server
        .handle(&json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":name,"arguments":arguments}}))
        .unwrap();
    response["result"].clone()
}

#[test]
fn language_catalogue_and_protocol_close_the_evidence_loop() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    let operations = [
        "inspect",
        "parse",
        "normalize",
        "compare",
        "infer",
        "explain",
        "linearize",
        "ingest",
        "withdraw",
    ];
    for operation in operations {
        let tool = tools::tools()
            .into_iter()
            .find(|t| t.name == format!("physis.language.{operation}"))
            .unwrap();
        assert_eq!(tool.area, "language");
        assert_eq!(
            tool.access.as_str(),
            if matches!(operation, "ingest" | "withdraw") {
                "mutating"
            } else {
                "readonly"
            }
        );
        assert!(tools::tools_with_mode("area:language")
            .iter()
            .any(|t| t.name == tool.name));
    }
    let source = "Socrates is human. All humans are mortal.";
    for operation in ["inspect", "parse", "normalize", "infer"] {
        let outcome = call(
            &mut server,
            &format!("physis.language.{operation}"),
            json!({"source":source,"language":"en"}),
        );
        assert_eq!(outcome["isError"], false, "{outcome}");
        assert!(!dir.path().join(".physis-next/observations.jsonl").exists());
    }
    let compared = call(
        &mut server,
        "physis.language.compare",
        json!({"source_a":source,"language_a":"en",
        "source_b":"Socrate è un uomo. Tutti gli uomini sono mortali.","language_b":"it"}),
    );
    assert_eq!(compared["structuredContent"]["status"], "normalized_equal");
    let linearized = call(
        &mut server,
        "physis.language.linearize",
        json!({"source":source,"language":"en","target_language":"it"}),
    );
    assert_eq!(linearized["isError"], false);
    assert_eq!(
        linearized["structuredContent"]["lines"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let ingested = call(
        &mut server,
        "physis.language.ingest",
        json!({"source":source,"language":"en"}),
    );
    assert_eq!(ingested["isError"], false, "{ingested}");
    let id = ingested["structuredContent"]["record"]["analysis"]["id"]
        .as_str()
        .unwrap();
    let explained = call(&mut server, "physis.language.explain", json!({"id":id}));
    assert_eq!(
        explained["structuredContent"]["inference"]["grounded"],
        false
    );
    assert_eq!(
        explained["structuredContent"]["inference"]["proofs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let withdrawn = call(&mut server, "physis.language.withdraw", json!({"id":id}));
    assert_eq!(withdrawn["isError"], false);
    let absent = call(&mut server, "physis.language.explain", json!({"id":id}));
    assert_eq!(absent["isError"], true);
}

#[test]
fn language_tool_arguments_and_partial_semantics_fail_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::load(dir.path()).unwrap();
    for args in [
        json!({"source":"Human(s)","language":"formal","steps":0}),
        json!({"source":"Human(s)","language":"formal","steps":257}),
        json!({"source":"Human(s)","language":"formal","steps":1.5}),
        json!({"source":"Human(s)","language":"formal","steps":"2"}),
        json!({"source":"Human(s)","language":"xx"}),
        json!({"source":"Human(s)","language":"formal","execute":true}),
        json!({"source":"Some humans are mortal.","language":"en"}),
    ] {
        let result = call(&mut server, "physis.language.infer", args);
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["structuredContent"]["code"], "invalid_argument");
    }
    assert!(!dir.path().join(".physis-next/observations.jsonl").exists());
}
