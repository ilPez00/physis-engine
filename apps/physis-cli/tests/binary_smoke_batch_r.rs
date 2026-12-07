//! Batch R of the G2 coverage plan: read-only verbs proven against a scratch world.
//!
//! Each test runs the real cargo-fresh binary (`CARGO_BIN_EXE_physis`) on a
//! two-file tree observed once, and asserts exit code plus one property that was
//! **read from the binary first** — the captured outputs are in
//! `research/loops/results/g2-coverage/probe-candidates.txt` and
//! `.../probe-candidates2.txt`. Nothing here asserts a guess.
//!
//! Only invariants that do not depend on the host are asserted: the harness
//! adapter registry contributes observations and entities, so entity and
//! observation counts are never pinned (the measured 9 entities included three
//! adapters). Symbol counts, object ids and triples come from the two files and
//! are stable.
//!
//! Verbs deliberately left to other batches are listed in
//! `docs/superpowers/specs/2026-11-14-g2-coverage-plan.md`.

use std::path::Path;
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_physis")
}

fn run_in(dir: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(bin());
    cmd.args(args).stdin(std::process::Stdio::null());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    cmd.output()
        .expect("the built physis binary must be spawnable")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A two-file world, observed once: `lib.rs` defines `alpha` and `gamma`, and
/// `gamma` calls `alpha`; `notes.md` supplies two document objects.
fn world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub fn alpha() -> u32 { 41 }\npub fn gamma() -> u32 { alpha() }\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("notes.md"),
        "# Notes\nalpha is the entry point.\n",
    )
    .unwrap();
    let observed = run_in(None, &["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(observed.status.success(), "{}", err(&observed));
    dir
}

/// Run a verb with `--path <world>`, requiring exit 0 and one substring.
fn read_only(world: &Path, args: &[&str], must_contain: &str) -> String {
    let path = world.to_str().unwrap();
    let mut full = args.to_vec();
    full.extend_from_slice(&["--path", path]);
    let o = run_in(None, &full);
    assert!(
        o.status.success(),
        "`physis {}` must exit 0: {}",
        args.join(" "),
        err(&o)
    );
    let text = out(&o);
    assert!(
        text.contains(must_contain),
        "`physis {}` must print {:?}: {text}",
        args.join(" "),
        must_contain
    );
    text
}

#[test]
fn capabilities_reports_the_tool_surface_and_the_world_size() {
    let w = world();
    let text = read_only(w.path(), &["capabilities"], "tools");
    assert!(
        text.starts_with("physis mcp 2025-06-18"),
        "the protocol line must lead: {text}"
    );
    // The contract is "a positive tool count", not today's number: the
    // deliberate-update catalogue pin lives in physis-mcp's tests. Freezing
    // the count here broke on every catalogue addition (2026-11-19: the
    // flow/tms merges moved 141 -> 145 and this pin failed on main).
    let count: usize = text
        .split("tools")
        .next()
        .and_then(|head| head.split_whitespace().last())
        .and_then(|n| n.parse().ok())
        .expect("a numeric tool count before 'tools'");
    assert!(count > 0, "the tool surface must be non-empty: {text}");
    assert!(
        text.contains("observations") && text.contains("entities"),
        "the world size must be stated: {text}"
    );
}

#[test]
fn changes_replays_the_log_in_sequence_order() {
    let w = world();
    // Discovery sorts paths (scan.rs `paths.sort()`), so the order is
    // deterministic; the invariant under test is ascending sequence replay,
    // not which file a probe host happened to read first. The old pin
    // "#0 [fs] file:notes.md" was readdir-order-dependent and false on any
    // host where the sorted order puts lib.rs first (audit 2026-11-19).
    let text = read_only(w.path(), &["changes"], "file:lib.rs");
    let seqs: Vec<u64> = text
        .lines()
        .filter_map(|l| l.strip_prefix('#'))
        .filter_map(|rest| rest.split(' ').next())
        .filter_map(|n| n.parse().ok())
        .collect();
    assert!(seqs.len() >= 2, "expected numbered rows: {text}");
    assert_eq!(
        seqs.first(),
        Some(&0),
        "the log must start at seq 0: {text}"
    );
    assert!(
        seqs.windows(2).all(|p| p[0] < p[1]),
        "changes must replay in strictly ascending sequence order: {text}"
    );
    assert!(
        text.contains("file:notes.md"),
        "both observed files must appear: {text}"
    );
    assert!(
        text.contains("symbol:lib.rs::alpha") || text.contains("fn alpha"),
        "the log must carry the symbol it observed: {text}"
    );
}

#[test]
fn architecture_counts_what_the_scan_derived() {
    let w = world();
    let text = read_only(w.path(), &["architecture"], "SYMBOLS 2");
    for section in ["PACKAGES", "MODULES", "TESTS", "ENTITIES", "RELATIONS"] {
        assert!(text.contains(section), "missing section {section}: {text}");
    }
    assert!(
        text.contains("REVISION "),
        "the answer must name the revision it describes: {text}"
    );
}

#[test]
fn health_says_all_subsystems_ok() {
    let w = world();
    let text = read_only(w.path(), &["health"], "all subsystems ok");
    assert_eq!(text.trim(), "all subsystems ok");
}

#[test]
fn memory_answers_an_honest_empty() {
    let w = world();
    let text = read_only(w.path(), &["memory"], "0 note(s)");
    assert!(
        text.lines().count() <= 3,
        "an empty memory is one line, not a page: {text}"
    );
}

#[test]
fn cognition_reports_zero_decisions_with_its_columns() {
    let w = world();
    let text = read_only(w.path(), &["cognition"], "DECISIONS");
    for column in [
        "BY_BACKEND",
        "ESCALATIONS",
        "DETERMINISTIC_OPS",
        "GENERATED_OPS",
    ] {
        assert!(text.contains(column), "missing {column}: {text}");
    }
    assert!(
        text.contains("(none)"),
        "an empty backend table must say so rather than omit the row: {text}"
    );
}

#[test]
fn export_relate_emits_a_cypher_script_with_its_scope_summary() {
    let w = world();
    let text = read_only(w.path(), &["export-relate"], "// physis export-relate");
    assert!(
        text.contains("summary:"),
        "the script must state what it dropped: {text}"
    );
    assert!(
        text.contains("export-relate"),
        "the script must be identifiable: {text}"
    );
}

#[test]
fn explain_returns_the_triples_behind_the_question() {
    let w = world();
    let text = read_only(
        w.path(),
        &["explain", "what depends on alpha?"],
        "symbol:lib.rs::gamma --CALLS--> symbol:lib.rs::alpha",
    );
    assert!(
        text.contains("file:lib.rs --DEFINES-->"),
        "explain must show the defining edge too: {text}"
    );
}

#[test]
fn verify_reports_unmodeled_rather_than_a_pass() {
    let w = world();
    let text = read_only(w.path(), &["verify", "alpha"], "UNMODELED");
    assert!(
        text.contains("alpha"),
        "the verdict must name its subject: {text}"
    );
}

#[test]
fn flows_names_its_start_symbol_and_its_coverage_gap() {
    let w = world();
    let text = read_only(w.path(), &["flows", "gamma"], "flow from gamma");
    assert!(
        text.contains("honest coverage"),
        "a flow must state its coverage rather than imply completeness: {text}"
    );
}

#[test]
fn context_builds_a_bounded_packet_for_one_object() {
    let w = world();
    let text = read_only(w.path(), &["context", "file:lib.rs"], "OBJECT\nfile:lib.rs");
    for section in ["PURPOSE", "DEFINED IN", "BUDGET"] {
        assert!(text.contains(section), "missing {section}: {text}");
    }
}

#[test]
fn as_of_answers_against_an_earlier_sequence() {
    let w = world();
    let path = w.path().to_str().unwrap();
    let o = run_in(
        None,
        &["as-of", "--until-seq", "6", "what depends on alpha?", path],
    );
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("symbol:lib.rs::gamma --CALLS--> symbol:lib.rs::alpha"),
        "the past-tense answer must carry the same observed triples: {text}"
    );
}

#[test]
fn object_list_reads_the_graph_from_the_working_directory() {
    let w = world();
    let o = run_in(Some(w.path()), &["object", "list"]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    for expected in [
        "file:lib.rs [file] lib.rs",
        "symbol:lib.rs::alpha [symbol] fn alpha",
        "document:notes.md::h1 [document] Notes",
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
}

#[test]
fn trace_list_says_no_traces_recorded_instead_of_an_empty_table() {
    let w = world();
    let text = read_only(w.path(), &["trace", "list"], "no traces recorded");
    assert!(
        text.contains("sys1_trace_log"),
        "the honest empty must say what would write one: {text}"
    );
}

#[test]
fn fixture_list_says_no_fixtures_recorded() {
    let w = world();
    let text = read_only(w.path(), &["fixture", "list"], "no fixtures recorded");
    assert!(
        text.contains("solve"),
        "the honest empty must name the writer: {text}"
    );
}

/// The soft-refusal shape, pinned so a change to it is visible: `dependencies`
/// on an unobserved target exits 0 and says "no rows" in words. (Card 9 recorded
/// the same softness in `context`, `observe` and `read`.)
#[test]
fn dependencies_answers_no_rows_without_failing() {
    let w = world();
    let text = read_only(w.path(), &["dependencies", "alpha"], "no rows");
    assert!(
        text.contains("Verify the object id"),
        "a no-match must tell the reader how to check it: {text}"
    );
}
