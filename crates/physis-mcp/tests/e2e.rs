//! End-to-end MCP integration tests against the real `physis serve --stdio`
//! binary.
//!
//! The in-crate `tests.rs` drives `Server::handle` directly, which is fast and
//! precise but cannot catch anything that only breaks across the process
//! boundary: a broken NDJSON frame, a surface tier that does not reach the
//! spawned binary, an env var that is not actually read at startup, or a
//! response whose shape a real client would mis-parse.
//!
//! These tests spawn the binary and speak the protocol, so they are the ones
//! that would catch a regression in transport, wiring, or the published
//! contract.
//!
//! They are `#[ignore]`d by default because they need a built binary, matching
//! the repo convention for tests that spawn processes. Run them with:
//!
//! ```text
//! cargo test -p physis-mcp --test e2e -- --ignored
//! ```

use std::io::BufRead;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

/// Path to the `physis` CLI binary, preferring an explicit override so a test
/// run can point at a specific build.
fn physis_bin() -> PathBuf {
    if let Ok(p) = std::env::var("PHYSIS_BIN") {
        return PathBuf::from(p);
    }
    // `CARGO_BIN_EXE_*` is not set for non-bin targets, so walk up from this
    // crate to the workspace target dir the same way the server itself does.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut dir = manifest;
    for _ in 0..4 {
        for profile in ["debug", "release"] {
            let cand = dir.join("target").join(profile).join("physis");
            if cand.exists() {
                return cand;
            }
        }
        if !dir.pop() {
            break;
        }
    }
    panic!("physis binary not found; run `cargo build -p physis-cli` or set PHYSIS_BIN");
}

/// Drive one stdio session: feed `requests` (raw JSON lines), return the parsed
/// responses in order.
fn session(root: &PathBuf, surface: Option<&str>, requests: &[Value]) -> Vec<Value> {
    let mut cmd = Command::new(physis_bin());
    cmd.arg("serve")
        .arg("--stdio")
        .arg("--path")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match surface {
        Some(s) => {
            cmd.env("PHYSIS_MCP_SURFACE", s);
        }
        None => {
            cmd.env_remove("PHYSIS_MCP_SURFACE");
        }
    }
    let mut child = cmd.spawn().expect("physis serve starts");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for r in requests {
            writeln!(stdin, "{r}").expect("write request");
        }
    }
    let out = child.wait_with_output().expect("server exits");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("each line must be valid JSON"))
        .collect()
}

/// A small workspace with one source file.
fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("physis-mcp-e2e-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
    dir
}

fn result_of(v: &Value) -> &Value {
    v.get("result")
        .unwrap_or_else(|| panic!("expected a result, got {v}"))
}

fn structured(v: &Value) -> &Value {
    result_of(v)
        .get("structuredContent")
        .unwrap_or_else(|| panic!("expected structuredContent, got {v}"))
}

fn call(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
           "params":{"name":name,"arguments":args}})
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn semantic_dependencies_revise_across_real_stdio_sessions() {
    let ws = fixture("semantic-stdio");
    std::fs::write(
        ws.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let file = ws.join("src/lib.rs");
    let observe = || {
        let result = Command::new(physis_bin())
            .arg("observe")
            .arg(&ws)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "observe failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let query = || {
        let out = session(
            &ws,
            None,
            &[call(
                "physis.semantic.transitive_closure",
                json!({
                    "source":"symbol:src/lib.rs::a", "target":"symbol:src/lib.rs::c"
                }),
            )],
        );
        assert_eq!(out.len(), 1);
        structured(&out[0]).clone()
    };
    std::fs::write(
        &file,
        "pub fn a() { b(); d(); }\npub fn b() { c(); }\npub fn d() { c(); }\npub fn c() {}\n",
    )
    .unwrap();
    observe();
    let first = query();
    assert_eq!(
        first["derived"][0]["explanation"]["justifications"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!first["derived"][0]["explanation"]["evidence"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(first["projection"]["source_edge_triples_preserved"], true);
    let track = || {
        let out = session(
            &ws,
            None,
            &[call(
                "physis.semantic.track",
                json!({"source":"symbol:src/lib.rs::a"}),
            )],
        );
        assert_eq!(out.len(), 1);
        structured(&out[0]).clone()
    };
    let tracked = track();
    assert_eq!(tracked["tracking"]["previous_checkpoint_status"], "absent");
    let restored = track();
    assert_eq!(
        restored["tracking"]["previous_checkpoint_status"],
        "validated"
    );
    assert_eq!(restored["tracking"]["reused"], true);
    std::fs::write(
        &file,
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() { c(); }\npub fn c() {}\n",
    )
    .unwrap();
    observe();
    let second = query();
    assert_eq!(
        second["derived"][0]["explanation"]["justifications"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_ne!(
        first["observation_watermark"],
        second["observation_watermark"]
    );
    std::fs::write(
        &file,
        "pub fn a() { b(); d(); }\npub fn b() {}\npub fn d() {}\npub fn c() {}\n",
    )
    .unwrap();
    observe();
    assert_eq!(query()["derived"], json!([]));
    let changed = track();
    assert_eq!(changed["tracking"]["reused"], false);
    assert!(changed["tracking"]["retracted"]
        .as_array()
        .unwrap()
        .contains(&json!("symbol:src/lib.rs::c")));
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn semantic_requests_reject_missing_source() {
    let ws = fixture("semantic-missing-source");
    let out = session(
        &ws,
        None,
        &[
            call("physis.semantic.transitive_closure", json!({"target":"x"})),
            call("physis.semantic.transitive_closure", json!({"source":" "})),
            call("physis.semantic.track", json!({})),
        ],
    );
    assert_eq!(out.len(), 3);
    for response in out {
        assert_eq!(result_of(&response)["isError"], true, "{response}");
    }
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn handshake_negotiates_and_reports_honest_capabilities() {
    let ws = fixture("handshake");
    let out = session(
        &ws,
        None,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        ],
    );
    // 2 responses: the notification is silent, as the protocol requires.
    assert_eq!(out.len(), 2, "notifications must produce no response");

    let init = result_of(&out[0]);
    assert_eq!(init["protocolVersion"], "2025-06-18");
    let caps = &init["capabilities"];
    // Advertised capabilities must match what is implemented. A client that
    // trusts these will call `resources/subscribe` and get -32601 if we lie.
    assert_eq!(caps["resources"]["subscribe"], json!(false));
    assert_eq!(caps["tools"]["listChanged"], json!(false));

    let tools = &result_of(&out[1])["tools"];
    assert!(tools.is_array());
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn surface_tier_is_read_from_the_environment_at_startup() {
    let ws = fixture("surface");
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});

    let full = session(&ws, None, std::slice::from_ref(&list));
    let full_tools = result_of(&full[0])["tools"].as_array().unwrap();

    let core = session(&ws, Some("core"), std::slice::from_ref(&list));
    let core_tools = result_of(&core[0])["tools"].as_array().unwrap();

    // The tier must actually reach the spawned process, not just the in-process
    // code path the unit tests exercise.
    assert_eq!(result_of(&core[0])["surface"], "core");
    assert!(
        core_tools.len() < full_tools.len(),
        "core ({} tools) must be narrower than full ({} tools)",
        core_tools.len(),
        full_tools.len()
    );
    for t in core_tools {
        assert!(
            full_tools.iter().any(|f| f["name"] == t["name"]),
            "core tool {} is not in the full catalogue",
            t["name"]
        );
    }

    // An area tier is the mid-point that makes progressive disclosure useful.
    let area = session(&ws, Some("area:find"), &[list]);
    let area_tools = result_of(&area[0])["tools"].as_array().unwrap();
    assert_eq!(result_of(&area[0])["surface"], "area");
    assert!(
        area_tools.len() > core_tools.len() && area_tools.len() < full_tools.len(),
        "area:find ({} tools) must sit between core ({}) and full ({})",
        area_tools.len(),
        core_tools.len(),
        full_tools.len()
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn an_agent_on_the_core_surface_can_page_in_whatever_it_needs() {
    // The whole justification for the tiered surface: capability is reachable
    // at runtime, so a narrow default never removes functionality.
    let ws = fixture("pagein");
    let out = session(
        &ws,
        Some("core"),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            call("physis.describe", json!({})),
            call("physis.describe", json!({"area":"find"})),
            call("physis.describe", json!({"name":"physis.read"})),
        ],
    );
    // 1 list + 3 describes.
    assert_eq!(out.len(), 4);

    let areas = structured(&out[1]);
    let rows = areas["rows"].as_array().expect("the area index");
    assert!(!rows.is_empty());
    assert!(rows
        .iter()
        .all(|a| a["area"].is_string() && a["tools"].is_u64()));

    let area_tools = structured(&out[2]);
    let area_rows = area_tools["rows"].as_array().expect("area rows");
    assert!(!area_rows.is_empty());
    assert!(area_rows.iter().all(|t| t["inputSchema"].is_object()));

    let one = structured(&out[3]);
    assert_eq!(one["name"], "physis.read");
    assert!(one["inputSchema"].is_object());
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn memory_capture_feeds_deterministically_observed_decisions() {
    // The end-to-end thesis in one test: an interaction is captured as a
    // transition, persisted, and then read back by the deterministic decision
    // path — with no model anywhere in the loop.
    let ws = fixture("loop");
    let mut reqs = vec![json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})];
    for _ in 0..3 {
        reqs.push(call(
            "physis.remember",
            json!({"text":"restarted k3s","outcome":"success","actor":"e2e",
                   "transition":{"action":"restart","state_before":"stopped",
                                 "state_after":"running","outcome":"success"}}),
        ));
    }
    reqs.push(call(
        "physis.decide",
        json!({"state":"stopped","question":"k3s is down, what now?",
               "options":["restart|restart k3s","redeploy|redeploy k3s"]}),
    ));
    reqs.push(call("physis.intelligence", json!({})));

    let out = session(&ws, Some("core"), &reqs);
    // 1 list + 3 remembers + decide + intelligence.
    assert_eq!(out.len(), 6);

    // Each remember appended its transition observation.
    for r in &out[1..4] {
        let sc = structured(r);
        assert!(
            sc["transition_seq"].as_u64().is_some(),
            "every transition must be persisted: {sc}"
        );
        assert_eq!(sc["certified"], json!(false), "evidence is never certified");
    }

    // The decision reads that evidence back and selects on it.
    let d = structured(&out[4]);
    assert_eq!(d["decision"]["selected"], "restart");
    assert_eq!(d["decision"]["confidence"], 1.0);
    assert_eq!(d["escalated"], json!(false));
    assert!(
        d["decision"]["backend"]
            .as_str()
            .unwrap()
            .starts_with("deterministic:"),
        "the decision path must not be a model"
    );
    let probs = d["candidates"].as_array().expect("candidate probabilities");
    let restart_p = probs
        .iter()
        .find_map(|row| {
            let id = row.get(0)?.as_str()?;
            let p = row.get(1)?.as_f64()?;
            (id == "restart").then_some(p)
        })
        .expect("restart is a candidate");
    assert!(restart_p > 0.0, "prior evidence must raise the probability");

    // Telemetry observed the decision.
    let t = &structured(&out[5])["telemetry"];
    assert_eq!(t["available"], json!(true));
    assert!(t["counters"]["decisions"].as_u64().unwrap() >= 1);
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn native_surface_trims_the_catalogue_without_losing_structure() {
    // The measured claim: a client with its own read_file/grep/glob needs a
    // smaller physis catalogue, but must keep every tool the host cannot
    // replace. This asserts both halves over the real wire.
    let ws = fixture("native");
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});

    let full = session(&ws, None, std::slice::from_ref(&list));
    let full_bytes = serde_json::to_string(result_of(&full[0])).unwrap().len();

    let native = session(&ws, Some("native"), std::slice::from_ref(&list));
    let native_result = result_of(&native[0]);
    assert_eq!(native_result["surface"], "native");
    let native_names: Vec<String> = native_result["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    let native_bytes = serde_json::to_string(native_result).unwrap().len();

    // Real savings, not a rounding artifact.
    assert!(
        native_bytes < full_bytes,
        "native ({} B) must be smaller than full ({} B)",
        native_bytes,
        full_bytes
    );

    // Text/filesystem duplicates are gone.
    for dup in [
        "physis.read",
        "physis.find",
        "physis.pack",
        "physis.object.list",
    ] {
        assert!(
            !native_names.contains(&dup.to_string()),
            "{dup} duplicates a host tool and must be off the native surface"
        );
    }
    // The structural API is intact.
    for essential in [
        "physis.search",
        "physis.object.get",
        "physis.object.relations",
        "physis.delta.affected",
        "physis.changes",
        "physis.diagnose",
        "physis.decide",
        "physis.guide",
        "physis.describe",
    ] {
        assert!(
            native_names.contains(&essential.to_string()),
            "{essential} has no host equivalent and must stay"
        );
    }

    // A held-back tool is still callable on the native surface.
    let read = session(
        &ws,
        Some("native"),
        &[call("physis.read", json!({"path":"src/lib.rs"}))],
    );
    assert_eq!(result_of(&read[0])["isError"], json!(false));
    assert!(structured(&read[0])["content"].is_string());

    // And one describe call brings a whole held-back area back.
    let paged = session(
        &ws,
        Some("native"),
        &[call("physis.describe", json!({"area":"ops"}))],
    );
    let ops = structured(&paged[0])["rows"].as_array().unwrap().len();
    assert!(ops > 0, "the held-back ops area must still be reachable");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn guide_tells_the_agent_which_tool_to_use() {
    let ws = fixture("guide");
    // Ask twice: the first guide call is the session's first call, so the
    // second one can report a budget that includes it.
    let out = session(
        &ws,
        Some("native"),
        &[
            call("physis.guide", json!({})),
            call("physis.guide", json!({})),
        ],
    );
    let sc = structured(&out[1]);
    // S17: the guide carries this session's budget (calls, bytes, top tool).
    let budget = &sc["session_budget"];
    assert!(budget.is_object(), "the guide must carry a session budget");
    assert!(
        budget["calls"].as_u64().unwrap_or(0) >= 1,
        "the session's own call counts: {budget}"
    );
    assert!(budget["text_bytes"].as_u64().is_some(), "{budget}");
    assert!(budget["top_tool"].is_string(), "{budget}");
    let rows = sc["rows"].as_array().expect("routing rows");
    assert!(rows.len() >= 8);
    // Reading text is routed away from physis; id resolution is routed to it.
    let table: Vec<String> = rows
        .iter()
        .map(|r| {
            format!(
                "{} => {}",
                r["need"].as_str().unwrap_or(""),
                r["use"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert!(
        table
            .iter()
            .any(|r| r.contains("read a file") && r.contains("read_file")),
        "read must route to the host tool: {table:?}"
    );
    assert!(
        table
            .iter()
            .any(|r| r.contains("canonical id") && r.contains("physis.search")),
        "id resolution must route to physis: {table:?}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn errors_are_machine_classifiable_across_the_wire() {
    // A client parses `structuredContent`; it does not read prose. The
    // not_found / invalid_argument split has to survive the transport.
    let ws = fixture("errors");
    let out = session(
        &ws,
        Some("core"),
        &[
            call("physis.object.get", json!({"id":"file:nope.rs"})),
            call("physis.decide", json!({"state":"x","options":[]})),
            call("physis.nope", json!({})),
        ],
    );
    assert_eq!(out.len(), 3);

    let notfound = structured(&out[0]);
    assert_eq!(notfound["code"], "not_found");
    assert_eq!(notfound["retryable"], json!(false));
    assert!(
        notfound["hint"].is_string(),
        "recovery hints must be structured"
    );

    let invalid = structured(&out[1]);
    assert_eq!(invalid["code"], "invalid_argument");

    // An unknown tool must not serialize the whole catalogue into the error.
    let unknown = structured(&out[2]);
    assert_eq!(unknown["code"], "not_found");
    let err = unknown["error"].as_str().unwrap();
    assert!(
        err.len() < 200,
        "unknown-tool error must stay small, got {err}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn ranged_read_reaches_the_back_of_a_file_in_one_call() {
    let dir = std::env::temp_dir().join("physis-mcp-e2e-ranged");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let body: String = (1..=200).map(|i| format!("line {i}\n")).collect();
    std::fs::write(dir.join("src/big.rs"), body).unwrap();

    let out = session(
        &dir,
        Some("core"),
        &[call(
            "physis.read",
            json!({"path":"src/big.rs","offset":190,"limit":20}),
        )],
    );
    let sc = structured(&out[0]);
    let content = sc["content"].as_str().unwrap();
    assert!(content.contains("line 190"), "got: {content}");
    assert!(content.contains("line 200"));
    assert!(!content.contains("line 189"));
    assert_eq!(sc["window"]["total_lines"], 200);
    assert!(sc["continuation"].is_string());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One persistent stdio session: the AUD-09 contract is about a
/// single `physis serve --stdio` process seeing its own writes,
/// so the driver is interactive (request -> response -> next
/// request), not write-all-then-read. Notification lines carry
/// no `id` and are skipped, so a tool that queues one cannot
/// desynchronise the loop.
struct Wire {
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    next_id: u64,
}

impl Wire {
    fn spawn(root: &PathBuf) -> (Self, Child) {
        let mut cmd = Command::new(physis_bin());
        cmd.arg("serve")
            .arg("--stdio")
            .arg("--path")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd.env_remove("PHYSIS_MCP_SURFACE");
        let mut child = cmd.spawn().expect("physis serve starts");
        let wire = Wire {
            stdin: child.stdin.take().expect("stdin"),
            stdout: std::io::BufReader::new(child.stdout.take().expect("stdout")),
            next_id: 0,
        };
        (wire, child)
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(self.stdin, "{req}")
            .and_then(|_| self.stdin.flush())
            .expect("write request");
        loop {
            let mut line = String::new();
            self.stdout
                .read_line(&mut line)
                .expect("read response line");
            assert!(
                !line.is_empty(),
                "server closed before responding to {method}"
            );
            let v: Value = serde_json::from_str(line.trim()).expect("each line is valid JSON");
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                return v;
            }
            // A notification (no id) is not a response; keep reading.
        }
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.rpc("tools/call", json!({"name": name, "arguments": args}))
    }

    /// A notification: sent, never answered. Writing it is fire
    /// and forget, exactly as the protocol requires.
    fn rpc_raw_notification(&mut self, method: &str) {
        let req = json!({"jsonrpc":"2.0","method":method,"params":{}});
        writeln!(self.stdin, "{req}")
            .and_then(|_| self.stdin.flush())
            .expect("write notification");
    }
}

/// AUD-09: the native agent loop over ONE persistent stdio
/// session. A single process observes, the canonical write
/// (physis.object.write) adds a symbol, a re-observe IN THE SAME
/// SESSION refreshes the world, and the search that follows —
/// same process, no restart — finds the new symbol. The
/// physis.changes cursor must also advance past the pre-edit
/// position and carry the write observation, and
/// physis.delta.affected must expose the AUD-08 paging shape
/// (page + may_call_candidates).
#[test]
#[ignore = "spawns the physis binary; run with --ignored"]
fn aud09_native_loop_refresh_and_cursor_in_one_session() {
    let ws = fixture("aud09");
    let (mut wire, mut child) = Wire::spawn(&ws);

    // A real client initializes first.
    let init = wire.rpc("initialize", json!({}));
    assert_eq!(result_of(&init)["protocolVersion"], "2025-06-18");
    wire.rpc_raw_notification("notifications/initialized");

    // Step 1: observe the tree over the wire.
    let r = wire.call("physis.observe", json!({}));
    assert_eq!(result_of(&r)["isError"], json!(false), "{r}");

    // The pre-edit cursor position.
    let r = wire.call("physis.changes", json!({"since_seq": 0}));
    let pre_seq = result_of(&r)["structuredContent"]["highest_seq"]
        .as_u64()
        .expect("highest_seq");

    // Step 1 (cont.): exact-id resolution.
    let r = wire.call("physis.search", json!({"q": "alpha"}));
    let hits = &result_of(&r)["structuredContent"]["hits"];
    assert_eq!(hits[0]["object_id"], "symbol:src/lib.rs::alpha", "{r}");

    // Step 3: the canonical write path — the only write path.
    let r = wire.call(
        "physis.object.write",
        json!({"id": "file:src/lib.rs",
               "content": "pub fn alpha() {}\npub fn beta() {}\n"}),
    );
    assert_eq!(result_of(&r)["isError"], json!(false), "{r}");
    let receipt = &result_of(&r)["structuredContent"];
    assert!(
        receipt["added_symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "beta"),
        "the write receipt must report the added symbol: {r}"
    );
    assert!(
        receipt["observations_added"].as_u64().unwrap() >= 1,
        "the canonical write must append observations: {r}"
    );

    // Step 5: re-observe IN THE SAME SESSION, then search in the
    // same process. The new symbol must be visible without a
    // restart — this is the exact regression AUD-09 guards.
    let r = wire.call("physis.observe", json!({}));
    assert_eq!(result_of(&r)["isError"], json!(false), "{r}");
    let r = wire.call("physis.search", json!({"q": "beta"}));
    let hits = &result_of(&r)["structuredContent"]["hits"];
    assert_eq!(
        hits[0]["object_id"], "symbol:src/lib.rs::beta",
        "the same-session search must find the symbol the write added: {r}"
    );

    // Step 6: the changes cursor advances past the pre-edit
    // position and carries the canonical write observation.
    let r = wire.call("physis.changes", json!({"since_seq": pre_seq}));
    let sc = &result_of(&r)["structuredContent"];
    let next_seq = sc["next_seq"].as_u64().expect("next_seq");
    assert!(
        next_seq > pre_seq,
        "the cursor must advance past the pre-edit position: {pre_seq} -> {next_seq}"
    );
    let rows = sc["rows"].as_array().unwrap();
    assert!(
        rows.iter().any(|row| {
            row["source"] == "world"
                && row["subject"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("write|src/lib.rs")
                && row["produced_by"] == "write_object"
        }),
        "the delta must carry the canonical write observation: {rows:?}"
    );

    // The AUD-08 impact shape over the wire: paged callers and
    // the separate MAY_CALL population.
    let r = wire.call(
        "physis.delta.affected",
        json!({"target": "symbol:src/lib.rs::alpha"}),
    );
    let sc = &result_of(&r)["structuredContent"];
    assert!(
        sc.get("page").is_some(),
        "delta.affected must carry `page`: {r}"
    );
    assert!(
        sc.get("may_call_candidates").is_some(),
        "delta.affected must expose `may_call_candidates` separately: {r}"
    );

    // Step 10: kernel invariants are not project tests, but they
    // must pass over the snapshot the loop just mutated.
    let r = wire.call("physis.test.run", json!({}));
    assert_eq!(
        result_of(&r)["structuredContent"]["passed"],
        json!(true),
        "{r}"
    );

    // Step 7: a truthful outcome note — reported evidence, never
    // certified truth.
    let r = wire.call(
        "physis.remember",
        json!({"text": "aud09 e2e: loop complete",
               "outcome": "success",
               "actor": "e2e"}),
    );
    let sc = &result_of(&r)["structuredContent"];
    assert_eq!(sc["outcome"], "success");
    assert_eq!(
        sc["certified"],
        json!(false),
        "an outcome note is never certified"
    );

    // Step 9: a write outside the session root is refused.
    let r = wire.call(
        "physis.object.write",
        json!({"id": "file:../escape.rs", "content": "nope"}),
    );
    assert_eq!(
        result_of(&r)["isError"],
        json!(true),
        "a write outside the session root must be refused: {r}"
    );

    // Clean shutdown: closing stdin ends the serve loop.
    drop(wire);
    let status = child.wait().expect("wait for the server");
    assert!(
        status.success(),
        "the server must exit cleanly on stdin EOF: {status}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}
