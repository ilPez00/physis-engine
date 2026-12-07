//! physis-cognition: System One cognitive architecture.
//!
//! DecisionEngine trait + Tier-0 deterministic engines + escalation cascade.
//! Tier 1 (local embedding) and Tier 2 (causal logit scorer) backends live
//! behind `#[cfg(feature = "…")]` gates added in WO-3 / WO-4.
//!
//! Law: this crate contains no IO beyond model/receipt file
//! loading, no UI, no kernel mutation. It never returns free
//! text from a neural model — decisions are selections over
//! provided candidates.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod cascade;
pub mod cogprim;
pub mod compile;
pub mod compute;
pub mod deterministic;
pub mod ir;
pub mod lean_statement;
pub mod loop_decide;
pub mod mechanism;
pub mod program;
pub mod reflex;
pub mod reflex_engine;
pub mod registry;
pub mod structural;
pub mod trace;

/// Pure scoring math for the causal logit scorer (WO-4). Unconditionally
/// compiled and unit-tested so the logprob-sum → softmax distribution contract
/// holds in the default build, with no candle dependency.
pub mod causal_math;
pub mod causal_record;

#[cfg(feature = "embed-local")]
pub mod embed;

#[cfg(feature = "causal-local")]
pub mod causal;

pub use cascade::Cascade;
pub use causal_record::{causal_records_in, find_causal, CausalActionRecord, Verification};
pub use cogprim::{
    builtin_ids, builtin_primitives, execute, validate, ActionHook, CogPrimitive, Example,
    GraphView, Implementation, Port, PortKind, PrimitiveOutcome,
};
pub use compile::{
    compile_trace, compile_transformation, CompiledRule, Predicate, Quarantine, ReadDependency,
    Transformation, TypedDelta, VerificationPolicy, VerificationRefusal,
};
pub use deterministic::{
    AbstainEngine, CompiledRuleEngine, Rule, RuleEngine, TransitionCacheEngine,
};
pub use ir::{refs, render, Primitive};
pub use lean_statement::{latest_lean_statement, lean_statements_in, LeanStatement};
pub use loop_decide::{
    decide, decide_receipt, newest_receipt, parse_receipt, LoopAction, LoopDecision, ReceiptTally,
};
pub use mechanism::{
    admission_class, admission_score, allocate_performer, anatomy_legend, backward_gains,
    bind_primitives, broadcast_set, builtin_mechanisms, builtin_think_benches,
    builtin_thinking_operators, candidate_from_census, census, classify, classify_families,
    compose, curriculum_order, disagreements, dividend_report, evidence_digest, instantiate_animal,
    level_transition_allowed, library_curve, maturity_of, may_freeze, merge_branches,
    portfolio_value, render_anatomy, representations_for, revalidate_all, should_escalate,
    sort_requests, specimens_from_patterns, specimens_from_transformations, topology_of,
    transfer_check, AdmissionClass, Animal, AnimalInstance, AnimalKind, BrailleCanvas, Bridge,
    CognitivePhase, CognitiveTransaction, Combinator, CommitmentLevel, ContentItem, Dividend,
    EdgeKind, EffectClass, Environment, ExecutionEcology, Experiment, Family, Habitat, Impasse,
    ImpasseKind, ImpasseReturn, Intention, IntentionOp, IntentionStatus, Maturity, Mechanism,
    MechanismEdge, MechanismGraph, Niche, OperatorGroup, PatternEvidence, Performer, Realization,
    Refusal, RelationSpec, RepresentationKind, ResourceTransition, ReuseEvent, Revalidation,
    RoleSpec, RoutingManifest, SemanticBranch, Signature, SortEntry, Specimen, SupportPolicy,
    TaskOutcome, ThinkBench, ThinkingOperator, Topology, TransactionDisposition, TransferRequest,
    TransferStatus, TransferVerdict, TransformationEvidence, Uncertainty, UnitConversion,
};
pub use program::{
    compile, interpret, interpretation_card, localize_faults, render_trace, CognitionTrace,
    FaultSuspect, InterpretationCard, PrimitiveInvocation, PrimitiveProgram, Program, StepTrace,
};
pub use registry::{Capabilities, ModelDescriptor, ModelRegistry, ModelRole, ModelStatus};
pub use trace::now_ms;
pub use trace::{ErrorInfo, FeedbackScore, ScoreKind, SpanKind, SpanRecord, TraceRecord, Usage};

#[cfg(feature = "embed-local")]
pub use embed::LocalEmbedder;

#[cfg(feature = "causal-local")]
pub use causal::{CalibrationHead, CausalEngine, SMOLLM_ID};

// ——————————————————————————————————————
// §1 DecisionEngine contract (verbatim)
// ——————————————————————————————————————

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Capability {
    Embed,
    Choose,
    Check,
    Score,
    Rerank,
    Generate,
    Vision,
    Audio,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptionCandidate {
    pub id: String,
    pub semantic_description: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub description: String,
    pub refs: Vec<String>,
    pub metrics: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Criterion {
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposition {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub selected: Option<String>, // candidate id; None => "no confident decision"
    pub probabilities: Vec<(String, f32)>, // per candidate
    pub confidence: f32,
    pub backend: String, // e.g. "deterministic:transitions", "embed:bge-small", "causal:smollm2-135m"
    pub latency_ms: u128,
}

impl Decision {
    /// Reject a `Decision` whose backend label is empty — every decision must
    /// carry a provenance tag identifying its origin.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.backend.is_empty() {
            anyhow::bail!("Decision backend label must not be empty");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionTrace {
    pub state_digest: String,
    pub candidates: Vec<(String, f32)>,
    pub decision: Decision,
    pub escalated: bool,
    pub escalations: Vec<String>,
    pub at: String,
}

pub trait DecisionEngine: Send + Sync {
    fn id(&self) -> &'static str;
    fn cost_class(&self) -> u8; // params class: 0,1,33,135,...
    fn capabilities(&self) -> &'static [Capability];
    fn choose(
        &self,
        state: &State,
        options: &[OptionCandidate],
    ) -> anyhow::Result<Option<Decision>>;
    fn score(&self, state: &State, criterion: &Criterion) -> anyhow::Result<Option<f32>>;
    fn check(&self, state: &State, proposition: &Proposition) -> anyhow::Result<Option<f32>>;
}

// ——————————————————————————————————————
// §1 contract end
// ——————————————————————————————————————

#[cfg(test)]
pub mod bench;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_with_empty_backend_is_rejected() {
        let bad = Decision {
            selected: None,
            probabilities: Vec::new(),
            confidence: 0.0,
            backend: String::new(),
            latency_ms: 0,
        };
        assert!(bad.validate().is_err());

        let good = Decision {
            selected: None,
            probabilities: Vec::new(),
            confidence: 0.0,
            backend: "deterministic:transitions".to_string(),
            latency_ms: 0,
        };
        assert!(good.validate().is_ok());
    }

    #[test]
    fn state_digest_is_deterministic() {
        let s1 = State {
            description: "svc=down".into(),
            refs: vec!["entity:svc".into()],
            metrics: BTreeMap::from([("latency_ms".into(), 4300.0)]),
        };
        let s2 = State {
            description: "svc=down".into(),
            refs: vec!["entity:svc".into()],
            metrics: BTreeMap::from([("latency_ms".into(), 4300.0)]),
        };
        assert_eq!(
            crate::trace::state_digest(&s1),
            crate::trace::state_digest(&s2)
        );
    }
}
