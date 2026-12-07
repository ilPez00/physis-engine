//! Semantic substrate: typed assertions + incremental truth maintenance.
//!
//! Layered substrate over canonical observations. This module implements
//! M1/M2 of Operation Prometheus II: assertions with provenance, derived
//! knowledge with justification records, multi-justification support,
//! retraction with propagation, cycle detection, and bounded explanations.
//!
//! It does NOT duplicate the kernel store; it is an in-memory reasoning
//! surface that cites observation seqs and revision ids.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

/// Derived path: (source, target, path edges).
pub type DerivedPath = (String, String, Vec<(String, String)>);

/// Epistemic status of an assertion. Unknown is explicit, never false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssertionStatus {
    Observed,
    Derived,
    Retracted,
    Stale,
    Unknown,
    Refuted,
}

impl AssertionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "OBSERVED",
            Self::Derived => "DERIVED",
            Self::Retracted => "RETRACTED",
            Self::Stale => "STALE",
            Self::Unknown => "UNKNOWN",
            Self::Refuted => "REFUTED",
        }
    }
}

/// A typed proposition over the world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assertion {
    pub key: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub status: AssertionStatus,
    pub confidence: f32,
    /// Observation seqs supporting this assertion.
    pub evidence: Vec<u64>,
    pub revision: Option<String>,
    /// Justification ids that support a derived assertion.
    pub justification_ids: Vec<String>,
}

impl Assertion {
    pub fn observed(
        key: impl Into<String>,
        subject: impl Into<String>,
        predicate: impl Into<String>,
        object: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
            status: AssertionStatus::Observed,
            confidence: 1.0,
            evidence: Vec::new(),
            revision: None,
            justification_ids: Vec::new(),
        }
    }
}

/// One derivation record: conclusion supported by premises via a rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Justification {
    pub id: String,
    pub rule_id: String,
    pub conclusion: String,
    pub premises: Vec<String>,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Explanation {
    pub conclusion: String,
    pub status: AssertionStatus,
    pub justifications: Vec<Justification>,
    pub premises: Vec<String>,
    pub evidence: Vec<u64>,
    pub invalid_justifications: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportChange {
    pub assertion: String,
    pub status: AssertionStatus,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmsError {
    MissingPremise(String),
    Cycle(String),
    DuplicateJustification(String),
    ConflictingAssertion(String),
}

impl std::fmt::Display for TmsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingPremise(p) => write!(f, "missing premise: {p}"),
            Self::Cycle(c) => write!(f, "cyclic derivation: {c}"),
            Self::DuplicateJustification(j) => write!(f, "duplicate justification: {j}"),
            Self::ConflictingAssertion(key) => {
                write!(f, "assertion key has a different proposition: {key}")
            }
        }
    }
}

impl std::error::Error for TmsError {}

/// Bounded truth-maintenance surface.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct TruthMaintenance {
    pub assertions: BTreeMap<String, Assertion>,
    pub justifications: BTreeMap<String, Justification>,
    pub conclusion_justifications: BTreeMap<String, Vec<String>>,
    pub premise_to_conclusions: BTreeMap<String, BTreeSet<String>>,
    pub detected_cycles: Vec<Vec<String>>,
    #[serde(default)]
    pub history: Vec<SupportChange>,
}

impl TruthMaintenance {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn assert_observed(&mut self, mut a: Assertion) {
        a.status = AssertionStatus::Observed;
        a.justification_ids = self
            .conclusion_justifications
            .get(&a.key)
            .cloned()
            .unwrap_or_default();
        let key = a.key.clone();
        self.assertions.insert(key.clone(), a);
        self.record_change(&key);
        self.propagate(&key);
    }

    pub fn derive(
        &mut self,
        rule_id: impl Into<String>,
        conclusion: impl Into<String>,
        mut premises: Vec<String>,
        revision: Option<String>,
    ) -> Result<String, TmsError> {
        let rule_id = rule_id.into();
        let conclusion = conclusion.into();
        premises.sort();
        premises.dedup();
        // Cycle detection: conclusion must not already be (transitively) a premise of itself.
        if premises.contains(&conclusion) {
            self.detected_cycles
                .push(vec![conclusion.clone(), conclusion.clone()]);
            return Err(TmsError::Cycle(conclusion));
        }
        // Transitive cycle check.
        for p in &premises {
            if self.reaches(&conclusion, p) {
                self.detected_cycles
                    .push(vec![conclusion.clone(), p.clone()]);
                return Err(TmsError::Cycle(format!("{conclusion} <- {p}")));
            }
        }
        // Premises must exist and be usable. This asks `is_supported`, the same
        // predicate `recompute` uses, so a derivation that is admitted here
        // cannot be judged unsupported the moment evidence arrives. Before
        // this, `Stale` and `Unknown` premises were admitted while
        // `is_supported` rejected them — a conclusion created supported and
        // re-derived as unsupported by the same table.
        for p in &premises {
            match self.assertions.get(p) {
                None => return Err(TmsError::MissingPremise(p.clone())),
                Some(_) if !self.is_supported(p) => {
                    return Err(TmsError::MissingPremise(p.clone()));
                }
                _ => {}
            }
        }
        let jid = format!(
            "just:{}",
            physis_kernel::stable_id(&[
                &rule_id,
                &conclusion,
                &serde_json::to_string(&premises).expect("string list")
            ])
        );
        if self.justifications.contains_key(&jid) {
            return Err(TmsError::DuplicateJustification(jid));
        }
        let j = Justification {
            id: jid.clone(),
            rule_id,
            conclusion: conclusion.clone(),
            premises: premises.clone(),
            revision: revision.clone(),
        };
        self.justifications.insert(jid.clone(), j);
        self.conclusion_justifications
            .entry(conclusion.clone())
            .or_default()
            .push(jid.clone());
        for p in &premises {
            self.premise_to_conclusions
                .entry(p.clone())
                .or_default()
                .insert(conclusion.clone());
        }
        // Ensure conclusion assertion exists.
        if !self.assertions.contains_key(&conclusion) {
            self.assertions.insert(
                conclusion.clone(),
                Assertion {
                    key: conclusion.clone(),
                    subject: conclusion.clone(),
                    predicate: "derived".into(),
                    object: String::new(),
                    status: AssertionStatus::Derived,
                    confidence: 1.0,
                    evidence: Vec::new(),
                    revision: revision.clone(),
                    justification_ids: vec![jid.clone()],
                },
            );
        } else if let Some(a) = self.assertions.get_mut(&conclusion) {
            if !a.justification_ids.contains(&jid) {
                a.justification_ids.push(jid.clone());
            }
            if matches!(
                a.status,
                AssertionStatus::Stale | AssertionStatus::Unknown | AssertionStatus::Retracted
            ) {
                a.status = AssertionStatus::Derived;
            }
            a.revision = revision.clone().or(a.revision.clone());
        }
        self.record_change(&conclusion);
        self.propagate(&conclusion);
        Ok(jid)
    }

    /// Preserve a typed conclusion without promoting it to an observation.
    pub fn derive_assertion(
        &mut self,
        rule: &str,
        assertion: Assertion,
        premises: Vec<String>,
    ) -> Result<String, TmsError> {
        if let Some(existing) = self.assertions.get(&assertion.key) {
            if existing.predicate != "derived"
                && (existing.subject != assertion.subject
                    || existing.predicate != assertion.predicate
                    || existing.object != assertion.object)
            {
                return Err(TmsError::ConflictingAssertion(assertion.key));
            }
        }
        let id = self.derive(rule, &assertion.key, premises, assertion.revision.clone())?;
        let derived = self
            .assertions
            .get_mut(&assertion.key)
            .expect("derive inserted assertion");
        derived.subject = assertion.subject;
        derived.predicate = assertion.predicate;
        derived.object = assertion.object;
        Ok(id)
    }

    /// Whether `from` can reach `to` via justification premises (conclusion -> premise edges).
    fn reaches(&self, from: &str, to: &str) -> bool {
        // from is a premise; to is the conclusion. Reachability from a conclusion
        // to its premises: if premise `from` is reachable from conclusion `to`.
        let mut seen = BTreeSet::new();
        let mut stack = vec![to.to_string()];
        while let Some(cur) = stack.pop() {
            if cur == from {
                return true;
            }
            if !seen.insert(cur.clone()) {
                continue;
            }
            if let Some(js) = self.conclusion_justifications.get(&cur) {
                for jid in js {
                    if let Some(j) = self.justifications.get(jid) {
                        for p in &j.premises {
                            stack.push(p.clone());
                        }
                    }
                }
            }
        }
        false
    }

    pub fn is_supported(&self, key: &str) -> bool {
        match self.assertions.get(key) {
            None => false,
            Some(a) => !matches!(
                a.status,
                AssertionStatus::Retracted
                    | AssertionStatus::Refuted
                    | AssertionStatus::Stale
                    | AssertionStatus::Unknown
            ),
        }
    }

    /// Retract an assertion (observed or derived). Propagates to dependents.
    pub fn retract(&mut self, key: &str) {
        if let Some(a) = self.assertions.get_mut(key) {
            a.status = AssertionStatus::Retracted;
        }
        self.recompute(key);
        self.record_change(key);
        self.propagate(key);
    }

    fn record_change(&mut self, key: &str) {
        if let Some(a) = self.assertions.get(key) {
            if self.history.len() == 256 {
                self.history.remove(0);
            }
            self.history.push(SupportChange {
                assertion: key.into(),
                status: a.status,
                revision: a.revision.clone(),
            });
        }
    }

    // Revisit a conclusion when another branch changes; a permanent visited
    // set incorrectly keeps diamond conclusions alive after their last support.
    fn propagate(&mut self, key: &str) {
        let mut affected: VecDeque<String> = self
            .premise_to_conclusions
            .get(key)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        while let Some(c) = affected.pop_front() {
            let before = self.assertions.get(&c).map(|a| a.status);
            self.recompute(&c);
            if before != self.assertions.get(&c).map(|a| a.status) {
                self.record_change(&c);
                if let Some(more) = self.premise_to_conclusions.get(&c) {
                    for m in more {
                        if !affected.contains(m) {
                            affected.push_back(m.clone());
                        }
                    }
                }
            }
        }
    }

    fn recompute(&mut self, conclusion: &str) {
        let js = self
            .conclusion_justifications
            .get(conclusion)
            .cloned()
            .unwrap_or_default();
        let mut any_valid = false;
        for jid in &js {
            if let Some(j) = self.justifications.get(jid) {
                if j.premises.iter().all(|p| self.is_supported(p)) {
                    any_valid = true;
                    break;
                }
            }
        }
        if let Some(a) = self.assertions.get_mut(conclusion) {
            if matches!(
                a.status,
                AssertionStatus::Observed | AssertionStatus::Refuted | AssertionStatus::Stale
            ) {
                // observed facts are not retracted by TMS
                return;
            }
            if any_valid {
                a.status = AssertionStatus::Derived;
            } else {
                a.status = AssertionStatus::Retracted;
            }
        }
    }

    pub fn explain(&self, key: &str) -> Option<Explanation> {
        self.explain_bounded(key, 256)
    }

    pub fn explain_bounded(&self, key: &str, limit: usize) -> Option<Explanation> {
        let a = self.assertions.get(key)?;
        let js: Vec<Justification> = self
            .conclusion_justifications
            .get(key)
            .map(|ids| {
                ids.iter()
                    .take(limit)
                    .filter_map(|id| self.justifications.get(id).cloned())
                    .collect()
            })
            .unwrap_or_default();
        let mut premises = BTreeSet::new();
        for j in &js {
            for p in &j.premises {
                premises.insert(p.clone());
            }
        }
        let mut evidence = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![key.to_owned()];
        let mut truncated = self
            .conclusion_justifications
            .get(key)
            .is_some_and(|ids| ids.len() > limit);
        while let Some(current) = pending.pop() {
            if seen.contains(&current) {
                continue;
            }
            if seen.len() >= limit {
                truncated = true;
                break;
            }
            seen.insert(current.clone());
            if let Some(assertion) = self
                .assertions
                .get(&current)
                .filter(|_| self.is_supported(&current))
            {
                evidence.extend(assertion.evidence.iter().copied().take(limit + 1));
                truncated |= assertion.evidence.len() > limit;
                if let Some(ids) = self.conclusion_justifications.get(&current) {
                    for id in ids.iter().take(limit) {
                        let j = &self.justifications[id];
                        if j.premises.iter().all(|p| self.is_supported(p)) {
                            pending.extend(j.premises.iter().cloned());
                        }
                    }
                    truncated |= ids.len() > limit;
                }
            }
        }
        truncated |= evidence.len() > limit;
        let invalid_justifications = js
            .iter()
            .filter(|j| !j.premises.iter().all(|p| self.is_supported(p)))
            .map(|j| j.id.clone())
            .collect();
        Some(Explanation {
            conclusion: key.to_string(),
            status: a.status,
            justifications: js,
            premises: premises.into_iter().collect(),
            evidence: evidence.into_iter().take(limit).collect(),
            invalid_justifications,
            truncated,
        })
    }

    /// Transitive closure over a directed edge list, returning derived pairs
    /// with a representative path (premises). This is a Datalog-style
    /// recursive rule: edge(X,Y), edge(Y,Z) => edge(X,Z).
    pub fn transitive_closure(edges: &[(String, String)]) -> Vec<DerivedPath> {
        // adjacency
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (s, t) in edges {
            adj.entry(s.clone()).or_default().insert(t.clone());
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        // For each source, BFS accumulating path.
        for src in adj.keys().cloned().collect::<Vec<_>>() {
            let mut queue: Vec<(String, Vec<(String, String)>)> = Vec::new();
            for t in adj.get(&src).cloned().unwrap_or_default() {
                queue.push((t.clone(), vec![(src.clone(), t.clone())]));
            }
            while let Some((cur, path)) = queue.pop() {
                if cur == src || !seen.insert((src.clone(), cur.clone())) {
                    continue;
                }
                if cur != src {
                    out.push((src.clone(), cur.clone(), path.clone()));
                }
                if let Some(nexts) = adj.get(&cur) {
                    for n in nexts {
                        let mut np = path.clone();
                        np.push((cur.clone(), n.clone()));
                        queue.push((n.clone(), np));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_assertion() {
        let mut tms = TruthMaintenance::new();
        tms.assert_observed(Assertion::observed("a", "A", "CALLS", "B"));
        assert!(tms.is_supported("a"));
        assert_eq!(tms.assertions["a"].status, AssertionStatus::Observed);
    }

    #[test]
    fn derive_and_explain() {
        let mut tms = TruthMaintenance::new();
        tms.assert_observed(Assertion::observed("ab", "A", "CALLS", "B"));
        tms.assert_observed(Assertion::observed("bc", "B", "CALLS", "C"));
        let jid = tms
            .derive("transitive", "ac", vec!["ab".into(), "bc".into()], None)
            .unwrap();
        assert!(!jid.is_empty());
        let exp = tms.explain("ac").unwrap();
        assert_eq!(exp.status, AssertionStatus::Derived);
        assert_eq!(exp.justifications.len(), 1);
        assert!(exp.premises.contains(&"ab".to_string()));
    }

    #[test]
    fn retraction_propagates() {
        let mut tms = TruthMaintenance::new();
        tms.assert_observed(Assertion::observed("ab", "A", "CALLS", "B"));
        tms.assert_observed(Assertion::observed("bc", "B", "CALLS", "C"));
        tms.derive("transitive", "ac", vec!["ab".into(), "bc".into()], None)
            .unwrap();
        // remove bc
        tms.retract("bc");
        let ac = tms.assertions.get("ac").unwrap();
        assert!(matches!(
            ac.status,
            AssertionStatus::Retracted | AssertionStatus::Stale
        ));
    }

    #[test]
    fn alternative_justification_preserved() {
        let mut tms = TruthMaintenance::new();
        tms.assert_observed(Assertion::observed("ab", "A", "CALLS", "B"));
        tms.assert_observed(Assertion::observed("bc", "B", "CALLS", "C"));
        tms.assert_observed(Assertion::observed("ad", "A", "CALLS", "D"));
        tms.assert_observed(Assertion::observed("dc", "D", "CALLS", "C"));
        tms.derive("p1", "ac", vec!["ab".into(), "bc".into()], None)
            .unwrap();
        tms.derive("p2", "ac", vec!["ad".into(), "dc".into()], None)
            .unwrap();
        // retract one path
        tms.retract("bc");
        let ac = tms.assertions.get("ac").unwrap();
        // alternative path remains
        assert_eq!(ac.status, AssertionStatus::Derived);
    }

    #[test]
    fn unknown_or_stale_premise_cannot_license_a_derivation() {
        // A conclusion is only as supported as its weakest premise. `derive`
        // and `is_supported` must agree on that boundary; when they disagreed,
        // a derivation was admitted from a premise the same table called
        // unsupported.
        let mut tms = TruthMaintenance::new();
        // `assert_observed` forces `Observed`, so these are placed directly:
        // the point is a premise whose status is already recorded as unknown
        // or stale.
        let mut unknown = Assertion::observed("u", "A", "CALLS", "B");
        unknown.status = AssertionStatus::Unknown;
        tms.assertions.insert("u".into(), unknown);
        let mut stale = Assertion::observed("s", "A", "CALLS", "C");
        stale.status = AssertionStatus::Stale;
        tms.assertions.insert("s".into(), stale);

        assert!(!tms.is_supported("u"), "unknown is not support");
        assert!(!tms.is_supported("s"), "stale is not support");
        assert!(tms
            .derive("r", "from-unknown", vec!["u".into()], None)
            .is_err());
        assert!(tms
            .derive("r", "from-stale", vec!["s".into()], None)
            .is_err());
    }

    #[test]
    fn cycle_detected() {
        let mut tms = TruthMaintenance::new();
        tms.assert_observed(Assertion::observed("a", "A", "CALLS", "B"));
        let r = tms.derive("r", "a", vec!["a".into()], None);
        assert!(r.is_err());
    }

    #[test]
    fn transitive_closure_basic() {
        let edges = vec![
            ("A".to_string(), "B".to_string()),
            ("B".to_string(), "C".to_string()),
        ];
        let out = TruthMaintenance::transitive_closure(&edges);
        assert!(out.iter().any(|(s, t, _)| s == "A" && t == "C"));
    }
}
