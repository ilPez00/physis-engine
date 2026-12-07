//! elenchus — the dialogue / dialectic machine. Socratic cross-examination.
//!
//! Perceive statements; reduce to Toulmin primitives — **claim / warrant /
//! rebuttal**; compose an argument graph; elaborate by finding the weak points:
//! a claim nobody supported, and a claim a rebuttal contests.
//!
//! A claim is coherent only if warranted and unrefuted. Refutation dominates:
//! one rebuttal outweighs any number of warrants.

use physis_kernel::Observation;

use crate::{primitive, Coherence};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Claim,
    /// Supports the claim it `targets`.
    Warrant,
    /// Contests the claim it `targets`.
    Rebuttal,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Claim => "claim",
            Kind::Warrant => "warrant",
            Kind::Rebuttal => "rebuttal",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Statement {
    pub id: String,
    pub kind: Kind,
    pub text: String,
    pub target: Option<String>,
}

/// The standing a claim earned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Supported,
    Unsupported,
    Contested,
}

impl Standing {
    pub fn coherence(self) -> Coherence {
        match self {
            Standing::Supported => 1,
            Standing::Unsupported => 0,
            Standing::Contested => -1,
        }
    }
}

/// Standing for each claim, from the warrants/rebuttals pointing at it.
pub fn evaluate(statements: &[Statement]) -> Vec<(String, Standing)> {
    let mut out = Vec::new();
    for s in statements.iter().filter(|s| s.kind == Kind::Claim) {
        let mut warranted = false;
        let mut rebutted = false;
        for o in statements {
            if o.target.as_deref() == Some(s.id.as_str()) {
                match o.kind {
                    Kind::Warrant => warranted = true,
                    Kind::Rebuttal => rebutted = true,
                    Kind::Claim => {}
                }
            }
        }
        out.push((
            s.id.clone(),
            if rebutted {
                Standing::Contested
            } else if warranted {
                Standing::Supported
            } else {
                Standing::Unsupported
            },
        ));
    }
    out
}

/// Claims asserted with no warrant and no rebuttal — the questions to press.
pub fn unsupported_claims(statements: &[Statement]) -> Vec<String> {
    evaluate(statements)
        .into_iter()
        .filter(|(_, st)| *st == Standing::Unsupported)
        .map(|(id, _)| id)
        .collect()
}

/// Claims a rebuttal contests — where the argument must be recalibrated.
pub fn contested_claims(statements: &[Statement]) -> Vec<String> {
    evaluate(statements)
        .into_iter()
        .filter(|(_, st)| *st == Standing::Contested)
        .map(|(id, _)| id)
        .collect()
}

/// One observation per claim, carrying its standing. Warrants and rebuttals are
/// edges, not primitives: the claim is what the argument is about.
pub fn observations(statements: &[Statement]) -> Vec<Observation> {
    evaluate(statements)
        .into_iter()
        .map(|(id, standing)| {
            let text = statements
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.text.clone())
                .unwrap_or_default();
            primitive(
                "elenchus",
                "claim",
                &id,
                standing.coherence(),
                format!("claim: {text} ({standing:?})"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(id: &str, kind: Kind, target: Option<&str>) -> Statement {
        Statement {
            id: id.into(),
            kind,
            text: id.into(),
            target: target.map(|s| s.into()),
        }
    }

    #[test]
    fn standing_reflects_warrants_and_a_rebuttal_dominates() {
        let s = vec![
            st("c1", Kind::Claim, None),
            st("w1", Kind::Warrant, Some("c1")),
            st("c2", Kind::Claim, None),
            st("w2", Kind::Warrant, Some("c2")),
            st("r2", Kind::Rebuttal, Some("c2")),
            st("c3", Kind::Claim, None),
        ];
        let eval: std::collections::HashMap<_, _> = evaluate(&s).into_iter().collect();
        assert_eq!(eval["c1"], Standing::Supported);
        assert_eq!(eval["c2"], Standing::Contested);
        assert_eq!(eval["c3"], Standing::Unsupported);
        assert_eq!(unsupported_claims(&s), vec!["c3"]);
        assert_eq!(contested_claims(&s), vec!["c2"]);
    }

    #[test]
    fn the_three_standings_reach_the_observations() {
        let s = vec![
            st("c1", Kind::Claim, None),
            st("w1", Kind::Warrant, Some("c1")),
            st("c2", Kind::Claim, None),
            st("r2", Kind::Rebuttal, Some("c2")),
            st("c3", Kind::Claim, None),
        ];
        let obs = observations(&s);
        assert_eq!(
            obs.len(),
            3,
            "warrants and rebuttals are edges, not primitives"
        );
        assert_eq!(obs[0].get("coherence"), Some("1"));
        assert_eq!(obs[1].get("coherence"), Some("-1"));
        assert_eq!(obs[2].get("coherence"), Some("0"));
    }
}
