//! The autonomous solve loop: intent → constraint object → isolated
//! worktree → bounded execution → one verification → reconciliation
//! into the constraint log.
//!
//! `physis-task` already owns the dossier machinery (`new_task_for`:
//! worktree, bounded context packet, affected-world survey, delta baseline
//! pinned inside the worktree's own store) and the reconciliation
//! (`record_outcome`: delta derived from the canonical log, verdict
//! derived from the checks). `solve` is the loop body that composes
//! them with the steps that were missing: an execution step that
//! runs the act inside the worktree, and a constraint object that
//! states the desired world.
//!
//! v0.1 adds the editor loop: with `--editor`, the model produces
//! the act. Each attempt sends the prompt (intent, constraint,
//! target, bounded packet, the target file's text, attempt
//! history) on the editor's stdin, reads a unified diff from its
//! stdout, resets the worktree's tracked files, applies the diff,
//! and runs the check. A failed check re-plans: the next attempt
//! sees the previous diff and the structured counterexamples of
//! every failed attempt so far, bounded by `--attempts`.
//!
//! Safety model — deliberately different from `physis.action.execute`:
//! that tool is fail-closed (only the `physis` binary, no shell).
//! `solve` runs caller-supplied commands, bounded by a timeout and
//! with cwd pinned to the task worktree: the isolated worktree is the
//! sandbox. A command that edits the world edits the worktree, not the
//! checkout `solve` was invoked from.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use physis_query::QueryEngine;
use physis_runtime::cognition::{FeedbackScore, SpanKind};
use serde::{Deserialize, Serialize};

use crate::{new_task_for, record_outcome, CheckOutcome, CheckStatus, Task, TaskOutcome, Verdict};

/// Output capture limit for executed commands: a bounded head, so a
/// command that floods a pipe cannot exhaust the host. The full output
/// is not retained.
pub const OUTPUT_LIMIT: usize = 64 * 1024;

/// A model-produced diff, as retained in the attempt history: a
/// bounded head, so a model that floods stdout cannot exhaust the
/// log.
const PATCH_LIMIT: usize = 16 * 1024;
/// A check failure, as shown to the model on re-plan: a bounded
/// tail, because the failure summary lives at the end of the
/// output.
const FAILURE_LIMIT: usize = 4 * 1024;
/// How many counterexamples the editor prompt renders. A long
/// repair loop cannot be allowed to exhaust the context, so the
/// rendered list is capped — and a cap is a stated limit, not a
/// silent drop: when the list is longer, the prompt says how
/// many were omitted.
const COUNTEREXAMPLE_LIMIT: usize = 16;
/// The target file's text in the editor prompt: a bounded head.
/// A one-shot completion cannot read files itself, so the file
/// must travel in the prompt.
const FILE_LIMIT: usize = 96 * 1024;

/// Where a check sits on the verification ladder (A5). The ladder is
/// a reporting and selection structure, not a runtime: each check
/// carries its level so a report can say *which* level of evidence
/// exists for a verdict, and a solver can prefer the cheapest level
/// that still answers the constraint. Only the levels relevant to the
/// repository should be declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckLevel {
    /// 0 — parse/syntax.
    Syntax,
    /// 1 — formatter / static sanity.
    Static,
    /// 2 — typecheck / compiler.
    Types,
    /// 3 — lint / static analysis.
    Lint,
    /// 4 — existing test suite.
    Tests,
    /// 5 — targeted generated tests.
    Targeted,
    /// 6 — property / fuzz tests.
    Property,
    /// 7 — world/graph invariants.
    Invariant,
    /// 8 — symbolic / model checking hooks.
    Model,
    /// 9 — formal verification hooks.
    Formal,
}

impl CheckLevel {
    /// The ladder position. Ordering is the evidence-strength order.
    pub fn rung(self) -> u8 {
        self as u8
    }

    /// Parse a level as written on a command line. `None` for
    /// anything else, so a typo cannot silently become a weaker
    /// rung than the one named.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "syntax" => Self::Syntax,
            "static" => Self::Static,
            "types" => Self::Types,
            "lint" => Self::Lint,
            "tests" => Self::Tests,
            "targeted" => Self::Targeted,
            "property" => Self::Property,
            "invariant" => Self::Invariant,
            "model" => Self::Model,
            "formal" => Self::Formal,
            _ => return None,
        })
    }
}

impl Default for CheckLevel {
    /// The level a bare command declares: an existing test. A bare
    /// command is almost always `cargo test …` or a test binary.
    fn default() -> Self {
        Self::Tests
    }
}

impl std::fmt::Display for CheckLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Syntax => "syntax",
            Self::Static => "static",
            Self::Types => "types",
            Self::Lint => "lint",
            Self::Tests => "tests",
            Self::Targeted => "targeted",
            Self::Property => "property",
            Self::Invariant => "invariant",
            Self::Model => "model",
            Self::Formal => "formal",
        })
    }
}

/// One declared verification: what to run, and at which ladder rung
/// its evidence counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSpec {
    /// Short name recorded in the dossier, the log and the report.
    pub name: String,
    /// The command, as argv, run bounded with cwd = the worktree.
    pub command: Vec<String>,
    pub level: CheckLevel,
}

impl CheckSpec {
    /// Parse one `--check` CLI argument. Three forms:
    ///
    /// - `level:name:command` — the full form, e.g.
    ///   `types:check:cargo check --workspace`;
    /// - `name:command` — level defaults to `tests`;
    /// - `command` — name is the command, level `tests`.
    ///
    /// A level that is not on the ladder is an error, not a silent
    /// default: a typo like `test` (for `tests`) must not downgrade
    /// the evidence a constraint is judged by.
    pub fn parse(arg: &str) -> anyhow::Result<Self> {
        let parts: Vec<&str> = arg.splitn(3, ':').collect();
        let (level, name, command) = match parts.as_slice() {
            [level, name, command] => (
                CheckLevel::parse(level).ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown check level `{level}` (levels: syntax, static, \
                         types, lint, tests, targeted, property, invariant, model, formal)"
                    )
                })?,
                name,
                command,
            ),
            [name, command] => (CheckLevel::default(), name, command),
            [command] => (CheckLevel::default(), command, command),
            _ => anyhow::bail!("empty --check argument"),
        };
        let command: Vec<String> = command.split_whitespace().map(String::from).collect();
        if command.is_empty() {
            anyhow::bail!("--check `{arg}` has an empty command");
        }
        Ok(Self {
            name: name.to_string(),
            command,
            level,
        })
    }
}

/// The desired state, written into the worktree as `constraint.json`
/// beside the dossier.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Constraint {
    pub id: String,
    pub intent: String,
    pub target: String,
    pub desired_state: String,
    pub execute: Vec<String>,
    /// The verification ladder (A5): every check that must pass for
    /// the constraint to be satisfied. Constraints written before
    /// the ladder existed carried one check in a `check` field;
    /// nothing re-executes a constraint from disk, so the field is
    /// gone and such files simply load with an empty ladder.
    #[serde(default)]
    pub checks: Vec<CheckSpec>,
    /// The model that produces the act (v0.1): a command that
    /// reads the prompt on stdin and writes a unified diff on
    /// stdout. Empty in v0, where `--execute` is the act.
    #[serde(default)]
    pub editor: Vec<String>,
    /// Bounded editor attempts.
    #[serde(default)]
    pub attempts: u32,
    /// Unix millis: the object carries its own time without a chrono
    /// dependency in this crate.
    pub created_ms: u128,
}

/// What one bounded command run did.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub argv: Vec<String>,
    /// `completed` (exit 0), `failed` (non-zero), `timeout`, or
    /// `spawn-failed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u128,
    /// Bounded head of stdout.
    pub stdout: String,
    /// Bounded head of stderr.
    pub stderr: String,
}

/// One bounded check run: the spec that declared it, and what
/// running it produced.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRun {
    pub name: String,
    pub level: CheckLevel,
    #[serde(flatten)]
    pub result: RunResult,
}

/// One editor attempt (v0.1): the model call, the diff it
/// produced, the reset and apply that staged it, and the checks
/// that judged it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub n: u32,
    /// The model call: the editor command with the prompt on stdin.
    pub editor: RunResult,
    /// The diff extracted from the editor's stdout, bounded head.
    pub patch: String,
    /// Legacy reset receipt. New attempts preserve the worktree and report
    /// this operation as `not-run`.
    pub reset: RunResult,
    /// `git apply --recount --ignore-whitespace -` with the
    /// diff on stdin.
    pub apply: RunResult,
    /// The acceptance checks run against this attempt's tree.
    pub checks: Vec<CheckRun>,
    /// The attempt's diff size (A7 minimal-delta input): lines
    /// added / removed, headers excluded. The changed-surface
    /// term the delta score is computed from.
    pub added_lines: usize,
    pub removed_lines: usize,
}

/// One structured counterexample (P3): a failed check's
/// evidence, derived from a bounded run — the constraint the
/// next attempt must satisfy, not prose about the failure.
/// Every failed check of every attempt becomes one, and the
/// loop accumulates them so the next editor prompt receives
/// constraints derived from all of them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Counterexample {
    /// The goal the failing attempt was working toward: the
    /// constraint's intent.
    pub goal: String,
    /// The worktree HEAD at attempt start. Tracked files can contain edits
    /// beyond this revision; the HEAD alone does not identify their contents.
    pub attempt_revision: String,
    /// The ladder rung whose check failed.
    pub verification_level: CheckLevel,
    /// The declared name of the check that failed.
    pub check_name: String,
    /// The command that ran, as argv.
    pub command: Vec<String>,
    /// The command's exit status. `None` when the run produced
    /// none (a timeout, a spawn failure).
    pub exit_status: Option<i32>,
    /// The bounded tails of the run's stderr, then its stdout —
    /// each capped at `FAILURE_LIMIT`, because a failure
    /// summary lives at the end of the output.
    pub bounded_output: String,
    /// Declared for a later slice: the entities the failure
    /// touched. Empty until that slice populates it — never
    /// invented.
    pub affected_entities: Vec<String>,
    /// Declared for a later slice: the constraints the failure
    /// violated. Empty until that slice populates it — never
    /// invented.
    pub violated_constraints: Vec<String>,
    /// Declared for a later slice: refs into the evidence
    /// store. Empty until that store exists — never invented.
    pub evidence_refs: Vec<String>,
}

/// One entry in the constraint log: the reconciliation of a stated
/// desired state against what actually happened — the execution, the
/// check, the derived delta and the derived verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstraintLogEntry {
    pub seq: u64,
    pub constraint_id: String,
    pub task_id: String,
    pub intent: String,
    pub target: String,
    pub desired_state: String,
    pub execution: RunResult,
    /// The ladder's evidence, one entry per declared check that ran.
    /// Replaces the single `check` of v0.1; entries written before
    /// the ladder existed load with an empty ladder, not an error.
    #[serde(default)]
    pub checks: Vec<CheckOutcome>,
    pub verdict: Verdict,
    pub revision: String,
    #[serde(default)]
    pub changed_subjects: Vec<String>,
    #[serde(default)]
    pub attempts: Vec<AttemptRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_seq: Option<u64>,
    pub at_ms: u128,
}

/// One solve run, as requested by the operator.
#[derive(Debug, Clone)]
pub struct SolveRequest {
    /// The tree whose `worktrees/` and store the loop uses.
    pub root: PathBuf,
    pub intent: String,
    pub target: String,
    pub desired_state: String,
    pub execute: Vec<String>,
    /// The verification ladder (A5): every check that must pass.
    pub checks: Vec<CheckSpec>,
    /// The model that produces the act (v0.1). When set, the
    /// editor loop replaces `--execute`: prompt in on stdin,
    /// unified diff out on stdout, bounded by `attempts`.
    pub editor: Vec<String>,
    /// Bounded editor attempts (v0.1).
    pub attempts: u32,
    pub budget: usize,
    pub timeout_secs: u64,
    /// Record a [`fixture`](crate::fixture::Fixture) when the run does not
    /// succeed. `false` only for a replay, so replaying a failure cannot
    /// mint a new copy of the case it is replaying.
    pub record_fixture: bool,
}

/// The full report of one solve run.
#[derive(Debug, Clone, Serialize)]
pub struct SolveReport {
    /// The `trace:<id>` observation this run wrote into the root store. Cite
    /// this instead of re-deriving which log rows were "the run".
    pub trace_id: String,
    pub constraint: Constraint,
    pub task: Task,
    pub execution: RunResult,
    /// The ladder's evidence, one entry per declared check.
    pub checks: Vec<CheckOutcome>,
    /// The weakest level the caller declared, or `None` when no check was
    /// declared. A declaration, not a measurement: see [`declared_floor`].
    pub declared_floor: Option<CheckLevel>,
    pub outcome: TaskOutcome,
    /// The editor attempt history; empty in v0.
    pub attempts: Vec<AttemptRecord>,
    /// A7 minimal-delta score: the changed surface (added +
    /// removed lines) of the final attempt's patch. This is not the total
    /// worktree delta when attempts build on earlier edits.
    pub delta_score: usize,
    pub log_entry: ConstraintLogEntry,
    /// The `fixture:<id>` written for a run that did not succeed, if one was
    /// recorded. `None` on success, and `None` on a replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixture_id: Option<String>,
}

/// Run the loop: open the dossier, state the constraint, execute the
/// act in the worktree, verify with one bounded check, and reconcile
/// into the constraint log.
///
/// `execute` is the act (command + argv); `check` is the acceptance
/// test (command + argv). Both run bounded with cwd = the task
/// worktree. The check's name — its argv joined — is the declared
/// check of the dossier, so the derived verdict is about exactly the
/// test this loop ran: `success` requires it to have run and passed.
pub fn solve(req: SolveRequest, engine: &QueryEngine<'_>) -> anyhow::Result<SolveReport> {
    let SolveRequest {
        root,
        intent,
        target,
        desired_state,
        execute,
        checks,
        editor,
        attempts,
        budget,
        timeout_secs,
        record_fixture,
    } = req;
    if execute.is_empty() && editor.is_empty() {
        anyhow::bail!(
            "solve needs an --execute command or an --editor: the act to run in the worktree"
        );
    }
    if checks.is_empty() {
        anyhow::bail!(
            "solve needs a --check: the acceptance test (repeatable — the verification ladder)"
        );
    }
    // The dossier's declared checks: the constraint's acceptance
    // criteria, one per ladder rung the caller chose to arm.
    let declared: Vec<String> = checks.iter().map(|c| c.name.clone()).collect();

    // The execution trace for this run. `solve` is the one loop here that
    // already produces its own evidence — a worktree, an act, a ladder, a
    // recorded verdict — so it is the run most worth carrying as one typed
    // object with a single id the CLI can show.
    let mut tr = physis_runtime::TraceContext::start("solve", intent.clone());
    tr.begin(
        SpanKind::Compile,
        "dossier",
        format!("target={target} budget={budget} checks={}", declared.len()),
    );

    // 1. Dossier: isolated worktree on a new branch, bounded context
    //    packet, affected-world survey, and the delta baseline pinned
    //    inside the worktree's own store.
    let task = new_task_for(&root, &intent, Some(&target), &declared, engine, budget)?;
    tr.end(format!("task={} worktree={}", task.id, task.path.display()));

    // 2. The constraint object: the desired state, written into the
    //    worktree beside the dossier, so the worktree alone carries
    //    everything needed to judge it later.
    let constraint = Constraint {
        id: format!("constraint-{}", task.id),
        intent: intent.clone(),
        target: target.clone(),
        desired_state: desired_state.clone(),
        execute: execute.clone(),
        checks: checks.clone(),
        editor: editor.clone(),
        attempts,
        created_ms: now_ms(),
    };
    std::fs::write(
        task.path.join("constraint.json"),
        serde_json::to_string_pretty(&constraint)?,
    )?;

    // 3. The act, and 4. the verification — one bounded run of every
    //    declared check. v0: the operator's command is the act.
    //    v0.1 (--editor): the model is the act; the editor loop runs
    //    the ladder once per attempt, and the last attempt's ladder
    //    is the verification, so the verdict is about exactly the
    //    checks this loop ran.
    let (execution, verification, attempts_log) = if editor.is_empty() {
        tr.begin(SpanKind::Act, "act", execute.join(" "));
        let execution = run_bounded(&execute, &task.path, timeout_secs)?;
        tr.end(format!("status={}", execution.status));
        tr.begin(SpanKind::Verify, "ladder", declared.join(" | "));
        let verification = run_ladder(&checks, &task.path, timeout_secs)?;
        (execution, verification, Vec::new())
    } else {
        tr.begin(SpanKind::Act, "editor", format!("attempts={attempts}"));
        let out = editor_loop(&constraint, &task, timeout_secs)?;
        tr.end(format!("attempts={}", out.2.len()));
        out
    };
    let mut check_outcomes: Vec<CheckOutcome> = verification
        .iter()
        .map(|run| CheckOutcome {
            name: run.name.clone(),
            status: check_status_of(&run.result),
            detail: Some(format!(
                "{} [{}] in {} ms{}",
                run.result.status,
                run.level,
                run.result.duration_ms,
                if run.result.stderr.trim().is_empty() {
                    String::new()
                } else {
                    format!(" — {}", run.result.stderr.trim())
                }
            )),
        })
        .collect();
    for (name, run) in std::iter::once(("execution", &execution)).chain(
        attempts_log
            .last()
            .map(|attempt| ("editor", &attempt.editor)),
    ) {
        if run.status != "completed" || run.timed_out {
            check_outcomes.push(CheckOutcome {
                name: name.into(),
                status: check_status_of(run),
                detail: Some(format!("{}: {}", run.status, run.stderr)),
            });
        }
    }

    // One score per check, on the span that ran them. `Unverifiable` keeps its
    // own label: a missing tool is scored 0.0 like a failure, but it must never
    // read as one.
    for c in &check_outcomes {
        tr.score(FeedbackScore::checked(
            format!("check:{}", c.name),
            match c.status {
                CheckStatus::Passed => "passed",
                CheckStatus::Failed => "failed",
                CheckStatus::Unverifiable => "unverifiable",
                CheckStatus::Unrun => "unrun",
            },
            c.detail.clone().unwrap_or_default(),
        ));
    }
    tr.end(format!(
        "{} of {} checks ran",
        check_outcomes.len(),
        checks.len()
    ));

    // 5. Reconcile: observe the worktree as it now is, then derive the
    //    delta from the canonical log and the verdict from the ladder —
    //    neither is asserted by the loop — and record one outcome
    //    observation in the root store.
    let cfg = physis_discover::DiscoverConfig::default();
    let (task_rt, _) = physis_runtime::Runtime::observe(&task.path, &cfg)?;
    let reported = check_outcomes.clone();
    let outcome = record_outcome(&root, &task, &reported, &task_rt.snap, None)?;

    // 6. The constraint log: the append-only reconciliation entry.
    let log_entry = append_constraint_entry(
        &root,
        &constraint,
        &task,
        &execution,
        &check_outcomes,
        &outcome,
        &attempts_log,
    )?;

    // 7. The trace: the run as one object, carrying the verdict the ladder
    //    derived (not one this loop asserts). Written into the *root* store,
    //    because the worktree's store is a throwaway that the next run
    //    recreates.
    tr.set_revision(outcome.revision.clone());
    tr.set_output(format!("verdict={:?}", outcome.verdict));
    tr.score(FeedbackScore::verified(
        "verified-task-success",
        outcome.verdict == Verdict::Success,
        format!(
            "verdict={:?} at revision {} ({} of {} checks ran)",
            outcome.verdict,
            outcome.revision,
            check_outcomes.len(),
            checks.len()
        ),
    ));
    let trace_id = tr.trace_id().to_string();
    physis_runtime::trace_context::record_trace_at(&root, &tr.finish());

    // 8. A run that did not succeed leaves a replayable case: the recipe it
    //    stated plus the verdict the ladder derived. Only the failure is
    //    recorded — a success is already the evidence, and a fixture for it
    //    would be a case that has nothing to regress against.
    let fixture_id = if record_fixture && outcome.verdict != Verdict::Success {
        let failing = check_outcomes
            .iter()
            .find(|c| c.status != CheckStatus::Passed)
            .map(|c| crate::fixture::check_label(c.status).to_string())
            .unwrap_or_default();
        let fixture = crate::fixture::Fixture::for_failure(
            &constraint,
            outcome.verdict,
            failing,
            &outcome.revision,
            &trace_id,
            budget,
            timeout_secs,
        );
        let id = fixture.id.clone();
        let _ = physis_store::append_observation(
            &physis_store::StorePaths::for_tree(&root),
            fixture.to_observation(),
        );
        Some(id)
    } else {
        None
    };

    Ok(SolveReport {
        trace_id,
        constraint,
        task,
        execution,
        checks: check_outcomes,
        declared_floor: declared_floor(&checks),
        outcome,
        attempts: attempts_log.clone(),
        delta_score: delta_score(&attempts_log),
        log_entry,
        fixture_id,
    })
}

/// One bounded run's contribution to the ladder. Three outcomes stay distinct:
/// exit 0 passed, a non-zero exit failed, and a run that never started (spawn
/// failure) or was killed at the deadline is **unverifiable** — reporting a
/// never-started check as `Failed` blames the change for a missing tool.
fn check_status_of(run: &RunResult) -> CheckStatus {
    if run.status == "not-run" {
        CheckStatus::Unrun
    } else if run.timed_out || run.status == "spawn-failed" {
        CheckStatus::Unverifiable
    } else if run.status == "completed" {
        CheckStatus::Passed
    } else {
        CheckStatus::Failed
    }
}

/// The weakest rung a caller declared.
///
/// This names what was **declared**, never what was proven: the ladder verifies
/// that the commands ran and passed, and an exit status cannot say what a
/// command is. `--check "true"` declares the default level and passes; the
/// floor makes that claim visible instead of letting "the ladder passed" be
/// read as "the change was verified deeply".
pub fn declared_floor(checks: &[CheckSpec]) -> Option<CheckLevel> {
    checks.iter().map(|c| c.level).min_by_key(|l| l.rung())
}

/// Run the whole ladder: every declared check, bounded, cwd pinned
/// to the worktree, in declaration order. The ladder stops at the
/// first failing rung — a check that cannot pass tells the next
/// rung nothing, and the failure is the evidence the repair loop
/// needs.
fn run_ladder(
    checks: &[CheckSpec],
    cwd: &Path,
    timeout_secs: u64,
) -> anyhow::Result<Vec<CheckRun>> {
    let mut out = Vec::with_capacity(checks.len());
    for spec in checks {
        let result = run_bounded(&spec.command, cwd, timeout_secs)?;
        let failed = result.timed_out || result.status != "completed";
        out.push(CheckRun {
            name: spec.name.clone(),
            level: spec.level,
            result,
        });
        if failed {
            break;
        }
    }
    Ok(out)
}

/// Append one constraint-log entry and return it with its seq.
fn append_constraint_entry(
    root: &Path,
    constraint: &Constraint,
    task: &Task,
    execution: &RunResult,
    checks: &[CheckOutcome],
    outcome: &TaskOutcome,
    attempts: &[AttemptRecord],
) -> anyhow::Result<ConstraintLogEntry> {
    let paths = physis_store::StorePaths::for_tree(root);
    paths.ensure()?;
    let entry = ConstraintLogEntry {
        seq: constraint_log_len(&paths.constraints()),
        constraint_id: constraint.id.clone(),
        task_id: task.id.clone(),
        intent: constraint.intent.clone(),
        target: constraint.target.clone(),
        desired_state: constraint.desired_state.clone(),
        execution: execution.clone(),
        checks: checks.to_vec(),
        verdict: outcome.verdict,
        revision: outcome.revision.clone(),
        changed_subjects: outcome.changed_subjects.clone(),
        attempts: attempts.to_vec(),
        recorded_seq: outcome.recorded_seq,
        at_ms: now_ms(),
    };
    let line = serde_json::to_string(&entry)?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.constraints())?;
    writeln!(f, "{line}")?;
    Ok(entry)
}

/// Read the constraint log. A torn tail ends the log: entries after
/// the first unparseable line are not entries.
pub fn load_constraints(root: &Path) -> Vec<ConstraintLogEntry> {
    let path = physis_store::StorePaths::for_tree(root).constraints();
    let Ok(f) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<ConstraintLogEntry>(&line) {
            Ok(entry) => out.push(entry),
            Err(_) => break,
        }
    }
    out
}

fn constraint_log_len(path: &Path) -> u64 {
    let Ok(f) = std::fs::File::open(path) else {
        return 0;
    };
    let mut count = 0;
    for line in BufReader::new(f).lines() {
        if line.is_ok() {
            count += 1;
        }
    }
    count
}
/// The editor loop (v0.2): bounded attempts of
/// prompt → model → diff → apply → ladder. Every attempt
/// applies to the current tree without resetting tracked files.
/// A failed rung re-plans: the next attempt's
/// prompt carries the previous diff and the counterexamples
/// of every failed attempt so far (P3 — failures become
/// structured evidence, accumulated across the whole loop,
/// not the previous attempt's prose). Returns the last apply
/// (the execution the log records), the last attempt's
/// ladder (the dossier's verification), and the attempt
/// history with each attempt's delta size.
fn editor_loop(
    constraint: &Constraint,
    task: &Task,
    timeout_secs: u64,
) -> anyhow::Result<(RunResult, Vec<CheckRun>, Vec<AttemptRecord>)> {
    let mut history: Vec<AttemptRecord> = Vec::new();
    // P3: every failed check of every attempt, accumulated.
    // The next prompt receives constraints derived from ALL
    // previous counterexamples — not only the previous
    // attempt's prose stderr — so a repair that needs
    // evidence from attempt 1 still sees it in attempt 5.
    let mut counterexamples: Vec<Counterexample> = Vec::new();
    let mut last_apply = None;
    let mut last_ladder: Option<Vec<CheckRun>> = None;
    for n in 1..=constraint.attempts.max(1) {
        // HEAD is provenance, not a claim that the worktree is clean.
        // An unknown HEAD cannot authorize the editor.
        let revision = worktree_head(&task.path);
        if revision == "unknown" {
            anyhow::bail!("task path is not a Git worktree root with a known HEAD");
        }
        let prompt = build_editor_prompt(constraint, task, n, history.last(), &counterexamples);
        let editor_run =
            run_bounded_with_stdin(&constraint.editor, &task.path, timeout_secs, Some(&prompt))?;
        let patch = extract_diff(&editor_run.stdout);
        let (added, removed) = delta_cost(&patch);
        let reset = RunResult {
            argv: Vec::new(),
            status: "not-run".into(),
            exit_code: None,
            timed_out: false,
            duration_ms: 0,
            stdout: String::new(),
            stderr: "tracked edits preserved; no reset performed".into(),
        };
        // The patch travels on stdin: no patch file in the
        // worktree, so the delta stays the model's edit alone.
        // `--recount` recomputes hunk line counts from the
        // hunk bodies: models write plausible-looking headers
        // with off-by-one counts, while the context match —
        // the real correctness gate — is unchanged.
        // `--ignore-whitespace` tolerates trailing spaces a
        // model leaves on context lines.
        let apply = if editor_run.status == "completed" && !editor_run.timed_out {
            run_bounded_with_stdin(
                &[
                    "git".into(),
                    "apply".into(),
                    "--recount".into(),
                    "--ignore-whitespace".into(),
                    "-".into(),
                ],
                &task.path,
                timeout_secs,
                Some(&patch),
            )?
        } else {
            RunResult {
                argv: vec!["git".into(), "apply".into()],
                status: "not-run".into(),
                exit_code: None,
                timed_out: false,
                duration_ms: 0,
                stdout: String::new(),
                stderr: "editor did not complete successfully".into(),
            }
        };
        let ladder = run_ladder(&constraint.checks, &task.path, timeout_secs)?;
        let passed = editor_run.status == "completed"
            && !editor_run.timed_out
            && apply.status == "completed"
            && !apply.timed_out
            && ladder_passed(&ladder);
        // Every failed rung of this attempt becomes a
        // counterexample. The ladder stops at the first
        // failing rung, so a failed attempt adds exactly
        // one — and a passing attempt adds none.
        counterexamples.extend(counterexamples_from(&constraint.intent, &revision, &ladder));
        history.push(AttemptRecord {
            n,
            editor: editor_run,
            patch: bounded_head(&patch, PATCH_LIMIT),
            reset,
            apply: apply.clone(),
            checks: ladder.clone(),
            added_lines: added,
            removed_lines: removed,
        });
        last_apply = Some(apply);
        last_ladder = Some(ladder);
        if passed {
            break;
        }
    }
    Ok((
        last_apply.unwrap_or_else(|| RunResult {
            argv: constraint.editor.clone(),
            status: "not-run".into(),
            exit_code: None,
            timed_out: false,
            duration_ms: 0,
            stdout: String::new(),
            stderr: String::new(),
        }),
        last_ladder.expect("at least one attempt runs the ladder"),
        history,
    ))
}

/// The ladder passes only when every rung that ran, passed. A
/// ladder that stopped early (a failing rung halts the rest) has
/// not passed: the unreached rungs are not evidence.
fn ladder_passed(ladder: &[CheckRun]) -> bool {
    !ladder.is_empty()
        && ladder
            .iter()
            .all(|run| !run.result.timed_out && run.result.status == "completed")
}

/// The worktree HEAD at attempt start: the revision an
/// attempt's diff is judged against. `unknown` when the
/// revision cannot be established (no git, an unborn HEAD,
/// or a path inside an enclosing repository) — never guessed.
fn worktree_head(path: &Path) -> String {
    let Ok(prefix) = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-prefix"])
        .output()
    else {
        return "unknown".into();
    };
    if !prefix.status.success() || !String::from_utf8_lossy(&prefix.stdout).trim().is_empty() {
        return "unknown".into();
    }
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "HEAD"])
        .output()
    else {
        return "unknown".into();
    };
    if !out.status.success() {
        return "unknown".into();
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if head.is_empty() {
        return "unknown".into();
    }
    head
}

/// The counterexamples of one attempt: every failed rung of
/// its ladder, as structured evidence. The ladder stops at the
/// first failing rung, so a failed attempt yields exactly one;
/// a passing attempt yields none.
fn counterexamples_from(
    goal: &str,
    attempt_revision: &str,
    ladder: &[CheckRun],
) -> Vec<Counterexample> {
    ladder
        .iter()
        .filter(|run| run.result.timed_out || run.result.status != "completed")
        .map(|run| Counterexample {
            goal: goal.to_string(),
            attempt_revision: attempt_revision.to_string(),
            verification_level: run.level,
            check_name: run.name.clone(),
            command: run.result.argv.clone(),
            exit_status: run.result.exit_code,
            bounded_output: counterexample_output(&run.result),
            affected_entities: Vec::new(),
            violated_constraints: Vec::new(),
            evidence_refs: Vec::new(),
        })
        .collect()
}

/// A counterexample's bounded output: the bounded tail of the
/// run's stderr, then its stdout — each capped at
/// `FAILURE_LIMIT`, because the failure summary lives at the
/// end of the output.
fn counterexample_output(result: &RunResult) -> String {
    let mut out = String::new();
    if !result.stderr.trim().is_empty() {
        out.push_str(&bounded_tail(&result.stderr, FAILURE_LIMIT));
    }
    if !result.stdout.trim().is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&bounded_tail(&result.stdout, FAILURE_LIMIT));
    }
    out
}

/// The changed surface of a diff (A7 minimal-delta input): lines
/// added and removed, `+++`/`---` headers excluded. The full
/// delta score is the changed surface of the final attempt:
/// added + removed lines, headers excluded by `delta_cost`.
/// Lower is more minimal. Zero when no attempt ran.
fn delta_score(attempts: &[AttemptRecord]) -> usize {
    attempts
        .last()
        .map(|a| a.added_lines + a.removed_lines)
        .unwrap_or(0)
}

/// The changed-surface term of the delta score, per patch:
/// added and removed lines, headers excluded. Recorded per
/// attempt so the score is evidence, not an estimate.
fn delta_cost(patch: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// The editor prompt: everything the model needs to produce
/// the act, bounded. A one-shot completion cannot read files,
/// so the target file's text travels in the prompt. The
/// failures are the evidence: every counterexample from
/// every previous attempt is rendered — check name, level,
/// command, exit status and bounded output — bounded by a
/// stated cap, plus the previous attempt's diff.
fn build_editor_prompt(
    constraint: &Constraint,
    task: &Task,
    attempt: u32,
    previous: Option<&AttemptRecord>,
    counterexamples: &[Counterexample],
) -> String {
    let intent = &constraint.intent;
    let desired_state = &constraint.desired_state;
    let target = &constraint.target;
    let checks = &constraint.checks;
    let mut p = String::new();
    p.push_str("You are editing files in an isolated git worktree of a Rust repository.\n\n");
    p.push_str(&format!(
        "ATTEMPT {attempt} of a bounded loop; make this one count.\n"
    ));
    p.push_str(&format!("INTENT: {intent}\n"));
    p.push_str(&format!(
        "CONSTRAINT (the acceptance the change must satisfy): {desired_state}\n"
    ));
    p.push_str(&format!("TARGET: {target}\n"));
    p.push_str("ACCEPTANCE CHECKS (every one must exit 0):\n");
    for spec in checks {
        p.push_str(&format!(
            "  [{}] {}: {}\n",
            spec.level,
            spec.name,
            spec.command.join(" ")
        ));
    }
    p.push('\n');
    if let Some(packet) = &task.context {
        p.push_str(
            "STRUCTURAL CONTEXT for the target, from the repository's own observation store:\n",
        );
        p.push_str(&serde_json::to_string_pretty(packet).unwrap_or_default());
        p.push_str("\n\n");
    }
    // FILE block resolution: a `file:` target names its path directly;
    // anything else (symbol target, opaque handle) falls back to the
    // path resolved at task construction. Named `file:` prompts are
    // byte-identical to before.
    let rel_owned = target
        .strip_prefix("file:")
        .map(str::to_string)
        .or_else(|| task.target_path.clone());
    if let Some(rel) = rel_owned.as_deref() {
        let path = task.path.join(rel);
        if let Ok(text) = std::fs::read_to_string(&path) {
            let (body, truncated) = bounded_file(&text);
            p.push_str(&format!(
                "FILE {rel} ({} bytes{}) — the current state of the file you are editing:\n```\n{body}\n```\n\n",
                text.len(),
                if truncated { ", truncated" } else { "" },
            ));
        }
    }
    if !counterexamples.is_empty() {
        // P3: the failures are the evidence, structured.
        // Every failed check of every previous attempt is
        // rendered as a counterexample — check name, level,
        // command, exit status and bounded output — so the
        // repair sees exactly what broke, derived from the
        // run rather than from prose about it. The rendered
        // list is capped so a long loop cannot exhaust the
        // context; a cap is a stated limit, not a silent
        // drop, so the prompt says how many were omitted.
        let rendered = counterexamples.len().min(COUNTEREXAMPLE_LIMIT);
        p.push_str(&format!(
            "COUNTEREXAMPLES ({} from every failed check of every previous attempt):\n",
            counterexamples.len()
        ));
        for (i, cx) in counterexamples.iter().enumerate().take(rendered) {
            let exit = match cx.exit_status {
                Some(code) => code.to_string(),
                None => "none".to_string(),
            };
            p.push_str(&format!(
                "COUNTEREXAMPLE {} — goal: {}\nattempt revision: {}\ncheck [{}] {}\ncommand: {}\nexit status: {}\nbounded output:\n```\n{}\n```\n",
                i + 1,
                cx.goal,
                cx.attempt_revision,
                cx.verification_level,
                cx.check_name,
                cx.command.join(" "),
                exit,
                cx.bounded_output,
            ));
        }
        let omitted = counterexamples.len() - rendered;
        if omitted > 0 {
            p.push_str(&format!(
                "… {omitted} of {} counterexamples omitted (rendering cap: {COUNTEREXAMPLE_LIMIT})\n",
                counterexamples.len()
            ));
        }
        p.push('\n');
    }
    if let Some(prev) = previous {
        p.push_str(&format!(
            "The previous diff (attempt {}, {} lines added, {} removed):\n```diff\n{}\n```\nRevise the diff so every acceptance check passes. The current worktree retains prior edits; output an incremental diff against its current state.\n\n",
            prev.n, prev.added_lines, prev.removed_lines, prev.patch,
        ));
    }
    p.push_str(
        "Produce a unified diff (git apply format) that satisfies the constraint.\n\
         Rules: edit existing files only; do not create or delete files; the diff must apply \
         cleanly with `git apply`.\n\
         Format exactly like this example: every removed line prefixed with `-`, every added \
         line prefixed with `+`, unchanged context lines unprefixed, and the `--- a/` and \
         `+++ b/` file headers plus `@@ -start,count +start,count @@` hunk headers:\n\
         ```diff\n\
         --- a/crates/example.rs\n\
         +++ b/crates/example.rs\n\
         @@ -10,3 +10,4 @@\n\
          fn main() {\n\
         -    let x = 1;\n\
         +    let x = 2;\n\
         +    let y = 3;\n\
          }\n\
         ```\n\
         Output ONLY the diff, fenced in ```diff ... ```. One diff, \
         not multiple drafts. No explanation.\n",
    );
    p
}

/// The diff from an editor reply: the text between ```diff
/// fences, else between bare ``` fences, else a unified
/// diff found unfenced (from the first `--- a/` line to
/// the end), else the whole reply. A model that fenced
/// nothing hands back its whole reply, and `git apply`
/// is the judge of that.
fn extract_diff(stdout: &str) -> String {
    let mut patch = last_fenced(stdout, "```diff")
        .or_else(|| fenced(stdout, "```"))
        .or_else(|| unfenced_diff(stdout))
        .unwrap_or_else(|| stdout.trim().to_string());
    // Fence extraction trims the trailing newline, and
    // `git apply` rejects a patch whose final line has
    // none as corrupt — so put it back.
    if !patch.is_empty() && !patch.ends_with('\n') {
        patch.push('\n');
    }
    patch
}

/// The last ```diff fence: a model that revises within
/// one reply drafts first and corrects itself later, so
/// the final fence is the operative diff.
fn last_fenced(text: &str, fence: &str) -> Option<String> {
    let mut found = None;
    let mut from = 0;
    while let Some(rel) = text[from..].find(fence) {
        let start = from + rel;
        let after = &text[start + fence.len()..];
        // Skip the fence's info string (` ```rust `).
        let after = match after.find('\n') {
            Some(n) => &after[n + 1..],
            None => after,
        };
        let body = match after.find("```") {
            Some(end) => &after[..end],
            None => after,
        };
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            found = Some(trimmed.to_string());
        }
        from = start + fence.len();
    }
    found
}

/// A diff emitted without a fence: everything from the
/// first `--- a/` line to the end of the reply.
fn unfenced_diff(stdout: &str) -> Option<String> {
    let line = stdout.lines().find(|l| l.starts_with("--- a/"))?;
    let start = stdout.find(line)?;
    Some(stdout[start..].trim().to_string())
}

fn fenced(text: &str, fence: &str) -> Option<String> {
    let start = text.find(fence)?;
    let after = &text[start + fence.len()..];
    // Skip the fence's info string (` ```rust `) so it
    // does not leak into the body as patch text.
    let after = match after.find('\n') {
        Some(n) => &after[n + 1..],
        None => after,
    };
    let body = match after.find("```") {
        Some(end) => &after[..end],
        None => after,
    };
    Some(body.trim().to_string())
}

/// A bounded head: the first lines that fit, then a marker
/// saying what was dropped.
fn bounded_head(s: &str, limit: usize) -> String {
    let mut out = String::new();
    let total = s.lines().count();
    for (i, line) in s.lines().enumerate() {
        if out.len() + line.len() + 1 > limit {
            out.push_str(&format!("\n… bounded head: {i} of {total} lines"));
            return out;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A bounded tail: the last bytes that fit, on a char
/// boundary. A failure summary lives at the end of the
/// output, so the head is the part dropped.
fn bounded_tail(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut start = s.len() - limit;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("… bounded tail\n{}", &s[start..])
}

/// The target file's text, bounded to a head.
fn bounded_file(text: &str) -> (String, bool) {
    if text.len() <= FILE_LIMIT {
        return (text.to_string(), false);
    }
    let mut end = FILE_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}… truncated", &text[..end]), true)
}

/// Run one command bounded: cwd pinned, timeout enforced, output
/// captured to a bounded head. A command that outlives the deadline
/// is killed and reported as `timeout` — never as a pass.
pub fn run_bounded(argv: &[String], cwd: &Path, timeout_secs: u64) -> anyhow::Result<RunResult> {
    run_bounded_with_stdin(argv, cwd, timeout_secs, None)
}

/// Run one command bounded, optionally feeding it stdin. The
/// editor protocol needs stdin: the prompt (or the patch) in,
/// the reply (or the apply) out. The stdin write happens on its
/// own thread, so a child that never reads stdin cannot wedge
/// the wait loop — a child killed at the deadline closes the
/// pipe and ends the write.
pub fn run_bounded_with_stdin(
    argv: &[String],
    cwd: &Path,
    timeout_secs: u64,
    stdin: Option<&str>,
) -> anyhow::Result<RunResult> {
    if argv.is_empty() {
        anyhow::bail!("run_bounded: empty argv");
    }
    let started = Instant::now();
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match stdin {
        Some(_) => {
            cmd.stdin(Stdio::piped());
        }
        None => {
            cmd.stdin(Stdio::null());
        }
    }
    // A command that cannot start is a reported outcome, not an error: the
    // ladder records it as `spawn-failed` and the verdict becomes Unverifiable.
    // Returning `Err` here made a missing check binary abort the whole solve —
    // echoing the demo's `control_b`, which reports a missing tool as
    // unverifiable rather than as a failure of the change.
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return Ok(RunResult {
                argv: argv.to_vec(),
                status: "spawn-failed".into(),
                exit_code: None,
                timed_out: false,
                duration_ms: started.elapsed().as_millis(),
                stdout: String::new(),
                stderr: format!("spawn failed: {e}"),
            });
        }
    };
    let writer = match (stdin, child.stdin.take()) {
        (Some(data), Some(mut pipe)) => {
            let data = data.as_bytes().to_vec();
            Some(std::thread::spawn(move || {
                let _ = pipe.write_all(&data);
            }))
        }
        _ => None,
    };
    // Drain both pipes concurrently. Without this the child blocks on
    // write once a pipe buffer fills (~64 kB) and the wait loop below
    // spins to the timeout with no output.
    let out_pipe = child.stdout.take().expect("piped stdout");
    let err_pipe = child.stderr.take().expect("piped stderr");
    let out_thread = std::thread::spawn(move || read_bounded(out_pipe, OUTPUT_LIMIT));
    let err_thread = std::thread::spawn(move || read_bounded(err_pipe, OUTPUT_LIMIT));
    let deadline = started + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break std::process::ExitStatus::default();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(RunResult {
                    argv: argv.to_vec(),
                    status: "spawn-failed".into(),
                    exit_code: None,
                    timed_out: false,
                    duration_ms: started.elapsed().as_millis(),
                    stdout: out_thread.join().unwrap_or_default(),
                    stderr: format!("wait failed: {e}"),
                });
            }
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if let Some(w) = writer {
        let _ = w.join();
    }
    let (status, exit_code) = if timed_out {
        ("timeout".to_string(), None)
    } else {
        (
            if status.success() {
                "completed"
            } else {
                "failed"
            }
            .to_string(),
            status.code(),
        )
    };
    Ok(RunResult {
        argv: argv.to_vec(),
        status,
        exit_code,
        timed_out,
        duration_ms: started.elapsed().as_millis(),
        stdout,
        stderr,
    })
}

/// Read a pipe to a bounded head: the first `limit` bytes, then stop.
fn read_bounded<R: std::io::Read>(mut r: R, limit: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() >= limit {
                    buf.truncate(limit);
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_tag_is_stripped_only_when_it_is_a_tag() {
        // Mirrors the shape `physis_runtime::namespace_subject` writes:
        // `r{digits}:` at the start of an otherwise bare id.
        assert_eq!(strip("r0:crates/a/src/lib.rs"), "crates/a/src/lib.rs");
        assert_eq!(strip("r10:symbol:x::y"), "symbol:x::y");
        // Not tags: no digits, digits without a colon, a colon without
        // digits, or a tag that is not at the start.
        assert_eq!(strip("release/notes"), "release/notes");
        assert_eq!(strip("r0foo"), "r0foo");
        assert_eq!(strip("r:foo"), "r:foo");
        assert_eq!(strip("prefix r0:rest"), "prefix r0:rest");
    }

    fn strip(s: &str) -> &str {
        // The parser's rule, local copy so this test pins the shape
        // without depending on physis-query.
        let Some(rest) = s.strip_prefix('r') else {
            return s;
        };
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b':') {
            &rest[digits + 1..]
        } else {
            s
        }
    }

    #[test]
    fn a_check_maps_to_exactly_one_status() {
        // Exit 0 passes, non-zero fails, a timeout is unverifiable — and a
        // check that never started (spawn failure) is unverifiable too, not a
        // failure of the change. Tested against the production rule, not a
        // copy of it.
        let completed = RunResult {
            argv: vec!["true".into()],
            status: "completed".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 1,
            stdout: String::new(),
            stderr: String::new(),
        };
        let failed = RunResult {
            exit_code: Some(1),
            status: "failed".into(),
            ..completed.clone()
        };
        let timed_out = RunResult {
            status: "timeout".into(),
            timed_out: true,
            exit_code: None,
            ..completed.clone()
        };
        let never_started = RunResult {
            argv: vec!["definitely-not-a-binary-xyz".into()],
            status: "spawn-failed".into(),
            exit_code: None,
            ..completed.clone()
        };
        assert_eq!(status_of(&completed), CheckStatus::Passed);
        assert_eq!(status_of(&failed), CheckStatus::Failed);
        assert_eq!(status_of(&timed_out), CheckStatus::Unverifiable);
        assert_eq!(status_of(&never_started), CheckStatus::Unverifiable);
    }

    fn status_of(run: &RunResult) -> CheckStatus {
        super::check_status_of(run)
    }

    #[test]
    fn run_bounded_reports_a_spawn_failure_instead_of_lying_about_an_exit() {
        let run = run_bounded(&["definitely-not-a-binary-xyz".into()], Path::new("."), 30)
            .expect("a spawn failure is reported, not an Err");
        assert_eq!(run.status, "spawn-failed");
        assert_eq!(run.exit_code, None);
        assert!(!run.timed_out);
        assert_eq!(super::check_status_of(&run), CheckStatus::Unverifiable);
    }

    #[test]
    fn run_bounded_reports_a_timeout_and_kills_the_child() {
        let run = run_bounded(&["sleep".into(), "30".into()], Path::new("."), 1)
            .expect("a bounded run reports, not errors");
        assert!(
            run.timed_out,
            "a child past the deadline is killed: {run:?}"
        );
        assert_eq!(run.status, "timeout");
        assert_eq!(run.exit_code, None);
        assert!(run.duration_ms < 5_000, "killed at the deadline: {run:?}");
    }

    #[test]
    fn run_bounded_captures_output_to_a_bounded_head() {
        let run = run_bounded(&["echo".into(), "hello".into()], Path::new("."), 30).expect("runs");
        assert_eq!(run.status, "completed");
        assert_eq!(run.exit_code, Some(0));
        assert_eq!(run.stdout.trim(), "hello");
    }

    #[test]
    fn run_bounded_cannot_be_called_with_an_empty_argv() {
        assert!(run_bounded(&[], Path::new("."), 30).is_err());
    }

    #[test]
    fn the_constraint_log_round_trips_and_a_torn_tail_ends_it() {
        let root = std::env::temp_dir().join(format!("physis-solve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let paths = physis_store::StorePaths::for_tree(&root);
        paths.ensure().unwrap();
        let entry = ConstraintLogEntry {
            seq: 0,
            constraint_id: "constraint-task-001".into(),
            task_id: "task-001".into(),
            intent: "make it honest".into(),
            target: "file:src/lib.rs".into(),
            desired_state: "a test exists".into(),
            execution: RunResult {
                argv: vec!["true".into()],
                status: "completed".into(),
                exit_code: Some(0),
                timed_out: false,
                duration_ms: 1,
                stdout: String::new(),
                stderr: String::new(),
            },
            checks: vec![CheckOutcome {
                name: "cargo test".into(),
                status: CheckStatus::Passed,
                detail: None,
            }],
            verdict: Verdict::Success,
            revision: "seq:9".into(),
            changed_subjects: vec!["file:src/lib.rs".into()],
            attempts: Vec::new(),
            recorded_seq: Some(10),
            at_ms: 1,
        };
        let line = serde_json::to_string(&entry).unwrap();
        {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(paths.constraints())
                .unwrap();
            writeln!(f, "{line}").unwrap();
            // A torn tail: the next line is not an entry.
            writeln!(f, "{{not json").unwrap();
        }

        let loaded = load_constraints(&root);
        assert_eq!(loaded.len(), 1, "a torn tail ends the log: {loaded:?}");
        assert_eq!(loaded[0].constraint_id, entry.constraint_id);
        assert_eq!(loaded[0].verdict, Verdict::Success);
        assert_eq!(loaded[0].changed_subjects, entry.changed_subjects);
        assert_eq!(loaded[0].checks.len(), 1, "the ladder round-trips");
        assert_eq!(loaded[0].checks[0].name, "cargo test");

        // An entry written before the ladder existed — one
        // `check` object, no `checks` array — loads from an
        // intact log with an empty ladder, not an error.
        // A separate root: the torn tail above ends its
        // log, and nothing may be appended after a torn tail.
        let legacy_root = root.join("legacy");
        let _ = std::fs::remove_dir_all(&legacy_root);
        std::fs::create_dir_all(&legacy_root).unwrap();
        let legacy_paths = physis_store::StorePaths::for_tree(&legacy_root);
        legacy_paths.ensure().unwrap();
        let legacy = r#"{"seq":1,"constraint_id":"c-legacy","task_id":"task-000","intent":"i","target":"file:a.rs","desired_state":"d","execution":{"argv":["true"],"status":"completed","exit_code":0,"timed_out":false,"duration_ms":1,"stdout":"","stderr":""},"check":{"name":"cargo test","status":"passed","detail":null},"verdict":"success","revision":"seq:1","changed_subjects":[],"attempts":[],"recorded_seq":1,"at_ms":1}"#;
        {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(legacy_paths.constraints())
                .unwrap();
            writeln!(f, "{legacy}").unwrap();
        }
        let loaded = load_constraints(&legacy_root);
        assert_eq!(
            loaded.len(),
            1,
            "a pre-ladder entry is history, not an error"
        );
        assert_eq!(loaded[0].constraint_id, "c-legacy");
        assert!(
            loaded[0].checks.is_empty(),
            "a pre-ladder entry loads with an empty ladder: {:?}",
            loaded[0].checks
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_ladder_parses_its_levels_and_rejects_typos() {
        assert_eq!(CheckLevel::parse("syntax"), Some(CheckLevel::Syntax));
        assert_eq!(CheckLevel::parse("formal"), Some(CheckLevel::Formal));
        assert_eq!(CheckLevel::parse("Syntax"), None, "levels are lowercase");
        // `test` is not a level: a typo must not silently downgrade
        // the evidence a constraint is judged by.
        assert_eq!(CheckLevel::parse("test"), None);
        assert_eq!(CheckLevel::Tests.rung(), 4);
        assert_eq!(CheckLevel::Formal.rung(), 9);
    }

    #[test]
    fn the_declared_floor_names_the_weakest_rung_and_claims_nothing_more() {
        let spec = |s: &str| CheckSpec::parse(s).unwrap();
        assert_eq!(declared_floor(&[]), None);
        // A bare command declares the default level; the floor says so instead
        // of letting "the ladder passed" read as a deeper claim.
        let bare = spec("true");
        assert_eq!(bare.level, CheckLevel::Tests);
        assert_eq!(declared_floor(&[bare]), Some(CheckLevel::Tests));
        // The weakest of several wins, regardless of declaration order.
        let mixed = [
            spec("tests:unit:cargo test"),
            spec("static:fmt:cargo fmt --check"),
        ];
        assert_eq!(declared_floor(&mixed), Some(CheckLevel::Static));
    }

    #[test]
    fn a_check_spec_parses_all_three_cli_forms() {
        let full = CheckSpec::parse("types:check:cargo check --workspace").unwrap();
        assert_eq!(full.name, "check");
        assert_eq!(full.level, CheckLevel::Types);
        assert_eq!(full.command, vec!["cargo", "check", "--workspace"]);

        let named = CheckSpec::parse("unit:cargo test -p physis-task").unwrap();
        assert_eq!(named.name, "unit");
        assert_eq!(
            named.level,
            CheckLevel::Tests,
            "a bare name:command defaults to tests"
        );

        let bare = CheckSpec::parse("cargo test").unwrap();
        assert_eq!(bare.name, "cargo test");
        assert_eq!(bare.level, CheckLevel::Tests);

        // A bad level is an error, not a silent default.
        assert!(CheckSpec::parse("typo:x:cargo test").is_err());
        assert!(CheckSpec::parse("").is_err());
        assert!(
            CheckSpec::parse("tests:").is_err(),
            "an empty command is refused"
        );
    }

    #[test]
    fn the_ladder_passes_only_when_every_rung_that_ran_passed() {
        let pass = |status: &str, timed_out: bool| CheckRun {
            name: "c".into(),
            level: CheckLevel::Tests,
            result: RunResult {
                argv: vec!["true".into()],
                status: status.into(),
                exit_code: Some(0),
                timed_out,
                duration_ms: 1,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        assert!(ladder_passed(&[pass("completed", false)]));
        assert!(!ladder_passed(&[]), "an empty ladder is not evidence");
        assert!(!ladder_passed(&[pass("failed", false)]));
        assert!(
            !ladder_passed(&[pass("completed", true)]),
            "a timeout is not a pass"
        );
        // The ladder stops at the first failing rung, so a
        // one-rung ladder after a failure is the honest shape.
        assert!(!ladder_passed(&[
            pass("completed", false),
            pass("failed", false)
        ]));
    }

    #[test]
    fn run_ladder_stops_at_the_first_failing_rung() {
        let root = std::env::temp_dir().join(format!("physis-ladder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let checks = vec![
            CheckSpec {
                name: "first".into(),
                command: vec!["false".into()],
                level: CheckLevel::Tests,
            },
            CheckSpec {
                name: "second".into(),
                command: vec!["true".into()],
                level: CheckLevel::Types,
            },
        ];
        let ladder = run_ladder(&checks, &root, 30).unwrap();
        assert_eq!(ladder.len(), 1, "a failing rung halts the ladder");
        assert_eq!(ladder[0].name, "first");
        assert_eq!(ladder[0].result.status, "failed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delta_cost_counts_diff_lines_not_headers() {
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,3 @@\n ctx\n-removed\n+added\n+added2\n";
        assert_eq!(delta_cost(patch), (2, 1));
        assert_eq!(delta_cost(""), (0, 0));
    }

    #[test]
    fn the_minimal_delta_score_is_the_final_attempt_s_changed_surface() {
        // A7: the score is the changed surface of the attempt
        // whose diff the worktree carries — the last one. An
        // earlier, larger attempt does not count; no attempt
        // at all scores zero.
        fn attempt(added: usize, removed: usize) -> AttemptRecord {
            let bounded = || RunResult {
                argv: vec!["cmd".into()],
                status: "completed".into(),
                exit_code: Some(0),
                timed_out: false,
                duration_ms: 1,
                stdout: String::new(),
                stderr: String::new(),
            };
            AttemptRecord {
                n: 1,
                editor: bounded(),
                patch: String::new(),
                reset: bounded(),
                apply: bounded(),
                checks: Vec::new(),
                added_lines: added,
                removed_lines: removed,
            }
        }
        assert_eq!(delta_score(&[]), 0);
        assert_eq!(delta_score(&[attempt(9, 3)]), 12);
        assert_eq!(delta_score(&[attempt(9, 3), attempt(2, 0)]), 2);
    }

    #[test]
    fn extract_diff_takes_the_fenced_diff() {
        // The editor protocol: the model fences its diff in
        // ```diff … ```; anything around the fence is decoration.
        let stdout = "ollama:qwen\n```diff\n--- a/x.rs\n+++ b/x.rs\n```\ntrailing";
        assert_eq!(extract_diff(stdout), "--- a/x.rs\n+++ b/x.rs\n");
    }

    #[test]
    fn extract_diff_falls_back_to_a_bare_fence_then_the_whole_reply() {
        assert_eq!(extract_diff("```\n+line\n```"), "+line\n");
        // The fence info string must not leak into the body.
        assert_eq!(extract_diff("```rust\n+line\n```"), "+line\n");
        assert_eq!(extract_diff("+line only"), "+line only\n");
        assert_eq!(extract_diff(""), "");
    }

    #[test]
    fn extract_diff_falls_back_to_an_unfenced_diff() {
        // A model that emits the diff without a fence: the
        // diff runs from the first `--- a/` line to the end.
        let reply = "Here is the change:\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-x\n+x";
        assert_eq!(
            extract_diff(reply),
            "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-x\n+x\n"
        );
    }

    #[test]
    fn extract_diff_keeps_the_trailing_newline_git_apply_requires() {
        // `git apply` rejects a patch whose final line has
        // no newline as corrupt; fence extraction trims it,
        // so the extractor must put it back.
        let reply = "```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+x\n```";
        assert_eq!(
            extract_diff(reply),
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+x\n"
        );
    }

    #[test]
    fn extract_diff_takes_the_last_fence_when_a_model_revises() {
        // A model that drafts, then corrects itself in
        // the same reply: the last fence is the answer.
        let reply = "```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+y\n```\n\
                     That was wrong. The real change:\n\
                     ```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+z\n```";
        assert_eq!(
            extract_diff(reply),
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+z\n"
        );
        // An empty final fence does not erase the last
        // real one.
        let reply = "```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+z\n```\n```diff\n```";
        assert_eq!(
            extract_diff(reply),
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-x\n+z\n"
        );
    }

    #[test]
    fn run_bounded_with_stdin_feeds_the_child() {
        // `cat` echoes stdin: the pipe carries the prompt (or
        // the patch) into the child.
        let run =
            run_bounded_with_stdin(&["cat".into()], Path::new("."), 30, Some("hello via stdin"))
                .expect("runs");
        assert_eq!(run.status, "completed");
        assert_eq!(run.stdout.trim(), "hello via stdin");
    }

    #[test]
    fn bounded_tail_takes_the_end_on_a_char_boundary() {
        // Five bytes into a string of two-byte chars is not a
        // boundary: the tail must not split a character.
        let s = "αααααααααα";
        let tail = bounded_tail(s, 5);
        assert!(tail.ends_with("αα"), "a whole number of chars: {tail:?}");
        assert!(tail.contains("bounded tail"));
    }

    #[test]
    fn bounded_head_marks_what_it_dropped() {
        let s = "a\nb\nc";
        assert_eq!(bounded_head(s, 100), "a\nb\nc\n");
        let head = bounded_head(s, 2);
        assert!(head.contains("bounded head: 1 of 3 lines"), "{head:?}");
    }

    fn bounded_run() -> RunResult {
        RunResult {
            argv: vec!["cmd".into()],
            status: "completed".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 1,
            stdout: String::new(),
            stderr: String::new(),
        }
    }

    fn prompt_task() -> Task {
        Task {
            id: "task-prompt".into(),
            path: PathBuf::from("/nonexistent"),
            goal: "goal".into(),
            context: None,
            affected_entities: Vec::new(),
            expected_tests: Vec::new(),
            invariants: Vec::new(),
            target: "file:nonexistent.rs".into(),
            target_source: "explicit".into(),
            declared_checks: Vec::new(),
            checks_declared: true,
            created_seq: None,
            target_path: None,
        }
    }

    fn prompt_constraint() -> Constraint {
        Constraint {
            id: "constraint-prompt".into(),
            intent: "intent".into(),
            target: "file:nonexistent.rs".into(),
            desired_state: "state".into(),
            execute: Vec::new(),
            checks: Vec::new(),
            editor: Vec::new(),
            attempts: 1,
            created_ms: 1,
        }
    }

    #[test]
    fn failed_execution_cannot_pass_on_a_successful_check() {
        let root = std::env::temp_dir().join(format!(
            "physis-solve-failed-execution-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.join("tracked"), "old\n").unwrap();
        git(&["add", "tracked"]);
        git(&[
            "-c",
            "user.name=physis-test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ]);
        let snap = physis_query::build_snapshot(&[], None, None);
        let engine = QueryEngine::new(&snap);
        let request = SolveRequest {
            root: root.clone(),
            intent: "test".into(),
            target: "file:test".into(),
            desired_state: "test".into(),
            execute: vec!["false".into()],
            checks: vec![CheckSpec {
                name: "acceptance".into(),
                command: vec!["true".into()],
                level: CheckLevel::Tests,
            }],
            editor: Vec::new(),
            attempts: 1,
            budget: 100,
            timeout_secs: 10,
            record_fixture: false,
        };
        let report = solve(request.clone(), &engine).unwrap();
        assert_eq!(report.execution.status, "failed");
        assert_eq!(report.outcome.verdict, Verdict::Failed);
        assert!(report
            .checks
            .iter()
            .any(|check| check.name == "execution" && check.status == CheckStatus::Failed));
        let mut missing = request.clone();
        missing.execute = vec!["physis-missing-executable-for-test".into()];
        let report = solve(missing, &engine).unwrap();
        assert_eq!(report.outcome.verdict, Verdict::Unverifiable);
        let mut invalid_patch = request.clone();
        invalid_patch.execute.clear();
        invalid_patch.editor = vec!["sh".into(), "-c".into(), "printf not-a-diff".into()];
        invalid_patch.attempts = 2;
        let report = solve(invalid_patch, &engine).unwrap();
        assert_eq!(report.attempts.len(), 2);
        assert_eq!(report.outcome.verdict, Verdict::Failed);
        assert!(report
            .checks
            .iter()
            .any(|check| check.name == "execution" && check.status == CheckStatus::Failed));
        let mut failed_editor = request;
        failed_editor.execute.clear();
        failed_editor.editor = vec![
            "sh".into(),
            "-c".into(),
            "printf '%s\n' '--- a/tracked' '+++ b/tracked' '@@ -1 +1 @@' '-old' '+new'; exit 1"
                .into(),
        ];
        let report = solve(failed_editor, &engine).unwrap();
        assert_eq!(report.execution.status, "not-run");
        assert_eq!(report.outcome.verdict, Verdict::Failed);
        assert_eq!(
            std::fs::read_to_string(report.task.path.join("tracked")).unwrap(),
            "old\n"
        );
        assert!(report
            .checks
            .iter()
            .any(|check| check.name == "editor" && check.status == CheckStatus::Failed));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn editor_preserves_existing_tracked_edits_and_retries_incrementally() {
        let root = std::env::temp_dir().join(format!(
            "physis-task-preserve-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.join("tracked"), "base\n").unwrap();
        git(&["add", "tracked"]);
        git(&[
            "-c",
            "user.name=physis-test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ]);
        std::fs::write(root.join("tracked"), "base\nuser edit\n").unwrap();
        let mut task = prompt_task();
        task.path = root.clone();
        let mut constraint = prompt_constraint();
        constraint.target = "file:tracked".into();
        constraint.attempts = 2;
        constraint.editor = vec!["sh".into(), "-c".into(),
            "if grep -qx base tracked; then old=base; new=first; else old=first; new=second; fi; printf '%s\n' '--- a/tracked' '+++ b/tracked' '@@ -1,2 +1,2 @@' \"-$old\" \"+$new\" ' user edit'".into()];
        constraint.checks = vec![CheckSpec {
            name: "second attempt".into(),
            command: vec!["sh".into(), "-c".into(), "grep -qx second tracked".into()],
            level: CheckLevel::Tests,
        }];
        let (_, checks, history) = editor_loop(&constraint, &task, 30).unwrap();
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .all(|attempt| attempt.reset.status == "not-run"));
        assert!(ladder_passed(&checks));
        assert_eq!(
            std::fs::read_to_string(root.join("tracked")).unwrap(),
            "second\nuser edit\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    fn counterexample(i: usize) -> Counterexample {
        Counterexample {
            goal: "goal".into(),
            attempt_revision: "rev".into(),
            verification_level: CheckLevel::Tests,
            check_name: format!("check-{i}"),
            command: vec!["cmd".into()],
            exit_status: Some(1),
            bounded_output: format!("output-{i}"),
            affected_entities: Vec::new(),
            violated_constraints: Vec::new(),
            evidence_refs: Vec::new(),
        }
    }

    #[test]
    fn the_next_prompt_carries_every_previous_attempt_s_counterexample() {
        // P3's whole point: the repair loop's next prompt
        // receives constraints derived from ALL previous
        // counterexamples, not the previous attempt's prose
        // stderr. `cat` is the editor, so each attempt's
        // `editor.stdout` IS the prompt that attempt
        // received; and the check fails once per run with
        // a distinct, countable message, so attempt 3's
        // prompt naming "failure-1" proves the
        // accumulation — a prompt carrying only the
        // previous attempt's counterexample would name
        // "failure-2" alone.
        let root = std::env::temp_dir().join(format!("physis-p3-cx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--quiet"]);
        git(&[
            "-c",
            "user.email=physis@test",
            "-c",
            "user.name=physis",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "init",
        ]);

        // A check that fails once per run with a distinct
        // message: attempt N's counterexample carries
        // "failure-N".
        let counter = root.join("counter");
        let script = format!(
            "n=$(cat {} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {}; echo failure-$n; exit 1",
            counter.display(),
            counter.display()
        );
        let constraint = Constraint {
            id: "constraint-p3".into(),
            intent: "make the check pass".into(),
            target: "file:nonexistent.rs".into(),
            desired_state: "the check exits 0".into(),
            execute: Vec::new(),
            checks: vec![CheckSpec {
                name: "acceptance".into(),
                command: vec!["sh".into(), "-c".into(), script],
                level: CheckLevel::Tests,
            }],
            editor: vec!["cat".into()],
            attempts: 3,
            created_ms: 1,
        };
        let task = Task {
            id: "task-p3".into(),
            path: root.clone(),
            goal: "make the check pass".into(),
            context: None,
            affected_entities: Vec::new(),
            expected_tests: Vec::new(),
            invariants: Vec::new(),
            target: "file:nonexistent.rs".into(),
            target_source: "explicit".into(),
            declared_checks: Vec::new(),
            checks_declared: true,
            created_seq: None,
                    target_path: None,
};

        let (_, _, history) = editor_loop(&constraint, &task, 30).unwrap();
        assert_eq!(history.len(), 3, "three failed attempts");

        // Attempt 1's prompt has no counterexamples yet.
        assert!(
            !history[0].editor.stdout.contains("COUNTEREXAMPLE"),
            "attempt 1's prompt precedes every failure"
        );

        // Attempt 2's prompt names attempt 1's counterexample.
        let prompt2 = &history[1].editor.stdout;
        assert!(prompt2.contains("COUNTEREXAMPLE"), "{prompt2}");
        assert!(
            prompt2.contains("failure-1"),
            "attempt 1's failing output: {prompt2}"
        );
        assert!(
            !prompt2.contains("failure-2"),
            "attempt 2 has not run yet: {prompt2}"
        );
        // The structured fields render: goal, revision,
        // check name, level, command, exit status.
        assert!(prompt2.contains("goal: make the check pass"), "{prompt2}");
        assert!(prompt2.contains("check [tests] acceptance"), "{prompt2}");
        assert!(prompt2.contains("command: sh -c"), "{prompt2}");
        assert!(prompt2.contains("exit status: 1"), "{prompt2}");
        let head = {
            let out = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert!(
            prompt2.contains(&format!("attempt revision: {head}")),
            "the revision is the worktree HEAD, recorded not guessed: {prompt2}"
        );

        // Attempt 3's prompt names the counterexamples of
        // ALL previous attempts — the exact behaviour this
        // slice adds. A prompt carrying only the previous
        // attempt's counterexample would name "failure-2"
        // and drop "failure-1".
        let prompt3 = &history[2].editor.stdout;
        assert!(
            prompt3.contains("failure-1") && prompt3.contains("failure-2"),
            "attempt 3's prompt carries every previous counterexample: {prompt3}"
        );
        assert!(
            !prompt3.contains("failure-3"),
            "attempt 3's own counterexample does not exist when its prompt is built: {prompt3}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn editor_prompt_resolves_file_block_through_target_path() {
        // Under opaque renaming the constraint target is a handle that
        // names nothing on disk; the path resolved at task construction
        // restores the FILE block. Without it the block stays honestly
        // absent — no path is invented.
        let dir = std::env::temp_dir().join(format!("edprompt-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.py"), "def helper():\n    return 1\n").unwrap();
        let mut task = prompt_task();
        task.path = dir.clone();
        task.target_path = Some("src/a.py".into());
        let mut constraint = prompt_constraint();
        constraint.target = "Ω-aefacfea9bde".into();
        let prompt = build_editor_prompt(&constraint, &task, 1, None, &[]);
        assert!(prompt.contains("FILE src/a.py"), "{prompt}");
        assert!(prompt.contains("return 1"), "{prompt}");
        let mut bare = prompt_task();
        bare.path = dir.clone();
        let prompt2 = build_editor_prompt(&constraint, &bare, 1, None, &[]);
        assert!(!prompt2.contains("FILE src/a.py"), "{prompt2}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prompt_states_how_many_counterexamples_it_omitted() {
        // A cap is a stated limit, not a silent drop: when
        // the accumulated list is longer than the render
        // cap, the prompt says how many were left out.
        let counterexamples: Vec<Counterexample> =
            (1..=COUNTEREXAMPLE_LIMIT + 4).map(counterexample).collect();
        let prompt = build_editor_prompt(
            &prompt_constraint(),
            &prompt_task(),
            2,
            None,
            &counterexamples,
        );
        // The first COUNTEREXAMPLE_LIMIT are rendered…
        assert!(prompt.contains("check-1"), "{prompt}");
        assert!(
            prompt.contains(&format!("check-{COUNTEREXAMPLE_LIMIT}")),
            "{prompt}"
        );
        // …the rest are not, and the omission is stated.
        assert!(
            !prompt.contains(&format!("check-{}", COUNTEREXAMPLE_LIMIT + 1)),
            "the cap bounds the rendering, not the struct: {prompt}"
        );
        assert!(
            prompt.contains(&format!(
                "4 of {} counterexamples omitted",
                counterexamples.len()
            )),
            "{prompt}"
        );
    }

    #[test]
    fn the_prompt_still_carries_the_previous_patch() {
        // The counterexamples are the evidence; the
        // previous diff is what to revise. Both travel in
        // the prompt.
        let previous = AttemptRecord {
            n: 1,
            editor: bounded_run(),
            patch: "--- a/prev.rs\n+++ b/prev.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
            reset: bounded_run(),
            apply: bounded_run(),
            checks: Vec::new(),
            added_lines: 1,
            removed_lines: 1,
        };
        let prompt = build_editor_prompt(
            &prompt_constraint(),
            &prompt_task(),
            2,
            Some(&previous),
            &[],
        );
        assert!(prompt.contains("The previous diff (attempt 1"), "{prompt}");
        assert!(prompt.contains("+new"), "{prompt}");
        assert!(
            prompt.contains("Revise the diff so every acceptance check passes."),
            "{prompt}"
        );
    }

    #[test]
    fn only_failed_rungs_become_counterexamples() {
        // The ladder stops at the first failing rung, so a
        // failed attempt yields exactly one counterexample;
        // a passing attempt yields none.
        let failed = CheckRun {
            name: "acceptance".into(),
            level: CheckLevel::Types,
            result: RunResult {
                argv: vec!["cargo".into(), "check".into()],
                status: "failed".into(),
                exit_code: Some(101),
                timed_out: false,
                duration_ms: 1,
                stdout: String::new(),
                stderr: "error: expected".into(),
            },
        };
        let passed = CheckRun {
            name: "unit".into(),
            level: CheckLevel::Tests,
            result: bounded_run(),
        };
        let cxs = counterexamples_from(
            "make it honest",
            "abc123",
            &[failed.clone(), passed.clone()],
        );
        assert_eq!(
            cxs.len(),
            1,
            "only the failing rung becomes a counterexample"
        );
        assert_eq!(cxs[0].goal, "make it honest");
        assert_eq!(cxs[0].attempt_revision, "abc123");
        assert_eq!(cxs[0].verification_level, CheckLevel::Types);
        assert_eq!(cxs[0].check_name, "acceptance");
        assert_eq!(
            cxs[0].command,
            vec!["cargo".to_string(), "check".to_string()]
        );
        assert_eq!(cxs[0].exit_status, Some(101));
        assert!(cxs[0].bounded_output.contains("error: expected"));
        assert!(cxs[0].affected_entities.is_empty());
        assert!(cxs[0].violated_constraints.is_empty());
        assert!(cxs[0].evidence_refs.is_empty());

        assert!(
            counterexamples_from("g", "rev", &[passed]).is_empty(),
            "a passing attempt yields none"
        );

        // A timeout is a failure too: it produced no exit
        // status, and that is recorded as none, not guessed.
        let timed_out = CheckRun {
            name: "slow".into(),
            level: CheckLevel::Tests,
            result: RunResult {
                argv: vec!["sleep".into(), "30".into()],
                status: "timeout".into(),
                exit_code: None,
                timed_out: true,
                duration_ms: 1,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        let cxs = counterexamples_from("g", "rev", &[timed_out]);
        assert_eq!(cxs.len(), 1);
        assert_eq!(cxs[0].exit_status, None);
    }

    #[test]
    fn worktree_head_refuses_enclosing_repository_for_nested_directory() {
        let root = std::env::temp_dir().join(format!(
            "physis-task-parent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        git(&[
            "-c",
            "user.name=physis-test",
            "-c",
            "user.email=physis-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "fixture",
        ]);
        let child = root.join("not-a-worktree");
        std::fs::create_dir(&child).unwrap();
        assert_ne!(worktree_head(&root), "unknown");
        assert_eq!(worktree_head(&child), "unknown");
        git(&["worktree", "add", "--quiet", "--detach", "linked", "HEAD"]);
        assert_eq!(worktree_head(&root.join("linked")), worktree_head(&root));
        let mut task = prompt_task();
        task.path = child.clone();
        let mut constraint = prompt_constraint();
        constraint.editor = vec!["touch".into(), "editor-ran".into()];
        let error = editor_loop(&constraint, &task, 1).unwrap_err();
        assert!(error.to_string().contains("not a Git worktree root"));
        assert!(!child.join("editor-ran").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn worktree_head_records_unknown_rather_than_guessing() {
        // UNKNOWN > WRONG: a tree with no git HEAD records
        // `unknown` instead of a revision nobody
        // established — and the solve does not fail.
        let root = std::env::temp_dir().join(format!("physis-p3-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(worktree_head(&root), "unknown");
        let _ = std::fs::remove_dir_all(&root);
    }
}
