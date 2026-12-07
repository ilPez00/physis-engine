//! physis-reasoning: structured reasoning layer.
//!
//! Hypotheses, evidence, contradictions, predictions, coherence.
//! All objects reference canonical Physis entities by ID.
//! Never owns canonical history.

use chrono::{DateTime, Utc};
use physis_kernel::{stable_id, TemporalValidity};
use serde::{Deserialize, Serialize};

/// Closed status machine for a hypothesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HypothesisStatus {
    /// Under evaluation; not yet supported or refuted.
    Candidate,
    /// Supported by evidence but not yet certified.
    Supported,
    /// Contradicted by at least one piece of evidence.
    Contradicted,
    /// Fully confirmed by multiple independent sources.
    Confirmed,
    /// Neither supported nor refuted; inactive.
    Inert,
    /// Refuted by observation or experiment.
    Failed,
    /// Replaced by a newer hypothesis.
    Superseded,
    /// No current relationship to observations.
    Isolated,
    /// Certified by an authority (human or process).
    Certified,
}

impl HypothesisStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            HypothesisStatus::Candidate => "candidate",
            HypothesisStatus::Supported => "supported",
            HypothesisStatus::Contradicted => "contradicted",
            HypothesisStatus::Confirmed => "confirmed",
            HypothesisStatus::Inert => "inert",
            HypothesisStatus::Failed => "failed",
            HypothesisStatus::Superseded => "superseded",
            HypothesisStatus::Isolated => "isolated",
            HypothesisStatus::Certified => "certified",
        }
    }
}

/// One piece of evidence for or against a hypothesis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    /// Short label, e.g. "maintenance_report_2026_08_12.txt"
    pub source: String,
    /// Supports or contradicts.
    pub polarity: EvidencePolarity,
    /// How confident we are in this evidence (0.0–1.0).
    pub confidence: f32,
    /// Free-text summary or extracted claim.
    pub claim: String,
    /// When this evidence was observed or recorded.
    pub observed_at: Option<DateTime<Utc>>,
    /// Optional embedding of the claim for similarity search.
    #[serde(default)]
    pub embedding: Vec<f32>,
    /// Optional contextual tags (e.g. machine, operator, environment).
    #[serde(default)]
    pub context: Vec<String>,
    /// G4 (Graphiti take): id of the intake episode that produced this
    /// link. Citations resolve to the raw intake in the audit trail.
    #[serde(default)]
    pub intake_id: Option<String>,
}

impl Evidence {
    pub fn new(claim: impl Into<String>, source: impl Into<String>) -> Self {
        Self::supports(source, claim)
    }

    pub fn supports(source: impl Into<String>, claim: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            polarity: EvidencePolarity::Supports,
            confidence: 1.0,
            claim: claim.into(),
            observed_at: Some(chrono::Utc::now()),
            embedding: Vec::new(),
            context: Vec::new(),
            intake_id: None,
        }
    }

    pub fn contradicts(source: impl Into<String>, claim: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            polarity: EvidencePolarity::Contradicts,
            confidence: 1.0,
            claim: claim.into(),
            observed_at: Some(chrono::Utc::now()),
            embedding: Vec::new(),
            context: Vec::new(),
            intake_id: None,
        }
    }

    pub fn with_weight(mut self, weight: f32) -> Self {
        self.confidence = weight;
        self
    }

    /// G4: stamp which intake episode produced this evidence link.
    pub fn with_intake_id(mut self, intake_id: impl Into<String>) -> Self {
        self.intake_id = Some(intake_id.into());
        self
    }
}

/// Whether evidence supports or contradicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidencePolarity {
    Supports,
    Contradicts,
}

/// One prediction made by a hypothesis, with its expected and actual outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prediction {
    /// What was predicted.
    pub statement: String,
    /// Expected outcome if hypothesis holds.
    #[serde(default)]
    pub expected_outcome: Option<String>,
    /// When the prediction was made.
    pub made_at: chrono::DateTime<chrono::Utc>,
    /// When the outcome was observed (None = pending).
    pub observed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// What actually happened.
    pub actual_outcome: Option<String>,
    /// Did the prediction match reality? None = pending.
    pub correct: Option<bool>,
    /// Confidence in this prediction.
    #[serde(default = "default_one")]
    pub confidence: f32,
}

fn default_one() -> f32 {
    1.0
}

impl Prediction {
    pub fn new(statement: impl Into<String>) -> Self {
        Self {
            statement: statement.into(),
            expected_outcome: None,
            made_at: chrono::Utc::now(),
            observed_at: None,
            actual_outcome: None,
            correct: None,
            confidence: 1.0,
        }
    }
}

/// A structured contradiction between two claims.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contradiction {
    /// Unique identifier.
    pub id: String,
    /// First claim.
    pub claim_a: ContradictionParty,
    /// Second claim (negation of A).
    pub claim_b: ContradictionParty,
    /// Current resolution.
    pub resolution: ResolutionStatus,
    /// Optional explanation of the resolution.
    #[serde(default)]
    pub explanation: Option<String>,
    /// When this contradiction was detected.
    pub detected_at: chrono::DateTime<chrono::Utc>,
    /// Temporal validity — contradictions can be time-bound.
    pub temporal: TemporalValidity,
    /// Structured witness evidence (inspired by tpt-telos counterexample model).
    #[serde(default)]
    pub witness: Option<physis_kernel::Evidence>,
    /// Expected value under the invariant that was violated.
    #[serde(default)]
    pub expected: serde_json::Value,
    /// Observed value that violates the invariant.
    #[serde(default)]
    pub observed: serde_json::Value,
    /// World revision at the time this contradiction was detected.
    #[serde(default)]
    pub world_revision: Option<physis_kernel::RevisionId>,
    /// Optional trace reference for debugging.
    #[serde(default)]
    pub trace: Option<String>,
}

impl Contradiction {
    pub fn new(claim_a: ContradictionParty, claim_b: ContradictionParty) -> Self {
        Self {
            id: stable_id(&[
                claim_a.claim.as_str(),
                claim_b.claim.as_str(),
                &chrono::Utc::now().to_rfc3339(),
            ]),
            claim_a,
            claim_b,
            resolution: ResolutionStatus::Open,
            explanation: None,
            detected_at: chrono::Utc::now(),
            temporal: TemporalValidity::permanent(),
            witness: None,
            expected: serde_json::Value::Null,
            observed: serde_json::Value::Null,
            world_revision: None,
            trace: None,
        }
    }

    /// Create a contradiction with structured witness evidence and world revision.
    ///
    /// Inspired by tpt-telos's `counterexample(premises, concl) -> Option<Model>`:
    /// this provides structured witness binding to the contradiction.
    pub fn new_structured(
        claim_a: ContradictionParty,
        claim_b: ContradictionParty,
        witness: physis_kernel::Evidence,
        expected: serde_json::Value,
        observed: serde_json::Value,
        world_revision: physis_kernel::RevisionId,
    ) -> Self {
        let id = stable_id(&[
            claim_a.claim.as_str(),
            claim_b.claim.as_str(),
            &witness.content_hash,
            &chrono::Utc::now().to_rfc3339(),
        ]);
        Self {
            id,
            claim_a,
            claim_b,
            resolution: ResolutionStatus::Open,
            explanation: None,
            detected_at: chrono::Utc::now(),
            temporal: TemporalValidity::permanent(),
            witness: Some(witness),
            expected,
            observed,
            world_revision: Some(world_revision),
            trace: None,
        }
    }

    /// Render a bounded contradiction report (≤ 20 tokens of useful contradiction).
    ///
    /// Instead of dumping thousands of tokens of stderr, this produces
    /// structured lines: subject / invariant / expected / observed / source / revision.
    pub fn render_contradiction(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!("CONTRADICTION: {}", self.claim_a.claim));
        lines.push(format!("  vs: {}", self.claim_b.claim));
        if let Some(ref w) = self.witness {
            lines.push(format!("  source: {}", w.source));
            lines.push(format!("  hash: {}", w.content_hash));
        }
        if self.expected != serde_json::Value::Null {
            lines.push(format!("  expected: {}", self.expected));
        }
        if self.observed != serde_json::Value::Null {
            lines.push(format!("  observed: {}", self.observed));
        }
        if let Some(ref rev) = self.world_revision {
            lines.push(format!("  world_revision: {}", rev.0));
        }
        lines.push(format!("  resolution: {:?}", self.resolution));
        if let Some(ref trace) = self.trace {
            let t = if trace.chars().count() > physis_kernel::MAX_EVIDENCE_LINE_CHARS {
                format!(
                    "{}…",
                    trace
                        .chars()
                        .take(physis_kernel::MAX_EVIDENCE_LINE_CHARS)
                        .collect::<String>()
                )
            } else {
                trace.clone()
            };
            lines.push(format!("  trace: {}", t));
        }
        lines
    }

    /// Validate structured contradiction integrity.
    pub fn validate_structured(&self) -> bool {
        if let Some(ref witness) = self.witness {
            if !witness.validate() {
                return false;
            }
        }
        if self.expected == self.observed && self.expected != serde_json::Value::Null {
            // expected == observed means no actual contradiction
            return false;
        }
        true
    }
}

/// Error type for contradiction creation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContradictionError {
    pub kind: String,
    pub message: String,
}

impl std::fmt::Display for ContradictionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ContradictionError {}

/// Detect and construct a structured contradiction from evidence.
///
/// Maps to the tpt-telos agentic loop: propose contradiction → check validity →
/// return structured witness on failure.
pub fn detect_contradiction(
    claim_a: ContradictionParty,
    claim_b: ContradictionParty,
    witness: physis_kernel::Evidence,
    expected: serde_json::Value,
    observed: serde_json::Value,
    world_revision: physis_kernel::RevisionId,
) -> Result<Contradiction, ContradictionError> {
    // Validate claims are not identical
    if claim_a.claim == claim_b.claim {
        return Err(ContradictionError {
            kind: "invalid_claims".into(),
            message: "claims must differ".into(),
        });
    }

    let contradiction = Contradiction::new_structured(
        claim_a,
        claim_b,
        witness,
        expected,
        observed,
        world_revision,
    );

    if !contradiction.validate_structured() {
        return Err(ContradictionError {
            kind: "invalid_contradiction".into(),
            message: "witness evidence invalid or expected==observed".into(),
        });
    }

    Ok(contradiction)
}

/// One side of a contradiction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContradictionParty {
    /// The claim text.
    pub claim: String,
    /// Source of this claim (file, sensor, operator, etc.).
    pub source: String,
    /// Authority level of this source (0.0 = low, 1.0 = high).
    #[serde(default = "default_half")]
    pub authority: f32,
    /// Confidence in this specific claim.
    #[serde(default = "default_half")]
    pub confidence: f32,
    /// When this claim was made.
    #[serde(default = "chrono::Utc::now")]
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Optional embedding for similarity.
    #[serde(default)]
    pub embedding: Vec<f32>,
    /// Context tags (machine, process, operator, etc.).
    #[serde(default)]
    pub context: Vec<String>,
}

fn default_half() -> f32 {
    0.5
}

impl ContradictionParty {
    pub fn new(claim: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            claim: claim.into(),
            source: source.into(),
            authority: 0.5,
            confidence: 0.5,
            timestamp: chrono::Utc::now(),
            embedding: Vec::new(),
            context: Vec::new(),
        }
    }

    pub fn with_authority(mut self, authority: f32) -> Self {
        self.authority = authority.clamp(0.0, 1.0);
        self
    }

    pub fn with_confidence(mut self, confidence: f32) -> Self {
        self.confidence = confidence.clamp(0.0, 1.0);
        self
    }
}

/// How a contradiction was resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolutionStatus {
    /// A is currently preferred; B retained as contradictory evidence.
    APreferred,
    /// B is currently preferred.
    BPreferred,
    /// Both are retained; contradiction remains open.
    Open,
    /// Both are considered valid in different contexts.
    Contextual,
    /// A third explanation C supersedes both.
    Superseded,
}

/// Decomposed fitness score representing empirical and operational survival.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FitnessBreakdown {
    /// Semantic fit with domain vocabulary.
    pub semantic_fit: f32,
    /// Fit within the ontology schema and constraints.
    pub ontological_fit: f32,
    /// Internal non-contradiction with beliefs.
    pub logical_consistency: f32,
    /// Ratio and quality of supporting empirical observations.
    pub empirical_support: f32,
    /// Historical accuracy of predictions made by this hypothesis.
    pub predictive_success: f32,
    /// Operational outcomes in real workflows (PDCA / tasks).
    pub outcome_success: f32,
    /// Penalty deducted from active contradictions.
    pub contradiction_penalty: f32,
    /// Penalty deducted from failed predictions.
    pub failed_prediction_penalty: f32,
    /// Inspectable composite fitness in [0.0, 1.0].
    pub composite_fitness: f32,
}

impl Default for FitnessBreakdown {
    fn default() -> Self {
        Self {
            semantic_fit: 0.5,
            ontological_fit: 0.5,
            logical_consistency: 0.5,
            empirical_support: 0.5,
            predictive_success: 0.5,
            outcome_success: 0.5,
            contradiction_penalty: 0.0,
            failed_prediction_penalty: 0.0,
            composite_fitness: 0.5,
        }
    }
}

/// One revision step in a hypothesis's history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    /// ISO timestamp of the revision.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// What changed (free text for audit).
    pub description: String,
    /// What the status was before.
    pub previous_status: HypothesisStatus,
    /// What the status is now.
    pub new_status: HypothesisStatus,
    /// Provenance reference (e.g. feedback id, observation id).
    pub trigger: Option<String>,
}

/// A first-class interpretation of reality.
///
/// Hypotheses are the unit of evaluation, revision, and explanation in Physis.
/// They replace implicit "current classification" with an explicit, revisable,
/// evidence-tracked interpretation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hypothesis {
    /// Unique identifier.
    pub id: String,
    /// Human-readable statement.
    pub statement: String,
    /// Semantic embedding of the statement.
    pub embedding: Vec<f32>,
    /// Ontology cells this hypothesis maps to (DOMAIN×MODE keys).
    pub ontology_refs: Vec<String>,
    /// Explicit assumptions underlying this hypothesis.
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// Supporting evidence.
    pub supporting_evidence: Vec<Evidence>,
    /// Contradicting evidence.
    pub contradicting_evidence: Vec<Evidence>,
    /// Predictions made and their outcomes.
    pub predictions: Vec<Prediction>,
    /// Expected outcomes listed explicitly.
    #[serde(default)]
    pub expected_outcomes: Vec<String>,
    /// Actual outcomes observed.
    #[serde(default)]
    pub actual_outcomes: Vec<String>,
    /// Revision history (append-only).
    pub revision_history: Vec<Revision>,
    /// Current status in the closed state machine.
    pub status: HypothesisStatus,
    /// Confidence from semantic similarity / source authority (0.0–1.0).
    pub confidence: f32,
    /// Coherence profile with the current belief graph.
    pub coherence_profile: CoherenceProfile,
    /// Coherence score (composite 0.0–1.0).
    pub coherence: f32,
    /// Decomposed fitness score.
    pub fitness_breakdown: FitnessBreakdown,
    /// Fitness: how well this hypothesis has survived interaction with outcomes (0.0–1.0).
    pub fitness: f32,
    /// When this hypothesis was created.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// When this hypothesis was last revised.
    pub revised_at: chrono::DateTime<chrono::Utc>,
    /// Temporal validity window.
    pub temporal: TemporalValidity,
    /// Optional provenance chain entry.
    pub provenance: Option<String>,
}

impl Hypothesis {
    pub fn new(statement: impl Into<String>, embedding: Vec<f32>) -> Self {
        let now = chrono::Utc::now();
        let stmt = statement.into();
        Self {
            id: stable_id(&[&stmt, &now.to_rfc3339()]),
            statement: stmt,
            embedding,
            ontology_refs: Vec::new(),
            assumptions: Vec::new(),
            supporting_evidence: Vec::new(),
            contradicting_evidence: Vec::new(),
            predictions: Vec::new(),
            expected_outcomes: Vec::new(),
            actual_outcomes: Vec::new(),
            revision_history: vec![Revision {
                timestamp: now,
                description: "Created".to_string(),
                previous_status: HypothesisStatus::Candidate,
                new_status: HypothesisStatus::Candidate,
                trigger: None,
            }],
            status: HypothesisStatus::Candidate,
            confidence: 0.5,
            coherence_profile: CoherenceProfile::new(),
            coherence: 0.5,
            fitness_breakdown: FitnessBreakdown::default(),
            fitness: 0.5,
            created_at: now,
            revised_at: now,
            temporal: TemporalValidity::permanent(),
            provenance: None,
        }
    }

    /// Add an assumption.
    pub fn add_assumption(&mut self, assumption: impl Into<String>) {
        self.assumptions.push(assumption.into());
    }

    /// Add supporting evidence and update status and fitness.
    pub fn add_supporting_evidence(&mut self, evidence: Evidence) {
        let previous = self.status;
        self.supporting_evidence.push(evidence);
        if self.status == HypothesisStatus::Candidate && !self.supporting_evidence.is_empty() {
            self.status = HypothesisStatus::Supported;
        }
        self.recompute_fitness();
        self.revise(previous, "Added supporting evidence", None);
    }

    pub fn add_supporting(&mut self, evidence: Evidence) {
        self.add_supporting_evidence(evidence);
    }

    /// Add contradicting evidence and update status and fitness.
    pub fn add_contradicting_evidence(&mut self, evidence: Evidence) {
        let previous = self.status;
        self.contradicting_evidence.push(evidence);
        self.status = HypothesisStatus::Contradicted;
        self.recompute_fitness();
        self.revise(previous, "Added contradicting evidence", None);
    }

    pub fn add_contradicting(&mut self, evidence: Evidence) {
        self.add_contradicting_evidence(evidence);
    }

    /// Retract evidence by source.
    pub fn retract_evidence(&mut self, source: &str) -> usize {
        let before = self.supporting_evidence.len() + self.contradicting_evidence.len();
        self.supporting_evidence = self
            .supporting_evidence
            .iter()
            .filter(|e| e.source != source)
            .cloned()
            .collect();
        self.contradicting_evidence = self
            .contradicting_evidence
            .iter()
            .filter(|e| e.source != source)
            .cloned()
            .collect();
        let removed = before - (self.supporting_evidence.len() + self.contradicting_evidence.len());
        if removed == 0 {
            return 0;
        }
        let previous = self.status;
        if self.status != HypothesisStatus::Certified {
            if !self.contradicting_evidence.is_empty() {
                self.status = HypothesisStatus::Contradicted;
            } else if !self.supporting_evidence.is_empty() {
                self.status = HypothesisStatus::Supported;
            } else {
                self.status = HypothesisStatus::Candidate;
            }
        }
        self.recompute_fitness();
        self.revise(
            previous,
            format!("Retracted evidence from {}", source),
            Some(String::from(source)),
        );
        removed
    }

    /// Record a prediction and its outcome.
    pub fn record_prediction(&mut self, prediction: Prediction) {
        let previous = self.status;
        if let Some(ref outcome) = prediction.actual_outcome {
            self.actual_outcomes.push(outcome.clone());
        }
        self.predictions.push(prediction);
        self.recompute_fitness();
        self.revise(previous, "Recorded prediction outcome", None);
    }

    pub fn add_prediction(&mut self, prediction: Prediction) {
        self.record_prediction(prediction);
    }

    /// Transition to a new status, recording the revision.
    pub fn transition_to(
        &mut self,
        new_status: HypothesisStatus,
        description: impl Into<String>,
        trigger: Option<String>,
    ) {
        let previous = self.status;
        self.status = new_status;
        self.revised_at = chrono::Utc::now();
        self.revision_history.push(Revision {
            timestamp: self.revised_at,
            description: description.into(),
            previous_status: previous,
            new_status,
            trigger,
        });
    }

    /// Recompute the decomposed fitness score.
    pub fn recompute_fitness(&mut self) {
        let support_len = self.supporting_evidence.len() as f32;
        let contradict_len = self.contradicting_evidence.len() as f32;
        let total_ev = support_len + contradict_len;

        let empirical = if total_ev == 0.0 {
            0.5
        } else {
            let support_conf: f32 = self.supporting_evidence.iter().map(|e| e.confidence).sum();
            let contradict_conf: f32 = self
                .contradicting_evidence
                .iter()
                .map(|e| e.confidence)
                .sum();
            (0.5 + 0.5 * ((support_conf - contradict_conf) / total_ev)).clamp(0.0, 1.0)
        };

        let resolved_preds: Vec<&Prediction> = self
            .predictions
            .iter()
            .filter(|p| p.correct.is_some())
            .collect();
        let (pred_success, failed_preds_penalty) = if resolved_preds.is_empty() {
            (0.5, 0.0)
        } else {
            let succ = resolved_preds
                .iter()
                .filter(|p| p.correct == Some(true))
                .count() as f32;
            let fail = resolved_preds
                .iter()
                .filter(|p| p.correct == Some(false))
                .count() as f32;
            let s_ratio = succ / resolved_preds.len() as f32;
            let f_penalty = (fail * 0.15).min(0.50);
            (s_ratio, f_penalty)
        };

        let contra_penalty = (contradict_len * 0.10).min(0.40);

        let composite = (0.20 * self.fitness_breakdown.semantic_fit
            + 0.15 * self.fitness_breakdown.ontological_fit
            + 0.15 * self.fitness_breakdown.logical_consistency
            + 0.25 * empirical
            + 0.25 * pred_success
            - contra_penalty
            - failed_preds_penalty)
            .clamp(0.0, 1.0);

        self.fitness_breakdown = FitnessBreakdown {
            semantic_fit: self.fitness_breakdown.semantic_fit,
            ontological_fit: self.fitness_breakdown.ontological_fit,
            logical_consistency: self.fitness_breakdown.logical_consistency,
            empirical_support: empirical,
            predictive_success: pred_success,
            outcome_success: self.fitness_breakdown.outcome_success,
            contradiction_penalty: contra_penalty,
            failed_prediction_penalty: failed_preds_penalty,
            composite_fitness: composite,
        };

        self.fitness = composite;
    }

    /// Resolve a pending prediction: record what actually happened and whether
    /// it matched, then let fitness absorb it.
    pub fn resolve_prediction(
        &mut self,
        index: usize,
        actual_outcome: impl Into<String>,
        correct: bool,
    ) -> bool {
        let previous = self.status;
        let Some(pred) = self.predictions.get_mut(index) else {
            return false;
        };
        if pred.correct.is_some() {
            return false;
        }
        pred.actual_outcome = Some(actual_outcome.into());
        pred.observed_at = Some(chrono::Utc::now());
        pred.correct = Some(correct);
        let statement = pred.statement.clone();
        self.recompute_fitness();
        self.revise(
            previous,
            format!(
                "Resolved prediction {} ({}): {}",
                index,
                if correct { "correct" } else { "WRONG" },
                statement
            ),
            None,
        );
        true
    }

    /// Authority-driven status transition (e.g. accept/reject a hypothesis).
    /// Records a revision capturing previous -> new status with a trigger,
    /// mirroring the evidence-driven transitions (`add_supporting_evidence`,
    /// `resolve_prediction`). Fitness is recomputed first so the snapshot
    /// reflects the new state.
    pub fn set_status(&mut self, to: HypothesisStatus, trigger: impl Into<String>) {
        let previous = self.status;
        self.status = to;
        self.recompute_fitness();
        self.revise(
            previous,
            format!("status -> {}", to.as_str()),
            Some(trigger.into()),
        );
    }

    /// Predictions still awaiting an outcome, with their index so they can be
    /// resolved by position.
    pub fn open_predictions(&self) -> Vec<(usize, &Prediction)> {
        self.predictions
            .iter()
            .enumerate()
            .filter(|(_, p)| p.correct.is_none())
            .collect()
    }

    /// Convenience: total evidence count.
    pub fn evidence_count(&self) -> usize {
        self.supporting_evidence.len() + self.contradicting_evidence.len()
    }

    /// Convenience: unresolved predictions.
    pub fn pending_predictions(&self) -> usize {
        self.predictions
            .iter()
            .filter(|p| p.correct.is_none())
            .count()
    }

    /// Record a revision, given the status that held BEFORE the caller changed it.
    fn revise(
        &mut self,
        previous: HypothesisStatus,
        description: impl Into<String>,
        trigger: Option<String>,
    ) {
        self.revised_at = chrono::Utc::now();
        self.revision_history.push(Revision {
            timestamp: self.revised_at,
            description: description.into(),
            previous_status: previous,
            new_status: self.status,
            trigger,
        });
    }
}

/// Minimal coherence profile for kernel use.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CoherenceProfile {
    pub semantic: f32,
    pub logical: f32,
    pub temporal: f32,
    pub causal: f32,
    pub procedural: f32,
    pub empirical: f32,
}

impl CoherenceProfile {
    pub fn new() -> Self {
        Self {
            semantic: 0.5,
            logical: 0.5,
            temporal: 0.5,
            causal: 0.5,
            procedural: 0.5,
            empirical: 0.5,
        }
    }

    pub fn composite(&self) -> f32 {
        (self.semantic
            + self.logical
            + self.temporal
            + self.causal
            + self.procedural
            + self.empirical)
            / 6.0
    }

    pub fn set(&mut self, label: &str, score: f32, _weight: f32) {
        match label {
            "semantic" => self.semantic = score,
            "logical" => self.logical = score,
            "temporal" => self.temporal = score,
            "causal" => self.causal = score,
            "procedural" => self.procedural = score,
            "empirical" => self.empirical = score,
            _ => {}
        }
    }
}

pub mod equality;
pub mod grounding;
pub mod guided;
pub mod memory;
pub mod ngram;
pub mod patterns;
pub mod semantic;

pub use memory::{
    decide, memory_strength, promote, Memory, MemoryStatus, Promotion, PromotionCounts, Thresholds,
};
pub use patterns::{
    backtest, backtest_in_family, detect, detect_windowed, family_band, pattern_as_delta,
    pattern_as_fact, Backtest, Band, CandidatePattern, CertifiedPattern, NumericSummary,
    PatternReport, ValueKind,
};
