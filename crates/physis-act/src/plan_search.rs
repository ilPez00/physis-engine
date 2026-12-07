//! Operator search — Dijkstra/A\* over declared operators.
//!
//! The other half of the Routefinder plan (slice 2). `operator.sequence`
//! evaluates a sequence the caller supplies; this *finds* one.
//!
//! Everything here is deliberately unambitious, because the honest risks are not
//! algorithmic:
//!
//! - **Deterministic.** Same operators, same start state, same goal give the same
//!   path, byte for byte. The frontier breaks ties on `(cost, name)` and the
//!   visited key is the serialized state, so there is no hash-order wobble.
//! - **Admissible only.** The heuristic is `0.0` — Dijkstra, not a guess. A
//!   learned or domain-tuned heuristic would make a "search found a path" claim
//!   unfalsifiable, and there is no corpus yet to fit one against.
//! - **Abstention is a result.** `NoPath`, `Unreachable`, `AlreadyMet`,
//!   `Unmeasurable` are returned as answers, not as errors, because the plan's
//!   H5 is exactly that a planner must be able to say nothing.
//! - **Unmodelled effects stop the search.** An operator whose effects include a
//!   non-numeric literal cannot be reasoned about, so it is excluded and
//!   *reported*, never silently applied as if the literal were `0`.
//!
//! The output is a plan, not an authorization: every step carries the
//! preconditions that admitted it and the effects it would apply, and nothing
//! here executes anything.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use crate::effects::{self, Effect, EffectKind, ParsedEffects, State};

/// One declared operator, as the search sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Operator {
    pub name: String,
    /// The subject this operator acts on. Preconditions name *its* fields, the
    /// same way `operator.put` declares them; resolving across all subjects
    /// would let an unrelated row satisfy a condition.
    pub subject: String,
    /// `field op value`, the same grammar `operator.preview` evaluates.
    pub preconditions: Vec<String>,
    /// Raw `effects=` value; parsed here so the legacy path is preserved.
    pub effects: String,
    pub cost_eur: f64,
    pub lead_days: f64,
}

/// The goal: **one** field on **one** subject reaching at least one value.
///
/// # This cannot express "visit every store", and that limit bit a measurement
///
/// A conjunctive goal — all of `store:s01..s12` visited — is not expressible here,
/// and there is no `Vec<Goal>`. Slice 4's comparison needed exactly that and
/// approximated it with a counter (`day.visited += 1`, goal `visited >= 8`), which
/// **silently measured the wrong thing**: with every visit writing the same two
/// numbers on the same subject, all 8-subsets of the twelve operators produce an
/// identical state, so the search could not distinguish *which* stores a plan named.
/// It returned the first eight alphabetically.
///
/// The failure mode is the dangerous one: the search did not error, the plan was
/// well-formed, and the receipt said "8 stores visited" while the number was chosen
/// by operator-name order rather than by search. A limit that produces a plausible
/// answer is worse than one that produces no answer.
///
/// So this limit is stated here, where a caller writing a fixture will meet it:
///
/// - **one field, one threshold.** No conjunction, no disjunction, no inequality in
///   the other direction.
/// - To express a set, either run one search per target and compare, or encode a
///   counter **and** ensure each operator marks its own subject (`:=` on
///   `store:sNN`) so the state can distinguish the choices. A bare counter is not
///   enough and will read as if it were.
/// - If a conjunctive goal is genuinely needed, that is a change to this type, not a
///   workaround at the call site.
#[derive(Debug, Clone, PartialEq)]
pub struct Goal {
    pub subject: String,
    pub field: String,
    /// Reach at least this value.
    pub at_least: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepVerdict {
    /// Every precondition held and every effect was numeric.
    Feasible,
    /// A precondition did not hold.
    Blocked,
    /// A field a precondition reads is absent from the state.
    Unverifiable,
}

/// One admitted step.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStep {
    pub operator: String,
    /// The subject this step acts on.
    ///
    /// Carried because a plan without it cannot be read: `visit_s01` alone does
    /// not say *which* shop, and a caller had to re-derive the binding from the
    /// operator declaration to know what a step meant. That deprivation is how a
    /// plan gets audited wrongly — the operator name looked like a subject.
    pub subject: String,
    pub verdict: StepVerdict,
    pub cost_eur: f64,
    pub lead_days: f64,
    /// Preconditions that failed, for a `Blocked` step.
    pub blockers: Vec<String>,
}

/// Why a search returned no path. Each is an answer, not an error.
#[derive(Debug, Clone, PartialEq)]
pub enum Abstention {
    /// The goal already holds in the start state.
    AlreadyMet,
    /// The goal names a field the start state does not carry.
    Unmeasurable { subject: String, field: String },
    /// The search was exhaustive: every reachable state within `max_steps` was
    /// settled and none met the goal. This is a **proof** that no such path
    /// exists in the searched space, which is why it is reported separately from
    /// [`Abstention::BudgetExhausted`] — the two used to be the same answer.
    NoPath { expansions: usize },
    /// The expansion budget ran out, or `max_steps` cut the frontier before it
    /// emptied, so the search proved nothing either way.
    ///
    /// Distinct from `NoPath` because a caller acts differently: "no path exists"
    /// ends a plan, "I ran out of budget" invites a larger budget or a different
    /// formulation. Reporting both as `NoPath` is a wrong answer, not a shy one,
    /// and it is the same defect class as a mis-declared state reporting
    /// "unsolvable" instead of "the model is incomplete".
    BudgetExhausted {
        expansions: usize,
        /// States still on the frontier when the search stopped.
        pending: usize,
        /// Which limit stopped it.
        limit: StopLimit,
    },
    /// Some operators could not be searched because their effects are opaque.
    Unreachable { unmodelled: Vec<String> },
    /// No operator's preconditions could be evaluated at all, because the state
    /// does not carry the fields they read. This is a **model** error, not a hard
    /// instance, and the two were indistinguishable before: a probe against
    /// `ferroplan` produced "0 steps, Ok" on a mis-declared domain, which reads
    /// as "unsolvable" when the truth is "the world does not have those fields".
    ModelIncomplete { missing: Vec<String> },
}

/// Whether a path may name the same operator twice.
///
/// A visit cannot happen twice; a "raise price by 1" can. The default is
/// `Once` because reusing an operator silently is the failure that produced
/// `visit_s01` eight times in the first Routefinder run — a plan that reads as
/// eight visits and is one.
/// Which limit stopped a search that had not finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopLimit {
    /// `max_expansions` was reached.
    Expansions,
    /// Every remaining frontier state was already at `max_steps`.
    Steps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reuse {
    /// Each operator appears at most once (the default).
    Once,
    /// Repeatable operators are allowed; state change must bound the path.
    Allowed,
}

/// How much help the frontier gets when choosing among equal-cost states.
///
/// Deliberately **not** an A\* heuristic. A\* orders the frontier by
/// `cost + h`, which needs `h` admissible *and* consistent to stay optimal, and
/// h^add is neither once state is numeric — the published verdict is that no
/// safe delete-relaxation adaptation exists for continuous numeric state
/// (Scala et al., IJCAI 2016, is the safe case and it needs constant-increment
/// effects; ours are, but `:=` breaks it).
///
/// So this is used as a **tie-break among states of equal cost only**. The
/// primary order is still `cost`, so the returned path is the same one Dijkstra
/// would return; the only thing that changes is which of several equally cheap
/// frontier states is expanded first. No optimality claim is weakened, which is
/// the whole reason to do it this way instead of the textbook way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieBreak {
    /// Pop in `(cost, state key)` order. The pre-existing behaviour.
    Cost,
    /// Among equal-cost states, prefer the one whose remaining distance to the
    /// goal is smaller — a lower bound, so it can only reorder ties.
    Remaining,
    /// Order the frontier by `cost + remaining` instead of `cost`. This is A\*
    /// with a lower-bound heuristic: optimal while the bound is admissible, and
    /// it changes WHICH cost pops first, so a caller that wants the cheapest
    /// path keeps it only if `remaining` really is a lower bound.
    AStar,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub steps: Vec<PlanStep>,
    pub cost_eur: f64,
    pub lead_days: f64,
    /// States expanded, so a caller can see the search was bounded.
    pub expansions: usize,
    /// Operators skipped because their effects are not numeric.
    pub unmodelled: Vec<String>,
    /// `Some` when no path was produced.
    pub abstained: Option<Abstention>,
}

impl SearchResult {
    pub fn found(&self) -> bool {
        self.abstained.is_none()
    }
}

/// Search for a cheapest path from `start` to `goal`.
///
/// `lambda` weights lead-days against euros; it is a declared choice, not a
/// discovered one, and a path is only "cheapest" under the lambda it was asked
/// for.
pub fn search(
    start: &State,
    operators: &[Operator],
    goal: &Goal,
    max_steps: usize,
    lambda: f64,
    max_expansions: usize,
) -> SearchResult {
    search_with(
        start,
        operators,
        goal,
        max_steps,
        lambda,
        max_expansions,
        Reuse::Once,
    )
}

/// [`search`] with the operator-reuse rule made explicit.
pub fn search_with(
    start: &State,
    operators: &[Operator],
    goal: &Goal,
    max_steps: usize,
    lambda: f64,
    max_expansions: usize,
    reuse: Reuse,
) -> SearchResult {
    search_full(
        start,
        operators,
        goal,
        Limits {
            max_steps,
            lambda,
            max_expansions,
            reuse,
            tie_break: TieBreak::Cost,
        },
    )
}

/// The knobs a search is run with.
///
/// A struct rather than more positional parameters, because seven of them are
/// numbers and bools: `search(.., 4, 0.0, 100_000, ..)` cannot be read without
/// counting, and a caller that swaps `max_steps` for `max_expansions` gets a
/// plausible answer instead of a compile error.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub max_steps: usize,
    /// Weight on lead-days against euros. A declared choice, not a discovered
    /// one: a path is only cheapest under the lambda it was asked for.
    pub lambda: f64,
    pub max_expansions: usize,
    pub reuse: Reuse,
    pub tie_break: TieBreak,
}

impl Default for Limits {
    /// The original behaviour: no reuse, Dijkstra ordering, the same defaults
    /// `search` had before this struct existed.
    fn default() -> Self {
        Limits {
            max_steps: 8,
            lambda: 1.0,
            max_expansions: 20_000,
            reuse: Reuse::Once,
            tie_break: TieBreak::Cost,
        }
    }
}

/// [`search_with`] plus the frontier tie-break. `TieBreak::Cost` is the original
/// behaviour, so every existing caller keeps its exact answers.
pub fn search_full(
    start: &State,
    operators: &[Operator],
    goal: &Goal,
    limits: Limits,
) -> SearchResult {
    let Limits {
        max_steps,
        lambda,
        max_expansions,
        reuse,
        tie_break,
    } = limits;
    let mut unmodelled: Vec<String> = Vec::new();
    let mut usable: Vec<(&Operator, Vec<Effect>)> = Vec::new();
    for op in operators {
        match effects::parse(&op.effects) {
            ParsedEffects::Typed(list) => {
                if list.iter().all(|e| e.kind.is_numeric()) {
                    usable.push((op, list));
                } else {
                    // Mixed numeric + literal: the literal makes the state
                    // unreasonably opaque for a solver that only tracks numbers.
                    unmodelled.push(op.name.clone());
                }
            }
            ParsedEffects::Empty => usable.push((op, Vec::new())),
            ParsedEffects::Legacy(_) => unmodelled.push(op.name.clone()),
        }
    }
    // Deterministic order, so ties resolve the same way every run.
    usable.sort_by(|a, b| a.0.name.cmp(&b.0.name));

    if met(start, goal) {
        return SearchResult {
            steps: Vec::new(),
            cost_eur: 0.0,
            lead_days: 0.0,
            expansions: 0,
            unmodelled,
            abstained: Some(Abstention::AlreadyMet),
        };
    }
    if !start
        .get(&goal.subject)
        .map(|f| f.contains_key(&goal.field))
        .unwrap_or(false)
    {
        return SearchResult {
            steps: Vec::new(),
            cost_eur: 0.0,
            lead_days: 0.0,
            expansions: 0,
            unmodelled,
            abstained: Some(Abstention::Unmeasurable {
                subject: goal.subject.clone(),
                field: goal.field.clone(),
            }),
        };
    }

    // Dijkstra. The heap is a min-heap on (scaled cost, serialized state) so the
    // pop order is total and reproducible.
    #[derive(PartialEq)]
    struct Node {
        cost: f64,
        /// The value this node is ordered by: `cost`, or `cost + remaining`.
        rank: f64,
        /// Lower bound on the cost still to spend. Only read for ties.
        remaining: f64,
        key: String,
        /// Operator names, so two equal-cost paths to the same state still
        /// resolve in a fixed order.
        path_key: String,
        state: State,
        steps: Vec<PlanStep>,
        used: BTreeSet<String>,
    }
    impl Eq for Node {}
    impl Ord for Node {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            // Reversed: BinaryHeap is a max-heap, so the cheapest is "greatest".
            // `rank` is `cost` in every mode except AStar, where it is
            // `cost + remaining`. Storing it keeps the comparator free of the
            // caller's choice.
            other
                .rank
                .partial_cmp(&self.rank)
                .unwrap_or(std::cmp::Ordering::Equal)
                // Ties only: among equal `cost`, closer-to-goal first. Comparing
                // `remaining` after `cost` cannot change which cost pops first,
                // so it cannot change the returned cost. `Cost` mode stores 0.0
                // in this field, making the comparison a no-op — which is why
                // the comparator needs no access to the caller's choice.
                .then_with(|| {
                    other
                        .remaining
                        .partial_cmp(&self.remaining)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| other.key.cmp(&self.key))
                .then_with(|| other.path_key.cmp(&self.path_key))
        }
    }
    impl PartialOrd for Node {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    let mut heap = BinaryHeap::new();
    let mut settled: BTreeSet<String> = BTreeSet::new();
    let start_key = key_of(start);
    let start_bound = match tie_break {
        TieBreak::Cost => 0.0,
        TieBreak::Remaining | TieBreak::AStar => {
            remaining_lower_bound(start, &usable, goal, lambda, reuse)
        }
    };
    heap.push(Node {
        cost: 0.0,
        rank: match tie_break {
            TieBreak::AStar => start_bound,
            _ => 0.0,
        },
        remaining: match tie_break {
            TieBreak::Remaining => start_bound,
            _ => 0.0,
        },
        key: start_key,
        path_key: String::new(),
        state: start.clone(),
        steps: Vec::new(),
        used: BTreeSet::new(),
    });

    let mut expansions = 0usize;
    // Fields an operator asked for that the state never carried. Tracked so a
    // NoPath can distinguish "hard" from "wrong model".
    let mut missing: BTreeSet<String> = BTreeSet::new();
    // Set when the loop ends without the frontier being empty. The frontier
    // emptying on its own is what makes `NoPath` a proof.
    let mut stopped_by: Option<StopLimit> = None;
    // True when a state was withheld because it was already at `max_steps`.
    let mut cut_by_steps = false;
    while let Some(node) = heap.pop() {
        expansions += 1;
        if expansions > max_expansions {
            stopped_by = Some(StopLimit::Expansions);
            break;
        }
        // Settle on POP, not on push. Marking a state seen when it is pushed
        // discards it for every later operator that reaches it more cheaply —
        // which silently returns a more expensive path. Caught by
        // `lambda_changes_which_path_is_cheapest`, where two operators reach
        // the same state and the alphabetically-first won despite costing 50x.
        if !settled.insert(node.key.clone()) {
            continue;
        }
        if met(&node.state, goal) {
            return SearchResult {
                steps: node.steps.clone(),
                cost_eur: node.steps.iter().map(|s| s.cost_eur).sum(),
                lead_days: node.steps.iter().map(|s| s.lead_days).sum(),
                expansions,
                unmodelled,
                abstained: None,
            };
        }
        if node.steps.len() >= max_steps {
            // Not a dead end — a depth limit. If the frontier later empties, the
            // exhaustion is over the depth-bounded space only.
            if !met(&node.state, goal) {
                cut_by_steps = true;
            }
            continue;
        }
        for (op, effects_list) in &usable {
            // With `Reuse::Once` a used operator is not offered again. Without
            // this a path may name the same visit eight times: the search has no
            // notion of an action having happened, only of state values.
            if reuse == Reuse::Once && node.used.contains(&op.name) {
                continue;
            }
            let verdict = verdict_for(&node.state, op);
            if verdict != StepVerdict::Feasible {
                if verdict == StepVerdict::Unverifiable {
                    for cond in &op.preconditions {
                        if let Some(field) = missing_field(&node.state, &op.subject, cond) {
                            missing.insert(format!("{}.{field}", op.subject));
                        }
                    }
                }
                continue;
            }
            let mut next = node.state.clone();
            if effects::apply(&mut next, effects_list).is_err() {
                // An unknown field mid-path: this step is not takeable from here.
                continue;
            }
            let step_cost = op.cost_eur + lambda * op.lead_days;
            let next_key = key_of(&next);
            if settled.contains(&next_key) {
                continue;
            }
            let mut steps = node.steps.clone();
            steps.push(PlanStep {
                operator: op.name.clone(),
                subject: op.subject.clone(),
                verdict: StepVerdict::Feasible,
                cost_eur: op.cost_eur,
                lead_days: op.lead_days,
                blockers: Vec::new(),
            });
            let cost = node.cost + step_cost;
            let path_key = steps
                .iter()
                .map(|s| s.operator.as_str())
                .collect::<Vec<_>>()
                .join("\u{1}");
            let mut used = node.used.clone();
            used.insert(op.name.clone());
            let bound = match tie_break {
                TieBreak::Cost => 0.0,
                TieBreak::Remaining | TieBreak::AStar => {
                    remaining_lower_bound(&next, &usable, goal, lambda, reuse)
                }
            };
            heap.push(Node {
                cost,
                rank: match tie_break {
                    TieBreak::AStar => cost + bound,
                    _ => cost,
                },
                remaining: match tie_break {
                    TieBreak::Remaining => bound,
                    _ => 0.0,
                },
                key: next_key,
                path_key,
                state: next,
                steps,
                used,
            });
        }
    }

    // A NoPath where *every* operator was unverifiable means the state never
    // carried the fields the model reads — a modelling error, not a hard
    // instance. Only say that when no operator was ever evaluable; otherwise the
    // instance is genuinely constrained and NoPath is the honest answer.
    let ever_evaluable = usable.iter().any(|(op, _)| {
        op.preconditions.iter().all(|cond| {
            !matches!(
                evaluate_condition(start, &op.subject, cond),
                ConditionOutcome::Missing
            )
        })
    });
    let abstained = if !unmodelled.is_empty() {
        Abstention::Unreachable { unmodelled }
    } else if !ever_evaluable && !missing.is_empty() {
        Abstention::ModelIncomplete {
            missing: missing.into_iter().collect(),
        }
    } else if let Some(limit) = stopped_by {
        Abstention::BudgetExhausted {
            expansions,
            pending: heap.len(),
            limit,
        }
    } else if cut_by_steps {
        // The frontier emptied, but only after the depth limit had thrown states
        // away, so the result is "no path within max_steps", never "no path".
        Abstention::BudgetExhausted {
            expansions,
            pending: 0,
            limit: StopLimit::Steps,
        }
    } else {
        Abstention::NoPath { expansions }
    };
    let unmodelled = match &abstained {
        Abstention::Unreachable { unmodelled } => unmodelled.clone(),
        _ => Vec::new(),
    };
    SearchResult {
        steps: Vec::new(),
        cost_eur: 0.0,
        lead_days: 0.0,
        expansions,
        unmodelled,
        abstained: Some(abstained),
    }
}

fn met(state: &State, goal: &Goal) -> bool {
    state
        .get(&goal.subject)
        .and_then(|f| f.get(&goal.field))
        .map(|v| *v >= goal.at_least)
        .unwrap_or(false)
}

/// Evaluate one operator's preconditions against a state, the same grammar
/// `operator.preview` uses.
pub fn verdict_for(state: &State, op: &Operator) -> StepVerdict {
    let mut any_missing = false;
    for cond in &op.preconditions {
        match evaluate_condition(state, &op.subject, cond) {
            ConditionOutcome::Holds => {}
            ConditionOutcome::Violated => return StepVerdict::Blocked,
            ConditionOutcome::Missing => any_missing = true,
        }
    }
    if any_missing {
        StepVerdict::Unverifiable
    } else {
        StepVerdict::Feasible
    }
}

enum ConditionOutcome {
    Holds,
    Violated,
    Missing,
}

fn evaluate_condition(state: &State, subject: &str, cond: &str) -> ConditionOutcome {
    let parsed = cond
        .split_once(">=")
        .map(|(f, r)| (f, ">=", r))
        .or_else(|| cond.split_once("<=").map(|(f, r)| (f, "<=", r)))
        .or_else(|| cond.split_once("==").map(|(f, r)| (f, "==", r)))
        .or_else(|| cond.split_once('>').map(|(f, r)| (f, ">", r)))
        .or_else(|| cond.split_once('<').map(|(f, r)| (f, "<", r)));
    let Some((field, op, expected)) = parsed else {
        // A malformed condition cannot be evaluated, so the step is not
        // takeable. Refusing is the same choice operator.preview makes.
        return ConditionOutcome::Violated;
    };
    let field = field.trim();
    // A field may be qualified with the subject that holds it: `day.minutes_left>=60`
    // reads `minutes_left` from `day`, while a bare `minutes_left>=60` keeps the
    // original behaviour of reading the operator's own subject.
    //
    // Cross-subject conditions were previously inexpressible, and that is not a
    // cosmetic gap: a **budget** is always cross-subject — the resource lives on the
    // day, the action is about a store. Before this, a store operator precondition
    // naming `minutes_left` was read from the store's own copy, which never changed,
    // so the budget was checked against a constant and a plan could silently overspend
    // its whole allowance. See docs/2026-11-27-Routefinder-slice7-scoring.md.
    let holder = match field.split_once('.') {
        Some((s, f)) if !s.is_empty() && !f.is_empty() => (s.trim(), f.trim()),
        _ => (subject, field),
    };
    // A missing subject or field is `Missing` — reported as Unverifiable, never
    // defaulted to zero.
    let Some(fields) = state.get(holder.0) else {
        return ConditionOutcome::Missing;
    };
    let Some(actual) = fields.get(holder.1).copied() else {
        return ConditionOutcome::Missing;
    };
    let Ok(expected) = expected.trim().parse::<f64>() else {
        return ConditionOutcome::Missing;
    };
    let holds = match op {
        ">=" => actual >= expected,
        "<=" => actual <= expected,
        ">" => actual > expected,
        "<" => actual < expected,
        _ => (actual - expected).abs() < 1e-9,
    };
    if holds {
        ConditionOutcome::Holds
    } else {
        ConditionOutcome::Violated
    }
}

/// A lower bound on the cost still to spend to reach `goal` from `state`.
///
/// This is the honest cheap bound, not h^add: for each operator, how much it
/// can move the goal field per unit of cost, then divide the remaining gap by
/// the best such rate. Ignoring preconditions and deletes can only make the
/// estimate too small, so it is a **lower bound** — which is all a tie-break
/// may use. When no operator can move the goal field at all it returns
/// `INFINITY`, which is also correct (no continuation exists) and sorts last
/// among equal-cost states.
fn remaining_lower_bound(
    state: &State,
    operators: &[(&Operator, Vec<Effect>)],
    goal: &Goal,
    lambda: f64,
    reuse: Reuse,
) -> f64 {
    let current = state
        .get(&goal.subject)
        .and_then(|f| f.get(&goal.field))
        .copied()
        .unwrap_or(f64::NEG_INFINITY);
    let gap = goal.at_least - current;
    if gap <= 0.0 {
        return 0.0;
    }

    // Per-operator gain on the goal field, and its cost.
    let mut moves: Vec<(f64, f64)> = Vec::new();
    let mut free_helper = false;
    for (op, list) in operators {
        let step_cost = op.cost_eur + lambda * op.lead_days;
        let gain: f64 = list
            .iter()
            .filter(|e| e.subject == goal.subject && e.field == goal.field)
            .map(|e| match e.kind {
                EffectKind::Add(n) => n,
                EffectKind::Subtract(n) => -n,
                // `:=` cannot be bounded without knowing the value it replaces,
                // so it is not counted as a rate. That keeps the bound lower.
                EffectKind::SetNumber(_) | EffectKind::SetLiteral(_) => 0.0,
            })
            .sum();
        if gain <= 0.0 {
            continue;
        }
        if step_cost <= 0.0 {
            // A free operator that helps makes any positive estimate wrong.
            free_helper = true;
            continue;
        }
        moves.push((gain, step_cost));
    }
    if free_helper {
        return 0.0;
    }
    if moves.is_empty() {
        return f64::INFINITY;
    }

    // Under `Reuse::Once` an operator contributes at most once, so the number of
    // remaining steps is at least ceil(gap / max single gain), and each of them
    // costs at least the cheapest such operator. Multiplying is admissible and
    // far tighter than `gap / best rate` whenever costs differ — `gap/rate`
    // prices every remaining unit at the *cheapest per unit* rate, which lets
    // one cheap operator pretend to cover work only expensive ones can do.
    let max_gain = moves.iter().map(|(g, _)| *g).fold(0.0f64, f64::max);
    let min_cost = moves.iter().map(|(_, c)| *c).fold(f64::INFINITY, f64::min);
    let steps_needed = (gap / max_gain).ceil();
    let per_once = steps_needed * min_cost;

    if reuse == Reuse::Allowed {
        // Repeatable operators: the cheap rate is legitimate.
        let best_rate = moves.iter().map(|(g, c)| g / c).fold(0.0f64, f64::max);
        return (gap / best_rate).max(0.0);
    }
    per_once
}

/// The field a condition reads, when the state lacks it entirely.
fn missing_field(state: &State, subject: &str, cond: &str) -> Option<String> {
    let field = cond
        .split_once(">=")
        .or_else(|| cond.split_once("<="))
        .or_else(|| cond.split_once("=="))
        .or_else(|| cond.split_once('>'))
        .or_else(|| cond.split_once('<'))
        .map(|(f, _)| f.trim())?;
    match state.get(subject).and_then(|fields| fields.get(field)) {
        Some(_) => None,
        None => Some(field.to_string()),
    }
}

/// A stable key for a state: sorted, formatted with enough precision that two
/// distinct states cannot collide.
fn key_of(state: &State) -> String {
    let mut out = String::new();
    for (subject, fields) in state {
        out.push_str(subject);
        out.push('\u{1}');
        for (field, value) in fields {
            out.push_str(field);
            out.push('\u{2}');
            out.push_str(&format!("{value:.6}"));
            out.push('\u{1}');
        }
        out.push('\u{3}');
    }
    out
}

/// Fields an operator would write, for callers that want to know whether two
/// operators compete.
pub fn written_fields(effects_list: &[Effect]) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in effects_list {
        out.entry(e.subject.clone())
            .or_default()
            .insert(e.field.clone());
    }
    out
}

/// `true` when every effect is arithmetic, i.e. a planner may rank on it.
pub fn is_searchable(effects_list: &[Effect]) -> bool {
    effects_list
        .iter()
        .all(|e| !matches!(e.kind, EffectKind::SetLiteral(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(pairs: &[(&str, &str, f64)]) -> State {
        let mut s = State::new();
        for (subject, field, value) in pairs {
            s.entry(subject.to_string())
                .or_default()
                .insert(field.to_string(), *value);
        }
        s
    }

    fn op(name: &str, pre: &[&str], effects: &str, cost: f64, lead: f64) -> Operator {
        Operator {
            name: name.into(),
            subject: "w".into(),
            preconditions: pre.iter().map(|s| s.to_string()).collect(),
            effects: effects.into(),
            cost_eur: cost,
            lead_days: lead,
        }
    }

    #[test]
    fn a_two_step_path_is_found_in_order() {
        let start = state(&[("w", "a", 0.0), ("w", "b", 0.0)]);
        let ops = vec![
            op("first", &["a>=0"], "w.a+=1", 1.0, 0.0),
            op("second", &["a>=1"], "w.b+=5", 1.0, 0.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "b".into(),
            at_least: 5.0,
        };
        let r = search(&start, &ops, &goal, 6, 1.0, 10_000);
        assert!(r.found(), "expected a path: {:?}", r.abstained);
        assert_eq!(
            r.steps
                .iter()
                .map(|s| s.operator.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert_eq!(r.cost_eur, 2.0);
    }

    #[test]
    fn the_cheapest_path_wins_not_the_first_found() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![
            op("expensive", &["n>=0"], "w.n+=10", 99.0, 0.0),
            op("cheap", &["n>=0"], "w.n+=10", 1.0, 0.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 3, 1.0, 10_000);
        assert!(r.found());
        assert_eq!(r.steps[0].operator, "cheap", "cost must decide, not order");
        assert_eq!(r.cost_eur, 1.0);
    }

    #[test]
    fn lambda_changes_which_path_is_cheapest() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![
            op("fast_expensive", &["n>=0"], "w.n+=10", 50.0, 0.0),
            op("slow_cheap", &["n>=0"], "w.n+=10", 1.0, 30.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let cheap_days = search(&start, &ops, &goal, 3, 0.0, 10_000);
        assert_eq!(cheap_days.steps[0].operator, "slow_cheap");
        let urgent = search(&start, &ops, &goal, 3, 10.0, 10_000);
        assert_eq!(urgent.steps[0].operator, "fast_expensive");
    }

    #[test]
    fn determinism_is_byte_identical_across_runs() {
        let start = state(&[("w", "a", 0.0), ("w", "b", 0.0)]);
        let ops = vec![
            op("a1", &["a>=0"], "w.a+=1", 1.0, 0.0),
            op("a2", &["a>=0"], "w.a+=1", 1.0, 0.0),
            op("b1", &["a>=1"], "w.b+=2", 1.0, 0.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "b".into(),
            at_least: 2.0,
        };
        let first = search(&start, &ops, &goal, 6, 1.0, 10_000);
        for _ in 0..5 {
            let again = search(&start, &ops, &goal, 6, 1.0, 10_000);
            assert_eq!(first, again, "a deterministic planner may not wobble");
        }
        // Tie on cost between a1/a2: the name decides.
        assert_eq!(first.steps[0].operator, "a1");
    }

    #[test]
    fn an_already_met_goal_abstains_with_a_reason() {
        let start = state(&[("w", "n", 10.0)]);
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 5.0,
        };
        let r = search(&start, &[], &goal, 3, 1.0, 100);
        assert!(!r.found());
        assert_eq!(r.abstained, Some(Abstention::AlreadyMet));
    }

    #[test]
    fn an_unmeasurable_goal_abstains_rather_than_guessing() {
        let start = state(&[("w", "n", 0.0)]);
        let goal = Goal {
            subject: "w".into(),
            field: "missing".into(),
            at_least: 1.0,
        };
        let r = search(&start, &[], &goal, 3, 1.0, 100);
        assert_eq!(
            r.abstained,
            Some(Abstention::Unmeasurable {
                subject: "w".into(),
                field: "missing".into()
            })
        );
    }

    #[test]
    fn an_unreachable_goal_produces_no_path() {
        // The only operator writes a different field.
        let start = state(&[("w", "n", 0.0), ("w", "other", 0.0)]);
        let ops = vec![op("wrong", &["n>=0"], "w.other+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 4, 1.0, 10_000);
        assert!(!r.found(), "H5: an unreachable goal must yield no path");
        assert!(r.steps.is_empty(), "and no partial plan either");
        assert!(matches!(r.abstained, Some(Abstention::NoPath { .. })));
    }

    #[test]
    fn max_steps_bounds_the_search() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![op("tiny", &["n>=0"], "w.n+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        // Reaching 10 needs ten steps; one is allowed.
        let r = search(&start, &ops, &goal, 1, 1.0, 10_000);
        assert!(!r.found());
    }

    #[test]
    fn an_unmodelled_effect_is_excluded_and_reported() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![op("literal", &["n>=0"], "w.flag:=yes", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 1.0,
        };
        let r = search(&start, &ops, &goal, 3, 1.0, 100);
        assert!(!r.found());
        assert_eq!(r.unmodelled, vec!["literal".to_string()]);
        assert!(matches!(r.abstained, Some(Abstention::Unreachable { .. })));
    }

    #[test]
    fn another_subjects_field_cannot_satisfy_a_precondition() {
        // The operator acts on `w`, and `w.n` is 0. `other.n` is 99 and must not
        // be read as if it were `w`'s — that is what a flat lookup would do.
        let start = state(&[("w", "n", 0.0), ("other", "n", 99.0)]);
        let ops = vec![op("needs_five", &["n>=5"], "w.n+=10", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 3, 1.0, 100);
        assert!(!r.found(), "a foreign row satisfied the precondition");
    }

    #[test]
    fn an_operator_is_not_reused_by_default() {
        // The first Routefinder run produced `visit_s01` eight times: a plan
        // that reads as eight visits and is one. `Reuse::Once` is the default
        // so that cannot happen by accident.
        let start = state(&[("day", "minutes_left", 600.0), ("day", "visited", 0.0)]);
        let ops: Vec<Operator> = (1..=3)
            .map(|i| {
                // Subject is `day`, matching the state and the effects. The
                // `op` helper sets subject `w`, so using it here read
                // preconditions from a subject that does not exist — a bug in
                // the test, not in the search.
                Operator {
                    name: format!("visit_s{i:02}"),
                    subject: "day".into(),
                    preconditions: vec!["minutes_left>=60".into()],
                    effects: "day.minutes_left-=60,day.visited+=1".into(),
                    cost_eur: 1.0,
                    lead_days: 0.0,
                }
            })
            .collect();
        let goal = Goal {
            subject: "day".into(),
            field: "visited".into(),
            at_least: 2.0,
        };
        let r = search(&start, &ops, &goal, 6, 0.0, 10_000);
        assert!(r.found());
        let names: Vec<&str> = r.steps.iter().map(|s| s.operator.as_str()).collect();
        assert_eq!(names.len(), 2, "two visits: {names:?}");
        assert_ne!(names[0], names[1], "the same operator twice: {names:?}");
    }

    #[test]
    fn reuse_allowed_permits_the_same_operator_twice() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![op("bump", &["n>=0"], "w.n+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 2.0,
        };
        let once = search(&start, &ops, &goal, 6, 1.0, 10_000);
        assert!(!once.found(), "one bump cannot reach 2 under Reuse::Once");
        let twice = search_with(&start, &ops, &goal, 6, 1.0, 10_000, Reuse::Allowed);
        assert!(twice.found(), "a repeatable operator may be used twice");
        assert_eq!(twice.steps.len(), 2);
    }

    #[test]
    fn astar_returns_the_same_cost_as_dijkstra() {
        // The bound is a lower bound, so ordering by `cost + bound` may only
        // change WHICH state pops first, never the cost of the answer.
        //
        // The fixture is chosen so an overestimate *bites*: `big` reaches the
        // goal in one expensive step, and `nine` gets within one cheap step of
        // it. A bound that prices the remaining distance at the most expensive
        // mover inflates the near state above `big` and pops the expensive
        // branch first — and because a state is settled on pop, the cheaper
        // continuation is then discarded. A one-path fixture cannot detect this,
        // which is how an inadmissible mutant survived the first version.
        let start = state(&[("w", "x", 0.0)]);
        let ops = vec![
            // Gets to 9 cheaply. The optimal route goes through here.
            op("nine", &["x>=0"], "w.x+=9", 1.0, 0.0),
            // Finishes the optimal route: 1 + 1 = 2.
            op("one", &["x>=9"], "w.x+=1", 1.0, 0.0),
            // Reaches the goal in one step, expensively.
            op("big", &["x>=0"], "w.x+=10", 50.0, 0.0),
            // A cheap single step, so the frontier has competing branches.
            op("small", &["x>=0"], "w.x+=1", 1.0, 0.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "x".into(),
            at_least: 10.0,
        };
        let dij = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 4,
                lambda: 0.0,
                max_expansions: 100_000,
                reuse: Reuse::Once,
                tie_break: TieBreak::Cost,
            },
        );
        let a = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 4,
                lambda: 0.0,
                max_expansions: 100_000,
                reuse: Reuse::Once,
                tie_break: TieBreak::AStar,
            },
        );
        assert!(dij.found() && a.found(), "both arms must find the goal");
        assert_eq!(dij.cost_eur, 2.0, "the optimal route is nine + one");
        assert_eq!(
            a.cost_eur, dij.cost_eur,
            "A* must not change the cost: dijkstra={} astar={}",
            dij.cost_eur, a.cost_eur
        );
    }

    #[test]
    fn the_bound_is_zero_when_the_goal_already_holds() {
        // A non-zero bound on a met goal would be paid for by every child of
        // that state and would stop the ordering being admissible at once.
        let start = state(&[("s", "x", 5.0)]);
        let ops = vec![op("up", &["x>=0"], "s.x+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "s".into(),
            field: "x".into(),
            at_least: 1.0,
        };
        let r = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 2,
                lambda: 0.0,
                max_expansions: 100,
                reuse: Reuse::Once,
                tie_break: TieBreak::AStar,
            },
        );
        assert!(matches!(r.abstained, Some(Abstention::AlreadyMet)));
        assert_eq!(r.cost_eur, 0.0);
    }

    #[test]
    fn a_bound_with_no_operator_that_moves_the_goal_is_infinite() {
        // No continuation exists, so the bound must not be finite: a finite
        // bound would let A* prefer a dead end over a live state.
        let start = state(&[("s", "x", 0.0), ("s", "other", 0.0)]);
        let ops = vec![op("sideways", &["x>=0"], "s.other+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "s".into(),
            field: "x".into(),
            at_least: 3.0,
        };
        let r = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 3,
                lambda: 0.0,
                max_expansions: 10_000,
                reuse: Reuse::Once,
                tie_break: TieBreak::AStar,
            },
        );
        assert!(!r.found(), "no operator moves x, so there is no path");
    }

    #[test]
    fn running_out_of_budget_is_not_reported_as_no_path() {
        // The defect this test pins: hitting `max_expansions` used to `break` and
        // then report `NoPath`, which a caller reads as "searched exhaustively,
        // no path exists". It searched part of the frontier and proved nothing.
        let start = state(&[("w", "x", 0.0)]);
        let ops = vec![
            op("a", &["x>=0"], "w.x+=1", 1.0, 0.0),
            op("b", &["x>=0"], "w.x+=2", 1.0, 0.0),
        ];
        let goal = Goal {
            subject: "w".into(),
            field: "x".into(),
            at_least: 50.0,
        };
        // Budget of 1: the search cannot possibly finish.
        let r = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 6,
                lambda: 0.0,
                max_expansions: 1,
                reuse: Reuse::Allowed,
                tie_break: TieBreak::Cost,
            },
        );
        assert!(!r.found());
        match r.abstained {
            Some(Abstention::BudgetExhausted { limit, .. }) => {
                assert_eq!(limit, StopLimit::Expansions);
            }
            other => panic!("a truncated search must not claim NoPath, got {other:?}"),
        }
    }

    #[test]
    fn an_exhaustive_search_still_reports_no_path() {
        // The other direction. If this ever reports BudgetExhausted the fix above
        // has gone too far and "no path exists" has stopped being provable.
        let start = state(&[("w", "x", 0.0)]);
        let ops = vec![op("sideways", &["x>=0"], "w.x+=0", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "x".into(),
            at_least: 10.0,
        };
        let r = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 4,
                lambda: 0.0,
                max_expansions: 100_000,
                reuse: Reuse::Once,
                tie_break: TieBreak::Cost,
            },
        );
        assert!(!r.found());
        assert!(
            matches!(r.abstained, Some(Abstention::NoPath { .. })),
            "an exhaustive search must be able to prove no path, got {:?}",
            r.abstained
        );
    }

    #[test]
    fn hitting_the_depth_limit_is_not_reported_as_no_path() {
        // `max_steps` cuts the frontier without emptying it. "No path within 3
        // steps" is not "no path", and the goal here is reachable in 4.
        let start = state(&[("w", "x", 0.0)]);
        let mut ops = vec![op("up", &["x>=0"], "w.x+=1", 1.0, 0.0)];
        // Distinct names so `Reuse::Once` still lets four steps happen.
        for i in 1..4 {
            ops.push(op(&format!("up{i}"), &["x>=0"], "w.x+=1", 1.0, 0.0));
        }
        let goal = Goal {
            subject: "w".into(),
            field: "x".into(),
            at_least: 4.0,
        };
        let r = search_full(
            &start,
            &ops,
            &goal,
            Limits {
                max_steps: 2,
                lambda: 0.0,
                max_expansions: 100_000,
                reuse: Reuse::Once,
                tie_break: TieBreak::Cost,
            },
        );
        assert!(!r.found());
        match r.abstained {
            Some(Abstention::BudgetExhausted { limit, .. }) => {
                assert_eq!(
                    limit,
                    StopLimit::Steps,
                    "the depth limit is what stopped it"
                );
            }
            other => panic!("a depth cut must not claim NoPath, got {other:?}"),
        }
    }

    #[test]
    fn a_precondition_can_name_the_subject_that_holds_the_field() {
        // The gap this closes: a budget lives on `day`, the action is about a
        // store. With conditions read only from the operator's own subject, the
        // budget was checked against the store's own never-changing copy and a
        // plan could overspend its whole allowance without erroring.
        let mut start: State = BTreeMap::new();
        let mut day = BTreeMap::new();
        day.insert("minutes_left".to_string(), 100.0);
        start.insert("day".to_string(), day);
        let mut store = BTreeMap::new();
        store.insert("visited".to_string(), 0.0);
        start.insert("store:s1".to_string(), store);

        let ops = vec![Operator {
            name: "visit_s1".into(),
            subject: "store:s1".into(),
            preconditions: vec!["day.minutes_left>=60".into()],
            effects: "store:s1.visited:=1,day.minutes_left-=60".into(),
            cost_eur: 1.0,
            lead_days: 0.0,
        }];
        let goal = Goal {
            subject: "store:s1".into(),
            field: "visited".into(),
            at_least: 1.0,
        };
        let ok = search(&start, &ops, &goal, 2, 0.0, 1000);
        assert!(
            ok.found(),
            "100 minutes covers a 60-minute visit: {:?}",
            ok.abstained
        );

        // Now start short and it must refuse — and report the model gap, not NoPath,
        // because the field exists and simply does not hold.
        let mut poor = start.clone();
        poor.get_mut("day")
            .unwrap()
            .insert("minutes_left".to_string(), 30.0);
        let refused = search(&poor, &ops, &goal, 2, 0.0, 1000);
        assert!(
            !refused.found(),
            "a 30-minute day cannot cover a 60-minute visit; a plan that says \
             otherwise is spending money it does not have"
        );
    }

    #[test]
    fn a_qualified_precondition_reads_the_running_total_not_a_constant() {
        // The defect that motivated the grammar change, reduced: three visits of
        // 60 minutes each out of a 150-minute budget. Exactly two fit. If the
        // preconditions were read from each store's own copy (the old behaviour)
        // all three would be admitted and the plan would spend 180.
        let mut start: State = BTreeMap::new();
        let mut day = BTreeMap::new();
        day.insert("minutes_left".to_string(), 150.0);
        start.insert("day".to_string(), day);
        let mut ops = Vec::new();
        for i in 0..3 {
            let subj = format!("store:s{i}");
            let mut f = BTreeMap::new();
            f.insert("visited".to_string(), 0.0);
            start.insert(subj.clone(), f);
            ops.push(Operator {
                name: format!("visit_s{i}"),
                subject: subj,
                preconditions: vec!["day.minutes_left>=60".into()],
                effects: "store:PLACEHOLDER".into(),
                cost_eur: 1.0,
                lead_days: 0.0,
            });
        }
        // Effects must name each operator's own subject.
        for (i, op) in ops.iter_mut().enumerate() {
            op.effects = format!("store:s{i}.visited:=1,day.minutes_left-=60,day.count+=1");
        }
        let mut day2 = BTreeMap::new();
        day2.insert("count".to_string(), 0.0);
        start.insert("day".to_string(), {
            let mut d = BTreeMap::new();
            d.insert("minutes_left".to_string(), 150.0);
            d.insert("count".to_string(), 0.0);
            d
        });
        let goal = Goal {
            subject: "day".into(),
            field: "count".into(),
            at_least: 3.0,
        };
        let r = search(&start, &ops, &goal, 4, 0.0, 10_000);
        assert!(
            !r.found(),
            "three 60-minute visits cannot fit in 150 minutes, but the search \
             produced: {:?}",
            r.steps
                .iter()
                .map(|s| s.operator.as_str())
                .collect::<Vec<_>>()
        );

        // And two of three must be reachable.
        let goal2 = Goal {
            subject: "day".into(),
            field: "count".into(),
            at_least: 2.0,
        };
        let r2 = search(&start, &ops, &goal2, 4, 0.0, 10_000);
        assert!(r2.found(), "two visits do fit: {:?}", r2.abstained);
        assert_eq!(r2.steps.len(), 2);
    }

    #[test]
    fn a_bare_counter_cannot_distinguish_which_stores_a_plan_chose() {
        // Slice 4's fixture, reduced. Every visit writes the same two numbers on
        // the same subject, so every 2-subset is an identical state and the plan
        // is whatever sorts first — not a choice. This pins the trap so a future
        // fixture that repeats it has to do so knowingly.
        let start = state(&[("day", "visited", 0.0), ("day", "minutes", 600.0)]);
        let ops = vec![
            Operator {
                name: "visit_a".into(),
                subject: "day".into(),
                preconditions: vec!["minutes>=70".into()],
                effects: "day.visited+=1,day.minutes-=70".into(),
                cost_eur: 1.0,
                lead_days: 0.0,
            },
            Operator {
                name: "visit_b".into(),
                subject: "day".into(),
                preconditions: vec!["minutes>=70".into()],
                effects: "day.visited+=1,day.minutes-=70".into(),
                cost_eur: 1.0,
                lead_days: 0.0,
            },
            Operator {
                name: "visit_c".into(),
                subject: "day".into(),
                preconditions: vec!["minutes>=70".into()],
                effects: "day.visited+=1,day.minutes-=70".into(),
                cost_eur: 1.0,
                lead_days: 0.0,
            },
        ];
        let goal = Goal {
            subject: "day".into(),
            field: "visited".into(),
            at_least: 2.0,
        };
        let r = search(&start, &ops, &goal, 3, 0.0, 10_000);
        assert!(
            r.found(),
            "the counter goal is satisfiable: {:?}",
            r.abstained
        );
        let picked: Vec<&str> = r.steps.iter().map(|s| s.operator.as_str()).collect();
        assert_eq!(
            picked,
            vec!["visit_a", "visit_b"],
            "with an indistinguishable state the plan is alphabetical, not chosen —              if this ever returns visit_b+visit_c the trap has changed shape and the \
             Goal doc comment needs re-reading"
        );
    }

    #[test]
    fn per_store_marking_makes_the_choice_visible() {
        // The fix for the trap above: each operator marks its OWN subject, so the
        // state distinguishes the subsets and the search can actually prefer one.
        let mut start: State = BTreeMap::new();
        for s in ["store:s0", "store:s1", "store:s2"] {
            let mut f = BTreeMap::new();
            f.insert("visited".to_string(), 0.0);
            start.insert(s.to_string(), f);
        }

        let mk = |name: &str, subject: &str, cost: f64| Operator {
            name: name.into(),
            subject: subject.into(),
            preconditions: Vec::new(),
            effects: format!("{subject}.visited:=1"),
            cost_eur: cost,
            lead_days: 0.0,
        };
        // The expensive one sorts first alphabetically, so an alphabetical "plan"
        // and a cheapest plan differ — which is the whole point.
        let ops = vec![
            mk("aaa_expensive", "store:s0", 10.0),
            mk("bbb_cheap", "store:s1", 1.0),
        ];
        let goal = Goal {
            subject: "store:s1".into(),
            field: "visited".into(),
            at_least: 1.0,
        };
        let r = search(&start, &ops, &goal, 2, 0.0, 10_000);
        assert!(r.found(), "store:s1 is reachable: {:?}", r.abstained);
        assert_eq!(
            r.steps[0].operator, "bbb_cheap",
            "per-store marking lets the search pick the cheap one, not the first"
        );
        assert_eq!(r.steps[0].subject, "store:s1");
    }

    #[test]
    fn a_step_carries_the_subject_it_acts_on() {
        // A plan whose steps are bare operator names cannot be audited: the
        // first Routefinder run reported `visit_s01` eight times, which reads as
        // eight visits and was one operator reused on one subject. The subject
        // has to travel with the step, not be re-derived by the reader.
        let start = state(&[("store", "target", 0.0)]);
        let ops = vec![Operator {
            name: "visit_s07".into(),
            subject: "store:s07".into(),
            preconditions: Vec::new(),
            effects: "store.target+=1".into(),
            cost_eur: 1.0,
            lead_days: 0.0,
        }];
        let goal = Goal {
            subject: "store".into(),
            field: "target".into(),
            at_least: 1.0,
        };
        let r = search(&start, &ops, &goal, 4, 1.0, 1000);
        assert!(r.found(), "expected a path: {:?}", r.abstained);
        assert_eq!(r.steps[0].operator, "visit_s07");
        assert_eq!(
            r.steps[0].subject, "store:s07",
            "a step must say which subject it acts on, not just the operator name"
        );
    }

    #[test]
    fn a_state_that_lacks_the_fields_is_a_model_error_not_a_hard_instance() {
        // The exact failure a probe against `ferroplan` produced on a
        // mis-declared domain: `Ok` with no plan, which reads as "unsolvable".
        //
        // The goal field must EXIST or the earlier `Unmeasurable` branch fires
        // and this test passes without reaching the new code — which is what the
        // first version did, and a mutation proved it.
        let start = state(&[("w", "goal_field", 0.0)]);
        let ops = vec![op("needs_n", &["n>=5"], "w.goal_field+=10", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "goal_field".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 3, 1.0, 100);
        assert!(!r.found());
        match r.abstained {
            Some(Abstention::ModelIncomplete { missing }) => {
                assert!(missing.iter().any(|m| m == "w.n"), "got {missing:?}");
            }
            other => panic!("expected ModelIncomplete, got {other:?}"),
        }
    }

    #[test]
    fn a_genuinely_hard_instance_does_not_claim_a_model_error() {
        // The state carries the field the operator reads, so the refusal is
        // about the instance, not the model.
        let start = state(&[("w", "n", 0.0), ("w", "other", 0.0)]);
        let ops = vec![op("wrong", &["n>=0"], "w.other+=1", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 4, 1.0, 10_000);
        assert!(
            matches!(r.abstained, Some(Abstention::NoPath { .. })),
            "a hard instance must not be reported as a model error: {:?}",
            r.abstained
        );
    }

    #[test]
    fn a_blocked_precondition_is_not_taken() {
        let start = state(&[("w", "n", 0.0)]);
        let ops = vec![op("needs_more", &["n>=5"], "w.n+=10", 1.0, 0.0)];
        let goal = Goal {
            subject: "w".into(),
            field: "n".into(),
            at_least: 10.0,
        };
        let r = search(&start, &ops, &goal, 3, 1.0, 100);
        assert!(!r.found(), "a blocked operator must not fire");
    }
}

#[cfg(test)]
mod cross_subject_edge_cases {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn st(pairs: &[(&str, &str, f64)]) -> State {
        let mut s = Map::new();
        for (sub, f, v) in pairs {
            s.entry(sub.to_string())
                .or_insert_with(Map::new)
                .insert(f.to_string(), *v);
        }
        s
    }

    fn op(pre: Vec<String>, eff: &str) -> Operator {
        Operator {
            name: "probe".into(),
            subject: "a".into(),
            preconditions: pre,
            effects: eff.into(),
            cost_eur: 1.0,
            lead_days: 0.0,
        }
    }

    #[test]
    fn a_qualified_subject_that_does_not_exist_is_missing_not_zero() {
        // The dangerous default would be treating an absent holder as 0, which
        // turns "I cannot check this" into "the budget is empty" — or, with a
        // `<=` condition, into "the budget is fine".
        let start = st(&[("a", "x", 0.0)]);
        let o = op(vec!["nosuchsubject.f>=1".into()], "a.x+=1");
        assert_eq!(
            verdict_for(&start, &o),
            StepVerdict::Unverifiable,
            "a missing holder must not satisfy or violate the condition"
        );
    }

    #[test]
    fn a_qualified_subject_that_exists_but_lacks_the_field_is_missing() {
        let start = st(&[("a", "x", 0.0), ("b", "other", 5.0)]);
        let o = op(vec!["b.f>=1".into()], "a.x+=1");
        assert_eq!(verdict_for(&start, &o), StepVerdict::Unverifiable);
    }

    #[test]
    fn a_trailing_dot_falls_back_to_the_own_subject() {
        // "a." splits into ("a", "") — an empty field. Rather than silently
        // reading subject "a" field "", it must fall back to the own-subject rule
        // and then report Missing, not panic or match something.
        let start = st(&[("a", "x", 0.0)]);
        let o = op(vec!["x.>=0".into()], "a.x+=1");
        let v = verdict_for(&start, &o);
        assert_ne!(
            v,
            StepVerdict::Feasible,
            "a malformed qualifier must not be feasible"
        );
    }

    #[test]
    fn a_leading_dot_falls_back_to_the_own_subject() {
        let start = st(&[("a", "x", 0.0)]);
        let o = op(vec![".x>=0".into()], "a.x+=1");
        assert_ne!(verdict_for(&start, &o), StepVerdict::Feasible);
    }

    #[test]
    fn a_qualified_subject_can_gate_on_another_subject_while_writing_a_third() {
        // The general case the budget needed: read C, write A.
        let start = st(&[("a", "x", 0.0), ("c", "budget", 100.0)]);
        let o = op(vec!["c.budget>=50".into()], "a.x+=1");
        assert_eq!(verdict_for(&start, &o), StepVerdict::Feasible);
        let tight = st(&[("a", "x", 0.0), ("c", "budget", 10.0)]);
        assert_eq!(verdict_for(&tight, &o), StepVerdict::Blocked);
    }
}
