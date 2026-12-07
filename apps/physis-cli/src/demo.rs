//! `physis demo` — the 7-stage observable loop, end to end, offline.
//!
//! The fixture ships as included data inside the binary (the 157-primitive
//! interview corpus ships the same way); it is a working crate, and the
//! demo proves it: stage 1 executes its tests once before the edit and
//! stage 6 executes them again after, so the verdict rests on the world
//! graph AND a real compiler, never on the graph alone.

use std::collections::BTreeSet;
use std::path::Path;

use physis_discover::DiscoverConfig;
use physis_runtime::facade::{WorldView, WorldWriter};
use physis_runtime::Runtime;

/// (relative path, file contents) of the bundled demo fixture, embedded as data.
pub const FIXTURE: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../fixtures/timeout-client/Cargo.toml"),
    ),
    (
        "examples/demo.rs",
        include_str!("../fixtures/timeout-client/examples/demo.rs"),
    ),
    (
        "src/auth.rs",
        include_str!("../fixtures/timeout-client/src/auth.rs"),
    ),
    (
        "src/client.rs",
        include_str!("../fixtures/timeout-client/src/client.rs"),
    ),
    (
        "src/config.rs",
        include_str!("../fixtures/timeout-client/src/config.rs"),
    ),
    (
        "src/error.rs",
        include_str!("../fixtures/timeout-client/src/error.rs"),
    ),
    (
        "src/hooks.rs",
        include_str!("../fixtures/timeout-client/src/hooks.rs"),
    ),
    (
        "src/lib.rs",
        include_str!("../fixtures/timeout-client/src/lib.rs"),
    ),
    (
        "src/metrics.rs",
        include_str!("../fixtures/timeout-client/src/metrics.rs"),
    ),
    (
        "src/net.rs",
        include_str!("../fixtures/timeout-client/src/net.rs"),
    ),
    (
        "src/pool.rs",
        include_str!("../fixtures/timeout-client/src/pool.rs"),
    ),
    (
        "src/retry.rs",
        include_str!("../fixtures/timeout-client/src/retry.rs"),
    ),
    (
        "src/scheduler.rs",
        include_str!("../fixtures/timeout-client/src/scheduler.rs"),
    ),
    (
        "src/timeout.rs",
        include_str!("../fixtures/timeout-client/src/timeout.rs"),
    ),
];

/// The symbol the demo reasons about. `request` is the hub: it calls the
/// deadline gate, and three senders + three tests call it — all real, visible
/// CALLS edges.
pub const TARGET: &str = "symbol:src/client.rs::request";
pub const TASK: &str = "change timeout handling without breaking callers";

/// The canned edit routes requests through the configured timeout instead of
/// starting a zero-duration timer.
pub fn apply_rename_timeout_to_deadline(content: &str) -> String {
    content
        .replace("    timeout();", "    deadline();")
        .replace(
            "fn timeout()  { let _ = Timer::start(0); }",
            "fn deadline() { let _ = Timer::start(Config::default().timeout_ms); }",
        )
}

/// A directed graph edge as (source id, predicate, target id) — comparable for
/// an A→B diff without depending on edge ordering.
type Edge = (String, String, String);

fn edges(rt: &Runtime) -> Vec<Edge> {
    rt.snap
        .edges
        .iter()
        .map(|e| {
            (
                e.source.0.clone(),
                e.predicate.as_str().to_string(),
                e.target.0.clone(),
            )
        })
        .collect()
}

fn has_edge(rt: &Runtime, src: &str, pred: &str, tgt: &str) -> bool {
    edges(rt)
        .iter()
        .any(|(s, p, t)| s == src && p == pred && t == tgt)
}

/// The short names of a caller/test id list, for the
/// stage-3 line — derived from the observed graph, never
/// hardcoded, so a fixture edit cannot drift the printed
/// plan from the world it claims to come from.
fn short_names(ids: &[String]) -> String {
    ids.iter()
        .map(|id| id.rsplit(':').next().unwrap_or(id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Incoming CALLS edges to `target`, partitioned into app callers and test callers.
fn callers_and_tests(rt: &Runtime, target: &str) -> (Vec<String>, Vec<String>) {
    let mut app = Vec::new();
    let mut tests = Vec::new();
    for (src, pred, t) in edges(rt) {
        if pred == "CALLS" && t == target {
            let name = src.rsplit(':').next().unwrap_or(&src).to_string();
            if src.contains("test") || name.contains("test") {
                tests.push(src.clone());
            } else {
                app.push(src.clone());
            }
        }
    }
    (app, tests)
}

/// Extract the bundled fixture into `root` (a fresh temp dir) and put it under
/// git so the engine has a base revision to anchor rA/rB to.
fn extract_fixture(root: &Path) {
    for (rel, content) in FIXTURE {
        let dest = root.join(rel);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, content).unwrap();
    }
    git_commit(root, "fixture: timeout-client demo");
}

fn git_commit(dir: &Path, msg: &str) {
    let _ = std::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .current_dir(dir)
        .status();
    let _ = std::process::Command::new("git")
        .arg("config")
        .arg("user.email")
        .arg("demo@physis.local")
        .current_dir(dir)
        .status();
    let _ = std::process::Command::new("git")
        .arg("config")
        .arg("user.name")
        .arg("physis demo")
        .current_dir(dir)
        .status();
    let _ = std::process::Command::new("git")
        .arg("add")
        .arg("-A")
        .current_dir(dir)
        .status();
    let _ = std::process::Command::new("git")
        .arg("commit")
        .arg("-q")
        .arg("-m")
        .arg(msg)
        .current_dir(dir)
        .status();
}

fn git_rev(dir: &Path) -> String {
    std::process::Command::new("git")
        .arg("rev-parse")
        .arg("--short=7")
        .arg("HEAD")
        .current_dir(dir)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_else(|| "?".into())
        .trim()
        .to_string()
}

/// One executed `cargo test` run of the fixture: `pass`/`fail` with a
/// one-line summary, `unavailable` with the exact reason cargo could
/// not be spawned, or `skipped` when the caller passed
/// `--no-cargo-stage` (an explicit, labelled skip — never a silent
/// omission, and never printed as executed).
enum TestOutcome {
    Pass(String),
    Fail(String),
    Unavailable(String),
    Skipped(String),
}

impl TestOutcome {
    fn label(&self) -> &'static str {
        match self {
            TestOutcome::Pass(_) => "pass",
            TestOutcome::Fail(_) => "fail",
            TestOutcome::Unavailable(_) => "unavailable",
            TestOutcome::Skipped(_) => "skipped",
        }
    }

    fn summary(&self) -> &str {
        match self {
            TestOutcome::Pass(s)
            | TestOutcome::Fail(s)
            | TestOutcome::Unavailable(s)
            | TestOutcome::Skipped(s) => s,
        }
    }
}

/// The executed-tests leg of the demo: the fixture's own suite, run
/// twice — baseline (before the edit) and after (the renamed world).
struct ProjectTests {
    baseline: TestOutcome,
    after: TestOutcome,
}

impl ProjectTests {
    /// `pass` only when both runs passed; `unavailable` when cargo
    /// could not be spawned at all; `fail` when a run failed.
    fn status(&self) -> &'static str {
        match (&self.baseline, &self.after) {
            (TestOutcome::Pass(_), TestOutcome::Pass(_)) => "pass",
            (TestOutcome::Skipped(_), TestOutcome::Skipped(_)) => "skipped",
            (TestOutcome::Unavailable(_), _)
            | (_, TestOutcome::Unavailable(_))
            | (TestOutcome::Skipped(_), _)
            | (_, TestOutcome::Skipped(_)) => "unavailable",
            _ => "fail",
        }
    }
}

/// Execute the fixture's test suite in `dir`, building into
/// `target_dir` — a temp dir OUTSIDE the fixture, so the world the
/// demo observes stays clean (a `target/` inside it would pollute
/// the observed tree).
fn run_project_tests(dir: &Path, target_dir: &Path) -> TestOutcome {
    let output = match std::process::Command::new("cargo")
        .arg("test")
        .arg("--quiet")
        .arg("--offline")
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
    {
        Ok(o) => o,
        Err(e) => return TestOutcome::Unavailable(format!("cargo spawn failed: {e}")),
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    // One line: libtest's result line, or the decisive error line
    // when the suite never ran (a compile failure has no result line).
    let summary = combined
        .lines()
        .find(|l| l.contains("test result:"))
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or_else(|| {
            let error = combined
                .lines()
                .find(|l| l.contains("error"))
                .map(str::trim);
            match (output.status.code(), error) {
                (Some(code), Some(e)) => format!("exit {code}: {e}"),
                (Some(code), None) => format!("exit {code}: no test result line"),
                (None, _) => "no exit code (killed)".to_string(),
            }
        });
    if output.status.success() {
        TestOutcome::Pass(summary)
    } else {
        TestOutcome::Fail(summary)
    }
}

/// The seven-stage loop. Mirrors `cmd_computer`'s receipts but drives a change.
pub fn cmd_demo(json: bool, skip_cargo_stage: bool) -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("physis-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    extract_fixture(&dir);

    // Executed baseline: the fixture is a real crate, so its tests run
    // BEFORE the first observation — both revisions below then contain
    // the same files and the A→B delta stays exactly the rename.
    let target_dir =
        std::env::temp_dir().join(format!("physis-demo-target-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&target_dir);
    let baseline = if skip_cargo_stage {
        TestOutcome::Skipped("--no-cargo-stage: project tests not executed by request".into())
    } else {
        run_project_tests(&dir, &target_dir)
    };

    // 1. OBSERVE → revision A
    let cfg = DiscoverConfig::default();
    let (rt_a, found) = Runtime::observe(&dir, &cfg)?;
    let rev_a = git_rev(&dir);
    let entities = rt_a.snap.entities.len();
    let relations = rt_a.snap.edges.len();

    // Target integrity: the demo is only honest if the symbol it reasons about
    // is actually in the world it observed.
    if !rt_a.snap.entities.contains_key(TARGET) {
        anyhow::bail!(
            "demo fixture drifted: target `{TARGET}` not observed in rev {rev_a}; \
             rebuild the fixture and re-embed"
        );
    }

    // 2. ASK — the bounded intent + the focused object.
    // 3. PLAN FROM THE WORLD — callers, tests, depends-on, context budget.
    let (callers, tests) = callers_and_tests(&rt_a, TARGET);
    let pkt = rt_a.compile_context(TASK, 800, Some(TARGET));
    let selected_context: Vec<_> = pkt
        .candidates
        .iter()
        .filter(|candidate| candidate.selected)
        .map(|candidate| {
            serde_json::json!({
                "id": candidate.id,
                "kind": candidate.kind,
                "reason": candidate.reason.as_ref().map(|reason| format!("{reason:?}")),
            })
        })
        .collect();
    let depends_on: Vec<String> = edges(&rt_a)
        .iter()
        .filter(|(s, p, _)| s == TARGET && p == "CALLS")
        .map(|(_, _, t)| t.clone())
        .collect();
    let engine = rt_a.engine();
    let request_source = physis_search::explore(
        &rt_a.snap,
        &engine,
        TARGET,
        Some(TARGET),
        &physis_search::ExploreConfig {
            budget: 800,
            max_source_files: 1,
            ..Default::default()
        },
    );
    let timer_source = physis_search::explore(
        &rt_a.snap,
        &engine,
        "file:src/timeout.rs",
        Some("file:src/timeout.rs"),
        &physis_search::ExploreConfig {
            budget: 800,
            max_source_files: 1,
            ..Default::default()
        },
    );

    // 4. ACT — the canonical write path. The only mutation the runtime exposes.
    let original = std::fs::read_to_string(dir.join("src/client.rs")).unwrap();
    let edited = apply_rename_timeout_to_deadline(&original);
    if edited == original {
        anyhow::bail!("demo edit matched no source; refusing a no-op action");
    }
    let receipt = rt_a.write_object("file:src/client.rs", &edited)?;
    git_commit(&dir, "deadline: use configured request timeout");
    let rev_b = git_rev(&dir);

    // 5. RE-OBSERVE → revision B. Diff the edge sets; the change must be bounded.
    let rt_b = Runtime::load(&dir)?;
    let before = edges(&rt_a);
    let after = edges(&rt_b);
    let before_set: BTreeSet<Edge> = before.iter().cloned().collect();
    let after_set: BTreeSet<Edge> = after.iter().cloned().collect();
    let added: Vec<&Edge> = after_set.difference(&before_set).collect();
    let removed: Vec<&Edge> = before_set.difference(&after_set).collect();

    // 6. VERIFY — structural assertions AND the executed tests.
    let observed_client = std::fs::read_to_string(dir.join("src/client.rs"))?;
    let checks: Vec<(&str, bool)> = vec![
        (
            "request CALLS deadline (change applied)",
            has_edge(&rt_b, TARGET, "CALLS", "symbol:src/client.rs::deadline"),
        ),
        (
            "deadline passes configured timeout (source check)",
            observed_client.contains("Timer::start(Config::default().timeout_ms)")
                && !observed_client.contains("Timer::start(0)"),
        ),
        (
            "request CALLS retry (behavior preserved)",
            has_edge(&rt_b, TARGET, "CALLS", "symbol:src/client.rs::retry"),
        ),
        (
            "request CALLS metrics (behavior preserved)",
            has_edge(&rt_b, TARGET, "CALLS", "symbol:src/client.rs::metrics"),
        ),
        (
            "request CALLS log (behavior preserved)",
            has_edge(&rt_b, TARGET, "CALLS", "symbol:src/client.rs::log"),
        ),
        (
            "request no longer CALLS timeout (old path removed)",
            !has_edge(&rt_b, TARGET, "CALLS", "symbol:src/client.rs::timeout"),
        ),
        (
            "send_a still CALLS request (public API unchanged)",
            has_edge(&rt_b, "symbol:src/client.rs::send_a", "CALLS", TARGET),
        ),
        (
            "request_test_a still CALLS request (tests still cover target)",
            has_edge(
                &rt_b,
                "symbol:src/client.rs::request_test_a",
                "CALLS",
                TARGET,
            ),
        ),
        (
            "bounded source expansion shows request body",
            request_source.sources.iter().any(|source| {
                source.id == "file:src/client.rs"
                    && source.text.contains("pub fn request")
                    && source.text.contains("timeout();")
            }),
        ),
        (
            "bounded source expansion shows Timer implementation",
            timer_source.sources.iter().any(|source| {
                source.id == "file:src/timeout.rs" && source.text.contains("pub struct Timer")
            }),
        ),
        (
            "source expansions have fresh hashes at observed Git revision",
            !rev_a.is_empty()
                && [
                    (&request_source, "file:src/client.rs"),
                    (&timer_source, "file:src/timeout.rs"),
                ]
                .into_iter()
                .all(|(packet, id)| {
                    packet.sources.iter().any(|source| {
                        source.id == id
                            && source.freshness == physis_search::explore::Freshness::Fresh
                            && !source.hash.is_empty()
                            && !source.truncated
                    })
                }),
        ),
    ];
    let structural_ok = checks.iter().all(|(_, ok)| *ok);
    // The executed leg, re-run against the renamed world.
    let project_tests = ProjectTests {
        baseline,
        after: if skip_cargo_stage {
            TestOutcome::Skipped("--no-cargo-stage: project tests not executed by request".into())
        } else {
            run_project_tests(&dir, &target_dir)
        },
    };
    // Verdict: PASS needs every structural check AND both executed
    // runs — or, when the cargo stage was explicitly skipped
    // (`skipped`), every structural check alone, with the skip
    // labelled in stage 6. UNVERIFIABLE when cargo could not be
    // spawned at all (any spawn error counts, reported with its
    // exact reason); FAIL otherwise.
    let verdict = if project_tests.status() == "unavailable" {
        "UNVERIFIABLE"
    } else if structural_ok && matches!(project_tests.status(), "pass" | "skipped") {
        "PASS"
    } else {
        "FAIL"
    };
    // Blast radius: every changed edge must be confined to the timeout/deadline
    // symbol family in src/client.rs.
    let blast_radius: Vec<String> = added
        .iter()
        .chain(removed.iter())
        .filter(|(s, p, t)| {
            p == "CALLS"
                && !t.contains("deadline")
                && !t.contains("timeout")
                && !t.contains("request")
                && !(s == "symbol:src/client.rs::deadline" && t == "symbol:src/config.rs::default")
        })
        .map(|(s, p, t)| format!("{s} --{p}--> {t}"))
        .collect();

    // 7. MEMORY — the engine appends an observation to the same log it reads.
    let outcome =
        format!("request deadline uses configured timeout in src/client.rs; constraint={verdict}");
    let mem = physis_kernel::Observation::new("memory", format!("memory:demo.{rev_b}"))
        .with_body(format!("text=physis demo · outcome={outcome}"))
        .by("physis-demo");
    rt_b.append_observation(mem)?;

    let log = rt_b.observations();
    let memory_lines: Vec<String> = log
        .iter()
        .filter(|o| o.subject.starts_with("write|src/client.rs") || o.source.0 == "memory")
        .map(|o| format!("  {} {} {} {}", o.seq, o.source.0, o.subject, o.body))
        .collect();

    // Tests still hit the target after the rename.
    let tests_pass = has_edge(
        &rt_b,
        "symbol:src/client.rs::request_test_a",
        "CALLS",
        TARGET,
    );

    let text = render(
        &dir,
        entities,
        relations,
        &rev_a,
        &rev_b,
        &callers,
        &tests,
        &pkt,
        &request_source,
        &timer_source,
        &depends_on,
        &receipt,
        &added,
        &removed,
        &checks,
        &blast_radius,
        &memory_lines,
        tests_pass,
        &project_tests,
        verdict,
    );
    crate::render::emit(
        json,
        &serde_json::json!({
            "world": {
                "files": found.files, "dirs": found.dirs, "rust_files": found.rust_files,
                "entities": entities, "relations": relations,
                "revision_a": rev_a, "revision_b": rev_b,
            },
            "target": TARGET,
            "task": TASK,
            "plan": {
                "callers": callers, "tests": tests,
                "depends_on": depends_on,
                "context": {
                    "selected_objects": pkt.stats.selected_objects,
                    "selected_tokens": pkt.stats.selected_tokens,
                    "budget": pkt.stats.budget,
                    "utilization": pkt.stats.utilization,
                    "embedder": pkt.embedder_label,
                    "semantic": pkt.embedder_semantic,
                    "selected": selected_context,
                },
                "source_expansion": {
                    "snapshot_git_revision": rev_a,
                    "world_revision": rt_a.snap.revision,
                    "request": request_source,
                    "timer": timer_source,
                },
            },
            "act": {
                "file": "src/client.rs",
                "added_symbols": receipt.added_symbols,
                "removed_symbols": receipt.removed_symbols,
                "observations_added": receipt.observations_added,
            },
            "delta": {
                "added": added.iter().map(|(s, p, t)| format!("{s} --{p}--> {t}")).collect::<Vec<_>>(),
                "removed": removed.iter().map(|(s, p, t)| format!("{s} --{p}--> {t}")).collect::<Vec<_>>(),
            },
            "verify": {
                "checks": checks.iter().map(|(name, ok)| (name, ok)).collect::<Vec<_>>(),
                "blastradius_empty": blast_radius.is_empty(),
                "project_tests": {
                    "status": project_tests.status(),
                    "baseline": project_tests.baseline.summary(),
                    "after": project_tests.after.summary(),
                },
            },
            "memory": memory_lines,
            "verdict": verdict,
            "world_path": dir.display().to_string(),
        }),
        &text,
    );
    // The target dir is pure build cache: the world above is left
    // for inspection, the cache is not.
    let _ = std::fs::remove_dir_all(&target_dir);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render(
    dir: &Path,
    entities: usize,
    relations: usize,
    rev_a: &str,
    rev_b: &str,
    callers: &[String],
    tests: &[String],
    pkt: &physis_search::CompiledContext,
    request_source: &physis_search::ExplorePacket,
    timer_source: &physis_search::ExplorePacket,
    depends_on: &[String],
    receipt: &physis_runtime::WriteReceipt,
    added: &[&Edge],
    removed: &[&Edge],
    checks: &[(&str, bool)],
    blast_radius: &[String],
    memory_lines: &[String],
    tests_pass: bool,
    project_tests: &ProjectTests,
    verdict: &str,
) -> String {
    let mut o = String::new();
    o += "physis demo — change the world, deterministically\n\n";
    o += &format!("stage 1 — OBSERVE\n   {entities} entities, {relations} relations\n   revision: {rev_a}\n\n");
    o += &format!("stage 2 — ASK\n   goal: \"{TASK}\"\n   focus: {TARGET}\n\n");
    o += "stage 3 — PLAN FROM THE WORLD\n";
    o += &format!(
        "   callers: {} ({}) — CALLS …::request\n   tests: {} ({}) — CALLS …::request\n",
        callers.len(),
        short_names(callers),
        tests.len(),
        short_names(tests),
    );
    o += &format!("   depends on: {}\n", depends_on.join(", "));
    o += &format!(
        "   context packet: {}/{} heuristic tok · {} · semantic: {}\n",
        pkt.stats.selected_tokens, pkt.stats.budget, pkt.embedder_label, pkt.embedder_semantic
    );
    o += &format!(
        "   budget utilization: {:.1}%\n",
        pkt.stats.utilization * 100.0
    );
    o += "   selected evidence (id — compiler reason):\n";
    for candidate in pkt.candidates.iter().filter(|candidate| candidate.selected) {
        o += &format!(
            "     [{}] {} — {}\n",
            candidate.kind,
            candidate.id,
            crate::render::reason_text(candidate)
        );
    }
    o += "   heuristic units are not API tokens or billing measurements\n\n";
    o +=
        &format!(
        "stage 3b — BOUNDED SOURCE EXPANSION (snapshot Git revision {rev_a}; world revision {})\n",
        request_source.world_revision.as_deref().unwrap_or("unavailable")
    );
    o += &format!(
        "   request symbol:\n{}",
        physis_search::render_packet(request_source)
    );
    o += &format!(
        "   Timer file (explicit focus):\n{}\n",
        physis_search::render_packet(timer_source)
    );
    o += "stage 4 — ACT (canonical write path)\n";
    o += "   edit src/client.rs: replace zero-duration timeout with configured deadline\n";
    o += &format!(
        "   wrote {} ({} bytes) → +{} observations, revision {}\n",
        receipt.id, receipt.bytes_written, receipt.observations_added, rev_b
    );
    o += &format!(
        "   added symbols: {:?}\n   removed symbols: {:?}\n\n",
        receipt.added_symbols, receipt.removed_symbols
    );
    o += "stage 5 — RE-OBSERVE\n";
    o += &format!("   revision: {rev_b}\n");
    for (s, p, t) in added {
        o += &format!("   +1 {s} --{p}--> {t}\n");
    }
    for (s, p, t) in removed {
        o += &format!("   -1 {s} --{p}--> {t}\n");
    }
    o += "\n";
    o += "stage 6 — VERIFY\n";
    for (name, ok) in checks {
        o += &format!("   [{}] {}\n", if *ok { "PASS" } else { "FAIL" }, name);
    }
    // The executed leg: what `cargo test` said, per run — or the
    // exact reason it never ran.
    o += if project_tests.status() == "skipped" {
        "   project tests (skipped: --no-cargo-stage)\n"
    } else {
        "   project tests (executed: cargo test)\n"
    };
    o += &format!(
        "   baseline: {} — {}\n",
        project_tests.baseline.label(),
        project_tests.baseline.summary(),
    );
    o += &format!(
        "   after: {} — {}\n",
        project_tests.after.label(),
        project_tests.after.summary(),
    );
    // `tests_pass` is an edge: the fixture's test still CALLS the target.
    // It is not the executed suite, so it may never be printed as plain
    // "tests" beside the `cargo test` lines above.
    o += &format!(
        "   constraint: {verdict} · blast radius: {} · structural test coverage: {}\n\n",
        if blast_radius.is_empty() {
            "NONE".to_string()
        } else {
            format!("{:?}", blast_radius)
        },
        if tests_pass { "PASS" } else { "FAIL" },
    );
    o += "stage 7 — MEMORY\n";
    o += &format!("   remembered in revision {rev_b}\n");
    for line in memory_lines {
        o += &format!("   {line}\n");
    }
    o += &format!("\n   world left at {}\n", dir.display());
    o
}

#[cfg(test)]
mod tests {
    use super::{apply_rename_timeout_to_deadline, ProjectTests, TestOutcome, FIXTURE};

    #[test]
    fn timeout_edit_uses_configured_duration_and_replaces_old_gate() {
        let client = FIXTURE
            .iter()
            .find(|(path, _)| *path == "src/client.rs")
            .map(|(_, contents)| *contents)
            .expect("client fixture exists");
        let changed = apply_rename_timeout_to_deadline(client);
        assert!(changed.contains("    deadline();"));
        assert!(changed.contains("Timer::start(Config::default().timeout_ms)"));
        assert!(!changed.contains("timeout();"));
        assert!(!changed.contains("Timer::start(0)"));
    }

    #[test]
    fn skipped_cargo_stage_is_labelled_skipped_never_executed() {
        let skipped = || {
            TestOutcome::Skipped("--no-cargo-stage: project tests not executed by request".into())
        };
        let t = ProjectTests {
            baseline: skipped(),
            after: skipped(),
        };
        assert_eq!(t.status(), "skipped");
        assert_eq!(t.baseline.label(), "skipped");
        assert_eq!(
            t.baseline.summary(),
            "--no-cargo-stage: project tests not executed by request"
        );
        // A half-skipped pair is not a pass: it degrades to
        // unavailable, never to a silent success.
        let mixed = ProjectTests {
            baseline: TestOutcome::Pass("ok".into()),
            after: skipped(),
        };
        assert_eq!(mixed.status(), "unavailable");
    }
}
