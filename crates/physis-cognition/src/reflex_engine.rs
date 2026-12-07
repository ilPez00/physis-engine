//! Reflex activation: the escalation cascade consults verified reflexes before
//! it spends anything on a model (Harness P1 activation seam).
//!
//! `ReflexEngine` is a Tier-0 [`DecisionEngine`]: it asks the reflex tree the
//! typed question carried by the state, and only answers when a verified
//! procedure solves it AND the solved value is one of the offered candidates.
//! Every abstention returns `Ok(None)` so the cascade escalates exactly as
//! before — the reflex never guesses and never blocks the ladder.
//!
//! Convention at this boundary (the only stringly part, documented): the
//! subject is `state.refs[0]`; the question kind is fixed when the engine is
//! constructed. A state with no refs abstains.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::reflex::control::{select, ReflexControl, SelectContext, Selection};
use crate::reflex::{Abstain, Query, QueryKind, ReflexTree, ReplayOutcome, WorldView};
use crate::{Capability, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State};

/// A cascade engine backed by a reflex tree and a read-only world.
///
/// P0-C2-F1: the engine consults the SAME control layer `select()` uses, so
/// explicit completion and the retry budget/cooldown bind the activation path
/// exactly as they bind selection. A procedure the control layer refuses is
/// never replayed here — the cascade escalates instead. A precondition failure
/// is recorded against the budget, so a repeatedly-failing procedure cools down
/// on the activation path too, not only in `select()`.
pub struct ReflexEngine<W: WorldView + Send + Sync> {
    kind: QueryKind,
    tree: Arc<Mutex<ReflexTree>>,
    world: Arc<W>,
    control: Arc<Mutex<ReflexControl>>,
    step: Arc<AtomicU64>,
}

impl<W: WorldView + Send + Sync> ReflexEngine<W> {
    pub fn new(kind: QueryKind, tree: Arc<Mutex<ReflexTree>>, world: Arc<W>) -> Self {
        Self {
            kind,
            tree,
            world,
            control: Arc::new(Mutex::new(ReflexControl::new())),
            step: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The tree, for promotion/inspection by the owner.
    pub fn tree(&self) -> Arc<Mutex<ReflexTree>> {
        Arc::clone(&self.tree)
    }

    /// The control layer the activation path consults. The owner marks
    /// completion / records failures here, and activation honours them.
    pub fn control(&self) -> Arc<Mutex<ReflexControl>> {
        Arc::clone(&self.control)
    }

    /// The current monotonic step (no clock; the caller drives it).
    pub fn step(&self) -> u64 {
        self.step.load(Ordering::Relaxed)
    }

    /// Set the step counter (e.g. to drive a cooldown in tests or a host loop).
    pub fn set_step(&self, step: u64) {
        self.step.store(step, Ordering::Relaxed);
    }

    /// Advance the step counter by one and return the new value.
    pub fn advance_step(&self) -> u64 {
        self.step.fetch_add(1, Ordering::Relaxed) + 1
    }
}

impl<W: WorldView + Send + Sync> DecisionEngine for ReflexEngine<W> {
    fn id(&self) -> &'static str {
        "reflex:verified-replay"
    }

    fn cost_class(&self) -> u8 {
        0
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::Choose]
    }

    fn choose(
        &self,
        state: &State,
        options: &[OptionCandidate],
    ) -> anyhow::Result<Option<Decision>> {
        let Some(subject) = state.refs.first() else {
            return Ok(None); // nothing to ask about — escalate
        };
        let query = Query::new(self.kind, subject.clone());
        let mut tree = self.tree.lock().expect("reflex tree lock");
        let mut control = self.control.lock().expect("reflex control lock");
        let ctx = SelectContext {
            step: self.step.load(Ordering::Relaxed),
            revision: self.world.revision(),
        };
        // P0-C2-F1: the control layer gates the ANSWER exactly as it gates
        // select(). A completed or cooling-down procedure must not answer here.
        let control_escalates = matches!(
            select(&tree, &control, &query, ctx),
            Selection::Escalate { .. }
        );
        // Always replay so the activation seam keeps one receipt per attempt;
        // the control refusal below suppresses the answer, not the receipt.
        let started = std::time::Instant::now();
        let outcome = tree.try_replay_recorded(&query, self.world.as_ref());
        // The replay's own cost, measured rather than asserted: a solved replay
        // resolves the name against the world (an O(entities) scan in the
        // snapshot adapter), so `0` would be a claim nothing checked.
        let replay_ms = started.elapsed().as_millis();
        if control_escalates {
            return Ok(None);
        }
        match outcome {
            ReplayOutcome::Solved {
                value,
                procedure_id,
                procedure_version,
            } => {
                control.record_success(&procedure_id);
                // The solved value must be an offered candidate; a reflex that
                // answers outside the option set abstains rather than invents.
                let Some(candidate) = options.iter().find(|o| o.id == value) else {
                    return Ok(None);
                };
                let probabilities = options
                    .iter()
                    .map(|o| (o.id.clone(), if o.id == candidate.id { 1.0 } else { 0.0 }))
                    .collect();
                Ok(Some(Decision {
                    selected: Some(candidate.id.clone()),
                    probabilities,
                    confidence: 1.0,
                    backend: format!("reflex:{procedure_id}:v{procedure_version}"),
                    latency_ms: replay_ms,
                }))
            }
            // A precondition failure spends the retry budget on the activation
            // path too, so a repeatedly-failing procedure cools down here.
            ReplayOutcome::Abstained {
                procedure_id,
                reason: Abstain::PreconditionFalse,
                ..
            } => {
                if let Some(p) = tree.procedures().find(|p| p.id == procedure_id) {
                    control.record_failure(p, ctx);
                }
                Ok(None)
            }
            // Abstained and Miss both mean "not mine" — the cascade escalates.
            _ => Ok(None),
        }
    }

    fn score(&self, _state: &State, _criterion: &Criterion) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }

    fn check(&self, _state: &State, _proposition: &Proposition) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reflex::{compile_from_resolution, Action, Case, Expected, ResolutionRecord};
    use crate::Cascade;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct DemoWorld {
        files: BTreeMap<String, String>,
        revision: Option<u64>,
    }
    impl DemoWorld {
        fn new(revision: u64) -> Self {
            let mut files = BTreeMap::new();
            files.insert("alpha".into(), "src/alpha.rs".into());
            Self {
                files,
                revision: Some(revision),
            }
        }
    }
    impl WorldView for DemoWorld {
        fn file_for_symbol(&self, s: &str) -> Option<String> {
            self.files.get(s).cloned()
        }
        fn callers_of(&self, _s: &str) -> Option<Vec<String>> {
            None
        }
        fn revision(&self) -> Option<u64> {
            self.revision
        }
    }

    /// An engine that counts how often the cascade had to ask it.
    struct CountingEngine {
        calls: AtomicU32,
    }
    impl DecisionEngine for CountingEngine {
        fn id(&self) -> &'static str {
            "counting:escalation"
        }
        fn cost_class(&self) -> u8 {
            33
        }
        fn capabilities(&self) -> &'static [Capability] {
            &[Capability::Choose]
        }
        fn choose(
            &self,
            _s: &State,
            options: &[OptionCandidate],
        ) -> anyhow::Result<Option<Decision>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let first = options.first().expect("options");
            Ok(Some(Decision {
                selected: Some(first.id.clone()),
                probabilities: vec![(first.id.clone(), 0.9)],
                confidence: 0.9,
                backend: "counting:escalation".into(),
                latency_ms: 1,
            }))
        }
        fn score(&self, _s: &State, _c: &Criterion) -> anyhow::Result<Option<f32>> {
            Ok(None)
        }
        fn check(&self, _s: &State, _p: &Proposition) -> anyhow::Result<Option<f32>> {
            Ok(None)
        }
    }

    fn promoted_tree(world: &DemoWorld) -> Arc<Mutex<ReflexTree>> {
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = ResolutionRecord {
            query: query.clone(),
            value: "src/alpha.rs".into(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: "alpha".into(),
            },
        };
        let mut tree = ReflexTree::new();
        let p = compile_from_resolution(&record, "trace").expect("compiles");
        tree.promote(
            p,
            &[Case {
                query,
                expected: Expected::Value("src/alpha.rs".into()),
            }],
            world,
        )
        .expect("verifies");
        Arc::new(Mutex::new(tree))
    }

    fn state_for(subject: &str) -> State {
        State {
            description: "resolve".into(),
            refs: vec![subject.into()],
            metrics: BTreeMap::new(),
        }
    }

    fn options() -> Vec<OptionCandidate> {
        vec![
            OptionCandidate {
                id: "src/alpha.rs".into(),
                semantic_description: "the file".into(),
                tags: vec![],
            },
            OptionCandidate {
                id: "src/other.rs".into(),
                semantic_description: "another".into(),
                tags: vec![],
            },
        ]
    }

    #[test]
    fn a_verified_reflex_answers_before_the_cascade_escalates() {
        let world = Arc::new(DemoWorld::new(7));
        let tree = promoted_tree(&world);
        let reflex = Arc::new(ReflexEngine::new(QueryKind::ResolveSymbol, tree, world));
        let counting = Arc::new(CountingEngine {
            calls: AtomicU32::new(0),
        });
        let cascade = Cascade::new(vec![reflex, counting.clone()], 0.8, 0.1);

        let trace = cascade.decide(&state_for("alpha"), &options());
        assert!(
            !trace.escalated,
            "the reflex must answer without escalation"
        );
        assert_eq!(trace.decision.selected.as_deref(), Some("src/alpha.rs"));
        assert!(
            trace.decision.backend.starts_with("reflex:"),
            "{}",
            trace.decision.backend
        );
        assert_eq!(
            counting.calls.load(Ordering::Relaxed),
            0,
            "the expensive engine was never asked"
        );
    }

    #[test]
    fn an_unmatched_subject_escalates_and_the_reflex_never_guesses() {
        let world = Arc::new(DemoWorld::new(7));
        let tree = promoted_tree(&world);
        let reflex = Arc::new(ReflexEngine::new(QueryKind::ResolveSymbol, tree, world));
        let counting = Arc::new(CountingEngine {
            calls: AtomicU32::new(0),
        });
        let cascade = Cascade::new(vec![reflex, counting.clone()], 0.8, 0.1);

        let trace = cascade.decide(&state_for("beta-not-known"), &options());
        assert_eq!(
            counting.calls.load(Ordering::Relaxed),
            1,
            "the cascade must ask the next engine"
        );
        assert_eq!(trace.decision.backend, "counting:escalation");
    }

    #[test]
    fn a_solved_value_outside_the_option_set_abstains() {
        let world = Arc::new(DemoWorld::new(7));
        let tree = promoted_tree(&world);
        let reflex = Arc::new(ReflexEngine::new(QueryKind::ResolveSymbol, tree, world));
        let counting = Arc::new(CountingEngine {
            calls: AtomicU32::new(0),
        });
        let cascade = Cascade::new(vec![reflex, counting.clone()], 0.8, 0.1);

        // Options do not include src/alpha.rs: the reflex knows the answer but
        // it is not an offered candidate — abstain, escalate, never invent.
        let opts = vec![OptionCandidate {
            id: "src/other.rs".into(),
            semantic_description: "x".into(),
            tags: vec![],
        }];
        let trace = cascade.decide(&state_for("alpha"), &opts);
        assert_eq!(
            trace.decision.backend, "counting:escalation",
            "the reflex must not invent an option"
        );
        assert_eq!(counting.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_state_without_refs_abstains() {
        let world = Arc::new(DemoWorld::new(7));
        let tree = promoted_tree(&world);
        let engine = ReflexEngine::new(QueryKind::ResolveSymbol, tree, world);
        let state = State {
            description: "no subject".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        assert!(engine.choose(&state, &options()).expect("ok").is_none());
    }
}
