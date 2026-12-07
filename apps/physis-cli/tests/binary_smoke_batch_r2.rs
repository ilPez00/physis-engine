//! Batch R, slice 2 of the G2 coverage plan: read-only verbs proven against a
//! scratch world.
//!
//! Every asserted string was read from the binary first; the probes are
//! `research/loops/results/g2-coverage/probe-slice2.txt` and
//! `.../probe-slice2b.txt`. Host-dependent values (entity/observation counts,
//! world revisions) are never pinned.
//!
//! Two batch-R verbs from the plan are deliberately absent: `related` needs the
//! interview corpus (rc 1, `corpus walk failed`) and `lineage` writes
//! `openlineage.jsonl` into the working directory rather than a `--path` tree.
//! Both are settled in `.superpowers/sdd/2026-11-14-g2-slice2/report.md`.

use std::path::Path;
use std::process::{Command, Output};

fn run_in(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Two files observed once: `lib.rs` defines `alpha` and `gamma`, `gamma` calls
/// `alpha`; `notes.md` supplies two document objects.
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
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

/// A verb taking `--path <world>`, requiring exit 0 and one substring.
fn read_only(world: &Path, args: &[&str], must_contain: &str) -> String {
    let path = world.to_str().unwrap();
    let mut full = args.to_vec();
    full.extend_from_slice(&["--path", path]);
    let o = run_in(&full);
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
fn accuracy_reports_inconclusive_rather_than_a_rate_from_nothing() {
    let w = world();
    let text = read_only(w.path(), &["accuracy"], "0 scored, 0 unverifiable");
    assert!(
        text.contains("INCONCLUSIVE"),
        "no scored verdicts must not read as a met rate: {text}"
    );
}

#[test]
fn decide_states_its_state_and_an_empty_candidate_set() {
    let w = world();
    let text = read_only(w.path(), &["decide"], "STATE");
    assert!(
        text.contains("CANDIDATES") && text.contains("(none)"),
        "an empty candidate set must be shown, not omitted: {text}"
    );
}

#[test]
fn processes_names_the_entry_points_it_found() {
    let w = world();
    let text = read_only(w.path(), &["processes"], "entry points (depth 4)");
    assert!(
        text.contains("lib.rs::gamma"),
        "gamma is the only entry point in this world: {text}"
    );
}

#[test]
fn tools_lists_the_callable_surface_with_its_arguments() {
    let o = run_in(&["tools"]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("physis.search") && text.contains("physis.context"),
        "the tool list must name its tools: {text}"
    );
    assert!(
        text.contains("args:"),
        "each row must show its arguments: {text}"
    );
}

#[test]
fn cost_says_inconclusive_when_no_meter_observation_exists() {
    let w = world();
    let o = run_in(&["cost", w.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("ENERGY (derived, not stored)"),
        "the derivation must be labelled: {text}"
    );
    assert!(
        text.contains("INCONCLUSIVE"),
        "no meter observations must not be costed as zero: {text}"
    );
}

#[test]
fn ontology_export_emits_owl_turtle() {
    let w = world();
    let o = run_in(&["ontology-export", w.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("@prefix owl: <http://www.w3.org/2002/07/owl#>"),
        "the Turtle header must be present: {text}"
    );
    assert!(
        text.contains("owl:Class"),
        "the export must declare classes: {text}"
    );
}

#[test]
fn compose_reports_shared_terms_and_the_operations_it_could_run() {
    let w = world();
    let text = read_only(
        w.path(),
        &["compose", "file:lib.rs", "file:notes.md"],
        "shared terms (lexical)",
    );
    assert!(
        text.contains("[graph] link (needs confirm)"),
        "a mutation candidate must be marked confirm-gated: {text}"
    );
}

#[test]
fn navigate_walks_one_predicate_and_shows_the_edge() {
    let w = world();
    let text = read_only(
        w.path(),
        &["navigate", "--in", "CALLS", "alpha"],
        "edge(s) for alpha",
    );
    assert!(
        text.contains("symbol:lib.rs::gamma --CALLS--> symbol:lib.rs::alpha"),
        "the traversed edge must be shown with its evidence: {text}"
    );
}

#[test]
fn search_resolves_a_name_to_a_canonical_id() {
    let w = world();
    let text = read_only(w.path(), &["search", "alpha"], "symbol:lib.rs::alpha");
    assert!(
        text.contains("fn alpha"),
        "a symbol hit must carry its signature: {text}"
    );
}

#[test]
fn explore_states_freshness_against_the_world_revision() {
    let w = world();
    let text = read_only(
        w.path(),
        &["explore", "what depends on alpha?"],
        "WORLD_REVISION",
    );
    assert!(
        text.contains("SOURCE_OBJECTS 2 FRESH 2 STALE 0"),
        "every source object must be accounted for as fresh or stale: {text}"
    );
}

#[test]
fn attribute_says_insufficient_history_instead_of_inventing_a_cause() {
    let w = world();
    let text = read_only(w.path(), &["attribute", "alpha"], "ATTRIBUTION alpha");
    assert!(
        text.contains("insufficient-history"),
        "no dated events means no claimed cause: {text}"
    );
}

/// A real refusal, not a soft one: the cypher surface is disabled by default and
/// says so with a non-zero exit and the switch that would enable it.
#[test]
fn cypher_refuses_with_the_switch_that_would_enable_it() {
    let w = world();
    let path = w.path().to_str().unwrap();
    let o = run_in(&["cypher", "what depends on alpha?", "--path", path]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "a disabled surface must not exit 0: stdout={} stderr={}",
        out(&o),
        err(&o)
    );
    let combined = format!("{}{}", out(&o), err(&o));
    assert!(
        combined.contains("disabled") && combined.contains("PHYSIS_CYPHER=1"),
        "the refusal must name the switch: {combined}"
    );
}
