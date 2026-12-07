//! Stage 5 self-test: HUD modules snapshot renders the live registry.

fn observed_fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
    use physis_discover::{discover_tree, DiscoverConfig};
    use physis_store::StorePaths;

    let fixture = tempfile::tempdir().expect("create disposable HUD fixture");
    let root = fixture.path();
    for (rel, contents) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).expect("create fixture parent");
        std::fs::write(path, contents).expect("write fixture source");
    }

    let found = discover_tree(
        root,
        &DiscoverConfig {
            doc_comments: true,
            ..DiscoverConfig::default()
        },
    );
    assert!(!found.truncated, "fixture discovery must be complete");
    assert!(found.files > 0, "fixture must contain observed files");

    // Match the store Runtime::load will read in the child HUD process, without
    // changing this test process's environment or touching an operator store.
    let store = StorePaths::new(root.join(".physis-next"));
    store.ensure().expect("create fixture store");
    let pending = physis_query::ingest::pending_observations(
        &[],
        &found.observations,
        found.truncated,
        false,
    );
    assert!(
        !pending.is_empty(),
        "fixture scan must produce observations"
    );
    physis_store::append_observations(&store, pending).expect("record fixture observations");
    fixture
}

fn hud_snapshot(bin: &str, root: &std::path::Path, view: &str) -> std::process::Output {
    std::process::Command::new(bin)
        .arg("--snapshot")
        .arg(format!("--view={view}"))
        .arg("--path")
        .arg(root)
        // Runtime::load must resolve to the exact StorePaths populated by
        // observed_fixture, even if the test runner has a store override.
        .env("PHYSIS_STORE_DIR", root.join(".physis-next"))
        .output()
        .expect("physis-hud should run")
}

#[test]
fn hud_modules_snapshot_lists_registered_crates() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=modules")
        .arg("--path")
        .arg(".")
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success(),
        "hud snapshot failed (exit {}): {err}\n{txt}",
        out.status.code().unwrap_or(-1)
    );
    assert!(txt.contains("physis-kernel"), "missing kernel row: {txt}");
    assert!(txt.contains("physis-runtime"), "missing runtime row: {txt}");
}

#[test]
fn hud_graph_snapshot_renders_world_model() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=graph")
        .arg("--path")
        .arg(".")
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success(),
        "graph snapshot failed (exit {}): {err}\n{txt}",
        out.status.code().unwrap_or(-1)
    );
    assert!(txt.contains("world graph"), "missing header: {txt}");
    assert!(txt.contains("entities="), "missing entities count: {txt}");
    assert!(txt.contains("EDGES"), "missing edges section: {txt}");
    assert!(
        txt.contains("ADJACENCY (out)"),
        "missing adjacency section: {txt}"
    );
}

#[test]
fn hud_notebook_snapshot_renders_citation_prompt() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"hud-notebook-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "README.md",
            "# Physis fixture\n\nThis README records a physis notebook retrieval fixture.\n",
        ),
        (
            "src/lib.rs",
            "/// Return the Physis fixture marker.\npub fn physis_fixture_lookup() {}\n",
        ),
    ]);
    let root = fixture.path();
    let out = hud_snapshot(bin, root, "notebook:physis");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success(),
        "notebook snapshot failed (exit {}): {err}\n{txt}",
        out.status.code().unwrap_or(-1)
    );
    assert!(txt.contains("notebook ask"), "missing header: {txt}");
    assert!(txt.contains("QUERY: physis"), "missing query echo: {txt}");
    assert!(
        txt.contains("Cite entries as [n]"),
        "missing citation contract: {txt}"
    );
    assert!(txt.contains("BUDGET:"), "missing budget line: {txt}");
    assert!(
        txt.contains("symbol:src/lib.rs::physis_fixture_lookup"),
        "notebook query must retrieve the observed fixture symbol: {txt}"
    );
    assert!(
        txt.contains("document:README.md::h1"),
        "notebook query must retrieve the observed README heading passage: {txt}"
    );
}

#[test]
fn hud_context_lens_snapshot_shows_token_economy() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=context:ContextPacket")
        .arg("--path")
        .arg(&root)
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success(),
        "context snapshot failed: {err}\n{txt}"
    );
    assert!(txt.contains("token economy"), "missing header: {txt}");
    assert!(txt.contains("BUDGET"), "missing budget: {txt}");
    assert!(
        txt.contains("strategies "),
        "missing strategies line: {txt}"
    );
    assert!(txt.contains("SELECTED"), "missing selected section: {txt}");
}

#[test]
fn hud_agent_snapshot_renders_handoff_preview_without_launching() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=agent:review the token budget")
        .arg("--path")
        .arg(&root)
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "agent snapshot failed: {err}\n{txt}");
    assert!(
        txt.contains("/agent handoff preview"),
        "missing header: {txt}"
    );
    assert!(
        txt.contains("task: \"review the token budget\""),
        "missing task echo: {txt}"
    );
    assert!(txt.contains("packet:"), "missing packet line: {txt}");
    assert!(txt.contains("strategies"), "missing strategies: {txt}");
    assert!(
        txt.contains("Enter /agent again to launch"),
        "missing confirm line: {txt}"
    );
}

#[test]
fn hud_scale_snapshot_renders_scale_lens_with_real_support() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/context-core\", \"crates/context-consumer\"]\nresolver = \"2\"\n",
        ),
        (
            "crates/context-core/Cargo.toml",
            "[package]\nname = \"context-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "crates/context-core/src/lib.rs",
            "pub mod context;\npub use context::ContextPacket;\n",
        ),
        (
            "crates/context-core/src/context.rs",
            "pub struct ContextPacket;\npub fn context_packet() -> ContextPacket { ContextPacket }\n",
        ),
        (
            "crates/context-consumer/Cargo.toml",
            "[package]\nname = \"context-consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncontext-core = { path = \"../context-core\" }\n",
        ),
        (
            "crates/context-consumer/src/lib.rs",
            "use context_core::ContextPacket;\npub fn consume_context() -> ContextPacket { ContextPacket }\n",
        ),
    ]);
    let root = fixture.path();
    let out = hud_snapshot(bin, root, "scale:file:crates/context-core/src/context.rs");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "scale snapshot failed: {err}\n{txt}");
    assert!(
        txt.contains("CANONICAL"),
        "missing canonical identity: {txt}"
    );
    assert!(
        txt.contains("PROJECTION"),
        "missing projection identity: {txt}"
    );
    assert!(
        txt.contains("never world state"),
        "projection must be labelled as view state: {txt}"
    );
    assert!(txt.contains("CHILDREN"), "missing children: {txt}");
    assert!(
        txt.contains("LIFTED IMPORTS"),
        "missing lifted layer: {txt}"
    );
    assert!(
        txt.contains("support:"),
        "missing drill-down support: {txt}"
    );
    assert!(
        txt.contains("SIGNATURE"),
        "missing measured denominators: {txt}"
    );
    assert!(
        txt.contains("EXCLUSIONS"),
        "exclusions must be reported by absence: {txt}"
    );
    assert!(
        txt.contains("crates/context-consumer IMPORTS crates/context-core"),
        "fixture's observed cross-crate import must be lifted: {txt}"
    );
}

#[test]
fn hud_editor_snapshot_renders_deterministic_state_without_writing() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let before = std::fs::read_to_string(root.join("README.md")).unwrap();
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=editor:file:README.md")
        .arg("--path")
        .arg(&root)
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "editor snapshot failed: {err}\n{txt}");
    assert!(
        txt.contains("FILE      README.md"),
        "missing file line: {txt}"
    );
    assert!(
        txt.contains("DIRTY     false"),
        "snapshot opens clean: {txt}"
    );
    assert!(txt.contains("STATUS"), "missing status: {txt}");
    // Reading a snapshot must never write.
    let after = std::fs::read_to_string(root.join("README.md")).unwrap();
    assert_eq!(before, after, "editor snapshot must not modify the file");
}

#[test]
fn hud_settings_snapshot_shows_kind_column() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=settings")
        .arg("--path")
        .arg(&root)
        .output()
        .expect("physis-hud should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success(),
        "settings snapshot failed (exit {}): {err}\n{txt}",
        out.status.code().unwrap_or(-1)
    );
    assert!(txt.contains("settings"), "missing header: {txt}");
    assert!(txt.contains("KIND"), "missing kind column header: {txt}");
    assert!(txt.contains("Num"), "missing Num kind: {txt}");
    assert!(txt.contains("Str"), "missing Str kind: {txt}");
    assert!(txt.contains("Float"), "missing Float kind: {txt}");
    assert!(txt.contains("Bool"), "missing Bool kind: {txt}");
    assert!(
        txt.contains("sys1_backend"),
        "missing sys1_backend row: {txt}"
    );
    assert!(
        txt.contains("sys1_accept"),
        "missing sys1_accept row: {txt}"
    );
    assert!(txt.contains("escalation"), "missing escalation row: {txt}");
}

#[test]
fn hud_notebook_cells_snapshot_is_deterministic_and_read_only() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let run = || {
        let out = std::process::Command::new(bin)
            .arg("--snapshot")
            .arg("--view=notebook-cells:default")
            .arg("--path")
            .arg(&root)
            .output()
            .expect("physis-hud should run");
        String::from_utf8(out.stdout).unwrap()
    };
    let a = run();
    assert!(a.contains("notebook cells"), "missing header: {a}");
    assert!(a.contains("max 64"), "capacity is reported: {a}");
    // Two runs agree unless the notebook was edited in between; on a clean
    // checkout the default notebook does not exist, so both runs are the
    // empty report and the second must match the first exactly.
    let b = run();
    assert_eq!(a, b, "notebook-cells snapshot must be deterministic");
}

#[test]
fn hud_agent_log_snapshot_reports_an_empty_timeline() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new(bin)
        .arg("--snapshot")
        .arg("--view=agent-log")
        .arg("--path")
        .arg(&root)
        .output()
        .expect("physis-hud should run");
    assert!(
        out.status.success(),
        "agent-log snapshot failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let txt = String::from_utf8(out.stdout).unwrap();
    assert!(txt.contains("agent — no activity yet"), "{txt}");
    assert!(txt.contains("/agent <id> <task>"), "{txt}");
}

#[test]
fn hud_graph_view_modes_snapshot_real_binary() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    for mode in [
        "neighbors",
        "kinds",
        "predicates",
        "hubs",
        "crates",
        "timeline",
        "isolated",
        "all",
    ] {
        let out = hud_snapshot(bin, std::path::Path::new("."), &format!("graph:{mode}"));
        let txt = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            out.status.success(),
            "graph:{mode} failed (exit {:?}): {err}",
            out.status.code()
        );
        assert!(
            txt.contains("graph view") || txt.contains("world graph"),
            "graph:{mode} did not name itself: {txt}"
        );
    }
    let bad = hud_snapshot(bin, std::path::Path::new("."), "graph:not-a-mode");
    let txt = String::from_utf8(bad.stdout).unwrap();
    assert!(bad.status.success(), "unknown mode must refuse gracefully");
    assert!(txt.contains("unknown mode"), "{txt}");
    assert!(txt.contains("neighbors"), "{txt}");
}

#[test]
fn hud_graph_path_snapshot_uses_exact_ids_from_the_graph() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"hud-path-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "README.md",
            "# Physis fixture\n\nA path-navigation observation fixture.\n",
        ),
        (
            "src/lib.rs",
            "/// Path fixture marker.\npub fn hud_path_fixture() {}\n",
        ),
    ]);
    let root = fixture.path();
    let graph = hud_snapshot(bin, root, "graph");
    let text = String::from_utf8(graph.stdout).unwrap();
    let edge = text
        .lines()
        .find(|line| line.contains(" --") && line.contains("--> "))
        .expect("graph snapshot has at least one edge");
    let parts: Vec<&str> = edge.split_whitespace().collect();
    assert!(parts.len() >= 3, "unexpected edge line: {edge}");
    let (from, to) = (parts[0], parts[2]);
    let out = hud_snapshot(bin, root, &format!("graph:path|{from}|{to}"));
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "graph path failed: {err}\n{txt}");
    assert!(txt.contains("graph view: path"), "{txt}");
    assert!(txt.contains("hops: 1"), "{txt}");
    assert!(txt.contains(from) && txt.contains(to), "{txt}");
}

#[test]
fn hud_graph_minimap_snapshot_is_shape_only() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"hud-minimap-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "README.md",
            "# Physis fixture\n\nA shape-only observation fixture.\n",
        ),
        (
            "src/lib.rs",
            "/// Minimap fixture marker.\npub fn hud_minimap_fixture() {}\n",
        ),
    ]);
    let out = hud_snapshot(bin, fixture.path(), "graph:minimap");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "graph minimap failed: {err}\n{txt}");
    assert!(txt.contains("graph view: minimap"), "{txt}");
    assert!(txt.contains("shape only"), "{txt}");
    assert!(txt.contains("legend:"), "{txt}");
    assert!(txt.contains('+'), "focus marker must render: {txt}");
}

#[test]
fn hud_graph_ops_snapshot_is_shape_only_and_byte_identical() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"hud-ops-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "README.md",
            "# Physis fixture\n\nA shape-only operations constellation fixture.\n",
        ),
        (
            "src/lib.rs",
            "/// Ops constellation fixture marker.\npub fn hud_ops_fixture() {}\n",
        ),
    ]);
    let a = hud_snapshot(bin, fixture.path(), "graph:ops");
    let txt = String::from_utf8(a.stdout).unwrap();
    let err = String::from_utf8(a.stderr).unwrap();
    assert!(a.status.success(), "graph ops failed: {err}\n{txt}");
    assert!(txt.contains("graph view: ops constellation"), "{txt}");
    assert!(txt.contains("shape only"), "{txt}");
    assert!(txt.contains("operations:"), "{txt}");
    assert!(txt.contains("kinds:"), "{txt}");
    assert!(txt.contains("legend:"), "{txt}");
    assert!(txt.contains('+'), "anchor marker must render: {txt}");
    let b = hud_snapshot(bin, fixture.path(), "graph:ops");
    assert_eq!(txt.as_bytes(), b.stdout.as_slice(), "deterministic frame");
}

#[test]
fn hud_graph_ops_index_snapshot_lists_families() {
    let bin = env!("CARGO_BIN_EXE_physis-hud");
    let fixture = observed_fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"hud-ops-index-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("README.md", "# Physis fixture\n\nOperation index fixture.\n"),
    ]);
    let out = hud_snapshot(bin, fixture.path(), "graph:ops-index");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "ops index failed: {err}\n{txt}");
    assert!(txt.contains("graph view: ops index"), "{txt}");
    assert!(txt.contains("verbs:"), "{txt}");
    assert!(txt.contains("OBSERVE / SENSE"), "{txt}");
    assert!(txt.contains("Full index"), "{txt}");
}
