//! Preemption surface for the reflex tree (Harness P2, preemption half).
//!
//! The reflex module answers "can a verified procedure answer this query without
//! a model?". This file adds the control questions a running agent needs:
//!
//! - **hierarchical selection** — a specific child (exact trigger) beats a
//!   parent (kind-only wildcard trigger), with a deterministic tie-break;
//! - **explicit completion** — a completed procedure is never selected again;
//! - **safe-boundary interruption** — a guarded run stops between steps with a
//!   typed reason, and it can only read: the step executor has no write path;
//! - **retry budgets + cooldown** — a repeatedly failing procedure stops being
//!   selected until the cooldown passes, counted in steps, never in clock time.
//!
//! Nothing here touches the runtime kernel: selection and guarded runs are pure
//! over a [`WorldView`] and an injected step counter.

use crate::reflex::{execute_read, Abstain, Procedure, Query, QueryKind, ReflexTree, WorldView};
use std::collections::BTreeMap;

/// Why a guarded run stopped before its plan finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Interrupt {
    /// The world moved under the run: the procedure's recorded revision no
    /// longer matches. Both revisions are carried, never just "changed".
    WorldRevisionChanged { recorded: u64, current: Option<u64> },
    /// A caller-supplied stop (operator, budget, shutdown).
    External,
}

/// The outcome of a guarded run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardedOutcome {
    Completed { value: String, steps: u32 },
    Interrupted { after_steps: u32, reason: Interrupt },
    Failed { after_steps: u32, reason: Abstain },
}

/// One selection decision. Every decision carries the rule that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    Selected {
        procedure_id: String,
        procedure_version: u32,
        reason: String,
    },
    Escalate {
        why: String,
    },
}

/// Everything selection needs beyond the tree itself.
#[derive(Debug, Clone, Copy)]
pub struct SelectContext {
    /// Monotonic step counter supplied by the caller (no clock in this module).
    pub step: u64,
    /// The world revision the caller is working against.
    pub revision: Option<u64>,
}

/// Selection, completion and retry state kept beside the tree.
#[derive(Debug, Default, Clone)]
pub struct ReflexControl {
    /// procedure id -> the step at which it completed.
    completions: BTreeMap<String, u64>,
    /// procedure id -> consecutive failures.
    failures: BTreeMap<String, u32>,
    /// procedure id -> the step before which selection is refused after failure.
    cooldown_until: BTreeMap<String, u64>,
}

impl ReflexControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_completed(&mut self, procedure_id: impl Into<String>, step: u64) {
        self.completions.insert(procedure_id.into(), step);
    }

    pub fn is_completed(&self, procedure_id: &str) -> Option<u64> {
        self.completions.get(procedure_id).copied()
    }

    pub fn record_failure(&mut self, procedure: &Procedure, ctx: SelectContext) {
        let failures = self.failures.entry(procedure.id.clone()).or_insert(0);
        *failures += 1;
        if *failures >= procedure.retry_budget.max(1) {
            self.cooldown_until.insert(
                procedure.id.clone(),
                ctx.step + u64::from(procedure.cooldown_steps),
            );
        }
    }

    pub fn record_success(&mut self, procedure_id: &str) {
        self.failures.remove(procedure_id);
        self.cooldown_until.remove(procedure_id);
    }

    fn blocked(&self, procedure: &Procedure, ctx: SelectContext) -> Option<String> {
        if let Some(at) = self.completions.get(&procedure.id) {
            return Some(format!("already completed at step {at}"));
        }
        let failures = self.failures.get(&procedure.id).copied().unwrap_or(0);
        if failures >= procedure.retry_budget.max(1) {
            let until = self
                .cooldown_until
                .get(&procedure.id)
                .copied()
                .unwrap_or(u64::MAX);
            if ctx.step < until {
                return Some(format!(
                    "retry budget spent ({failures} failures), cooling down until step {until}"
                ));
            }
        }
        None
    }
}

fn trigger_text(kind: QueryKind, symbol: &str) -> String {
    format!("{kind:?}:{symbol}")
}

/// Pick the procedure that should answer `query`, or escalate with the reason.
///
/// Rules, in order:
/// 1. an exact-trigger child (kind, symbol) beats a parent wildcard (kind, "*");
/// 2. among candidates at the same rung, the deterministic order is
///    (priority desc, version desc, id asc), and the reason names the rule that
///    decided — the first key that actually separated the winner;
/// 3. completed procedures and cooling-down procedures are skipped, with the
///    refusal reason naming which rule excluded them;
/// 4. nothing applicable ⇒ `Escalate` — never a guess.
pub fn select(
    tree: &ReflexTree,
    control: &ReflexControl,
    query: &Query,
    ctx: SelectContext,
) -> Selection {
    let mut skipped: Vec<String> = Vec::new();

    let children: Vec<&Procedure> = tree
        .procedures()
        .filter(|p| p.state.answers())
        .filter(|p| p.trigger == (query.kind, query.symbol.clone()) && p.trigger.1 != "*")
        .collect();
    let parents: Vec<&Procedure> = tree
        .procedures()
        .filter(|p| p.state.answers())
        .filter(|p| p.trigger == (query.kind, "*".to_string()))
        .collect();

    for (rung, candidates) in [("child", children), ("parent", parents)] {
        if candidates.is_empty() {
            continue;
        }
        let mut eligible: Vec<&Procedure> = Vec::new();
        for p in candidates {
            match control.blocked(p, ctx) {
                Some(why) => skipped.push(format!("{}: {why}", p.id)),
                None => eligible.push(p),
            }
        }
        if eligible.is_empty() {
            continue;
        }
        // Deterministic order: priority desc, version desc, id asc. The reason
        // names the first key that actually separated the winner from the rest.
        eligible.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then(b.version.cmp(&a.version))
                .then(a.id.cmp(&b.id))
        });
        let winner = eligible[0];
        let reason = if eligible.len() == 1 {
            format!("{rung}: the only eligible procedure")
        } else {
            let rest = &eligible[1..];
            if rest.iter().any(|p| p.priority != winner.priority) {
                format!(
                    "{rung}: highest priority ({} beats {})",
                    winner.priority, rest[0].priority
                )
            } else if rest.iter().any(|p| p.version != winner.version) {
                format!(
                    "{rung}: newer version (v{} beats v{})",
                    winner.version, rest[0].version
                )
            } else {
                format!(
                    "{rung}: lowest id on a full tie ({} beats {})",
                    winner.id, rest[0].id
                )
            }
        };
        return Selection::Selected {
            procedure_id: winner.id.clone(),
            procedure_version: winner.version,
            reason,
        };
    }

    let why = if skipped.is_empty() {
        format!(
            "nothing verified applies to {}",
            trigger_text(query.kind, &query.symbol)
        )
    } else {
        format!("nothing selectable: {}", skipped.join("; "))
    };
    Selection::Escalate { why }
}

/// Run a plan of read-only actions with interruption checks BETWEEN steps.
///
/// `check(step)` is called before each step and again after the last one; a
/// returned interrupt stops the run and reports how many steps completed. The
/// plan's actions are the read-side actions the reflex module understands — the
/// executor has no write path at all, which is what makes the boundary safe.
pub fn run_guarded(
    plan: &[crate::reflex::Action],
    symbol: &str,
    world: &dyn WorldView,
    check: &mut dyn FnMut(u32) -> Option<Interrupt>,
) -> GuardedOutcome {
    let mut steps: u32 = 0;
    let mut last = String::new();
    for action in plan {
        if let Some(reason) = check(steps) {
            return GuardedOutcome::Interrupted {
                after_steps: steps,
                reason,
            };
        }
        match execute_read(action, symbol, world) {
            Ok(value) => {
                last = value;
                steps += 1;
            }
            Err(reason) => {
                return GuardedOutcome::Failed {
                    after_steps: steps,
                    reason,
                };
            }
        }
    }
    if let Some(reason) = check(steps) {
        return GuardedOutcome::Interrupted {
            after_steps: steps,
            reason,
        };
    }
    GuardedOutcome::Completed { value: last, steps }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reflex::{Action, Case, Expected, ResolutionRecord};
    use std::collections::BTreeMap;

    struct FakeWorld {
        files: BTreeMap<String, String>,
        revision: Option<u64>,
    }

    impl FakeWorld {
        fn new(revision: u64) -> Self {
            let mut files = BTreeMap::new();
            files.insert("alpha".into(), "src/alpha.rs".into());
            files.insert("gamma".into(), "src/gamma.rs".into());
            Self {
                files,
                revision: Some(revision),
            }
        }
    }

    impl WorldView for FakeWorld {
        fn file_for_symbol(&self, symbol: &str) -> Option<String> {
            self.files.get(symbol).cloned()
        }
        fn callers_of(&self, _s: &str) -> Option<Vec<String>> {
            None
        }
        fn revision(&self) -> Option<u64> {
            self.revision
        }
    }

    fn proc_for(symbol: &str, priority: i32, version_hint: u8) -> (Procedure, Vec<Case>) {
        let query = Query::new(QueryKind::ResolveSymbol, symbol);
        let record = ResolutionRecord {
            query: query.clone(),
            value: format!("src/{symbol}.rs"),
            world_revision: Some(7),
            action: Action::ResolveSymbolToFile {
                symbol: symbol.to_string(),
            },
        };
        let mut p = crate::reflex::compile_from_resolution(&record, "trace").expect("compiles");
        p.priority = priority;
        p.id = format!("{symbol}-p{priority}-v{version_hint}");
        let cases = vec![Case {
            query,
            expected: Expected::Value(format!("src/{symbol}.rs")),
        }];
        (p, cases)
    }

    /// The evidence a wildcard promotion needs: one reproduced value, one
    /// precondition-class refusal, neither of them the query the procedure was
    /// derived from (`alpha`).
    fn wildcard_cases() -> Vec<Case> {
        vec![
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "gamma"),
                expected: Expected::Value("src/gamma.rs".into()),
            },
            Case {
                query: Query::new(QueryKind::ResolveSymbol, "absent"),
                expected: Expected::Abstains,
            },
        ]
    }

    fn tree_with(procs: Vec<(Procedure, Vec<Case>)>, world: &FakeWorld) -> ReflexTree {
        let mut tree = ReflexTree::new();
        for (p, cases) in procs {
            tree.promote(p, &cases, world).expect("verifies");
        }
        tree
    }

    fn ctx(step: u64) -> SelectContext {
        SelectContext {
            step,
            revision: Some(7),
        }
    }

    #[test]
    fn a_child_beats_a_parent_and_the_reason_names_the_rung() {
        let world = FakeWorld::new(7);
        let child = proc_for("alpha", 0, 1);
        let mut parent = proc_for("alpha", 0, 1);
        parent.0.trigger = (QueryKind::ResolveSymbol, "*".to_string());
        parent.0.id = "any-symbol-parent".into();
        let tree = tree_with(vec![child, (parent.0, wildcard_cases())], &world);
        let q = Query::new(QueryKind::ResolveSymbol, "alpha");
        match select(&tree, &ReflexControl::new(), &q, ctx(0)) {
            Selection::Selected { reason, .. } => assert!(reason.starts_with("child"), "{reason}"),
            other => panic!("expected child selection, got {other:?}"),
        }
    }

    #[test]
    fn a_parent_answers_when_no_child_matches() {
        let world = FakeWorld::new(7);
        let mut parent = proc_for("alpha", 0, 1);
        parent.0.trigger = (QueryKind::ResolveSymbol, "*".to_string());
        parent.0.id = "any-symbol-parent".into();
        let tree = tree_with(vec![(parent.0, wildcard_cases())], &world);
        let q = Query::new(QueryKind::ResolveSymbol, "beta-not-in-world");
        match select(&tree, &ReflexControl::new(), &q, ctx(0)) {
            Selection::Selected { reason, .. } => assert!(reason.starts_with("parent"), "{reason}"),
            other => panic!("expected parent fallback, got {other:?}"),
        }
    }

    #[test]
    fn ties_break_deterministically_by_priority_then_version_then_id() {
        let world = FakeWorld::new(7);
        // Two children with the same trigger: different priorities.
        let (mut a, ac) = proc_for("alpha", 1, 1);
        a.id = "low-priority".into();
        let (mut b, bc) = proc_for("alpha", 5, 1);
        b.id = "high-priority".into();
        let tree = tree_with(vec![(a, ac), (b, bc)], &world);
        let q = Query::new(QueryKind::ResolveSymbol, "alpha");
        match select(&tree, &ReflexControl::new(), &q, ctx(0)) {
            Selection::Selected {
                procedure_id,
                reason,
                ..
            } => {
                assert_eq!(procedure_id, "high-priority");
                assert!(reason.contains("highest priority"), "{reason}");
            }
            other => panic!("expected selection, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_tree_escalates_and_never_selects() {
        let tree = ReflexTree::new();
        let q = Query::new(QueryKind::ResolveSymbol, "alpha");
        match select(&tree, &ReflexControl::new(), &q, ctx(0)) {
            Selection::Escalate { why } => {
                assert!(why.contains("nothing verified applies"), "{why}")
            }
            other => panic!("expected escalation, got {other:?}"),
        }
    }

    #[test]
    fn a_completed_procedure_is_not_selected_again() {
        let world = FakeWorld::new(7);
        let (p, cases) = proc_for("alpha", 0, 1);
        let id = p.id.clone();
        let tree = tree_with(vec![(p, cases)], &world);
        let mut control = ReflexControl::new();
        control.mark_completed(&id, 4);
        let q = Query::new(QueryKind::ResolveSymbol, "alpha");
        match select(&tree, &control, &q, ctx(5)) {
            Selection::Escalate { why } => {
                assert!(why.contains("already completed at step 4"), "{why}")
            }
            other => panic!("expected escalation on completion, got {other:?}"),
        }
    }

    #[test]
    fn an_interrupt_between_steps_reports_how_many_ran() {
        let world = FakeWorld::new(7);
        let plan = vec![
            Action::ResolveSymbolToFile {
                symbol: "alpha".into(),
            },
            Action::ResolveSymbolToFile {
                symbol: "alpha".into(),
            },
        ];
        let mut check = |step: u32| {
            if step == 1 {
                Some(Interrupt::External)
            } else {
                None
            }
        };
        match run_guarded(&plan, "alpha", &world, &mut check) {
            GuardedOutcome::Interrupted {
                after_steps,
                reason,
            } => {
                assert_eq!(after_steps, 1, "the first step ran, the second did not");
                assert_eq!(reason, Interrupt::External);
            }
            other => panic!("expected interruption, got {other:?}"),
        }
    }

    #[test]
    fn the_retry_budget_blocks_and_the_cooldown_unblocks() {
        let world = FakeWorld::new(7);
        let (mut p, cases) = proc_for("alpha", 0, 1);
        p.retry_budget = 2;
        p.cooldown_steps = 3;
        let tree = tree_with(vec![(p.clone(), cases)], &world);
        let mut control = ReflexControl::new();
        let q = Query::new(QueryKind::ResolveSymbol, "alpha");

        control.record_failure(&p, ctx(10));
        assert!(matches!(
            select(&tree, &control, &q, ctx(11)),
            Selection::Selected { .. }
        ));
        control.record_failure(&p, ctx(12));
        match select(&tree, &control, &q, ctx(13)) {
            Selection::Escalate { why } => assert!(why.contains("cooling down"), "{why}"),
            other => panic!("expected cooldown escalation, got {other:?}"),
        }
        match select(&tree, &control, &q, ctx(16)) {
            Selection::Selected { .. } => {}
            other => panic!("cooldown must expire at step 15: {other:?}"),
        }
    }

    #[test]
    fn a_guarded_run_cannot_write_because_it_has_no_write_path() {
        // The plan only carries read actions; an unsupported action fails the
        // run instead of executing anything — that is the safety property.
        let world = FakeWorld::new(7);
        let plan = vec![Action::Unsupported {
            op: "write_file".into(),
        }];
        let mut check = |_step: u32| None;
        match run_guarded(&plan, "alpha", &world, &mut check) {
            GuardedOutcome::Failed {
                after_steps,
                reason,
            } => {
                assert_eq!(after_steps, 0);
                assert!(format!("{reason:?}").contains("unsupported action"));
            }
            other => panic!("a write action must fail the guarded run, got {other:?}"),
        }
    }
}
