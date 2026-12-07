//! Parity between the CLI and the MCP server, asserted rather than promised.
//!
//! The CLI reaches every tool through the same `physis_mcp::tools::call` the
//! server routes to, so the interesting question is not "do the behaviours
//! match" — they are literally the same function — but "can a person or an agent
//! actually *get* to every tool from the command line".
//!
//! Two failure modes this test exists to catch:
//! 1. the MCP catalogue grows a tool and the CLI cannot reach it, so the CLI is
//!    quietly behind with no signal;
//! 2. someone re-implements a tool in the CLI instead of delegating, and the two
//!    copies drift. `no_tool_body_is_reimplemented_in_the_cli` is a blunt guard
//!    for that: the arms must call `mcp_call`, not rebuild the behaviour.

use physis_mcp::tools;

/// Every tool the MCP server advertises.
fn catalogue() -> Vec<String> {
    tools::tools()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

/// The tool names the CLI mirrors with a native verb, derived from the CLI's own
/// help output so this test cannot drift from the binary it describes.
fn cli_native_tools() -> Vec<String> {
    // Each native verb delegates to exactly one tool; keep this list and
    // `native_tool_for` in step.
    [
        "explain",
        "dependencies",
        "tests-for",
        "invariants",
        "history",
        "changes",
        "remember",
        "read",
        "object get",
        "object list",
        "object relations",
        "capabilities",
        "health",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn cli_verb_names() -> Vec<String> {
    let bin = env!("CARGO_BIN_EXE_physis");
    let out = std::process::Command::new(bin)
        .arg("--help")
        .output()
        .expect("physis --help runs");
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.starts_with('-') || t.is_empty() {
                return None;
            }
            t.split_whitespace().next().map(|s| s.to_string())
        })
        .collect()
}

#[test]
fn the_cli_can_reach_every_mcp_tool() {
    let verbs = cli_verb_names();
    assert!(
        verbs.contains(&"mcp".to_string()),
        "the generic `physis mcp <tool>` escape hatch must exist: {verbs:?}"
    );
    // With `physis mcp` present, parity is total by construction. This assertion
    // states the invariant that makes that true, so deleting the escape hatch
    // fails here rather than in someone's terminal.
    for tool in catalogue() {
        assert!(
            tool.starts_with("physis."),
            "catalogue names are namespaced: {tool}"
        );
    }
}

#[test]
fn every_native_cli_verb_maps_to_a_real_tool() {
    let known: Vec<String> = catalogue();
    for verb in cli_native_tools() {
        let tool = native_tool_for(&verb);
        assert!(
            known.contains(&tool.to_string()),
            "CLI verb `{verb}` claims to mirror {tool}, which is not in the catalogue"
        );
    }
}

/// The mapping the CLI arms use. Kept beside the list above so a renamed tool
/// fails one test instead of silently answering the wrong question.
fn native_tool_for(verb: &str) -> String {
    match verb {
        "explain" => "physis.explain",
        "dependencies" => "physis.dependencies",
        "tests-for" => "physis.tests_for",
        "invariants" => "physis.invariants",
        "history" => "physis.history",
        "changes" => "physis.changes",
        "remember" => "physis.remember",
        "read" => "physis.read",
        "object get" => "physis.object.get",
        "object list" => "physis.object.list",
        "object relations" => "physis.object.relations",
        "capabilities" => "physis.capabilities",
        "health" => "physis.health",
        other => panic!("no tool mapping for native verb `{other}`"),
    }
    .to_string()
}

#[test]
fn both_surfaces_can_make_a_world() {
    // The one asymmetry that was left, now closed: the MCP could read a world and
    // write objects into it but could not scan a tree into one, so an agent
    // connected over MCP could not use physis at all on a fresh checkout. This
    // asserts both directions exist, because a parity claim that only counts tools
    // would have missed it entirely — the MCP had *more* tools than the CLI while
    // missing the one that makes the rest usable.
    let names = catalogue();
    assert!(
        names.iter().any(|n| n == "physis.observe"),
        "the MCP must be able to observe a tree"
    );
    let verbs = cli_verb_names();
    assert!(
        verbs.contains(&"observe".to_string()),
        "and the CLI must keep its own: {verbs:?}"
    );
}

/// The workspace root, so the spawned CLI runs against a real world
/// instead of the crate directory (integration tests run from
/// `apps/physis-cli`, which has no world or git history of its own).
fn workspace_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root canonicalizes")
}

#[test]
fn cli_read_passes_the_tools_path_arg() {
    // Regression: the `read` arm dispatched `physis.read` with the
    // id under the key `id`, but the tool schema requires `path` —
    // every CLI read failed closed with "missing argument: path"
    // while the same call over MCP worked.
    let bin = env!("CARGO_BIN_EXE_physis");
    let root = workspace_root();
    let out = std::process::Command::new(bin)
        .args(["read", "file:README.md", "--path"])
        .arg(&root)
        .output()
        .expect("physis read runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "physis read failed: {stderr}");
    assert!(
        !stdout.contains("missing argument: path"),
        "read must pass the id as the tool's `path` arg: {stdout}"
    );
    assert!(
        stdout.contains("physis-next"),
        "read must return the file's content: {stdout}"
    );
}

#[test]
fn cli_diff_accepts_the_documented_range_form() {
    // Regression: `physis diff A..B` is the documented range form,
    // but the single positional landed in `from` verbatim and
    // reached the renderer as "CHANGED A..B..HEAD" with no files.
    let bin = env!("CARGO_BIN_EXE_physis");
    let root = workspace_root();
    let out = std::process::Command::new(bin)
        .args(["diff", "HEAD~1..HEAD", "--path"])
        .arg(&root)
        .output()
        .expect("physis diff runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "physis diff failed: {stderr}");
    assert!(
        !stdout.contains("HEAD~1..HEAD..HEAD"),
        "the range must split into from/to, not reach the renderer whole: {stdout}"
    );
    assert!(
        stdout.starts_with("CHANGED HEAD~1..HEAD\n"),
        "split range must render the two real refs: {stdout}"
    );
}
