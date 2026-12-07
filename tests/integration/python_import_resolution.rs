//! Integration: python imports resolve to files and packages, so the fold
//! never mints phantom `symbol:<module>` entities (plan:
//! docs/plans/2026-11-18-python-import-resolution.md).
//!
//! Before the fix, every python `import json` survived as a raw
//! `rel|IMPORTS` and the fold's IMPORTS arm created `symbol:json` — an
//! entity joining with nothing, 22% of a 1-file fixture's world graph,
//! and present in the benchmark fixtures' stores where the context
//! packets are built.

use physis_discover::{discover_tree, DiscoverConfig};
use physis_query::build_snapshot;

#[test]
fn a_python_stdlib_import_names_a_package_never_a_phantom_symbol() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("app.py"),
        "import json\n\ndef load(p):\n    return json.load(open(p))\n",
    )
    .unwrap();

    let d = discover_tree(root, &DiscoverConfig::default());
    let snap = build_snapshot(&d.observations, None, None);

    assert!(
        !snap.entities.contains_key("symbol:json"),
        "the stdlib module must not become a phantom symbol entity: {:?}",
        snap.entities.keys().collect::<Vec<_>>()
    );
    assert!(
        snap.entities.contains_key("package:json"),
        "the stdlib module must be a package entity: {:?}",
        snap.entities.keys().collect::<Vec<_>>()
    );
    assert!(
        snap.edges.iter().any(|e| {
            e.source.0 == "file:app.py"
                && e.predicate.as_str() == "IMPORTS"
                && e.target.0 == "package:json"
        }),
        "the import edge points at the package: {:?}",
        snap.edges
    );
}

#[test]
fn a_python_in_tree_import_resolves_to_the_file_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("leaderboard.py"),
        "def ranked(x):\n    return x\n",
    )
    .unwrap();
    // A second same-named definition elsewhere: workspace-unique resolution
    // would be ambiguous (Maybe → one edge per candidate). The import
    // binding must pick leaderboard's.
    std::fs::write(root.join("other.py"), "def ranked(x):\n    return -x\n").unwrap();
    std::fs::write(
        root.join("report.py"),
        "from leaderboard import ranked\n\ndef top(items):\n    return ranked(items)\n",
    )
    .unwrap();

    let d = discover_tree(root, &DiscoverConfig::default());
    let snap = build_snapshot(&d.observations, None, None);

    assert!(
        !snap.entities.contains_key("symbol:leaderboard"),
        "the in-tree module must not become a phantom symbol entity: {:?}",
        snap.entities.keys().collect::<Vec<_>>()
    );
    assert!(
        snap.edges.iter().any(|e| {
            e.source.0 == "file:report.py"
                && e.predicate.as_str() == "IMPORTS"
                && e.target.0 == "file:leaderboard.py"
        }),
        "the in-tree import edge joins the real file: {:?}",
        snap.edges
            .iter()
            .map(|e| format!(
                "{} --{}--> {}",
                e.source.0,
                e.predicate.as_str(),
                e.target.0
            ))
            .collect::<Vec<_>>()
    );
    // With the binding re-pointed, `top()`'s bare call to `ranked()`
    // resolves through the import — Certain, one edge, the imported file's
    // definition, not the same-named one in other.py.
    let calls: Vec<&_> = snap
        .edges
        .iter()
        .filter(|e| {
            e.source.0 == "symbol:report.py::top"
                && e.predicate.as_str() == "CALLS"
                && e.target.0.ends_with("::ranked")
        })
        .collect();
    assert_eq!(
        calls.len(),
        1,
        "import-driven resolution is Certain (one edge), not Maybe (one per candidate): {:?}",
        snap.edges
            .iter()
            .filter(|e| e.predicate.as_str() == "CALLS")
            .map(|e| format!(
                "{} --{}--> {}",
                e.source.0,
                e.predicate.as_str(),
                e.target.0
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        calls[0].target.0, "symbol:leaderboard.py::ranked",
        "the binding picks the imported file's definition"
    );
}

#[test]
fn a_context_packets_depends_on_lists_what_the_file_imports_not_its_dependents() {
    // The packet section is labelled DEPENDS ON — it must answer "what does
    // X depend on" (outbound imports). It used to render the inbound edges
    // (the test file importing report.py) under that label, so the packet
    // about a file never showed the file's own imports — the one direction
    // an agent needs to walk toward a defect two files away.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("leaderboard.py"),
        "def ranked(x):\n    return x\n",
    )
    .unwrap();
    std::fs::write(
        root.join("report.py"),
        "from leaderboard import ranked\n\ndef top(items):\n    return ranked(items)\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(
        root.join("tests/test_report.py"),
        "from report import top\n\ndef test_top():\n    assert top([1]) == [1]\n",
    )
    .unwrap();

    let d = discover_tree(root, &DiscoverConfig::default());
    let snap = build_snapshot(&d.observations, None, None);
    let engine = physis_query::QueryEngine::new(&snap);
    let packet = engine.context("file:report.py", 1200);

    let depends = packet.depends_on.join("\n");
    assert!(
        depends.contains("file:leaderboard.py"),
        "DEPENDS ON must list the file's own import: {depends:?}"
    );
    assert!(
        !depends.contains("test_"),
        "DEPENDS ON must not list the file's dependents: {depends:?}"
    );
    // Exact file-id match: the dependents' own imports (report.py imports
    // leaderboard) must not leak into leaderboard.py's packet through the
    // fuzzy `find`.
    let lb_packet = engine.context("file:leaderboard.py", 1200);
    let lb_depends = lb_packet.depends_on.join("\n");
    assert!(
        !lb_depends.contains("file:report.py"),
        "leaderboard.py's DEPENDS ON must not contain its dependent's imports: {lb_depends:?}"
    );
}

#[test]
fn a_code_files_packet_carries_the_contract_documents_that_name_it() {
    // The packet about a code file never carried the documents that govern
    // it — a contract-drift fixture's whole point (the README states the
    // contract the code drifted from) was invisible to the packet arm. A
    // document that names the file belongs in the packet, budget-bounded.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("README.md"),
        "# contract\n\n`report.py` must return entries NEWEST first; ties keep feed order.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("leaderboard.py"),
        "def ranked(x):\n    return x\n",
    )
    .unwrap();
    std::fs::write(
        root.join("report.py"),
        "from leaderboard import ranked\n\ndef top(items):\n    return ranked(items)\n",
    )
    .unwrap();

    let d = discover_tree(root, &DiscoverConfig::default());
    // The root is load-bearing here: governing docs are read from the tree
    // the snapshot describes, exactly like document excerpts are.
    let snap = build_snapshot(&d.observations, None, Some(root.to_path_buf()));
    let engine = physis_query::QueryEngine::new(&snap);

    let packet = engine.context("file:report.py", 1200);
    assert!(
        !packet.governing_docs.is_empty(),
        "the README names report.py, so its contract belongs in the packet"
    );
    let joined = packet.governing_docs.join("\n");
    assert!(
        joined.contains("NEWEST first"),
        "the contract text itself must be carried: {joined:?}"
    );

    // A file no document names gets nothing — missing, not invented.
    let other = engine.context("file:leaderboard.py", 1200);
    assert!(
        other.governing_docs.is_empty(),
        "no document names leaderboard.py: {:?}",
        other.governing_docs
    );

    // The CLI hands the engine a bare relative path (`report.py`), not the
    // canonical `file:` id. Both spellings must reach the governing docs —
    // the first cut only matched prefixed ids and silently answered empty
    // for the spelling every CLI invocation actually uses.
    let bare = engine.context("report.py", 1200);
    assert!(
        !bare.governing_docs.is_empty(),
        "the bare-path spelling must find the governing doc too"
    );
    assert!(
        bare.governing_docs[0].contains("NEWEST first"),
        "the contract text rides along: {:?}",
        bare.governing_docs
    );
}

#[test]
fn a_packets_import_walk_carries_the_multi_hop_chain_direct_edges_only_start() {
    // The benchmark's multi-file fixtures put the defect two-plus imports
    // from the failing test. A packet's DEPENDS ON lists direct edges only,
    // so the walk report -> pricing -> rounding was invisible and the card
    // builder had to compose several packets by hand to fake it. The packet
    // should carry the walk itself, bounded.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("rounding.py"),
        "def round_money(x):\n    return x\n",
    )
    .unwrap();
    std::fs::write(
        root.join("pricing.py"),
        "from rounding import round_money\n\ndef line_total(q, u):\n    return round_money(q * u)\n",
    )
    .unwrap();
    std::fs::write(
        root.join("report.py"),
        "from pricing import line_total\n\ndef report(items):\n    return line_total(2, items)\n",
    )
    .unwrap();

    let d = discover_tree(root, &DiscoverConfig::default());
    let snap = build_snapshot(&d.observations, None, None);
    let engine = physis_query::QueryEngine::new(&snap);

    let packet = engine.context("file:report.py", 1600);
    assert!(
        !packet.import_walk.is_empty(),
        "report.py has a two-hop import chain; the walk must ride in the packet"
    );
    let joined = packet.import_walk.join("\n");
    assert!(
        joined.contains("file:report.py")
            && joined.contains("file:pricing.py")
            && joined.contains("file:rounding.py"),
        "the full chain must be walkable from the packet: {joined:?}"
    );

    // A leaf (no outbound imports) walks nowhere — missing, not invented.
    let leaf = engine.context("file:rounding.py", 1600);
    assert!(
        leaf.import_walk.is_empty(),
        "a file with no outbound imports has no walk: {:?}",
        leaf.import_walk
    );

    // The CLI hands the engine a bare relative path. Both spellings must
    // reach the walk — the governing-docs cut missed this and silently
    // answered empty for the spelling every CLI invocation actually uses.
    let bare = engine.context("report.py", 1600);
    assert!(
        !bare.import_walk.is_empty(),
        "the bare-path spelling must walk too"
    );
}
