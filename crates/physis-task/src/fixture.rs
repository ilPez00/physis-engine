//! A failed run, kept as a replayable case.
//!
//! Opik turns a bad trace into a dataset item and re-scores it later. This
//! does the same with what `solve` already produces, and with nothing
//! invented: the recipe is the [`Constraint`] the run stated — the act and
//! the ladder — and the expectation is the verdict the ladder *derived*. A
//! replay is therefore judged against the failure that was recorded, not
//! against a guess about what should have happened.
//!
//! The fixture id is stable over the recipe (`target` + act + ladder), so the
//! same failing case keeps one address across runs and `fixture list` can say
//! how often it has failed without a dedupe guess.

use serde::{Deserialize, Serialize};

use physis_kernel::Observation;

use crate::solve::{CheckSpec, Constraint};
use crate::Verdict;

/// One recorded failure, replayable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fixture {
    /// Stable over the recipe: the same act against the same ladder is the
    /// same case, whichever run recorded it.
    pub id: String,
    pub constraint: Constraint,
    /// The verdict the ladder derived on the recording run.
    pub expected_verdict: Verdict,
    /// The label of the check that produced it (`passed` / `failed` /
    /// `unverifiable` / `unrun`). Absent when the run had verdict
    /// `Unverifiable` with no check executed at all.
    #[serde(default)]
    pub expected_check: String,
    /// The revision the recording run was judged against.
    pub revision: String,
    /// The `trace:<id>` of the recording run.
    pub trace_id: String,
    /// Bounds carried with the recipe, because a replay at a different budget
    /// or timeout is a different case.
    pub budget: usize,
    pub timeout_secs: u64,
    pub recorded_ms: u128,
}

impl Fixture {
    /// Build the fixture for a run that did not succeed.
    ///
    /// `expected_check` is the label of the first check that did not pass —
    /// which is the rung the ladder stopped on, since the ladder halts at the
    /// first failing rung.
    pub fn for_failure(
        constraint: &Constraint,
        verdict: Verdict,
        expected_check: impl Into<String>,
        revision: impl Into<String>,
        trace_id: impl Into<String>,
        budget: usize,
        timeout_secs: u64,
    ) -> Self {
        Self {
            id: id_for(constraint),
            constraint: constraint.clone(),
            expected_verdict: verdict,
            expected_check: expected_check.into(),
            revision: revision.into(),
            trace_id: trace_id.into(),
            budget,
            timeout_secs,
            recorded_ms: crate::solve::now_ms(),
        }
    }

    /// The append-only form: one `fixture:<id>` observation holding the whole
    /// case, so a replay needs nothing but this row.
    pub fn to_observation(&self) -> Observation {
        Observation::new("fixture", format!("fixture:{}", self.id))
            .with_body(serde_json::to_string(self).unwrap_or_default())
            .by("physis-task:solve")
    }

    /// The check the replay should be judged on.
    pub fn checks(&self) -> &[CheckSpec] {
        &self.constraint.checks
    }
}

/// The stable address of a recipe: target, act and ladder. Two runs that
/// differ only in intent or prose are the same case — the act and the
/// acceptance test are what a replay would execute.
pub fn id_for(constraint: &Constraint) -> String {
    let ladder: Vec<String> = constraint
        .checks
        .iter()
        .map(|c| format!("{}:{}:{}", c.level, c.name, c.command.join(" ")))
        .collect();
    physis_kernel::stable_id(&[
        &constraint.target,
        &constraint.execute.join(" "),
        &ladder.join("|"),
    ])
}

/// One recipe, plus how often it has been recorded.
#[derive(Debug, Clone)]
pub struct FixtureCase {
    /// The newest recording of this recipe.
    pub fixture: Fixture,
    /// How many records share the address. A recipe that has failed five times
    /// is a different situation from one that failed once, and the count is the
    /// only thing that says so.
    pub times: usize,
}

/// The cases in a log slice: one per distinct recipe, holding its newest
/// recording.
///
/// Pure over the slice so the CLI and the MCP server group the log the same
/// way. Rows that do not parse are skipped: one damaged record must not hide
/// the rest of the caseload.
pub fn cases(observations: &[physis_kernel::Observation]) -> Vec<FixtureCase> {
    use std::collections::BTreeMap;
    let mut by_id: BTreeMap<String, FixtureCase> = BTreeMap::new();
    for o in observations
        .iter()
        .filter(|o| o.subject.starts_with("fixture:"))
    {
        let Ok(f) = serde_json::from_str::<Fixture>(&o.body) else {
            continue;
        };
        let entry = by_id.entry(f.id.clone()).or_insert_with(|| FixtureCase {
            fixture: f.clone(),
            times: 0,
        });
        entry.times += 1;
        if f.recorded_ms >= entry.fixture.recorded_ms {
            entry.fixture = f;
        }
    }
    by_id.into_values().collect()
}

/// The newest case for `id`. The `fixture:` prefix is optional.
pub fn find(observations: &[physis_kernel::Observation], id: &str) -> Option<FixtureCase> {
    let id = id.strip_prefix("fixture:").unwrap_or(id);
    cases(observations).into_iter().find(|c| c.fixture.id == id)
}

/// The one-line label a check produced, matching the score labels the trace
/// layer writes.
pub fn check_label(status: crate::CheckStatus) -> &'static str {
    match status {
        crate::CheckStatus::Passed => "passed",
        crate::CheckStatus::Failed => "failed",
        crate::CheckStatus::Unverifiable => "unverifiable",
        crate::CheckStatus::Unrun => "unrun",
    }
}

/// What a replay found, in the terms the fixture was recorded in.
#[derive(Debug, Clone)]
pub struct ReplayOutcome {
    pub expected_verdict: Verdict,
    pub expected_check: String,
    pub actual_verdict: Verdict,
    pub actual_check: String,
    /// The `trace:<id>` the replay itself wrote, so the replay is evidence too.
    pub trace_id: String,
    pub elapsed_ms: u128,
}

impl ReplayOutcome {
    /// Reproduced means the same verdict *and* the same failing label. A
    /// failure that moved from `failed` to `unverifiable` has changed shape,
    /// and saying "reproduced" would hide that.
    pub fn reproduced(&self) -> bool {
        self.actual_verdict == self.expected_verdict && self.actual_check == self.expected_check
    }

    pub fn label(&self) -> &'static str {
        if self.reproduced() {
            "REPRODUCED"
        } else {
            "NOT REPRODUCED"
        }
    }
}

/// Re-run a recorded case and report whether the failure still happens.
///
/// The replay is an ordinary `solve` run — same act, same ladder, fresh
/// worktree — so it costs exactly what the original cost and is bounded the
/// same way. It does not record a new fixture: replaying a case must not mint
/// copies of it.
pub fn replay(
    fixture: &Fixture,
    root: &std::path::Path,
    engine: &physis_query::QueryEngine<'_>,
) -> anyhow::Result<ReplayOutcome> {
    let started = std::time::Instant::now();
    let c = &fixture.constraint;
    let report = crate::solve::solve(
        crate::solve::SolveRequest {
            root: root.to_path_buf(),
            intent: c.intent.clone(),
            target: c.target.clone(),
            desired_state: c.desired_state.clone(),
            execute: c.execute.clone(),
            checks: c.checks.clone(),
            editor: c.editor.clone(),
            attempts: c.attempts,
            budget: fixture.budget,
            timeout_secs: fixture.timeout_secs,
            record_fixture: false,
        },
        engine,
    )?;
    let actual_check = report
        .checks
        .iter()
        .find(|k| k.status != crate::CheckStatus::Passed)
        .map(|k| check_label(k.status).to_string())
        .unwrap_or_default();
    Ok(ReplayOutcome {
        expected_verdict: fixture.expected_verdict,
        expected_check: fixture.expected_check.clone(),
        actual_verdict: report.outcome.verdict,
        actual_check,
        trace_id: report.trace_id,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solve::{CheckLevel, Constraint};

    fn constraint(execute: &[&str], check: &str) -> Constraint {
        Constraint {
            id: "constraint-task-001".into(),
            intent: "make it pass".into(),
            target: "a.txt".into(),
            desired_state: "fixed".into(),
            execute: execute.iter().map(|s| s.to_string()).collect(),
            checks: vec![CheckSpec {
                name: check.into(),
                command: vec!["bash".into(), check.into()],
                level: CheckLevel::Tests,
            }],
            editor: Vec::new(),
            attempts: 1,
            created_ms: 0,
        }
    }

    #[test]
    fn the_same_recipe_keeps_one_id_and_a_different_act_does_not() {
        let a = constraint(&["true"], "check.sh");
        let same = constraint(&["true"], "check.sh");
        let other_act = constraint(&["false"], "check.sh");
        assert_eq!(id_for(&a), id_for(&same));
        assert_ne!(id_for(&a), id_for(&other_act));
    }

    #[test]
    fn a_case_round_trips_and_carries_its_own_bounds() {
        let f = Fixture::for_failure(
            &constraint(&["true"], "check.sh"),
            Verdict::Failed,
            "failed",
            "seq:16",
            "solve-1",
            200,
            30,
        );
        let obs = f.to_observation();
        assert_eq!(obs.subject, format!("fixture:{}", f.id));
        let back: Fixture = serde_json::from_str(&obs.body).unwrap();
        assert_eq!(back.expected_verdict, Verdict::Failed);
        assert_eq!(back.expected_check, "failed");
        assert_eq!(back.budget, 200);
        assert_eq!(back.timeout_secs, 30);
        assert_eq!(back.checks().len(), 1);
    }

    #[test]
    fn cases_group_by_recipe_and_keep_the_newest_recording() {
        let c = constraint(&["true"], "check.sh");
        let mut older = Fixture::for_failure(&c, Verdict::Failed, "failed", "seq:1", "t-old", 1, 1);
        older.recorded_ms = 10;
        let mut newer = Fixture::for_failure(&c, Verdict::Failed, "failed", "seq:2", "t-new", 1, 1);
        newer.recorded_ms = 20;
        let other = Fixture::for_failure(
            &constraint(&["false"], "check.sh"),
            Verdict::Failed,
            "failed",
            "seq:3",
            "t-other",
            1,
            1,
        );
        let obs = vec![
            older.to_observation(),
            newer.to_observation(),
            other.to_observation(),
            Observation::new("runtime", "decision:9").with_body("{}"),
            Observation::new("fixture", "fixture:broken").with_body("{nope"),
        ];
        let cases = cases(&obs);
        assert_eq!(cases.len(), 2, "two recipes, the damaged row skipped");
        let same = cases.iter().find(|c| c.fixture.id == newer.id).unwrap();
        assert_eq!(same.times, 2, "the recipe failed twice");
        assert_eq!(
            same.fixture.trace_id, "t-new",
            "the newest recording is the one shown"
        );
        assert_eq!(
            find(&obs, &format!("fixture:{}", newer.id)).unwrap().times,
            2
        );
    }
}
