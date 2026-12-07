//! Integration: `physis serve --relate-store <path>` — an explicit projection.
//!
//! The default home is `<store>/relate/world.rl`. An operator may export the
//! projection elsewhere and point the serve process at that file; the tool must
//! then read THAT store, take its manifest from the sidecar beside it, and
//! refuse (never fall back) when the configured store is missing. Absent the
//! override the default path is unchanged — `relate_query.rs` still pins that.

use physis_config::env::MapEnv;
use physis_runtime::Runtime;

/// A fixture tree, its own store, and a directory outside that store for the
/// projection the override names.
struct Fixture {
    tree: tempfile::TempDir,
    store: tempfile::TempDir,
    export: tempfile::TempDir,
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
            export: tempfile::tempdir().unwrap(),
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

    /// The projection file the override will name.
    fn override_store(&self) -> std::path::PathBuf {
        self.export.path().join("elsewhere").join("world.rl")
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

/// Write the projection (and its sidecar) into `dir` exactly as
/// `export-relate --serve` does.
fn export_into(rt: &Runtime, dir: &std::path::Path) -> u64 {
    let (script, report) =
        physis_cli::export_relate::export_relate(&rt.snap, &Default::default()).unwrap();
    let exported_at = rt.snap.observations.last().map(|o| o.seq).unwrap_or(0);
    std::fs::create_dir_all(dir).unwrap();
    physis_cli::export_relate::write_serve_projection(&script, &report, exported_at, None, dir)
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
fn a_configured_store_outside_the_world_is_the_store_that_answers() {
    let fixture = Fixture::new("relate-store-override");
    let env = fixture.env();
    let rt = observe(&fixture, &env);

    // The default home holds nothing; every row below can only come from the
    // configured path.
    let store_path = fixture.override_store();
    let exported_at = export_into(&rt, store_path.parent().unwrap());
    assert!(exported_at > 0, "the fixture world has observations");
    assert!(
        !fixture.store.path().join("relate/world.rl").exists(),
        "the default home must stay empty so the answer can only come from the override"
    );

    let mut server = physis_mcp::Server::load_with_env(fixture.root(), &env)
        .unwrap()
        .with_options(physis_mcp::ToolOptions {
            relate_store: Some(store_path.clone()),
        });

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
        "the fixture files answer from the configured store: {structured}"
    );
    assert_eq!(
        structured["projection"]["path"],
        serde_json::json!(store_path.display().to_string()),
        "the manifest names the configured path, not the default: {structured}"
    );
    assert_eq!(
        structured["projection"]["exported_at_seq"], exported_at,
        "the manifest is the sidecar beside the configured store: {structured}"
    );
    assert!(
        structured["projection"]["nodes"].as_u64().unwrap_or(0) >= 2,
        "the sidecar's own counts travel: {structured}"
    );
    assert_eq!(structured["stale_by_seqs"], 0, "{structured}");

    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains(&store_path.display().to_string()),
        "the text line names the configured store: {text}"
    );
}

#[test]
fn a_configured_store_that_is_missing_refuses_instead_of_falling_back() {
    let fixture = Fixture::new("relate-store-missing");
    let env = fixture.env();
    let rt = observe(&fixture, &env);

    // A perfectly good projection exists at the DEFAULT home. The flag names a
    // different, absent file: the tool must refuse rather than quietly answer
    // from the default — that would be a different world state than asked for.
    export_into(&rt, &fixture.store.path().join("relate"));
    let missing = fixture.override_store();
    assert!(!missing.exists());

    let mut server = physis_mcp::Server::load_with_env(fixture.root(), &env)
        .unwrap()
        .with_options(physis_mcp::ToolOptions {
            relate_store: Some(missing.clone()),
        });

    let result = call(
        &mut server,
        "physis.relate_query",
        serde_json::json!({"query": "MATCH (n) RETURN n"}),
    );
    assert_eq!(result["isError"], true, "{result}");
    let structured = &result["structuredContent"];
    assert_eq!(structured["code"], "refused", "{structured}");
    let message = structured["error"].as_str().unwrap_or_default();
    assert!(
        message.contains(&missing.display().to_string()),
        "the refusal names the configured path: {message}"
    );
    assert!(
        message.contains("export-relate --serve"),
        "the refusal names the fix: {message}"
    );
}
