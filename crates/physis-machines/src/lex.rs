//! lex — the legal / contract machine.
//!
//! Perceive a document as clauses; reduce to **obligation / right / condition**
//! primitives; compose the dependency graph (an obligation `requires` its
//! conditions); elaborate by simulating breach paths — if a condition fails,
//! which obligations can no longer be satisfied.
//!
//! The noise is the dangling condition: required by a clause, defined nowhere.
//! That is not a clause, it is a gap.

use std::collections::HashSet;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Obligation,
    Right,
    Condition,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Obligation => "obligation",
            Kind::Right => "right",
            Kind::Condition => "condition",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Clause {
    pub id: String,
    pub kind: Kind,
    pub text: String,
    /// Condition clause ids this obligation/right depends on.
    pub requires: Vec<String>,
}

/// Obligations with no preconditions — always due.
pub fn unconditional_obligations(clauses: &[Clause]) -> Vec<String> {
    clauses
        .iter()
        .filter(|c| c.kind == Kind::Obligation && c.requires.is_empty())
        .map(|c| c.id.clone())
        .collect()
}

/// Given failed condition ids, the obligations that can no longer be satisfied.
pub fn breach_paths(clauses: &[Clause], failed: &[String]) -> Vec<String> {
    let failed: HashSet<&str> = failed.iter().map(String::as_str).collect();
    clauses
        .iter()
        .filter(|c| c.kind == Kind::Obligation)
        .filter(|c| c.requires.iter().any(|r| failed.contains(r.as_str())))
        .map(|c| c.id.clone())
        .collect()
}

/// Conditions referenced but never defined — the unhandled contingencies.
pub fn dangling_conditions(clauses: &[Clause]) -> Vec<String> {
    let defined: HashSet<&str> = clauses
        .iter()
        .filter(|c| c.kind == Kind::Condition)
        .map(|c| c.id.as_str())
        .collect();
    let mut missing: Vec<String> = clauses
        .iter()
        .flat_map(|c| c.requires.iter())
        .filter(|r| !defined.contains(r.as_str()))
        .cloned()
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

/// One observation per clause. A clause whose requirements are all defined is
/// coherent; a clause depending on a gap is not.
pub fn observations(clauses: &[Clause]) -> Vec<Observation> {
    let dangling: HashSet<String> = dangling_conditions(clauses).into_iter().collect();
    clauses
        .iter()
        .map(|c| {
            let gaps: Vec<&str> = c
                .requires
                .iter()
                .filter(|r| dangling.contains(r.as_str()))
                .map(String::as_str)
                .collect();
            let coherence: Coherence = if gaps.is_empty() { 1 } else { -1 };
            primitive(
                "lex",
                c.kind.label(),
                &c.id,
                coherence,
                if gaps.is_empty() {
                    format!("{}: {}", c.kind.label(), c.text)
                } else {
                    format!(
                        "{}: {} (dangling: {})",
                        c.kind.label(),
                        c.text,
                        gaps.join(", ")
                    )
                },
            )
        })
        .collect()
}

/// Elaborate: an obligation that a failed condition blocks is a breach.
pub fn reduce(clauses: &[Clause], failed: &[String]) -> f32 {
    let blocked = breach_paths(clauses, failed).len();
    let dangling = dangling_conditions(clauses).len();
    -((blocked + dangling) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, kind: Kind, requires: &[&str]) -> Clause {
        Clause {
            id: id.into(),
            kind,
            text: id.into(),
            requires: requires.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn contract() -> Vec<Clause> {
        vec![
            c("pay", Kind::Obligation, &["delivered"]),
            c("deliver", Kind::Obligation, &[]),
            c("delivered", Kind::Condition, &[]),
            c("warranty", Kind::Right, &["registered"]),
        ]
    }

    #[test]
    fn unconditional_breach_and_dangling_are_distinct_findings() {
        let clauses = contract();
        assert_eq!(unconditional_obligations(&clauses), vec!["deliver"]);
        assert_eq!(breach_paths(&clauses, &["delivered".into()]), vec!["pay"]);
        assert_eq!(dangling_conditions(&clauses), vec!["registered"]);
    }

    #[test]
    fn a_clause_resting_on_a_gap_is_incoherent() {
        let obs = observations(&contract());
        let find = |id: &str| obs.iter().find(|o| o.subject.ends_with(id)).unwrap();
        assert_eq!(find("pay").get("coherence"), Some("1"));
        assert_eq!(find("warranty").get("coherence"), Some("-1"));
        assert_eq!(reduce(&contract(), &[]), -1.0);
    }
}
