//! The loop executor (act-loop slice 3): turns planned steps into verified,
//! committed actions and stops with a recorded reason on every exit path.
//!
//! Option A of [the M2 security decision
//! request](../../../docs/plans/2026-11-15-m2-security-decision-request.md):
//! the loop holds the keys through the verifier, never through judgment. Each
//! step goes `tick` → `preview` → `verified_execute` (sandbox before live
//! commit) → an event the caller turns into a causal record. The executor
//! never sees file content it does not need, never authorizes a destructive
//! op, and never exits without a final [`LoopEvent::Stopped`] whose reason is
//! the "why" the audit trail ends on.
//!
//! Deliberately absent here: delete (structurally impossible — [`LoopOp`]
//! has no such variant), rollback, an LLM, and any clock (the caller stamps
//! time when it writes records).

use crate::loop_plan::{LoopOp, PlannedStep};
use crate::verifier::{Predicate, Sandbox, Verdict};
use crate::{ActEngine, Op};

/// One thing the loop did or decided, in the order it happened. The caller
/// maps these to causal records; the executor stays dependency-clean by not
/// knowing the record type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopEvent {
    /// A step passed the sandbox and was committed to the live root.
    StepCommitted {
        step_index: usize,
        trigger: String,
        /// The action in argv form (`write out/a.md`), never file content.
        action: String,
        /// The declared post-state, in predicate grammar.
        expected: String,
        transaction_id: String,
    },
    /// A step was refused or failed verification. Nothing ran against the
    /// live root (the same guarantee `act verify` gives).
    StepFailed {
        step_index: usize,
        trigger: String,
        action: String,
        expected: String,
        verdict: Verdict,
        detail: String,
    },
    /// The last event of every run. `reason` is the goal of the final
    /// causal row: `plan complete`, `STOP file present`, `signal received`,
    /// or `step <n> failed (<verdict>)`.
    Stopped { reason: String },
}

/// What a run of planned steps produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopReport {
    pub events: Vec<LoopEvent>,
    /// Why the loop ended — `Some` on every path (a run always stops).
    pub stop_reason: String,
    pub steps_attempted: usize,
    pub steps_committed: usize,
}

/// Everything the executor needs from the outside world. Injected so tests
/// run without bwrap and without a clock.
pub struct LoopHooks<'a> {
    pub sandbox: &'a dyn Sandbox,
    /// Returns `Some(reason)` when the loop must stop before the next step:
    /// the STOP file, a received signal, whatever the caller composes.
    pub stop_check: &'a dyn Fn() -> Option<String>,
}

/// Parse the plan's `expect` strings into predicates. The grammar mirrors the
/// CLI's `--expect-*` flags: `PATH_PRESENT <path>`, `PATH_ABSENT <path>`,
/// `FILE_MATCHES <path>=<exact text>`, `JSONL_COUNT <path>=<n>` and
/// `JSONL_COUNT <path>~<substr>=<n>`.
///
/// A string that does not parse is an execution-time `Unverifiable`, not a
/// panic: the plan deliberately does not grammar-check `expect` at parse time
/// (no parser existed to reuse), so the executor is where a bad string is
/// caught — honestly, as a verdict no one can mistake for a pass.
pub fn parse_expect(specs: &[String]) -> Result<Vec<Predicate>, String> {
    let mut out = Vec::with_capacity(specs.len());
    for spec in specs {
        let (kind, rest) = spec
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("predicate “{spec}” has no kind token"))?;
        match kind {
            "PATH_PRESENT" => out.push(Predicate::PathPresent {
                path: rest.to_string(),
            }),
            "PATH_ABSENT" => out.push(Predicate::PathAbsent {
                path: rest.to_string(),
            }),
            "FILE_MATCHES" => {
                let (path, content) = rest
                    .split_once('=')
                    .ok_or_else(|| format!("FILE_MATCHES takes PATH=TEXT, got “{spec}”"))?;
                out.push(Predicate::FileMatches {
                    path: path.to_string(),
                    content: content.to_string(),
                })
            }
            "JSONL_COUNT" => {
                let (left, count_str) = rest.rsplit_once('=').ok_or_else(|| {
                    format!("JSONL_COUNT takes PATH=N or PATH~SUBSTR=N, got “{spec}”")
                })?;
                let count: usize = count_str
                    .parse()
                    .map_err(|_| format!("JSONL_COUNT has a non-numeric count in “{spec}”"))?;
                let (path, contains) = match left.split_once('~') {
                    Some((p, sub)) => (p, Some(sub.to_string())),
                    None => (left, None),
                };
                out.push(Predicate::JsonlCount {
                    path: path.to_string(),
                    contains,
                    count,
                })
            }
            other => {
                return Err(format!(
                    "unknown predicate kind “{other}” (expected PATH_PRESENT, PATH_ABSENT, \
                     FILE_MATCHES or JSONL_COUNT)"
                ))
            }
        }
    }
    Ok(out)
}

/// The op a planned step drives, with templates already rendered by `tick`.
fn step_op(step: &PlannedStep) -> Result<Op, String> {
    match step.step.op {
        LoopOp::Mkdir => Ok(Op::Mkdir {
            path: step.to.clone().unwrap_or_default(),
        }),
        LoopOp::Write => Ok(Op::WriteFile {
            path: step.to.clone().unwrap_or_default(),
            content: step.content.clone().unwrap_or_default(),
        }),
        LoopOp::Move => Ok(Op::Move {
            from: step.from.clone().unwrap_or_default(),
            to: step.to.clone().unwrap_or_default(),
        }),
        LoopOp::Copy => Ok(Op::Copy {
            from: step.from.clone().unwrap_or_default(),
            to: step.to.clone().unwrap_or_default(),
        }),
    }
}

/// The action in argv form for the audit trail: verb and paths, never content.
fn action_of(step: &PlannedStep) -> String {
    let mut s = step.step.op.verb().to_string();
    if let Some(from) = &step.from {
        s.push(' ');
        s.push_str(from);
    }
    if let Some(to) = &step.to {
        s.push(' ');
        s.push_str(to);
    }
    s
}

/// Run planned steps to completion, stopping with a recorded reason on every
/// exit path. `authorized` is always `false`: the loop has no destructive op
/// to authorize, and a future one would refuse rather than run.
pub fn execute_steps(engine: &ActEngine, steps: &[PlannedStep], hooks: &LoopHooks) -> LoopReport {
    let mut events = Vec::new();
    let mut attempted = 0usize;
    let mut committed = 0usize;
    for step in steps {
        if let Some(reason) = (hooks.stop_check)() {
            events.push(LoopEvent::Stopped {
                reason: reason.clone(),
            });
            return finish(events, reason, attempted, committed);
        }
        attempted += 1;
        let action = action_of(step);
        let outcome = run_one(engine, step, hooks.sandbox);
        match outcome {
            Ok(transaction_id) => {
                committed += 1;
                events.push(LoopEvent::StepCommitted {
                    step_index: step.step_index,
                    trigger: step.trigger.clone(),
                    expected: step.expect.join("; "),
                    action,
                    transaction_id,
                });
            }
            Err((verdict, detail)) => {
                events.push(LoopEvent::StepFailed {
                    step_index: step.step_index,
                    trigger: step.trigger.clone(),
                    expected: step.expect.join("; "),
                    action,
                    verdict,
                    detail: detail.clone(),
                });
                if step.step.stop_on_fail {
                    let reason = format!("step {} failed ({})", step.step_index, verdict.as_str());
                    events.push(LoopEvent::Stopped {
                        reason: reason.clone(),
                    });
                    return finish(events, reason, attempted, committed);
                }
            }
        }
    }
    let reason = "plan complete".to_string();
    events.push(LoopEvent::Stopped {
        reason: reason.clone(),
    });
    finish(events, reason, attempted, committed)
}

fn finish(
    events: Vec<LoopEvent>,
    stop_reason: String,
    attempted: usize,
    committed: usize,
) -> LoopReport {
    LoopReport {
        events,
        stop_reason,
        steps_attempted: attempted,
        steps_committed: committed,
    }
}

/// One step: preview → parse expect → sandbox → live commit. `Err` carries
/// the verdict and detail; nothing has run against the live root on `Err`.
fn run_one(
    engine: &ActEngine,
    step: &PlannedStep,
    sandbox: &dyn Sandbox,
) -> Result<String, (Verdict, String)> {
    let op = step_op(step).map_err(|e| (Verdict::Unverifiable, e))?;
    let preview = engine
        .preview(&op)
        .map_err(|e| (Verdict::Unverifiable, e.to_string()))?;
    if !preview.ok() {
        return Err((
            Verdict::Fail,
            format!("preview blocked: {}", preview.blockers.join("; ")),
        ));
    }
    let predicates = parse_expect(&step.expect).map_err(|e| (Verdict::Unverifiable, e))?;
    if predicates.is_empty() {
        // The same refusal `act verify` gives: a step that declares no
        // post-state cannot be verified, and an unverified step does not run.
        return Err((
            Verdict::Unverifiable,
            "refused: the step declares no post-state predicates (missing field: expect)"
                .to_string(),
        ));
    }
    let outcome = engine
        .verified_execute(&preview, &predicates, false, sandbox)
        .map_err(|e| (Verdict::Unverifiable, e.to_string()))?;
    match outcome.verdict {
        Verdict::Pass => Ok(outcome
            .transaction
            .map(|t| t.id)
            .unwrap_or_else(|| "no-transaction".to_string())),
        other => Err((other, outcome.detail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loop_plan::{parse_plan, tick};
    use std::cell::RefCell;
    use std::path::Path;

    /// Sandbox that answers with a fixed verdict without running bwrap —
    /// the same pattern verifier.rs tests use.
    struct Fake {
        /// One answer per call, in order; the last repeats. `Err` is a refusal.
        answers: Vec<Result<crate::verifier::SandboxOutcome, String>>,
        calls: RefCell<usize>,
    }

    impl Fake {
        fn answering(verdict: Verdict) -> Self {
            Self::sequence(vec![verdict])
        }

        /// A fresh answer per sandbox call — lets a test fail the first step
        /// and pass the second.
        fn sequence(verdicts: Vec<Verdict>) -> Self {
            Self {
                answers: verdicts
                    .into_iter()
                    .map(|v| {
                        Ok(crate::verifier::SandboxOutcome {
                            verdict: v,
                            detail: "fake".into(),
                            outcomes: Vec::new(),
                        })
                    })
                    .collect(),
                calls: RefCell::new(0),
            }
        }
    }

    impl Sandbox for Fake {
        fn run(
            &self,
            _op: &Op,
            _predicates: &[Predicate],
            _authorized: bool,
        ) -> anyhow::Result<crate::verifier::SandboxOutcome> {
            let index = {
                *self.calls.borrow_mut() += 1;
                *self.calls.borrow() - 1
            };
            let answer = self
                .answers
                .get(index)
                .unwrap_or_else(|| self.answers.last().expect("non-empty fake"));
            answer.clone().map_err(|reason| anyhow::anyhow!("{reason}"))
        }
    }

    fn no_stop() -> impl Fn() -> Option<String> {
        || None
    }

    /// A one-step plan (write inbox/a.json → out/a.md) ticked against its
    /// trigger, giving the executor a real PlannedStep without struct
    /// literals that would drift from the parser.
    fn one_step_plan(_dir: &Path, json_tail: &str) -> Vec<PlannedStep> {
        let json = format!(
            r#"{{"steps":[{{"when":"inbox/*.json","do":"write","content":"hello","to":"out/{{stem}}.md"{json_tail}}}]}}"#
        );
        let plan = parse_plan(&json).expect("plan parses");
        tick(&plan, &["inbox/a.json".to_string()])
    }

    #[test]
    fn a_passing_step_commits_and_ends_with_plan_complete() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let steps = one_step_plan(dir.path(), r#","expect":["PATH_PRESENT out/a.md"]"#);
        let sandbox = Fake::answering(Verdict::Pass);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        assert_eq!(report.stop_reason, "plan complete");
        assert_eq!(report.steps_committed, 1);
        assert!(matches!(
            report.events.last(),
            Some(LoopEvent::Stopped { .. })
        ));
        // The live write really happened (the fake sandbox passed it through).
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out/a.md")).expect("out file"),
            "hello"
        );
        match &report.events[0] {
            LoopEvent::StepCommitted {
                action, expected, ..
            } => {
                assert_eq!(action, "write out/a.md");
                assert_eq!(expected, "PATH_PRESENT out/a.md");
            }
            other => panic!("expected StepCommitted, got {other:?}"),
        }
    }

    #[test]
    fn a_failed_step_stops_with_no_live_change_and_two_rows() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let steps = one_step_plan(dir.path(), r#","expect":["PATH_PRESENT out/a.md"]"#);
        let sandbox = Fake::answering(Verdict::Fail);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        // Acceptance test 2: a Failed row, then the final row says why the
        // loop ended — and nothing ran against the live root.
        assert_eq!(report.stop_reason, "step 0 failed (FAIL)");
        assert_eq!(report.steps_committed, 0);
        assert!(
            !dir.path().join("out/a.md").exists(),
            "live write must not happen"
        );
        assert_eq!(report.events.len(), 2);
        assert!(matches!(&report.events[0], LoopEvent::StepFailed { .. }));
        match &report.events[1] {
            LoopEvent::Stopped { reason } => assert_eq!(reason, "step 0 failed (FAIL)"),
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    #[test]
    fn the_stop_condition_fires_before_any_step() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let steps = one_step_plan(dir.path(), r#","expect":["PATH_PRESENT out/a.md"]"#);
        let sandbox = Fake::answering(Verdict::Pass);
        let calls = RefCell::new(0);
        let stop_check = || {
            *calls.borrow_mut() += 1;
            Some("STOP file present".to_string())
        };
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &stop_check,
        };
        let report = execute_steps(&engine, &steps, &hooks);
        // Acceptance test 3: the loop ends before doing anything, and the
        // last row says so.
        assert_eq!(report.steps_attempted, 0);
        assert_eq!(report.stop_reason, "STOP file present");
        assert_eq!(report.events.len(), 1);
        match &report.events[0] {
            LoopEvent::Stopped { reason } => assert_eq!(reason, "STOP file present"),
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    #[test]
    fn stop_on_fail_false_lets_the_next_step_run() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let json = r#"{"steps":[
            {"when":"inbox/*.json","do":"write","content":"x","to":"out/a.md","expect":["PATH_PRESENT out/never"],"stop_on_fail":false},
            {"when":"inbox/*.json","do":"write","content":"y","to":"out/b.md","expect":["PATH_PRESENT out/b.md"]}
        ]}"#;
        let plan = parse_plan(json).expect("plan parses");
        let steps = tick(&plan, &["inbox/a.json".to_string()]);
        let sandbox = Fake::sequence(vec![Verdict::Fail, Verdict::Pass]);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        assert_eq!(report.steps_attempted, 2, "the second step must still run");
        assert_eq!(report.steps_committed, 1, "the second step must commit");
        assert_eq!(report.stop_reason, "plan complete");
        assert_eq!(report.events.len(), 3); // failed, committed, stopped
        assert!(matches!(&report.events[0], LoopEvent::StepFailed { .. }));
        assert!(matches!(&report.events[1], LoopEvent::StepCommitted { .. }));
    }

    #[test]
    fn an_unparsable_predicate_is_unverifiable_and_stops() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let steps = one_step_plan(dir.path(), r#","expect":["PRESENT out/a.md"]"#);
        let sandbox = Fake::answering(Verdict::Pass);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        assert_eq!(report.steps_committed, 0);
        match &report.events[0] {
            LoopEvent::StepFailed {
                verdict, detail, ..
            } => {
                assert_eq!(*verdict, Verdict::Unverifiable);
                assert!(detail.contains("unknown predicate kind"), "{detail}");
            }
            other => panic!("expected StepFailed, got {other:?}"),
        }
    }

    #[test]
    fn a_step_without_predicates_is_refused_like_act_verify() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let steps = one_step_plan(dir.path(), "");
        let sandbox = Fake::answering(Verdict::Pass);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        assert_eq!(report.steps_committed, 0);
        match &report.events[0] {
            LoopEvent::StepFailed { detail, .. } => {
                assert!(detail.contains("no post-state predicates"), "{detail}");
            }
            other => panic!("expected StepFailed, got {other:?}"),
        }
    }

    #[test]
    fn events_carry_no_file_content() {
        // Acceptance test 6, at the executor boundary: the audit events name
        // paths and verdicts, never the bytes a step wrote.
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("inbox")).expect("inbox");
        let engine = ActEngine::new(dir.path());
        let json = r#"{"steps":[
            {"when":"inbox/*.json","do":"write","content":"SENTINEL-SECRET-CONTENT","to":"out/a.md","expect":["PATH_PRESENT out/a.md"]}
        ]}"#;
        let plan = parse_plan(json).expect("plan parses");
        let steps = tick(&plan, &["inbox/a.json".to_string()]);
        let sandbox = Fake::answering(Verdict::Pass);
        let hooks = LoopHooks {
            sandbox: &sandbox,
            stop_check: &no_stop(),
        };
        let report = execute_steps(&engine, &steps, &hooks);
        let rendered = format!("{report:?}");
        assert!(
            !rendered.contains("SENTINEL-SECRET-CONTENT"),
            "events must not carry file content: {rendered}"
        );
    }

    #[test]
    fn parse_expect_covers_the_whole_grammar() {
        let specs = vec![
            "PATH_PRESENT out/a.md".to_string(),
            "PATH_ABSENT out/b.md".to_string(),
            "FILE_MATCHES out/c.md=hello world".to_string(),
            "JSONL_COUNT out/d.jsonl=3".to_string(),
            "JSONL_COUNT out/e.jsonl~error=2".to_string(),
        ];
        let parsed = parse_expect(&specs).expect("parses");
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[2].path(), "out/c.md");
        match &parsed[4] {
            Predicate::JsonlCount {
                path,
                contains,
                count,
            } => {
                assert_eq!(path, "out/e.jsonl");
                assert_eq!(contains.as_deref(), Some("error"));
                assert_eq!(*count, 2);
            }
            other => panic!("expected JsonlCount, got {other:?}"),
        }
    }
}
