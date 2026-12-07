//! Shared bounded object inspection over the existing snapshot, event log and
//! Act transaction log. No GUI-specific history and no inferred causal reasons.

use std::collections::BTreeSet;

use physis_kernel::attention::{AttentionScanner, DiscoveryBudget, InvestigationProposal};
use physis_kernel::lineage::{affected_objects, CausalLineage};
use serde::Serialize;

use crate::Runtime;

const MAX_ROWS: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct ObservationView {
    pub seq: u64,
    pub at: String,
    pub source: String,
    pub subject: String,
    pub body: String,
    pub body_truncated: bool,
    pub produced_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventView {
    pub seq: u64,
    pub at: String,
    pub actor: String,
    pub recorded_justification: Option<String>,
    pub base_revision: Option<String>,
    pub evidence: Vec<u64>,
    pub affected_objects: Vec<String>,
}

/// An existing Act transaction is the receipt; content/undo backups are not exposed.
#[derive(Debug, Clone, Serialize)]
pub struct ActionView {
    pub id: String,
    pub at: String,
    pub description: String,
    pub verified: bool,
    pub observed: String,
    pub affected_objects: Vec<String>,
    pub reversible: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RelationshipView {
    pub source: String,
    pub target: String,
    pub predicate: String,
    pub confidence: f32,
    pub evidence: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObjectInspection {
    pub id: String,
    pub exists: bool,
    pub kind: Option<String>,
    pub label: Option<String>,
    pub revision: Option<String>,
    pub observations: Vec<ObservationView>,
    pub events: Vec<EventView>,
    pub actions: Vec<ActionView>,
    pub relationships: Vec<RelationshipView>,
    pub corrections: Vec<crate::corrections::HumanCorrection>,
    pub recorded_justifications: Vec<String>,
    pub truncated: bool,
    pub event_log_truncated: bool,
    pub snapshot_stale: bool,
}

fn action_objects(op: &physis_act::Op) -> Vec<String> {
    let paths = match op {
        physis_act::Op::Move { from, to } | physis_act::Op::Copy { from, to } => {
            vec![from.as_str(), to.as_str()]
        }
        _ => vec![op.target()],
    };
    paths.into_iter().map(|p| format!("file:{p}")).collect()
}

impl From<&physis_act::Transaction> for ActionView {
    fn from(tx: &physis_act::Transaction) -> Self {
        Self {
            id: tx.id.clone(),
            at: tx.at.clone(),
            description: tx.description.clone(),
            verified: tx.verified,
            observed: tx.observed.clone(),
            affected_objects: action_objects(&tx.op),
            reversible: tx.reversible,
        }
    }
}

impl Runtime {
    /// Reads the same records used by History and Act. `limit` is per section.
    /// Missing records remain empty; absence is never proof of no prior cause.
    pub fn inspect_object(&self, id: &str, limit: usize) -> anyhow::Result<ObjectInspection> {
        let limit = limit.min(MAX_ROWS);
        let entity = self.snap.entities.get(id);
        let mut report = ObjectInspection {
            id: id.into(),
            exists: entity.is_some(),
            kind: entity.map(|e| e.kind.clone()),
            label: entity.map(|e| e.label.clone()),
            revision: self.snap.revision.clone(),
            observations: vec![],
            events: vec![],
            actions: vec![],
            relationships: vec![],
            corrections: vec![],
            recorded_justifications: vec![],
            truncated: false,
            event_log_truncated: false,
            snapshot_stale: false,
        };
        let mut evidence: BTreeSet<u64> = entity
            .into_iter()
            .flat_map(|e| e.evidence.iter().copied())
            .collect();
        for edge in &self.snap.edges {
            if edge.source.0 == id || edge.target.0 == id {
                if report.relationships.len() >= limit {
                    report.truncated = true;
                    continue;
                }
                evidence.extend(edge.provenance.iter());
                report.relationships.push(RelationshipView {
                    source: edge.source.0.clone(),
                    target: edge.target.0.clone(),
                    predicate: edge.predicate.as_str().into(),
                    confidence: edge.confidence,
                    evidence: edge.provenance.clone(),
                });
            }
        }
        let (events, truncated) = physis_store::load_events(&self.paths.events());
        report.event_log_truncated = truncated;
        let event_revision = (!events.is_empty()).then(|| physis_store::revision_for(&events).id.0);
        report.snapshot_stale = event_revision != self.snap.revision;
        for step in CausalLineage::from_events(&events)
            .lineage(id)
            .into_iter()
            .take(limit.saturating_add(1))
        {
            if report.events.len() >= limit {
                report.truncated = true;
                break;
            }
            let event = step.event;
            evidence.extend(event.evidence.iter());
            // An action receipt's cause ("action tx-…") is a description of
            // what the engine did, not a reason an agent recorded. Listing it
            // as a justification would attribute intent the log never stated.
            let reason = (!event.cause.is_empty() && !event.cause.starts_with("action "))
                .then(|| event.cause.clone());
            if let Some(ref reason) = reason {
                report.recorded_justifications.push(reason.clone());
            }
            report.events.push(EventView {
                seq: event.seq,
                at: event.at.to_rfc3339(),
                actor: event.actor.0.clone(),
                recorded_justification: reason,
                base_revision: event.delta.base_revision.as_ref().map(|r| r.0.clone()),
                evidence: event.evidence.clone(),
                affected_objects: affected_objects(&event.delta).into_iter().collect(),
            });
        }
        let history = physis_act::ActEngine::new(&self.tree).history()?;
        for tx in history
            .iter()
            .rev()
            .filter(|tx| action_objects(&tx.op).iter().any(|o| o == id))
        {
            if report.actions.len() >= limit {
                report.truncated = true;
                break;
            }
            report.actions.push(ActionView::from(tx));
        }
        let corrections = self.corrections(id)?;
        if corrections.len() > limit {
            report.truncated = true;
        }
        report.corrections = corrections.into_iter().rev().take(limit).collect();
        let write_subject = id.strip_prefix("file:").map(|path| format!("write|{path}"));
        for observation in self.snap.observations.iter().rev().filter(|o| {
            evidence.contains(&o.seq)
                || o.subject == id
                || write_subject.as_deref() == Some(o.subject.as_str())
        }) {
            if report.observations.len() >= limit {
                report.truncated = true;
                break;
            }
            let body: String = observation.body.chars().take(2000).collect();
            report.observations.push(ObservationView {
                seq: observation.seq,
                at: observation.at.to_rfc3339(),
                source: observation.source.0.clone(),
                subject: observation.subject.clone(),
                body_truncated: body.len() < observation.body.len(),
                body,
                produced_by: observation.produced_by.clone(),
            });
        }
        Ok(report)
    }

    /// Only recorded exec failures become proposals. No string similarity,
    /// invented tasks, automatic execution, or mutation of the world.
    pub fn attention(&self, budget: DiscoveryBudget) -> AttentionReport {
        let start = std::time::Instant::now();
        let mut evidence = Vec::new();
        let mut failures = Vec::new();
        let mut observations_scanned = 0;
        let mut truncated = false;
        for observation in self.snap.observations.iter().rev() {
            if observations_scanned >= budget.max_observations
                || start.elapsed().as_millis() >= u128::from(budget.max_duration_ms)
            {
                truncated = true;
                break;
            }
            observations_scanned += 1;
            if observation.source.0 == "exec"
                && observation.subject.starts_with("receipt:")
                && observation
                    .body
                    .split_whitespace()
                    .any(|v| v == "verdict=fail")
            {
                let reference = format!("observation:{}", observation.seq);
                evidence.push(reference.clone());
                failures.push(reference);
            }
        }
        let remaining_ms = budget
            .max_duration_ms
            .saturating_sub(start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
        let mut scanner = AttentionScanner::new();
        scanner.budget = DiscoveryBudget {
            max_duration_ms: remaining_ms,
            ..budget
        };
        let proposals = scanner.discover(&evidence, &failures, &[], &[], &[]);
        AttentionReport {
            revision: self.snap.revision.clone(),
            observations_scanned,
            truncated: truncated || scanner.truncated,
            proposals,
            execution_supported: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AttentionReport {
    pub revision: Option<String>,
    pub observations_scanned: usize,
    pub truncated: bool,
    pub proposals: Vec<InvestigationProposal>,
    pub execution_supported: bool,
}

/// Translate native hypothesis semantics above the kernel dependency boundary.
/// Confirmation/certification are not substitutes for an executed verification.
pub fn inspect_hypothesis(
    h: &physis_reasoning::Hypothesis,
) -> physis_kernel::epistemic::EpistemicClaim {
    use physis_kernel::epistemic::{EpistemicClaim, EpistemicStatus, VerificationState};
    use physis_reasoning::HypothesisStatus;
    let mut claim = EpistemicClaim::from_refs(
        &h.id,
        &h.statement,
        h.provenance.iter().cloned().collect(),
        h.supporting_evidence
            .iter()
            .map(|e| e.source.clone())
            .collect(),
        h.contradicting_evidence
            .iter()
            .map(|e| e.source.clone())
            .collect(),
    );
    match h.status {
        HypothesisStatus::Superseded => {
            claim.observation_status = EpistemicStatus::Stale;
            claim.verification_state = VerificationState::Stale;
        }
        HypothesisStatus::Failed => {
            // Failed can be set by a human rejection; it is not proof of an
            // independently observed refutation. The raw status remains on h.
            claim.verification_state = VerificationState::Uncertain;
        }
        _ => {}
    }
    claim
}
