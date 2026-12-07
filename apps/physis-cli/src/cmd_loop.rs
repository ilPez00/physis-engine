//! `physis loop` — the unattended act loop (M2 option A).
//!
//! Watches a root, runs an act-loop plan against changes, verifies every
//! step in the sandbox before the live commit, records a causal row per
//! step, and stops with a recorded reason on every exit path. The design is
//! docs/plans/2026-11-15-act-loop-plan.md slice 3; the security frame is
//! docs/plans/2026-11-15-m2-security-decision-request.md option A.
//!
//! Invariants this file must not break:
//! - no delete exists in the loop surface (structural, in `LoopOp`);
//! - `authorized` is always `false` (the loop cannot authorize destruction);
//! - every exit writes a final causal row whose goal is the reason;
//! - causal rows carry paths and verdicts, never file content.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context;
use physis_act::loop_exec::{execute_steps, LoopEvent, LoopHooks, LoopReport};
use physis_act::loop_plan::parse_plan;
use physis_act::{verifier::OverlaySandbox, ActEngine};

/// Set by the SIGINT/SIGTERM handler; checked between steps.
static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_sig: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
}

fn register_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGINT,
            on_stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            on_stop_signal as *const () as libc::sighandler_t,
        );
    }
}

pub struct LoopArgs {
    pub path: PathBuf,
    pub plan: Option<PathBuf>,
    pub interval: u64,
    pub once: bool,
    pub json: bool,
}

/// Light fingerprint scan of the watched root: relative path → content
/// fingerprint. Reuses the scanner's fingerprint and build-output denylist
/// rather than re-deriving either; skips the store, VCS internals and the
/// loop's own control files (a STOP file appearing must not look like work
/// to do, and a plan edit must not fire the old plan's steps).
fn scan_loop_root(root: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    fn walk(dir: &Path, rel: &str, out: &mut BTreeMap<String, String>) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if name.starts_with(".physis")
                || name == ".git"
                || name == "STOP"
                || name == "act-loop.json"
                || physis_discover::scan::is_build_output_dir(&path)
            {
                continue;
            }
            let rel_child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if path.is_dir() {
                walk(&path, &rel_child, out)?;
            } else if path.is_file() {
                let bytes = std::fs::read(&path)?;
                out.insert(
                    rel_child,
                    physis_discover::scan::content_fingerprint(&bytes),
                );
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(root, "", &mut out)?;
    Ok(out)
}

/// Changed = present now with a new fingerprint or newly present. Removals
/// are deliberately not triggers: the loop has no delete, and firing steps
/// against a vanished source would only manufacture failures.
fn changed_since(last: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    now.iter()
        .filter(|(path, fp)| last.get(*path).map(|old| old != *fp).unwrap_or(true))
        .map(|(path, _)| path.clone())
        .collect()
}

fn record_id(kind: &str) -> String {
    format!("{kind}-{}", physis_cognition::now_ms())
}

fn append_event(root: &Path, event: &LoopEvent) -> anyhow::Result<()> {
    let record = match event {
        LoopEvent::StepCommitted {
            transaction_id,
            expected,
            action,
            ..
        } => crate::cmd_trace::causal_record_for_act(
            record_id("loop"),
            expected.clone(), // the intention is the declared post-state
            action.clone(),
            Some(expected.clone()),
            transaction_id.clone(),
            true,
            None, // the loop machinery is not a requester; the plan's actor governs
        ),
        LoopEvent::StepFailed {
            expected,
            action,
            verdict,
            detail,
            ..
        } => {
            let mut r = crate::cmd_trace::causal_record_for_act(
                record_id("loop-fail"),
                expected.clone(),
                action.clone(),
                Some(expected.clone()),
                "no-transaction".to_string(),
                false,
                None,
            );
            if *verdict == physis_act::verifier::Verdict::Unverifiable {
                // An unverifiable step is not a failed one: the honest verdict
                // is "no verdict", which the record type already defaults to.
                r.verification = physis_cognition::Verification::Unverified;
            }
            r.actual_delta = Some(format!("refused: {detail}"));
            r
        }
        LoopEvent::Stopped { reason } => {
            crate::cmd_trace::causal_record_for_loop_stop(record_id("loop-stop"), reason.clone())
        }
    };
    crate::cmd_trace::append_causal_act(root, &record)
        .map_err(|e| anyhow::anyhow!("causal audit append failed: {e}"))
}

fn report_summary(report: &LoopReport) -> String {
    let committed = report
        .events
        .iter()
        .filter(|e| matches!(e, LoopEvent::StepCommitted { .. }))
        .count();
    let failed = report
        .events
        .iter()
        .filter(|e| matches!(e, LoopEvent::StepFailed { .. }))
        .count();
    format!(
        "{} step(s): {committed} committed, {failed} failed/refused — {}",
        report.steps_attempted, report.stop_reason
    )
}

pub fn run(args: LoopArgs) -> anyhow::Result<()> {
    let root = args
        .path
        .canonicalize()
        .with_context(|| format!("loop root {} does not exist", args.path.display()))?;
    let plan_path = args.plan.unwrap_or_else(|| root.join("act-loop.json"));
    let plan_text = std::fs::read_to_string(&plan_path)
        .with_context(|| format!("cannot read plan {}", plan_path.display()))?;
    let plan = parse_plan(&plan_text).map_err(|e| {
        // The parse refusal is the safety property working; say which rule.
        anyhow::anyhow!("plan refused: {e:?}")
    })?;

    register_signal_handlers();
    let engine = ActEngine::new(&root);
    let env = physis_config::env::system();
    let sandbox = OverlaySandbox::for_current_binary(&root, &env)?;

    let stop_check = || {
        if SIGNAL_STOP.load(Ordering::SeqCst) {
            return Some("signal received (SIGINT/SIGTERM)".to_string());
        }
        if root.join("STOP").exists() {
            return Some("STOP file present".to_string());
        }
        None
    };

    // `--once` treats the current tree as the changed set (catch-up and the
    // testable form); otherwise the baseline is now and only later changes fire.
    let (mut last, first_changed): (BTreeMap<String, String>, Vec<String>) = if args.once {
        (
            BTreeMap::new(),
            scan_loop_root(&root)?.into_keys().collect(),
        )
    } else {
        (scan_loop_root(&root)?, Vec::new())
    };

    crate::render::emit(
        args.json,
        &serde_json::json!({
            "event": "loop-start",
            "root": root.display().to_string(),
            "plan": plan_path.display().to_string(),
            "steps": plan.steps.len(),
        }),
        &format!(
            "loop watching {} — {} step(s), every {}s; stop with a STOP file in the root",
            root.display(),
            plan.steps.len(),
            args.interval
        ),
    );

    let mut changed = first_changed;
    loop {
        if !changed.is_empty() {
            let steps = physis_act::loop_plan::tick(&plan, &changed);
            if !steps.is_empty() {
                let hooks = LoopHooks {
                    sandbox: &sandbox,
                    stop_check: &stop_check,
                };
                let report = execute_steps(&engine, &steps, &hooks);
                for event in &report.events {
                    append_event(&root, event)?;
                }
                crate::render::emit(
                    args.json,
                    &serde_json::json!({
                        "event": "loop-tick",
                        "changed": changed,
                        "steps": report.steps_attempted,
                        "committed": report.steps_committed,
                        "stop_reason": report.stop_reason,
                    }),
                    &report_summary(&report),
                );
                if report.stop_reason != "plan complete" {
                    return Ok(());
                }
            }
        }
        if args.once {
            return Ok(());
        }
        // Park interruptibly: the kill switch must work while the loop is
        // idle, which is when a signal will actually arrive (found live: the
        // first SIGTERM test had to wait out a 30 s sleep because the flag
        // was only consulted before steps). ~200 ms response regardless of
        // the scan interval.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(args.interval);
        while std::time::Instant::now() < deadline {
            if stop_check().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if let Some(reason) = stop_check() {
            let record = crate::cmd_trace::causal_record_for_loop_stop(
                record_id("loop-stop"),
                reason.clone(),
            );
            if let Err(e) = crate::cmd_trace::append_causal_act(&root, &record) {
                crate::render::emit(
                    args.json,
                    &serde_json::json!({ "event": "loop-stop", "reason": reason, "audit_error": e.to_string() }),
                    &format!("loop stopped: {reason} (causal audit append failed: {e})"),
                );
                return Err(e);
            }
            crate::render::emit(
                args.json,
                &serde_json::json!({
                    "event": "loop-stop",
                    "reason": reason,
                }),
                &format!("loop stopped: {reason}"),
            );
            return Ok(());
        }
        let now = scan_loop_root(&root)?;
        changed = changed_since(&last, &now);
        last = now;
    }
}
