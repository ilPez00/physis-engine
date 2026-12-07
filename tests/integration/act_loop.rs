//! Integration: `physis loop` — the unattended act loop (M2 option A).
//!
//! These exercise the verb end-to-end: a real plan, a real tree, the real
//! sandbox, the real causal log. The unit tests in `physis-act` prove the
//! executor's decisions; these prove the wiring — that the CLI loop actually
//! stops on a STOP file, actually dies on a signal leaving a final row that
//! says why, and never writes file content into the audit trail.
//!
//! Acceptance tests 2–6 of docs/plans/2026-11-15-act-loop-plan.md, minus the
//! parse-time ones (covered in `loop_plan`) and the executor-level ones
//! (covered in `loop_exec`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Same resolution order as demo_relate_entry.rs: explicit override, the
/// cargo-built sibling, then the fleet target dirs.
fn find_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("PHYSIS_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("physis"));
        }
    }
    // Debug before release: the test binary cargo just built is debug, and a
    // release binary may predate the verb under test (found live 2026-11-15
    // when the release binary lacked the new `loop` verb).
    for env in ["CARGO_TARGET_DIR", "CARGO_TARGET_DIR_RELEASE"] {
        if let Ok(td) = std::env::var(env) {
            for profile in ["debug", "release"] {
                candidates.push(Path::new(&td).join(profile).join("physis"));
            }
        }
    }
    for td in [
        "/mnt/faststore/cargo-target-physis-next",
        "/mnt/29F19CF06CA44E9F/cargo-target",
    ] {
        for profile in ["debug", "release"] {
            candidates.push(Path::new(td).join(profile).join("physis"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// A fixture root with an inbox→outbox plan whose write content carries a
/// sentinel — acceptance test 6 greps the audit trail for it and must not
/// find it.
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    const SENTINEL: &str = "LOOP-TEST-SENTINEL-CONTENT";

    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fixture dir");
        std::fs::write(
            dir.path().join("act-loop.json"),
            format!(
                r#"{{"steps":[{{"when":"inbox/*.json","do":"write","content":"{0}","to":"outbox/{{stem}}.md","expect":["PATH_PRESENT outbox/{{stem}}.md"]}}]}}"#,
                Self::SENTINEL
            ),
        )
        .expect("plan");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Every causal record body in the tree's observation log.
    fn causal_bodies(&self) -> Vec<String> {
        let log = self.root().join(".physis-next/observations.jsonl");
        let text = std::fs::read_to_string(log).unwrap_or_default();
        text.lines()
            .filter_map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).ok()?;
                let subject = v.get("subject")?.as_str()?.to_string();
                if subject.starts_with("causal:") {
                    Some(v.get("body")?.as_str()?.to_string())
                } else {
                    None
                }
            })
            .collect()
    }
}

#[test]
fn the_loop_does_real_work_and_leaks_no_content_into_the_audit() {
    let Some(bin) = find_binary() else {
        eprintln!("SKIPPED: no physis binary found (set PHYSIS_BIN)");
        return;
    };
    let fx = Fixture::new();
    std::fs::write(fx.root().join("inbox/a.json"), r#"{"task":"one"}"#).expect("trigger");

    let out = Command::new(&bin)
        .arg("loop")
        .arg("--once")
        .arg(fx.root())
        .output()
        .expect("run the loop");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "loop --once failed: {stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Acceptance test 5: real work happened and a Passed row names it.
    let out_file = fx.root().join("outbox/a.md");
    assert!(out_file.is_file(), "the outbox file must exist");
    let bodies = fx.causal_bodies();
    assert!(
        bodies
            .iter()
            .any(|b| b.contains(r#""verification":"passed""#) && b.contains("write outbox/a.md")),
        "a Passed causal row must name the action; got: {bodies:#?}"
    );

    // Acceptance test 6: the sentinel content is in the live file but in no
    // causal row — the audit carries paths and verdicts, not bytes.
    assert!(
        std::fs::read_to_string(&out_file)
            .unwrap()
            .contains(Fixture::SENTINEL),
        "the live file carries the content"
    );
    let log_text = fx.root().join(".physis-next/observations.jsonl");
    let log_text = std::fs::read_to_string(log_text).unwrap_or_default();
    assert!(
        !log_text.contains(Fixture::SENTINEL),
        "the audit trail must not carry file content"
    );
}

#[test]
fn a_failing_predicate_stops_the_loop_and_writes_nothing_live() {
    // Acceptance test 2 at the CLI level: the sandbox runs the action in
    // the overlay, the predicate fails, and the live root is untouched —
    // with a Failed causal row and a final row saying why the loop ended.
    let Some(bin) = find_binary() else {
        eprintln!("SKIPPED: no physis binary found (set PHYSIS_BIN)");
        return;
    };
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::write(
        dir.path().join("act-loop.json"),
        r#"{"steps":[{"when":"inbox/*.json","do":"write","content":"x","to":"outbox/{stem}.md","expect":["PATH_PRESENT outbox/never-there.md"]}]}"#,
    )
    .expect("plan");
    std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
    std::fs::write(dir.path().join("inbox/a.json"), "{}").expect("trigger");

    let out = Command::new(&bin)
        .arg("loop")
        .arg("--once")
        .arg(dir.path())
        .output()
        .expect("run the loop");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("failed/refused") && stdout.contains("step 0 failed"),
        "the loop must report the failing step: {stdout}"
    );
    assert!(
        !dir.path().join("outbox/a.md").exists(),
        "a failed verification must leave the live root untouched"
    );
    // The observation log stores each causal body as an escaped JSON string,
    // so match on parsed bodies, not raw substrings.
    let bodies: Vec<String> =
        std::fs::read_to_string(dir.path().join(".physis-next/observations.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).ok()?;
                v.get("subject")?
                    .as_str()?
                    .starts_with("causal:")
                    .then(|| v.get("body")?.as_str().map(str::to_string))?
            })
            .collect();
    assert!(
        bodies
            .iter()
            .any(|b| b.contains(r#""verification":"failed""#)),
        "a Failed causal row must be in the audit trail; got: {bodies:#?}"
    );
    assert!(
        bodies.iter().any(|b| b.contains("step 0 failed (FAIL)")),
        "the final row must say the loop ended because the step failed; got: {bodies:#?}"
    );
}

#[test]
fn a_stop_file_ends_the_loop_before_any_work() {
    let Some(bin) = find_binary() else {
        eprintln!("SKIPPED: no physis binary found (set PHYSIS_BIN)");
        return;
    };
    let fx = Fixture::new();
    std::fs::write(fx.root().join("inbox/a.json"), r#"{"task":"one"}"#).expect("trigger");
    std::fs::write(fx.root().join("STOP"), "operator").expect("stop file");

    let out = Command::new(&bin)
        .arg("loop")
        .arg("--once")
        .arg(fx.root())
        .output()
        .expect("run the loop");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STOP file present"),
        "the loop must say why it stopped: {stdout}"
    );
    assert!(
        !fx.root().join("outbox/a.md").exists(),
        "a STOP file must stop the loop before any work"
    );
    assert!(
        fx.causal_bodies()
            .iter()
            .any(|b| b.contains("STOP file present")),
        "the stop must be in the audit trail"
    );
}

#[test]
fn sigterm_ends_the_loop_with_a_final_row_that_says_why() {
    let Some(bin) = find_binary() else {
        eprintln!("SKIPPED: no physis binary found (set PHYSIS_BIN)");
        return;
    };
    let fx = Fixture::new();

    let mut child = Command::new(&bin)
        .arg("loop")
        .arg(fx.root())
        .arg("--interval")
        .arg("30")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the loop");

    // Give the loop a moment to reach its parked state (loop-start printed,
    // baseline scanned), then assert it is still running. Two seconds is
    // generous for startup; the point is only that the process was alive
    // when the signal arrived.
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        child.try_wait().expect("poll").is_none(),
        "the loop must still be running before the signal"
    );

    let pid = child.id();
    let kill = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .output()
        .expect("send SIGTERM");
    assert!(
        kill.status.success(),
        "kill failed: {}",
        String::from_utf8_lossy(&kill.stderr)
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    let exited = loop {
        if let Some(status) = child.try_wait().expect("poll") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the loop did not exit after SIGTERM within 30s"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        exited.success(),
        "a signalled loop exits cleanly (it chose to stop), got {exited:?}"
    );

    // Acceptance test 4: one final row whose goal is the reason.
    let bodies = fx.causal_bodies();
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("signal received") && b.contains("loop-stop")),
        "the final causal row must say the loop stopped on a signal; got: {bodies:#?}"
    );
}
