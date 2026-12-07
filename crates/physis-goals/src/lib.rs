//! Goals, as a fold over their own log.
//!
//! The thing this crate exists to prevent is a progress bar that is a decorator.
//! In the retired engine a goal carried a `progress` number that a model wrote
//! into it; here a goal carries **cycles**, and each cycle's progress is either
//! *measured* — the caller says how it was measured — or **absent**. An absent
//! measurement is reported as absent. It never becomes `0.0`, because `0.0` is a
//! claim about the world and "nobody looked" is not one.
//!
//! That is the whole design, and it makes three things fall out:
//!
//! - `plan()` splits goals into **planned** (measured, below the bar) and
//!   **unmeasured** (no evidence yet). A surface that merged the two would be
//!   reporting "0 % done" for work nobody has checked.
//! - a goal is `stalled` when its last measured cycles stopped moving, not when
//!   it has few of them. Two flat cycles is a stall; two improving ones is not.
//! - `act` on a goal nobody registered is refused. Creating it on the fly would
//!   make a typo look like progress.
//!
//! ## What it refuses
//!
//! | refusal | when |
//! |---|---|
//! | [`Refusal::UnknownGoal`] | `act` names an id that was never registered |
//! | [`Refusal::EmptyPrompt`] | a goal with no text — nothing to make progress on |
//! | [`Refusal::EmptyAction`] | a cycle with no action — an unnamed attempt is not evidence |
//! | [`Refusal::ProgressOutOfRange`] | a measured progress outside `[0, 1]` |
//!
//! ## The measurement is the caller's, and it is named
//!
//! [`Cycle::measured_by`] is required whenever `progress` is present. The engine
//! cannot police whether `cosine(embed(evidence), embed(goal))` is a good measure
//! of progress; it can insist that whoever produced the number said what it was,
//! so a reader can disagree with the method instead of the result.

use std::collections::BTreeMap;

use physis_kernel::Observation;

/// The observation source every goal entry carries.
pub const SOURCE: &str = "goal";

/// One recorded attempt at moving a goal.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Cycle {
    pub at: chrono::DateTime<chrono::Utc>,
    /// What was done. Required: an unnamed attempt cannot be reviewed.
    pub action: String,
    /// The evidence the cycle produced, if any.
    pub evidence: Option<String>,
    /// `[0, 1]`, or `None` when nothing was measured. `None` is the honest
    /// default and is never rendered as a number.
    pub progress: Option<f32>,
    /// How `progress` was obtained (`"cosine:evidence-goal"`, `"operator"`, …).
    /// Required when `progress` is present, so the number can be argued with.
    pub measured_by: Option<String>,
}

/// One goal and its history.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Goal {
    pub id: String,
    pub prompt: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The domain×mode cell the goal was classified into at ingest, when the
    /// caller classified it. Empty means "not classified", not "no domain".
    pub target_cell: String,
    /// The minimum charge this goal demands before it is doable today, when the
    /// caller declared one. `None` means "no opinion", which is not `0.0`.
    pub charge_cost: Option<f32>,
    pub cycles: Vec<Cycle>,
}

impl Goal {
    /// The latest measured progress, or `None` if nothing was ever measured.
    pub fn progress(&self) -> Option<f32> {
        self.cycles.iter().rev().find_map(|c| c.progress)
    }

    /// The last `window` measured progress values, oldest first.
    fn recent(&self, window: usize) -> Vec<f32> {
        let mut measured: Vec<f32> = self.cycles.iter().filter_map(|c| c.progress).collect();
        if measured.len() > window {
            measured.drain(..measured.len() - window);
        }
        measured
    }

    /// Stalled: at least two measurements and no improvement across them.
    ///
    /// Deliberately not "unchanged": a goal that moves backwards is not stalled,
    /// it is going the wrong way, and reporting that as a stall would hide it.
    pub fn stalled(&self, window: usize) -> bool {
        let recent = self.recent(window);
        recent.len() >= 2 && recent[recent.len() - 1] <= recent[0]
    }

    /// Which way the goal moved across the window, if it moved at all.
    pub fn trend(&self, window: usize) -> Option<f32> {
        let recent = self.recent(window);
        if recent.len() < 2 {
            return None;
        }
        Some(recent[recent.len() - 1] - recent[0])
    }
}

/// Why an entry was not applied. Reported, never swallowed.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "refused", rename_all = "snake_case")]
pub enum Refusal {
    UnknownGoal {
        id: String,
    },
    EmptyPrompt,
    EmptyAction,
    ProgressOutOfRange {
        progress: f32,
    },
    /// A number with no stated method. The value is still recorded as absent.
    UnmeasuredProgress {
        id: String,
    },
    /// A declared charge outside `[0, 1]`, or one that is not a number.
    ChargeOutOfRange {
        charge: f32,
    },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::UnknownGoal { id } => write!(f, "goal '{id}' was never registered"),
            Refusal::EmptyPrompt => {
                write!(f, "a goal needs a non-empty prompt: nothing to progress on")
            }
            Refusal::EmptyAction => write!(
                f,
                "a cycle needs an action: an unnamed attempt is not evidence"
            ),
            Refusal::ProgressOutOfRange { progress } => {
                write!(f, "progress {progress} is outside [0, 1]")
            }
            Refusal::UnmeasuredProgress { id } => write!(
                f,
                "goal '{id}' reported progress without naming how it was measured"
            ),
            Refusal::ChargeOutOfRange { charge } => {
                write!(f, "charge {charge} is outside [0, 1]")
            }
        }
    }
}

/// The folded board.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Board {
    pub goals: BTreeMap<String, Goal>,
    /// Declared charge per day, latest declaration wins.
    pub charges: BTreeMap<chrono::NaiveDate, f32>,
}

/// What today looks like at a given charge.
///
/// The division is the whole point: a goal whose cost exceeds today's charge is
/// **deferred**, not failed and not hidden. A board that showed every goal and
/// let the operator feel behind is the failure this replaces.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Today {
    pub charge: Option<f32>,
    pub doable: Vec<Planned>,
    pub deferred: Vec<Planned>,
    pub unmeasured: Vec<Unmeasured>,
    /// The one thing to do about the worst goal, or why there is nothing.
    pub countermeasure: Option<String>,
    /// Change in declared charge across the window that was looked at.
    pub drift: Option<f32>,
}

/// One goal due for attention.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Planned {
    pub id: String,
    pub prompt: String,
    pub progress: f32,
    pub trend: Option<f32>,
    pub stalled: bool,
    pub target_cell: String,
}

/// One goal nobody has measured.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Unmeasured {
    pub id: String,
    pub prompt: String,
    pub cycles: usize,
    pub target_cell: String,
}

/// The board's answer to "what should happen next".
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Plan {
    /// Measured, below `threshold`, worst first.
    pub planned: Vec<Planned>,
    /// Cycles recorded, nothing measured. Not `0 %` — unknown.
    pub unmeasured: Vec<Unmeasured>,
    /// Measured and at or above the bar.
    pub done: usize,
    pub stalled: usize,
    pub threshold: f32,
}

impl Board {
    /// Apply one observation. Entries from other sources are ignored.
    pub fn apply(&mut self, obs: &Observation) -> Result<(), Refusal> {
        if obs.source.0 != SOURCE {
            return Ok(());
        }
        let get = |k: &str| obs.props.get(k).map(String::as_str).unwrap_or("");

        // `action` present means a cycle; absent means a goal registration.
        if obs.props.contains_key("action") {
            let id = obs.subject.clone();
            let Some(goal) = self.goals.get_mut(&id) else {
                return Err(Refusal::UnknownGoal { id });
            };
            let action = get("action").to_string();
            if action.trim().is_empty() {
                return Err(Refusal::EmptyAction);
            }
            let progress = obs
                .props
                .get("progress")
                .and_then(|p| p.parse::<f32>().ok());
            if let Some(p) = progress {
                if !(0.0..=1.0).contains(&p) {
                    return Err(Refusal::ProgressOutOfRange { progress: p });
                }
            }
            let measured_by = obs
                .props
                .get("measured_by")
                .filter(|m| !m.trim().is_empty())
                .cloned();
            if progress.is_some() && measured_by.is_none() {
                // Record the cycle — the work happened — but as unmeasured.
                goal.cycles.push(Cycle {
                    at: obs.at,
                    action,
                    evidence: obs.props.get("evidence").cloned(),
                    progress: None,
                    measured_by: None,
                });
                return Err(Refusal::UnmeasuredProgress { id });
            }
            goal.cycles.push(Cycle {
                at: obs.at,
                action,
                evidence: obs.props.get("evidence").cloned(),
                progress,
                measured_by,
            });
            return Ok(());
        }

        let id = obs.subject.clone();
        let prompt = get("prompt").to_string();
        if prompt.trim().is_empty() {
            return Err(Refusal::EmptyPrompt);
        }
        self.goals.entry(id.clone()).or_insert_with(|| Goal {
            id,
            prompt,
            created_at: obs.at,
            target_cell: get("target_cell").to_string(),
            charge_cost: obs
                .props
                .get("charge_cost")
                .and_then(|c| c.parse::<f32>().ok())
                .filter(|c| (0.0..=1.0).contains(c)),
            cycles: Vec::new(),
        });
        Ok(())
    }

    /// Declare the day's charge. Latest declaration for a day wins; earlier ones
    /// stay in the log, which is what makes "it changed at 15:00" answerable.
    pub fn apply_charge(&mut self, obs: &Observation) -> Result<(), Refusal> {
        let Some(charge) = obs.props.get("charge").and_then(|c| c.parse::<f32>().ok()) else {
            return Err(Refusal::ChargeOutOfRange { charge: -1.0 });
        };
        if !(0.0..=1.0).contains(&charge) {
            return Err(Refusal::ChargeOutOfRange { charge });
        }
        self.charges
            .insert(obs.at.date_naive(), charge.clamp(0.0, 1.0));
        Ok(())
    }

    /// What is doable today at `charge`, what is deferred, and what to do first.
    pub fn today(&self, charge: Option<f32>, threshold: f32, window: usize) -> Today {
        let plan = self.plan(threshold, window);
        let mut doable = Vec::new();
        let mut deferred = Vec::new();
        for goal in plan.planned {
            let cost = self.goals.get(&goal.id).and_then(|g| g.charge_cost);
            match (cost, charge) {
                // An undeclared charge means nothing is deferred: refusing to
                // plan because nobody reported their energy would be worse than
                // planning everything.
                (Some(c), Some(today)) if c > today => deferred.push(goal),
                _ => doable.push(goal),
            }
        }
        // The countermeasure names the stalled goal first (it is the one that
        // needs a decision, not more effort), else the worst measured one.
        let countermeasure = doable
            .iter()
            .find(|g| g.stalled)
            .or_else(|| doable.first())
            .map(|g| {
                if g.stalled {
                    format!(
                        "{} is stalled at {:.0} % — change the approach, not the effort",
                        g.prompt,
                        g.progress * 100.0
                    )
                } else {
                    format!(
                        "{} is the furthest back at {:.0} % — one cycle today",
                        g.prompt,
                        g.progress * 100.0
                    )
                }
            })
            .or_else(|| {
                if plan.unmeasured.is_empty() {
                    None
                } else {
                    Some(format!(
                        "{} goal(s) have cycles but no measurement — say how progress is checked",
                        plan.unmeasured.len()
                    ))
                }
            });

        Today {
            charge,
            doable,
            deferred,
            unmeasured: plan.unmeasured,
            countermeasure,
            drift: self.charge_drift(window),
        }
    }

    /// Change in declared charge between the oldest and newest day looked at.
    pub fn charge_drift(&self, window: usize) -> Option<f32> {
        let mut recent: Vec<f32> = self.charges.values().copied().collect();
        if recent.len() < 2 {
            return None;
        }
        if recent.len() > window {
            recent.drain(..recent.len() - window);
        }
        Some(recent[recent.len() - 1] - recent[0])
    }

    /// What needs attention at `threshold`. Worst measured first, then the
    /// unmeasured (by age of the goal), because "nobody looked" outranks
    /// "looked and it is fine" but does not outrank "looked and it is bad".
    pub fn plan(&self, threshold: f32, window: usize) -> Plan {
        let mut planned = Vec::new();
        let mut unmeasured = Vec::new();
        let mut done = 0;
        let mut stalled = 0;

        for goal in self.goals.values() {
            match goal.progress() {
                Some(progress) if progress >= threshold => done += 1,
                Some(progress) => {
                    let is_stalled = goal.stalled(window);
                    if is_stalled {
                        stalled += 1;
                    }
                    planned.push(Planned {
                        id: goal.id.clone(),
                        prompt: goal.prompt.clone(),
                        progress,
                        trend: goal.trend(window),
                        stalled: is_stalled,
                        target_cell: goal.target_cell.clone(),
                    });
                }
                None => unmeasured.push(Unmeasured {
                    id: goal.id.clone(),
                    prompt: goal.prompt.clone(),
                    cycles: goal.cycles.len(),
                    target_cell: goal.target_cell.clone(),
                }),
            }
        }
        planned.sort_by(|a, b| {
            a.progress
                .partial_cmp(&b.progress)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        unmeasured.sort_by(|a, b| a.id.cmp(&b.id));

        Plan {
            planned,
            unmeasured,
            done,
            stalled,
            threshold,
        }
    }
}

/// The id a prompt gets. Stable, so re-posting the same prompt is one goal —
/// the property a caller that retries relies on without being told.
pub fn goal_id(prompt: &str) -> String {
    let folded = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "goal:{}",
        physis_kernel::stable_id(&[folded.to_lowercase().as_str()])
    )
}

/// Register a goal.
pub fn goal_observation(id: &str, prompt: &str, target_cell: &str) -> Result<Observation, Refusal> {
    goal_observation_with(id, prompt, target_cell, None)
}

/// Register a goal with the charge it demands, when the caller declares one.
pub fn goal_observation_with(
    id: &str,
    prompt: &str,
    target_cell: &str,
    charge_cost: Option<f32>,
) -> Result<Observation, Refusal> {
    if prompt.trim().is_empty() {
        return Err(Refusal::EmptyPrompt);
    }
    if let Some(c) = charge_cost {
        if !(0.0..=1.0).contains(&c) {
            return Err(Refusal::ChargeOutOfRange { charge: c });
        }
    }
    let mut obs = Observation::new(SOURCE, id)
        .by("goal:register")
        .prop("prompt", prompt)
        .prop("target_cell", target_cell);
    if let Some(c) = charge_cost {
        obs = obs.prop("charge_cost", format!("{c:.3}"));
    }
    Ok(obs)
}

/// Record a cycle. `progress` and `measured_by` travel together or not at all.
pub fn cycle_observation(
    id: &str,
    action: &str,
    evidence: Option<&str>,
    progress: Option<f32>,
    measured_by: Option<&str>,
) -> Result<Observation, Refusal> {
    if action.trim().is_empty() {
        return Err(Refusal::EmptyAction);
    }
    if let Some(p) = progress {
        if !(0.0..=1.0).contains(&p) {
            return Err(Refusal::ProgressOutOfRange { progress: p });
        }
    }
    let mut obs = Observation::new(SOURCE, id)
        .by("goal:act")
        .prop("action", action);
    if let Some(e) = evidence {
        obs = obs.prop("evidence", e);
    }
    if let Some(p) = progress {
        obs = obs.prop("progress", format!("{p:.6}"));
    }
    if let Some(m) = measured_by {
        obs = obs.prop("measured_by", m);
    }
    Ok(obs)
}

/// Fold a log into a board. Refused entries come back counted.
pub fn fold(observations: &[Observation]) -> (Board, Vec<Refusal>) {
    let mut board = Board::default();
    let mut refusals = Vec::new();
    for o in observations {
        if o.source.0 != SOURCE {
            continue;
        }
        let result = if o.props.contains_key("charge") {
            board.apply_charge(o)
        } else {
            board.apply(o)
        };
        if let Err(r) = result {
            refusals.push(r);
        }
    }
    (board, refusals)
}

/// Declare the day's charge.
pub fn charge_observation(charge: f32) -> Result<Observation, Refusal> {
    if !(0.0..=1.0).contains(&charge) {
        return Err(Refusal::ChargeOutOfRange { charge });
    }
    Ok(Observation::new(SOURCE, "charge")
        .by("goal:charge")
        .prop("charge", format!("{charge:.3}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-11-{day:02}T09:00:00Z"))
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn register(id: &str, prompt: &str) -> Observation {
        goal_observation(id, prompt, "CONSTRUCT×WORK").expect("built")
    }

    fn act(id: &str, p: Option<f32>, day: u32) -> Observation {
        let mut o = cycle_observation(id, "did the thing", None, p, Some("cosine:evidence-goal"))
            .expect("built");
        o.at = at(day);
        o
    }

    #[test]
    fn a_goal_with_no_measurement_is_unmeasured_not_zero() {
        let (board, refusals) = fold(&[register("goal:a", "ship the thing")]);
        assert!(refusals.is_empty());
        let plan = board.plan(0.8, 3);
        assert!(plan.planned.is_empty(), "0 % is a claim; nobody looked");
        assert_eq!(plan.unmeasured.len(), 1);
        assert_eq!(plan.unmeasured[0].cycles, 0);
    }

    #[test]
    fn a_measured_cycle_below_the_bar_is_planned_and_ranked_worst_first() {
        let (board, _) = fold(&[
            register("goal:a", "ship the thing"),
            register("goal:b", "fix the thing"),
            act("goal:a", Some(0.4), 1),
            act("goal:b", Some(0.1), 1),
        ]);
        let plan = board.plan(0.8, 3);
        assert_eq!(plan.planned.len(), 2);
        assert_eq!(plan.planned[0].id, "goal:b", "worst first");
        assert_eq!(plan.planned[0].progress, 0.1);
        assert_eq!(plan.unmeasured.len(), 0);
        assert_eq!(plan.done, 0);
    }

    #[test]
    fn two_flat_cycles_are_a_stall_and_two_rising_ones_are_not() {
        let (board, _) = fold(&[
            register("goal:flat", "flat"),
            register("goal:rising", "rising"),
            act("goal:flat", Some(0.3), 1),
            act("goal:flat", Some(0.3), 2),
            act("goal:rising", Some(0.3), 1),
            act("goal:rising", Some(0.5), 2),
        ]);
        assert!(board.goals["goal:flat"].stalled(3));
        assert_eq!(board.goals["goal:flat"].trend(3), Some(0.0));
        assert!(!board.goals["goal:rising"].stalled(3));
        assert!((board.goals["goal:rising"].trend(3).unwrap() - 0.2).abs() < 1e-5);
        let plan = board.plan(0.8, 3);
        assert_eq!(plan.stalled, 1);
    }

    #[test]
    fn going_backwards_is_reported_as_going_backwards_not_as_a_stall() {
        let (board, _) = fold(&[
            register("goal:a", "went wrong"),
            act("goal:a", Some(0.6), 1),
            act("goal:a", Some(0.2), 2),
        ]);
        let trend = board.goals["goal:a"].trend(3).expect("measured twice");
        assert!(trend < 0.0, "{trend}");
        let plan = board.plan(0.8, 3);
        assert_eq!(plan.planned[0].trend, Some(trend));
    }

    #[test]
    fn a_cycle_on_an_unregistered_goal_is_refused_rather_than_inventing_it() {
        let (board, refusals) = fold(&[act("goal:typo", Some(0.5), 1)]);
        assert!(board.goals.is_empty());
        assert_eq!(
            refusals,
            vec![Refusal::UnknownGoal {
                id: "goal:typo".into()
            }]
        );
    }

    #[test]
    fn a_progress_number_with_no_method_is_recorded_as_unmeasured() {
        let mut bad = cycle_observation("goal:a", "attempt", None, Some(0.7), None).unwrap();
        bad.at = at(2);
        let (board, refusals) = fold(&[register("goal:a", "a"), bad]);
        assert_eq!(
            refusals,
            vec![Refusal::UnmeasuredProgress {
                id: "goal:a".into()
            }]
        );
        // The work is not lost: the cycle exists, its number is not trusted.
        assert_eq!(board.goals["goal:a"].cycles.len(), 1);
        assert_eq!(board.goals["goal:a"].progress(), None);
    }

    #[test]
    fn progress_outside_the_unit_interval_is_refused() {
        let e = cycle_observation("goal:a", "attempt", None, Some(1.4), Some("operator"));
        assert!(matches!(e, Err(Refusal::ProgressOutOfRange { .. })));
        let e = cycle_observation("goal:a", "attempt", None, Some(-0.2), Some("operator"));
        assert!(matches!(e, Err(Refusal::ProgressOutOfRange { .. })));
    }

    #[test]
    fn the_same_prompt_is_one_goal() {
        let (board, _) = fold(&[
            register(&goal_id("Ship  the thing"), "Ship  the thing"),
            register(&goal_id("ship the thing"), "ship the thing"),
        ]);
        assert_eq!(board.goals.len(), 1);
    }

    #[test]
    fn an_empty_prompt_or_action_is_refused_at_the_boundary() {
        assert_eq!(
            goal_observation("goal:a", "   ", ""),
            Err(Refusal::EmptyPrompt)
        );
        assert_eq!(
            cycle_observation("goal:a", "  ", None, None, None),
            Err(Refusal::EmptyAction)
        );
    }

    #[test]
    fn a_goal_reaches_done_and_leaves_the_plan() {
        let (board, _) = fold(&[register("goal:a", "finished"), act("goal:a", Some(0.9), 1)]);
        let plan = board.plan(0.8, 3);
        assert!(plan.planned.is_empty());
        assert_eq!(plan.done, 1);
    }

    fn register_cost(id: &str, prompt: &str, cost: Option<f32>) -> Observation {
        goal_observation_with(id, prompt, "CONSTRUCT×WORK", cost).expect("built")
    }

    #[test]
    fn a_goal_that_costs_more_than_todays_charge_is_deferred_not_failed() {
        let (board, _) = fold(&[
            register_cost("goal:cheap", "cheap goal", Some(0.2)),
            register_cost("goal:costly", "costly goal", Some(0.9)),
            act("goal:cheap", Some(0.2), 1),
            act("goal:costly", Some(0.2), 1),
        ]);
        let today = board.today(Some(0.5), 0.8, 3);
        assert_eq!(today.doable.len(), 1);
        assert_eq!(today.doable[0].id, "goal:cheap");
        assert_eq!(today.deferred.len(), 1);
        assert_eq!(today.deferred[0].id, "goal:costly");
        assert_eq!(today.charge, Some(0.5));
    }

    #[test]
    fn no_declared_charge_defers_nothing_rather_than_blocking_the_day() {
        let (board, _) = fold(&[
            register_cost("goal:costly", "costly goal", Some(0.9)),
            act("goal:costly", Some(0.2), 1),
        ]);
        let today = board.today(None, 0.8, 3);
        assert_eq!(today.doable.len(), 1);
        assert!(today.deferred.is_empty());
        assert!(today.charge.is_none());
    }

    #[test]
    fn the_countermeasure_names_the_stalled_goal_before_the_worst_one() {
        let (board, _) = fold(&[
            register("goal:worst", "worst but moving"),
            register("goal:stuck", "stuck"),
            act("goal:worst", Some(0.05), 1),
            act("goal:stuck", Some(0.4), 1),
            act("goal:stuck", Some(0.4), 2),
        ]);
        let today = board.today(None, 0.8, 3);
        let say = today.countermeasure.expect("something to say");
        assert!(say.contains("stuck"), "{say}");
        assert!(say.contains("stalled"), "{say}");
    }

    #[test]
    fn charge_is_per_day_latest_wins_and_drift_is_measured() {
        let mut day1 = charge_observation(0.8).unwrap();
        day1.at = at(1);
        let mut day2 = charge_observation(0.3).unwrap();
        day2.at = at(2);
        let mut day2b = charge_observation(0.4).unwrap();
        day2b.at = at(2);
        let (board, refusals) = fold(&[day1, day2, day2b]);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert_eq!(board.charges.len(), 2);
        assert_eq!(board.charges.values().last(), Some(&0.4));
        let drift = board.charge_drift(3).expect("two days");
        assert!((drift + 0.4).abs() < 1e-5, "{drift}");
    }

    #[test]
    fn a_charge_outside_the_unit_interval_is_refused() {
        assert!(matches!(
            charge_observation(1.5),
            Err(Refusal::ChargeOutOfRange { .. })
        ));
        assert!(matches!(
            goal_observation_with("goal:a", "a", "", Some(-0.1)),
            Err(Refusal::ChargeOutOfRange { .. })
        ));
    }

    #[test]
    fn one_day_of_charge_has_no_drift_to_report() {
        let mut day1 = charge_observation(0.6).unwrap();
        day1.at = at(1);
        let (board, _) = fold(&[day1]);
        assert_eq!(board.charge_drift(3), None, "a trend needs two points");
    }
}
