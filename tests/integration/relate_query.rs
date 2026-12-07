//! Integration: `physis.relate_query` — the exported Relate projection served
//! through the MCP tool path.
//!
//! The vertical slice is the one the spec names: observe a tree →
//! `export-relate --serve` (the exporter's own `write_serve_projection`, the
//! same call the CLI flag makes) → `Server::load` → ask the graph a question.
//! Every answer must carry its provenance, and a world that moved past the
//! export must say so instead of answering as if it were current.

use physis_config::env::MapEnv;
use physis_runtime::Runtime;

/// A fixture tree plus its own store: the server and the exporter must agree
/// on which world they are talking about, and neither may touch this repo's
/// store.
struct Fixture {
    tree: tempfile::TempDir,
    store: tempfile::TempDir,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let tree = tempfile::tempdir().unwrap_or_else(|_| panic!("tree {tag}"));
        std::fs::write(
            tree.path().join("invoice.txt"),
            "Invoice alpha\nEUR 18000\n",
        )
        .unwrap();
        std::fs::write(tree.path().join("notes.txt"), "notes for the visit\n").unwrap();
        Self {
            tree,
            store: tempfile::tempdir().unwrap(),
        }
    }

    fn root(&self) -> &std::path::Path {
        self.tree.path()
    }

    fn env(&self) -> MapEnv {
        MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            self.store.path().as_os_str().to_os_string(),
        )])
    }
}

fn observe(fixture: &Fixture, env: &MapEnv) -> Runtime {
    Runtime::observe_with_env(
        fixture.root(),
        &physis_discover::DiscoverConfig::default(),
        env,
    )
    .expect("observe the fixture")
    .0
}

/// Materialize the projection exactly as `export-relate --serve` does, at the
/// default home `<store>/relate/`.
fn export_serve(rt: &Runtime) -> u64 {
    let (script, report) =
        physis_cli::export_relate::export_relate(&rt.snap, &Default::default()).unwrap();
    let exported_at = rt.snap.observations.last().map(|o| o.seq).unwrap_or(0);
    physis_cli::export_relate::write_serve_projection(
        &script,
        &report,
        exported_at,
        None,
        &rt.paths.root.join("relate"),
    )
    .expect("write the serve projection");
    exported_at
}

fn call(
    server: &mut physis_mcp::Server,
    tool: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let resp = server
        .handle(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}
        }))
        .expect("tools/call answers");
    resp["result"].clone()
}

#[test]
fn the_tool_is_listed_and_a_match_answers_with_the_projection_manifest() {
    let fixture = Fixture::new("relate-answer");
    let env = fixture.env();
    let rt = observe(&fixture, &env);
    let exported_at = export_serve(&rt);
    assert!(exported_at > 0, "the fixture world has observations");

    let mut server = physis_mcp::Server::load_with_env(fixture.root(), &env).unwrap();

    // Listed: a client that never read this test can still discover it.
    let listed = server
        .handle(&serde_json::json!({
            "jsonrpc": "2.0", "id": 0, "method": "tools/list", "params": {}
        }))
        .expect("tools/list answers");
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "physis.relate_query"),
        "physis.relate_query must be listed"
    );

    let result = call(
        &mut server,
        "physis.relate_query",
        serde_json::json!({"query": "MATCH (n:FILE) RETURN n.name AS name ORDER BY name"}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let structured = &result["structuredContent"];

    assert_eq!(
        structured["columns"],
        serde_json::json!(["name"]),
        "{structured}"
    );
    assert_eq!(
        structured["rows"].as_array().expect("rows").len(),
        2,
        "the two fixture files answer: {structured}"
    );
    assert_eq!(structured["truncated"], false, "{structured}");
    assert_eq!(structured["stats"]["rows_returned"], 2, "{structured}");

    // The answer names the graph it came from: the export moment, its counts,
    // and that nothing has moved since.
    assert_eq!(
        structured["projection"]["exported_at_seq"], exported_at,
        "{structured}"
    );
    assert_eq!(
        structured["projection"]["path_filter"],
        serde_json::Value::Null
    );
    assert!(
        structured["projection"]["nodes"].as_u64().unwrap_or(0) >= 2,
        "the manifest carries the exporter's own node count: {structured}"
    );
    assert_eq!(structured["stale_by_seqs"], 0, "{structured}");
    let path = structured["projection"]["path"]
        .as_str()
        .unwrap_or_default();
    assert!(path.ends_with("relate/world.rl"), "{path}");

    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("relate projection") && text.contains("exported at seq"),
        "the text line names the provenance: {text}"
    );
}

#[test]
fn a_world_that_advanced_past_the_export_says_how_far() {
    let fixture = Fixture::new("relate-stale");
    let env = fixture.env();
    let rt = observe(&fixture, &env);
    let exported_at = export_serve(&rt);

    // The world moves on; the graph does not. Re-observe adds observations
    // past the export, so the next server knows the two disagree.
    std::fs::write(
        fixture.root().join("later.txt"),
        "a file the graph never saw\n",
    )
    .unwrap();
    let advanced = observe(&fixture, &env);
    let world_seq = advanced
        .snap
        .observations
        .last()
        .map(|o| o.seq)
        .unwrap_or(0);
    assert!(
        world_seq > exported_at,
        "the fixture must be able to go stale"
    );

    let mut server = physis_mcp::Server::load_with_env(fixture.root(), &env).unwrap();
    let result = call(
        &mut server,
        "physis.relate_query",
        serde_json::json!({"query": "MATCH (n:FILE) RETURN n.name AS name"}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let structured = &result["structuredContent"];
    let stale = structured["stale_by_seqs"].as_u64().expect("stale_by_seqs");
    assert!(
        stale >= 1,
        "staleness is reported, not hidden: {structured}"
    );
    assert_eq!(
        structured["projection"]["exported_at_seq"], exported_at,
        "the manifest still says when the graph was taken: {structured}"
    );
}

#[test]
fn no_projection_is_a_refusal_that_names_the_path() {
    let fixture = Fixture::new("relate-refusal");
    let env = fixture.env();
    let _rt = observe(&fixture, &env);

    let mut server = physis_mcp::Server::load_with_env(fixture.root(), &env).unwrap();
    let result = call(
        &mut server,
        "physis.relate_query",
        serde_json::json!({"query": "MATCH (n) RETURN n"}),
    );
    assert_eq!(result["isError"], true, "{result}");
    let structured = &result["structuredContent"];
    // The spec calls a missing store a refusal, not a silent empty result:
    // the code names that class, and the message names the path and fix.
    assert_eq!(structured["code"], "refused", "{structured}");
    let message = structured["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("world.rl"),
        "the refusal names the path: {message}"
    );
    assert!(
        message.contains("export-relate --serve"),
        "the refusal names the fix: {message}"
    );
}
