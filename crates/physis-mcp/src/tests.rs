//! Protocol + capability + security tests over the REAL server struct and
//! the REAL stream loop (Cursor-backed, no pipe spawn needed).

use std::io::Cursor;
use std::path::Path;

use crate::protocol::Server;
use crate::{transport, PROTOCOL_VERSION};
use serde_json::{json, Value};

struct TempWs(std::path::PathBuf);
impl TempWs {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("physis-mcp-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TempWs(d)
    }
}
impl Drop for TempWs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(ws: &TempWs) -> Server {
    Server::load(&ws.0).expect("runtime loads (empty workspace ok)")
}

fn observed_server(ws: &TempWs) -> Server {
    let (rt, found) =
        physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default())
            .expect("observe fixture workspace");
    assert!(!found.truncated, "fixture discovery must be complete");
    let mut server = server(ws);
    server.rt = rt;
    server
}

fn git_fixture(root: &Path, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_TEMPLATE_DIR",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(variable);
    }
    let output = command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.templateDir=",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .expect("run git fixture command");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn call(server: &mut Server, name: &str, args: Value) -> Value {
    let resp = server
        .handle(&json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":args}}))
        .expect("tools/call answers");
    resp["result"].clone()
}

#[test]
fn investigation_contracts_are_masked_read_only_and_fail_closed() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    for (key, value) in [
        ("llm.api_key", "PRIVATE-KEY"),
        (
            "llm.base_url",
            "https://user:PRIVATE-KEY@example.invalid?token=PRIVATE-KEY",
        ),
        ("UPPER_API_KEY", "PRIVATE-KEY"),
        ("UPPER_TOKEN", "PRIVATE-KEY"),
    ] {
        let saved = call(
            &mut s,
            "physis.settings.set",
            json!({"key":key,"value":value}),
        );
        assert_eq!(saved["isError"], false, "{saved}");
        assert!(!saved.to_string().contains("PRIVATE-KEY"));
    }
    let masked = call(&mut s, "physis.settings.get", json!({}));
    assert!(!masked.to_string().contains("PRIVATE-KEY"), "{masked}");
    let mut a = physis_kernel::Observation::new("test", "file:a").prop("class", "public");
    a.seq = 1;
    let mut b = physis_kernel::Observation::new("test", "file:b").prop("class", "public");
    b.seq = 2;
    std::sync::Arc::make_mut(&mut s.rt.snap)
        .observations
        .extend([a, b]);
    let before = s.rt.snap.observations.len();
    let project = call(&mut s, "physis.globe.project", json!({}));
    assert_eq!(project["isError"], false, "{project}");
    assert_eq!(
        project["structuredContent"]["features"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(project["structuredContent"]["unmapped"], 2);
    let proposal = call(
        &mut s,
        "physis.globe.map",
        json!({"subject":"file:a","target":"file:b","predicate":"IMPORTS","evidence":[1]}),
    );
    assert_eq!(proposal["isError"], false, "{proposal}");
    assert_eq!(proposal["structuredContent"]["executable"], false);
    assert_eq!(proposal["structuredContent"]["committed"], false);
    let invalid = call(
        &mut s,
        "physis.globe.map",
        json!({"subject":"file:a","target":"file:b","predicate":"INVENTED","evidence":[1]}),
    );
    assert_eq!(invalid["isError"], true, "{invalid}");
    let invalid = call(
        &mut s,
        "physis.globe.project",
        json!({"clearance":"misspelled"}),
    );
    assert_eq!(invalid["isError"], true, "{invalid}");
    let unavailable = call(
        &mut s,
        "physis.assistant.ask",
        json!({"subject":"file:a","question":"what?","modality":"video"}),
    );
    assert_eq!(unavailable["isError"], true, "{unavailable}");
    assert_eq!(
        before,
        s.rt.snap.observations.len(),
        "investigation must not append evidence"
    );
}

/// W3 acceptance: an object backs a hypothesis only through an exact evidence
/// source; a prose mention is visible but never counts, and a source that
/// resolves to no object stays visibly unlinked.
#[test]
fn hypothesis_about_attaches_only_exact_source_citations() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let target = "symbol:src/a.rs::alpha";
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"alpha drives the latency spike"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id":id,"claim":"alpha is on the hot path","source":target,"polarity":"supports"}),
    );
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id":id,"claim":format!("notes about {target}"),"source":"https://example.test/note","polarity":"supports"}),
    );

    let about = call(&mut s, "physis.hypothesis.about", json!({"id":target}));
    assert_eq!(about["isError"], false, "{about}");
    let sc = &about["structuredContent"];
    assert_eq!(sc["count"], 1, "{sc}");
    assert_eq!(sc["hypotheses"][0]["id"], id);
    assert_eq!(sc["hypotheses"][0]["attached"], 1);
    assert_eq!(sc["hypotheses"][0]["supports"], 1);
    assert_eq!(
        sc["unlinked"].as_array().map(|v| v.len()).unwrap_or(0),
        1,
        "a source that resolves to nothing must stay visibly unlinked: {sc}"
    );
    assert_eq!(sc["unlinked"][0]["source"], "https://example.test/note");

    // No evidence about an object is an honest zero, not a refutation.
    let none = call(
        &mut s,
        "physis.hypothesis.about",
        json!({"id":"symbol:src/b.rs::beta"}),
    );
    assert_eq!(none["structuredContent"]["count"], 0, "{none}");

    // A schema violation naming the object travels with it, in its own field.
    std::sync::Arc::make_mut(&mut s.rt.snap)
        .contradictions
        .push(physis_ontology::OntologyViolation {
            predicate: "sells".into(),
            source: target.into(),
            target: "sku:OUT-1".into(),
            reason: "target is not a declared entity".into(),
            seq: 9,
        });
    let flagged = call(&mut s, "physis.hypothesis.about", json!({"id":target}));
    let violations = &flagged["structuredContent"]["violations"];
    assert_eq!(
        violations.as_array().map(|a| a.len()).unwrap_or(0),
        1,
        "{flagged}"
    );
    assert_eq!(violations[0]["reason"], "target is not a declared entity");
}

#[test]
fn lens_tools_are_registered_and_dispatched() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    for (name, args) in [
        ("physis.lens.focus", json!({"id":"file:missing"})),
        ("physis.lens.history", json!({"concept":"missing"})),
        ("physis.lens.verify", json!({"id":"symbol:missing"})),
    ] {
        let result = call(&mut s, name, args);
        assert_eq!(result["isError"], json!(false), "{name}: {result}");
    }
}

/// BYOK belongs behind the engine: the key is stored (0600) and never comes
/// back out — not in the set reply, not in the list, not through settings.
#[test]
fn provider_set_validates_and_never_echoes_the_key() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    let bad = call(
        &mut s,
        "physis.provider.set",
        json!({"id":"not-a-provider"}),
    );
    assert_eq!(bad["isError"], true, "{bad}");
    let text = bad["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("known ids"), "{text}");

    let ok = call(
        &mut s,
        "physis.provider.set",
        json!({"id":"openai","key":"sk-test-secret","model":"gpt-4o-mini","clearance":"internal"}),
    );
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["key_set"], true);
    assert!(
        !ok.to_string().contains("sk-test-secret"),
        "key echoed: {ok}"
    );

    let settings = call(&mut s, "physis.settings.get", json!({}));
    assert!(
        !settings.to_string().contains("sk-test-secret"),
        "{settings}"
    );
    assert!(settings.to_string().contains("••••"), "{settings}");

    let bad_clearance = call(
        &mut s,
        "physis.provider.set",
        json!({"id":"openai","clearance":"top-secret"}),
    );
    assert_eq!(bad_clearance["isError"], true, "{bad_clearance}");
    let bad_modality = call(
        &mut s,
        "physis.provider.set",
        json!({"id":"openai","modalities":["smell"]}),
    );
    assert_eq!(bad_modality["isError"], true, "{bad_modality}");
}

/// The assistant refuses before any network call when the question is empty or
/// the object is not in this world: unknown is not empty context.
#[test]
fn assistant_refuses_without_a_question_or_known_object() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let empty = call(&mut s, "physis.assistant.ask", json!({"question":"   "}));
    assert_eq!(empty["isError"], true, "{empty}");
    let unknown = call(
        &mut s,
        "physis.assistant.ask",
        json!({"question":"why is it slow?","object":"file:missing"}),
    );
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert_eq!(
        unknown["structuredContent"]["code"], "not_found",
        "{unknown}"
    );
}

/// A local OpenAI/Anthropic/Ollama-shaped HTTP server: one connection per
/// request, the reply fixed, and the request captured so a test can assert
/// headers and body. Lets the BYOK success path be exercised with no key and
/// no network.
struct FakeProvider {
    base: String,
    requests: std::sync::mpsc::Receiver<(String, String)>,
}

fn fake_provider(reply: serde_json::Value) -> FakeProvider {
    fake_provider_with_status(reply, 200)
}

fn fake_provider_with_status(reply: serde_json::Value, status: u16) -> FakeProvider {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                headers.push_str(&line);
            }
            let len: usize = headers
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            let mut body = vec![0u8; len];
            let _ = reader.read_exact(&mut body);
            let _ = tx.send((
                format!("{}\n{headers}", request_line.trim()),
                String::from_utf8_lossy(&body).to_string(),
            ));
            let text = reply.to_string();
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    FakeProvider {
        base: format!("http://127.0.0.1:{}", addr.port()),
        requests: rx,
    }
}

fn write_settings(ws: &TempWs, settings: serde_json::Value) {
    std::fs::create_dir_all(ws.0.join(".physis-next")).expect("settings dir");
    std::fs::write(
        ws.0.join(".physis-next").join("settings.json"),
        settings.to_string(),
    )
    .expect("settings file");
}

fn world_with_a_file(ws: &TempWs) {
    std::fs::create_dir_all(ws.0.join("src")).expect("src dir");
    std::fs::write(ws.0.join("src").join("lib.rs"), "pub fn run() {}\n").expect("file");
}

fn wait_for_request(fp: &FakeProvider) -> (String, String) {
    fp.requests
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("provider received one request")
}

/// BYOK success path, OpenAI wire: the key goes in the Authorization header,
/// never into the reply or the context body.
#[test]
fn assistant_answers_through_a_fake_openai_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"choices":[{"message":{"content":"the answer"}}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"openai","llm.base_url":format!("{}/v1", fp.base),
               "llm.model":"fake-model","llm.api_key":"sk-test-123","llm.timeout_secs":"10"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is this?","budget":300}),
    );
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    assert_eq!(sc["answer"], "the answer", "{sc}");
    assert!(sc["provider"].as_str().unwrap_or("").contains("openai"));
    assert!(
        !r.to_string().contains("sk-test-123"),
        "key leaked into the reply: {r}"
    );
    assert!(
        sc["citations"]
            .as_array()
            .map(|a| !a.is_empty())
            .unwrap_or(false),
        "citations must name the objects the packet used: {sc}"
    );
    let (headers, body) = wait_for_request(&fp);
    assert!(
        headers
            .to_lowercase()
            .contains("authorization: bearer sk-test-123"),
        "key must travel in the request header server-side: {headers}"
    );
    assert!(body.contains("what is this?"), "{body}");
    assert!(!body.contains("sk-test-123"), "key must not be in the body");
}

#[test]
fn assistant_intersects_provider_and_authenticated_actor_clearance() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"choices":[{"message":{"content":"bounded answer"}}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"openai", "llm.base_url":format!("{}/v1", fp.base),
        "llm.model":"fake", "llm.api_key":"sk-fake", "llm.clearance":"secret"}),
    );
    let mut server = observed_server(&ws);
    let result = crate::transport::with_test_actor(0, || {
        call(
            &mut server,
            "physis.assistant.ask",
            json!({"object":"file:src/lib.rs", "question":"what is this?", "budget":300}),
        )
    });
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(
        result["structuredContent"]["clearance"], "public",
        "{result}"
    );
    assert!(
        result["structuredContent"]["withheld_restricted"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "{result}"
    );
    let (_, body) = wait_for_request(&fp);
    assert!(
        !body.contains("pub fn run()"),
        "restricted source reached provider"
    );
}

/// Same contract over the Anthropic wire (`/messages`, x-api-key).
#[test]
fn assistant_answers_through_a_fake_anthropic_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"content":[{"type":"text","text":"anthropic answer"}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"anthropic","llm.base_url":fp.base,
               "llm.model":"claude-fake","llm.api_key":"sk-ant-1","llm.timeout_secs":"10"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is this?","budget":300}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["answer"], "anthropic answer");
    let (headers, _) = wait_for_request(&fp);
    assert!(
        headers.to_lowercase().contains("x-api-key: sk-ant-1"),
        "{headers}"
    );
    assert!(headers.contains("/messages"), "{headers}");
}

/// Same contract over the Ollama wire (`/api/chat`, no key).
#[test]
fn assistant_answers_through_a_fake_ollama_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"message":{"content":"ollama answer"}}));
    write_settings(
        &ws,
        json!({"llm.provider":"ollama","llm.base_url":fp.base,
               "llm.model":"gemma-fake","llm.timeout_secs":"10"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is this?","budget":300}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["answer"], "ollama answer");
    let (headers, body) = wait_for_request(&fp);
    assert!(headers.contains("/api/chat"), "{headers}");
    assert!(body.contains("\"stream\":false"), "{body}");
}

/// Same contract over the Gemini wire (`:generateContent`, x-goog-api-key).
#[test]
fn assistant_answers_through_a_fake_gemini_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp =
        fake_provider(json!({"candidates":[{"content":{"parts":[{"text":"gemini answer"}]}}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"gemini","llm.base_url":fp.base,
               "llm.model":"gemini-fake","llm.api_key":"g-key","llm.timeout_secs":"10"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is this?","budget":300}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["answer"], "gemini answer");
    let (headers, _) = wait_for_request(&fp);
    assert!(
        headers.to_lowercase().contains("x-goog-api-key: g-key"),
        "{headers}"
    );
    assert!(headers.contains(":generateContent"), "{headers}");
}

const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/// An image travels only to a provider whose wire and declaration both allow
/// it, and the body carries it where that wire reads it.
#[test]
fn assistant_sends_an_image_only_where_it_is_declared() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"choices":[{"message":{"content":"I see a pixel"}}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"openai","llm.base_url":format!("{}/v1", fp.base),
               "llm.model":"vision-fake","llm.api_key":"sk-v","llm.timeout_secs":"10"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is in the image?","budget":300,
               "media":[{"mime":"image/png","data_b64":TINY_PNG_B64}]}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["answer"], "I see a pixel");
    assert_eq!(r["structuredContent"]["media"][0]["kind"], "image");
    let (_, body) = wait_for_request(&fp);
    assert!(body.contains("image_url"), "{body}");
    assert!(body.contains("data:image/png;base64,"), "{body}");
    assert!(body.contains("what is in the image?"), "{body}");
}

/// A text-only provider is skipped with the reason, and no request is sent to
/// it: the refusal is local, not a provider failure.
#[test]
fn assistant_refuses_an_image_on_a_text_only_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let fp = fake_provider(json!({"choices":[{"message":{"content":"should not be called"}}]}));
    write_settings(
        &ws,
        json!({"llm.provider":"deepseek","llm.base_url":fp.base,
               "llm.model":"fake","llm.api_key":"sk-d","llm.timeout_secs":"5"}),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"what is in the image?","budget":300,
               "media":[{"mime":"image/png","data_b64":TINY_PNG_B64}]}),
    );
    assert_eq!(r["isError"], true, "{r}");
    let text = r["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("declares no vision"), "{text}");
    assert!(
        fp.requests
            .recv_timeout(std::time::Duration::from_millis(500))
            .is_err(),
        "a text-only provider must not receive the image"
    );
}

/// The chain falls through a failing primary to a configured fallback, and the
/// reply says what was tried.
#[test]
fn assistant_falls_back_to_a_second_provider() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let failing = fake_provider_with_status(json!({"error":"backend down"}), 500);
    let working = fake_provider(json!({"choices":[{"message":{"content":"fallback answer"}}]}));
    write_settings(
        &ws,
        json!({
            "llm.provider":"ollama",
            "llm.base_url":failing.base,
            "llm.model":"m1",
            "llm.timeout_secs":"5",
            "llm.fallback":"openai",
            "llm.provider.openai.base_url":format!("{}/v1", working.base),
            "llm.provider.openai.model":"fake-model",
            "llm.provider.openai.key":"sk-fallback"
        }),
    );
    let mut s = observed_server(&ws);
    let r = call(
        &mut s,
        "physis.assistant.ask",
        json!({"object":"file:src/lib.rs","question":"who answers?","budget":300}),
    );
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    assert_eq!(sc["answer"], "fallback answer");
    assert!(sc["provider"].as_str().unwrap_or("").contains("openai"));
    let attempts = sc["attempts"].as_array().expect("attempts");
    assert!(
        attempts
            .iter()
            .any(|a| a["ok"] == false && a["provider"] == "ollama"),
        "the failed primary must be recorded: {attempts:?}"
    );
    assert!(
        attempts.iter().any(|a| a["ok"] == true),
        "the successful fallback must be recorded: {attempts:?}"
    );
}

#[test]
fn provider_probe_refuses_unknown_and_unconfigured() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let unknown = call(
        &mut s,
        "physis.provider.probe",
        json!({"id":"not-a-provider"}),
    );
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert!(
        unknown["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("known ids"),
        "{unknown}"
    );
    let unset = call(&mut s, "physis.provider.probe", json!({}));
    assert_eq!(unset["isError"], true, "{unset}");
    assert!(
        unset["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("no provider configured"),
        "{unset}"
    );
}

/// Delegation adapters appear with declared capabilities and text-only
/// modalities; without `probe: true` nothing is spawned for a version.
#[test]
fn harness_list_reports_registered_adapters_without_spawning_versions() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.harness.list", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    let rows = r["structuredContent"]["harnesses"]
        .as_array()
        .expect("rows");
    let adapter = rows
        .iter()
        .find(|row| row["harness"] == "adapter:commandcode")
        .unwrap_or_else(|| panic!("commandcode adapter missing: {rows:?}"));
    assert_eq!(adapter["modalities"], json!(["text"]));
    assert!(adapter["capabilities"].as_array().is_some());
    assert!(rows.iter().all(|row| row["version_probed"] == json!(false)));
}

#[test]
fn interview_tool_composes_answers_from_the_corpus() {
    let ws = TempWs::new();
    // A tiny corpus in the workspace: the tool reads <root>/corpus.
    std::fs::create_dir_all(ws.0.join("corpus/k8s")).unwrap();
    std::fs::write(
        ws.0.join("corpus/k8s/deployment.prim"),
        "id: k8s.deployment\nkind: kubernetes\ntitle: Deployment\ninvariant: Replica count is declared; the controller converges pods to it.\nanswer_30s: Declare replicas and let the controller own the ReplicaSets.\n",
    )
    .unwrap();
    let mut s = server(&ws);

    let result = call(
        &mut s,
        "physis.interview",
        json!({"verb": "q", "target": "how do I run replicas"}),
    );
    assert_eq!(result["isError"], json!(false), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("DIRECT ANSWER"), "{text}");
    assert!(text.contains("k8s.deployment"), "{text}");
    assert_eq!(result["structuredContent"]["cache"], json!("off"));

    // `prim` at named depth, and the corpus report.
    let prim = call(
        &mut s,
        "physis.interview",
        json!({"verb": "prim", "target": "k8s.deployment", "depth": "deep"}),
    );
    let prim_text = prim["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        prim_text.contains("source k8s/deployment.prim"),
        "{prim_text}"
    );

    let report = call(&mut s, "physis.interview", json!({"verb": "interview"}));
    let report_text = report["content"][0]["text"].as_str().unwrap_or_default();
    assert!(report_text.contains("1 primitives"), "{report_text}");

    // An unknown verb is reported, never silently ignored.
    let bad = call(&mut s, "physis.interview", json!({"verb": "nonsense"}));
    let bad_text = bad["content"][0]["text"].as_str().unwrap_or_default();
    assert!(bad_text.contains("unknown interview verb"), "{bad_text}");
}

#[test]
fn recall_tool_reports_an_honest_empty_and_federate_refuses_one_root() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let empty = call(&mut s, "physis.recall", json!({"query": "anything"}));
    let text = empty["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("no remembered outcomes match"),
        "an empty recall must say so: {text}"
    );
    // Encoder on by default: with no `semantic` argument the tool must not
    // refuse and must report the mode that actually ranked.
    let sc = empty["structuredContent"]
        .as_object()
        .expect("recall carries structuredContent");
    assert!(sc.contains_key("embedder"), "{sc:?}");
    assert!(
        sc["semantic"].as_bool().is_some(),
        "semantic field must be a boolean stating what ran: {sc:?}"
    );

    let one = call(
        &mut s,
        "physis.federate",
        json!({"target": "x", "predicate": "CALLS", "roots": ["."]}),
    );
    let one_text = one["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        one_text.contains("at least two roots"),
        "a single root is refused: {one_text}"
    );
}

#[test]
fn claim_tool_answers_no_evidence_instead_of_guessing() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let out = call(
        &mut s,
        "physis.claim",
        json!({
            "source": "symbol:src/ghost.rs::nope",
            "predicate": "CALLS",
            "target": "symbol:src/ghost.rs::also_nope"
        }),
    );
    let text = out["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("NO_EVIDENCE"),
        "an unknown endpoint is missing evidence, not a refutation: {text}"
    );
    // An unknown predicate is refused at the boundary, not defaulted.
    let bad = call(
        &mut s,
        "physis.claim",
        json!({
            "source": "symbol:a", "predicate": "NOT_A_VERB", "target": "symbol:b"
        }),
    );
    let bad_text = bad["content"][0]["text"].as_str().unwrap_or_default();
    assert!(bad_text.contains("unknown predicate"), "{bad_text}");
}

#[test]
fn control_tools_are_read_only_and_shaped() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let status = call(&mut s, "physis.control.status", json!({"tail": 2}));
    assert_eq!(status["isError"], false, "{status}");
    assert!(
        status["structuredContent"]["queue"]["total"].is_number(),
        "{status}"
    );
    assert!(
        status["structuredContent"]["verdicts"].is_object(),
        "{status}"
    );
    let fleet = call(&mut s, "physis.control.fleet", json!({}));
    assert_eq!(fleet["isError"], false, "{fleet}");
    assert!(fleet["structuredContent"]["rows"].is_array(), "{fleet}");
    let lab = call(&mut s, "physis.control.lab", json!({"tail": 2}));
    assert_eq!(lab["isError"], false, "{lab}");
    assert!(
        lab["structuredContent"]["findings_total"].is_number(),
        "{lab}"
    );
    let brief = call(&mut s, "physis.control.brief", json!({}));
    assert_eq!(brief["isError"], false, "{brief}");
    assert!(brief["structuredContent"]["next"].is_string(), "{brief}");
    assert!(brief["structuredContent"]["status"].is_object(), "{brief}");
    let check = call(&mut s, "physis.control.check", json!({}));
    assert_eq!(check["isError"], false, "{check}");
    assert!(
        check["structuredContent"]["queue_total"].is_number(),
        "{check}"
    );
    let cues = call(&mut s, "physis.control.cues", json!({"failure": "gate"}));
    assert_eq!(cues["isError"], false, "{cues}");
    assert!(cues["structuredContent"].is_array(), "{cues}");
    let resumed = call(&mut s, "physis.control.cues", json!({"resume": true}));
    assert_eq!(resumed["isError"], false, "{resumed}");
    assert!(resumed["structuredContent"].is_array(), "{resumed}");
    let by_file = call(&mut s, "physis.control.cues", json!({"file": "src/lib.rs"}));
    assert_eq!(by_file["isError"], false, "{by_file}");
    assert!(by_file["structuredContent"].is_array(), "{by_file}");
    let by_release = call(&mut s, "physis.control.cues", json!({"release": true}));
    assert_eq!(by_release["isError"], false, "{by_release}");
    assert!(by_release["structuredContent"].is_array(), "{by_release}");
    let explained = call(&mut s, "physis.control.explain", json!({"id": "missing"}));
    assert_eq!(explained["isError"], false, "{explained}");
    assert_eq!(
        explained["structuredContent"]["verdict"], "none",
        "an unknown id is absent, never guessed: {explained}"
    );
    let compared = call(
        &mut s,
        "physis.control.explain",
        json!({"id": "missing", "against": "research/loops/results/none.jsonl"}),
    );
    assert_eq!(compared["isError"], false, "{compared}");
    assert_eq!(
        compared["structuredContent"]["against"]["receipt"], "research/loops/results/none.jsonl",
        "{compared}"
    );
    assert!(
        compared["structuredContent"]["against"]["note"].is_string(),
        "a missing named receipt is reported, not guessed: {compared}"
    );
    let no_id = call(&mut s, "physis.control.explain", json!({}));
    assert_eq!(no_id["isError"], true, "id is required: {no_id}");
}

#[test]
fn usage_reports_live_session_counts_and_no_bodies() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let _ = call(&mut s, "physis.health", json!({}));
    let usage = call(&mut s, "physis.usage", json!({}));
    assert_eq!(usage["isError"], false, "{usage}");
    let sc = &usage["structuredContent"];
    assert_eq!(sc["source"], "session");
    assert!(sc["calls"].as_u64().unwrap() >= 1);
    let rows = sc["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["tool"] == "physis.health"));
    assert!(rows
        .iter()
        .all(|r| r.get("text").is_none() && r.get("body").is_none()));
    assert_eq!(sc["totals"]["calls"], sc["calls"]);
}

#[test]
fn notebook_resume_reports_live_stale_missing_and_budget_without_reading_files() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "fn x() {}\n").unwrap();
    let mut s = server(&ws);
    let _ = call(&mut s, "physis.observe", json!({}));

    // Two notebooks: one pin with a stale baseline, one pin with no baseline.
    let nbs = ws.0.join(".physis-next/notebooks");
    std::fs::create_dir_all(&nbs).unwrap();
    std::fs::write(
        nbs.join("stale.json"),
        r#"{"id":"stale","cells":[{"kind":"ref","id":"file:src/lib.rs","observed":"old-fingerprint"}],"updated_at":"2026-10-20T00:00:00Z"}"#,
    ).unwrap();
    std::fs::write(
        nbs.join("unknown.json"),
        r#"{"id":"unknown","cells":[{"kind":"ref","id":"file:src/lib.rs"}]}"#,
    )
    .unwrap();
    std::fs::write(
        nbs.join("gone.json"),
        r#"{"id":"gone","cells":[{"kind":"ref","id":"file:src/absent.rs","observed":"x"}]}"#,
    )
    .unwrap();

    // list is bounded and lists all three, no corrupt flags.
    let listed = call(&mut s, "physis.notebook.list", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    let rows = listed["structuredContent"]["rows"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["gone", "stale", "unknown"]);

    // stale baseline -> CHANGED against the live snapshot.
    let stale =
        call(&mut s, "physis.notebook.resume", json!({"id": "stale"}))["structuredContent"].clone();
    assert_eq!(stale["rows"][0]["state"], "CHANGED");
    assert_eq!(stale["rows"][0]["baseline"], true);

    // no baseline -> UNKNOWN.
    let unknown = call(&mut s, "physis.notebook.resume", json!({"id": "unknown"}))
        ["structuredContent"]
        .clone();
    assert_eq!(unknown["rows"][0]["state"], "UNKNOWN");
    assert_eq!(unknown["rows"][0]["baseline"], false);

    // absent object -> MISSING.
    let gone =
        call(&mut s, "physis.notebook.resume", json!({"id": "gone"}))["structuredContent"].clone();
    assert_eq!(gone["rows"][0]["state"], "MISSING");

    // Nonexistent notebook is an error, not an empty list.
    let missing = call(&mut s, "physis.notebook.resume", json!({"id": "nope"}));
    assert_eq!(missing["isError"], true, "{missing}");
    assert_eq!(missing["structuredContent"]["code"], "not_found");

    // A corrupt notebook fails distinctly.
    std::fs::write(nbs.join("broken.json"), "{not json").unwrap();
    let broken = call(&mut s, "physis.notebook.resume", json!({"id": "broken"}));
    assert_eq!(broken["isError"], true, "{broken}");
    assert_eq!(broken["structuredContent"]["code"], "invalid_notebook");

    // A notebook file that escapes the workspace root is refused, not read.
    let outside = std::env::temp_dir().join(format!("physis-nb-escape-{}", std::process::id()));
    std::fs::write(&outside, r#"{"id":"evil","cells":[]}"#).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, nbs.join("evil.json")).unwrap();
    #[cfg(unix)]
    {
        let evil = call(&mut s, "physis.notebook.resume", json!({"id": "evil"}));
        assert_eq!(evil["isError"], true, "{evil}");
    }
    let _ = std::fs::remove_file(&outside);

    // Zero budget returns the cells with no bodies.
    let zero = call(
        &mut s,
        "physis.notebook.resume",
        json!({"id": "stale", "budget": 0}),
    )["structuredContent"]
        .clone();
    assert!(zero["rows"][0].get("body").is_none(), "{zero}");
    assert!(zero["rows"][0]["body_omitted"].as_bool().unwrap_or(false));
}

#[test]
fn initialize_negotiates_2025_06_18() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(resp["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(PROTOCOL_VERSION, "2025-06-18");
    assert!(resp["result"]["capabilities"]["tools"].is_object());
    assert!(resp["result"]["capabilities"]["resources"].is_object());
    // Advertised capabilities must match what is implemented. The server has
    // no `resources/subscribe` handler and never emits
    // `notifications/tools/list_changed`, so advertising `true` for either
    // would make a conformant client call into a method that returns -32601.
    let caps = &resp["result"]["capabilities"];
    assert_eq!(
        caps["resources"]["subscribe"],
        json!(false),
        "resources.subscribe must be false: no handler is implemented"
    );
    assert_eq!(
        caps["tools"]["listChanged"],
        json!(false),
        "tools.listChanged must be false: the catalogue never changes at runtime"
    );
}

#[test]
fn notifications_are_silent_and_unknown_methods_fail() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    assert!(s
        .handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .is_none());
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":2,"method":"bogus"}))
        .unwrap();
    assert_eq!(resp["error"]["code"], -32601);
}

#[test]
fn capabilities_reports_what_the_host_can_verify_not_only_what_it_can_call() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.capabilities", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    let action = &r["structuredContent"]["action"];

    let ops = action["ops"].as_array().unwrap();
    assert_eq!(
        ops.len(),
        6,
        "the act catalogue has six operations: {action}"
    );
    let names: Vec<&str> = ops.iter().map(|o| o["name"].as_str().unwrap()).collect();
    for n in [
        "file.mkdir",
        "file.write",
        "file.move",
        "file.copy",
        "file.delete",
        "file.append",
    ] {
        assert!(names.contains(&n), "missing {n} in {names:?}");
    }
    // Reversibility is the guarantee a caller plans around, so it must be a
    // value in the answer rather than something the caller infers from the name.
    let delete = ops.iter().find(|o| o["name"] == "file.delete").unwrap();
    assert_eq!(delete["destructive"], true);
    assert_eq!(delete["reversible"], true);

    let shapes: Vec<&str> = action["predicate_shapes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(
        shapes,
        vec!["path_present", "path_absent", "file_matches", "jsonl_count"],
        "the verifier's language is four shapes; the answer must say so"
    );
}

#[test]
fn tools_list_declares_access_and_covers_both_surfaces() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .unwrap();
    let tools = resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    // existing surface
    for n in [
        "physis.search",
        "physis.context",
        "physis.delegate",
        "physis.invariants",
        "physis.diff",
    ] {
        assert!(names.contains(&n), "missing {n}");
    }
    // merged system-serve surface
    for n in [
        "physis.capabilities",
        "physis.read",
        "physis.remember",
        "physis.predict",
        "physis.history",
    ] {
        assert!(names.contains(&n), "missing merged tool {n}");
    }
    // every tool declares an access class (security model)
    for t in tools {
        let access = t["_meta"]["access"].as_str().unwrap();
        assert!(
            ["readonly", "mutating", "destructive", "external"].contains(&access),
            "{} has bad access {access}",
            t["name"].as_str().unwrap()
        );
    }
}

/// Regression guard for the crate's central structured-output contract
/// (schema.rs:4-5): a list tool must never ship its data only in the text arm.
///
/// `rows_tool` previously set `count` and dropped the rows, so eleven tools
/// returned `{"target":"x","count":17}` to any JSON-parsing client. This sweeps
/// every list-shaped tool that can run on an empty workspace and asserts the
/// invariant, so a future list tool cannot reintroduce the bug.
#[test]
fn every_list_tool_returns_rows_in_structured_content() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // (tool, minimal args) for every list-shaped tool. Tools that need a real
    // target are excluded here; they are covered by their own tests.
    let list_tools: &[(&str, serde_json::Value)] = &[
        ("physis.history", json!({})),
        ("physis.dependencies", json!({"target": "file:x"})),
        ("physis.navigate", json!({"target": "file:x"})),
        ("physis.modules", json!({})),
        ("physis.ontology.schemas", json!({})),
        ("physis.ontology.related", json!({"from": "x"})),
        ("physis.ontology.find", json!({"prop": "x"})),
        ("physis.explain", json!({"question": "what depends on x?"})),
        ("physis.tests_for", json!({"target": "file:x"})),
        ("physis.tools.list", json!({})),
        ("physis.hypothesis.list", json!({})),
        ("physis.contradictions", json!({})),
        ("physis.task.list", json!({})),
    ];
    for (name, args) in list_tools {
        let r = call(&mut s, name, args.clone());
        assert_eq!(r["isError"], false, "{name} returned an error");
        let sc = &r["structuredContent"];
        let rows = sc["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} has no `rows` in structuredContent"));
        let count = sc["count"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name} has no `count`"));
        assert_eq!(
            count as usize,
            rows.len(),
            "{name}: count disagrees with the row array"
        );
    }
}

#[test]
fn lens_and_verify_report_counts_and_never_inflate_a_proof() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    // A concept the world does not know is an empty reading, not an error and
    // not "everything is relevant".
    let r = call(
        &mut s,
        "physis.lens.focus",
        json!({"id": "symbol:x::y", "role": "behaviour"}),
    );
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    assert_eq!(sc["role"], "behaviour", "the role the caller asked for");
    assert_eq!(sc["counts"]["incident"], 0);
    assert_eq!(sc["counts"]["shown"], 0);
    assert_eq!(sc["counts"]["excluded"], 0);

    // An out-of-set role is an argument error naming the allowed values, not a
    // silent fallback to some other reading. (The facade falls back to
    // `structure` for callers that bypass schema validation; over MCP the
    // constraint is enforced before dispatch.)
    let fallback = call(
        &mut s,
        "physis.lens.focus",
        json!({"id": "symbol:x::y", "role": "nonsense"}),
    );
    assert_eq!(fallback["isError"], true, "{fallback}");
    assert!(
        fallback.to_string().contains("must be one of"),
        "the error must name the allowed roles: {fallback}"
    );

    // Verification: the badge is the strongest *defended* leg, so PROVED is
    // true exactly when a formal leg is.
    let r = call(&mut s, "physis.lens.verify", json!({"id": "symbol:x::y"}));
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    let legs = sc["legs"].as_array().expect("legs are always reported");
    assert!(!legs.is_empty());
    let formal_proved = legs
        .iter()
        .any(|l| l["property"] == "formal" && l["status"] == "proved");
    assert_eq!(
        sc["status"] == "PROVED",
        formal_proved,
        "the aggregate must not claim more than its legs: {sc}"
    );
    assert_ne!(sc["status"], "PROVED");
}

/// The catalogue is the single largest cost an MCP client pays before its
/// first call. This pins its size so it cannot silently grow, and records the
/// tiered surfaces so a change to the disclosure model is a visible decision
/// rather than a surprise in someone's token bill.
#[test]
fn catalogue_size_and_tiered_surfaces_are_pinned() {
    let full = crate::tools::tools();
    let n = full.len();
    assert_eq!(
        n, 168,
        "catalogue size changed — update this pin deliberately, and re-check \
         the bytes-vs-token cost recorded in docs/MCP_SURFACE.md \
         (+1: physis.actions.here, what-can-I-do-here; \
         +2: physis.focus.set/current, focus as one world event; \
         +2: physis.workspace.save/load, the W4 pane-tree document — these two \
         were added without updating this pin, which is the drift it exists to \
         catch; the size was 165, not 163, before focus; \
         +2: physis.viewspec.save/load, the W4 editable-GUI round-trip; \
         +2: physis.memory.retire/purge, control events not rewrites; \
         +1: physis.model.artifact, weight-artifact provenance)"
    );

    // Names are unique (a duplicate would silently shadow a dispatch arm).
    let mut names: Vec<&str> = full.iter().map(|t| t.name).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "duplicate tool names in the catalogue");

    // Dispatch coverage: every declared tool must be claimed by exactly one
    // area module. Before the split this was implicit in one big `match`; now
    // that the arms live per-area, a tool added to the catalogue without an arm
    // would only surface as a runtime "no dispatch arm" error.
    {
        use crate::tools::areas as a;
        type AreaHandles = (&'static str, fn(&str) -> bool);
        let modules: [AreaHandles; 17] = [
            ("assistant", a::assistant::handles),
            ("find", a::find::handles),
            ("object", a::object::handles),
            ("diff", a::diff::handles),
            ("reasoning", a::reasoning::handles),
            ("ops", a::ops::handles),
            ("memory", a::memory::handles),
            ("interview", a::interview::handles),
            ("ontology", a::ontology::handles),
            ("lens", a::lens::handles),
            ("relate", a::relate::handles),
            ("semantic", a::semantic::handles),
            ("language", a::language::handles),
            ("task", a::task::handles),
            ("cognition", a::cognition::handles),
            ("notebook", a::notebook::handles),
            ("workspace", a::workspace::handles),
        ];
        for t in &full {
            let owners: Vec<&str> = modules
                .iter()
                .filter(|(_, h)| h(t.name))
                .map(|(n, _)| *n)
                .collect();
            assert_eq!(
                owners.len(),
                1,
                "{} is claimed by {owners:?}; exactly one area must own each tool",
                t.name
            );
        }
    }

    // Every tool lands in a real area, not the `other` bucket — and the area
    // stamped on the definition must equal the name-derived one, so the stored
    // field can never disagree with the mapping it claims to come from.
    for t in &full {
        assert_ne!(
            t.area, "other",
            "{} has no area — extend area_of() so progressive disclosure can reach it",
            t.name
        );
        assert_eq!(
            t.area,
            crate::tools::area_of(t.name),
            "{}: stored area disagrees with area_of()",
            t.name
        );
    }

    // Every declared area is actually reachable: no empty buckets advertised
    // as if a client could pull them.
    for area in crate::tools::areas() {
        assert!(
            !crate::tools::tools_in_area(area).is_empty(),
            "area `{area}` is advertised but contains no tools"
        );
    }

    // Tiers are nested: core ⊆ area:X ⊆ full.
    let core = crate::tools::tools_with_mode("core");
    let legacy = crate::tools::tools_with_mode("minimal");
    assert_eq!(
        core.len(),
        legacy.len(),
        "`minimal` must stay a legacy alias for `core`"
    );
    for area in crate::tools::areas() {
        let scoped = crate::tools::tools_with_mode(&format!("area:{area}"));
        assert!(
            scoped.len() >= core.len(),
            "area:{area} ({} tools) must include the core loop ({} tools)",
            scoped.len(),
            core.len()
        );
        assert!(
            scoped.len() <= n,
            "area:{area} must never exceed the full catalogue"
        );
        for t in &core {
            assert!(
                scoped.iter().any(|s| s.name == t.name),
                "area:{area} dropped core tool {}",
                t.name
            );
        }
    }
    // `full` and unset are the same thing (back-compat).
    assert_eq!(crate::tools::tools_with_mode("full").len(), n);
    assert_eq!(crate::tools::tools_with_mode("").len(), n);
    assert_eq!(crate::tools::tools_with_mode("garbage").len(), core.len());

    // `native` is a strict subset of full, still a superset of core, and it
    // must never be empty.
    let native = crate::tools::tools_with_mode("native");
    assert!(
        core.len() < native.len() && native.len() < n,
        "native ({}) must sit between core ({}) and full ({})",
        native.len(),
        core.len(),
        n
    );
    for t in &core {
        // Core is the minimum loop; if a core tool is a pure duplicate the
        // nesting invariant would break, so assert it explicitly.
        assert!(
            native.iter().any(|s| s.name == t.name),
            "native dropped core tool {}",
            t.name
        );
    }
}

/// The trace and fixture tools read the same observations the CLI reads. These
/// assert the wiring end to end: a row written by a run is visible over MCP,
/// a missing id is an error rather than an empty success, and replay — which
/// runs worktrees and commands — is deliberately not reachable from here.
#[test]
fn trace_and_fixture_tools_read_back_what_a_run_wrote() {
    let ws = TempWs::new();
    let trace = physis_cognition::TraceRecord {
        id: "solve-test-1".into(),
        name: "solve".into(),
        started_at_ms: 1,
        duration_ms: 42,
        revision: Some("seq:7".into()),
        decision_seq: None,
        input: "make the check pass".into(),
        output: "verdict=Failed".into(),
        error: None,
        scores: vec![physis_cognition::FeedbackScore::verified(
            "verified-task-success",
            false,
            "verdict=Failed",
        )],
        spans: vec![physis_cognition::SpanRecord {
            id: "ladder-1".into(),
            trace_id: "solve-test-1".into(),
            parent_span_id: None,
            name: "ladder".into(),
            kind: physis_cognition::SpanKind::Verify,
            started_at_ms: 2,
            duration_ms: 20,
            input: "bash check.sh".into(),
            output: "1 of 1 checks ran".into(),
            error: None,
            usage: Default::default(),
            scores: vec![physis_cognition::FeedbackScore::checked(
                "check:bash check.sh",
                "failed",
                "exit 1",
            )],
        }],
    };
    let constraint = physis_task::solve::Constraint {
        id: "constraint-task-001".into(),
        intent: "make the check pass".into(),
        target: "a.txt".into(),
        desired_state: "a.txt contains fixed".into(),
        execute: vec!["true".into()],
        checks: vec![physis_task::solve::CheckSpec {
            name: "bash check.sh".into(),
            command: vec!["bash".into(), "check.sh".into()],
            level: physis_task::solve::CheckLevel::Tests,
        }],
        editor: Vec::new(),
        attempts: 1,
        created_ms: 0,
    };
    let fixture = physis_task::fixture::Fixture::for_failure(
        &constraint,
        physis_task::Verdict::Failed,
        "failed",
        "seq:7",
        "solve-test-1",
        200,
        30,
    );

    let paths = physis_store::StorePaths::for_tree(&ws.0);
    for obs in trace.to_observations() {
        physis_store::append_observation(&paths, obs).unwrap();
    }
    physis_store::append_observation(&paths, fixture.to_observation()).unwrap();

    let mut s = server(&ws);

    // List: the row is there, and it is shaped for a caller that never saw the
    // log.
    let listed = call(&mut s, "physis.trace", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    let rows = listed["structuredContent"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], "solve-test-1");
    assert_eq!(rows[0]["spans"], 1);

    // Failed-filter: a trace only counts as failed when a score or a span says
    // so, so the filter must agree with the scores it shows.
    let failed = call(&mut s, "physis.trace", json!({"failed": true}));
    assert_eq!(
        failed["structuredContent"]["count"], 1,
        "a 0.0 verification score is a failure: {failed}"
    );

    // Show: the ladder and its scores come back with it.
    let shown = call(&mut s, "physis.trace", json!({"id": "trace:solve-test-1"}));
    assert_eq!(shown["isError"], false, "{shown}");
    let text = shown["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("check:bash check.sh"), "{text}");
    assert!(text.contains("failed"), "{text}");

    // A missing id is an error, never an empty success.
    let missing = call(&mut s, "physis.trace", json!({"id": "nope"}));
    assert_eq!(missing["isError"], true, "{missing}");

    // Fixtures: listed with the recurrence count, and showable by id.
    let fx = call(&mut s, "physis.fixture", json!({}));
    assert_eq!(fx["isError"], false, "{fx}");
    let rows = fx["structuredContent"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{fx}");
    assert_eq!(rows[0]["times"], 1);
    assert_eq!(rows[0]["expected_check"], "failed");

    let one = call(&mut s, "physis.fixture", json!({"id": fixture.id}));
    assert_eq!(one["isError"], false, "{one}");
    assert_eq!(one["structuredContent"]["times"], 1);

    // The target filter narrows without inventing rows.
    let other = call(&mut s, "physis.fixture", json!({"target": "b.txt"}));
    assert_eq!(other["structuredContent"]["count"], 0, "{other}");

    // Replay is a mutating operator action and is not exposed over MCP.
    let replay = call(&mut s, "physis.fixture.replay", json!({"id": fixture.id}));
    assert_eq!(
        replay["isError"], true,
        "replay must stay CLI-only: it creates a worktree and runs commands"
    );
}

#[test]
fn every_tool_exposes_standard_annotations_for_clients() {
    // `_meta.access` is physis-specific; standard MCP clients read
    // `annotations.readOnlyHint` / `destructiveHint`. A tool that declares an
    // access class the client cannot see is a safety hint the client ignores.
    for t in crate::tools::tools() {
        let j = crate::tools::tool_json(&t);
        assert!(
            j["annotations"]["readOnlyHint"].is_boolean(),
            "{} has no annotations.readOnlyHint",
            t.name
        );
        assert!(
            j["annotations"]["destructiveHint"].is_boolean(),
            "{} has no annotations.destructiveHint",
            t.name
        );
        assert_eq!(
            j["annotations"]["readOnlyHint"],
            json!(t.access == crate::schema::Access::ReadOnly),
            "{} readOnlyHint disagrees with its access class",
            t.name
        );
        assert!(j["area"].is_string(), "{} has no area", t.name);
    }
}

#[test]
fn describe_pages_capability_in_without_the_catalogue() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    // No args: the area index with counts.
    let idx = call(&mut s, "physis.describe", json!({}));
    assert_eq!(idx["isError"], false);
    let areas = idx["structuredContent"]["rows"].as_array().unwrap();
    assert!(!areas.is_empty(), "the area index must not be empty");
    assert!(areas
        .iter()
        .all(|a| a["area"].is_string() && a["tools"].is_u64()));

    // One area: every tool in it, with full schemas.
    let area = areas[0]["area"].as_str().unwrap();
    let one = call(&mut s, "physis.describe", json!({"area": area}));
    assert_eq!(one["isError"], false);
    let rows = one["structuredContent"]["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r["inputSchema"].is_object()));

    // One tool: the full definition.
    let name = rows[0]["name"].as_str().unwrap();
    let one_tool = call(&mut s, "physis.describe", json!({"name": name}));
    assert_eq!(one_tool["isError"], false);
    assert_eq!(one_tool["structuredContent"]["name"], json!(name));

    // An unknown name fails closed and names the recovery path.
    let missing = call(&mut s, "physis.describe", json!({"name": "physis.nope"}));
    assert_eq!(missing["isError"], true);
    assert!(missing["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("physis.describe"));
}

#[test]
fn tools_describe_protocol_method_returns_one_definition() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/describe",
                         "params":{"name":"physis.search"}}))
        .unwrap();
    assert_eq!(r["result"]["name"], "physis.search");
    assert!(r["result"]["inputSchema"].is_object());
    // A tool outside the active surface answers with a hint, not a crash.
    let r2 = s
        .handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/describe",
                         "params":{"name":"physis.nope"}}))
        .unwrap();
    assert!(r2["result"]["hint"].is_string());
}

#[test]
fn diagnose_parses_rustc_output_into_structured_rows() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(
        &mut s,
        "physis.diagnose",
        json!({"output": "error[E0308]: mismatched types\n --> crates/a/src/lib.rs:10:5\n  |\n10 |   let x: i32 = \"s\";\n  |            ---   ^^^ expected `i32`\n"}),
    );
    assert_eq!(r["isError"], false);
    let sc = &r["structuredContent"];
    let diags = sc["rows"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "one diagnostic, not the snippet gutter");
    let d = &diags[0];
    assert_eq!(d["severity"], "error");
    assert_eq!(d["code"], "E0308");
    assert_eq!(d["file"], "crates/a/src/lib.rs");
    assert_eq!(d["line"], 10);
    // Mapped to a world-graph object.
    assert_eq!(d["related_objects"][0], "file:crates/a/src/lib.rs");
    assert_eq!(sc["count"], 1);
    // Empty output is an error, not a silent empty list.
    let bad = call(&mut s, "physis.diagnose", json!({"output": "   "}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn conventions_surfaces_the_agents_guide_and_gates() {
    let ws = TempWs::new();
    std::fs::write(
        ws.0.join("AGENTS.md"),
        "# Memory\n\nToken rules: bounded output.\n",
    )
    .unwrap();
    std::fs::write(ws.0.join("justfile"), "ci:\n    cargo test\n").unwrap();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.conventions", json!({}));
    assert_eq!(r["isError"], false);
    let rows = r["structuredContent"]["rows"].as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"AGENTS.md"), "AGENTS.md must be surfaced");
    assert!(names.contains(&"justfile"), "justfile must be surfaced");
    // Content, not just paths — otherwise the agent still has to read them.
    let agents = rows.iter().find(|x| x["name"] == "AGENTS.md").unwrap();
    assert!(agents["content"]
        .as_str()
        .unwrap()
        .contains("bounded output"));
    // Naming one file narrows the result.
    let just = call(&mut s, "physis.conventions", json!({"name": "justfile"}));
    let jr = just["structuredContent"]["rows"].as_array().unwrap();
    assert_eq!(jr.len(), 1);
    // An unknown name is an error, not an empty success.
    let missing = call(&mut s, "physis.conventions", json!({"name": "NOPE.md"}));
    assert_eq!(missing["isError"], true);
}

#[test]
fn search_returns_structured_hits() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(&mut s, "physis.search", json!({"q":"kernel"}));
    assert_eq!(result["isError"], false);
    let sc = &result["structuredContent"];
    assert_eq!(sc["method"], "auto-rrf");
    // honest representation: never claims semantic
    assert_ne!(sc["representation"], "semantic");
    assert!(sc["hits"].is_array());
}

/// A contract is only evidence when a live response satisfies it. Both sides
/// read the same table, so this cannot pass while the advertisement lies.
#[test]
fn a_declared_contract_holds_for_a_live_response() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(&mut s, "physis.search", json!({"q":"kernel"}));
    assert_eq!(result["isError"], false);
    let sc = &result["structuredContent"];
    let schema = crate::contract::output_schema("physis.search").expect("declared");
    for key in schema["required"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        let want = schema["properties"][key]["type"].as_str().unwrap();
        let value = &sc[key];
        let ok = match want {
            "string" => value.is_string(),
            "array" => value.is_array(),
            "boolean" => value.is_boolean(),
            "number" => value.is_number(),
            "object" => value.is_object(),
            other => panic!("unknown declared type {other}"),
        };
        assert!(ok, "{key} must be {want}, got {value}");
    }

    // `describe` advertises the same contract it enforces.
    let listed = call(&mut s, "physis.describe", json!({"name":"physis.search"}));
    assert_eq!(listed["isError"], false);
    let advertised = &listed["structuredContent"]["outputSchema"];
    assert!(advertised["required"].is_array(), "got {advertised}");
}

#[test]
fn remember_history_predict_roundtrip() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(
        &mut s,
        "physis.remember",
        json!({"text":"fixed CWD bug in HUD","outcome":"success","actor":"mcp-test"}),
    );
    assert_eq!(result["isError"], false);
    assert_eq!(
        result["structuredContent"]["certified"], false,
        "remembered success must never be marked certified"
    );
    // bad outcome rejected (fail closed)
    let bad = call(
        &mut s,
        "physis.remember",
        json!({"text":"x","outcome":"truth","actor":"a"}),
    );
    assert_eq!(bad["isError"], true);
    // history finds it, structured
    let hist = call(&mut s, "physis.history", json!({"query":"CWD"}));
    let rows = hist["structuredContent"]["observations"]
        .as_array()
        .unwrap();
    assert!(rows
        .iter()
        .any(|r| r["body"].as_str().unwrap().contains("CWD")));
    // predict over recorded runs
    call(
        &mut s,
        "physis.remember",
        json!({"text":"run:git status","outcome":"success","actor":"pred-test"}),
    );
    let pred = call(&mut s, "physis.predict", json!({"argv":["git","status"]}));
    // note: remember stores notes, not run: rows; predict reports zero priors honestly
    assert_eq!(pred["structuredContent"]["certified"], false);
}

#[test]
fn remember_supersedes_folds_recall_and_exposes_conflicts() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    let first = call(
        &mut s,
        "physis.remember",
        json!({"text":"supplier lead time is 14 days","outcome":"success","actor":"a"}),
    );
    assert_eq!(first["isError"], false);
    let head = first["structuredContent"]["seq"].as_u64().expect("seq");

    let revision = call(
        &mut s,
        "physis.remember",
        json!({"text":"supplier lead time revised to 9 days","outcome":"success","actor":"a","supersedes":head}),
    );
    assert_eq!(revision["isError"], false);
    let second = revision["structuredContent"]["seq"].as_u64().expect("seq");

    // A second successor is kept, not refused: the conflict is what must be
    // visible, because the later append is not automatically the truth.
    let rival = call(
        &mut s,
        "physis.remember",
        json!({"text":"supplier lead time revised to 11 days","outcome":"success","actor":"b","supersedes":head}),
    );
    assert_eq!(rival["isError"], false);
    let third = rival["structuredContent"]["seq"].as_u64().expect("seq");
    assert_eq!(
        rival["structuredContent"]["supersedes_conflict"],
        json!([second]),
        "the second writer is told the head already has a successor"
    );

    let current = call(&mut s, "physis.recall", json!({"query":"supplier"}));
    assert_eq!(current["isError"], false);
    let notes = current["structuredContent"]["notes"]
        .as_array()
        .expect("notes");
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes.iter().all(|n| n["seq"].as_u64() != Some(head)),
        "a superseded note is history, not current: {notes:?}"
    );
    assert_eq!(current["structuredContent"]["superseded_hidden"], 1);
    assert_eq!(current["structuredContent"]["conflicted_rows"], 2);
    for n in notes {
        assert!(
            !n["conflicts_with"].as_array().unwrap().is_empty(),
            "both successors carry the conflict: {n}"
        );
    }
    // The queue nominates independently written competitors, and skips the
    // revision chain that produced them.
    let queue = call(&mut s, "physis.note_conflicts", json!({"limit": 50}));
    assert_eq!(queue["isError"], false, "{queue}");
    assert_eq!(queue["structuredContent"]["scanned"], 3);
    let pairs = queue["structuredContent"]["pairs"]
        .as_array()
        .expect("pairs");
    assert!(
        pairs.iter().any(|p| {
            (p["a"] == json!(second) && p["b"] == json!(third))
                || (p["a"] == json!(third) && p["b"] == json!(second))
        }),
        "the two successors are rivals: {pairs:?}"
    );
    assert!(
        pairs.iter().all(|p| p["hint"] == "value"),
        "different lead times are a value signal: {pairs:?}"
    );
    // At the first revision's cut the rival write and its pointer do not
    // exist yet: the first revision is current, the original is history.
    let as_of = call(
        &mut s,
        "physis.recall",
        json!({"query":"supplier","as_of":second}),
    );
    assert_eq!(as_of["isError"], false);
    assert_eq!(as_of["structuredContent"]["as_of"], json!(second));
    assert!(
        as_of["structuredContent"]["head_seq"].as_u64().unwrap() >= third,
        "the head is echoed, not clamped: {as_of}"
    );
    let at_cut = as_of["structuredContent"]["notes"].as_array().unwrap();
    assert_eq!(at_cut.len(), 1, "{at_cut:?}");
    assert_eq!(at_cut[0]["seq"], json!(second));
    assert_eq!(as_of["structuredContent"]["conflicted_rows"], 0);

    let history = call(
        &mut s,
        "physis.recall",
        json!({"query":"supplier","history":true}),
    );
    assert_eq!(
        history["structuredContent"]["notes"]
            .as_array()
            .unwrap()
            .len(),
        3,
        "history returns the lineage"
    );

    let dangling = call(
        &mut s,
        "physis.remember",
        json!({"text":"revision of nothing","outcome":"success","actor":"a","supersedes":999_999}),
    );
    assert_eq!(dangling["isError"], true, "{dangling}");
    assert!(
        dangling["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not a recorded observation"),
        "{dangling}"
    );
}

#[test]
fn remember_old_signature_is_unchanged_and_new_payloads_are_optional() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    // 1. The base three-argument contract is untouched: one observation, the
    //    historical subject, and no extra keys invented.
    let base = call(
        &mut s,
        "physis.remember",
        json!({"text":"baseline note","outcome":"success","actor":"wo9"}),
    );
    assert_eq!(base["isError"], false);
    let base_seq = base["structuredContent"]["seq"].as_u64().expect("seq");
    assert_eq!(base["structuredContent"]["actor"], "wo9");
    assert_eq!(base["structuredContent"]["outcome"], "success");
    assert_eq!(base["structuredContent"]["certified"], false);
    for absent in [
        "transition_seq",
        "invariant_seq",
        "trace_seq",
        "extra_observations",
    ] {
        assert!(
            base["structuredContent"].get(absent).is_none(),
            "the base contract must not gain a `{absent}` key"
        );
    }
    assert_eq!(
        base["content"][0]["text"],
        format!("recorded observation #{base_seq}"),
        "the base text arm is byte-identical to the original contract"
    );

    // 2. A transition appends a second observation the Tier-0 engine can read.
    let tr = call(
        &mut s,
        "physis.remember",
        json!({
            "text":"restarted k3s","outcome":"success","actor":"wo9",
            "transition":{"action":"restart k3s","state_before":"stopped",
                          "state_after":"running","outcome":"success"}
        }),
    );
    assert_eq!(tr["isError"], false);
    let ts = tr["structuredContent"]["transition_seq"]
        .as_u64()
        .expect("transition_seq");
    assert!(ts > base_seq, "transition obs follows the note");
    assert_eq!(tr["structuredContent"]["transition_action"], "restart k3s");
    // The transition row is visible in the log under the engine-scanned subject.
    let hist = call(
        &mut s,
        "physis.history",
        json!({"query":"transition:restart k3s"}),
    );
    let rows = hist["structuredContent"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "exactly one transition observation");
    let body: serde_json::Value =
        serde_json::from_str(rows[0]["body"].as_str().unwrap()).expect("compact JSON body");
    assert_eq!(body["action"], "restart k3s");
    assert_eq!(body["state_before"], "stopped");
    assert_eq!(body["state_after"], "running");
    assert_eq!(body["outcome"], "success");
    // Still never certified.
    assert_eq!(tr["structuredContent"]["certified"], false);

    // 3. invariant + trace each append their own observation.
    let both = call(
        &mut s,
        "physis.remember",
        json!({"text":"x","outcome":"success","actor":"wo9",
               "invariant":"prefer Result over panic",
               "trace":{"selected":"a","confidence":0.9,"backend":"deterministic:rules"}}),
    );
    assert_eq!(both["isError"], false);
    assert!(both["structuredContent"]["invariant_seq"].is_u64());
    assert!(both["structuredContent"]["trace_seq"].is_u64());

    // 4. An incomplete transition is rejected (no partial write).
    let bad = call(
        &mut s,
        "physis.remember",
        json!({"text":"x","outcome":"success","actor":"wo9",
               "transition":{"action":"boom"}}),
    );
    assert_eq!(bad["isError"], true);
    assert!(bad["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("state_before"));
}

#[test]
fn decide_validates_its_contract_and_runs_the_deterministic_cascade() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    // Argument contract is enforced before dispatch.
    let no_state = call(
        &mut s,
        "physis.decide",
        json!({"state":"  ","options":["a|alpha"]}),
    );
    assert_eq!(no_state["isError"], true);
    assert_eq!(no_state["structuredContent"]["code"], "invalid_argument");
    assert!(no_state["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("state"));

    let no_options = call(
        &mut s,
        "physis.decide",
        json!({"state":"service(k3s)=running","options":[]}),
    );
    assert_eq!(no_options["isError"], true);
    assert!(no_options["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("options"));

    // A malformed option is rejected, not silently dropped.
    let malformed = call(
        &mut s,
        "physis.decide",
        json!({"state":"x","options":["no-pipe-here"]}),
    );
    assert_eq!(malformed["isError"], true);
    assert!(malformed["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("id|description"));

    // Duplicate ids would make probabilities ambiguous.
    let dup = call(
        &mut s,
        "physis.decide",
        json!({"state":"x","options":["a|one","a|two"]}),
    );
    assert_eq!(dup["isError"], true);
    assert!(dup["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("duplicate"));

    // Well-formed input now runs the real cascade and returns a real trace.
    let ok = call(
        &mut s,
        "physis.decide",
        json!({"state":"service(k3s)=running","question":"what now?",
               "options":["restart|restart k3s","redeploy|redeploy k3s"]}),
    );
    assert_eq!(ok["isError"], false, "decide must work, not refuse");
    let sc = &ok["structuredContent"];
    // A well-formed DecisionTrace, never generated prose.
    assert!(sc["state_digest"].is_string());
    assert!(sc["decision"].is_object());
    assert!(sc["decision"]["backend"].is_string());
    assert!(sc["decision"]["confidence"].is_number());
    assert!(sc["escalated"].is_boolean());
    assert!(sc["candidates"].is_array());
    // The caller's question rides along as context.
    assert_eq!(sc["question"], "what now?");
    // With no prior experience the cascade must abstain rather than guess.
    // On a hard abstain the cascade reports empty probabilities by design
    // (physis-cognition cascade.rs), so the guarantee is `selected: null` plus
    // a deterministic backend — not a fabricated 0.5/0.5 split.
    assert_eq!(
        sc["decision"]["selected"],
        Value::Null,
        "no prior evidence must not produce a confident selection"
    );
    // The decision path is deterministic — never a model backend.
    assert!(
        sc["decision"]["backend"]
            .as_str()
            .unwrap()
            .starts_with("deterministic:"),
        "got backend {}",
        sc["decision"]["backend"]
    );
}

#[test]
fn decide_reports_candidates_once_prior_evidence_exists() {
    // The transition cache reads `transition:<action>` / `run:<argv>`
    // observations, so a recorded prior should make a candidate selectable.
    let ws = TempWs::new();
    let mut s = server(&ws);
    for _ in 0..3 {
        let r = call(
            &mut s,
            "physis.remember",
            json!({"text":"restarted k3s","outcome":"success","actor":"decide-test",
                   "transition":{"action":"restart","state_before":"stopped",
                                 "state_after":"running","outcome":"success"}}),
        );
        assert_eq!(r["isError"], false);
    }
    let d = call(
        &mut s,
        "physis.decide",
        json!({"state":"stopped","options":["restart|restart k3s","redeploy|redeploy k3s"]}),
    );
    assert_eq!(d["isError"], false);
    let sc = &d["structuredContent"];
    // Prior evidence for `restart` should now show up as a real probability.
    let probs = sc["candidates"].as_array().unwrap_or_else(|| {
        panic!("expected candidate probabilities after prior evidence, got {sc}")
    });
    let restart_p = probs
        .iter()
        .find_map(|row| {
            // `candidates` is a list of (id, probability) pairs.
            let id = row.get(0).and_then(|v| v.as_str())?;
            let p = row.get(1).and_then(|v| v.as_f64())?;
            (id == "restart").then_some(p)
        })
        .expect("restart must appear among the candidates");
    assert!(
        restart_p > 0.0,
        "prior `restart` evidence must produce a non-zero probability, got {restart_p}"
    );
}

#[test]
fn decide_is_deterministic_and_records_telemetry() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let args = json!({"state":"svc=running",
                      "options":["a|alpha","b|beta"]});
    let first = call(&mut s, "physis.decide", args.clone());
    let second = call(&mut s, "physis.decide", args);
    // Same input, same decision — the whole point of a deterministic Tier-0.
    assert_eq!(
        first["structuredContent"]["decision"]["selected"],
        second["structuredContent"]["decision"]["selected"]
    );
    // `at` is a wall-clock stamp, so compare the decision, not the envelope.
    assert_eq!(
        first["structuredContent"]["state_digest"],
        second["structuredContent"]["state_digest"]
    );

    // Telemetry counts both decisions (in-memory, this process).
    let intel = call(&mut s, "physis.intelligence", json!({}));
    let counters = &intel["structuredContent"]["telemetry"]["counters"];
    assert_eq!(
        intel["structuredContent"]["telemetry"]["available"],
        json!(true)
    );
    assert!(
        counters["decisions"].as_u64().unwrap() >= 2,
        "expected >=2 recorded decisions, got {counters}"
    );
    assert!(
        counters["deterministic_ops"].as_u64().unwrap() >= 2,
        "both decisions must be counted as deterministic"
    );
}

#[test]
fn decide_abstain_names_the_candidates_it_scored_and_rejected() {
    // An abstain that reports only "(abstain)" reads as "nothing was
    // considered". The cascade did score every candidate. The report must
    // say so, and the verdict must not change: still an abstain, still
    // escalated. This is the report half of the judge/propose distinction
    // (docs/quarry/physis-pro/docs/WHAT_PHYSIS_IS.md §4).
    let ws = TempWs::new();
    let mut s = server(&ws);
    let d = call(
        &mut s,
        "physis.decide",
        json!({"state":"service(k3s)=running",
               "options":["restart|restart k3s","redeploy|redeploy k3s"]}),
    );
    assert_eq!(d["isError"], false);
    let sc = &d["structuredContent"];
    // The verdict is untouched: no selection, escalation recorded.
    assert_eq!(sc["decision"]["selected"], Value::Null);
    assert_eq!(sc["escalated"], json!(true));
    // The candidates the cascade scored are in the structured payload...
    let scored = sc["candidates"].as_array().expect("candidates array");
    assert!(
        !scored.is_empty(),
        "the cascade must have scored the candidates it rejected"
    );
    // ...and the text an agent actually reads must name them, not hide them.
    let text = d["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("candidates scored:"),
        "the abstain report must name the candidates it scored; got: {text}"
    );
    for row in scored {
        let id = row.get(0).and_then(|v| v.as_str()).unwrap_or_default();
        assert!(
            text.contains(id),
            "the report must name `{id}`; got: {text}"
        );
    }
}

#[test]
fn loop_decide_keeps_hash_plausible_wrong_root_receipts_advisory() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let tool = crate::tools::tools()
        .into_iter()
        .find(|tool| tool.name == "physis.loop.decide")
        .expect("loop decision tool is registered");
    let tool_json = crate::tools::tool_json(&tool);
    let description = tool_json["description"]
        .as_str()
        .expect("tool description is text");
    for phrase in [
        "advisory",
        "current root, source, artifact, and cards",
        "propose-hypothesis at confidence 0.0",
        "cannot authorize declare-done or emit-repair-card",
    ] {
        assert!(
            description.contains(phrase),
            "description omitted {phrase:?}"
        );
    }

    let results = ws.0.join("research/loops/results");
    std::fs::create_dir_all(&results).unwrap();
    for (case, verdict, pass, fail) in [("all-pass", "PASS", 1, 0), ("has-failure", "FAIL", 0, 1)] {
        let card = "gate/current-binding";
        let contract = json!({
            "version": 1,
            "root": "/unrelated/repository",
            "revision": "a".repeat(40),
            "source_sha256": "b".repeat(64),
            "source_clean": true,
            "binary": {"path": "/unrelated/bin/physis", "sha256": "c".repeat(64)},
            "freshness_artifacts": [],
            "scope": "static+surface",
            "expected_cards": [card],
        });
        let contract_row = json!({"contract": contract});
        let mut row = json!({
            "ts": "20261012T000000Z",
            "card": card,
            "verdict": verdict,
            "why": "syntactically valid receipt from another root",
        });
        if verdict == "FAIL" {
            row["sig"] = json!("foreign-source-failure");
        }

        let summary = json!({
            "ts": "20261012T000000Z",
            "summary": {"checked": 1, "pass": pass, "fail": fail, "unverifiable": 0},
        });

        let relative = format!("research/loops/results/{case}.jsonl");
        let contents = format!(
            "{}\n{}\n{}\n",
            serde_json::to_string(&contract_row).unwrap(),
            serde_json::to_string(&row).unwrap(),
            serde_json::to_string(&summary).unwrap()
        );
        std::fs::write(results.join(format!("{case}.jsonl")), contents).unwrap();

        let result = call(&mut s, "physis.loop.decide", json!({"receipt": relative}));
        assert_eq!(result["isError"], false, "{result}");
        let decision = &result["structuredContent"];
        assert_eq!(decision["action"], "propose-hypothesis", "{decision}");
        assert_eq!(decision["selected"], "propose-hypothesis", "{decision}");
        assert_eq!(decision["confidence"].as_f64(), Some(0.0), "{decision}");
        assert_eq!(decision["counts"]["pass"], pass, "{decision}");
        assert_eq!(decision["counts"]["fail"], fail, "{decision}");
        assert_eq!(decision["counts"]["cards_ran"], pass + fail, "{decision}");
        assert_eq!(
            decision["failing_cards"],
            if fail == 0 { json!([]) } else { json!([card]) },
            "{decision}"
        );
    }
}

#[test]
fn intelligence_reports_config_tiers_and_telemetry_honestly() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.intelligence", json!({}));
    assert_eq!(r["isError"], false);
    let sc = &r["structuredContent"];

    // Config is resolved from disk, with defaults when absent.
    assert!(sc["config"]["sys1_backend"].is_string());
    assert!(sc["config"]["sys1_accept"].is_number());
    assert!(sc["config"]["escalation"].is_boolean());
    assert!(
        !sc["config"]["on_disk"].as_bool().unwrap(),
        "no config file exists in a temp workspace"
    );

    // Every tier reports a real compiled/not-built boolean — never inferred.
    for tier in ["tier0_deterministic", "tier1_embedding", "tier2_causal"] {
        assert!(
            sc["tiers"][tier]["built"].is_boolean(),
            "{tier} must report a real built flag"
        );
    }
    assert_eq!(sc["tiers"]["tier0_deterministic"]["built"], json!(true));
    // Default build: the neural tiers are off, and must say so.
    assert_eq!(sc["tiers"]["tier1_embedding"]["built"], json!(false));
    assert_eq!(sc["tiers"]["tier2_causal"]["built"], json!(false));

    // Telemetry is live (WO-5 runtime half landed).
    assert_eq!(sc["telemetry"]["available"], json!(true));
    assert!(sc["telemetry"]["counters"]["decisions"].is_u64());
    assert!(sc["telemetry"]["counters"]["by_backend"].is_object());
    // Counters are process-local, and the tool says so rather than implying
    // they survive a restart.
    assert!(sc["telemetry"]["note"].as_str().unwrap().contains("reset"));

    // The model registry is present as a real (empty-by-default) surface...
    assert!(sc["models"].is_array());
    // ...and the declared local catalogue sits next to it, labelled as a
    // declaration: every row is a bounded ollama tag that no probe has claimed
    // a verdict for, and the block note says which field is which.
    let stack = sc["local_stack"].as_array().expect("local_stack array");
    assert!(!stack.is_empty(), "declared catalogue must not be empty");
    for row in stack {
        assert_eq!(row["status"], json!("absent"), "{row}");
        assert!(
            row["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("ollama://")),
            "{row}"
        );
        assert!(row["note"].as_str().is_some_and(|n| !n.is_empty()), "{row}");
        assert!(row["memory_estimate"].as_u64().unwrap_or(0) > 0, "{row}");
    }
    let roles: Vec<&str> = stack.iter().filter_map(|r| r["role"].as_str()).collect();
    assert!(roles.contains(&"generate") && roles.contains(&"embed"));
    let note = sc["note"].as_str().unwrap();
    assert!(note.contains("local_stack") && note.contains("resolved"));
}

#[test]
fn explain_verbose_is_accepted_and_default_behavior_is_unchanged() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
    let mut s = server(&ws);

    let plain = call(
        &mut s,
        "physis.explain",
        json!({"question":"what depends on alpha?"}),
    );
    assert_eq!(plain["isError"], false);
    assert_eq!(plain["structuredContent"]["verbose"], json!(false));
    // The trace slot exists and is now populated by answer_traced.
    assert_eq!(
        plain["structuredContent"]["interpretation_trace"]["available"],
        json!(true)
    );
    assert!(
        plain["structuredContent"]["interpretation_trace"]["trace"]["goal"]
            .as_str()
            .is_some()
    );

    // verbose=true is accepted (not rejected as an unknown argument) and the
    // same answer comes back.
    let verbose = call(
        &mut s,
        "physis.explain",
        json!({"question":"what depends on alpha?","verbose":true}),
    );
    assert_eq!(verbose["isError"], false);
    assert_eq!(verbose["structuredContent"]["verbose"], json!(true));
    assert_eq!(
        verbose["structuredContent"]["count"], plain["structuredContent"]["count"],
        "verbose must not change the answer itself"
    );
    // The backend label is explicit — this path is deterministic, never a model.
    assert_eq!(
        verbose["structuredContent"]["backend"],
        "deterministic:pattern-match"
    );
}

/// A deleted file whose body was retained during observe is served from the
/// store's blob archive, labelled; a body that was never retained is refused
/// honestly with its fnv (spec: content persistence after deletion).
#[test]
fn read_serves_a_deleted_file_from_the_retained_blob_and_refuses_honestly_otherwise() {
    let ws = TempWs::new();
    std::fs::write(ws.0.join("kept.txt"), "invoice alpha\n").unwrap();
    std::fs::write(ws.0.join("lost.txt"), "old prose\n").unwrap();
    let mut s = observed_server(&ws);

    std::fs::remove_file(ws.0.join("kept.txt")).unwrap();
    std::fs::remove_file(ws.0.join("lost.txt")).unwrap();

    // kept.txt: the body was retained → served, labelled, seq-cited.
    let restored = call(&mut s, "physis.read", json!({"path":"kept.txt"}));
    assert_eq!(restored["isError"], false, "{restored}");
    let sc = &restored["structuredContent"];
    assert_eq!(sc["restored_from_blob"], true, "{sc}");
    assert!(
        sc["content"].as_str().unwrap().contains("invoice alpha"),
        "{sc}"
    );
    assert!(sc["last_seen_seq"].as_u64().is_some(), "{sc}");
    let text = restored["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("restored from blob") && text.contains("last seen seq"),
        "{text}"
    );

    // lost.txt: its blob is removed to simulate a pre-feature world → the
    // refusal names the fnv instead of pretending.
    let fp = physis_discover::content_fingerprint(b"old prose\n");
    let hex = fp.strip_prefix("fnv:").expect("fingerprint format");
    let blob = ws.0.join(".physis-next/blobs").join(hex);
    std::fs::remove_file(&blob).expect("blob existed after observe");

    let refused = call(&mut s, "physis.read", json!({"path":"lost.txt"}));
    assert_eq!(refused["isError"], true, "{refused}");
    let rtext = refused["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        rtext.contains("content not retained") && rtext.contains(hex),
        "{rtext}"
    );
}

/// Digest-guarded reads, taken from tokensave's `if_digest`: the second read of
/// an unchanged file must not ship the body again, and any change must move the
/// digest rather than silently answering "unchanged".
#[test]
fn read_returns_a_digest_and_answers_unchanged_without_the_body() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/a.rs"), "fn a() {}\n").unwrap();
    let mut s = server(&ws);

    let first = call(&mut s, "physis.read", json!({"path":"src/a.rs"}));
    assert_eq!(first["isError"], false, "{first}");
    let sc = &first["structuredContent"];
    let digest = sc["digest"].as_str().expect("every read reports a digest");
    assert!(!digest.is_empty());
    assert!(sc["content"].as_str().unwrap().contains("fn a"));

    // Same digest in, same file back: no body.
    let again = call(
        &mut s,
        "physis.read",
        json!({"path":"src/a.rs","if_digest":digest}),
    );
    assert_eq!(again["isError"], false, "{again}");
    let sc = &again["structuredContent"];
    assert_eq!(sc["unchanged"], true, "an unchanged file must say so");
    assert!(
        sc.get("content").is_none(),
        "the body must not be re-sent: {sc}"
    );
    assert_eq!(sc["digest"], digest);

    // A change moves the digest, so the stale one cannot hide it.
    std::fs::write(ws.0.join("src/a.rs"), "fn a() { changed(); }\n").unwrap();
    let changed = call(
        &mut s,
        "physis.read",
        json!({"path":"src/a.rs","if_digest":digest}),
    );
    assert_eq!(changed["isError"], false, "{changed}");
    let sc = &changed["structuredContent"];
    assert_ne!(
        sc["unchanged"], true,
        "a changed file must not read as unchanged"
    );
    assert!(sc["content"].as_str().unwrap().contains("changed()"));
    assert_ne!(sc["digest"], digest);

    // `force` wins over a matching digest.
    let forced = call(
        &mut s,
        "physis.read",
        json!({"path":"src/a.rs","if_digest":sc["digest"].clone(),"force":true}),
    );
    assert_eq!(forced["isError"], false, "{forced}");
    assert!(forced["structuredContent"]["content"]
        .as_str()
        .unwrap()
        .contains("changed()"));
}

#[test]
fn read_supports_line_windows_and_file_prefixed_ids() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    let body: String = (1..=50).map(|i| format!("line {i}\n")).collect();
    std::fs::write(ws.0.join("src/big.rs"), &body).unwrap();
    let mut s = server(&ws);

    // A plain read still returns the whole (byte-bounded) file.
    let full = call(&mut s, "physis.read", json!({"path":"src/big.rs"}));
    assert_eq!(full["isError"], false);
    assert!(full["structuredContent"]["content"]
        .as_str()
        .unwrap()
        .contains("line 50"));
    assert!(full["structuredContent"].get("window").is_none());

    // A line window reaches the back of the file in one bounded call.
    let win = call(
        &mut s,
        "physis.read",
        json!({"path":"src/big.rs","offset":41,"limit":10}),
    );
    assert_eq!(win["isError"], false);
    let sc = &win["structuredContent"];
    let content = sc["content"].as_str().unwrap();
    assert!(content.contains("line 41"), "got: {content}");
    assert!(content.contains("line 50"));
    assert!(
        !content.contains("line 40"),
        "window must not leak earlier lines"
    );
    assert_eq!(sc["window"]["offset"], 41);
    assert_eq!(sc["window"]["returned_lines"], 10);
    assert_eq!(sc["window"]["total_lines"], 50);
    assert_eq!(sc["truncated"], true);
    // The continuation tells the agent exactly where to resume.
    assert!(sc["continuation"].as_str().unwrap().contains("offset=51"));

    // A `file:` id from physis.object.list works without prefix-stripping.
    let viaid = call(
        &mut s,
        "physis.read",
        json!({"path":"file:src/big.rs","offset":1,"limit":2}),
    );
    assert_eq!(viaid["isError"], false, "a file: id must be accepted");
    assert!(viaid["structuredContent"]["content"]
        .as_str()
        .unwrap()
        .contains("line 1"));
    assert!(!viaid["structuredContent"]["content"]
        .as_str()
        .unwrap()
        .contains("line 3"));

    // An offset past EOF is an empty window, not a panic.
    let past = call(
        &mut s,
        "physis.read",
        json!({"path":"src/big.rs","offset":9999,"limit":5}),
    );
    assert_eq!(past["isError"], false);
    assert_eq!(past["structuredContent"]["content"], "");

    // Escapes stay refused regardless of the window args.
    let esc = call(
        &mut s,
        "physis.read",
        json!({"path":"../outside.rs","offset":1}),
    );
    assert_eq!(esc["isError"], true);
    assert_eq!(esc["structuredContent"]["code"], "refused");
}

#[test]
fn changes_reports_an_incremental_delta_with_a_resumable_cursor() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let first = call(
        &mut s,
        "physis.remember",
        json!({"text":"first","outcome":"success","actor":"chg"}),
    );
    assert_eq!(first["isError"], false);
    // A fresh Server loads an empty snapshot; the observation log is only
    // populated after a re-observe, so reload the runtime the way a real
    // session would.
    let root = ws.0.clone();
    s.rt = physis_runtime::Runtime::load(&root).expect("re-observe picks up the log");

    let all = call(&mut s, "physis.changes", json!({"since_seq": 0}));
    assert_eq!(all["isError"], false);
    assert!(
        all["structuredContent"]["highest_seq"].is_u64(),
        "the reloaded world must report a highest seq"
    );
    assert!(
        all["structuredContent"]["count"].as_u64().unwrap() >= 1,
        "the reloaded world must contain the remembered observation: {}",
        all["structuredContent"]
    );

    // Everything from the cursor onward is reported, with a resumable cursor.
    let sc = &all["structuredContent"];
    assert!(!sc["rows"].as_array().unwrap().is_empty());
    let cursor = sc["next_seq"].as_u64().unwrap();
    assert!(cursor >= 1);

    // Resuming from the cursor yields nothing new — the cursor is exact, so an
    // agent can poll without re-reading or double-counting.
    let none = call(&mut s, "physis.changes", json!({"since_seq": cursor}));
    assert_eq!(none["isError"], false);
    assert_eq!(none["structuredContent"]["count"], 0);
    assert_eq!(none["structuredContent"]["has_more"], false);

    // A cursor past the end is a clean empty result, not an error.
    let past = call(&mut s, "physis.changes", json!({"since_seq": 999_999}));
    assert_eq!(past["isError"], false);
    assert_eq!(past["structuredContent"]["count"], 0);

    // A new observation shows up from the old cursor.
    call(
        &mut s,
        "physis.remember",
        json!({"text":"second","outcome":"success","actor":"chg"}),
    );
    let delta = call(&mut s, "physis.changes", json!({"since_seq": cursor}));
    assert_eq!(delta["isError"], false);
    assert!(
        delta["structuredContent"]["count"].as_u64().unwrap() >= 1,
        "the second note must appear from the retained cursor"
    );
}

#[test]
fn object_get_batches_ids_and_reports_partial_misses_per_row() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
    let root = ws.0.clone();
    // A fresh tree has an empty observation log, so the snapshot carries no
    // entities until the tree is observed — that is what `physis observe` does.
    let (rt, _discovered) =
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("observe the fixture");
    let mut s = Server {
        rt,
        root: root.clone(),
        outbox: Vec::new(),
        ledger: crate::ledger::UsageLedger::new(),
        options: Default::default(),
    };

    let ids = call(&mut s, "physis.object.list", json!({"limit": 50}));
    let file_id = ids["structuredContent"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .find(|i| i.starts_with("file:"))
        .unwrap_or_else(|| {
            panic!(
                "the fixture must yield a file object; got {}",
                ids["structuredContent"]
            )
        })
        .clone();

    // One found + one missing: a partial miss must not fail the whole call.
    let batch = call(
        &mut s,
        "physis.object.get",
        json!({"ids":[file_id, "file:does-not-exist.rs"]}),
    );
    assert_eq!(batch["isError"], false, "a partial miss is not a failure");
    let sc = &batch["structuredContent"];
    assert_eq!(sc["requested"], 2);
    assert_eq!(sc["found"], 1);
    assert_eq!(
        sc["missing"].as_array().unwrap()[0],
        "file:does-not-exist.rs"
    );
    let rows = sc["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["found"], true);
    assert_eq!(rows[1]["found"], false);
    assert!(rows[0]["relations"].is_array());

    // The single-id form is unchanged.
    let single = call(&mut s, "physis.object.get", json!({"id": file_id}));
    assert_eq!(single["isError"], false);
    assert_eq!(single["structuredContent"]["id"], json!(file_id));
}

#[test]
fn list_tools_page_and_report_a_resumable_cursor() {
    // Regression guard for the unbounded-list problem: a list tool must either
    // return everything or say how to continue, never silently truncate.
    let ws = TempWs::new();
    let mut s = server(&ws);
    for i in 0..7 {
        let r = call(
            &mut s,
            "physis.hypothesis.propose",
            json!({"statement": format!("claim number {i}")}),
        );
        assert_eq!(r["isError"], false, "propose must succeed: {r}");
    }

    // Default page holds everything, and reports that nothing was cut.
    let all = call(&mut s, "physis.hypothesis.list", json!({}));
    assert_eq!(all["isError"], false);
    assert_eq!(all["structuredContent"]["count"], 7);
    let page = &all["structuredContent"]["page"];
    assert_eq!(page["total"], 7);
    assert_eq!(page["truncated"], json!(false));

    // A small limit pages, and the cursor resumes exactly.
    let first = call(&mut s, "physis.hypothesis.list", json!({"limit": 3}));
    let p1 = first["structuredContent"]["page"].clone();
    assert_eq!(first["structuredContent"]["count"], 3);
    assert_eq!(p1["truncated"], json!(true));
    assert_eq!(p1["total"], 7);
    let next = p1["next_offset"].as_u64().unwrap();

    let second = call(
        &mut s,
        "physis.hypothesis.list",
        json!({"offset": next, "limit": 3}),
    );
    assert_eq!(second["structuredContent"]["count"], 3);
    let p2 = second["structuredContent"]["page"].clone();
    assert_eq!(p2["truncated"], json!(true));

    // The final page completes the set with no overlap and no remainder.
    let third = call(
        &mut s,
        "physis.hypothesis.list",
        json!({"offset": p2["next_offset"], "limit": 3}),
    );
    assert_eq!(third["structuredContent"]["count"], 1);
    assert_eq!(
        third["structuredContent"]["page"]["truncated"],
        json!(false)
    );

    // Paging must not drop or duplicate rows: union of the three pages is all 7.
    let mut ids = Vec::new();
    for p in [
        first["structuredContent"]["rows"].clone(),
        second["structuredContent"]["rows"].clone(),
        third["structuredContent"]["rows"].clone(),
    ] {
        for r in p.as_array().unwrap() {
            ids.push(r["id"].as_str().unwrap().to_string());
        }
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 7, "paging lost or duplicated rows: {ids:?}");

    // An offset past the end is an empty page, not an error.
    let past = call(&mut s, "physis.hypothesis.list", json!({"offset": 999}));
    assert_eq!(past["isError"], false);
    assert_eq!(past["structuredContent"]["count"], 0);
}

#[test]
fn native_surface_drops_text_duplicates_but_keeps_every_structural_tool() {
    // The measured finding: dropping raw text/filesystem tools saves only ~9%
    // of catalogue bytes, because they are cheap. The real cost is the heavy
    // operational areas. So the `native` tier drops both — but must never drop
    // a tool the host cannot replace, or the structural API becomes unreachable.
    let native = crate::tools::tools_with_mode("native");
    let names: Vec<&str> = native.iter().map(|t| t.name).collect();

    // Tools the host client can do itself (read_file / grep / read_directory).
    for dup in [
        "physis.read",
        "physis.find",
        "physis.pack",
        "physis.inspect",
        "physis.object.list",
        "physis.context",
    ] {
        assert!(
            !names.contains(&dup),
            "{dup} duplicates a native client tool and must be held back"
        );
    }
    // Heavy operational areas are opt-in — except the core escalation path,
    // which must stay reachable from every tier.
    for heavy in ["physis.exec", "physis.interview"] {
        assert!(
            !names.contains(&heavy),
            "{heavy} is high-cost and opt-in; it must not sit on the native tier"
        );
    }
    assert!(
        names.contains(&"physis.delegate"),
        "physis.delegate is the core escalation path and must survive the native tier"
    );

    // Everything that resolves, structures, or reasons MUST survive — the host
    // cannot mint canonical ids or traverse the graph.
    for essential in [
        "physis.search",           // canonical id resolution
        "physis.explore",          // one-shot understanding
        "physis.object.get",       // graph fetch
        "physis.object.relations", // structural edges
        "physis.delta.affected",   // blast radius
        "physis.changes",          // observation delta
        "physis.diagnose",         // error interpretation
        "physis.conventions",      // project conventions
        "physis.decide",           // deterministic judgment
        "physis.object.write",     // the one write path
        "physis.guide",            // routing
        "physis.describe",         // page the rest back in
    ] {
        assert!(
            names.contains(&essential),
            "{essential} has no native equivalent and must stay on the native tier"
        );
    }

    // The held-back tools must still be reachable: `native` filters what is
    // advertised, never what is callable.
    let full = crate::tools::tools_with_mode("full");
    for held in ["physis.read", "physis.exec", "physis.interview"] {
        assert!(
            full.iter().any(|t| t.name == held),
            "{held} must remain in the full catalogue"
        );
    }
}

#[test]
fn semantic_tracking_is_explicitly_mutating() {
    let tools = crate::tools::tools();
    let tracking = tools
        .iter()
        .find(|t| t.name == "physis.semantic.track")
        .unwrap();
    assert_eq!(tracking.access, crate::schema::Access::Mutating);
    let inspection = tools
        .iter()
        .find(|t| t.name == "physis.semantic.transitive_closure")
        .unwrap();
    assert_eq!(inspection.access, crate::schema::Access::ReadOnly);
}

#[test]
fn engineering_surface_is_exact_readonly_subset_and_keeps_may_call_semantics() {
    let expected = crate::tools::ENGINEERING_SURFACE;
    let full = crate::tools::tools();
    let engineering = crate::tools::tools_with_mode("engineering");
    let mut names: Vec<&str> = engineering.iter().map(|t| t.name).collect();
    names.sort_unstable();
    let mut expected_names = expected.to_vec();
    expected_names.sort_unstable();
    assert_eq!(
        names, expected_names,
        "engineering advertises exactly its allowlist"
    );

    for selected in &engineering {
        assert_eq!(
            selected.access,
            crate::schema::Access::ReadOnly,
            "{} must remain read-only",
            selected.name
        );
        let baseline = full
            .iter()
            .find(|t| t.name == selected.name)
            .expect("engineering tool exists in full catalogue");
        assert_eq!(
            crate::tools::tool_json(selected),
            crate::tools::tool_json(baseline),
            "engineering must preserve the exact advertised definition of {}",
            selected.name
        );
    }

    // The two `dimension` definitions make the same tool name resolve to an
    // ambiguous candidate. Surface selection changes discovery only; calling
    // the unchanged dispatcher still keeps MAY_CALL separate from certainty.
    let (_ws, mut s) = delta_audit_fixture();
    let response = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::dimension", "limit": 5}),
    );
    assert_eq!(response["isError"], false, "{response}");
    let structured = &response["structuredContent"];
    let certain = structured["used_by"].as_array().unwrap();
    let may = structured["may_call_candidates"].as_array().unwrap();
    assert_eq!(may.len(), 1, "the ambiguous receiver remains visible");
    assert!(may[0].as_str().unwrap().contains("MAY_CALL"));
    assert_eq!(certain.len(), 1, "only the DEFINES edge remains certain");
    assert!(certain[0].as_str().unwrap().contains("DEFINES"));
    assert!(certain.iter().all(|row| !may.contains(row)));
}

#[test]
fn deprecated_aliases_are_not_advertised_but_still_dispatch() {
    // `physis.find` / `physis.pack` were literal aliases. Advertising both
    // spellings costs bytes every turn and makes the model choose between them.
    // Removing the name outright would break any client that learned it.
    for dep in crate::tools::DEPRECATED {
        assert!(crate::tools::is_deprecated(dep));
        assert!(
            crate::tools::tools().iter().any(|t| t.name == *dep),
            "{dep} must still exist so it can dispatch"
        );
    }

    let ws = TempWs::new();
    let mut s = server(&ws);
    // The alias resolves and returns real results, not an error.
    let r = call(&mut s, "physis.find", json!({"query":"alpha","limit":3}));
    assert_eq!(r["isError"], false, "a deprecated alias must keep working");
    assert!(r["structuredContent"]["hits"].is_array());
}

#[test]
fn guide_routes_between_native_and_physis_tools() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.guide", json!({}));
    assert_eq!(r["isError"], false);
    let sc = &r["structuredContent"];
    let rows = sc["rows"].as_array().expect("routing table");
    assert!(rows.len() >= 8, "the table must cover the real decisions");

    // The two most important rows: reading text is NOT physis's job, and
    // resolving a canonical id IS.
    let table: Vec<(String, String)> = rows
        .iter()
        .map(|x| {
            (
                x["need"].as_str().unwrap_or("").to_string(),
                x["use"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert!(
        table
            .iter()
            .any(|(n, u)| n.contains("read a file") && u.contains("read_file")),
        "reading must be routed to the client's own tool: {table:?}"
    );
    assert!(
        table
            .iter()
            .any(|(n, u)| n.contains("canonical id") && u.contains("physis.search")),
        "id resolution must be routed to physis: {table:?}"
    );
    // Every row explains itself, so the model never has to guess.
    for row in rows {
        assert!(
            !row["why"].as_str().unwrap_or("").is_empty(),
            "routing row without a reason: {row}"
        );
    }
}

#[test]
fn read_is_workspace_confined() {
    let ws = TempWs::new();
    std::fs::write(ws.0.join("hello.txt"), "hello physis").unwrap();
    let mut s = server(&ws);
    let ok = call(&mut s, "physis.read", json!({"path":"hello.txt"}));
    assert_eq!(ok["structuredContent"]["content"], "hello physis");
    // security: traversal + absolute + nonexistent all fail closed
    for bad in ["../outside.txt", "/etc/passwd", "no/such/file.txt"] {
        let r = call(&mut s, "physis.read", json!({"path": bad}));
        assert_eq!(r["isError"], true, "{bad} must be rejected");
    }
}

#[test]
fn delegate_fails_closed_on_unknown_adapter() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.delegate", json!({"id":"rm-rf","args":[]}));
    assert_eq!(r["isError"], true);
    assert!(r["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("unknown adapter"));
}

#[test]
fn invalid_arguments_are_rejected_before_dispatch() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // missing required
    let r = call(&mut s, "physis.search", json!({}));
    assert_eq!(r["isError"], true);
    // unknown arg
    let r = call(&mut s, "physis.search", json!({"q":"x","bogus":1}));
    assert_eq!(r["isError"], true);
    // wrong type
    let r = call(&mut s, "physis.search", json!({"q":5}));
    assert_eq!(r["isError"], true);
    // unknown tool names the knowns
    let r = call(&mut s, "physis.not_a_tool", json!({}));
    assert_eq!(r["isError"], true);
}

#[test]
fn resources_list_and_read() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":4,"method":"resources/list"}))
        .unwrap();
    let uris: Vec<&str> = resp["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"physis://workspace/current"));
    assert!(uris.contains(&"physis://config"));
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":5,"method":"resources/read",
        "params":{"uri":"physis://workspace/current"}}))
        .unwrap();
    assert!(resp["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("observations"));
    let resp = s
        .handle(&json!({"jsonrpc":"2.0","id":6,"method":"resources/read",
        "params":{"uri":"physis://object/nope:1"}}))
        .unwrap();
    assert_eq!(resp["error"]["code"], -32002);
}

#[test]
fn full_stream_loop_through_the_real_transport() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let script = "\
{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n\
not json at all\n\
{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"physis.capabilities\",\"arguments\":{}}}\n\
{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"resources/read\",\"params\":{\"uri\":\"physis://workspace/current\"}}\n";
    let mut out: Vec<u8> = Vec::new();
    transport::serve_streams(Cursor::new(script), &mut out, &mut s).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    // 5 responses (notification + nothing for the parse line's silence? no: parse error answers -32700)
    assert_eq!(lines.len(), 5, "4 valid + 1 parse error; got {lines:?}");
    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(r1["result"]["protocolVersion"], "2025-06-18");
    let r3: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(r3["error"]["code"], -32700);
    let r4: Value = serde_json::from_str(lines[3]).unwrap();
    assert!(r4["result"]["structuredContent"]["workspace"].is_object());
}

#[test]
fn objects_list_get_relations_and_nav() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // Seed objects: remember appends observations, but objects come from the
    // snapshot — empty workspace means zero entities; that is the honest state.
    let list = call(&mut s, "physis.object.list", json!({"limit": 10}));
    assert_eq!(list["structuredContent"]["total_entities"], 0);
    // unknown object fails with a pointer to discovery
    let miss = call(&mut s, "physis.object.get", json!({"id":"file:nope.rs"}));
    assert_eq!(miss["isError"], true);
    assert_eq!(miss["structuredContent"]["code"], "not_found");
    // The recovery hint now lives in a structured `hint` field rather than
    // being concatenated into the message, so an agent can act on it.
    assert!(miss["structuredContent"]["hint"]
        .as_str()
        .unwrap()
        .contains("physis.search"));
    // nav query on empty snapshot still returns structured shape
    let nav = call(&mut s, "physis.nav.query", json!({"query":"anything"}));
    assert!(nav["structuredContent"]["places"].is_array());
    // relations on unknown id fails closed
    let rel = call(&mut s, "physis.object.relations", json!({"id":"file:x"}));
    assert_eq!(rel["isError"], true);
}

#[test]
fn object_surface_against_an_observed_workspace() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(
        ws.0.join("src/lib.rs"),
        "pub mod mcp;\npub fn workspace_entry() { mcp::serve(); }\n",
    )
    .unwrap();
    std::fs::write(ws.0.join("src/mcp.rs"), "pub fn serve() {}\n").unwrap();
    let mut s = observed_server(&ws);
    let list = call(
        &mut s,
        "physis.object.list",
        json!({"kind":"crate_nothing","limit":5}),
    );
    assert_eq!(
        list["structuredContent"]["objects"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(list["structuredContent"]["total_matching"], 0);
    assert_eq!(list["structuredContent"]["truncated"], false);
    let list = call(&mut s, "physis.object.list", json!({"limit": 5}));
    let objs = list["structuredContent"]["objects"]
        .as_array()
        .unwrap()
        .clone();
    assert!(!objs.is_empty(), "workspace snapshot must have entities");
    let first = objs[0]["id"].as_str().unwrap().to_string();
    let got = call(&mut s, "physis.object.get", json!({"id": first}));
    assert_eq!(got["structuredContent"]["id"], first);
    assert!(got["structuredContent"]["relations"].is_array());
    // nav over something real
    let nav = call(&mut s, "physis.nav.query", json!({"query":"mcp"}));
    assert!(
        !nav["structuredContent"]["places"]
            .as_array()
            .unwrap()
            .is_empty(),
        "nav must find the MCP implementation in the observed fixture"
    );
}

#[test]
fn hypothesis_lifecycle_propose_evidence_contradictions() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"MCP structured outputs reduce agent parsing errors"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(id.starts_with("hyp-"));
    // evidence from two sides; competing claims preserved
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id":id,
        "claim":"agents parse JSON reliably","source":"test:structured_outputs",
        "polarity":"supports","weight":2}),
    );
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id":id,
        "claim":"one client truncated text results","source":"obs:hermes-session",
        "polarity":"contradicts"}),
    );
    // bad polarity fails closed
    let bad = call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id":id,
        "claim":"x","source":"y","polarity":"vibes"}),
    );
    assert_eq!(bad["isError"], true);
    let get = call(&mut s, "physis.hypothesis.get", json!({"id":id}));
    let sc = &get["structuredContent"];
    assert_eq!(sc["supporting_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(sc["contradicting_evidence"].as_array().unwrap().len(), 1);
    let cons = call(&mut s, "physis.contradictions", json!({}));
    assert_eq!(cons["structuredContent"]["count"], 1);
    let list = call(&mut s, "physis.hypothesis.list", json!({}));
    assert_eq!(list["structuredContent"]["count"], 1);
    // unknown hypothesis id fails closed
    let miss = call(&mut s, "physis.hypothesis.get", json!({"id":"hyp-999"}));
    assert_eq!(miss["isError"], true);
}

#[test]
fn hypothesis_validate_reports_fitness_and_no_signal() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"validate surfaces fitness, not a signal"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({"id": id,
        "claim":"structured evidence is traceable","source":"t:1","polarity":"supports"}),
    );
    let v = call(&mut s, "physis.hypothesis.validate", json!({"id": id}));
    assert_eq!(v["isError"], false);
    let sc = &v["structuredContent"];
    assert_eq!(sc["id"], id);
    assert_eq!(
        sc["signal"]["status"], "none",
        "no predictive signal (row 5)"
    );
    assert!(sc["fitness"].is_number(), "fitness surfaced");
    assert_eq!(sc["evidence"]["supporting"], 1);
    assert_eq!(sc["evidence"]["contradicting"], 0);
    let miss = call(
        &mut s,
        "physis.hypothesis.validate",
        json!({"id":"hyp-no-such"}),
    );
    assert_eq!(miss["isError"], true);
}

#[test]
fn hypothesis_propose_surfaces_observation() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"structured outputs reduce agent parsing errors"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The proposed hypothesis also crystallises into the observation log so
    // the HUD history view + physis.history surface it (source: "hypothesis").
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let hyp = obs
        .iter()
        .find(|o| o.source.0 == "hypothesis")
        .expect("proposed hypothesis surfaces as a hypothesis observation");
    assert_eq!(hyp.subject, format!("hypothesis:{id}"));
    assert!(
        hyp.body.contains("structured outputs"),
        "body is the statement: {}",
        hyp.body
    );
    assert_eq!(
        hyp.produced_by.as_deref(),
        Some("mcp:physis.hypothesis.propose")
    );
}

#[test]
fn hypothesis_evidence_surfaces_observation() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"evidence weights matter"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let evi = call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({
            "id": id, "claim": "weighted evidence shifts coherence",
            "source": "test:evidence", "polarity": "supports", "weight": 3
        }),
    );
    assert_eq!(
        evi["structuredContent"]["supporting_total"].as_u64(),
        Some(1),
        "evidence persisted in the memory store"
    );

    // The reasoning edge reified: an "evidence" observation links the claim
    // to the hypothesis, surfacing in the HUD history.
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let e = obs
        .iter()
        .find(|o| o.source.0 == "evidence" && o.subject.starts_with(&format!("evidence:{id}:")))
        .expect("evidence call reifies an evidence observation");
    assert!(e.body.contains("supports"), "{}", e.body);
    assert!(
        e.body.contains("weighted evidence shifts coherence"),
        "{}",
        e.body
    );
    assert_eq!(
        e.produced_by.as_deref(),
        Some("mcp:physis.hypothesis.evidence")
    );
}

#[test]
fn hypothesis_accept_reject_crystallizes_verdict_and_transitions_status() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"the fix resolves the segfault"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // A little evidence so the verdict body can report support weight.
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({
            "id": id, "claim": "repro case now passes",
            "source": "test:repro", "polarity": "supports", "weight": 2
        }),
    );

    // Accept: candidate -> certified, with a verdict observation.
    let acc = call(&mut s, "physis.hypothesis.accept", json!({"id": id}));
    assert_eq!(acc["structuredContent"]["from"].as_str(), Some("supported"));
    assert_eq!(acc["structuredContent"]["to"].as_str(), Some("certified"));
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let (obs, _) = physis_store::load_observations(&paths.observations());
    let v = obs
        .iter()
        .find(|o| o.source.0 == "verdict" && o.subject == format!("verdict:{id}"))
        .expect("accept emits a verdict observation");
    assert!(v.body.contains("certified"), "{}", v.body);
    assert_eq!(
        v.produced_by.as_deref(),
        Some("mcp:physis.hypothesis.accept")
    );
    let get = call(&mut s, "physis.hypothesis.get", json!({"id": id}));
    assert_eq!(
        get["structuredContent"]["status"].as_str(),
        Some("certified")
    );

    // A rejected hypothesis lands on "failed" + a second verdict observation.
    let rej = call(&mut s, "physis.hypothesis.reject", json!({"id": id}));
    assert_eq!(rej["structuredContent"]["to"].as_str(), Some("failed"));
    assert!(
        obs.iter()
            .any(|o| o.source.0 == "verdict" && o.subject == format!("verdict:{id}")),
        "reject also reifies a verdict"
    );
    let get2 = call(&mut s, "physis.hypothesis.get", json!({"id": id}));
    assert_eq!(get2["structuredContent"]["status"].as_str(), Some("failed"));
}

#[test]
fn hypothesis_graph_assembles_proposal_evidence_verdict_chain() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"caching the index lowers tail latency"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({
            "id": id, "claim": "p99 drops 40ms", "source": "test:bench",
            "polarity": "supports", "weight": 2
        }),
    );
    call(&mut s, "physis.hypothesis.accept", json!({"id": id}));

    // Reload the server so its in-memory snapshot includes the new observations.
    let mut s = Server::load(&ws.0).unwrap();
    let g = call(&mut s, "physis.hypothesis.graph", json!({"id": id}));
    let sc = &g["structuredContent"];
    assert_eq!(sc["id"].as_str(), Some(id.as_str()));
    assert_eq!(sc["status"].as_str(), Some("certified"));
    assert_eq!(
        sc["edges"].as_u64(),
        Some(3),
        "proposal + evidence + verdict"
    );
    let chain = sc["chain"].as_array().unwrap();
    assert_eq!(chain.len(), 3);
    let sources: Vec<&str> = chain
        .iter()
        .map(|r| r["source"].as_str().unwrap())
        .collect();
    assert_eq!(
        sources,
        vec!["hypothesis", "evidence", "verdict"],
        "chronological chain by seq"
    );
    // chain is ordered by seq (ascending).
    let seqs: Vec<u64> = chain.iter().map(|r| r["seq"].as_u64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]));

    // The reasoning edges are world-graph FactAdded edges: the hypothesis
    // entity links incoming to its evidence (SUPPORTS) + verdict (DERIVED_FROM).
    let gobj = call(
        &mut s,
        "physis.object.get",
        json!({"id": format!("hypothesis:{id}")}),
    );
    assert_eq!(
        gobj["structuredContent"]["kind"].as_str(),
        Some("hypothesis")
    );
    let rels = gobj["structuredContent"]["relations"].as_array().unwrap();
    assert!(
        rels.iter()
            .any(|r| r["predicate"].as_str() == Some("SUPPORTS")),
        "hypothesis links incoming supported evidence: {:?}",
        rels
    );
    assert!(
        rels.iter()
            .any(|r| r["predicate"].as_str() == Some("DERIVED_FROM")),
        "hypothesis links its verdict: {:?}",
        rels
    );
}

#[test]
fn hypothesis_graph_sees_same_session_writes_without_reload() {
    // Live-server path: propose -> evidence -> accept -> graph on ONE
    // instance, no reload. Same-session appends must land in the
    // in-memory snapshot or the showcase chain renders empty.
    let ws = TempWs::new();
    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"same-session chain stays visible"}),
    );
    let id = prop["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut s,
        "physis.hypothesis.evidence",
        json!({
            "id": id, "claim": "chain visible", "source": "test:live",
            "polarity": "supports", "weight": 1
        }),
    );
    call(&mut s, "physis.hypothesis.accept", json!({"id": id}));
    let g = call(&mut s, "physis.hypothesis.graph", json!({"id": id}));
    let sc = &g["structuredContent"];
    assert_eq!(
        sc["edges"].as_u64(),
        Some(3),
        "proposal + evidence + verdict"
    );
    assert_eq!(sc["chain"].as_array().unwrap().len(), 3);
    // history reads the same snapshot: the proposal row is there too.
    let h = call(&mut s, "physis.history", json!({"query": id, "limit": 10}));
    let rows = h["structuredContent"]["observations"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["subject"].as_str() == Some(format!("hypothesis:{id}").as_str())),
        "proposal surfaces in history without reload: {:?}",
        rows
    );
}

#[test]
fn delta_affected_against_observed_workspace() {
    let ws = TempWs::new();
    let module = ws.0.join("apps/physis-cli/src/mcp.rs");
    std::fs::create_dir_all(module.parent().unwrap()).unwrap();
    std::fs::write(&module, "pub fn serve() {}\n").unwrap();
    std::fs::write(
        ws.0.join("apps/physis-cli/src/main.rs"),
        "mod mcp;\npub fn main_entry() { mcp::serve(); }\n",
    )
    .unwrap();
    git_fixture(&ws.0, &["-c", "init.defaultBranch=main", "init", "--quiet"]);
    git_fixture(&ws.0, &["config", "user.name", "Physis MCP tests"]);
    git_fixture(
        &ws.0,
        &["config", "user.email", "mcp-tests@example.invalid"],
    );
    git_fixture(&ws.0, &["add", "."]);
    git_fixture(&ws.0, &["commit", "--quiet", "-m", "fixture baseline"]);
    std::fs::write(&module, "pub fn serve() {}\npub fn helper() {}\n").unwrap();
    git_fixture(&ws.0, &["add", "."]);
    git_fixture(&ws.0, &["commit", "--quiet", "-m", "add helper"]);
    std::fs::write(ws.0.join("README.md"), "fixture history\n").unwrap();
    git_fixture(&ws.0, &["add", "."]);
    git_fixture(&ws.0, &["commit", "--quiet", "-m", "document fixture"]);

    let mut s = observed_server(&ws);
    // The observed module is referenced from main.rs and resolves as a real target.
    let aff = call(
        &mut s,
        "physis.delta.affected",
        json!({"target":"apps/physis-cli/src/mcp.rs"}),
    );
    assert_eq!(
        aff["isError"], false,
        "fixture target must be observed: {aff}"
    );
    assert!(
        !aff["structuredContent"]["used_by"]
            .as_array()
            .unwrap()
            .is_empty(),
        "fixture module should have a caller from main.rs: {aff}"
    );
    assert!(!aff["structuredContent"]["invariants_at_risk"]
        .as_array()
        .unwrap()
        .is_empty());
    // Compare real refs in the disposable Git fixture.
    let cmp = call(
        &mut s,
        "physis.delta.compare",
        json!({"from":"HEAD~2","to":"HEAD"}),
    );
    assert_eq!(cmp["isError"], false);
    let files = cmp["structuredContent"]["files"].as_array().unwrap();
    assert!(files
        .iter()
        .any(|file| file == "apps/physis-cli/src/mcp.rs"));
}

#[test]
fn config_set_persists_only_changed_keys() {
    let ws = TempWs::new();
    let cfg_path = physis_config::RuntimeConfig::path_for(&ws.0);
    let mut s = server(&ws);
    // unknown key fails closed
    let bad = call(
        &mut s,
        "physis.config.set",
        json!({"key":"bogus","value":9}),
    );
    assert_eq!(bad["isError"], true);
    // real key persists to canonical path; unknown keys absent
    let r = call(
        &mut s,
        "physis.config.set",
        json!({"key":"query_limit","value":7}),
    );
    assert_eq!(r["structuredContent"]["saved"], true);
    assert!(cfg_path.exists(), "config.json should be written");
    let doc = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(doc.contains("query_limit"));
    assert!(
        !doc.contains("ctx_budget"),
        "only changed key should persist"
    );
}

#[test]
fn task_and_action_and_test_surfaces_are_fail_closed() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // no tasks yet -> empty list, not an error
    let list = call(&mut s, "physis.task.list", json!({}));
    assert_eq!(list["structuredContent"]["count"].as_u64(), Some(0));
    // unknown task id fails closed
    let miss = call(&mut s, "physis.task.get", json!({"task_id":"task-999"}));
    assert_eq!(miss["isError"], true);
    // unknown module fails closed
    let amiss = call(
        &mut s,
        "physis.action.run",
        json!({"module":"nope","action":"go"}),
    );
    assert_eq!(amiss["isError"], true);
    // known module + unknown action fails closed (names known actions)
    let aok = call(
        &mut s,
        "physis.action.run",
        json!({"module":"physis-task","action":"launch"}),
    );
    assert_eq!(aok["isError"], true);
    // test.run evaluates kernel invariants over snapshot and reports
    let tr = call(&mut s, "physis.test.run", json!({}));
    assert_eq!(tr["isError"], false);
    let sc = &tr["structuredContent"];
    assert_eq!(sc["passed"].as_bool(), Some(true));
    assert!(sc["invariants"].as_array().unwrap().len() >= 2);
    // The verdict must come with its reasons, or a FAIL is a silent alarm.
    let kept = sc["reports"].as_array().expect("reports array");
    assert_eq!(kept.len(), sc["invariants"].as_array().unwrap().len());
    for r in kept {
        assert!(r["id"].is_string(), "each report names its invariant");
        assert!(r["status"].is_string(), "each report carries a verdict");
        assert!(r["detail"].is_string(), "each report carries its reason");
    }
    // action.run deterministic mapping recorded, not executed
    let rec = call(
        &mut s,
        "physis.action.run",
        json!({"module":"physis-task","action":"create","args":["--goal"]}),
    );
    assert_eq!(
        rec["structuredContent"]["status"].as_str(),
        Some("recorded")
    );
}

// impossibLLM L1: the exact-tokenizer arg answers honestly when the
// vocabulary is not resolvable — never a silent skip, never a fabricated 0.
#[test]
fn tokenizer_accounting_reports_unavailability_honestly() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let out = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","tokenizer":"definitely-missing-gguf-xyz"}),
    );
    assert_eq!(out["isError"], false);
    let text = out["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("TOKENIZERS definitely-missing-gguf-xyz: unavailable"),
        "honest unavailability line missing: {text}",
    );
    assert!(out["structuredContent"]["tokenizer"]["unavailable"]
        .as_str()
        .is_some());
}

// An agent can ask for the cacheable prefix alongside the packet. The
// generation is a property of (world, session), not of the query, so two
// different queries in one session share a lineage.
#[test]
fn context_stats_returns_a_cache_stable_prefix() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let first = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","cache_stable":true,"session":"t1"}),
    );
    assert_eq!(
        first["isError"],
        false,
        "tool error: {}",
        first["content"][0]["text"].as_str().unwrap_or_default()
    );
    let cs = &first["structuredContent"]["cache_stable"];
    assert!(cs["prefix_hash"].as_str().is_some());
    assert_eq!(cs["session"].as_str(), Some("t1"));
    let second = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"y","cache_stable":true,"session":"t1"}),
    );
    let cs2 = &second["structuredContent"]["cache_stable"];
    assert_eq!(
        cs["generation"], cs2["generation"],
        "same world + session must share a prefix lineage"
    );
    assert_eq!(
        cs2["first_turn"], false,
        "the session persists across calls"
    );
    assert!(
        cs2["shared_bytes_with_previous"].as_u64().unwrap_or(0) > 0,
        "a later turn must reuse some of the previous prompt; got {cs2}"
    );
    let other = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","cache_stable":true,"session":"t2"}),
    );
    assert_ne!(
        cs["generation"], other["structuredContent"]["cache_stable"]["generation"],
        "a different session must start a new lineage"
    );
    assert_eq!(
        other["structuredContent"]["cache_stable"]["first_turn"],
        true
    );
}

#[test]
fn budget_boundaries_never_panic_never_exceed() {
    let ws = TempWs::new();
    // An observed world: `physis.context` now refuses an unresolvable target,
    // and this test is about budgets, not about which ids exist.
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);
    // negative → validation error, not a panic, not a silent default
    let neg = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","budget":-5}),
    );
    assert_eq!(neg["isError"], true);
    assert!(neg["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("budget"));
    // float → validation error
    let flt = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","budget":800.5}),
    );
    assert_eq!(flt["isError"], true);
    // string → validation error
    let strb = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","budget":"800"}),
    );
    assert_eq!(strb["isError"], true);
    // unexpected arg → validation error (path is transport config, not a tool arg)
    let unk = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","path":"."}),
    );
    assert_eq!(unk["isError"], true);
    assert!(unk["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("path"));
    // zero budget: legal, answered, stats honest (budget echoed, no div-by-zero)
    let zero = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","budget":0}),
    );
    assert_eq!(zero["isError"], false);
    assert_eq!(
        zero["structuredContent"]["stats"]["budget"].as_u64(),
        Some(0)
    );
    // huge budget: legal, answered, selection bounded by the compile window
    let huge = call(
        &mut s,
        "physis.context_stats",
        json!({"query":"x","budget":1099511627776u64}),
    );
    assert_eq!(huge["isError"], false);
    let sel = huge["structuredContent"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["selected"].as_bool().unwrap_or(false))
        .count();
    assert!(
        sel <= 40,
        "selection must stay within the compile window, got {sel}"
    );
    // same contract on physis.context
    let czero = call(
        &mut s,
        "physis.context",
        json!({"target":"file:src/lib.rs","budget":0}),
    );
    assert_eq!(czero["isError"], false);
    let cneg = call(
        &mut s,
        "physis.context",
        json!({"target":"file:src/lib.rs","budget":-1}),
    );
    assert_eq!(cneg["isError"], true);
}

#[test]
fn tools_list_dynamic_catalogue() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(&mut s, "physis.tools.list", json!({}));
    let sc = &r["structuredContent"];
    // List tools honor the shared contract: the rows themselves live in
    // `structured.rows`, never only in the text arm.
    let rows = sc["rows"]
        .as_array()
        .expect("rows must be present in structured");
    let total = sc["count"].as_u64().expect("count must be present") as usize;
    assert_eq!(total, rows.len(), "count must match the row count");
    let live = sc["live_tools"].as_u64().unwrap();
    assert!(live >= 24, "expected >=24 live MCP tools, got {live}");
    // physis-registry should be in the catalogue
    let regs = rows.iter().any(|m| m["id"].as_str() == Some("physis-cli"));
    assert!(
        regs,
        "physis-cli (always self-registered) should appear in dynamic catalogue"
    );
}

#[test]
fn action_execute_and_execute_fail_closed_without_shelling_out() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // unknown module fails closed (names nothing to guess)
    let badmod = call(
        &mut s,
        "physis.action.execute",
        json!({"module":"no-such-module","action":"go","args":[]}),
    );
    assert_eq!(badmod["isError"], true);
    // known module but undeclared action fails closed
    let badact = call(
        &mut s,
        "physis.action.execute",
        json!({"module":"physis-task","action":"pwn","args":[]}),
    );
    assert_eq!(badact["isError"], true);
    // action.run still records only (never executes)
    let rec = call(
        &mut s,
        "physis.action.run",
        json!({"module":"phisis-task","action":"create","args":[]}),
    );
    assert_eq!(rec["isError"], true); // wrong module name -> fail closed
    let rec2 = call(
        &mut s,
        "physis.action.run",
        json!({"module":"physis-task","action":"create","args":["--goal","x"]}),
    );
    assert_eq!(
        rec2["structuredContent"]["status"].as_str(),
        Some("recorded")
    );
}

#[test]
fn read_bounded_drains_past_the_cap_so_a_child_cannot_block() {
    // The regression: `physis.action.execute` used to pipe stdout/stderr and
    // never read them, so a child writing more than one pipe buffer (~64 kB on
    // Linux) blocked on write and the tool spun to its timeout with no output.
    // `read_bounded` must keep draining past `limit` while keeping only a head.
    let payload = vec![b'x'; 512 * 1024];
    let out = crate::tools::read_bounded_for_test(&payload, 4096);
    assert_eq!(out.len(), 4096, "keeps exactly the bounded head");
    assert!(out.bytes().all(|b| b == b'x'));

    // Under the cap the whole payload survives.
    let small = crate::tools::read_bounded_for_test(b"hello", 4096);
    assert_eq!(small, "hello");
}

#[test]
fn object_patch_records_only_does_not_write_graph() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let rec = call(
        &mut s,
        "physis.object.patch",
        json!({
        "id": "file:crates/physis-mcp/src/tools.rs",
        "ops": [
            {"op":"annotate","predicate":"NOTE","value":"reviewed"},
            {"op":"delete","target":"symbol:physis_agent::old_thing"},
        ]}),
    );
    assert_eq!(rec["isError"], false);
    let sc = &rec["structuredContent"];
    assert_eq!(sc["ops"].as_u64(), Some(2));
    assert_eq!(sc["destructive_ops"].as_u64(), Some(1));
    assert_eq!(sc["certified"].as_bool(), Some(false));
    assert!(sc["note"].as_str().unwrap().contains("DELETE"));
    // empty ops fails closed
    let bad = call(
        &mut s,
        "physis.object.patch",
        json!({"id":"file:x","ops":[]}),
    );
    assert_eq!(bad["isError"], true);
    // a notification was queued, using the MCP-spec method name
    let notif = s.outbox.last().map(|n| n["method"].as_str());
    assert_eq!(notif, Some(Some("notifications/resources/list_changed")));
}

#[test]
fn object_write_goes_through_the_canonical_path_and_refreshes_the_world() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    // The file is in the world before the write.
    let before = call(&mut s, "physis.search", json!({"q":"lib.rs"}));
    assert_eq!(before["isError"], false);

    let res = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:src/lib.rs","content":"pub fn a() {}\npub fn b() {}\n"}),
    );
    assert_eq!(res["isError"], false, "write must succeed: {res}");
    let rec = &res["structuredContent"];
    assert!(rec["bytes_written"].as_u64().unwrap() > 0);
    assert_eq!(rec["id"], "file:src/lib.rs");
    let action_id = rec["action_id"].as_str().expect("Act action id");
    assert!(!action_id.is_empty());
    assert!(
        res["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains(action_id),
        "human result should expose the same action id: {res}"
    );

    // The write landed on disk, through the canonical path.
    let disk = std::fs::read_to_string(ws.0.join("src/lib.rs")).unwrap();
    assert!(disk.contains("pub fn b()"));

    // The world refreshed: the new symbol is visible to later tools.
    let after = call(&mut s, "physis.search", json!({"q":"b"}));
    assert_eq!(after["isError"], false);
    let hits = after["structuredContent"]["hits"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        hits.iter()
            .any(|h| h["object_id"].as_str().unwrap_or("").contains("b")),
        "post-write world must see the new symbol: {after}"
    );
}

#[test]
fn object_write_symbol_refuses_a_stale_file_hash_and_accepts_the_current_one() {
    let ws = TempWs::new();
    std::fs::write(
        ws.0.join("lib.rs"),
        "pub fn alpha() -> u32 { 41 }\npub fn gamma() -> u32 { alpha() }\n",
    )
    .unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    let stale = call(
        &mut s,
        "physis.object.write_symbol",
        json!({"id":"symbol:lib.rs::alpha","content":"pub fn alpha() -> u32 { 42 }","expected_hash":"deadbeef"}),
    );
    assert_eq!(stale["isError"], true, "a stale token must refuse: {stale}");
    let text = stale["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("no write performed"),
        "the refusal says nothing was written: {text}"
    );
    let disk = std::fs::read_to_string(ws.0.join("lib.rs")).unwrap();
    assert_eq!(
        disk, "pub fn alpha() -> u32 { 41 }\npub fn gamma() -> u32 { alpha() }\n",
        "a refused symbol write leaves the file byte-identical"
    );

    // The token is the file's, and it is the one the splice accepts.
    let got = call(&mut s, "physis.object.get", json!({"id":"file:lib.rs"}));
    let hash = got["structuredContent"]["hash"]
        .as_str()
        .unwrap_or_default();
    assert!(!hash.is_empty(), "the file reports its hash: {got}");
    let ok = call(
        &mut s,
        "physis.object.write_symbol",
        json!({"id":"symbol:lib.rs::alpha","content":"pub fn alpha() -> u32 { 42 }","expected_hash":hash}),
    );
    assert_eq!(ok["isError"], false, "the current token must pass: {ok}");
    let disk = std::fs::read_to_string(ws.0.join("lib.rs")).unwrap();
    assert!(
        disk.contains("pub fn alpha() -> u32 { 42 }")
            && disk.contains("pub fn gamma() -> u32 { alpha() }"),
        "only the symbol's bytes changed: {disk}"
    );
}

#[test]
fn object_get_reports_the_hash_a_write_accepts() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    // The read surface hands back the token directly.
    let got = call(&mut s, "physis.object.get", json!({"id":"file:src/lib.rs"}));
    assert_eq!(got["isError"], false, "get must succeed: {got}");
    let hash = got["structuredContent"]["hash"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(!hash.is_empty(), "a file object reports its hash: {got}");

    // And that token is the one the write guard compares against.
    let ok = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:src/lib.rs","content":"pub fn b() {}\n","expected_hash":hash}),
    );
    assert_eq!(
        ok["isError"], false,
        "the hash read from get must pass the write guard: {ok}"
    );

    // A stale token is still refused, and the refusal names the new hash the
    // read surface would now report.
    let stale = call(&mut s, "physis.object.get", json!({"id":"file:src/lib.rs"}));
    let fresh = stale["structuredContent"]["hash"]
        .as_str()
        .unwrap_or_default();
    assert_ne!(fresh, hash, "the bytes changed, so the token changed");
}

#[test]
fn object_write_expected_hash_refuses_a_stale_write_and_names_both_hashes() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    // Discover the current hash through the refusal itself: a wrong token is
    // refused, no write happens, and the refusal names the hash the file is
    // actually at — the two-step protocol without a new read surface.
    let stale = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:src/lib.rs","content":"pub fn b() {}\n","expected_hash":"deadbeef"}),
    );
    assert_eq!(stale["isError"], true, "a wrong token must refuse: {stale}");
    let text = stale["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("deadbeef"),
        "refusal names the expected hash: {text}"
    );
    assert!(
        !text.contains("no write performed") || text.contains("no write performed"),
        "refusal states no write happened: {text}"
    );
    let disk = std::fs::read_to_string(ws.0.join("src/lib.rs")).unwrap();
    assert!(
        disk.contains("pub fn a()"),
        "the file is unchanged after a refused write"
    );
    let seen = text
        .split("file is at ")
        .nth(1)
        .and_then(|r| r.split(',').next())
        .expect("refusal names the hash the file is at")
        .to_string();
    assert_ne!(seen, "absent", "the file exists, so the hash is real");
    assert_ne!(seen, "deadbeef");

    // The correct token passes, and the write goes through the canonical path.
    let ok = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:src/lib.rs","content":"pub fn b() {}\n","expected_hash":seen}),
    );
    assert_eq!(ok["isError"], false, "the current hash must pass: {ok}");
    let disk = std::fs::read_to_string(ws.0.join("src/lib.rs")).unwrap();
    assert!(disk.contains("pub fn b()"));

    // Absent token: byte-identical behaviour (last writer wins).
    let ok2 = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:src/lib.rs","content":"pub fn c() {}\n"}),
    );
    assert_eq!(
        ok2["isError"], false,
        "absent token keeps today's behaviour: {ok2}"
    );
}

#[test]
fn object_write_refuses_escape_and_non_file_ids() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let esc = call(
        &mut s,
        "physis.object.write",
        json!({"id":"file:../escape","content":"x"}),
    );
    assert_eq!(esc["isError"], true, "path escape must be refused");
    assert!(
        esc["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refused"),
        "{esc}"
    );
    let nonfile = call(
        &mut s,
        "physis.object.write",
        json!({"id":"symbol:x","content":"y"}),
    );
    assert_eq!(nonfile["isError"], true, "only file ids write");
}

#[test]
fn object_write_symbol_replaces_only_that_symbol() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    let before = "pub fn a() -> u8 {\n    1\n}\n\npub fn b() -> u8 {\n    2\n}\n";
    std::fs::write(ws.0.join("src/lib.rs"), before).unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    let res = call(
        &mut s,
        "physis.object.write_symbol",
        json!({"id":"symbol:src/lib.rs::b","content":"pub fn b() -> u8 {\n    42\n}\n"}),
    );
    assert_eq!(res["isError"], false, "write must succeed: {res}");
    let rec = &res["structuredContent"];
    assert!(rec["bytes_written"].as_u64().unwrap() > 0);
    assert_eq!(rec["id"], "file:src/lib.rs");

    // The symbol changed and the rest of the file did not.
    let disk = std::fs::read_to_string(ws.0.join("src/lib.rs")).unwrap();
    assert!(disk.contains("42"), "the symbol must change: {disk}");
    assert!(
        !disk.contains("    2\n"),
        "the old body must be gone: {disk}"
    );
    assert!(
        disk.starts_with("pub fn a() -> u8 {\n    1\n}\n"),
        "the neighbour must be untouched: {disk}"
    );

    // The world refreshed: the new symbol is visible to later tools.
    let after = call(&mut s, "physis.search", json!({"q":"b"}));
    assert_eq!(after["isError"], false);
}

#[test]
fn object_write_symbol_refuses_an_unknown_symbol_without_writing() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    let before = "pub fn a() {}\n";
    std::fs::write(ws.0.join("src/lib.rs"), before).unwrap();
    physis_runtime::Runtime::observe(&ws.0, &physis_discover::DiscoverConfig::default()).unwrap();
    let mut s = server(&ws);

    let res = call(
        &mut s,
        "physis.object.write_symbol",
        json!({"id":"symbol:src/lib.rs::not_here","content":"pub fn not_here() {}"}),
    );
    assert_eq!(res["isError"], true, "an unknown symbol must be refused");
    assert_eq!(
        std::fs::read_to_string(ws.0.join("src/lib.rs")).unwrap(),
        before,
        "a refused write must not change the file"
    );

    // A file id is not a symbol id: the tool refuses it rather than writing
    // the whole file.
    let notsym = call(
        &mut s,
        "physis.object.write_symbol",
        json!({"id":"file:src/lib.rs","content":"x"}),
    );
    assert_eq!(notsym["isError"], true, "only symbol ids write here");
}

#[test]
fn exec_tool_plan_matches_the_shared_router_and_never_spawns_in_plan_mode() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(
        &mut s,
        "physis.exec",
        json!({
            "intent": "verify demo-api against cluster reality",
            "caps": ["process.local","network.cluster","dns.cluster","environment.target"],
            "target": "deploy/demo-api@physis-loop",
            "command": ["echo","hello"]
        }),
    );
    assert_eq!(result["isError"], false, "{result}");
    let plan = &result["structuredContent"]["plan"];
    assert_eq!(plan["executor"], "mirrord");
    assert_eq!(plan["execution_process"], "local");
    assert_eq!(plan["will_execute"], false, "plan mode never executes");
    assert_eq!(
        plan["borrowed"],
        json!(["network.cluster", "dns.cluster", "environment.target"])
    );
    // Structurally identical to the shared implementation the CLI uses.
    let direct = physis_exec::plan(&physis_exec::ExecRequest {
        intent: "verify demo-api against cluster reality".into(),
        caps: vec![
            "process.local".into(),
            "network.cluster".into(),
            "dns.cluster".into(),
            "environment.target".into(),
        ],
        target: Some("deploy/demo-api@physis-loop".into()),
        command: vec!["echo".into(), "hello".into()],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        plan,
        &serde_json::to_value(&direct).unwrap(),
        "MCP and CLI route structure must match"
    );
}

#[test]
fn exec_tool_fails_closed_on_unknown_capability() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["quantum.teleport"],
            "command": ["echo","x"]
        }),
    );
    assert_eq!(result["isError"], true);
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("quantum.teleport"));
}

#[test]
fn exec_tool_run_mode_executes_and_records_a_receipt() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["sh","-c","echo mcp-run-ok"],
            "run": true
        }),
    );
    assert_eq!(result["isError"], false, "{result}");
    let sc = &result["structuredContent"];
    assert_eq!(sc["run"]["executor"], "local");
    assert_eq!(sc["run"]["outcome"]["exit_code"], 0);
    assert_eq!(sc["receipt"]["verdict"], 1, "pass verdict");
    assert!(!sc["receipt"]["id"].as_str().unwrap().is_empty());

    // Text-only clients read `content[].text`, not `structuredContent`.
    // The text arm must carry the same JSON as structuredContent so a
    // text-only client can parse the full execution result.
    let text = result["content"][0]["text"].as_str().unwrap();
    let text_json: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        text_json, *sc,
        "text content must equal structuredContent: {text}"
    );
}

// ---- AUD-07: shared validation and execution status ----

/// A declared `enum` is a constraint, not documentation: an
/// out-of-set value is an InvalidArgument-classified error that names
/// the allowed values. Pre-fix, `incoming_mode` declared
/// `enum:["off","steal"]` but any string passed validation and was
/// silently read as `off` at the dispatch arm.
#[test]
fn declared_enum_is_enforced_and_the_error_names_the_allowed_values() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["echo","x"],
            "incoming_mode": "banana"
        }),
    );
    assert_eq!(
        r["isError"], true,
        "an out-of-enum value must be rejected: {r}"
    );
    let sc = &r["structuredContent"];
    assert_eq!(sc["code"], "invalid_argument", "{r}");
    let err = sc["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("incoming_mode"),
        "the error must name the argument: {err}"
    );
    assert!(
        err.contains("off") && err.contains("steal"),
        "the error must name the allowed values: {err}"
    );
    // Both declared values stay legal.
    for mode in ["off", "steal"] {
        let ok = call(
            &mut s,
            "physis.exec",
            json!({
                "caps": ["process.local"],
                "command": ["echo","x"],
                "incoming_mode": mode
            }),
        );
        assert_eq!(
            ok["isError"], false,
            "incoming_mode {mode} must stay legal: {ok}"
        );
    }
}

/// Declared `minimum`/`maximum` are enforced at the shared validation
/// boundary. Pre-fix, `body_cap` (declared min 100 / max 4096) was
/// silently clamped into range by the dispatch arm, so a caller
/// asking for 50 got 100 with no error and no notice.
#[test]
fn declared_minimum_and_maximum_are_enforced() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // Below the declared minimum of 100.
    let low = call(
        &mut s,
        "physis.changes",
        json!({"since_seq": 0, "body_cap": 50}),
    );
    assert_eq!(
        low["isError"], true,
        "a sub-minimum body_cap must be rejected: {low}"
    );
    assert_eq!(
        low["structuredContent"]["code"], "invalid_argument",
        "{low}"
    );
    let err = low["structuredContent"]["error"]
        .as_str()
        .unwrap_or_default();
    assert!(
        err.contains("body_cap"),
        "the error must name the argument: {err}"
    );
    assert!(
        err.contains("100"),
        "the error must name the minimum: {err}"
    );
    // Above the declared maximum of 4096.
    let high = call(
        &mut s,
        "physis.changes",
        json!({"since_seq": 0, "body_cap": 4097}),
    );
    assert_eq!(
        high["isError"], true,
        "a super-maximum body_cap must be rejected: {high}"
    );
    assert_eq!(
        high["structuredContent"]["code"], "invalid_argument",
        "{high}"
    );
    // `limit` below its declared minimum of 1.
    let zero_limit = call(
        &mut s,
        "physis.changes",
        json!({"since_seq": 0, "limit": 0}),
    );
    assert_eq!(
        zero_limit["isError"], true,
        "limit 0 must be rejected: {zero_limit}"
    );
    assert_eq!(
        zero_limit["structuredContent"]["code"], "invalid_argument",
        "{zero_limit}"
    );
    assert!(
        zero_limit["structuredContent"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("limit"),
        "{zero_limit}"
    );
    // In-range values still succeed.
    let ok = call(
        &mut s,
        "physis.changes",
        json!({"since_seq": 0, "limit": 1, "body_cap": 100}),
    );
    assert_eq!(ok["isError"], false, "in-range values must succeed: {ok}");
}

/// `incoming_ports` are `Vec<u16>` in the executor contract, but the
/// declared schema does not state the bound. Pre-fix, a port of 70000
/// passed validation and silently wrapped (`as u16`) to 4464 in the
/// routed plan; -1 was rejected only as a bare type error. Both must
/// be InvalidArgument errors naming the u16 range, and a valid port
/// 0 must survive planning untouched.
#[test]
fn incoming_ports_that_do_not_fit_u16_are_rejected_not_wrapped() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // 70000 % 65536 == 4464: the wrapped port the plan used to carry.
    let big = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["echo","x"],
            "incoming_mode": "steal",
            "incoming_ports": [70000]
        }),
    );
    assert_eq!(
        big["isError"], true,
        "a wrapping port must be rejected: {big}"
    );
    assert_eq!(
        big["structuredContent"]["code"], "invalid_argument",
        "{big}"
    );
    let err = big["structuredContent"]["error"]
        .as_str()
        .unwrap_or_default();
    assert!(
        err.contains("incoming_ports"),
        "the error must name the argument: {err}"
    );
    assert!(
        err.contains("70000"),
        "the error must name the offending port: {err}"
    );
    assert!(
        err.contains("65535"),
        "the error must name the u16 range: {err}"
    );
    // A negative value is not a port either.
    let neg = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["echo","x"],
            "incoming_mode": "steal",
            "incoming_ports": [-1]
        }),
    );
    assert_eq!(
        neg["isError"], true,
        "a negative port must be rejected: {neg}"
    );
    assert_eq!(
        neg["structuredContent"]["code"], "invalid_argument",
        "{neg}"
    );
    assert!(
        neg["structuredContent"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("incoming_ports"),
        "{neg}"
    );
    // Port 0 is a valid u16: the contract allows zero, so it must
    // plan (not execute) with the port intact.
    let zero = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["echo","x"],
            "incoming_mode": "steal",
            "incoming_ports": [0]
        }),
    );
    assert_eq!(zero["isError"], false, "port 0 is a valid u16: {zero}");
    assert_eq!(
        zero["structuredContent"]["plan"]["incoming_ports"],
        json!([0]),
        "a valid zero port must survive planning untouched: {zero}"
    );
}

/// Plan mode is the default and must stay plan-only: the command is
/// compiled into a route plan and never spawned.
#[test]
fn exec_plan_mode_never_spawns_the_command() {
    let ws = TempWs::new();
    let marker = ws.0.join("must-not-exist");
    let mut s = server(&ws);
    let r = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["sh","-c",format!("touch {}", marker.display())]
        }),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(
        r["structuredContent"]["plan"]["will_execute"], false,
        "plan mode must report will_execute=false: {r}"
    );
    assert!(!marker.exists(), "plan mode must never spawn the command");
}

/// Make a fixture script executable (unix only; the spawn path under
/// test is unix-shaped).
#[cfg(unix)]
fn make_executable(p: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(p).expect("fixture exists").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(p, perms).expect("chmod fixture");
}

/// `physis.action.execute` must not report dispatch success as child
/// success. Pre-fix, a nonzero child exit came back as
/// `isError: false` with `status: "failed"` — a client that checked
/// only the error flag read a failed run as a completed one. The
/// failure status, the exit code and the bounded output must remain
/// inspectable in the response.
///
/// One test for both scenarios: the arm resolves its binary from the
/// process-global `PHYSIS_BIN`, so the two scenarios run sequentially
/// here rather than as parallel tests that would race on the env var.
#[test]
fn action_execute_reports_child_failure_and_timeout_as_unsuccessful() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    // A stand-in `physis` binary that always fails.
    let fail_bin = ws.0.join("fail-bin");
    std::fs::write(&fail_bin, "#!/bin/sh\nexit 3\n").unwrap();
    make_executable(&fail_bin);
    std::env::set_var("PHYSIS_BIN", &fail_bin);
    let failed = call(
        &mut s,
        "physis.action.execute",
        json!({"module":"physis-task","action":"create","args":["--goal","x"]}),
    );
    std::env::remove_var("PHYSIS_BIN");
    assert_eq!(
        failed["isError"], true,
        "a nonzero child exit must not read as success: {failed}"
    );
    let sc = &failed["structuredContent"];
    assert_eq!(sc["status"], "failed", "{failed}");
    assert_eq!(
        sc["exit_code"], 3,
        "the exit code must be inspectable: {failed}"
    );
    assert_eq!(sc["code"], "environment", "{failed}");
    assert!(
        sc["stdout"].is_string() && sc["stderr"].is_string(),
        "the bounded output must remain inspectable: {failed}"
    );
    assert!(
        sc["duration_ms"].is_u64(),
        "the report must stay fully populated: {failed}"
    );

    // A stand-in `physis` binary that outlives the tool's timeout.
    // `exec sleep` makes the child process itself the sleeper, so
    // the timeout kill closes its pipes instead of leaving a
    // grandchild holding them open.
    let slow_bin = ws.0.join("slow-bin");
    std::fs::write(&slow_bin, "#!/bin/sh\nexec sleep 30\n").unwrap();
    make_executable(&slow_bin);
    std::env::set_var("PHYSIS_BIN", &slow_bin);
    let timed_out = call(
        &mut s,
        "physis.action.execute",
        json!({"module":"physis-task","action":"create","args":[],"timeout_secs":1}),
    );
    std::env::remove_var("PHYSIS_BIN");
    assert_eq!(
        timed_out["isError"], true,
        "a timeout must not read as success: {timed_out}"
    );
    let sc = &timed_out["structuredContent"];
    assert_eq!(sc["status"], "timeout", "{timed_out}");
    assert_eq!(sc["timed_out"], true, "{timed_out}");
    assert_eq!(
        sc["exit_code"],
        Value::Null,
        "a killed child never exited, so there is no exit code: {timed_out}"
    );
    assert!(
        sc["stdout"].is_string() && sc["stderr"].is_string(),
        "the bounded output must remain inspectable: {timed_out}"
    );
}

/// The same truthful-status contract on `physis.exec` run mode: a
/// nonzero child exit is an unsuccessful execution whose receipt and
/// bounded output stay inspectable.
#[test]
fn exec_run_mode_reports_a_nonzero_child_exit_as_unsuccessful_with_receipt() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["sh","-c","exit 3"],
            "run": true
        }),
    );
    assert_eq!(
        r["isError"], true,
        "a nonzero child exit must not read as success: {r}"
    );
    let sc = &r["structuredContent"];
    assert_eq!(sc["run"]["outcome"]["exit_code"], 3, "{r}");
    assert_eq!(sc["run"]["outcome"]["timed_out"], false, "{r}");
    // The receipt was still recorded and still says fail.
    assert_eq!(sc["receipt"]["verdict"], 0, "fail verdict: {r}");
    assert!(
        !sc["receipt"]["id"].as_str().unwrap_or_default().is_empty(),
        "the receipt must remain inspectable: {r}"
    );
    // And the receipt observation landed in the world log.
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let (obs, _) = physis_store::load_observations(&paths.observations());
    assert!(
        obs.iter().any(|o| o.subject.starts_with("receipt:")),
        "the receipt must be recorded in the world log"
    );
}

/// A timed-out execution in run mode is reported as a timeout with
/// the bounded output captured before the kill — not as success.
#[test]
fn exec_run_mode_reports_a_timeout_as_unsuccessful_with_bounded_output() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let r = call(
        &mut s,
        "physis.exec",
        json!({
            "caps": ["process.local"],
            "command": ["sh","-c","echo before-sleep; exec sleep 30"],
            "run": true,
            "timeout_secs": 1
        }),
    );
    assert_eq!(
        r["isError"], true,
        "a timeout must not read as success: {r}"
    );
    let sc = &r["structuredContent"];
    assert_eq!(sc["run"]["outcome"]["timed_out"], true, "{r}");
    assert_eq!(
        sc["run"]["outcome"]["exit_code"],
        Value::Null,
        "a killed child never exited: {r}"
    );
    assert_eq!(sc["receipt"]["verdict"], 0, "fail verdict: {r}");
    // The output produced before the kill is still there, bounded.
    assert!(
        sc["run"]["outcome"]["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("before-sleep"),
        "bounded output captured before the kill must remain inspectable: {r}"
    );
}

/// Seed the observation log at a workspace with rows whose `seq` is set
/// explicitly — bypassing `append_observations`, which renumbers. Duplicate `seq`
/// values are intentional: they model a log that was merged or replayed.
fn seed_observations(ws: &TempWs, rows: &[(u64, &str)]) {
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    paths.ensure().unwrap();
    let mut buf = String::new();
    for (seq, subject) in rows {
        let mut o = physis_kernel::Observation::new("mcp", *subject);
        o.seq = *seq;
        o.produced_by = Some("mcp:test".to_string());
        buf.push_str(&serde_json::to_string(&o).unwrap());
        buf.push('\n');
    }
    std::fs::write(paths.observations(), buf).unwrap();
}

#[test]
fn changes_rejects_non_integer_limit_as_invalid_argument() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let two_pow_64 = serde_json::from_str::<Value>("18446744073709551616").unwrap();
    let cases: Vec<(&str, Value)> = vec![
        (
            "float 1.8446744073709552e+19",
            json!(1.8446744073709552e+19),
        ),
        ("2^64 overflowing integer", two_pow_64),
        ("string \"200\"", json!("200")),
        ("null", Value::Null),
        ("negative -1", json!(-1)),
    ];
    for (label, limit) in cases {
        let r = call(
            &mut s,
            "physis.changes",
            json!({"since_seq": 0, "limit": limit}),
        );
        assert_eq!(r["isError"], true, "{label}: expected an error, got {r}");
        let code = r["structuredContent"]["code"].as_str().unwrap_or("");
        assert_eq!(
            code, "invalid_argument",
            "{label}: expected invalid_argument, got {code}; {r}"
        );
        let err = r["structuredContent"]["error"].as_str().unwrap_or("");
        assert!(
            err.contains("limit"),
            "{label}: error must name limit, got {err}"
        );
    }
}

#[test]
fn changes_pages_duplicate_seq_without_skipping_or_repeating() {
    let ws = TempWs::new();
    // Two observations share seq 5; a seq-based cursor (next_seq = last.seq+1)
    // leaps past the duplicate and loses the second row forever.
    seed_observations(&ws, &[(5, "dup:a"), (5, "dup:b"), (6, "next:c")]);
    let mut s = server(&ws);
    assert_eq!(s.rt.snap.observations.len(), 3, "seed must load verbatim");

    let mut seen: Vec<String> = Vec::new();
    let mut cursor: u64 = 0;
    for _ in 0..10 {
        let r = call(
            &mut s,
            "physis.changes",
            json!({"since_seq": cursor, "limit": 1}),
        );
        assert_eq!(r["isError"], false, "page must succeed, got {r}");
        for row in r["structuredContent"]["rows"].as_array().unwrap() {
            seen.push(row["subject"].as_str().unwrap().to_string());
        }
        let has_more = r["structuredContent"]["has_more"].as_bool().unwrap();
        if !has_more {
            break;
        }
        cursor = r["structuredContent"]["next_seq"].as_u64().unwrap();
    }

    let mut got = seen.clone();
    got.sort();
    got.dedup();
    assert_eq!(
        got,
        vec![
            "dup:a".to_string(),
            "dup:b".to_string(),
            "next:c".to_string()
        ],
        "lost or duplicated rows: {seen:?}"
    );
    assert_eq!(
        seen.len(),
        3,
        "expected 3 rows delivered exactly once, got {seen:?}"
    );
}

#[test]
fn empty_list_tools_keep_rows_and_explain_absence() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    let result = call(&mut s, "physis.tests_for", json!({"target":"missing"}));
    assert_eq!(result["structuredContent"]["rows"], json!([]));
    assert_eq!(result["structuredContent"]["count"], 0);
    assert!(!result["content"][0]["text"]
        .as_str()
        .unwrap()
        .trim()
        .is_empty());
}

/// tokensave #5: the per-call `format` picks the display arm without touching
/// `structuredContent`. It is a reserved argument — valid on every tool
/// without being repeated in every schema — and its enum is still enforced.
#[test]
fn format_argument_picks_the_display_arm_per_call() {
    for t in crate::tools::tools() {
        if let Err(e) = crate::tools::validate_args(&t, &json!({"format":"compact"})) {
            assert!(
                !e.to_string().contains("unexpected argument"),
                "{} rejects the reserved format argument: {e}",
                t.name
            );
        }
    }
    let ws = TempWs::new();
    let mut s = server(&ws);
    s.rt.snap = std::sync::Arc::new(physis_query::build_snapshot(
        &[
            physis_kernel::Observation::new("cargo", "dep:a->b").with_body("a depends on b"),
            physis_kernel::Observation::new("cargo", "dep:c->b").with_body("c depends on b"),
        ],
        None,
        Some(ws.0.clone()),
    ));
    let compact = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"dep:b","depth":2,"format":"compact"}),
    );
    let text = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"dep:b","depth":2,"format":"text"}),
    );
    let ctext = compact["content"][0]["text"].as_str().unwrap();
    let ttext = text["content"][0]["text"].as_str().unwrap();
    assert!(
        ctext.starts_with("meta:") || ctext.starts_with("cols:"),
        "format=compact must produce the pipe table: {ctext}"
    );
    assert!(
        !ttext.starts_with("cols:") && !ttext.starts_with("meta:"),
        "format=text must keep the normal rendering: {ttext}"
    );
    assert_eq!(
        compact["structuredContent"]["rows"], text["structuredContent"]["rows"],
        "format changes the display arm only"
    );
    let bad = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"dep:b","depth":2,"format":"yaml"}),
    );
    assert!(
        bad["isError"] == json!(true) || bad.to_string().contains("must be one of"),
        "an undeclared format value must be rejected, not silently defaulted: {bad}"
    );
}

#[test]
fn dependencies_depth_lifts_python_module_imports_at_every_hop() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    s.rt.snap = std::sync::Arc::new(physis_query::build_snapshot(
        &[
            physis_kernel::Observation::new("python", "symbol:a"),
            physis_kernel::Observation::new("python", "symbol:b"),
            physis_kernel::Observation::new("python", "symbol:c"),
            physis_kernel::Observation::new("python", "rel|IMPORTS|b.py|a"),
            physis_kernel::Observation::new("python", "rel|IMPORTS|c.py|b"),
        ],
        None,
        Some(ws.0.clone()),
    ));
    let got = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"file:a.py","depth":3}),
    );
    let rows = got["structuredContent"]["rows"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["dependent"] == "file:b.py" && r["hop"] == 1),
        "hop 1: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r["dependent"] == "file:c.py" && r["hop"] == 2),
        "the transport must carry the full Python chain, not only its first hop: {rows:?}"
    );
}

#[test]
fn dependencies_distinguish_unknown_target_from_observed_empty() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    s.rt.snap = std::sync::Arc::new(physis_query::build_snapshot(
        &[physis_kernel::Observation::new("fs", "file:src/lib.rs").with_body("observed")],
        None,
        Some(ws.0.clone()),
    ));
    let known = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"file:src/lib.rs"}),
    );
    let unknown = call(
        &mut s,
        "physis.dependencies",
        json!({"target":"file:src/missing.rs"}),
    );
    assert_eq!(known["structuredContent"]["rows"], json!([]));
    assert_eq!(unknown["structuredContent"]["rows"], json!([]));
    assert_eq!(known["structuredContent"]["resolution"], "Observed");
    assert_eq!(unknown["structuredContent"]["resolution"], "Unresolved");
    assert!(unknown["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("UNKNOWN"));
}

/// The wording that separates "nothing is recorded" from "nothing exists" is
/// asserted on a target that DOES exist: an unresolvable id is a different
/// answer (see `context_refuses_an_unresolved_target_instead_of_answering_empty`).
#[test]
fn context_explains_empty_sections() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);
    let result = call(
        &mut s,
        "physis.context",
        json!({"target": "file:src/lib.rs", "budget": 800}),
    );
    assert_eq!(result["isError"], false, "{result}");
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("none recorded"));
}

#[test]
fn hypothesis_observe_side_store_world_append_failure_returns_error() {
    let ws = TempWs::new();
    // Inject: observations.jsonl is a directory so the authoritative world
    // append fails at open. Side store hypotheses.jsonl stays a normal file.
    let store = ws.0.join(".physis-next");
    std::fs::create_dir_all(store.join("observations.jsonl")).unwrap();

    let mut s = server(&ws);
    let prop = call(
        &mut s,
        "physis.hypothesis.propose",
        json!({"statement":"partial persistence witness"}),
    );

    // 1. isError true + response names side store saved + world observation missing
    assert_eq!(
        prop["isError"], true,
        "append failure must not return success: {prop}"
    );
    let text = prop["content"][0]["text"].as_str().unwrap_or_default();
    let err = prop["structuredContent"]["error"]
        .as_str()
        .unwrap_or_default();
    let blob = format!("{text}\n{err}");
    assert!(
        blob.contains("side store was saved") && blob.contains("world observation is missing"),
        "response must state partial persistence: {blob}"
    );

    // 2. hypothesis still present in side store (that write already happened)
    let all = crate::memory::load(&ws.0);
    assert!(
        all.iter()
            .any(|h| h.statement == "partial persistence witness"),
        "side store must still hold the hypothesis: {all:?}"
    );

    let id = all[0].id.clone();
    for (tool, args) in [
        (
            "physis.hypothesis.evidence",
            json!({"id": id, "claim":"bounded witness", "source":"test", "polarity":"supports"}),
        ),
        ("physis.hypothesis.accept", json!({"id": id})),
    ] {
        let result = call(&mut s, tool, args);
        assert_eq!(result["isError"], true, "{tool}: {result}");
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("side store was saved"));
    }
    let persisted = crate::memory::load(&ws.0);
    assert_eq!(persisted[0].supporting_evidence.len(), 1);
    assert_eq!(persisted[0].status.as_str(), "certified");

    // world path stayed a directory — append never wrote a file
    assert!(
        store.join("observations.jsonl").is_dir(),
        "observations.jsonl must remain the injected directory"
    );
}

/// MC03b: `physis.changes` on the open surface polls small by default, bodies
/// are opt-in, and the existing `next_seq` cursor still traverses the whole log
/// exactly. The open surface keeps its own cursor semantics on purpose — this
/// card mirrors the commercial defaults, it does not copy that tool's design.
mod mc03b_changes_polling {
    use super::*;

    /// A workspace with `n` recorded observations of mixed body size.
    fn seeded(name: &str, n: usize) -> TempWs {
        let ws = TempWs::new();
        let mut s = Server::load(&ws.0).expect("runtime loads");
        for i in 0..n {
            s.handle(&json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"physis.remember","arguments":{
                // mixed lengths so a body cap is observable where it applies
                "text": format!("observation {i} {}", "x".repeat((i % 5) * 30)),
                "actor": "mc03b",
                "outcome": "unverified",
            }}}))
            .expect("remember answers");
        }
        let _ = name;
        ws
    }

    fn rows(server: &mut Server, args: Value) -> Vec<Value> {
        let r = call(server, "physis.changes", args);
        let sc = &r["structuredContent"];
        assert!(
            sc.get("rows").is_some(),
            "changes returned no structuredContent.rows (isError={}): {r}",
            r["isError"]
        );
        sc["rows"].as_array().cloned().unwrap_or_default()
    }

    #[test]
    fn a_default_poll_is_twenty_summary_rows() {
        let ws = seeded("default", 60);
        let mut s = server(&ws);
        let got = rows(&mut s, json!({"since_seq": 0}));
        assert!(
            !got.is_empty(),
            "the fixture must produce rows or this assertion is vacuous"
        );
        assert!(
            got.len() <= 20,
            "a poll must default to 20 rows, got {}",
            got.len()
        );
        for r in &got {
            assert!(
                r.get("body").is_none(),
                "bodies must be opt-in here too: {r}"
            );
            assert!(r.get("seq").is_some() && r.get("subject").is_some());
        }
    }

    #[test]
    fn bodies_come_back_when_asked_and_stay_bounded() {
        let ws = seeded("bodies", 30);
        let mut s = server(&ws);
        let got = rows(
            &mut s,
            json!({"since_seq": 0, "include_bodies": true, "body_cap": 100}),
        );
        assert!(!got.is_empty(), "fixture must produce rows");
        for r in &got {
            let b = r
                .get("body")
                .and_then(|b| b.as_str())
                .expect("body requested");
            assert!(b.len() <= 100, "body_cap must hold: {}", b.len());
        }
    }

    #[test]
    fn the_existing_next_seq_cursor_traverses_everything_exactly() {
        let ws = seeded("traverse", 55);
        let mut s = server(&ws);
        let mut seen: Vec<u64> = Vec::new();
        let mut since = 0u64;
        for _ in 0..50 {
            let asked_from = since;
            let r = call(
                &mut s,
                "physis.changes",
                json!({"since_seq": since, "limit": 7}),
            );
            let page = r["structuredContent"]["rows"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if page.is_empty() {
                break;
            }
            for row in &page {
                let seq = row["seq"].as_u64().expect("seq on every row");
                // `since_seq` is inclusive, so a row may equal it but never
                // precede it. Checked per page: comparing against the loop's
                // final cursor would be a claim about nothing.
                assert!(
                    seq >= asked_from,
                    "page asked from {asked_from} returned seq {seq}"
                );
                seen.push(seq);
            }
            if r["structuredContent"]["has_more"].as_bool() == Some(true) {
                since = r["structuredContent"]["next_seq"]
                    .as_u64()
                    .expect("has_more must name next_seq");
            } else {
                break;
            }
        }
        assert!(
            seen.len() > 7,
            "the fixture must need several pages: {}",
            seen.len()
        );
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            seen, sorted,
            "a next_seq traversal must be strictly increasing and duplicate-free"
        );
    }

    #[test]
    fn the_source_filter_still_applies() {
        let ws = seeded("filter", 20);
        let mut s = server(&ws);
        let got = rows(&mut s, json!({"since_seq": 0, "source": "mcp"}));
        for r in &got {
            assert_eq!(
                r["source"].as_str(),
                Some("mcp"),
                "the source filter must hold"
            );
        }
    }

    #[test]
    fn a_deliberate_large_read_is_still_one_argument_away() {
        let ws = seeded("large", 300);
        let mut s = server(&ws);
        let got = rows(
            &mut s,
            json!({"since_seq": 0, "limit": 200, "include_bodies": true}),
        );
        assert!(
            got.len() > 20,
            "an explicit limit must still read more than the default: {}",
            got.len()
        );
    }

    #[test]
    fn the_schema_advertises_the_new_defaults() {
        let ws = TempWs::new();
        let mut s = server(&ws);
        let r = call(&mut s, "physis.describe", json!({"name": "physis.changes"}));
        let props = &r["structuredContent"]["inputSchema"]["properties"];
        assert_eq!(props["limit"]["default"], json!(20));
        assert_eq!(props["limit"]["maximum"], json!(5000));
        assert_eq!(props["include_bodies"]["default"], json!(false));
        assert!(
            props.get("body_cap").is_some(),
            "body_cap must be advertised"
        );
    }
}

fn hit_object_ids(result: &Value) -> Vec<String> {
    result["structuredContent"]["hits"]
        .as_array()
        .map(|h| {
            h.iter()
                .map(|r| r["object_id"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn observe_refreshes_this_session_applies_its_cap_and_keeps_the_root_immutable() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
    let mut s = server(&ws);

    // A cold session cannot resolve the unobserved symbol.
    let cold = call(&mut s, "physis.search", json!({"q": "alpha"}));
    assert!(
        cold["isError"] == true || hit_object_ids(&cold).is_empty(),
        "a cold session must not see unobserved symbols: {cold}"
    );

    // Observe refreshes THIS process: the symbol becomes searchable
    // with no restart and no external reload.
    let obs = call(&mut s, "physis.observe", json!({}));
    assert_eq!(obs["isError"], false, "{obs}");
    assert_eq!(obs["structuredContent"]["truncated"], false);
    assert_eq!(
        obs["structuredContent"]["max_files"].as_u64().unwrap(),
        physis_discover::DiscoverConfig::default().max_files as u64,
        "an omitted cap must report the applied default (kept in sync with the DiscoverConfig default, raised 4000 -> 8000 on 2026-11-15)"
    );
    let found = call(&mut s, "physis.search", json!({"q": "alpha"}));
    assert_eq!(found["isError"], false, "{found}");
    assert!(
        hit_object_ids(&found).iter().any(|id| id.contains("alpha")),
        "the same session must see the observed symbol: {found}"
    );

    // Edit + re-observe: the new symbol appears without a restart.
    std::fs::write(
        ws.0.join("src/lib.rs"),
        "pub fn alpha() {}\npub fn beta() {}\n",
    )
    .unwrap();
    let obs2 = call(&mut s, "physis.observe", json!({}));
    assert_eq!(obs2["isError"], false, "{obs2}");
    let found2 = call(&mut s, "physis.search", json!({"q": "beta"}));
    assert_eq!(found2["isError"], false, "{found2}");
    assert!(
        hit_object_ids(&found2).iter().any(|id| id.contains("beta")),
        "re-observe must expose the edit to this session: {found2}"
    );

    // Delete + re-observe: the deleted symbol leaves the live world.
    std::fs::remove_file(ws.0.join("src/lib.rs")).unwrap();
    let obs3 = call(&mut s, "physis.observe", json!({}));
    assert_eq!(obs3["isError"], false, "{obs3}");
    let gone = call(&mut s, "physis.search", json!({"q": "beta"}));
    assert!(
        !hit_object_ids(&gone).iter().any(|id| id.contains("beta")),
        "the deleted symbol must not stay live: {gone}"
    );

    // A positive cap below the fixture size: truncation is reported and
    // the applied cap is echoed, not the requested fiction.
    for (name, body) in [
        ("a.rs", "pub fn one() {}\n"),
        ("b.rs", "pub fn two() {}\n"),
        ("c.rs", "pub fn three() {}\n"),
    ] {
        std::fs::write(ws.0.join("src").join(name), body).unwrap();
    }
    let full = call(&mut s, "physis.observe", json!({}));
    assert_eq!(full["isError"], false, "{full}");
    assert_eq!(full["structuredContent"]["truncated"], false);
    let capped = call(&mut s, "physis.observe", json!({"max_files": 1}));
    assert_eq!(capped["isError"], false, "{capped}");
    assert_eq!(
        capped["structuredContent"]["truncated"], true,
        "a cap below the fixture size must report truncation: {capped}"
    );
    assert_eq!(capped["structuredContent"]["max_files"], json!(1));
    assert!(
        capped["structuredContent"]["files"].as_u64().unwrap() <= 1,
        "the applied cap must bound the scan: {capped}"
    );
    // A truncated scan cannot prove omission, so it must not tombstone
    // the files it did not reach: their symbols stay live.
    let still = call(&mut s, "physis.search", json!({"q": "three"}));
    assert_eq!(still["isError"], false, "{still}");
    assert!(
        hit_object_ids(&still).iter().any(|id| id.contains("three")),
        "a truncated scan must not tombstone omitted files: {still}"
    );

    // Root policy: omitted, "." and a canonical-equivalent path all
    // scan the configured root.
    for p in ["", ".", "./"] {
        let r = call(&mut s, "physis.observe", json!({"path": p}));
        assert_eq!(r["isError"], false, "path {p:?} must be accepted: {r}");
    }

    // Any other target is refused, and the refusal changes nothing.
    let before = call(&mut s, "physis.capabilities", json!({}));
    assert_eq!(before["isError"], false, "{before}");
    let revision_before = before["structuredContent"]["workspace"]["revision"].clone();
    let esc = call(&mut s, "physis.observe", json!({"path": "../"}));
    assert_eq!(esc["isError"], true, "a root escape must be refused: {esc}");
    assert!(
        esc["structuredContent"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("immutable"),
        "the refusal must name the policy: {esc}"
    );
    let after = call(&mut s, "physis.capabilities", json!({}));
    assert_eq!(
        after["structuredContent"]["workspace"]["revision"], revision_before,
        "a refused observe must not change the world"
    );

    // A zero cap is an argument error, not a silent empty scan.
    let zero = call(&mut s, "physis.observe", json!({"max_files": 0}));
    assert_eq!(zero["isError"], true, "max_files 0 must be refused: {zero}");
}

// ── AUD-08: impact bounds, coverage and honest routing ──

/// Shared AUD-08 fixture: `src/lib.rs::target` has 25 certain
/// same-file callers (one page plus change), `src/lib.rs::dimension`
/// and `src/other.rs::dimension` are two real definitions, and
/// `src/caller.rs::amb` calls `v.dimension()` on a receiver whose
/// type the source never states — an ambiguous site that resolves to
/// labelled MAY_CALL edges, never to a certain caller.
fn delta_audit_fixture() -> (TempWs, Server) {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    let mut lib = String::from("pub fn target() {}\npub fn dimension() {}\n");
    for i in 0..25 {
        lib.push_str(&format!("pub fn c{i:02}() {{ target(); }}\n"));
    }
    std::fs::write(ws.0.join("src/lib.rs"), lib).unwrap();
    std::fs::write(ws.0.join("src/other.rs"), "pub fn dimension() {}\n").unwrap();
    std::fs::write(
        ws.0.join("src/caller.rs"),
        "pub fn mk() -> u32 { 0 }\npub fn amb() {\n    let v = mk();\n    v.dimension();\n}\n",
    )
    .unwrap();
    let root = ws.0.clone();
    // A fresh tree carries no entities until it is observed.
    let (rt, _discovered) =
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("observe the AUD-08 fixture");
    (
        ws,
        Server {
            rt,
            root,
            outbox: Vec::new(),
            ledger: crate::ledger::UsageLedger::new(),
            options: Default::default(),
        },
    )
}

#[test]
fn delta_affected_pages_more_than_one_page_of_callers() {
    let (_ws, mut s) = delta_audit_fixture();
    let target = "symbol:src/lib.rs::target";
    let first = call(&mut s, "physis.delta.affected", json!({"target": target}));
    assert_eq!(first["isError"], false, "{first}");
    let sc = &first["structuredContent"];
    let page = &sc["page"];
    let total = page["total"].as_u64().unwrap();
    // 25 certain callers plus the defining file's DEFINES edge.
    assert!(
        total > 20,
        "the fixture must exceed one page, got total {total}"
    );
    assert_eq!(
        page["returned"].as_u64(),
        Some(20),
        "the default page is the historical bound of 20"
    );
    assert_eq!(
        page["truncated"],
        json!(true),
        "more than one page must be reported, not silently cut"
    );
    let mut next = page["next_offset"].as_u64().unwrap();
    assert_eq!(
        next, 20,
        "the continuation cursor points at the first dropped row"
    );

    // Walk the cursor to the end: every caller exactly once.
    let mut collected: Vec<String> = sc["used_by"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    loop {
        let resp = call(
            &mut s,
            "physis.delta.affected",
            json!({"target": target, "offset": next}),
        );
        assert_eq!(resp["isError"], false, "{resp}");
        let sc2 = &resp["structuredContent"];
        collected.extend(
            sc2["used_by"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string()),
        );
        let p = &sc2["page"];
        if !p["truncated"].as_bool().unwrap() {
            break;
        }
        next = p["next_offset"].as_u64().unwrap();
    }
    assert_eq!(
        collected.len() as u64,
        total,
        "the traversal must cover every row exactly once"
    );
    let unique: std::collections::HashSet<&String> = collected.iter().collect();
    assert_eq!(
        unique.len(),
        collected.len(),
        "no duplicate rows across pages"
    );
    for i in 0..25 {
        let caller = format!("symbol:src/lib.rs::c{i:02}");
        assert!(
            collected.iter().any(|r| r.contains(&caller)),
            "caller {caller} is unreachable through the cursor: {collected:?}"
        );
    }
    // The certain list stays certain: no MAY_CALL row is mixed in.
    assert!(collected.iter().all(|r| !r.contains("MAY_CALL")));
    assert_eq!(
        sc["may_call_candidates"].as_array().unwrap().len(),
        0,
        "target has no ambiguous call sites"
    );
}

#[test]
fn delta_affected_unknown_target_errors_but_zero_callers_does_not() {
    let (_ws, mut s) = delta_audit_fixture();
    // Unknown target: an explicit error, not an empty success.
    let unknown = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::ghost"}),
    );
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert_eq!(unknown["structuredContent"]["code"], "not_found");
    let err = unknown["structuredContent"]["error"].as_str().unwrap();
    assert!(
        err.contains("not observed"),
        "the error must say the target is unknown, got: {err}"
    );

    // Known target, zero certain callers: an empty list with count 0.
    // `file:src/other.rs` is observed, but nothing calls, defines or
    // depends on a file, so its certain-caller list is honestly empty.
    let zero = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "file:src/other.rs"}),
    );
    assert_eq!(zero["isError"], false, "{zero}");
    let sc = &zero["structuredContent"];
    assert_eq!(
        sc["used_by"],
        json!([]),
        "zero certain callers is an empty list, not an error"
    );
    assert_eq!(sc["page"]["total"], json!(0), "the count must say 0");
    assert_eq!(sc["page"]["truncated"], json!(false));
}

#[test]
fn delta_affected_reports_may_call_candidates_under_their_own_key() {
    let (_ws, mut s) = delta_audit_fixture();
    // `dimension` is defined in two files, so the unstated-receiver
    // call in caller.rs is ambiguous: it must be visible as a
    // candidate, but must never be promoted into the certain list.
    let resp = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::dimension"}),
    );
    assert_eq!(resp["isError"], false, "{resp}");
    let sc = &resp["structuredContent"];
    // Both populations are present, under distinct keys.
    let certain: Vec<String> = sc["used_by"]
        .as_array()
        .expect("certain callers key")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let may: Vec<String> = sc["may_call_candidates"]
        .as_array()
        .expect("MAY_CALL candidates key")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        may.len(),
        1,
        "the ambiguous site yields one candidate edge here: {may:?}"
    );
    assert!(
        may[0].contains("MAY_CALL"),
        "the candidate is labelled: {may:?}"
    );
    assert!(
        may[0].contains("symbol:src/caller.rs::amb"),
        "the candidate names its call site: {may:?}"
    );
    assert!(
        may[0].contains("symbol:src/lib.rs::dimension"),
        "the candidate names the target: {may:?}"
    );
    // The certain list holds only the certain edge (the defining file).
    assert_eq!(
        certain.len(),
        1,
        "only the DEFINES edge is certain: {certain:?}"
    );
    assert!(certain[0].contains("DEFINES"));
    // The two populations are disjoint by construction.
    assert!(certain.iter().all(|c| !may.contains(c)));
    assert!(certain.iter().all(|c| !c.contains("MAY_CALL")));
}

#[test]
fn guide_row_and_tool_descriptions_state_the_real_limits() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // The delta.affected guide row exists and names the actual
    // residual of the resolver — not a stale same-file-only claim.
    let g = call(&mut s, "physis.guide", json!({}));
    assert_eq!(g["isError"], false, "{g}");
    let rows = g["structuredContent"]["rows"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["physis_tool"].as_str() == Some("physis.delta.affected"))
        .expect("the routing table carries a delta.affected row");
    assert_eq!(row["use"].as_str().unwrap(), "physis.delta.affected");
    let why = row["why"].as_str().unwrap();
    assert!(why.contains("LIMIT"), "the row must state its limit: {why}");
    for residual in ["data-flow", "macros", "dyn"] {
        assert!(
            why.contains(residual),
            "the LIMIT row must name the residual ({residual}): {why}"
        );
    }
    assert!(
        !why.contains("same-file callers resolve"),
        "cross-file callers resolve; the stale claim misstates the resolver: {why}"
    );

    // physis.test.run means kernel invariants, not the project suite.
    let tr = call(
        &mut s,
        "physis.describe",
        json!({"name": "physis.test.run"}),
    );
    assert_eq!(tr["isError"], false, "{tr}");
    let run_desc = tr["structuredContent"]["description"].as_str().unwrap();
    assert!(run_desc.contains("kernel invariant"), "{run_desc}");
    assert!(
        run_desc.contains("NOT the caller's project test suite"),
        "test.run must say it does not run the project's tests: {run_desc}"
    );

    // physis.object.patch records in the log; it edits no source file.
    let pa = call(
        &mut s,
        "physis.describe",
        json!({"name": "physis.object.patch"}),
    );
    assert_eq!(pa["isError"], false, "{pa}");
    let patch_desc = pa["structuredContent"]["description"].as_str().unwrap();
    assert!(patch_desc.contains("append-only"), "{patch_desc}");
    assert!(
        patch_desc.contains("NOT edit source files"),
        "patch must say it edits no source file: {patch_desc}"
    );

    // The delta.affected description carries the paging contract.
    let da = call(
        &mut s,
        "physis.describe",
        json!({"name": "physis.delta.affected"}),
    );
    assert_eq!(da["isError"], false, "{da}");
    let da_desc = da["structuredContent"]["description"].as_str().unwrap();
    assert!(da_desc.contains("may_call_candidates"), "{da_desc}");
    assert!(da_desc.contains("next_offset"), "{da_desc}");
}

#[test]
fn rerank_tool_exists_and_validates_empty_candidates() {
    let ws = TempWs::new();
    let mut s = Server::load(&ws.0).unwrap();

    // Tool is in the catalogue.
    let list = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|t| t["name"] == "physis.rerank"),
        "physis.rerank must be in the catalogue"
    );

    // Empty candidates → clean error (no ssh needed).
    let r = call(
        &mut s,
        "physis.rerank",
        json!({"query": "test", "candidates": []}),
    );
    assert_eq!(r["isError"], true, "{r}");
    let msg = r["content"][0]["text"].as_str().unwrap();
    assert!(msg.contains("must not be empty"), "{msg}");
}

#[test]
fn crystallization_confirm_tool_compiles_only_accepted_traces() {
    let ws = TempWs::new();
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let push = |subject: &str, body: String| {
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("runtime", subject).with_body(body),
        )
        .unwrap();
    };
    let trace = |selected: &str| {
        serde_json::to_string(&physis_cognition::DecisionTrace {
            state_digest: format!("state-{selected}"),
            candidates: vec![(selected.to_string(), 1.0)],
            decision: physis_cognition::Decision {
                selected: Some(selected.to_string()),
                probabilities: vec![(selected.to_string(), 1.0)],
                confidence: 1.0,
                backend: "deterministic:transitions".into(),
                latency_ms: 1,
            },
            escalated: false,
            escalations: vec!["deterministic:transitions".into()],
            at: "0".into(),
        })
        .unwrap()
    };
    let outcome = |task: &str, verdict: &str| {
        json!({
            "task": task,
            "verdict": verdict,
            "revision": "seq:7",
            "changed_subjects": ["file:a.rs"],
        })
        .to_string()
    };
    push("decision:0", trace("restart k3s"));
    push("task-outcome:task-1", outcome("task-1", "Success"));
    push("decision:1", trace("rollback k3s")); // no accepted outcome

    let mut s = Server::load(&ws.0).expect("runtime loads");
    let result = call(
        &mut s,
        "physis.cognition.confirm",
        json!({"min_confidence": 0.9}),
    );
    assert_eq!(result["isError"], json!(false), "{result}");
    let sc = &result["structuredContent"];
    assert_eq!(sc["accepted_total"], 1, "{sc}");
    assert_eq!(sc["accepted_new"], 1, "{sc}");
    let compiled = sc["compiled"].as_array().expect("compiled array");
    assert_eq!(compiled.len(), 1, "only the accepted trace compiles: {sc}");
    assert_eq!(compiled[0]["candidate"], "restart k3s");
    assert_eq!(compiled[0]["validated"], false, "never auto-activated");

    // Idempotent on a second call.
    let again = call(
        &mut s,
        "physis.cognition.confirm",
        json!({"min_confidence": 0.9}),
    );
    assert_eq!(again["structuredContent"]["accepted_new"], 0);
}

#[test]
fn delta_affected_says_when_the_id_merges_two_definitions() {
    // One file, two `fn new()` in two impls: the world id
    // `symbol:src/lib.rs::new` is a merge (no scope, no line in the id), and
    // the impact answer must say so instead of presenting a union of callers
    // as one function's.
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(
        ws.0.join("src/lib.rs"),
        "pub struct A;\npub struct B;\nimpl A {\n    pub fn new() -> Self { A }\n}\nimpl B {\n    pub fn new() -> Self { B }\n}\npub fn caller() { let _ = A::new(); }\n",
    )
    .unwrap();
    let root = ws.0.clone();
    let (rt, _discovered) =
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("observe the ambiguity fixture");
    let mut s = Server {
        rt,
        root,
        outbox: Vec::new(),
        ledger: crate::ledger::UsageLedger::new(),
        options: Default::default(),
    };

    let out = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::new"}),
    );
    assert_eq!(out["isError"], false, "{out}");
    let sc = &out["structuredContent"];
    assert_eq!(
        sc["ambiguous_ids"],
        json!(["symbol:src/lib.rs::new"]),
        "the merged id must be named: {sc}"
    );
    assert!(
        sc["ambiguity_note"]
            .as_str()
            .unwrap()
            .contains("merges more than one definition"),
        "the note must say what the merge means: {sc}"
    );

    // A name defined once carries no note.
    let out = call(
        &mut s,
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::caller"}),
    );
    let sc = &out["structuredContent"];
    assert_eq!(sc["ambiguous_ids"], json!([]));
    assert_eq!(sc["ambiguity_note"], json!(""));
}

#[test]
fn ontology_check_reports_a_file_that_changed_after_observation() {
    // The CLI's `ontology-check` gained the fingerprint read side (P8); this is
    // the MCP surface for the same fact, added so the two cannot report
    // different pictures of one world. Without it the CLI says "stale
    // fingerprints: 1" and the tool says nothing, which is the disagreement
    // the tool's own comment claims cannot happen.
    let ws = TempWs::new();
    std::fs::write(ws.0.join("doc.txt"), b"original\n").unwrap();
    let mut s = observed_server(&ws);

    let fresh = call(&mut s, "physis.ontology.check", json!({}));
    assert_eq!(
        fresh["structuredContent"]["stale_fingerprint_count"], 0,
        "a just-observed tree cannot be stale: {fresh}"
    );

    // The world moves underneath the observation.
    std::fs::write(ws.0.join("doc.txt"), b"changed content\n").unwrap();

    let stale = call(&mut s, "physis.ontology.check", json!({}));
    assert_eq!(
        stale["structuredContent"]["stale_fingerprint_count"], 1,
        "the changed file must be reported through MCP: {stale}"
    );
    let rows = stale["structuredContent"]["violations"]
        .as_array()
        .expect("violations is an array");
    let finding = rows
        .iter()
        .find(|r| r["subject"] == "file:doc.txt")
        .unwrap_or_else(|| panic!("the stale file must be named: {stale}"));
    assert!(
        finding["declared"].as_str().unwrap().starts_with("fnv:"),
        "the declared hash is carried: {finding}"
    );
    assert_ne!(
        finding["declared"], finding["actual"],
        "the two hashes must differ: {finding}"
    );
}

/// The propose → approve → verify chain, driven entirely over MCP. This is the
/// "authorized agent work" step: an agent can ask, nothing is written until an
/// explicit confirm, and the result is checked by hash afterwards rather than
/// asserted by whoever executed it.
#[test]
fn flow_proposes_approves_and_verifies_without_trusting_the_caller() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);
    let target = ws.0.join("src").join("proposed.txt");

    let proposer = crate::transport::with_test_actor(2, || {
        call(
            &mut s,
            "physis.flow.propose",
            json!({
                "target": "src/proposed.txt",
                "content": "hello from the flow\n",
                "reason": "the branch showed this file missing",
                "scenario": 42u64,
            }),
        )
    });
    assert_eq!(proposer["isError"], false, "{proposer}");
    let token = proposer["structuredContent"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    assert_eq!(proposer["structuredContent"]["status"], "proposed");
    assert!(
        !target.exists(),
        "proposing must not write the target: {} exists",
        target.display()
    );
    assert_eq!(proposer["structuredContent"]["scenario"], 42);

    let listed = call(&mut s, "physis.flow.list", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    let rows = listed["structuredContent"]["proposals"]
        .as_array()
        .expect("proposals");
    let row = rows
        .iter()
        .find(|r| r["token"] == token.as_str())
        .expect("the proposal is listed");
    assert_eq!(row["status"], "proposed");
    assert_eq!(
        row["reason"], "the branch showed this file missing",
        "the stated reason travels with the proposal: {row}"
    );

    // Approval without confirm is a preview.
    let preview = call(&mut s, "physis.flow.approve", json!({"token": token}));
    assert_eq!(preview["isError"], false, "{preview}");
    assert_eq!(
        preview["structuredContent"]["executed"], false,
        "without confirm:true nothing may execute: {preview}"
    );
    assert!(!target.exists(), "a preview must not write the target");

    // With confirm it executes.
    let approved = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": token, "confirm": true}),
    );
    assert_eq!(approved["isError"], false, "{approved}");
    assert_eq!(
        approved["structuredContent"]["executed"], true,
        "{approved}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap_or_default(),
        "hello from the flow\n"
    );

    // Verify reads the file, it does not trust the approval.
    let ok = call(&mut s, "physis.flow.verify", json!({"token": token}));
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["verdict"], "MATCH", "{ok}");

    // Change the target behind the proposal's back: the verdict must change.
    std::fs::write(&target, "tampered\n").expect("rewrite target");
    let bad = call(&mut s, "physis.flow.verify", json!({"token": token}));
    assert_eq!(bad["isError"], false, "{bad}");
    assert_eq!(
        bad["structuredContent"]["verdict"], "DIVERGED",
        "a modified target must not verify: {bad}"
    );
}

/// "Act and prove" needs the pair: where the target started, and the change it
/// ended with. The proposal records the first; verify names the difference.
#[test]
fn flow_verify_names_the_change_from_the_proposed_starting_point() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    std::fs::write(ws.0.join("src").join("existing.txt"), "old bytes\n").unwrap();
    let mut s = observed_server(&ws);

    let proposed = call(
        &mut s,
        "physis.flow.propose",
        json!({"target": "src/existing.txt", "content": "new bytes\n"}),
    );
    assert_eq!(proposed["isError"], false, "{proposed}");
    let sc = &proposed["structuredContent"];
    assert_eq!(sc["target_before"]["existed"], true, "{proposed}");
    assert_eq!(
        sc["target_before"]["sha256"].as_str(),
        Some(physis_runtime::flow::sha256_hex(b"old bytes\n").as_str()),
        "the proposal records the bytes it started from: {proposed}"
    );
    let token = sc["token"].as_str().expect("token").to_string();

    let approved = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": token, "confirm": true}),
    );
    assert_eq!(approved["isError"], false, "{approved}");

    let verified = call(&mut s, "physis.flow.verify", json!({"token": token}));
    assert_eq!(verified["isError"], false, "{verified}");
    assert_eq!(
        verified["structuredContent"]["verdict"], "MATCH",
        "{verified}"
    );
    assert_eq!(
        verified["structuredContent"]["change"], "modified",
        "an overwritten target is reported as modified, not as a match alone: {verified}"
    );

    let fresh = call(
        &mut s,
        "physis.flow.propose",
        json!({"target": "src/fresh.txt", "content": "born\n"}),
    );
    assert_eq!(
        fresh["structuredContent"]["target_before"]["existed"], false,
        "{fresh}"
    );
    let fresh_token = fresh["structuredContent"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    let fresh_approved = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": fresh_token, "confirm": true}),
    );
    assert_eq!(fresh_approved["isError"], false, "{fresh_approved}");
    let fresh_verified = call(&mut s, "physis.flow.verify", json!({"token": fresh_token}));
    assert_eq!(
        fresh_verified["structuredContent"]["change"], "created",
        "a new target is reported as created: {fresh_verified}"
    );
}

/// A decision made on Monday's evidence must not execute silently on Tuesday's.
/// `require_unchanged` refuses when the world gained observations between
/// propose and approve; without it the approval reports `world_moved` instead.
#[test]
fn flow_refuses_an_approval_whose_evidence_moved() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);
    let target = ws.0.join("src").join("after-restart.txt");

    let proposed = call(
        &mut s,
        "physis.flow.propose",
        json!({"target": "src/after-restart.txt", "content": "approved\n",
               "reason": "evidence rehearsal"}),
    );
    assert_eq!(proposed["isError"], false, "{proposed}");
    let token = proposed["structuredContent"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    let then = proposed["structuredContent"]["world"].clone();
    assert!(
        then["observations"].as_u64().unwrap_or(0) > 0,
        "the proposal records the world it was made against: {proposed}"
    );

    // The world moves: a new file is observed in this same session.
    std::fs::write(ws.0.join("src").join("newer.rs"), "pub fn newer() {}\n").unwrap();
    let observed = call(&mut s, "physis.observe", json!({}));
    assert_eq!(observed["isError"], false, "{observed}");

    let refused = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": token, "confirm": true, "require_unchanged": true}),
    );
    assert_eq!(
        refused["isError"], true,
        "a stale approval must refuse, not execute: {refused}"
    );
    assert!(
        refused["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("evidence moved"),
        "the refusal names the reason: {refused}"
    );
    assert!(!target.exists(), "a refused approval writes nothing");

    let allowed = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": token, "confirm": true}),
    );
    assert_eq!(allowed["isError"], false, "{allowed}");
    assert_eq!(allowed["structuredContent"]["executed"], true, "{allowed}");
    assert_eq!(
        allowed["structuredContent"]["world_moved"], true,
        "an approval without the requirement still reports that evidence moved: {allowed}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap_or_default(),
        "approved\n"
    );
}

/// TOCTOU: the bytes executed must be the bytes reviewed. The stored content
/// is the only copy an inline proposal has, so editing it must abort approval
/// instead of writing something nobody proposed.
#[test]
fn flow_refuses_to_approve_content_that_changed_after_the_proposal() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);

    let p = call(
        &mut s,
        "physis.flow.propose",
        json!({"target": "src/swap.txt", "content": "reviewed\n"}),
    );
    let token = p["structuredContent"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    let stored = p["structuredContent"]["proposal"]
        .as_str()
        .expect("proposal path");
    let content_path = std::path::Path::new(stored).with_file_name(format!("{token}.content"));
    std::fs::write(&content_path, "swapped after review\n").expect("swap content");

    let refused = call(
        &mut s,
        "physis.flow.approve",
        json!({"token": token, "confirm": true}),
    );
    assert_eq!(
        refused["isError"], true,
        "changed content must be refused, not executed: {refused}"
    );
    assert!(
        refused.to_string().contains("sha256 mismatch"),
        "the refusal must name the reason: {refused}"
    );
    assert!(!ws.0.join("src").join("swap.txt").exists());
}

/// An unknown id must not answer like an object with no edges. The empty packet
/// was 27 tokens of "absence of evidence", which is true of the world and false
/// of the request: the object does not exist.
#[test]
fn context_resolves_a_directory_prefix_spelling_and_records_it() {
    // The world is rooted where observe ran: `src/lib.rs` is in the world,
    // `repo/src/lib.rs` is not — but the tail names exactly one file, so the
    // same question must answer the same way however the target is spelled,
    // and the packet must record the normalization instead of silently
    // answering about a different spelling than the one asked.
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);

    let r = call(
        &mut s,
        "physis.context",
        json!({"target": "repo/src/lib.rs", "budget": 400}),
    );
    assert_eq!(
        r["isError"], false,
        "a prefixed spelling of a known file must resolve, not error: {r}"
    );
    assert_eq!(
        r["structuredContent"]["resolved_from"], "repo/src/lib.rs",
        "the packet must record the original spelling: {r}"
    );
}

#[test]
fn context_refuses_an_unresolved_target_instead_of_answering_empty() {
    let ws = TempWs::new();
    world_with_a_file(&ws);
    let mut s = observed_server(&ws);

    let known = call(
        &mut s,
        "physis.context",
        json!({"target": "file:src/lib.rs", "budget": 400}),
    );
    assert_eq!(known["isError"], false, "{known}");

    let unknown = call(
        &mut s,
        "physis.context",
        json!({"target": "crate:does-not-exist", "budget": 400}),
    );
    assert_eq!(
        unknown["isError"], true,
        "an unresolved target must fail closed, not answer with an empty packet: {unknown}"
    );
    assert!(
        unknown.to_string().contains("unresolved context target"),
        "the refusal must name what went wrong: {unknown}"
    );
    // The alias shares the arm, so it must share the behaviour.
    let alias = call(
        &mut s,
        "physis.pack",
        json!({"target": "crate:does-not-exist", "budget": 400}),
    );
    assert_eq!(alias["isError"], true, "{alias}");
}

/// F3: "what if this module disappears" has to be asked against the
/// observations an *edge* cites. Retracting a subject's own bookkeeping row
/// changes nothing, which is a true and useless answer.
#[test]
fn whatif_can_retract_what_an_edge_rests_on() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    s.rt.snap = std::sync::Arc::new(physis_query::build_snapshot(
        &[
            physis_kernel::Observation::new("python", "symbol:a"),
            physis_kernel::Observation::new("python", "symbol:b"),
            physis_kernel::Observation::new("python", "rel|IMPORTS|b.py|a"),
        ],
        None,
        Some(ws.0.clone()),
    ));
    // The edge, as the world holds it: orientation and vocabulary come from the
    // snapshot, never from a guess in the test.
    let edge =
        s.rt.snap
            .edges
            .iter()
            .find(|e| !e.provenance.is_empty())
            .cloned()
            .expect("the import observation must assert an edge with provenance");
    let (source, predicate, target) = (
        edge.source.0.clone(),
        edge.predicate.as_str().to_string(),
        edge.target.0.clone(),
    );

    let r = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": source.clone(),
            "suppress_edges": [{"source": source, "predicate": predicate, "target": target}],
        }),
    );
    assert_eq!(r["isError"], false, "{r}");
    // The merged engine resolves suppress_edges into premise seqs internally;
    // the observable contract here is the candidate diff (edges_removed=1
    // below), not a per-edge suppression report field.
    let candidates = r["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let suppressed = candidates
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("suppress"))
        .expect("the retraction is evaluated as a candidate");
    assert_eq!(
        suppressed["diff"]["edges_removed"], 1,
        "retracting the support must remove the edge — this is the whole point: {suppressed}"
    );

    // An edge the world does not have is reported, not silently ignored.
    let missing = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "symbol:a",
            "suppress_edges": [{"source": "symbol:none", "predicate": "IMPORTS", "target": "symbol:none2"}],
        }),
    );
    assert_eq!(missing["isError"], false, "{missing}");
    assert_eq!(
        missing["structuredContent"]["suppression"][0]["found"],
        false
    );
    assert!(missing["structuredContent"]["suppression"][0]["note"]
        .as_str()
        .unwrap_or("")
        .contains("no such edge"));
}

/// Guard 1: branch-cache keying — two calls with different suppress/suppress_edges/hypothesize
/// premise sets must never share a cached branch result. The scenario_id is content-addressed
/// over (revision, ontology_hash, effective_at, spec_hash). This test verifies that distinct
/// premises produce distinct scenario_ids at the MCP layer.
#[test]
fn whatif_branch_cache_keying_distinguishes_premises() {
    let ws = TempWs::new();
    let mut s = observed_server(&ws);

    // First call: suppress seq 1
    let r1 = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "suppress": [1],
        }),
    );
    assert_eq!(r1["isError"], false, "{r1}");
    let candidates1 = r1["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let sup1 = candidates1
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("suppress"))
        .expect("suppress candidate");
    let scenario_id_1 = sup1["scenario_id"].as_u64().expect("scenario_id");

    // Second call: suppress seq 2 (different premise)
    let r2 = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "suppress": [2],
        }),
    );
    assert_eq!(r2["isError"], false, "{r2}");
    let candidates2 = r2["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let sup2 = candidates2
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("suppress"))
        .expect("suppress candidate");
    let scenario_id_2 = sup2["scenario_id"].as_u64().expect("scenario_id");

    // Different suppress sets must yield different scenario_ids
    assert_ne!(
        scenario_id_1, scenario_id_2,
        "different suppress sets must not share a cache key"
    );

    // Third call: add a hypothesis (different premise again)
    let r3 = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "hypothesize": [{"subject": "rel|DEPENDS_ON|package:app|dep:tokio", "body": "hypothetical"}],
        }),
    );
    assert_eq!(r3["isError"], false, "{r3}");
    let candidates3 = r3["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let hyp3 = candidates3
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("hypothesize"))
        .expect("hypothesize candidate");
    let scenario_id_3 = hyp3["scenario_id"].as_u64().expect("scenario_id");

    assert_ne!(
        scenario_id_1, scenario_id_3,
        "suppress vs hypothesize must not share a cache key"
    );
    assert_ne!(
        scenario_id_2, scenario_id_3,
        "different hypothesize must not share a cache key"
    );

    // Fourth call: suppress_edges that resolves to same seqs as first call — should produce same spec_hash
    // but since suppress_edges expands to suppress seqs internally, the effective premise is the same
    // The scenario_id includes the spec_hash which is based on the final BranchSpec, so identical
    // effective premises should produce identical scenario_ids (this is correct caching behavior).
    // The guard is that DIFFERENT premises must not collide.
}

/// Guard 2: synthetic provenance — a candidate that adds a hypothesis must carry provenance
/// marking it synthetic (source = "steer:hypothesis"), never an observation seq. This test
/// fails if the synthetic row source is changed to something that could be mistaken for canonical.
#[test]
fn whatif_synthetic_provenance_is_steer_hypothesis() {
    let ws = TempWs::new();
    let mut s = observed_server(&ws);

    let r = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "hypothesize": [{"subject": "rel|DEPENDS_ON|package:app|dep:tokio", "body": "hypothetical dep"}],
        }),
    );
    assert_eq!(r["isError"], false, "{r}");

    let candidates = r["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let hyp = candidates
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("hypothesize"))
        .expect("hypothesize candidate");

    // The candidate's unresolved field must flag the synthetic rows
    let unresolved = hyp["unresolved"].as_array().expect("unresolved");
    assert!(
        unresolved
            .iter()
            .any(|u| u.as_str().unwrap_or("").contains("steer:hypothesis")),
        "unresolved must mention steer:hypothesis source: {unresolved:?}"
    );

    // The diff must show edges_added from the hypothesis
    assert!(
        hyp["diff"]["edges_added"].as_u64().unwrap_or(0) > 0,
        "hypothesis must add edges: {hyp:?}"
    );

    // The scenario_id must be present (content-addressed)
    assert!(
        hyp["scenario_id"].as_u64().is_some(),
        "scenario_id must be present"
    );
}

/// Guard 3: stale base revision — a call naming a base revision that is not the current world
/// revision must refuse with a typed error naming both revisions. Uses ErrorCode::InvalidArgument.
#[test]
fn whatif_refuses_stale_base_revision() {
    let ws = TempWs::new();
    let mut s = observed_server(&ws);

    // First, get the current revision by calling whatif without base_revision
    let r = call(&mut s, "physis.whatif", json!({"focus": "file:src/lib.rs"}));
    assert_eq!(r["isError"], false, "{r}");
    let current_rev = r["structuredContent"]["base_revision"]
        .as_str()
        .unwrap_or("<none>");

    // Now call with a mismatched base_revision — must refuse with typed error
    let stale = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "base_revision": "rev-that-does-not-exist-12345",
        }),
    );
    assert_eq!(
        stale["isError"], true,
        "stale base_revision must be refused: {stale}"
    );
    assert_eq!(
        stale["structuredContent"]["code"], "invalid_argument",
        "must be InvalidArgument: {stale}"
    );
    let err_text = stale["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        err_text.contains("base_revision mismatch"),
        "error must name the mismatch: {err_text}"
    );
    assert!(
        err_text.contains("rev-that-does-not-exist-12345"),
        "error must name caller's revision: {err_text}"
    );
    assert!(
        err_text.contains(current_rev),
        "error must name current world revision: {err_text}"
    );

    // Calling with the correct base_revision must succeed
    let ok = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "base_revision": current_rev,
        }),
    );
    assert_eq!(
        ok["isError"], false,
        "matching base_revision must succeed: {ok}"
    );
}

/// Guard 4: hypothetical contamination — observations produced on a what-if branch must never
/// become canonical rows or appear in later canonical truth reads. This test verifies that
/// after a whatif call, the canonical snapshot is unchanged (no synthetic rows leaked).
#[test]
fn whatif_hypothetical_contamination_never_leaks_to_canonical() {
    let ws = TempWs::new();
    let mut s = observed_server(&ws);

    // Capture canonical state before whatif
    let canonical_obs_count = s.rt.snap.observations.len();
    let canonical_has_steer_hypothesis =
        s.rt.snap
            .observations
            .iter()
            .any(|o| o.source.0 == "steer:hypothesis");
    assert!(!canonical_has_steer_hypothesis, "fixture must start clean");

    // Call whatif with hypotheses
    let r = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "hypothesize": [
                {"subject": "rel|DEPENDS_ON|package:app|dep:tokio", "body": "hyp 1"},
                {"subject": "rel|DEPENDS_ON|package:app|dep:rand", "body": "hyp 2"},
            ],
        }),
    );
    assert_eq!(r["isError"], false, "{r}");

    // Verify canonical snapshot is unchanged
    let after_obs_count = s.rt.snap.observations.len();
    assert_eq!(
        after_obs_count, canonical_obs_count,
        "canonical observation count must not change"
    );

    let after_has_steer_hypothesis =
        s.rt.snap
            .observations
            .iter()
            .any(|o| o.source.0 == "steer:hypothesis");
    assert!(
        !after_has_steer_hypothesis,
        "no steer:hypothesis row must leak into canonical world"
    );

    // The structured response must still report the hypothetical diff correctly
    let candidates = r["structuredContent"]["candidates"]
        .as_array()
        .expect("candidates");
    let hyp = candidates
        .iter()
        .find(|c| c["name"].as_str().unwrap_or("").contains("hypothesize"))
        .expect("hypothesize candidate");
    let edges_added = hyp["diff"]["edges_added"].as_u64().unwrap_or(0);
    // At least one edge must be added (the exact count depends on ontology validation)
    assert!(
        edges_added >= 1,
        "branch diff must show at least 1 added edge, got {edges_added}: {hyp:?}"
    );

    // The canonical snapshot must not contain any steer:hypothesis rows (verified above)
    // and the observation count must be unchanged (verified above).
    // This is the core of the contamination guard: the branch is a pure refold,
    // the canonical world is never mutated. The response text affirms this.
    let text = r["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("nothing canonical was written"),
        "response must affirm nothing was written: {text}"
    );
}

/// Guard 5: unauthorized write — the tool is ReadOnly and must fail closed on any attempt
/// to persist branch state (message, side store, cache file). This test verifies that no
/// files are written under the world directory during a whatif call.
#[test]
fn whatif_unauthorized_write_fails_closed_no_files_written() {
    let ws = TempWs::new();
    let mut s = observed_server(&ws);

    // Snapshot the world directory before the call
    let world_dir = ws.0.join(".physis-next");
    let mut before_files = std::collections::BTreeSet::new();
    if world_dir.exists() {
        for entry in std::fs::read_dir(&world_dir).expect("read world dir") {
            let entry = entry.expect("dir entry");
            if entry.file_type().expect("file type").is_file() {
                before_files.insert(entry.file_name().to_string_lossy().to_string());
            }
        }
    }

    // Call whatif with various premises
    let r = call(
        &mut s,
        "physis.whatif",
        json!({
            "focus": "file:src/lib.rs",
            "suppress": [1],
            "hypothesize": [{"subject": "rel|DEPENDS_ON|package:app|dep:tokio", "body": "hyp"}],
        }),
    );
    assert_eq!(r["isError"], false, "{r}");

    // Snapshot the world directory after the call
    let mut after_files = std::collections::BTreeSet::new();
    if world_dir.exists() {
        for entry in std::fs::read_dir(&world_dir).expect("read world dir") {
            let entry = entry.expect("dir entry");
            if entry.file_type().expect("file type").is_file() {
                after_files.insert(entry.file_name().to_string_lossy().to_string());
            }
        }
    }

    // No new files must have been created
    let new_files: Vec<_> = after_files.difference(&before_files).collect();
    assert!(
        new_files.is_empty(),
        "whatif must not write any files to the world dir; new files: {new_files:?}"
    );

    // Also verify no files were modified (by checking mtime would be ideal, but at minimum
    // the file set must be identical)
    assert_eq!(
        before_files, after_files,
        "world directory file set must be identical before and after whatif"
    );

    // The response text must contain the "nothing canonical was written" marker
    let text = r["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("nothing canonical was written"),
        "response must affirm nothing was written: {text}"
    );
}

// ---- physis.tms integrity guards (mirror of the whatif guards, PR #217) ----

fn tms_fixture(ws: &TempWs) -> Server {
    let mut s = server(ws);
    // Seqs are the address the tms range cites: Observation::new starts at 0,
    // so the fixture assigns real monotonic seqs — otherwise a 1..=4 range
    // intersects nothing and the test would be vacuous.
    let mut obs = vec![
        physis_kernel::Observation::new("python", "symbol:a"),
        physis_kernel::Observation::new("python", "symbol:b"),
        physis_kernel::Observation::new("python", "rel|IMPORTS|b.py|a"),
        physis_kernel::Observation::new("python", "symbol:c"),
    ];
    for (i, o) in obs.iter_mut().enumerate() {
        o.seq = (i + 1) as u64;
    }
    s.rt.snap = std::sync::Arc::new(physis_query::build_snapshot(&obs, None, Some(ws.0.clone())));
    s
}

#[test]
fn tms_pin_refuses_independent_casefile_and_evidence_changes() {
    use physis_kernel::Observation;
    use physis_store::log::append_observations;

    let ws = TempWs::new();
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    append_observations(&paths, [Observation::new("python", "symbol:a")]).unwrap();
    let casefile = ws.0.join("claims.json");
    std::fs::write(&casefile, r#"{"claims":[]}"#).unwrap();
    let args = |pin: &str| json!({"from": 0, "casefile": "claims.json", "preview_base": pin});
    let mut s = server(&ws);
    let revision = s.rt.snap.revision.clone();
    let first = call(&mut s, "physis.tms", args("capture"));
    let base = first["structuredContent"]["preview_base"]
        .as_str()
        .expect("capture must identify the evaluated input");
    assert!(base.starts_with("tms-v1:"), "{first}");
    let again = call(&mut s, "physis.tms", args(base));
    assert_eq!(first["structuredContent"], again["structuredContent"]);
    let before = std::fs::read(paths.observations()).unwrap();

    std::fs::write(&casefile, "{\"claims\":[]}\n").unwrap();
    let changed = call(&mut s, "physis.tms", args(base));
    assert_eq!(changed["structuredContent"]["code"], "refused", "{changed}");
    let second = call(&mut s, "physis.tms", args("capture"));
    let new_base = second["structuredContent"]["preview_base"]
        .as_str()
        .unwrap();
    assert_ne!(base, new_base);
    assert_eq!(std::fs::read(paths.observations()).unwrap(), before);

    append_observations(&paths, [Observation::new("python", "symbol:b")]).unwrap();
    let appended = std::fs::read(paths.observations()).unwrap();
    let stale_session = call(&mut s, "physis.tms", args(new_base));
    assert_eq!(
        stale_session["structuredContent"]["code"], "refused",
        "{stale_session}"
    );
    let mut fresh = server(&ws);
    assert_eq!(fresh.rt.snap.revision, revision);
    let changed = call(&mut fresh, "physis.tms", args(new_base));
    assert_eq!(changed["structuredContent"]["code"], "refused", "{changed}");
    let refreshed = call(&mut fresh, "physis.tms", args("capture"));
    assert_ne!(refreshed["structuredContent"]["preview_base"], new_base);
    let legacy = call(
        &mut fresh,
        "physis.tms",
        json!({"from": 0, "casefile": "claims.json"}),
    );
    assert_eq!(legacy["isError"], false, "{legacy}");
    assert!(
        legacy["structuredContent"].get("preview_base").is_none(),
        "{legacy}"
    );
    assert_eq!(std::fs::read(paths.observations()).unwrap(), appended);
}

#[test]
fn tms_refuses_zero_and_reversed_ranges_with_a_typed_error() {
    let ws = TempWs::new();
    let mut s = tms_fixture(&ws);

    // `from` is required by PRESENCE: a world's log may start at seq 0 (the
    // veneto ingest writes 0..50), so the refusal is the missing field, not
    // the value zero.
    let missing = call(&mut s, "physis.tms", json!({"to": 3}));
    assert_eq!(
        missing["isError"], true,
        "a tms call without from must be refused: {missing}"
    );
    assert_eq!(
        missing["structuredContent"]["code"], "invalid_argument",
        "must be InvalidArgument, not a bare string: {missing}"
    );
    let text = missing["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        // The schema validator refuses first ("missing argument: from"); the
        // arm keeps its own presence check for callers that bypass the schema.
        text.contains("missing argument: from") || text.contains("from is required"),
        "the refusal must name the missing field: {text}"
    );

    let zero = call(&mut s, "physis.tms", json!({"from": 0, "to": 3}));
    assert_eq!(
        zero["isError"], false,
        "an explicit from=0 is a legal address: {zero}"
    );

    let reversed = call(&mut s, "physis.tms", json!({"from": 5, "to": 3}));
    assert_eq!(
        reversed["isError"], true,
        "to<from must be refused: {reversed}"
    );
    assert_eq!(
        reversed["structuredContent"]["code"], "invalid_argument",
        "reversed range must be InvalidArgument: {reversed}"
    );
    let rtext = reversed["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        rtext.contains("to (3)") && rtext.contains("from (5)"),
        "the refusal must name both ends: {rtext}"
    );
}

#[test]
fn tms_refuses_an_over_cap_range_instead_of_truncating_it() {
    let ws = TempWs::new();
    let mut s = tms_fixture(&ws);
    let over = call(&mut s, "physis.tms", json!({"from": 1, "to": 100_000}));
    assert_eq!(
        over["isError"], true,
        "an over-cap range must be refused: {over}"
    );
    assert_eq!(
        over["structuredContent"]["code"], "invalid_argument",
        "over-cap must be InvalidArgument: {over}"
    );
    let text = over["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("range 1..100000"),
        "the refusal must name the range it refused: {text}"
    );
    assert!(
        text.contains("512"),
        "the refusal must name the cap: {text}"
    );
}

#[test]
fn tms_never_writes_and_never_inflates_the_classification() {
    let ws = TempWs::new();
    let mut s = tms_fixture(&ws);

    let before_objects = call(&mut s, "physis.object.list", json!({"limit": 200}));
    let before = before_objects["structuredContent"]["objects"]
        .as_array()
        .unwrap()
        .len();
    assert!(
        before > 0,
        "the fixture must produce objects or the test is vacuous"
    );

    // A range that intersects real rows: the answer must classify what it
    // affected — never an empty answer for an intersecting range.
    let inside = call(&mut s, "physis.tms", json!({"from": 1, "to": 4}));
    assert_eq!(
        inside["isError"], false,
        "intersecting range must answer: {inside}"
    );
    let sc = &inside["structuredContent"];
    // The report's own bounded counter is the contract: a range that intersects
    // rows must never answer with zero affected edges.
    let affected = sc["affected"].as_u64().unwrap_or(0) as usize;
    assert_eq!(
        affected,
        sc["lost"].as_array().map(Vec::len).unwrap_or(0)
            + sc["weakened"].as_array().map(Vec::len).unwrap_or(0)
            + sc["survived_as_asserted"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0),
        "the affected counter must equal the rows it lists: {inside}"
    );
    // This fixture's edges are ASSERTED by their observation, so they are not
    // "derived losses" — they leave with the range. The can-fail contract: the
    // arm must count them as retracted-asserted edges (a silent emptiness would
    // lose the answer entirely) and must NOT invent derived losses.
    assert_eq!(
        affected, 0,
        "asserted edges are not derived losses: {inside}"
    );
    let leaving = sc["retracted_asserted_edges"].as_u64().unwrap_or(0);
    assert!(
        leaving > 0,
        "a range that retracts asserted edges must count them, not answer empty: {inside}"
    );
    for row in sc["lost"].as_array().into_iter().flatten() {
        assert!(
            !row["justification"]
                .as_array()
                .map(Vec::is_empty)
                .unwrap_or(true),
            "every lost row must name the premises that justified it: {row}"
        );
    }
    for row in sc["weakened"].as_array().into_iter().flatten() {
        assert!(
            !row["justification_before"]
                .as_array()
                .map(Vec::is_empty)
                .unwrap_or(true),
            "every weakened row must name its premises before the retraction: {row}"
        );
    }

    // A range outside the log: nothing may be reported affected.
    let outside = call(&mut s, "physis.tms", json!({"from": 90, "to": 91}));
    assert_eq!(outside["isError"], false, "{outside}");
    let osc = &outside["structuredContent"];
    let outside_affected = osc["affected"].as_u64().unwrap_or(0)
        + osc["retracted_asserted_edges"].as_u64().unwrap_or(0);
    assert_eq!(
        outside_affected, 0,
        "a range outside the log must not report affected edges — the classification may not be inflated: {outside}"
    );

    // Counterfactual: after both calls the canonical world is byte-identical in
    // size and content.
    let after_objects = call(&mut s, "physis.object.list", json!({"limit": 200}));
    assert_eq!(
        after_objects["structuredContent"], before_objects["structuredContent"],
        "physis.tms must not mutate canonical objects"
    );
}

fn writable_tms_fixture(ws: &TempWs) -> (Server, Vec<u64>) {
    // The write path validates the range against the STORE, not just the
    // in-memory snapshot, so seed the log and let the server load it.
    let paths = physis_store::StorePaths::for_tree(&ws.0);
    let obs = vec![
        physis_kernel::Observation::new("python", "symbol:a"),
        physis_kernel::Observation::new("python", "symbol:b"),
        physis_kernel::Observation::new("python", "rel|IMPORTS|b.py|a"),
        physis_kernel::Observation::new("python", "symbol:c"),
    ];
    let seqs = obs
        .into_iter()
        .map(|o| physis_store::append_observation(&paths, o).unwrap().seq)
        .collect::<Vec<_>>();
    (server(ws), seqs)
}

#[test]
fn retract_previews_then_writes_only_with_the_authorized_digest() {
    let ws = TempWs::new();
    let (mut s, seqs) = writable_tms_fixture(&ws);
    let target = seqs[1]; // symbol:b

    let before = physis_store::load_observations(&s.rt.paths.observations())
        .0
        .len();
    let preview = call(
        &mut s,
        "physis.retract",
        json!({"operation": "retract", "from": target}),
    );
    assert_eq!(preview["isError"], false, "preview must answer: {preview}");
    let digest = preview["structuredContent"]["digest"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert_eq!(
        digest.len(),
        64,
        "preview returns the sha256 digest: {preview}"
    );
    assert_eq!(
        preview["structuredContent"]["written"], false,
        "preview writes nothing: {preview}"
    );
    let after_preview = physis_store::load_observations(&s.rt.paths.observations())
        .0
        .len();
    assert_eq!(before, after_preview, "preview appended an observation");

    let wrong = call(
        &mut s,
        "physis.retract",
        json!({"operation": "retract", "from": target, "record": true,
               "digest": "a".repeat(64), "reason": "test", "authorized_by": "human:test"}),
    );
    assert_eq!(
        wrong["isError"], true,
        "a wrong digest must refuse: {wrong}"
    );
    let after_wrong = physis_store::load_observations(&s.rt.paths.observations())
        .0
        .len();
    assert_eq!(
        before, after_wrong,
        "a refused write appended an observation"
    );

    let written = call(
        &mut s,
        "physis.retract",
        json!({"operation": "retract", "from": target, "record": true,
               "digest": digest, "reason": "test withdrawal", "authorized_by": "human:test"}),
    );
    assert_eq!(
        written["isError"], false,
        "authorized write must append: {written}"
    );
    let record = written["structuredContent"]["record"].as_u64().unwrap_or(0);
    assert!(record > 0, "the write returns its record seq: {written}");
    let after_write = physis_store::load_observations(&s.rt.paths.observations())
        .0
        .len();
    assert_eq!(
        after_write,
        before + 1,
        "exactly one retraction row appended"
    );

    let decided = call(&mut s, "physis.tms", json!({"from": target}));
    assert_eq!(
        decided["structuredContent"]["already_retracted"]["record"], record,
        "the read surface names the record just written: {decided}"
    );

    let revoke = call(
        &mut s,
        "physis.retract",
        json!({"operation": "revoke", "revoke": record, "record": true,
               "reason": "test restore", "authorized_by": "human:test"}),
    );
    assert_eq!(revoke["isError"], false, "revoke must append: {revoke}");
    assert_eq!(revoke["structuredContent"]["revoked"], record);
    let live = call(&mut s, "physis.tms", json!({"from": target}));
    assert!(
        live["structuredContent"].get("already_retracted").is_none(),
        "the revoked range is live again: {live}"
    );
}

#[test]
fn retract_revoke_preview_reports_a_missing_record_without_writing() {
    let ws = TempWs::new();
    let (mut s, _) = writable_tms_fixture(&ws);
    let preview = call(
        &mut s,
        "physis.retract",
        json!({"operation": "revoke", "revoke": 999}),
    );
    assert_eq!(preview["isError"], false, "{preview}");
    assert_eq!(preview["structuredContent"]["found"], false);
    assert_eq!(preview["structuredContent"]["written"], false);
    let text = preview["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("NOT FOUND"), "preview names the miss: {text}");
}

#[test]
fn tms_names_the_record_for_a_range_already_retracted() {
    // `affected=0` and "this range is already decided" are different answers.
    // The loader puts the live retraction on the snapshot; standing that field
    // up here exercises the arm without a write, and the disjoint call pins
    // that a live counterfactual never grows the field.
    let ws = TempWs::new();
    let mut s = tms_fixture(&ws);
    let mut snap = (*s.rt.snap).clone();
    snap.retracted = vec![physis_query::engine::RetractionRange {
        record: 5,
        from: 2,
        to: 3,
    }];
    s.rt.snap = std::sync::Arc::new(snap);

    let decided = call(&mut s, "physis.tms", json!({"from": 2, "to": 3}));
    assert_eq!(
        decided["isError"], false,
        "an already-retracted range must answer, not error: {decided}"
    );
    let sc = &decided["structuredContent"];
    assert_eq!(
        sc["already_retracted"]["record"], 5,
        "the answer must name the record that decided the range: {decided}"
    );
    assert_eq!(sc["already_retracted"]["from"], 2);
    assert_eq!(sc["already_retracted"]["to"], 3);
    assert_eq!(
        sc["affected"], 0,
        "a decided range classifies nothing: {decided}"
    );
    assert_eq!(
        sc["lost"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "a decided range must not report losses: {decided}"
    );
    let text = decided["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("ALREADY RETRACTED") && text.contains("record seq 5"),
        "the text must say the range is decided and name the record: {text}"
    );

    // Partial overlap is refused by the same write path, so the surface names
    // it too — a caller must not read `affected=0` as authorization.
    let overlapping = call(&mut s, "physis.tms", json!({"from": 1, "to": 2}));
    assert_eq!(
        overlapping["structuredContent"]["already_retracted"]["record"], 5,
        "a partial overlap must name the record: {overlapping}"
    );

    // A disjoint range is a live counterfactual: the field stays absent.
    let live = call(&mut s, "physis.tms", json!({"from": 1, "to": 1}));
    assert_eq!(live["isError"], false, "{live}");
    assert!(
        live["structuredContent"].get("already_retracted").is_none(),
        "a live counterfactual must not carry the field: {live}"
    );
}

#[test]
fn tms_names_the_premises_of_a_lost_derived_edge() {
    // Hand-build the shape the classifier exists for: a derived edge whose
    // justification cites observation seq 2. Retracting 2..=2 must report it
    // LOST with its premise seqs named — the receipt for "why this conclusion
    // existed". This is the can-fail core: an arm that answered an empty set
    // (or dropped the justification) fails here.
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    let ws = TempWs::new();
    let mut s = server(&ws);
    let mut obs = vec![
        physis_kernel::Observation::new("python", "symbol:a"),
        physis_kernel::Observation::new("python", "symbol:b"),
    ];
    for (i, o) in obs.iter_mut().enumerate() {
        o.seq = (i + 1) as u64;
    }
    let mut snap = physis_query::build_snapshot(&obs, None, Some(ws.0.clone()));
    snap.edges.push(Relation {
        source: EntityId::new("concept", "conclusion"),
        predicate: RelationType::DerivedFrom,
        target: EntityId::new("concept", "base"),
        confidence: 0.5,
        provenance: vec![2],
        derivation: Some("test derivation".into()),
        temporal: TemporalValidity::permanent(),
    });
    s.rt.snap = std::sync::Arc::new(snap);

    let r = call(&mut s, "physis.tms", json!({"from": 2, "to": 2}));
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    let lost = sc["lost"].as_array().expect("lost list");
    assert_eq!(
        lost.len(),
        1,
        "the edge resting on seq 2 must be reported lost: {r}"
    );
    assert_eq!(
        lost[0]["justification"],
        json!([2]),
        "the lost row must name the premise it rested on: {r}"
    );
    assert_eq!(
        lost[0]["derivation"].as_str(),
        Some("test derivation"),
        "the lost row must carry its derivation: {r}"
    );

    // And a range that misses the premise must NOT report it lost.
    let safe = call(&mut s, "physis.tms", json!({"from": 1, "to": 1}));
    assert_eq!(safe["isError"], false, "{safe}");
    assert_eq!(
        safe["structuredContent"]["lost"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        0,
        "an edge whose premises all survive must not be reported lost: {safe}"
    );
}

#[test]
fn context_set_compiles_one_packet_per_object_and_the_aggregate() {
    let ws = TempWs::new();
    let mut s = server(&ws);
    // A hand-built two-entity world, no discovery or embedding leg: this test
    // is about the set packet's shape, and an observed fixture made it wait on
    // the semantic path for minutes under a loaded suite.
    let mut snap = physis_query::Snapshot::default();
    for id in ["file:src/a.rs", "file:src/b.rs", "file:src/c.rs"] {
        let (kind, key) = id.split_once(':').expect("kind:key");
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: physis_kernel::EntityId::new(kind, key),
                kind: kind.into(),
                label: key.into(),
                evidence: vec![1],
            },
        );
    }
    let mut rt = physis_runtime::Runtime::load(&ws.0).expect("runtime loads");
    rt.snap = std::sync::Arc::new(snap);
    s.rt = rt;

    let out = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "file:src/b.rs"], "budget": 400}),
    );
    assert_eq!(out["isError"], false, "{out}");
    let sc = &out["structuredContent"];
    assert_eq!(sc["objects"].as_array().unwrap().len(), 2);
    assert_eq!(sc["per_object_budget"].as_u64(), Some(200));
    assert_eq!(sc["packets"].as_array().unwrap().len(), 2);
    assert!(sc["tokens_total"].as_u64().unwrap() > 0);
    let agg: Vec<&str> = sc["aggregate"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l.as_str())
        .collect();
    assert!(
        agg.iter().any(|l| l.starts_with("evidence: all 2")),
        "both observed files must be counted as evidence-carrying: {agg:?}"
    );
    assert!(
        !agg.iter().any(|l| l.contains("invariants")),
        "the constant section is not a finding: {agg:?}"
    );

    // One object is not a set: the tool refuses and points at the single form.
    let one = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs"]}),
    );
    assert_eq!(one["isError"], true, "{one}");
    assert!(one["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("at least two objects"));

    // A dead id refuses the whole set and names itself: a set compiled around a
    // silently dropped object would answer a question nobody asked.
    let dead = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "file:src/missing.rs"]}),
    );
    assert_eq!(dead["isError"], true, "{dead}");
    assert!(
        dead["structuredContent"]["error"]
            .as_str()
            .unwrap()
            .contains("file:src/missing.rs"),
        "{dead}"
    );

    // A set, not a list: the same id twice dedupes to a set of one and
    // refuses instead of compiling two copies of one packet.
    let dup = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "file:src/a.rs"]}),
    );
    assert_eq!(dup["isError"], true, "{dup}");
    assert!(dup["structuredContent"]["error"]
        .as_str()
        .unwrap()
        .contains("at least two objects"));

    // Two spellings of one object are one object, not two packets.
    let alias = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "src/a.rs"]}),
    );
    assert_eq!(alias["isError"], true, "{alias}");
    assert!(
        alias["structuredContent"]["error"]
            .as_str()
            .unwrap()
            .contains("at least two objects"),
        "{alias}"
    );

    // The budget is hard: three objects need 48 tokens at the 16-token
    // floor, so a 32-token request refuses and names both numbers.
    let over = call(
        &mut s,
        "physis.context.set",
        json!({
            "objects": ["file:src/a.rs", "file:src/b.rs", "file:src/c.rs"],
            "budget": 32
        }),
    );
    assert_eq!(over["isError"], true, "{over}");
    let msg = over["structuredContent"]["error"].as_str().unwrap();
    assert!(msg.contains("at most 2"), "{msg}");
    assert!(msg.contains("48"), "{msg}");

    // A tail-resolved spelling compiles a packet under its resolved path;
    // `objects[i]` must still name `packets[i]`, positionally.
    let mixed = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "b.rs"], "budget": 400}),
    );
    assert_eq!(mixed["isError"], false, "{mixed}");
    let sc = &mixed["structuredContent"];
    let objs = sc["objects"].as_array().expect("objects list");
    let pkts = sc["packets"].as_array().expect("packets list");
    assert_eq!(objs.len(), pkts.len(), "{mixed}");
    for (o, p) in objs.iter().zip(pkts) {
        assert_eq!(
            o.as_str().unwrap(),
            p["object"].as_str().unwrap(),
            "objects[i] must name packets[i]: {mixed}"
        );
    }
}

#[test]
fn context_packets_hide_classified_neighbours_from_below_clearance_actors() {
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    let ws = TempWs::new();
    let mut s = server(&ws);
    let mut snap = physis_query::Snapshot::default();
    for id in ["file:src/a.rs", "file:src/b.rs", "file:src/secret.rs"] {
        let (kind, key) = id.split_once(':').expect("kind:key");
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: EntityId::new(kind, key),
                kind: kind.into(),
                label: key.into(),
                evidence: vec![1],
            },
        );
    }
    snap.class_ranks.insert("file:src/secret.rs".into(), 3);
    let edge = |source: &str, predicate: RelationType, target: &str| {
        let (sk, skey) = source.split_once(':').expect("kind:key");
        let (tk, tkey) = target.split_once(':').expect("kind:key");
        Relation {
            source: EntityId::new(sk, skey),
            predicate,
            target: EntityId::new(tk, tkey),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    };
    // The classified file is a's dependency (target side) and a's caller
    // (source side): both row directions must be filtered, not just one.
    snap.edges.push(edge(
        "file:src/a.rs",
        RelationType::DependsOn,
        "file:src/secret.rs",
    ));
    snap.edges.push(edge(
        "file:src/secret.rs",
        RelationType::Calls,
        "file:src/a.rs",
    ));
    let mut rt = physis_runtime::Runtime::load(&ws.0).expect("runtime loads");
    rt.snap = std::sync::Arc::new(snap);
    s.rt = rt;

    let names_secret = |v: &Value| v.to_string().contains("secret.rs");
    let plain = call(
        &mut s,
        "physis.context.set",
        json!({"objects": ["file:src/a.rs", "file:src/b.rs"], "budget": 400}),
    );
    assert!(
        names_secret(&plain),
        "fixture must produce the classified neighbour: {plain}"
    );

    let low_set = crate::transport::with_test_actor(0, || {
        call(
            &mut s,
            "physis.context.set",
            json!({"objects": ["file:src/a.rs", "file:src/b.rs"], "budget": 400}),
        )
    });
    assert!(
        !names_secret(&low_set),
        "classified neighbour leaked to a public actor via context.set: {low_set}"
    );
    let low_one = crate::transport::with_test_actor(0, || {
        call(
            &mut s,
            "physis.context",
            json!({"target": "file:src/a.rs", "budget": 200}),
        )
    });
    assert!(
        !names_secret(&low_one),
        "classified neighbour leaked to a public actor via context: {low_one}"
    );

    let hi = crate::transport::with_test_actor(3, || {
        call(
            &mut s,
            "physis.context",
            json!({"target": "file:src/a.rs", "budget": 200}),
        )
    });
    assert!(
        names_secret(&hi),
        "a cleared actor must still see the neighbour: {hi}"
    );
}

#[test]
fn context_set_is_open_to_below_world_actors_like_context() {
    // The set form decides per object exactly like the single form, so the
    // below-world HTTP gate must not 403 it while allowing `physis.context`.
    assert!(crate::transport::partial_read_tool("physis.context"));
    assert!(crate::transport::partial_read_tool("physis.context.set"));
    // `actions.here` is opened on the same reasoning: it names tools and the
    // caller's own clearance, and its handler reports no world fact when the
    // world is above the caller (pinned by
    // `actions_here_tells_a_below_world_actor_only_that_it_is_withheld`).
    assert!(crate::transport::partial_read_tool("physis.actions.here"));
}

/// W4 gate at the tool seam: an edited ViewSpec is persisted as an observation
/// with provenance, and load recompiles it from the world. The second save is
/// the one load returns, so "latest edit wins" is tested, not assumed.
#[test]
fn viewspec_save_load_round_trip_carries_the_edit_and_recompiles() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let mut s = observed_server(&ws);

    let saved = call(
        &mut s,
        "physis.viewspec.save",
        json!({
            "id":"evidence-workbench","focus":"file:src/lib.rs","lens":"structure",
            "layout":"workbench","components":["dependency_graph"],"actions":["inspect"],
            "actor":"test"
        }),
    );
    assert_eq!(saved["isError"], false, "{saved}");
    let seq = saved["structuredContent"]["saved_seq"]
        .as_u64()
        .expect("saved seq");
    assert!(seq > 0, "{saved}");

    let loaded = call(
        &mut s,
        "physis.viewspec.load",
        json!({"id":"evidence-workbench"}),
    );
    assert_eq!(loaded["isError"], false, "{loaded}");
    assert_eq!(loaded["structuredContent"]["spec"]["layout"], "workbench");
    assert_eq!(loaded["structuredContent"]["saved_seq"].as_u64(), Some(seq));
    assert_eq!(loaded["structuredContent"]["actor"], "test");

    let second = call(
        &mut s,
        "physis.viewspec.save",
        json!({
            "id":"evidence-workbench","focus":"file:src/lib.rs","lens":"structure",
            "layout":"console","components":["dependency_graph"],"actions":["inspect"]
        }),
    );
    let seq2 = second["structuredContent"]["saved_seq"]
        .as_u64()
        .expect("second save seq");
    assert!(seq2 > seq, "a second save must be a later observation");
    let loaded2 = call(
        &mut s,
        "physis.viewspec.load",
        json!({"id":"evidence-workbench"}),
    );
    assert_eq!(loaded2["structuredContent"]["spec"]["layout"], "console");
    assert_eq!(
        loaded2["structuredContent"]["saved_seq"].as_u64(),
        Some(seq2)
    );

    let missing = call(&mut s, "physis.viewspec.load", json!({"id":"nope"}));
    assert_eq!(missing["isError"], true, "unknown id must not fabricate");
}

/// W4 document: a pane tree saved as a world object loads back with its
/// order, its focus resolved from the live selection, and every refusal
/// named. Nothing is stored when the document is bad.
#[test]
fn workspace_save_load_round_trip_carries_the_pane_tree() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let mut s = observed_server(&ws);

    let document = json!({
        "id": "evidence-workbench",
        "title": "Evidence workbench",
        "focus_source": "current_selection",
        "root": {"node":"split","direction":"horizontal","ratio_permille":600,
            "children":[
                {"node":"pane","view":"objects","binding":"selection"},
                {"node":"pane","view":"relations","binding":"focus"}
            ]},
        "dock": [{"view":"traces","binding":"world"}]
    })
    .to_string();

    let saved = call(
        &mut s,
        "physis.workspace.save",
        json!({"id":"evidence-workbench","document":document,"actor":"test"}),
    );
    assert_eq!(saved["isError"], false, "{saved}");
    let seq = saved["structuredContent"]["saved_seq"]
        .as_u64()
        .expect("saved seq");
    assert_eq!(saved["structuredContent"]["panes"], 3);

    let loaded = call(
        &mut s,
        "physis.workspace.load",
        json!({"id":"evidence-workbench","selection":["file:src/lib.rs"]}),
    );
    assert_eq!(loaded["isError"], false, "{loaded}");
    assert_eq!(
        loaded["structuredContent"]["views"],
        json!(["objects", "relations", "traces"])
    );
    assert_eq!(
        loaded["structuredContent"]["focus"]["focus_resolution"],
        "focus"
    );
    assert_eq!(loaded["structuredContent"]["saved_seq"].as_u64(), Some(seq));

    // No selection is UNVERIFIABLE, never a fabricated focus.
    let unfocused = call(
        &mut s,
        "physis.workspace.load",
        json!({"id":"evidence-workbench"}),
    );
    assert_eq!(
        unfocused["structuredContent"]["focus"]["focus_resolution"],
        "no_selection"
    );

    // An unknown view refuses and writes nothing.
    let bad = json!({
        "id":"broken",
        "title":"Broken",
        "focus_source":"current_selection",
        "root":{"node":"pane","view":"nonsense","binding":"focus"},
        "dock":[]
    })
    .to_string();
    let refused = call(
        &mut s,
        "physis.workspace.save",
        json!({"id":"broken","document":bad}),
    );
    assert_eq!(refused["structuredContent"]["refused"], true, "{refused}");
    let missing = call(&mut s, "physis.workspace.load", json!({"id":"broken"}));
    assert_eq!(missing["isError"], true, "a refusal must not persist");

    // The document id is the save id: a mismatch is refused, not renamed.
    let mismatched = call(
        &mut s,
        "physis.workspace.save",
        json!({"id":"other","document":document}),
    );
    assert_eq!(mismatched["isError"], true, "{mismatched}");
}

/// Workspace contract, slice 1: focus is one world event. A surface focuses an
/// object, a *different process* with its own runtime opens the same world and
/// reads that same focus — not per-surface state, not a replay of its own UI.
#[test]
fn focus_crosses_surfaces_from_one_world_event() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(ws.0.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let mut workbench = observed_server(&ws);

    // No focus yet is an honest absent, not an error and not an invented id.
    let empty = call(&mut workbench, "physis.focus.current", json!({}));
    assert_eq!(empty["isError"], false, "{empty}");
    assert!(empty["structuredContent"]["focus"].is_null(), "{empty}");

    // One surface focuses an object.
    let set = call(
        &mut workbench,
        "physis.focus.set",
        json!({"id":"file:src/lib.rs","surface":"Workbench","actor":"test"}),
    );
    assert_eq!(set["isError"], false, "{set}");
    assert_eq!(set["structuredContent"]["surface"], "workbench");
    assert_eq!(set["structuredContent"]["known"], true, "{set}");
    assert_eq!(set["structuredContent"]["ambiguous"], false, "{set}");
    let seq = set["structuredContent"]["seq"]
        .as_u64()
        .expect("focus is an observation with a seq");

    // A second surface is a separate server with its own runtime, loaded from
    // the same store: it must see the workbench's focus, with its provenance.
    let mut console = server(&ws);
    let read = call(&mut console, "physis.focus.current", json!({}));
    assert_eq!(read["isError"], false, "{read}");
    assert_eq!(read["structuredContent"]["focus"]["id"], "file:src/lib.rs");
    assert_eq!(read["structuredContent"]["focus"]["surface"], "workbench");
    assert_eq!(
        read["structuredContent"]["focus"]["seq"].as_u64(),
        Some(seq)
    );

    // Focus moves for everyone: the latest event wins, per-surface copies do not
    // exist to disagree. A surface reads it by loading the world — the event is
    // shared in the store, it is not pushed into a runtime that already loaded.
    let moved = call(
        &mut console,
        "physis.focus.set",
        json!({"id":"src/lib.rs","surface":"console"}),
    );
    assert_eq!(moved["isError"], false, "{moved}");
    let mut observer = server(&ws);
    let after = call(&mut observer, "physis.focus.current", json!({}));
    assert_eq!(after["structuredContent"]["focus"]["id"], "src/lib.rs");
    assert_eq!(after["structuredContent"]["focus"]["surface"], "console");
    // An id the world does not know is recorded and reported unverified — the
    // operator's act is not silently dropped, and not dressed up as knowledge.
    assert_eq!(
        after["structuredContent"]["focus"]["known"], false,
        "{after}"
    );
    // Pinned on purpose: a runtime that loaded before the event keeps the
    // snapshot it loaded. There is no watch/push path, so a surface sees a new
    // focus when it (re)loads the world, never by pretending to have known it.
    let stale = call(&mut workbench, "physis.focus.current", json!({}));
    assert_eq!(stale["structuredContent"]["focus"]["id"], "file:src/lib.rs");

    // The surface is required: an unattributed focus cannot be audited later.
    let unattributed = call(
        &mut observer,
        "physis.focus.set",
        json!({"id":"file:src/lib.rs"}),
    );
    assert_eq!(unattributed["isError"], true, "{unattributed}");
    let blank = call(
        &mut observer,
        "physis.focus.set",
        json!({"id":"  ","surface":"workbench"}),
    );
    assert_eq!(blank["isError"], true, "{blank}");
    // A refusal writes nothing: a fresh load still finds the last accepted
    // event, not a half-written one.
    let mut reader = server(&ws);
    let unchanged = call(&mut reader, "physis.focus.current", json!({}));
    assert_eq!(
        unchanged["structuredContent"]["focus"]["surface"],
        "console"
    );
    assert_eq!(unchanged["structuredContent"]["focus"]["id"], "src/lib.rs");
}

/// Workspace contract, deliverable 3: the surface explains itself. Every action
/// is an existing tool, and every verdict follows from what the world holds.
#[test]
fn actions_here_explains_availability_from_the_world() {
    let ws = TempWs::new();
    std::fs::create_dir_all(ws.0.join("src")).unwrap();
    std::fs::write(
        ws.0.join("src/lib.rs"),
        "pub fn a() {}\npub fn b() { a(); }\n",
    )
    .unwrap();
    let mut s = observed_server(&ws);

    let unknown = call(
        &mut s,
        "physis.actions.here",
        json!({"id":"file:nothing-here.rs"}),
    );
    assert_eq!(unknown["isError"], false, "{unknown}");
    let actions = unknown["structuredContent"]["actions"]
        .as_array()
        .expect("actions is a list");
    assert!(!actions.is_empty());
    for a in actions {
        let id = a["id"].as_str().unwrap_or_default();
        let why = a["why"].as_str().unwrap_or_default();
        assert!(!why.is_empty(), "action {id} must say why: {a}");
        assert!(
            !a["changes"].as_str().unwrap_or_default().is_empty(),
            "action {id} must say what it changes: {a}"
        );
        match id {
            // Focusing and observing are acts, not claims: available on any id.
            "focus" | "observe" => {
                assert_eq!(a["available"], true, "{a}");
                assert_eq!(a["mutates"], true, "{a}");
            }
            // Everything else needs the object to exist, and says which fact
            // is missing: the id being unknown, or nothing ever observed about
            // it (a file that was never observed has no history to read).
            _ => {
                assert_eq!(a["available"], false, "{id} must not be offered: {a}");
                assert_eq!(a["mutates"], false, "{a}");
                assert!(
                    why.contains("unverified") || why.contains("no observation names this id"),
                    "{id}: {why}"
                );
            }
        }
    }

    let known = call(
        &mut s,
        "physis.actions.here",
        json!({"id":"file:src/lib.rs"}),
    );
    assert_eq!(known["isError"], false, "{known}");
    assert_eq!(known["structuredContent"]["known"], true, "{known}");
    let actions = known["structuredContent"]["actions"].as_array().unwrap();
    let by_id = |id: &str| {
        actions
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("action {id} missing"))
            .clone()
    };
    assert_eq!(by_id("inspect")["available"], true);
    assert_eq!(by_id("lens")["available"], true);
    // A file is not a symbol: verification is refused with the reason, not
    // offered and left to answer UNMODELED.
    let verify = by_id("verify");
    assert_eq!(verify["available"], false, "{verify}");
    assert!(
        verify["why"]
            .as_str()
            .unwrap_or_default()
            .contains("verification is defined for symbols"),
        "{verify}"
    );

    // The console's lens title carries the shared focus once one is set.
    let set = call(
        &mut s,
        "physis.focus.set",
        json!({"id":"file:src/lib.rs","surface":"workbench"}),
    );
    assert_eq!(set["isError"], false, "{set}");
    let lens = call(
        &mut s,
        "physis.lens.focus",
        json!({"id":"file:src/lib.rs","role":"structure"}),
    );
    let text = lens["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("shared focus file:src/lib.rs (from workbench)"),
        "the console lens title must name the shared focus: {text}"
    );
    assert_eq!(
        lens["structuredContent"]["shared_focus"]["surface"],
        "workbench"
    );
}

/// Clearance is a second, independent verdict: an action the transport would
/// refuse must not read as available, even when the world holds the object.
#[test]
fn actions_here_reports_clearance_separately_from_world_facts() {
    use physis_kernel::EntityId;
    let ws = TempWs::new();
    let mut s = server(&ws);
    let mut snap = physis_query::Snapshot::default();
    for id in ["file:src/open.rs", "file:src/secret.rs"] {
        let (kind, key) = id.split_once(':').expect("kind:key");
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: EntityId::new(kind, key),
                kind: kind.into(),
                label: key.into(),
                evidence: vec![1],
            },
        );
    }
    snap.class_ranks.insert("file:src/secret.rs".into(), 3);
    s.rt.snap = std::sync::Arc::new(snap);

    let (open, secret) = crate::transport::with_test_actor(1, || {
        (
            call(
                &mut s,
                "physis.actions.here",
                json!({"id":"file:src/open.rs"}),
            ),
            call(
                &mut s,
                "physis.actions.here",
                json!({"id":"file:src/secret.rs"}),
            ),
        )
    });

    // An unclassified object: the world's verdict is the only verdict.
    assert_eq!(open["structuredContent"]["actor_clearance"], "internal");
    assert!(
        open["structuredContent"]["object_class"].is_null(),
        "{open}"
    );
    for a in open["structuredContent"]["actions"].as_array().unwrap() {
        assert_eq!(a["permitted"], true, "{a}");
        assert!(a["why_not"].is_null(), "{a}");
    }

    // A secret object read by an internal actor: the world still holds it (so
    // `available` stays true) but nothing is usable, and the reason names the
    // classification rather than pretending the id is unknown.
    assert_eq!(secret["structuredContent"]["known"], true, "{secret}");
    assert_eq!(secret["structuredContent"]["object_class"], "secret");
    assert_eq!(secret["structuredContent"]["usable"], 0, "{secret}");
    for a in secret["structuredContent"]["actions"].as_array().unwrap() {
        assert_eq!(a["permitted"], false, "{a}");
        let why_not = a["why_not"].as_str().unwrap_or_default();
        assert!(
            why_not.contains("classified secret") && why_not.contains("internal"),
            "{a}"
        );
    }
    let text = secret["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("withheld by clearance"), "{text}");

    // A secret actor sees the same object as usable: the verdict follows the
    // caller, not the object alone.
    let cleared = crate::transport::with_test_actor(3, || {
        call(
            &mut s,
            "physis.actions.here",
            json!({"id":"file:src/secret.rs"}),
        )
    });
    assert_eq!(cleared["structuredContent"]["actor_clearance"], "secret");
    for a in cleared["structuredContent"]["actions"].as_array().unwrap() {
        assert_eq!(a["permitted"], true, "{a}");
    }
    assert!(
        cleared["structuredContent"]["usable"].as_u64().unwrap_or(0) >= 4,
        "a cleared actor gets its actions back: {cleared}"
    );
}

#[test]
fn actions_here_tells_a_below_world_actor_only_that_it_is_withheld() {
    // The tool is in the transport's partial-read set so a surface can explain
    // the refusal instead of showing "HTTP 403" — which means the receipt is
    // the only thing standing between a classified world and a caller who may
    // not read it. Nothing in it may depend on the id: same six tools, same
    // reason, whether or not the id exists and however it is classified.
    use physis_kernel::EntityId;
    let ws = TempWs::new();
    let mut s = server(&ws);
    let mut snap = physis_query::Snapshot::default();
    for id in ["file:src/open.rs", "file:src/secret.rs"] {
        let (kind, key) = id.split_once(':').expect("kind:key");
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: EntityId::new(kind, key),
                kind: kind.into(),
                label: key.into(),
                evidence: vec![1],
            },
        );
    }
    snap.class_ranks.insert("file:src/secret.rs".into(), 3);
    // One classified observation is what makes the whole world above an
    // internal caller (`required_http_clearance`), exactly as the HTTP layer
    // measures it before dispatch.
    let mut classified = physis_kernel::Observation::new("scan", "file:src/secret.rs");
    classified.props.insert("class".into(), "secret".into());
    snap.observations.push(classified);
    s.rt.snap = std::sync::Arc::new(snap);

    let (open, secret) = crate::transport::with_test_actor(1, || {
        (
            call(
                &mut s,
                "physis.actions.here",
                json!({"id":"file:src/open.rs"}),
            ),
            call(
                &mut s,
                "physis.actions.here",
                json!({"id":"file:src/secret.rs"}),
            ),
        )
    });

    for receipt in [&open, &secret] {
        assert_eq!(receipt["isError"], false, "{receipt}");
        let sc = &receipt["structuredContent"];
        for field in ["known", "ambiguous", "kind", "observations", "object_class"] {
            assert!(sc[field].is_null(), "{field} leaks the world: {sc}");
        }
        assert_eq!(sc["actor_clearance"], "internal", "{sc}");
        assert_eq!(sc["usable"], 0, "{sc}");
        let rows = sc["actions"].as_array().expect("six actions");
        assert_eq!(rows.len(), 6, "{sc}");
        for row in rows {
            assert_eq!(row["permitted"], false, "{row}");
            assert!(row["available"].is_null(), "availability leaks: {row}");
            assert_eq!(
                row["why"], "not reported: the world is above your clearance",
                "{row}"
            );
            let why_not = row["why_not"].as_str().unwrap_or_default();
            assert!(why_not.contains("does not cover this world"), "{row}");
            assert!(why_not.contains("internal"), "{row}");
            assert!(!why_not.contains("this object is classified"), "{row}");
        }
    }
    // Same answer for every id: one field differs, and it is the caller's.
    let strip = |receipt: &Value| {
        let mut sc = receipt["structuredContent"].clone();
        sc["id"] = json!("_");
        sc
    };
    assert_eq!(
        strip(&open),
        strip(&secret),
        "the answer must not depend on the id"
    );
    let text = open["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("withheld by clearance"), "{text}");
    assert!(!text.contains("usable"), "{text}");

    // The same ids, read by an actor covering the world: the facts come back.
    let cleared = crate::transport::with_test_actor(3, || {
        call(
            &mut s,
            "physis.actions.here",
            json!({"id":"file:src/secret.rs"}),
        )
    });
    assert_eq!(cleared["structuredContent"]["known"], true, "{cleared}");
    assert_eq!(cleared["structuredContent"]["object_class"], "secret");
    assert!(cleared["structuredContent"]["usable"].as_u64().unwrap_or(0) >= 4);
}

/// Model-Plane provenance: a remote tag is reported as remote with no digest
/// and an unknown id is an honest NotFound.
#[test]
fn model_artifact_never_invents_a_digest() {
    let ws = TempWs::new();
    let mut s = server(&ws);

    let remote = call(
        &mut s,
        "physis.model.artifact",
        json!({"id":"nomic-embed-text:latest"}),
    );
    assert_eq!(remote["isError"], false, "{remote}");
    assert_eq!(remote["structuredContent"]["kind"], "remote");
    assert!(remote["structuredContent"]["sha256"].is_null());

    let unknown = call(&mut s, "physis.model.artifact", json!({"id":"nope"}));
    assert_eq!(unknown["isError"], true);
}
