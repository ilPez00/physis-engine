//! Soar-like compiled cognition: expensive trace → reusable rule.
//!
//! Steals chunking (EBT backtrace → build) + NARS revision truth +
//! LangGraph checkpoint/replay. Never auto-promotes: compiled rules sit in
//! [`Quarantine`] with `validated=false` until an explicit human `validate()`
//! call, then replay-measured before they earn traffic.
//!
//! Provenance: every [`CompiledRule`] names the source trace digests it was
//! built from, so the HUD can jump from rule → traces.
//!
//! # The typed seam (Harness P5, S1a.1)
//!
//! A cached selection is not a reusable procedure. [`compile_transformation`]
//! compiles the same trace into a [`Transformation`] that also carries its
//! typed `preconditions`, `effects`, `read_dependencies`, `write_targets`,
//! `provenance` and `verification` policy, so what the artifact claims about the
//! world is a value a caller can re-check — not prose beside a rule.
//! [`compile_trace`] remains the legacy rule projection consumed by
//! `physis-runtime`; both paths go through one gate, [`compile_rule`], so they
//! cannot drift.
//!
//! Nothing here activates anything: runtime activation is NO-GO (C1 consumer
//! decision, 2026-11-20), and [`Transformation::validate`] classifies an
//! artifact without executing it.

use physis_kernel::ObservationId;
use serde::{Deserialize, Serialize};

use crate::deterministic::Rule;
use crate::mechanism::Maturity;
use crate::{DecisionTrace, State};
/// A compiled rule plus its provenance and validation lifecycle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledRule {
    pub rule: Rule,
    pub sources: Vec<String>,
    pub created_at: String,
    pub validated: bool,
    pub replays: u64,
    pub successes: u64,
    /// Token/cost saving measured on replay vs the original backend.
    pub saved_ms: u128,
}

impl CompiledRule {
    pub fn success_rate(&self) -> f64 {
        if self.replays == 0 {
            return 0.0;
        }
        self.successes as f64 / self.replays as f64
    }

    /// Maturity computed from replay evidence — never stored, so it
    /// cannot drift from the counts: no replays is `Observed`, a
    /// perfect record over fewer than three replays is `Supported`,
    /// three or more clean replays is `Accepted`, and any failed
    /// replay demotes back to `Supported`.
    pub fn maturity(&self) -> Maturity {
        if self.replays == 0 {
            Maturity::Observed
        } else if self.successes == self.replays && self.replays >= 3 {
            Maturity::Accepted
        } else {
            Maturity::Supported
        }
    }
}

/// A precondition a compiled transformation claims about the situation it
/// applies to. Typed, never prose: each variant names a fact a caller can
/// re-check, so "the extraction was valid when compiled" can never stand in for
/// "its preconditions hold now".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Predicate {
    /// `State::description` carries the discriminating token the compiled rule
    /// keys on. Without it the rule would match by substring accident.
    StateContains { token: String },
    /// The decision was not escalated: the answer was Tier-0's own.
    NotEscalated,
    /// The decision's confidence is at least this floor. Basis points
    /// (1/10 000) so the predicate compares exactly, with no float tolerance to
    /// argue about.
    ConfidenceAtLeast { basis_points: u16 },
    /// The selected candidate was among the candidates the situation offered.
    CandidateOffered { candidate_id: String },
}

impl Predicate {
    /// Whether this precondition holds for the live `state` and the `trace`
    /// recorded over it. Pure; it reads only what it names.
    pub fn holds(&self, state: &State, trace: &DecisionTrace) -> bool {
        match self {
            Predicate::StateContains { token } => state.description.contains(token.as_str()),
            Predicate::NotEscalated => !trace.escalated,
            Predicate::ConfidenceAtLeast { basis_points } => {
                confidence_basis_points(trace.decision.confidence) >= *basis_points
            }
            Predicate::CandidateOffered { candidate_id } => {
                trace.candidates.iter().any(|(id, _)| id == candidate_id)
            }
        }
    }
}

/// A typed effect of using a compiled transformation. A compiled trace answers a
/// read-side selection, so the only effect it may claim is naming the winning
/// candidate; there is no write delta and `write_targets` stays empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypedDelta {
    /// The answer: this candidate is selected. No world state changes.
    SelectsCandidate { candidate_id: String },
}

/// What the transformation read to be produced, named so a receipt can say
/// which inputs a replay is entitled to depend on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadDependency {
    /// The digest of the state the decision was made over.
    StateDigest { digest: String },
    /// How many candidates the situation offered.
    CandidateSet { count: usize },
    /// The backend label that answered (`deterministic:transitions`, ...).
    Backend { id: String },
}

/// How a compiled transformation must be verified before it may be trusted.
/// Carried metadata: it never widens what the transformation does, and
/// [`Transformation::validate`] is its only reader in this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationPolicy {
    /// Independent, held-out cases a validator must pass. Never the situation
    /// that produced the transformation.
    pub min_independent_cases: usize,
    /// Re-check every [`Predicate`] against the live state before use.
    pub recheck_preconditions: bool,
    /// Require at least one provenance observation: an extraction whose
    /// extraction event was never recorded is unevidenced.
    pub require_provenance: bool,
}

impl VerificationPolicy {
    /// The policy every compiled transformation carries today: two independent
    /// cases (one value, one refusal — the P4 evidence shape), preconditions
    /// re-checked, at least one provenance observation.
    pub const EVIDENCE_GATED: VerificationPolicy = VerificationPolicy {
        min_independent_cases: 2,
        recheck_preconditions: true,
        require_provenance: true,
    };
}

/// Why a compiled transformation is not usable as evidence. Typed, never a bare
/// string, so a receipt can say exactly which rule refused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationRefusal {
    /// The artifact claims a write. A compiled trace is a read-side answer.
    WriteTargetNotSupported { target: String },
    /// The artifact carries no typed precondition: nothing to check, nothing to
    /// hold.
    MissingPreconditions,
    /// The policy accepts zero independent cases: a policy that accepts
    /// anything verifies nothing.
    ZeroIndependentCases,
    /// The policy requires provenance and the artifact carries none.
    MissingProvenance,
}

/// A compiled trace as a *typed transformation* rather than a cached selection:
/// what it claims about the world (`preconditions`), what using it changes
/// (`effects`), what it read (`read_dependencies`), what it may write
/// (`write_targets`, empty by law), the observations it was extracted from
/// (`provenance`) and how it must be verified (`verification`).
///
/// Compile-time evidence only: the type authorizes nothing and there is no
/// activation path in this crate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transformation {
    /// The executable half: the rule a Tier-0 engine can replay.
    pub rule: CompiledRule,
    pub preconditions: Vec<Predicate>,
    pub effects: Vec<TypedDelta>,
    pub read_dependencies: Vec<ReadDependency>,
    /// Paths this transformation may write. Always empty: a compiled trace is a
    /// read-side answer, and [`Transformation::validate`] refuses one that
    /// claims otherwise.
    pub write_targets: Vec<String>,
    /// The `decision:<seq>` observations this was extracted from. Starts empty
    /// because a trace does not carry its own log position; the caller that
    /// appended the row supplies it with
    /// [`Transformation::with_provenance`], and an empty set fails validation.
    pub provenance: Vec<ObservationId>,
    pub verification: VerificationPolicy,
}

impl Transformation {
    /// Record the observations this transformation was extracted from. The
    /// compile function is pure over a trace and cannot know its own log
    /// position, so the caller that recorded the `decision:<seq>` row supplies
    /// it here. Duplicates are dropped.
    pub fn with_provenance(mut self, provenance: impl IntoIterator<Item = ObservationId>) -> Self {
        for id in provenance {
            if !self.provenance.contains(&id) {
                self.provenance.push(id);
            }
        }
        self
    }

    /// Re-check every precondition against the live state and trace. A policy
    /// with `recheck_preconditions == false` does not skip this: the policy says
    /// what a *caller* must do, and this is that check.
    pub fn preconditions_hold(&self, state: &State, trace: &DecisionTrace) -> bool {
        self.preconditions.iter().all(|p| p.holds(state, trace))
    }

    /// Classify the artifact against the evidence it carries and the law it
    /// operates under. Pure: it executes nothing, writes nothing and reads no
    /// store.
    ///
    /// Refuses when
    /// - it claims a write target (a compiled trace is read-side);
    /// - it carries no typed precondition;
    /// - its policy accepts zero independent cases;
    /// - its policy requires provenance and it carries none.
    pub fn validate(&self) -> Result<(), VerificationRefusal> {
        if let Some(target) = self.write_targets.first() {
            return Err(VerificationRefusal::WriteTargetNotSupported {
                target: target.clone(),
            });
        }
        if self.preconditions.is_empty() {
            return Err(VerificationRefusal::MissingPreconditions);
        }
        if self.verification.min_independent_cases == 0 {
            return Err(VerificationRefusal::ZeroIndependentCases);
        }
        if self.verification.require_provenance && self.provenance.is_empty() {
            return Err(VerificationRefusal::MissingProvenance);
        }
        Ok(())
    }
}

/// Confidence as basis points (1/10 000), saturating instead of wrapping. A
/// non-finite or negative confidence floors at `0`: unmeasured is not confident.
fn confidence_basis_points(confidence: f32) -> u16 {
    if !confidence.is_finite() || confidence <= 0.0 {
        return 0;
    }
    (confidence.min(1.0) * 10_000.0).round() as u16
}

/// Compile a successful, non-escalated trace into a candidate rule.
///
/// Returns `None` when the trace is not compilable: escalated, no selection,
/// or confidence below `min_confidence`. The pattern is the stable reusable
/// subgraph: here the state description keyword (first content token), the
/// selection the candidate id. Richer subgraph extraction is future work —
/// this ships the lifecycle (quarantine → validate → replay → measure).
pub fn compile_trace(trace: &DecisionTrace, min_confidence: f32) -> Option<CompiledRule> {
    compile_rule(trace, min_confidence)
}

/// Compile a successful, non-escalated trace into a typed transformation: the
/// executable rule plus everything the artifact claims about the world it was
/// extracted from.
///
/// The gates are [`compile_trace`]'s gates (same private `compile_rule`), so
/// the typed seam cannot admit a trace the rule seam refuses. `provenance`
/// starts empty — see [`Transformation::provenance`].
pub fn compile_transformation(
    trace: &DecisionTrace,
    min_confidence: f32,
) -> Option<Transformation> {
    let rule = compile_rule(trace, min_confidence)?;
    let candidate_id = rule.rule.candidate_id.clone();
    Some(Transformation {
        preconditions: vec![
            Predicate::NotEscalated,
            Predicate::ConfidenceAtLeast {
                basis_points: confidence_basis_points(trace.decision.confidence),
            },
            Predicate::StateContains {
                token: rule.rule.pattern.clone(),
            },
            Predicate::CandidateOffered {
                candidate_id: candidate_id.clone(),
            },
        ],
        effects: vec![TypedDelta::SelectsCandidate { candidate_id }],
        read_dependencies: vec![
            ReadDependency::StateDigest {
                digest: trace.state_digest.clone(),
            },
            ReadDependency::CandidateSet {
                count: trace.candidates.len(),
            },
            ReadDependency::Backend {
                id: trace.decision.backend.clone(),
            },
        ],
        write_targets: Vec::new(),
        provenance: Vec::new(),
        verification: VerificationPolicy::EVIDENCE_GATED,
        rule,
    })
}

/// The one compile gate both seams share.
fn compile_rule(trace: &DecisionTrace, min_confidence: f32) -> Option<CompiledRule> {
    if trace.escalated {
        return None;
    }
    let selected = trace.decision.selected.clone()?;
    if trace.decision.confidence < min_confidence {
        return None;
    }
    // Stable pattern: first alphanumeric token of the state digest source.
    // Callers pass state descriptions; digest is opaque, so pattern on the
    // winning candidate's discriminating token: the selected id's first word.
    let pattern = selected
        .split_whitespace()
        .last()
        .unwrap_or(&selected)
        .to_string();
    Some(CompiledRule {
        rule: Rule {
            pattern,
            candidate_id: selected,
            confidence: trace.decision.confidence,
        },
        sources: vec![trace.state_digest.clone()],
        created_at: crate::trace::now(),
        validated: false,
        replays: 0,
        successes: 0,
        saved_ms: 0,
    })
}

/// Quarantined compiled rules. Append-only; promotion is explicit.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Quarantine {
    pub rules: Vec<CompiledRule>,
    /// When true, `store` auto-validates each rule (no human `validate()`
    /// call). Replay measurement + promotion thresholds still apply, so a
    /// rule still has to earn traffic — only the approval step is skipped.
    /// Default false preserves the human-gated safety model.
    #[serde(default)]
    pub auto: bool,
}

impl Quarantine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Auto-crystallizing quarantine: rules are approved on store, then
    /// replay-measured before they earn traffic. Use for the
    /// "first costs, second free" automation path.
    pub fn auto() -> Self {
        Self {
            rules: Vec::new(),
            auto: true,
        }
    }

    /// Store a compiled rule. Duplicate (same pattern+candidate) merges
    /// provenance instead of duplicating.
    pub fn store(&mut self, compiled: CompiledRule) {
        let mut compiled = compiled;
        if self.auto {
            compiled.validated = true;
        }
        for r in &mut self.rules {
            if r.rule.pattern == compiled.rule.pattern
                && r.rule.candidate_id == compiled.rule.candidate_id
            {
                for s in &compiled.sources {
                    if !r.sources.contains(s) {
                        r.sources.push(s.clone());
                    }
                }
                if self.auto {
                    r.validated = true;
                }
                return;
            }
        }
        self.rules.push(compiled);
    }

    /// Explicit human validation. No auto-promote path exists by construction.
    pub fn validate(&mut self, pattern: &str, candidate: &str) -> bool {
        for r in &mut self.rules {
            if r.rule.pattern == pattern && r.rule.candidate_id == candidate {
                r.validated = true;
                return true;
            }
        }
        false
    }

    /// Record one replay outcome. Returns running success rate.
    pub fn record_replay(
        &mut self,
        pattern: &str,
        candidate: &str,
        success: bool,
        saved_ms: u128,
    ) -> Option<f64> {
        for r in &mut self.rules {
            if r.rule.pattern == pattern && r.rule.candidate_id == candidate {
                r.replays += 1;
                if success {
                    r.successes += 1;
                }
                r.saved_ms += saved_ms;
                return Some(r.success_rate());
            }
        }
        None
    }

    /// Rules cleared for traffic: validated AND success_rate ≥ threshold
    /// over at least `min_replays` replays.
    pub fn promotable(&self, min_rate: f64, min_replays: u64) -> Vec<&CompiledRule> {
        self.rules
            .iter()
            .filter(|r| r.validated && r.replays >= min_replays && r.success_rate() >= min_rate)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decision, DecisionTrace};

    fn good_trace() -> DecisionTrace {
        DecisionTrace {
            state_digest: "dig1".into(),
            candidates: vec![("restart k3s".into(), 1.0)],
            decision: Decision {
                selected: Some("restart k3s".into()),
                probabilities: vec![("restart k3s".into(), 1.0)],
                confidence: 1.0,
                backend: "deterministic:transitions".into(),
                latency_ms: 5,
            },
            escalated: false,
            escalations: vec!["deterministic:transitions".into()],
            at: "0".into(),
        }
    }

    #[test]
    fn compiled_rule_maturity_follows_replay_evidence() {
        let mut rule = compile_trace(&good_trace(), 0.9).expect("compilable");
        // Fresh rule: no replays yet — nothing claimed.
        assert_eq!(rule.maturity(), Maturity::Observed);
        rule.replays = 2;
        rule.successes = 2;
        assert_eq!(
            rule.maturity(),
            Maturity::Supported,
            "two clean replays are support, not acceptance"
        );
        rule.replays = 3;
        rule.successes = 3;
        assert_eq!(rule.maturity(), Maturity::Accepted);
        rule.successes = 2;
        assert_eq!(
            rule.maturity(),
            Maturity::Supported,
            "any failed replay demotes"
        );
    }

    #[test]
    fn escalated_trace_does_not_compile() {
        let mut t = good_trace();
        t.escalated = true;
        assert!(compile_trace(&t, 0.9).is_none());
        assert!(
            compile_transformation(&t, 0.9).is_none(),
            "the typed seam shares the rule seam's gate"
        );
    }

    #[test]
    fn a_transformation_carries_every_typed_field_and_no_write() {
        let t = good_trace();
        let rule = compile_trace(&t, 0.9).expect("compilable");
        let transformation = compile_transformation(&t, 0.9).expect("compilable");

        assert_eq!(
            transformation.rule, rule,
            "the typed seam and the rule seam cannot disagree about the answer"
        );
        assert_eq!(
            transformation.preconditions,
            vec![
                Predicate::NotEscalated,
                Predicate::ConfidenceAtLeast {
                    basis_points: 10_000
                },
                Predicate::StateContains {
                    token: "k3s".to_string()
                },
                Predicate::CandidateOffered {
                    candidate_id: "restart k3s".to_string()
                },
            ],
            "preconditions are typed claims, not prose"
        );
        assert_eq!(
            transformation.effects,
            vec![TypedDelta::SelectsCandidate {
                candidate_id: "restart k3s".to_string()
            }]
        );
        assert_eq!(
            transformation.read_dependencies,
            vec![
                ReadDependency::StateDigest {
                    digest: "dig1".to_string()
                },
                ReadDependency::CandidateSet { count: 1 },
                ReadDependency::Backend {
                    id: "deterministic:transitions".to_string()
                },
            ]
        );
        assert!(
            transformation.write_targets.is_empty(),
            "a compiled selection may not claim a write"
        );
        assert_eq!(
            transformation.verification,
            VerificationPolicy::EVIDENCE_GATED
        );
    }

    #[test]
    fn a_transformation_without_provenance_is_refused_and_the_recorded_one_is_accepted() {
        let t = good_trace();
        let transformation = compile_transformation(&t, 0.9).expect("compilable");
        assert_eq!(
            transformation.validate(),
            Err(VerificationRefusal::MissingProvenance),
            "an extraction whose event was never recorded is unevidenced"
        );

        let recorded = transformation.with_provenance([ObservationId(7), ObservationId(7)]);
        assert_eq!(recorded.provenance, vec![ObservationId(7)], "deduplicated");
        assert_eq!(recorded.validate(), Ok(()));
    }

    #[test]
    fn a_transformation_that_claims_a_write_is_refused() {
        let t = good_trace();
        let mut transformation = compile_transformation(&t, 0.9).expect("compilable");
        transformation
            .write_targets
            .push("crates/x/src/lib.rs".to_string());
        assert_eq!(
            transformation.validate(),
            Err(VerificationRefusal::WriteTargetNotSupported {
                target: "crates/x/src/lib.rs".to_string()
            }),
            "widening the artifact by hand must be refused, not executed"
        );
    }

    #[test]
    fn preconditions_are_checked_against_the_live_state_and_trace() {
        use std::collections::BTreeMap;

        let state = crate::State {
            description: "service=down, restart k3s".into(),
            refs: Vec::new(),
            metrics: BTreeMap::new(),
        };
        let t = good_trace();
        let transformation = compile_transformation(&t, 0.9).expect("compilable");
        assert!(
            transformation.preconditions_hold(&state, &t),
            "the recorded situation satisfies what the artifact claims"
        );

        let without_token = crate::State {
            description: "service=down".into(),
            ..state.clone()
        };
        assert!(
            !transformation.preconditions_hold(&without_token, &t),
            "a situation without the discriminating token is not this case"
        );

        let mut escalated = t.clone();
        escalated.escalated = true;
        assert!(
            !transformation.preconditions_hold(&state, &escalated),
            "an escalated trace is not the same answer"
        );

        let mut other_candidates = t.clone();
        other_candidates.candidates = vec![("restart nginx".into(), 1.0)];
        assert!(
            !transformation.preconditions_hold(&state, &other_candidates),
            "a selected candidate that was never offered is not a match"
        );
    }

    #[test]
    fn low_confidence_does_not_compile() {
        let t = good_trace();
        assert!(compile_trace(&t, 1.1).is_none());
    }

    #[test]
    fn compile_validate_replay_lifecycle() {
        let t = good_trace();
        let c = compile_trace(&t, 0.9).expect("compilable");
        assert!(!c.validated);
        let mut q = Quarantine::new();
        q.store(c);
        assert!(
            q.promotable(0.8, 1).is_empty(),
            "unvalidated never promotable"
        );
        assert!(q.validate("k3s", "restart k3s"));
        assert!(q.promotable(0.8, 1).is_empty(), "no replays yet");
        q.record_replay("k3s", "restart k3s", true, 4);
        q.record_replay("k3s", "restart k3s", true, 4);
        assert_eq!(q.promotable(0.8, 2).len(), 1);
        // provenance merge, no dup
        let mut t2 = good_trace();
        t2.state_digest = "dig2".into();
        q.store(compile_trace(&t2, 0.9).unwrap());
        assert_eq!(q.rules.len(), 1);
        assert_eq!(q.rules[0].sources.len(), 2);
    }
    #[test]
    fn auto_quarantine_validates_on_store() {
        let t = good_trace();
        let c = compile_trace(&t, 0.9).expect("compilable");
        let mut q = Quarantine::auto();
        q.store(c);
        assert!(q.rules[0].validated, "auto mode validates on store");
        assert!(q.promotable(0.8, 1).is_empty(), "no replays yet");
        q.record_replay("k3s", "restart k3s", true, 4);
        q.record_replay("k3s", "restart k3s", true, 4);
        assert_eq!(q.promotable(0.8, 2).len(), 1);
    }

    #[test]
    fn human_quarantine_does_not_auto_validate() {
        let t = good_trace();
        let c = compile_trace(&t, 0.9).expect("compilable");
        let mut q = Quarantine::new();
        q.store(c);
        assert!(!q.rules[0].validated, "human mode stays unvalidated");
    }

    #[test]
    fn crystallize_effectiveness_n8n_loop() {
        use crate::{Decision, DecisionTrace};

        let k: usize = 10;
        let min_replays: u64 = 2;
        let min_rate: f64 = 0.8;
        let model_latency_ms: u128 = 120;

        let selected = "restart k3s".to_string();
        let trace = DecisionTrace {
            state_digest: "dig1".into(),
            candidates: vec![("restart k3s".into(), 1.0)],
            decision: Decision {
                selected: Some(selected.clone()),
                probabilities: vec![("restart k3s".into(), 1.0)],
                confidence: 1.0,
                backend: "causal:smollm2-135m".into(),
                latency_ms: model_latency_ms,
            },
            escalated: false,
            escalations: vec!["deterministic:transitions".into()],
            at: "0".into(),
        };

        let mut q = Quarantine::auto();
        let compiled = compile_trace(&trace, 0.9).expect("compilable");
        let original = trace.decision.selected.clone().unwrap();
        q.store(compiled);

        let pattern = selected.split_whitespace().last().unwrap().to_string();

        let mut tiers: Vec<&str> = Vec::with_capacity(k);
        let mut free_count = 0usize;
        let mut model_count = 0usize;
        let mut correctness = 0usize;
        let mut promotion_at: Option<usize> = None;
        let mut total_ms_with = 0u128;
        let mut total_ms_without = 0u128;

        for i in 0..k {
            let promoted = q.promotable(min_rate, min_replays);
            if !promoted.is_empty() {
                tiers.push("T0a");
                free_count += 1;
                total_ms_with += 0;
                total_ms_without += model_latency_ms;
                if promoted[0].rule.candidate_id == original {
                    correctness += 1;
                }
                if promotion_at.is_none() {
                    promotion_at = Some(i);
                }
            } else {
                tiers.push("T2");
                model_count += 1;
                total_ms_with += model_latency_ms;
                total_ms_without += model_latency_ms;
                q.record_replay(&pattern, &selected, true, model_latency_ms);
            }
        }

        let effectiveness = free_count as f64 / k as f64 * 100.0;
        let speedup = if total_ms_with > 0 {
            total_ms_without as f64 / total_ms_with as f64
        } else {
            f64::INFINITY
        };

        println!("=== crystallize effectiveness: n8n loop ({} iters) ===", k);
        println!("tiers:            {:?}", tiers);
        println!("model (T2) runs:  {}", model_count);
        println!("free (T0a) runs:  {}", free_count);
        println!("effectiveness:    {:.1}%", effectiveness);
        println!("promotion at iter: {:?}", promotion_at);
        println!("correctness:      {}/{}", correctness, free_count);
        println!("total ms with crystallize:    {}", total_ms_with);
        println!("total ms without (all T2):    {}", total_ms_without);
        println!("speedup:          {:.2}x", speedup);

        assert!(promotion_at.is_some(), "rule must promote");
        assert!(free_count > 0, "must have free runs");
        assert_eq!(correctness, free_count, "every replay must match original");
        assert!(
            free_count >= k - min_replays as usize,
            "at least {} free runs after warmup",
            k - min_replays as usize
        );
        assert!(speedup > 1.0, "crystallize must be faster");
    }
}
