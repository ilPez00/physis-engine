//! The architectural promises that are easy to claim and easy to break.
//!
//! These are the load-bearing claims of System One. Each is stated here as
//! something executable, because a promise no test can fail is not a promise
//! — it is a comment.
//!
//! System One is a *layered* decision: deterministic primitives first, then
//! the local semantic layer, then a scorer, then a language surface, and a
//! remote model only when needed. The LLM is peripheral. The property that
//! matters is therefore not "does it decide" but "does it abstain honestly
//! when it cannot".

use std::sync::Arc;

use physis_cognition::{
    AbstainEngine, Cascade, Decision, DecisionEngine, OptionCandidate, Rule, RuleEngine, State,
};

fn state() -> State {
    State {
        description: "the connection pool is exhausted".into(),
        refs: vec![],
        metrics: Default::default(),
    }
}

fn candidates() -> Vec<OptionCandidate> {
    vec![OptionCandidate {
        id: "raise the pool size".into(),
        semantic_description: "cheap, reversible capacity increase".into(),
        tags: vec!["capacity".into()],
    }]
}

/// With nothing able to decide, the cascade must abstain — never invent a
/// selection, and never report the abstention as a clean success.
#[test]
fn a_missing_backend_abstains_rather_than_pretending() {
    let cascade = Cascade::new(vec![Arc::new(AbstainEngine)], 0.9, 0.6);
    let trace = cascade.decide(&state(), &candidates());

    assert!(
        trace.decision.selected.is_none(),
        "with no engine able to decide, nothing may be selected: {:?}",
        trace.decision
    );
    assert!(
        trace.escalated,
        "an abstention must be reported as escalated, not silently accepted"
    );
}

/// A decision below the accept threshold escalates rather than guessing.
#[test]
fn a_sub_threshold_decision_escalates_instead_of_guessing() {
    // RuleEngine answers, but at low confidence: with an accept threshold it
    // cannot clear, the cascade must escalate.
    let cascade = Cascade::new(
        vec![Arc::new(RuleEngine::new(vec![Rule {
            pattern: "pool".into(),
            candidate_id: "raise the pool size".into(),
            confidence: 1.0,
        }]))],
        1.1,
        0.0,
    );
    let trace = cascade.decide(&state(), &candidates());
    assert!(
        trace.escalated,
        "a decision that cleared no accept threshold must be escalated: {:?}",
        trace.decision
    );
}

/// Every decision names the backend that produced it and reports a real
/// fraction. This is what makes a decision inspectable rather than a vibe.
#[test]
fn every_decision_names_its_backend_and_reports_a_real_confidence() {
    for (accept, floor) in [(0.5, 0.6), (0.99, 0.0), (0.1, 0.9)] {
        let cascade = Cascade::new(
            vec![Arc::new(RuleEngine::new(vec![Rule {
                pattern: "pool".into(),
                candidate_id: "raise the pool size".into(),
                confidence: 1.0,
            }]))],
            accept,
            floor,
        );
        let trace = cascade.decide(&state(), &candidates());

        assert!(
            !trace.decision.backend.is_empty(),
            "accept={accept} floor={floor}: a decision must name its backend"
        );
        assert!(
            (0.0..=1.0).contains(&trace.decision.confidence),
            "confidence must be a real fraction, got {}",
            trace.decision.confidence
        );
        assert!(
            trace.decision.validate().is_ok(),
            "the decision must satisfy its own validation: {:?}",
            trace.decision
        );
    }
}

/// Layering: a cascade asked to decide with an abstaining engine first and a
/// confident engine second must still surface the escalation, rather than
/// presenting the second engine's answer as an unqualified success.
#[test]
fn an_abstaining_tier_does_not_become_an_invisible_success() {
    struct AlwaysConfident;
    impl DecisionEngine for AlwaysConfident {
        fn id(&self) -> &'static str {
            "model"
        }
        fn cost_class(&self) -> u8 {
            33
        }
        fn capabilities(&self) -> &'static [physis_cognition::Capability] {
            &[]
        }
        fn score(
            &self,
            _state: &State,
            _criterion: &physis_cognition::Criterion,
        ) -> anyhow::Result<Option<f32>> {
            Ok(None)
        }
        fn check(
            &self,
            _state: &State,
            _prop: &physis_cognition::Proposition,
        ) -> anyhow::Result<Option<f32>> {
            Ok(None)
        }
        fn choose(
            &self,
            _state: &State,
            options: &[OptionCandidate],
        ) -> anyhow::Result<Option<Decision>> {
            Ok(options.first().map(|o| Decision {
                selected: Some(o.id.clone()),
                probabilities: vec![(o.id.clone(), 1.0)],
                confidence: 1.0,
                backend: "model".into(),
                latency_ms: 0,
            }))
        }
    }

    let cascade = Cascade::new(
        vec![Arc::new(AbstainEngine), Arc::new(AlwaysConfident)],
        0.9,
        0.6,
    );
    let trace = cascade.decide(&state(), &candidates());

    // The decisive engine answered, so this is *not* an escalation — but the
    // trace must still record that the deterministic tier ahead of it could
    // not answer. That record is the property that keeps a model from
    // silently standing in for the primitives it sits behind.
    assert!(
        !trace.escalated,
        "an engine that cleared the threshold decides without escalating"
    );
    assert!(
        trace
            .escalations
            .iter()
            .any(|e| e == "deterministic:abstain"),
        "the abstaining tier must still appear in the escalation record: {:?}",
        trace.escalations
    );
    assert_eq!(
        trace.escalations.last().map(String::as_str),
        Some("model"),
        "and the deciding backend must be the one that actually answered"
    );
    assert!(
        trace.decision.validate().is_ok(),
        "the decision must be internally valid"
    );
}
