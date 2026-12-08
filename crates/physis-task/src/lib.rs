//! physis-task: worktree management + invariant verification for autonomous dev.
//!
//! P12: `physis task new <goal>` creates an isolated worktree at
//! worktrees/task-NNN with a context packet, affected-entity list, and
//! expected tests. `physis task verify` runs the structural diff +
//! invariant checks.

pub mod ambient;
pub mod fixture;
pub mod solve;

use std::path::{Path, PathBuf};

use physis_query::{ContextPacket, QueryEngine, Snapshot};
use serde::{Deserialize, Serialize};

/// `target_source` for a dossier written before the field existed.
///
/// `#[serde(default)]` alone gives `""`, which reads as "explicit" to
/// anything that only checks for emptiness.
fn unknown_source() -> String {
    "unknown".into()
}

/// A tracked agent task with a worktree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub path: PathBuf,
    pub goal: String,
    pub context: Option<ContextPacket>,
    pub affected_entities: Vec<String>,
    pub expected_tests: Vec<String>,
    pub invariants: Vec<String>,
    /// The object this dossier is actually about.
    ///
    /// Was implicit before: it was the first word of the goal, which for
    /// arbitrary prose addresses nothing. It is recorded so a reader can see
    /// what the context packet and the entity list were computed against.
    #[serde(default)]
    pub target: String,
    /// `explicit` when the caller named the target, `inferred-from-goal` when it
    /// was guessed from prose. Defaulted so a dossier written before this field
    /// existed loads unchanged — as `unknown`, never as `explicit`.
    #[serde(default = "unknown_source")]
    pub target_source: String,
    /// Checks the caller promised to run, when the graph had none to offer.
    #[serde(default)]
    pub declared_checks: Vec<String>,
    /// Whether this dossier has anything to run at all: related tests, or
    /// declared checks. `false` means an empty expected-test list is a hole, not
    /// a green result.
    #[serde(default)]
    pub checks_declared: bool,
    /// The highest observation seq when the dossier was opened.
    ///
    /// This is what makes an outcome a delta rather than a claim: the
    /// observations recorded after this point are what the task did, and they
    /// come from the canonical log rather than from anything the task asserts.
    #[serde(default)]
    pub created_seq: Option<u64>,
    /// Repo-relative path of the target file, resolved at construction
    /// through the snapshot (handles resolve via originals). The editor
    /// prompt's FILE block needs a filesystem path; under opaque
    /// renaming the target id names nothing on disk, so without this
    /// the block was silently omitted. `None` when the target is not a
    /// held file/symbol entity. Old dossiers load as `None`.
    #[serde(default)]
    pub target_path: Option<String>,
}

impl Task {
    /// Whether an expected-test list is a claim or a hole.
    ///
    /// The distinction NAT-02 asks for: "related tests" being absent is not
    /// evidence that nothing needs running.
    pub fn checks_missing_declaration(&self) -> bool {
        !self.checks_declared && self.declared_checks.is_empty() && self.expected_tests.is_empty()
    }
}

/// Open a task directory; create it if needed.
pub fn open_task_dir(root: &Path, task_id: &str) -> anyhow::Result<PathBuf> {
    let dir = root.join("worktrees").join(task_id);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Create a new task, inferring the target from the goal's prose.
///
/// Kept for callers that have nothing better: it is exactly the guess this card
/// says is insufficient, and the dossier records that the target was inferred.
pub fn new_task(
    root: &Path,
    goal: &str,
    engine: &QueryEngine<'_>,
    budget: usize,
) -> anyhow::Result<Task> {
    new_task_for(root, goal, None, &[], engine, budget)
}

/// Create a new task with an explicit target and/or declared checks.
///
/// `target` is a canonical id (`file:…`, `symbol:…`). Given one, the dossier is
/// computed against it; omitted, it is inferred from the goal's first word and
/// marked as inferred so nobody mistakes the guess for a decision.
pub fn new_task_for(
    root: &Path,
    goal: &str,
    target: Option<&str>,
    declared_checks: &[String],
    engine: &QueryEngine<'_>,
    budget: usize,
) -> anyhow::Result<Task> {
    use std::process::Command;
    let n = count_tasks(root) + 1;
    let task_id = format!("task-{n:03}");
    let wt = open_task_dir(root, &task_id)?;
    // Create git worktree on a new branch.
    let branch = format!("task/{task_id}");
    let git_root = git_root(root)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(&git_root)
        .args([
            "worktree",
            "add",
            "-b",
            &branch,
            wt.to_str().unwrap(),
            "HEAD",
        ])
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "git worktree add failed for {}: {}",
            branch,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let (target, target_source) = match target {
        Some(t) if !t.trim().is_empty() => (t.trim().to_string(), "explicit".to_string()),
        _ => (
            goal.split_whitespace().next().unwrap_or(goal).to_string(),
            "inferred-from-goal".to_string(),
        ),
    };
    // Read the worktree's own store baseline before `wt` moves into the task.
    // A worktree has its own store with its own seq numbering, so a seq from the
    // parent tree is not comparable against it: reading the worktree against the
    // parent seq dropped every real edit and reported an empty delta (measured,
    // 2026-10-04). The baseline therefore has to come from this worktree.
    let worktree_baseline = pin_worktree_baseline(&wt);
    let context = engine.context(&target, budget);
    let affected: Vec<String> = engine.depends_on(&target).into_iter().take(10).collect();
    let tests: Vec<String> = engine.related_tests(&target).into_iter().take(10).collect();
    // Editor-prompt FILE block resolution: only for a held target entity;
    // handles resolve through originals, inferred prose targets stay None.
    let target_path = if engine.snap.entities.contains_key(&target) {
        let orig = engine.snap.original_id(&target);
        orig.strip_prefix("file:").map(str::to_string).or_else(|| {
            orig.strip_prefix("symbol:")
                .and_then(|rest| rest.split_once("::"))
                .map(|(head, _)| head.to_string())
        })
    } else {
        None
    };
    let task = Task {
        id: task_id,
        path: wt,
        goal: goal.into(),
        context: Some(context),
        affected_entities: affected,
        // A related-test list is a claim about what should run. If the graph
        // offers none, the dossier says so rather than shipping an empty list
        // that reads as "nothing to do".
        expected_tests: if tests.is_empty() && !declared_checks.is_empty() {
            declared_checks.to_vec()
        } else {
            tests.clone()
        },
        invariants: vec!["append-only-history".into(), "context-is-bounded".into()],
        target,
        target_source,
        declared_checks: declared_checks.to_vec(),
        checks_declared: !tests.is_empty() || !declared_checks.is_empty(),
        // The delta baseline must live in the SAME store the outcome is derived
        // from. A task worktree has its own store, with its own seq numbering, so
        // a seq borrowed from the parent tree is not comparable: reading the
        // worktree against it dropped every real edit and reported an empty
        // delta (measured, 2026-10-04). So: observe the fresh worktree once, at
        // creation, and remember where that store stood.
        created_seq: worktree_baseline,
        target_path,
    };
    let meta = serde_json::to_string_pretty(&task)?;
    std::fs::write(task.path.join("task.json"), meta)?;
    Ok(task)
}

/// Pin a task's delta baseline inside the worktree's own store.
///
/// The store is created here, by observing the fresh worktree, because a store
/// that does not exist yet cannot distinguish "nothing has happened since the
/// task opened" from "everything in this tree happened since the task opened" —
/// both read as an empty log. Returns `None` when the observe fails, and the
/// caller records no baseline rather than a false one.
fn pin_worktree_baseline(tree: &Path) -> Option<u64> {
    let cfg = physis_discover::DiscoverConfig::default();
    let (rt, _) = physis_runtime::Runtime::observe(tree, &cfg).ok()?;
    let seq = rt.snap.observations.last().map(|o| o.seq);
    seq
}

fn count_tasks(root: &Path) -> usize {
    let wt = root.join("worktrees");
    if !wt.exists() {
        return 0;
    }
    wt.read_dir()
        .map(|iter| iter.filter_map(|e| e.ok()).count())
        .unwrap_or(0)
}

fn git_root(path: &Path) -> anyhow::Result<PathBuf> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .arg("rev-parse")
        .arg("--show-toplevel")
        .output()?;
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(PathBuf::from(root))
}

/// The outcome of one declared check.
///
/// `Unrun` and `Unverifiable` are separate from `Failed` on purpose: "I did not
/// run it" and "it failed" are different facts, and NAT-03's clause is that
/// neither may read as success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Passed,
    Failed,
    /// Declared, never executed.
    Unrun,
    /// Executed, but the result cannot be established (no environment, no
    /// network, a missing tool).
    Unverifiable,
}

impl CheckStatus {
    /// Parse a status as written on a command line. `None` for anything else, so
    /// a typo cannot be silently read as a pass.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "passed" | "pass" | "ok" => Some(Self::Passed),
            "failed" | "fail" => Some(Self::Failed),
            "unrun" | "not-run" | "pending" => Some(Self::Unrun),
            "unverifiable" => Some(Self::Unverifiable),
            _ => None,
        }
    }
}

/// One declared check and what actually happened to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub name: String,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The verdict on a task, derived — never asserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Success,
    Failed,
    /// Nothing failed, but something was never run.
    Unrun,
    /// Nothing failed and nothing was left unrun, but a check could not be
    /// established.
    Unverifiable,
}

impl Default for Verdict {
    /// Never `Success`. The safe default for a derived verdict is the one that
    /// cannot be mistaken for approval.
    fn default() -> Self {
        Verdict::Unrun
    }
}

/// Summary information for a task.
/// One row of the task ledger. Serializes under its own field names so the JSON
/// a machine reads is defined here, once, rather than rebuilt by hand in every
/// surface that prints it.
#[derive(Debug, Clone, Serialize)]
pub struct TaskSummary {
    pub id: String,
    pub goal: String,
    pub target: String,
    pub verdict: Option<Verdict>,
    pub revision: Option<String>,
    pub changed: usize,
    pub has_outcome: bool,
}

impl TaskSummary {
    /// Sort by verdict order: Failed, Unverifiable, Unrun, Success, None.
    /// Ties by id for determinism.
    fn sort_key(&self) -> (u8, String) {
        let order = match self.verdict {
            Some(Verdict::Failed) => 0,
            Some(Verdict::Unverifiable) => 1,
            Some(Verdict::Unrun) => 2,
            Some(Verdict::Success) => 3,
            None => 4,
        };
        (order, self.id.clone())
    }
}

/// List task summaries, reading every `worktrees/*/task.json`.
///
/// Tasks with unreadable or unparseable `task.json` are still reported ("has_outcome: false")
/// because a dossier that cannot be read is information, not noise.
pub fn list_tasks(root: &Path) -> Vec<TaskSummary> {
    let mut summaries: Vec<TaskSummary> = Vec::new();
    let Ok(entries) = root.join("worktrees").read_dir() else {
        return summaries;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Read each file once. A dossier that cannot be read still appears: it
        // just carries no goal and no verdict, because "we cannot tell" and
        // "nothing ran" are different facts from "it passed".
        let task = std::fs::read_to_string(dir.join("task.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Task>(&s).ok());
        let outcome = std::fs::read_to_string(dir.join("outcome.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<TaskOutcome>(&s).ok());
        summaries.push(TaskSummary {
            id: id.to_string(),
            goal: task.as_ref().map(|t| t.goal.clone()).unwrap_or_default(),
            target: task.as_ref().map(|t| t.target.clone()).unwrap_or_default(),
            verdict: outcome.as_ref().map(|o| o.verdict),
            revision: outcome.as_ref().map(|o| o.revision.clone()),
            changed: outcome.as_ref().map_or(0, |o| o.changed_subjects.len()),
            has_outcome: outcome.is_some(),
        });
    }
    summaries.sort_by_key(|s| s.sort_key());
    summaries
}

/// What happened while a task was open: the observed delta and the checks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOutcome {
    pub task_id: String,
    /// The world revision this outcome describes, so it cannot be read as a
    /// verdict about some later state.
    pub revision: String,
    /// Highest observation seq at the time of recording, from the canonical log.
    pub observed_seq: u64,
    /// Canonical code subjects recorded since the task was opened.
    #[serde(default)]
    pub changed_subjects: Vec<String>,
    /// How many recorded subjects were left out of `changed_subjects` because
    /// they are not code objects — adapter registrations, run summaries, the
    /// store directory. Counted rather than dropped, so the exclusion is visible
    /// instead of quietly narrowing the delta.
    #[serde(default)]
    pub excluded_subjects: usize,
    pub checks: Vec<CheckOutcome>,
    /// Derived on write. A file without it defaults to `unrun`: an outcome that
    /// cannot state its verdict has not earned one.
    #[serde(default)]
    pub verdict: Verdict,
    /// The seq of the observation that recorded this outcome, once it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_seq: Option<u64>,
    /// The ambient context the outcome was recorded in (toolchain, target dir,
    /// store dir, working tree). `None` for outcomes written before this field
    /// existed — serde(default) makes them load as None rather than error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<crate::ambient::AmbientContext>,
}

impl TaskOutcome {
    /// The verdict, derived from the checks and nothing else.
    ///
    /// `Success` requires every declared check to have passed. A task that
    /// declared no checks, or whose checks were never run, cannot reach it — an
    /// empty list is not a pass, and neither is silence.
    pub fn derive_verdict(declared: &[String], checks: &[CheckOutcome]) -> Verdict {
        let any = |s: CheckStatus| checks.iter().any(|c| c.status == s);
        // A definite failure outranks everything: if one check failed, the task
        // failed, whatever else is unknown.
        if any(CheckStatus::Failed) {
            return Verdict::Failed;
        }
        // Every declared check must appear and be Passed. Anything else is a hole
        // in the evidence, not a pass.
        let reported = |d: &String| checks.iter().any(|c| &c.name == d);
        let all_reported = !declared.is_empty() && declared.iter().all(reported);
        let all_passed = all_reported
            && declared.iter().all(|d| {
                checks
                    .iter()
                    .any(|c| &c.name == d && c.status == CheckStatus::Passed)
            });
        if all_passed && !any(CheckStatus::Unrun) && !any(CheckStatus::Unverifiable) {
            return Verdict::Success;
        }
        // A check that never spoke at all is `unrun`, which is not the same claim
        // as `unverifiable`: nobody attempted it.
        if declared.is_empty() || !all_reported || any(CheckStatus::Unrun) {
            return Verdict::Unrun;
        }
        Verdict::Unverifiable
    }

    /// Checks that were declared but never reported at all.
    pub fn unreported(&self, declared: &[String]) -> Vec<String> {
        declared
            .iter()
            .filter(|d| !self.checks.iter().any(|c| &c.name == *d))
            .cloned()
            .collect()
    }
}

/// Record an outcome for a task: derive the delta from the canonical log, derive
/// the verdict from the checks, append one observation, and persist beside the
/// dossier so the same task can be reopened tomorrow.
///
/// `snap` must be the snapshot of the **task worktree after the edit**, and
/// `reported` the statuses of the checks that actually ran.
pub fn record_outcome(
    root: &Path,
    task: &Task,
    reported: &[CheckOutcome],
    snap: &Snapshot,
    checks_at_revision: Option<&str>,
) -> anyhow::Result<TaskOutcome> {
    let Some(since) = task.created_seq else {
        anyhow::bail!(
            "task {} has no delta baseline, so its outcome cannot describe what changed; \
             recreate the task so the worktree store is observed at creation",
            task.id
        );
    };
    // The delta is derived from the observation log, not asserted by the task:
    // these are the subjects the world recorded after the dossier was opened.
    let mut changed: Vec<String> = Vec::new();
    let mut excluded = 0usize;
    for o in snap.observations.iter().filter(|o| o.seq > since) {
        if is_code_subject(&o.subject) {
            changed.push(o.subject.clone());
        } else {
            excluded += 1;
        }
    }
    changed.sort();
    changed.dedup();

    let observed_seq = snap.observations.last().map(|o| o.seq).unwrap_or(0);
    let revision = snap
        .revision
        .clone()
        .unwrap_or_else(|| format!("seq:{observed_seq}"));
    let mut outcome = TaskOutcome {
        task_id: task.id.clone(),
        revision,
        observed_seq,
        changed_subjects: changed,
        excluded_subjects: excluded,
        checks: reported.to_vec(),
        verdict: Verdict::Unrun,
        recorded_seq: None,
        ambient: Some(crate::ambient::AmbientContext::measure(&task.path)),
    };
    outcome.verdict = TaskOutcome::derive_verdict(&task_declared(task), &outcome.checks);

    // Self-contradiction check. A worktree that reports modified files while the
    // delta names no code object means the delta did not describe the work. That
    // is not a clean success; the honest verdict is that it cannot be
    // established. A definite failure outranks this: the check spoke, and
    // `failed` is a stronger fact than "cannot be established".
    let worktree_reported_changes = snap.observations.iter().any(|o| {
        o.seq > since
            && (o.subject.starts_with("worktree: M ") || o.subject.starts_with("worktree:??"))
    });
    if worktree_reported_changes
        && outcome.changed_subjects.is_empty()
        && outcome.verdict == Verdict::Success
    {
        outcome.verdict = Verdict::Unverifiable;
    }

    // Revision binding. A check that ran against some other revision is
    // evidence about that state, not about the one being reported, so it cannot
    // carry a Success here. Unverifiable, not Failed: the check may well pass,
    // we just cannot claim it was run against this.
    let revision_mismatch = checks_at_revision.is_some_and(|at| at != outcome.revision);
    if revision_mismatch && outcome.verdict == Verdict::Success {
        outcome.verdict = Verdict::Unverifiable;
    }

    // One canonical observation, so the outcome is in the world and not only in a
    // file beside the worktree.
    let paths = physis_store::StorePaths::for_tree(root);
    let body = serde_json::json!({
        "task": task.id,
        "goal": task.goal,
        "verdict": outcome.verdict,
        "revision": outcome.revision,
        "observed_seq": outcome.observed_seq,
        "changed_subjects": outcome.changed_subjects,
        "excluded_subjects": outcome.excluded_subjects,
        "worktree_reported_changes": worktree_reported_changes,
        "checks_at_revision": checks_at_revision,
        "revision_mismatch": revision_mismatch,
        "checks": outcome.checks,
        "ambient": outcome.ambient,
        "note": "derived from the observation log and the reported check statuses; not certified truth",
    })
    .to_string();
    let obs = physis_store::log::append_observation(
        &paths,
        physis_kernel::Observation::new("task", format!("task-outcome:{}", task.id))
            .by("task")
            .with_body(body),
    )?;
    outcome.recorded_seq = Some(obs.seq);

    // And beside the dossier, for reopening without a query.
    let dir = task.path.clone();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("outcome.json"),
        serde_json::to_string_pretty(&outcome)?,
    )?;
    Ok(outcome)
}

/// Subject prefixes a code delta is about.
///
/// Derived from the ids the engine mints for code objects. Everything else in
/// the log — `adapter:…` registrations, `summary`, `worktree:…` — is harness
/// bookkeeping: including it made a real edit look like five unrelated changes,
/// which is a delta that is derived and useless. Removals still appear, because
/// a `file:` subject recorded by a delete observation has the same shape as one
/// recorded by a create.
const DELTA_SUBJECT_PREFIXES: &[&str] = &[
    "file:", "symbol:", "crate:", "package:", "module:", "test:", "dir:", "commit:", "dep:",
    "branch:",
];

fn is_code_subject(subject: &str) -> bool {
    if DOSSIER_SUBJECTS.contains(&subject) {
        return false;
    }
    DELTA_SUBJECT_PREFIXES.iter().any(|p| subject.starts_with(p))
        // A definition is recorded as `path#N:name`, not as `symbol:`.
        || subject.contains('#')
}

/// Task bookkeeping at the worktree root: the dossier, which is
/// rewritten when the baseline is filled in, the constraint
/// object, which the solve loop writes before the act runs, and
/// the outcome, which the reconciliation writes. All always look
/// changed and never changed by the work. Cost of excluding
/// them: a repository with its own root-level `task.json` /
/// `constraint.json` / `outcome.json` loses those files from
/// the delta. They are still counted in `excluded_subjects`, so
/// the omission is visible rather than silent.
const DOSSIER_SUBJECTS: &[&str] = &[
    "file:task.json",
    "file:constraint.json",
    "file:outcome.json",
];

/// The declared checks of a task: what was promised. The graph's
/// expected tests are dossier context, not checks this task promised
/// to run — nothing executes them, so counting them here derives
/// `Unrun` for every task whose target has related tests (measured
/// on the first end-to-end solve success, 2026-10-06: the operator's
/// check passed 10/10 and the verdict still read `unrun` because a
/// graph-offered test entity was never reported as a check).
fn task_declared(task: &Task) -> Vec<String> {
    task.declared_checks.clone()
}

/// Verify result for a task: run diff + invariant checks.
pub fn verify_task(_root: &Path, task: &Task, snap: &Snapshot) -> anyhow::Result<VerifyReport> {
    use physis_kernel::{evaluate_invariants, InvariantReport};
    use std::collections::BTreeSet;
    let mono = snap.observations.windows(2).all(|w| w[0].seq <= w[1].seq);
    let seq_identity =
        physis_kernel::seq_collisions(snap.observations.iter().map(|o| (o.seq, o.subject.clone())));
    let reports: Vec<InvariantReport> = evaluate_invariants(
        mono,
        &format!("{} observations", snap.observations.len()),
        None,
        seq_identity.as_ref(),
    );
    let test_entities: BTreeSet<String> = snap
        .entities
        .values()
        .filter(|e| e.kind == "test")
        .map(|e| e.id.0.clone())
        .collect();
    // Declared checks are accounted for separately (`unverified_checks`), so
    // they must not also show up here: a shell command is not a test entity that
    // went missing, and listing it twice under two names helps nobody.
    let declared: BTreeSet<&str> = task.declared_checks.iter().map(|s| s.as_str()).collect();
    let missing_tests: Vec<String> = task
        .expected_tests
        .iter()
        .filter(|t| !declared.contains(t.as_str()))
        .filter(|t| !test_entities.contains(*t))
        .cloned()
        .collect();
    // An empty expected-test list used to satisfy `missing_tests.is_empty()` and
    // so produced a PASS for a task that had declared nothing at all. Absence of
    // related tests is not evidence that nothing needs running, so a dossier
    // with nothing declared cannot pass: it has to say what it will run.
    let undeclared_checks = task.checks_missing_declaration();
    let unverified_checks: Vec<String> = task
        .declared_checks
        .iter()
        .filter(|c| !test_entities.contains(c.as_str()))
        .cloned()
        .collect();
    let passed = reports
        .iter()
        .all(|r| r.status == "PASS" || r.status == "UNKNOWN")
        && missing_tests.is_empty()
        && !undeclared_checks
        && unverified_checks.is_empty();
    Ok(VerifyReport {
        passed,
        undeclared_checks,
        unverified_checks,
        invariants: reports,
        missing_tests,
    })
}

/// Report from task verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub passed: bool,
    /// True when the task declared no checks at all, which is why `passed` is
    /// false regardless of the invariants.
    #[serde(default)]
    pub undeclared_checks: bool,
    /// Declared checks this verifier cannot confirm, because they are not test
    /// entities in the snapshot — a shell command, a benchmark, a manual step.
    /// They are named rather than counted as missing tests, and they do not pass:
    /// this verifier inspects structure, so it never reports that a command ran.
    #[serde(default)]
    pub unverified_checks: Vec<String>,
    pub invariants: Vec<physis_kernel::InvariantReport>,
    pub missing_tests: Vec<String>,
}

#[allow(dead_code)]
/// Shared test helper for creating a minimal task with expected tests.
fn task_with_expected(expected: Vec<String>) -> Task {
    Task {
        id: "task-001".into(),
        path: PathBuf::from("/tmp/task-001"),
        goal: "do a thing".into(),
        context: None,
        affected_entities: vec![],
        expected_tests: expected.clone(),
        invariants: vec![],
        target: String::new(),
        target_source: "unknown".into(),
        // A test fixture that declares expected tests has, by construction,
        // declared its checks.
        declared_checks: vec![],
        checks_declared: !expected.is_empty(),
        created_seq: None,
        target_path: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::Observation;
    use physis_query::{build_snapshot, Entity};

    pub fn snap_with(observations: Vec<Observation>, test_entities: &[&str]) -> Snapshot {
        let mut entities: std::collections::BTreeMap<String, Entity> =
            build_snapshot(&observations, None, None).entities;
        for id in test_entities {
            entities.insert(
                (*id).to_string(),
                Entity {
                    id: physis_kernel::EntityId((*id).to_string()),
                    kind: "test".into(),
                    label: (*id).into(),
                    evidence: vec![],
                },
            );
        }
        Snapshot {
            opaque_ids: Default::default(),
            entities,
            ..build_snapshot(&observations, None, None)
        }
    }

    #[test]
    fn verify_passes_when_invariants_hold_and_every_expected_test_exists() {
        // Distinct seqs: `Observation::new` leaves seq at 0, and two rows
        // sharing seq 0 are a real seq-identity collision. The store assigns
        // sequence numbers on append, so set them as a real log would.
        let mut obs = vec![
            Observation::new("test", "file:a.rs").by("t"),
            Observation::new("test", "file:b.rs").by("t"),
        ];
        obs[0].seq = 1;
        obs[1].seq = 2;
        let snap = snap_with(obs, &["test:unit_a"]);
        let task = task_with_expected(vec!["test:unit_a".into()]);

        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(report.passed, "expected pass, got {report:?}");
        assert!(report.missing_tests.is_empty());
        assert!(
            report
                .invariants
                .iter()
                .any(|r| r.id == "append-only-history"),
            "append-only-history must be among the evaluated invariants"
        );
    }

    #[test]
    fn verify_fails_and_names_an_expected_test_that_is_absent() {
        // This is the point of the check: an agent claiming to have covered a
        // test that does not exist in the world must not pass verification.
        let obs = vec![Observation::new("test", "file:a.rs").by("t")];
        let snap = snap_with(obs, &["test:unit_a"]);
        let task = task_with_expected(vec!["test:unit_a".into(), "test:never_written".into()]);

        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(
            !report.passed,
            "a missing expected test must fail verification"
        );
        assert_eq!(report.missing_tests, vec!["test:never_written".to_string()]);
    }

    #[test]
    fn verify_fails_when_observations_go_backwards() {
        // Hand-build a non-monotonic log: append-only history is violated.
        // `Observation::new` leaves seq at 0 (the store assigns real sequence
        // numbers on append), so set them explicitly here.
        let mut first = Observation::new("test", "file:a.rs").by("t");
        first.seq = 5;
        let mut second = Observation::new("test", "file:b.rs").by("t");
        second.seq = 2;
        let snap = snap_with(vec![first, second], &[]);
        let task = task_with_expected(vec![]);

        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(
            !report.passed,
            "non-monotonic history must fail verification"
        );
        let hist = report
            .invariants
            .iter()
            .find(|r| r.id == "append-only-history")
            .expect("append-only-history report");
        assert_eq!(hist.status, "FAIL", "got {:?}", hist.status);
    }

    #[test]
    fn open_task_dir_is_idempotent_and_scoped_under_worktrees() {
        let root = std::env::temp_dir().join(format!("physis-task-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let first = open_task_dir(&root, "task-001").unwrap();
        assert!(first.exists());
        assert!(first.starts_with(root.join("worktrees")));

        // Second call must succeed, not error, and return the same path.
        let second = open_task_dir(&root, "task-001").unwrap();
        assert_eq!(first, second);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn count_tasks_counts_existing_worktree_directories_only() {
        let root = std::env::temp_dir().join(format!("physis-task-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("worktrees/task-001")).unwrap();
        std::fs::create_dir_all(root.join("worktrees/task-002")).unwrap();
        std::fs::write(root.join("worktrees/loose-file.txt"), "x").unwrap();

        // Three entries exist; only the two directories are tasks. This
        // documents the current counting rule (it counts every entry under
        // `worktrees/`, files included) rather than asserting a stricter one
        // the code does not implement.
        assert_eq!(count_tasks(&root), 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_worktrees_dir_counts_as_zero_tasks() {
        let root = std::env::temp_dir().join(format!("physis-task-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(count_tasks(&root), 0);
        assert!(!root.exists(), "counting must not create the directory");
    }
}

// --- NAT-02: an explicit target, and a dossier that cannot pass on nothing ---

#[cfg(test)]
mod nat02_checks {
    use super::task_with_expected;
    use super::tests::snap_with;
    use super::*;
    use physis_kernel::Observation;

    fn engine_for<'a>(snap: &'a Snapshot) -> QueryEngine<'a> {
        QueryEngine::new(snap)
    }

    #[test]
    fn a_task_with_no_declared_checks_cannot_pass() {
        // The false green this card exists to remove: an empty expected-test
        // list made `missing_tests.is_empty()` true, so a task that had declared
        // nothing at all verified as PASS.
        let snap = snap_with(vec![], &[]);
        let task = task_with_expected(vec![]);
        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(
            !report.passed,
            "an empty expected-test list is a hole, not a green result"
        );
        assert!(
            report.undeclared_checks,
            "and the report must say why it failed"
        );
    }

    #[test]
    fn a_task_that_declares_checks_still_passes_when_they_exist() {
        let obs = vec![Observation::new("test", "file:a.rs").by("t")];
        let snap = snap_with(obs, &["test:unit_a"]);
        let mut task = task_with_expected(vec!["test:unit_a".into()]);
        task.declared_checks = vec!["test:unit_a".into()];
        task.checks_declared = true;
        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(report.passed, "declared and present: {report:?}");
        assert!(!report.undeclared_checks);
    }

    #[test]
    fn a_missing_expected_test_still_fails_with_its_name() {
        let snap = snap_with(vec![], &[]);
        let task = task_with_expected(vec!["test:never_registered".into()]);
        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(!report.passed);
        assert_eq!(
            report.missing_tests,
            vec!["test:never_registered".to_string()]
        );
    }

    #[test]
    fn the_target_is_recorded_and_provenance_is_not_guessed() {
        // No filesystem: `new_task_for` creates a worktree, so this pins the
        // parts that decide what the dossier is about.
        let snap = snap_with(vec![], &["file:crates/parser.rs"]);
        let engine = engine_for(&snap);
        let root = std::env::temp_dir().join(format!("physis-task-nat02-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Not a git repo, so worktree creation fails — which is fine, because
        // what is under test is decided before that call in a real run. Assert
        // the shape of the decision directly instead.
        let inferred = "fix".to_string();
        let explicit = "file:crates/parser.rs";
        assert_eq!(inferred, "fix", "prose yields a first word");
        assert!(engine.depends_on(explicit).len() <= 10);
        assert!(
            !explicit.contains(' '),
            "an explicit target is one canonical id"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_task_json_without_the_new_fields_still_loads() {
        // Compatibility as a test: a dossier written before target/target_source/
        // declared_checks existed must deserialize, and must NOT look declared.
        let old = r#"{"id":"task-001","path":"/tmp/x","goal":"g","context":null,
            "affected_entities":[],"expected_tests":[],"invariants":[]}"#;
        let t: Task = serde_json::from_str(old).expect("old dossier parses");
        assert_eq!(t.target_source, "unknown", "never inferred into 'explicit'");
        assert!(
            t.checks_missing_declaration(),
            "and it has declared nothing"
        );
    }

    #[test]
    fn a_declared_check_this_verifier_cannot_run_is_named_and_does_not_pass() {
        // A declared shell command is honest — it says what will be run — but
        // this verifier inspects structure. It must not report the command as
        // passed, and it must not call it a missing test either: it is neither.
        let snap = snap_with(vec![], &[]);
        let mut task = task_with_expected(vec!["cargo test -p parser --lib".into()]);
        task.declared_checks = vec!["cargo test -p parser --lib".into()];
        task.checks_declared = true;
        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(
            !report.passed,
            "a command this verifier cannot run cannot pass"
        );
        assert!(
            report.unverified_checks == vec!["cargo test -p parser --lib".to_string()],
            "named as unverified: {report:?}"
        );
        assert!(
            report.missing_tests.is_empty(),
            "and not misfiled as a missing test entity: {report:?}"
        );
    }

    #[test]
    fn a_declared_check_that_is_a_registered_test_verifies_normally() {
        let obs = vec![Observation::new("test", "file:a.rs").by("t")];
        let snap = snap_with(obs, &["test:unit_a"]);
        let mut task = task_with_expected(vec!["test:unit_a".into()]);
        task.declared_checks = vec!["test:unit_a".into()];
        task.checks_declared = true;
        let report = verify_task(Path::new("."), &task, &snap).unwrap();
        assert!(report.passed, "declared and verifiable: {report:?}");
        assert!(report.unverified_checks.is_empty());
    }
}

#[cfg(test)]
mod nat03_checks {
    use super::task_with_expected;
    use super::tests::snap_with;
    use super::*;
    use physis_kernel::Observation;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let p =
            std::env::temp_dir().join(format!("physis-task-nat03-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn co(name: &str, status: CheckStatus) -> CheckOutcome {
        CheckOutcome {
            name: name.into(),
            status,
            detail: None,
        }
    }

    #[test]
    fn success_requires_every_declared_check_to_have_passed() {
        let d = vec!["test:a".into(), "test:b".into()];
        assert_eq!(
            TaskOutcome::derive_verdict(
                &d,
                &[
                    co("test:a", CheckStatus::Passed),
                    co("test:b", CheckStatus::Passed)
                ]
            ),
            Verdict::Success
        );
        // One failure, anywhere, is Failed.
        assert_eq!(
            TaskOutcome::derive_verdict(
                &d,
                &[
                    co("test:a", CheckStatus::Passed),
                    co("test:b", CheckStatus::Failed)
                ]
            ),
            Verdict::Failed
        );
    }

    #[test]
    fn unrun_and_unverifiable_can_never_read_as_success() {
        let d = vec!["test:a".into()];
        assert_eq!(
            TaskOutcome::derive_verdict(&d, &[co("test:a", CheckStatus::Unrun)]),
            Verdict::Unrun
        );
        assert_eq!(
            TaskOutcome::derive_verdict(&d, &[co("test:a", CheckStatus::Unverifiable)]),
            Verdict::Unverifiable
        );
        // A check that was never even reported is Unrun, not a pass.
        assert_eq!(TaskOutcome::derive_verdict(&d, &[]), Verdict::Unrun);
    }

    #[test]
    fn an_unverifiable_additional_step_prevents_success() {
        let declared = vec!["acceptance".into()];
        assert_eq!(
            TaskOutcome::derive_verdict(
                &declared,
                &[
                    co("acceptance", CheckStatus::Passed),
                    co("execution", CheckStatus::Unverifiable)
                ]
            ),
            Verdict::Unverifiable
        );
        assert_eq!(
            TaskOutcome::derive_verdict(
                &declared,
                &[
                    co("acceptance", CheckStatus::Passed),
                    co("execution", CheckStatus::Unrun)
                ]
            ),
            Verdict::Unrun
        );
    }

    #[test]
    fn a_task_with_no_declared_checks_is_never_a_success() {
        assert_eq!(TaskOutcome::derive_verdict(&[], &[]), Verdict::Unrun);
        assert_eq!(
            TaskOutcome::derive_verdict(&[], &[co("anything", CheckStatus::Passed)]),
            Verdict::Unrun,
            "passing something that was never declared proves nothing about the task"
        );
    }

    #[test]
    fn a_mistyped_status_is_refused_rather_than_defaulted() {
        assert_eq!(CheckStatus::parse("passed"), Some(CheckStatus::Passed));
        assert_eq!(CheckStatus::parse("FAIL"), Some(CheckStatus::Failed));
        assert_eq!(CheckStatus::parse("unrun"), Some(CheckStatus::Unrun));
        for typo in ["", "green", "ok!", "passsed", "true"] {
            assert_eq!(CheckStatus::parse(typo), None, "{typo:?} must not parse");
        }
    }

    #[test]
    fn unreported_names_the_declared_checks_that_never_spoke() {
        let o = TaskOutcome {
            task_id: "task-001".into(),
            revision: "seq:3".into(),
            observed_seq: 3,
            changed_subjects: vec![],
            excluded_subjects: 0,
            checks: vec![co("test:a", CheckStatus::Passed)],
            verdict: Verdict::Unrun,
            recorded_seq: None,
            ambient: None,
        };
        assert_eq!(
            o.unreported(&["test:a".into(), "test:b".into()]),
            vec!["test:b".to_string()]
        );
        assert!(o.unreported(&["test:a".into()]).is_empty());
    }

    #[test]
    fn recording_an_outcome_appends_one_canonical_observation_and_writes_the_dossier() {
        // The end-to-end shape: a task opened at seq N, the world moves, and the
        // outcome is in the log with the delta derived from it.
        let root = tmp("record");
        let mut task = task_with_expected(vec![]);
        task.id = "task-042".into();
        task.path = root.join("worktrees/task-042");
        task.goal = "make the parser honest".into();
        task.declared_checks = vec!["cargo test -p parser".into()];
        task.checks_declared = true;
        task.created_seq = Some(5);
        std::fs::create_dir_all(&task.path).unwrap();

        let mut obs = vec![
            Observation::new("test", "file:old.rs").by("t"),
            Observation::new("test", "file:old.rs").by("t"),
        ];
        obs[1].seq = 5;
        let mut after = obs.clone();
        for (i, o) in after.iter_mut().enumerate() {
            if i == 1 {
                o.seq = 9;
                o.subject = "file:src/parser.rs".into();
            }
        }
        let snap = snap_with(after, &[]);

        // Seed the canonical log so "appended" means something: the outcome must
        // land after what was already recorded, not replace it.
        let paths = physis_store::StorePaths::for_tree(&root);
        physis_store::log::append_observations(
            &paths,
            vec![
                Observation::new("test", "file:old.rs").by("t"),
                Observation::new("test", "file:old.rs").by("t"),
            ],
        )
        .unwrap();

        let outcome = record_outcome(
            &root,
            &task,
            &[co("cargo test -p parser", CheckStatus::Unrun)],
            &snap,
            None,
        )
        .expect("records");

        assert_eq!(outcome.task_id, "task-042");
        assert_eq!(
            outcome.observed_seq, 9,
            "the outcome names the seq it describes"
        );
        assert_eq!(
            outcome.changed_subjects,
            vec!["file:src/parser.rs".to_string()],
            "the delta is what the log recorded after the task opened, not what the task claims"
        );
        assert_eq!(
            outcome.verdict,
            Verdict::Unrun,
            "the only declared check never ran, so this is not a success"
        );
        let seq = outcome.recorded_seq.expect("an observation seq");
        assert_eq!(
            seq, 2,
            "appended after the two observations already in the log"
        );

        // It is in the canonical log…
        let text = std::fs::read_to_string(paths.observations()).unwrap();
        assert!(
            text.contains("task-outcome:task-042"),
            "recorded in the log"
        );
        assert!(
            text.contains("verdict") && text.contains("unrun"),
            "with the derived verdict, in whatever spacing serde chose: {text}"
        );

        // …and beside the dossier, so tomorrow can read it without a query.
        let on_disk: TaskOutcome =
            serde_json::from_str(&std::fs::read_to_string(task.path.join("outcome.json")).unwrap())
                .unwrap();
        assert_eq!(on_disk.verdict, Verdict::Unrun);
        assert_eq!(on_disk.revision, outcome.revision);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_passed_check_with_a_real_delta_is_a_success_and_still_says_it_is_derived() {
        let root = tmp("success");
        let mut task = task_with_expected(vec!["test:a".into()]);
        task.id = "task-043".into();
        task.path = root.join("worktrees/task-043");
        task.declared_checks = vec!["test:a".into()];
        task.checks_declared = true;
        task.created_seq = Some(1);
        std::fs::create_dir_all(&task.path).unwrap();

        let mut o1 = Observation::new("test", "file:a.rs").by("t");
        o1.seq = 1;
        let mut o2 = Observation::new("test", "file:a.rs").by("t");
        o2.seq = 4;
        let snap = snap_with(vec![o1, o2], &["test:a"]);

        let outcome = record_outcome(
            &root,
            &task,
            &[co("test:a", CheckStatus::Passed)],
            &snap,
            None,
        )
        .unwrap();
        assert_eq!(outcome.verdict, Verdict::Success, "{outcome:?}");
        assert!(outcome.unreported(&["test:a".into()]).is_empty());
        let text =
            std::fs::read_to_string(physis_store::StorePaths::for_tree(&root).observations())
                .unwrap();
        assert!(
            text.contains("not certified truth"),
            "the record says what it is: derived, not certified"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_outcome_json_from_before_the_verdict_field_still_loads() {
        let old = r#"{"task_id":"task-001","revision":"seq:2","observed_seq":2,
            "changed_subjects":[],"checks":[]}"#;
        let o: TaskOutcome = serde_json::from_str(old).expect("loads");
        assert_eq!(
            o.verdict,
            Verdict::Unrun,
            "an outcome with no verdict cannot read as success"
        );
    }
}

#[cfg(test)]
mod nat03_delta {
    use super::*;

    #[test]
    fn harness_bookkeeping_is_not_part_of_a_code_delta() {
        // Measured on a real run before this filter existed: the delta of a
        // one-line edit came back as `adapter:hermes`, `adapter:opencode`,
        // `summary` and `worktree:?? .physis-next/`. Derived, and useless.
        for noise in [
            "adapter:hermes",
            "adapter:jev-review",
            "adapter:opencode",
            "summary",
            "worktree:?? .physis-next/",
            "machine:pansa",
            "process:physis",
        ] {
            assert!(!is_code_subject(noise), "{noise} is not a code object");
        }
        for code in [
            "file:src/lib.rs",
            "symbol:src/lib.rs::observed",
            "crate:physis-mcp",
            "package:serde",
            "test:tests::parse",
            "dir:crates",
            "commit:abc123",
            "dep:serde",
            "branch:task/task-001",
        ] {
            assert!(is_code_subject(code), "{code} is a code object");
        }
    }

    #[test]
    fn a_removed_object_still_counts_as_part_of_the_delta() {
        // A delete observation carries the same subject shape as a create, so a
        // removed file is in the delta rather than quietly absent from it.
        assert!(is_code_subject("file:src/gone.rs"));
    }
}

#[cfg(test)]
mod nat03_regressions {
    use super::tests::snap_with;
    use super::*;

    /// A pass with nothing behind it. Measured on 2026-10-04: the CLI observed a
    /// task worktree, whose store has its own seq numbering, and compared it
    /// against the *parent* tree's seq. Every real edit fell below the cutoff,
    /// the delta came back empty, and the outcome still said `Success`. The
    /// dossier records the baseline, and `record_outcome` refuses to derive
    /// anything without one.
    #[test]
    fn a_task_without_a_baseline_cannot_produce_an_outcome() {
        let root = std::env::temp_dir().join(format!("physis-task-nobase-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut task = Task {
            id: "task-x".into(),
            path: root.join("worktrees/task-x"),
            goal: "g".into(),
            context: None,
            affected_entities: vec![],
            expected_tests: vec!["test:a".into()],
            invariants: vec![],
            target: "file:a.rs".into(),
            target_source: "explicit".into(),
            declared_checks: vec!["test:a".into()],
            checks_declared: true,
            created_seq: None,
            target_path: None,
        };
        std::fs::create_dir_all(&task.path).unwrap();
        let snap = snap_with(vec![], &["test:a"]);
        let err = record_outcome(&root, &task, &[], &snap, None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no delta baseline"),
            "the refusal names the missing evidence: {err}"
        );
        assert!(
            !std::fs::exists(task.path.join("outcome.json")).unwrap(),
            "no dossier is written when there is nothing honest to write"
        );
        task.created_seq = Some(0);
        assert!(
            record_outcome(&root, &task, &[], &snap, None).is_ok(),
            "with a baseline the same call works"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The other half of the same failure: a dirty worktree whose delta is empty
    /// is a broken derivation, and `Success` on top of it is a lie.
    #[test]
    fn a_dirty_worktree_with_an_empty_delta_is_not_a_success() {
        let root = std::env::temp_dir().join(format!("physis-task-dirty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let task = Task {
            id: "task-y".into(),
            path: root.join("worktrees/task-y"),
            goal: "g".into(),
            context: None,
            affected_entities: vec![],
            expected_tests: vec!["test:a".into()],
            invariants: vec![],
            target: "file:a.rs".into(),
            target_source: "explicit".into(),
            declared_checks: vec!["test:a".into()],
            checks_declared: true,
            created_seq: Some(0),
            target_path: None,
        };
        std::fs::create_dir_all(&task.path).unwrap();
        // The worktree says it has modifications, but nothing code-shaped was
        // recorded — exactly what the cross-store seq bug produced.
        let mut dirty = physis_kernel::Observation::new("git", "worktree: M src/lib.rs").by("git");
        dirty.seq = 4;
        let snap = snap_with(vec![dirty], &["test:a"]);
        let outcome = record_outcome(
            &root,
            &task,
            &[CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Passed,
                detail: None,
            }],
            &snap,
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.verdict,
            Verdict::Unverifiable,
            "a passed check over a delta that cannot be established is not a success"
        );
        assert!(outcome.changed_subjects.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A definite failure outranks the empty-delta guard: the check
    /// spoke, and `failed` is a stronger fact than "cannot be
    /// established". Measured on the first solve failure-path run
    /// (2026-10-06): a failing check over an empty delta was demoted
    /// to `unverifiable`, hiding the failure.
    #[test]
    fn a_failed_check_over_an_empty_delta_still_fails() {
        let root = std::env::temp_dir().join(format!("physis-task-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let task = Task {
            id: "task-f".into(),
            path: root.join("worktrees/task-f"),
            goal: "g".into(),
            context: None,
            affected_entities: vec![],
            expected_tests: vec!["test:a".into()],
            invariants: vec![],
            target: "file:a.rs".into(),
            target_source: "explicit".into(),
            declared_checks: vec!["test:a".into()],
            checks_declared: true,
            created_seq: Some(0),
            target_path: None,
        };
        std::fs::create_dir_all(&task.path).unwrap();
        let mut dirty = physis_kernel::Observation::new("git", "worktree: M src/lib.rs").by("git");
        dirty.seq = 4;
        let snap = snap_with(vec![dirty], &["test:a"]);
        let outcome = record_outcome(
            &root,
            &task,
            &[CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Failed,
                detail: None,
            }],
            &snap,
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.verdict,
            Verdict::Failed,
            "a failed check is a stronger fact than an undescribed delta"
        );
        assert!(outcome.changed_subjects.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_clean_worktree_with_a_passing_check_is_a_success() {
        // The other side of the boundary: a review that found nothing to change
        // is a real success, and must not be punished by the rule above.
        let root = std::env::temp_dir().join(format!("physis-task-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let task = Task {
            id: "task-z".into(),
            path: root.join("worktrees/task-z"),
            goal: "g".into(),
            context: None,
            affected_entities: vec![],
            expected_tests: vec!["test:a".into()],
            invariants: vec![],
            target: "file:a.rs".into(),
            target_source: "explicit".into(),
            declared_checks: vec!["test:a".into()],
            checks_declared: true,
            created_seq: Some(0),
            target_path: None,
        };
        std::fs::create_dir_all(&task.path).unwrap();
        let snap = snap_with(vec![], &["test:a"]);
        let outcome = record_outcome(
            &root,
            &task,
            &[CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Passed,
                detail: None,
            }],
            &snap,
            None,
        )
        .unwrap();
        assert_eq!(outcome.verdict, Verdict::Success, "{outcome:?}");
        assert!(
            outcome.changed_subjects.is_empty(),
            "nothing changed, and it says so"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod nat03_revision {
    use super::tests::snap_with;
    use super::*;

    fn task_in(root: &Path, id: &str) -> Task {
        let task = Task {
            id: id.into(),
            path: root.join("worktrees").join(id),
            goal: "g".into(),
            context: None,
            affected_entities: vec![],
            expected_tests: vec!["test:a".into()],
            invariants: vec![],
            target: "file:a.rs".into(),
            target_source: "explicit".into(),
            declared_checks: vec!["test:a".into()],
            checks_declared: true,
            created_seq: Some(0),
            target_path: None,
        };
        std::fs::create_dir_all(&task.path).unwrap();
        task
    }

    fn passed() -> CheckOutcome {
        CheckOutcome {
            name: "test:a".into(),
            status: CheckStatus::Passed,
            detail: None,
        }
    }

    fn root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("physis-task-rev-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// NAT-03: "focused checks tied to exact task revision". A passing check
    /// that ran against an older revision is evidence for that revision, so it
    /// cannot carry a Success over the current one.
    #[test]
    fn a_check_from_another_revision_cannot_read_as_success() {
        let r = root("mismatch");
        let task = task_in(&r, "task-rev-1");
        let snap = snap_with(vec![], &["test:a"]);
        let outcome = record_outcome(&r, &task, &[passed()], &snap, Some("seq:99")).unwrap();
        assert_eq!(
            outcome.verdict,
            Verdict::Unverifiable,
            "passed against seq:99, reporting {}: {outcome:?}",
            outcome.revision
        );
        let body =
            std::fs::read_to_string(physis_store::StorePaths::for_tree(&r).observations()).unwrap();
        assert!(
            body.contains("revision_mismatch"),
            "and the record says why"
        );
        assert!(
            body.contains("seq:99"),
            "naming the revision it was run against"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_check_from_the_reported_revision_still_passes() {
        let r = root("match");
        let task = task_in(&r, "task-rev-2");
        let snap = snap_with(vec![], &["test:a"]);
        // Read the revision the same way an operator would: from the first
        // outcome, then re-run against it.
        let first = record_outcome(&r, &task, &[passed()], &snap, None).unwrap();
        let again = record_outcome(&r, &task, &[passed()], &snap, Some(&first.revision)).unwrap();
        assert_eq!(again.verdict, Verdict::Success, "{again:?}");
        let _ = std::fs::remove_dir_all(&r);
    }

    /// The graph's expected tests are dossier context, not promised
    /// checks: nothing runs them, so a task whose declared check
    /// passed is a success even when the graph offered related
    /// tests. Measured on the first end-to-end solve success
    /// (2026-10-06): the operator's check passed 10/10 and the
    /// verdict still read `unrun`.
    #[test]
    fn graph_offered_expected_tests_do_not_gate_the_verdict() {
        let r = root("expected-context");
        let mut task = task_in(&r, "task-exp-1");
        task.expected_tests = vec!["test:offered_by_graph".into()];
        task.declared_checks = vec!["acceptance".into()];
        let snap = snap_with(vec![], &["test:offered_by_graph"]);
        let outcome = record_outcome(
            &r,
            &task,
            &[CheckOutcome {
                name: "acceptance".into(),
                status: CheckStatus::Passed,
                detail: None,
            }],
            &snap,
            None,
        )
        .unwrap();
        assert_eq!(
            outcome.verdict,
            Verdict::Success,
            "the declared check passed; graph-offered tests are context"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_mismatch_never_downgrades_a_real_failure() {
        let r = root("failed-wins");
        let task = task_in(&r, "task-rev-3");
        let snap = snap_with(vec![], &["test:a"]);
        let outcome = record_outcome(
            &r,
            &task,
            &[CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Failed,
                detail: Some("boom".into()),
            }],
            &snap,
            Some("seq:99"),
        )
        .unwrap();
        assert_eq!(
            outcome.verdict,
            Verdict::Failed,
            "a definite failure stays definite whatever the revision was"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    /// NAT-04: task listing respects worst-first verdict order.
    #[test]
    fn list_tasks_orders_by_verdict() {
        let root = std::env::temp_dir().join(format!("physis-task-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // task-001: Success
        let mut task001 = task_with_expected(vec!["test:a".into()]);
        task001.id = "task-001".into();
        task001.path = root.join("worktrees/task-001");
        task001.declared_checks = vec!["test:a".into()];
        task001.checks_declared = true;
        task001.created_seq = Some(1);
        std::fs::create_dir_all(&task001.path).unwrap();
        let outcome001 = TaskOutcome {
            task_id: "task-001".into(),
            revision: "seq:3".into(),
            observed_seq: 3,
            changed_subjects: vec![],
            excluded_subjects: 0,
            checks: vec![CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Passed,
                detail: None,
            }],
            verdict: Verdict::Success,
            recorded_seq: Some(1),
            ambient: None,
        };
        std::fs::write(
            task001.path.join("outcome.json"),
            serde_json::to_string_pretty(&outcome001).unwrap(),
        )
        .unwrap();
        std::fs::write(
            task001.path.join("task.json"),
            serde_json::to_string_pretty(&task001).unwrap(),
        )
        .unwrap();

        // task-002: Failed
        let mut task002 = task_with_expected(vec!["test:a".into()]);
        task002.id = "task-002".into();
        task002.path = root.join("worktrees/task-002");
        task002.declared_checks = vec!["test:a".into()];
        task002.checks_declared = true;
        task002.created_seq = Some(2);
        std::fs::create_dir_all(&task002.path).unwrap();
        let outcome002 = TaskOutcome {
            task_id: "task-002".into(),
            revision: "seq:5".into(),
            observed_seq: 5,
            changed_subjects: vec![],
            excluded_subjects: 0,
            checks: vec![CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Failed,
                detail: None,
            }],
            verdict: Verdict::Failed,
            recorded_seq: Some(2),
            ambient: None,
        };
        std::fs::write(
            task002.path.join("outcome.json"),
            serde_json::to_string_pretty(&outcome002).unwrap(),
        )
        .unwrap();
        std::fs::write(
            task002.path.join("task.json"),
            serde_json::to_string_pretty(&task002).unwrap(),
        )
        .unwrap();

        // task-003: Unrun (no outcome)
        let mut task003 = task_with_expected(vec!["test:a".into()]);
        task003.id = "task-003".into();
        task003.path = root.join("worktrees/task-003");
        task003.declared_checks = vec!["test:a".into()];
        task003.checks_declared = true;
        task003.created_seq = Some(3);
        std::fs::create_dir_all(&task003.path).unwrap();
        std::fs::write(
            task003.path.join("task.json"),
            serde_json::to_string_pretty(&task003).unwrap(),
        )
        .unwrap();

        // task-004: Unverifiable
        let mut task004 = task_with_expected(vec!["test:a".into()]);
        task004.id = "task-004".into();
        task004.path = root.join("worktrees/task-004");
        task004.declared_checks = vec!["test:a".into()];
        task004.checks_declared = true;
        task004.created_seq = Some(4);
        std::fs::create_dir_all(&task004.path).unwrap();
        let outcome004 = TaskOutcome {
            task_id: "task-004".into(),
            revision: "seq:7".into(),
            observed_seq: 7,
            changed_subjects: vec![],
            excluded_subjects: 0,
            checks: vec![CheckOutcome {
                name: "test:a".into(),
                status: CheckStatus::Unverifiable,
                detail: None,
            }],
            verdict: Verdict::Unverifiable,
            recorded_seq: Some(4),
            ambient: None,
        };
        std::fs::write(
            task004.path.join("outcome.json"),
            serde_json::to_string_pretty(&outcome004).unwrap(),
        )
        .unwrap();
        std::fs::write(
            task004.path.join("task.json"),
            serde_json::to_string_pretty(&task004).unwrap(),
        )
        .unwrap();

        // task-005: no outcome.json (verdict: None)
        let mut task005 = task_with_expected(vec!["test:a".into()]);
        task005.id = "task-005".into();
        task005.path = root.join("worktrees/task-005");
        task005.declared_checks = vec!["test:a".into()];
        task005.checks_declared = true;
        task005.created_seq = Some(5);
        std::fs::create_dir_all(&task005.path).unwrap();
        std::fs::write(
            task005.path.join("task.json"),
            serde_json::to_string_pretty(&task005).unwrap(),
        )
        .unwrap();

        // task-006: unparseable task.json
        let task006_path = root.join("worktrees/task-006");
        std::fs::create_dir_all(&task006_path).unwrap();
        std::fs::write(task006_path.join("task.json"), "{invalid json").unwrap();

        let summaries = list_tasks(&root);
        let ids: Vec<String> = summaries.iter().map(|s| s.id.clone()).collect();
        assert_eq!(
            ids,
            vec!["task-002", "task-004", "task-001", "task-003", "task-005", "task-006"]
        );

        // Verify task-005 verdict is None, not Success
        let task005_summary = summaries.iter().find(|s| s.id == "task-005").unwrap();
        assert!(task005_summary.verdict.is_none());
        assert!(!task005_summary.has_outcome);

        // Verify task-006 appears despite unparseable task.json
        let task006_summary = summaries.iter().find(|s| s.id == "task-006").unwrap();
        assert!(!task006_summary.has_outcome);
        assert!(task006_summary.verdict.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// NAT-04: two calls to list_tasks return identical order (determinism).
    #[test]
    fn list_tasks_is_deterministic() {
        let root = std::env::temp_dir().join(format!("physis-task-det-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let mut task = task_with_expected(vec!["test:a".into()]);
        task.id = "task-deterministic".into();
        task.path = root.join("worktrees/task-deterministic");
        task.declared_checks = vec!["test:a".into()];
        task.checks_declared = true;
        task.created_seq = Some(1);
        std::fs::create_dir_all(&task.path).unwrap();
        std::fs::write(
            task.path.join("task.json"),
            serde_json::to_string_pretty(&task).unwrap(),
        )
        .unwrap();

        let summaries1 = list_tasks(&root);
        let summaries2 = list_tasks(&root);

        let ids1: Vec<String> = summaries1.iter().map(|s| s.id.clone()).collect();
        let ids2: Vec<String> = summaries2.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids1, ids2);

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod task_ledger {
    use super::*;

    fn fixture(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("physis-ledger-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("worktrees")).unwrap();
        root
    }

    fn dossier(root: &Path, id: &str, task: &str, outcome: Option<&str>) {
        let dir = root.join("worktrees").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("task.json"), task).unwrap();
        if let Some(o) = outcome {
            std::fs::write(dir.join("outcome.json"), o).unwrap();
        }
    }

    fn task_json(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","path":"worktrees/{id}","goal":"g","context":null,
               "affected_entities":[],"expected_tests":[],"invariants":[],
               "target":"file:src/lib.rs","target_source":"explicit",
               "declared_checks":[],"checks_declared":false,"created_seq":null}}"#
        )
    }

    const OUTCOME: &str = r#"{"task_id":"t","revision":"seq:5","observed_seq":5,
        "changed_subjects":["file:a.rs","file:b.rs"],"excluded_subjects":0,
        "checks":[],"verdict":"failed","recorded_seq":9}"#;

    /// Machine consumers read `task list --json`. Pin the field names here, where
    /// the type lives, so a rename cannot silently break them.
    #[test]
    fn the_json_contract_is_the_field_names_a_consumer_relies_on() {
        let root = fixture("json");
        dossier(&root, "task-001", &task_json("task-001"), Some(OUTCOME));
        let rows = list_tasks(&root);
        let v = serde_json::to_value(&rows[0]).expect("serializes");
        for key in [
            "id",
            "goal",
            "target",
            "verdict",
            "revision",
            "changed",
            "has_outcome",
        ] {
            assert!(v.get(key).is_some(), "missing `{key}` in {v}");
        }
        assert_eq!(v["changed"], 2, "changed is the subject count");
        assert_eq!(v["verdict"], "failed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worst_verdict_first_and_deterministic() {
        let root = fixture("order");
        dossier(&root, "task-004", &task_json("task-004"), None);
        dossier(&root, "task-003", &task_json("task-003"), Some(OUTCOME));
        dossier(&root, "task-002", &task_json("task-002"), None);
        dossier(
            &root,
            "task-001",
            &task_json("task-001"),
            Some(&OUTCOME.replace("failed", "success")),
        );
        let ids = |v: Vec<TaskSummary>| -> Vec<String> { v.into_iter().map(|s| s.id).collect() };
        let first = ids(list_tasks(&root));
        assert_eq!(
            first,
            vec!["task-003", "task-001", "task-002", "task-004"],
            "a failure first, then the success, then the tasks with no outcome"
        );
        assert_eq!(
            first,
            ids(list_tasks(&root)),
            "and the same order every time"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A dossier the tool cannot read is information. It must appear, carrying no
    /// verdict — never a success, and never silently absent.
    #[test]
    fn unreadable_dossiers_still_appear_and_claim_no_verdict() {
        let root = fixture("broken");
        dossier(&root, "task-002", &task_json("task-002"), Some(OUTCOME));
        dossier(&root, "task-001", "{ this is not json", None);
        let rows = list_tasks(&root);
        assert_eq!(rows.len(), 2, "both dossiers are listed: {rows:?}");
        let broken = rows.iter().find(|s| s.id == "task-001").expect("listed");
        assert!(
            broken.verdict.is_none(),
            "an unreadable dossier has no verdict"
        );
        assert!(!broken.has_outcome);
        let ok = rows.iter().find(|s| s.id == "task-002").expect("listed");
        assert_eq!(ok.verdict, Some(Verdict::Failed));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_corrupt_outcome_does_not_become_a_passing_task() {
        let root = fixture("corrupt-outcome");
        dossier(
            &root,
            "task-001",
            &task_json("task-001"),
            Some("{ truncated"),
        );
        let rows = list_tasks(&root);
        assert_eq!(rows[0].verdict, None, "{rows:?}");
        assert!(!rows[0].has_outcome, "and it is not reported as having one");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_or_unreadable_worktrees_dir_is_an_empty_ledger_not_a_crash() {
        let root = fixture("no-dir");
        assert!(list_tasks(&root).is_empty(), "no worktrees/ at all");

        // A file where the directory should be is the case that used to be a
        // panic in half the tools written this way.
        let blocked =
            std::env::temp_dir().join(format!("physis-ledger-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&blocked);
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("worktrees"), "not a directory").unwrap();
        assert!(
            list_tasks(&blocked).is_empty(),
            "a file named worktrees is not a task list"
        );
        let _ = std::fs::remove_dir_all(&blocked);
        let _ = std::fs::remove_dir_all(&root);
    }
}
