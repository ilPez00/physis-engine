//! Bounded read-only discovery over supplied evidence references.
//! Proposals are suggestions, not approvals, executions, or verification receipts.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvestigationProposal {
    pub id: String,
    pub triggering_evidence: Vec<String>,
    pub hypothesis: String,
    pub expected_benefit: String,
    pub required_information: Vec<String>,
    pub suggested_action: String,
    /// Heuristic work units, not a measured runtime or monetary estimate.
    pub estimated_cost: f32,
    pub verification_criteria: Vec<String>,
    pub source_category: DiscoveryCategory,
    pub discovered_at: String,
    pub approved: bool,
    pub verified: bool,
    pub supersedes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiscoveryCategory {
    FailedVerification,
    RepeatedError,
    Contradiction,
    StaleObservation,
    OrphanEntity,
    UnresolvedTask,
    CompressionOpportunity,
    InefficientOperation,
    Interpolation,
    Mutation,
}

impl DiscoveryCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::FailedVerification => "FAILED_VERIFICATION",
            Self::RepeatedError => "REPEATED_ERROR",
            Self::Contradiction => "CONTRADICTION",
            Self::StaleObservation => "STALE_OBSERVATION",
            Self::OrphanEntity => "ORPHAN_ENTITY",
            Self::UnresolvedTask => "UNRESOLVED_TASK",
            Self::CompressionOpportunity => "COMPRESSION_OPPORTUNITY",
            Self::InefficientOperation => "INEFFICIENT_OPERATION",
            Self::Interpolation => "INTERPOLATION",
            Self::Mutation => "MUTATION",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryBudget {
    pub max_observations: usize,
    /// Bounds the retained queue as well as new proposals.
    pub max_proposals: usize,
    pub max_duration_ms: u64,
    /// Does not grant execution authority. Execution still requires runtime.
    pub allow_execution: bool,
}

impl Default for DiscoveryBudget {
    fn default() -> Self {
        Self {
            max_observations: 1000,
            max_proposals: 10,
            max_duration_ms: 100,
            allow_execution: false,
        }
    }
}

#[derive(Default)]
pub struct AttentionScanner {
    pub trigger_index: BTreeMap<String, Vec<String>>,
    pub proposals: Vec<InvestigationProposal>,
    pub budget: DiscoveryBudget,
    pub active_mutation: bool,
    pub examined: usize,
    pub truncated: bool,
}

impl AttentionScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// The caller resolves references against its canonical snapshot. Unknown
    /// references are rejected; no data is fetched or mutated by this scanner.
    pub fn discover(
        &mut self,
        evidence_refs: &[String],
        failure_refs: &[String],
        contradiction_refs: &[String],
        stale_refs: &[String],
        orphan_refs: &[String],
    ) -> Vec<InvestigationProposal> {
        self.examined = 0;
        self.truncated = false;
        if self.active_mutation
            || self.budget.max_duration_ms == 0
            || self.budget.max_observations == 0
            || self.budget.max_proposals == 0
        {
            self.truncated = true;
            return Vec::new();
        }
        let start = Instant::now();
        let duration = Duration::from_millis(self.budget.max_duration_ms);
        let mut known = HashSet::new();
        for reference in evidence_refs.iter().take(self.budget.max_observations) {
            if start.elapsed() >= duration {
                self.truncated = true;
                return Vec::new();
            }
            known.insert(reference.as_str());
        }
        let candidates = [
            (DiscoveryCategory::FailedVerification, failure_refs),
            (DiscoveryCategory::Contradiction, contradiction_refs),
            (DiscoveryCategory::StaleObservation, stale_refs),
            (DiscoveryCategory::OrphanEntity, orphan_refs),
        ];
        let mut out = Vec::new();
        for (category, references) in candidates {
            for reference in references {
                if self.examined >= self.budget.max_observations
                    || start.elapsed() >= duration
                    || self.proposals.len() >= self.budget.max_proposals
                {
                    self.truncated = true;
                    return out;
                }
                self.examined += 1;
                if !known.contains(reference.as_str()) {
                    continue;
                }
                let id = crate::stable_id(&["investigation", category.label(), reference]);
                if self.trigger_index.contains_key(&id) {
                    continue;
                }
                let proposal = InvestigationProposal {
                    id: id.clone(),
                    triggering_evidence: vec![reference.clone()],
                    hypothesis: format!(
                        "Investigate {} recorded at {}",
                        category.label(),
                        reference
                    ),
                    expected_benefit: "Determine whether the recorded condition still holds".into(),
                    required_information: vec!["Source observation and current revision".into()],
                    suggested_action:
                        "Inspect source evidence before choosing a validation command".into(),
                    estimated_cost: 1.0,
                    verification_criteria: vec![
                        "A recorded validation outcome for this evidence and revision".into(),
                    ],
                    source_category: category,
                    discovered_at: chrono::Utc::now().to_rfc3339(),
                    approved: false,
                    verified: false,
                    supersedes: None,
                };
                self.trigger_index
                    .insert(id, proposal.triggering_evidence.clone());
                self.proposals.push(proposal.clone());
                out.push(proposal);
            }
        }
        out
    }

    pub fn propose(&self, id: &str) -> Option<InvestigationProposal> {
        self.proposals.iter().find(|p| p.id == id).cloned()
    }

    pub fn preview(&self, proposal: &InvestigationProposal) -> Vec<String> {
        vec![
            format!("PROPOSAL: {}", proposal.id),
            format!("hypothesis: {}", proposal.hypothesis),
            format!("evidence: {}", proposal.triggering_evidence.join(", ")),
            format!(
                "verification: {}",
                proposal.verification_criteria.join("; ")
            ),
        ]
    }

    pub fn approve(&mut self, _id: &str) -> Result<(), &'static str> {
        Err("approval requires canonical runtime authorization; discovery is read-only")
    }

    pub fn execute(&self, _id: &str) -> Result<(), &'static str> {
        if !self.budget.allow_execution {
            return Err("execution disabled by discovery budget");
        }
        Err("execution requires canonical runtime preview, approval, and receipt")
    }

    pub fn verify(&self, _id: &str, _criteria: &[String]) -> Result<(), &'static str> {
        Err("verification requires a recorded runtime outcome, not caller-supplied strings")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_proposes_from_failure_evidence() {
        let mut scanner = AttentionScanner::new();
        let evidence = vec!["obs:42".to_string()];
        let proposals = scanner.discover(&evidence, &evidence, &[], &[], &[]);
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].triggering_evidence, evidence);
        assert!(!proposals[0].approved && !proposals[0].verified);
        assert!(scanner
            .preview(&proposals[0])
            .iter()
            .any(|s| s.contains("obs:42")));
    }

    #[test]
    fn active_mutation_guard_prevents_interference() {
        let mut scanner = AttentionScanner::new();
        scanner.active_mutation = true;
        let evidence = vec!["obs:1".into()];
        assert!(scanner
            .discover(&evidence, &evidence, &[], &[], &[])
            .is_empty());
        assert!(scanner.approve("missing").is_err());
    }

    #[test]
    fn strings_and_public_flags_cannot_certify_execution() {
        let mut scanner = AttentionScanner::new();
        let evidence = vec!["obs:1".into()];
        let p = scanner
            .discover(&evidence, &evidence, &[], &[], &[])
            .remove(0);
        scanner.proposals[0].approved = true;
        assert!(scanner.execute(&p.id).is_err());
        scanner.budget.allow_execution = true;
        assert!(scanner.execute(&p.id).is_err());
        assert!(scanner.verify(&p.id, &p.verification_criteria).is_err());
    }

    #[test]
    fn proposals_and_scan_are_bounded_and_stale_orphans_supported() {
        let mut scanner = AttentionScanner::new();
        scanner.budget.max_proposals = 2;
        let evidence = vec![
            "obs:stale".into(),
            "entity:orphan".into(),
            "obs:extra".into(),
        ];
        let p = scanner.discover(&evidence, &[], &[], &evidence[..1], &evidence[1..]);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].source_category, DiscoveryCategory::StaleObservation);
        assert_eq!(p[1].source_category, DiscoveryCategory::OrphanEntity);
        assert!(scanner.truncated);
        assert_eq!(scanner.proposals.len(), 2);
    }
}
