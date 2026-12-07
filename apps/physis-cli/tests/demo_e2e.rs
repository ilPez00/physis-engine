//! End-to-end pin for `physis demo`.
//!
//! The demo is the reproducible observe→act→verify→memory loop, so the
//! cheapest honest test is the real binary: run it, assert the seven
//! stages happened, the A→B revisions differ, the structural checks
//! passed, the fixture's own tests were EXECUTED (not just counted as
//! edges), and the memory observation landed. Ignored by default like
//! the MCP e2e — it spawns the built CLI, so run it with
//! `just demo-e2e` (or `--ignored`) after `cargo build -p physis-cli`.
//!
//! Two controls ride along: A proves the executed leg catches a
//! graph-preserving wrong result the structural leg would pass; B proves
//! a missing cargo is reported as UNVERIFIABLE, never as PASS.

use std::path::PathBuf;
use std::process::Command;

/// Path to the `physis` CLI binary, preferring an explicit override so a
/// test run can point at a specific build. Same walk-up as the MCP e2e:
/// `CARGO_BIN_EXE_*` is not set for non-bin targets.
fn physis_bin() -> PathBuf {
    if let Ok(p) = std::env::var("PHYSIS_BIN") {
        return PathBuf::from(p);
    }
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

fn physis_command() -> Command {
    let mut command = Command::new(physis_bin());
    command.env("RUSTC_WRAPPER", "");
    command
}

/// `physis demo` must exit 0 and prove the loop from its own output:
/// seven stages, two distinct git revisions (world A ≠ world B), the
/// canonical write really changed the source, all eight structural
/// checks passed, the fixture's tests were really executed (twice) and
/// passed, the blast radius stayed confined, and the memory observation
/// was appended to the same log the engine reads.
#[test]
#[ignore = "spawns the built physis binary; run with `just demo-e2e`"]
fn demo_performs_the_seven_stage_loop() {
    let out = physis_command()
        .arg("demo")
        .output()
        .expect("physis demo runs");
    assert!(
        out.status.success(),
        "physis demo exits 0; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    for stage in [
        "stage 1 — OBSERVE",
        "stage 2 — ASK",
        "stage 3 — PLAN FROM THE WORLD",
        "stage 4 — ACT (canonical write path)",
        "stage 5 — RE-OBSERVE",
        "stage 6 — VERIFY",
        "stage 7 — MEMORY",
    ] {
        assert!(
            stdout.contains(stage),
            "demo reports {stage}; got:\n{stdout}"
        );
    }

    // The plan comes from the observed world, not constants:
    // `request` has four real callers — the three senders in
    // client.rs plus examples/demo.rs::main, which cross-file
    // CALLS resolution (904592ca) binds to the same symbol —
    // and three tests. The count is asserted, not assumed.
    assert!(
        stdout.contains("callers: 4"),
        "four real callers (send_a/b/c + examples/demo.rs::main); got:\n{stdout}"
    );
    assert!(
        stdout.contains("tests: 3"),
        "three real tests; got:\n{stdout}"
    );
    assert!(
        stdout.contains("context packet:"),
        "a bounded context packet was compiled; got:\n{stdout}"
    );
    assert!(
        stdout.contains("selected evidence (id — compiler reason):")
            && stdout.contains("deadline passes configured timeout (source check)"),
        "the packet and changed timeout argument carry inspectable evidence; got:\n{stdout}"
    );

    // World A and world B are distinct git revisions, in the
    // order the demo reports them: A first (observe), B last
    // (the post-write revision).
    let mut revisions: Vec<String> = Vec::new();
    for line in stdout.lines() {
        if let Some(rev) = line
            .split("revision: ")
            .nth(1)
            .map(|r| r.trim().to_string())
            .filter(|r| r.len() == 7 && r.chars().all(|c| c.is_ascii_hexdigit()))
        {
            if !revisions.contains(&rev) {
                revisions.push(rev);
            }
        }
    }
    assert!(
        revisions.len() >= 2,
        "demo creates two distinct git revisions (A and B); got {revisions:?}"
    );

    // The rename really happened: the old gate is gone, the new one present.
    assert!(
        stdout.contains("added symbols: [\"deadline\"]")
            && stdout.contains("removed symbols: [\"timeout\"]"),
        "the canonical write renamed timeout to deadline; got:\n{stdout}"
    );

    // Every structural and source check passed. Pin the load-bearing checks by
    // name, not by count: a count pin rots when a check is added (it was 8 and
    // stayed 8 through two rounds of new checks), while these names fail if a
    // check is dropped, renamed or turned red.
    assert!(
        !stdout.contains("[FAIL]"),
        "a structural/source check failed; got:\n{stdout}"
    );
    for check in [
        "request CALLS deadline (change applied)",
        "request no longer CALLS timeout (old path removed)",
        "deadline passes configured timeout (source check)",
        "bounded source expansion shows request body",
        "source expansions have fresh hashes at observed Git revision",
    ] {
        assert!(
            stdout.contains(&format!("[PASS] {check}")),
            "missing structural/source check `{check}`; got:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("constraint: PASS") && stdout.contains("blast radius: NONE"),
        "verdict is PASS with a confined blast radius; got:\n{stdout}"
    );

    // The executed leg: the demo really ran `cargo test` on the
    // fixture, both before the edit (baseline) and after the
    // rename, and both runs passed. Structural edges alone would
    // say "tests exist"; these lines say the tests ran and passed.
    assert!(
        stdout.contains("project tests (executed: cargo test)"),
        "the demo executes the project tests, not just the graph; got:\n{stdout}"
    );
    assert!(
        stdout.contains("baseline: pass") && stdout.contains("after: pass"),
        "both executed test runs (baseline, after) passed; got:\n{stdout}"
    );

    // The memory observation was appended, named after revision B
    // (the last distinct revision the demo reports).
    let rev_b = revisions.last().expect("at least two revisions").clone();
    assert!(
        stdout.contains(&format!("remembered in revision {rev_b}")),
        "the memory observation names revision B ({rev_b}); got:\n{stdout}"
    );
}

/// `physis demo --json` (the `--json` flag is global in
/// `main.rs` and reaches `demo::cmd_demo`) carries the executed
/// leg in `verify.project_tests` and the three-way verdict.
#[test]
#[ignore = "spawns the built physis binary; run with `just demo-e2e`"]
fn demo_json_reports_executed_project_tests() {
    let out = physis_command()
        .arg("demo")
        .arg("--json")
        .output()
        .expect("physis demo --json runs");
    assert!(
        out.status.success(),
        "physis demo --json exits 0; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("demo --json prints valid JSON");
    assert_eq!(
        value["verify"]["project_tests"]["status"], "pass",
        "executed project tests pass in JSON; got:\n{value}"
    );
    assert!(
        value["verify"]["project_tests"]["baseline"].is_string()
            && value["verify"]["project_tests"]["after"].is_string(),
        "both executed runs carry a one-line summary; got:\n{value}"
    );
    assert_eq!(
        value["verdict"], "PASS",
        "aggregate verdict is PASS; got:\n{value}"
    );
}

/// Control A — graph-preserving wrong result. Replacing
/// `format!("requested {addr}")` with `format!("requested wrong-{addr}")`
/// changes no symbol, no call, no edge: every structural check
/// would still pass. Only the executed tests can catch it, so
/// `cargo test` on the edited fixture MUST fail. This is the
/// proof that the executed leg catches what the structural leg
/// cannot.
#[test]
#[ignore = "materializes the fixture and runs cargo; run with `just demo-e2e`"]
fn control_a_executed_tests_catch_a_graph_preserving_wrong_result() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest.join("fixtures").join("timeout-client");
    let root = std::env::temp_dir().join(format!("physis-demo-control-a-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    copy_tree(&fixture, &root).expect("fixture materializes into temp dir");

    // The edit: same symbols, same calls, wrong answer.
    let client = root.join("src").join("client.rs");
    let original = std::fs::read_to_string(&client).expect("client.rs readable");
    let edited = original.replace(
        "format!(\"requested {addr}\")",
        "format!(\"requested wrong-{addr}\")",
    );
    assert_ne!(original, edited, "the wrong- edit applied");
    std::fs::write(&client, edited).expect("client.rs edited");

    // Build outside the materialized copy, like the demo does.
    let target_dir = std::env::temp_dir().join(format!(
        "physis-demo-control-a-target-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&target_dir);
    let out = Command::new("cargo")
        .arg("test")
        .arg("--quiet")
        .arg("--offline")
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", &target_dir)
        .env("RUSTC_WRAPPER", "")
        .output()
        .expect("cargo runs on the control fixture");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        !out.status.success(),
        "cargo test FAILS on a graph-preserving wrong result; got:\n{combined}"
    );
    assert!(
        combined.contains("test result: FAILED"),
        "the failure is an executed assertion, not a compile error; got:\n{combined}"
    );

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&target_dir);
}

/// Control B — missing checker. A PATH holding neither cargo
/// nor git must not crash the demo: git absence is already
/// tolerated (commits are best-effort, revisions fall back to
/// "?"), so the only new failure mode is cargo, and it must be
/// reported as UNVERIFIABLE — exit 0, verdict never PASS.
#[test]
#[ignore = "spawns the built physis binary with a stripped PATH; run with `just demo-e2e`"]
fn control_b_missing_cargo_reports_unverifiable() {
    let out = physis_command()
        .arg("demo")
        .env("PATH", "/nonexistent-path")
        .output()
        .expect("physis demo runs without cargo on PATH");
    assert!(
        out.status.success(),
        "physis demo exits 0 even without cargo; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("UNVERIFIABLE"),
        "a missing cargo is reported as UNVERIFIABLE, never hidden; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("constraint: PASS"),
        "the verdict is not PASS without executed evidence; got:\n{stdout}"
    );
}

/// Control C — a toolchain that exists but fails. `cargo` on PATH
/// exits non-zero with an error line, so both executed runs are
/// `fail` and the constraint verdict is FAIL. The structural
/// coverage edge (the fixture's test still CALLS the target) is
/// still true, and it must not be printed as plain `tests: PASS`
/// next to the executed lines — that reads as "the suite passed"
/// when the suite never ran.
#[test]
#[ignore = "spawns the built physis binary with a stub cargo; run with `just demo-e2e`"]
fn control_c_failing_toolchain_never_prints_executed_tests_as_passing() {
    let stub_dir =
        std::env::temp_dir().join(format!("physis-demo-stub-cargo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stub_dir);
    std::fs::create_dir_all(&stub_dir).expect("stub dir");
    let stub = stub_dir.join("cargo");
    std::fs::write(
        &stub,
        "#!/bin/sh\necho 'error: simulated toolchain failure' >&2\nexit 1\n",
    )
    .expect("stub cargo written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&stub)
            .expect("stub metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("stub executable");
    }

    let inherited = std::env::var("PATH").unwrap_or_default();
    let out = physis_command()
        .arg("demo")
        .env("PATH", format!("{}:{inherited}", stub_dir.display()))
        .output()
        .expect("physis demo runs with a failing cargo");
    let _ = std::fs::remove_dir_all(&stub_dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    // Current documented contract: the demo still exits 0 and reports
    // the verdict. This test pins the LABEL, not the exit status.
    assert!(
        out.status.success(),
        "physis demo keeps its exit contract (verdict is printed); stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("constraint: FAIL"),
        "a failing toolchain is a FAIL, not a pass; got:\n{stdout}"
    );
    assert!(
        stdout.contains("baseline: fail") && stdout.contains("after: fail"),
        "both executed runs report the failure; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("· tests: "),
        "the structural coverage edge must never be printed as plain `tests`; got:\n{stdout}"
    );
    assert!(
        stdout.contains("structural test coverage: PASS"),
        "the structural edge is still reported, under its own name; got:\n{stdout}"
    );
}

/// Recursive copy (stdlib only — the fixture is a small,
/// known tree): materialize the bundled fixture from its source
/// home into a temp dir.
fn copy_tree(src: &PathBuf, dst: &PathBuf) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst)?;
    }
    Ok(())
}
