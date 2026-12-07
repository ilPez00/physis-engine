//! Integration: `physis export-relate` — the derived world as a Cypher 25
//! script (M1, Relate by Neo4j). Structure is asserted against the fixture
//! world; the parity gate loads the script into a real `relate` store when
//! the binary is on PATH and asserts both engines answer the fixed question
//! set identically. When `relate` is absent the parity half is skipped and
//! says so — absence is recorded, not faked.

use physis_runtime::Runtime;

fn fixture_world() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    physis_runtime::Runtime,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("tree");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("invoice.txt"), b"Invoice alpha\nEUR 18000\n").unwrap();
    let store = tempfile::tempdir().unwrap();
    let (rt, _) = Runtime::observe_with_env(
        &root,
        &physis_discover::DiscoverConfig::default(),
        &physis_config::env::MapEnv::from_iter([(
            physis_store::STORE_DIR_ENV.to_string(),
            store.path().as_os_str().to_os_string(),
        )]),
    )
    .unwrap();
    // Keep both tempdirs alive for the duration of the caller's use.
    (dir, store, rt)
}

#[test]
fn export_script_reflects_the_fixture_world() {
    let (_dir, _store, rt) = fixture_world();
    let (script, report) =
        physis_cli::export_relate::export_relate(&rt.snap, &Default::default()).unwrap();

    // Every entity exports, with its kind as the label and evidence attached.
    assert_eq!(report.nodes, rt.snap.entities.len());
    assert!(script.contains("evidence_seqs: "));
    // The file's node exists by name.
    assert!(script.contains("name: 'file:invoice.txt'"), "{script}");
    // Deterministic.
    let (again, _) =
        physis_cli::export_relate::export_relate(&rt.snap, &Default::default()).unwrap();
    assert_eq!(script, again);
    // The summary matches the report.
    assert!(
        script.contains(&format!("summary: {} nodes", report.nodes)),
        "{script}"
    );
}

#[test]
fn path_scope_drops_the_other_file_and_counts_it() {
    let (_dir, _store, rt) = fixture_world();
    let opts = physis_cli::export_relate::ExportOpts {
        path_filter: Some("invoice.txt".into()),
    };
    let (_, report) = physis_cli::export_relate::export_relate(&rt.snap, &opts).unwrap();
    // Conservation: kept + dropped == every entity, nothing vanishes silently.
    assert_eq!(
        report.nodes + report.dropped_entities,
        rt.snap.entities.len()
    );
    assert!(
        report.nodes >= 1,
        "the file's own entity must survive its filter"
    );
}

/// The parity gate: same question, both engines. Skipped honestly when the
/// `relate` binary is not installed.
#[test]
fn parity_with_relate_on_the_fixed_question_set() {
    let Ok(which) = std::process::Command::new("sh")
        .args(["-c", "command -v relate"])
        .output()
    else {
        eprintln!("parity skipped: could not probe for relate");
        return;
    };
    if !which.status.success() {
        eprintln!("parity skipped: relate binary not on PATH (recorded, not faked)");
        return;
    }

    let (_dir, _store, rt) = fixture_world();
    let (script, _) =
        physis_cli::export_relate::export_relate(&rt.snap, &Default::default()).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let cy = dir.path().join("world.cypher");
    std::fs::write(&cy, &script).unwrap();
    let db = dir.path().join("world.rl");

    // Load: physis writes the graph, relate executes it.
    let script_stdin = std::fs::File::open(&cy).expect("open script");
    let load = std::process::Command::new("relate")
        .args(["query", "--database"])
        .arg(&db)
        .stdin(script_stdin)
        .output()
        .expect("run relate load");
    assert!(
        load.status.success(),
        "relate load failed: {}",
        String::from_utf8_lossy(&load.stderr)
    );

    // Question 1 — node count: physis's world vs Relate's graph.
    let physis_nodes = rt.snap.entities.len();
    let q = std::process::Command::new("relate")
        .args(["--database"])
        .arg(&db)
        .arg("--read-only")
        .arg("MATCH (n) RETURN count(n) AS n")
        .output()
        .expect("run relate query");
    let out = String::from_utf8_lossy(&q.stdout);
    let relate_nodes: usize = out
        .lines()
        .filter_map(|l| l.rsplit(':').next())
        .filter_map(|v| v.trim().trim_matches(|c| c == '"' || c == '}').parse().ok())
        .next()
        .unwrap_or_else(|| panic!("no count in relate output: {out}"));
    assert_eq!(relate_nodes, physis_nodes, "engines disagree on node count");

    // Question 2 — the file entity exists in both, with the same id.
    let q2 = std::process::Command::new("relate")
        .args(["--database"])
        .arg(&db)
        .arg("--read-only")
        .arg("MATCH (n) WHERE n.name = 'file:invoice.txt' RETURN count(n) AS n")
        .output()
        .expect("run relate query 2");
    let out2 = String::from_utf8_lossy(&q2.stdout);
    assert!(out2.contains('1'), "relate lost the file node: {out2}");
    let physis_has = rt.snap.entities.contains_key("file:invoice.txt");
    assert!(physis_has, "physis lost the file node it just exported");
}
