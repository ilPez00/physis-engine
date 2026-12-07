//! The control surface's invocation contract, pinned on the built binary.
//!
//! The read model is unit-tested; this checks the binary reaches it and that the
//! three-valued honesty survives the CLI: a FAIL is shown with its line,
//! UNVERIFIABLE is not folded into pass and is not a failure, and a filtered
//! empty result names the filter.

use std::process::Command;

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .output()
        .expect("the built physis binary must be spawnable");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let loops = dir.path().join("research/loops");
    for sub in ["experiments", "results", "repair"] {
        std::fs::create_dir_all(loops.join(sub)).expect("mkdir");
    }
    std::fs::write(
        loops.join("experiments/queue.tsv"),
        "dev-x\tdev\tdone\t600\tcargo test\n",
    )
    .expect("queue");
    std::fs::write(
        loops.join("results/r.jsonl"),
        "{\"card\":\"dev-x\",\"verdict\":\"FAIL\",\"why\":\"gate red\"}\n\
         {\"card\":\"dev-y\",\"verdict\":\"UNVERIFIABLE\",\"why\":\"no binary\"}\n\
         {\"card\":\"dev-z\",\"verdict\":\"PASS\",\"why\":\"ok\"}\n",
    )
    .expect("results");
    std::fs::write(
        loops.join("experiments/findings.tsv"),
        "20261122T000000Z\texp-a\t0\t1.5\tlog\tok\n\
         20261122T000001Z\texp-b\t2\t0.5\tlog\tboom\n\
         20261122T000002Z\tdev-x\t0\t0.2\tlog\tcarded\n",
    )
    .expect("findings");
    std::fs::write(
        loops.join("repair/gate-fmt.md"),
        "---\nid: gate-fmt\nstatus: todo\n---\nbody\n",
    )
    .expect("repair");
    dir
}

#[test]
fn status_shows_the_failure_line_and_keeps_unverifiable_apart() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "status", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("FAIL dev-x: gate red"), "{out}");
    assert!(out.contains("1 UNVERIFIABLE"), "{out}");
    assert!(
        !out.contains("FAIL dev-y"),
        "UNVERIFIABLE must not be listed as a failure: {out}"
    );
}

#[test]
fn health_reports_every_source() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "health", "--path", path]);
    assert!(ok, "{err}");
    for needle in [
        "queue", "results", "repair", "day-loop", "lab", "aoe", "aos",
    ] {
        assert!(out.contains(needle), "health must name `{needle}`: {out}");
    }
}

#[test]
fn lab_reports_findings_pass_and_fail() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "lab", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("findings: 3"), "{out}");
    assert!(out.contains("2 pass"), "{out}");
    assert!(out.contains("1 fail"), "{out}");
    assert!(
        out.contains("[dev/done]"),
        "finding must name its card: {out}"
    );
    assert!(
        out.contains("[no card]"),
        "an uncarded finding must say so: {out}"
    );
}

#[test]
fn brief_names_the_next_action() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "brief", "--path", path]);
    assert!(ok, "{err}");
    for needle in [
        "queue:",
        "gates:",
        "lab:",
        "blockers:",
        "sessions:",
        "aos:",
        "next:",
    ] {
        assert!(out.contains(needle), "brief must name `{needle}`: {out}");
    }
    assert!(out.contains("gate-fmt"), "the blocker drives next: {out}");
}

fn run_env(args: &[&str], envs: &[(&str, &str)]) -> (bool, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis"));
    cmd.args(args);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let out = cmd
        .output()
        .expect("the built physis binary must be spawnable");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn config_reports_effective_values_and_sources() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run_env(
        &["control", "config", "--path", path, "--tail", "7"],
        &[("PHYSIS_CONTROL_TAIL", "3")],
    );
    assert!(ok, "{err}");
    assert!(out.contains(path), "{out}");
    assert!(out.contains("7 (flag)"), "an explicit flag wins: {out}");

    let (ok, out, err) = run_env(
        &["control", "config", "--tail", "12"],
        &[("PHYSIS_CONTROL_TAIL", "3")],
    );
    assert!(ok, "{err}");
    assert!(
        out.contains("3 (env)"),
        "a default falls back to env: {out}"
    );

    let (ok, out, err) = run_env(&["control", "config"], &[("PHYSIS_CONTROL_ROOT", path)]);
    assert!(ok, "{err}");
    assert!(out.contains(&format!("{path} (env)")), "{out}");
}

#[test]
fn status_honors_config_root_without_a_flag() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run_env(&["control", "status"], &[("PHYSIS_CONTROL_ROOT", path)]);
    assert!(ok, "{err}");
    assert!(out.contains("PHYSIS / CONTROL"), "{out}");
    assert!(out.contains(path), "{out}");
    assert!(out.contains("FAIL dev-x: gate red"), "{out}");
}

#[test]
fn cues_resume_reconstructs_state() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "cues", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("[resume]"), "{out}");
    assert!(out.contains("queue 1"), "{out}");
}

#[test]
fn cues_failure_returns_the_packet_and_the_fail_line() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "cues", "--failure", "gate", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("[repair] gate-fmt"), "{out}");
    assert!(out.contains("gate red"), "{out}");
}

#[test]
fn cues_file_delivers_the_invariant_for_a_path() {
    let dir = fixture();
    std::fs::create_dir_all(dir.path().join("docs/plans")).expect("mkdir");
    std::fs::write(
        dir.path().join("docs/plans/p.md"),
        "engine.rs invariant: never write the store outside act.\n",
    )
    .expect("plan");
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "cues", "--file", "engine.rs", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("[invariant]"), "{out}");
    assert!(out.contains("never write"), "{out}");
}

#[test]
fn cues_release_delivers_the_version() {
    let dir = fixture();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"9.9.9\"\n",
    )
    .expect("manifest");
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "cues", "--release", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("[version]"), "{out}");
    assert!(out.contains("9.9.9"), "{out}");
}

#[test]
fn explain_names_the_queue_row_the_verdict_and_the_next_step() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "explain", "dev-x", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("EXPLAIN dev-x"), "{out}");
    assert!(out.contains("queue:   done"), "{out}");
    assert!(out.contains("verdict: FAIL — gate red"), "{out}");
    assert!(
        out.contains("[research/loops/results/r.jsonl:1] FAIL"),
        "{out}"
    );
    assert!(out.contains("repair:  (none recorded)"), "{out}");
    assert!(out.contains("binding: unbound"), "{out}");
    assert!(out.contains("no repair packet recorded"), "{out}");
}

#[test]
fn explain_against_reports_what_changed_since_that_receipt() {
    let dir = fixture();
    let loops = dir.path().join("research/loops/results");
    std::fs::write(
        loops.join("old.jsonl"),
        "{\"card\":\"dev-x\",\"verdict\":\"PASS\",\"why\":\"ok\"}\n",
    )
    .expect("old receipt");
    std::thread::sleep(std::time::Duration::from_millis(20));
    // Re-write the fixture receipt so it stays the newest by mtime.
    std::fs::write(
        loops.join("r.jsonl"),
        "{\"card\":\"dev-x\",\"verdict\":\"FAIL\",\"why\":\"gate red\"}\n\
         {\"card\":\"dev-y\",\"verdict\":\"UNVERIFIABLE\",\"why\":\"no binary\"}\n\
         {\"card\":\"dev-z\",\"verdict\":\"PASS\",\"why\":\"ok\"}\n",
    )
    .expect("newest receipt");
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&[
        "control",
        "explain",
        "dev-x",
        "--against",
        "research/loops/results/old.jsonl",
        "--path",
        path,
    ]);
    assert!(ok, "{err}");
    assert!(
        out.contains("against: research/loops/results/old.jsonl"),
        "{out}"
    );
    assert!(out.contains("changed: verdict PASS -> FAIL"), "{out}");
    assert!(out.contains("changed: why ok -> gate red"), "{out}");
    // The headline is still the newest row, not the file we named.
    assert!(out.contains("verdict: FAIL"), "{out}");
}

#[test]
fn explain_keeps_a_done_card_without_a_verdict_out_of_pass() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "explain", "dev-x-y", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("verdict: none"), "{out}");
    assert!(out.contains("(no queue row)"), "{out}");
}

#[test]
fn watch_once_prints_one_brief() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "watch", "--once", "--path", path]);
    assert!(ok, "{err}");
    assert!(out.contains("BRIEF"), "{out}");
    assert!(out.contains("next:"), "{out}");
}

#[test]
fn fleet_filter_names_an_empty_result() {
    let dir = fixture();
    let path = dir.path().to_str().unwrap();
    let (ok, out, err) = run(&["control", "fleet", "--path", path, "--status", "todo"]);
    assert!(ok, "{err}");
    assert!(out.contains("no rows match status `todo`"), "{out}");
}
