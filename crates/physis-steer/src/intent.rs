//! [`SteeringIntent`] — the typed data a human manipulates directly.
//!
//! Spaceship lesson (`src/text/dimension.ts`, `future-knobs.ts`): a control
//! is `{ dimension, position, strength }` — plain values a drag writes, that
//! the *next* deterministic consumer reads. No prompt is issued per movement.
//! Here the consumer is the fold, not a completion model.

use serde::{Deserialize, Serialize};

/// What the human selected and how they want the future shaped.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SteeringIntent {
    /// The entity under the cursor. Canonical id, e.g. `place:milazzo`.
    pub focus: String,
    /// Facts that must survive every candidate, each citing the observation
    /// seq that supports it. A pin whose evidence no longer supports the
    /// subject is reported as lost, never silently ignored.
    #[serde(default)]
    pub pins: Vec<Pin>,
    /// Non-negotiables. A candidate that fails any constraint is reported
    /// with its failing receipt, never silently dropped from the report.
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    /// Tuned knobs from the fixed catalog. Weights are 0.0..=1.0; ranking is
    /// a weighted sum over these — a heuristic, labelled as such everywhere
    /// it is printed.
    #[serde(default)]
    pub objectives: Vec<Objective>,
    /// The counterfactual being steered.
    #[serde(default)]
    pub branch: BranchSpec,
}

/// A pinned fact: the subject and the observation seq the human pinned.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pin {
    pub subject: String,
    pub evidence: u64,
}

/// One non-negotiable. Each variant is machine-checkable against a
/// snapshot — no prose, no model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Constraint {
    /// The kernel invariant suite must pass on the branch's log view
    /// (observation monotonicity across the synthetic rows included).
    InvariantsHold,
    /// This typed edge must exist on the branch.
    EdgeRequired {
        from: String,
        pred: String,
        to: String,
    },
    /// This typed edge must NOT exist on the branch. The cross-domain demo's
    /// acceptance test ("no fabricated CAUSES edge") is exactly this
    /// constraint, checked per candidate instead of once.
    EdgeAbsent {
        from: String,
        pred: String,
        to: String,
    },
    /// A bounded resource must stay under its cap. `Cost` is measured by the
    /// proxy documented in [`evaluate`] — an estimate, labelled.
    Budget { kind: BudgetKind, cap: u64 },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BudgetKind {
    /// Estimated context tokens for the candidate's packet (proxy: entity +
    /// edge count × 12, the heuristic the compile stack already labels as a
    /// heuristic).
    Tokens,
    /// Graph hops allowed when scoring coverage.
    Hops,
}

/// One knob. The catalog is fixed (`ObjectiveDimension`) — Spaceship's
/// `CATALOG` is likewise a fixed enum with model-picked *membership*, not
/// model-invented axes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Objective {
    pub dimension: ObjectiveDimension,
    /// 0.0..=1.0.
    pub weight: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ObjectiveDimension {
    /// Pin/evidence coverage: how much of the pinned support survives.
    Evidence,
    /// Support lost relative to canonical (edges_removed) — higher weight
    /// means the ranking prefers candidates that lose less.
    Risk,
    /// Reachable-entity count proxy — breadth of the candidate's world.
    Coverage,
    /// Estimated packet cost (see [`BudgetKind::Tokens`]).
    Cost,
    /// Newest observation seq on the branch — a recency proxy.
    Recency,
}

/// The counterfactual specification. Content-addressable: `spec_hash` is the
/// cache/invalidation key, together with the base revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct BranchSpec {
    /// Observation seqs retracted on this branch (the whatif move,
    /// generalized from a contiguous range to a set).
    #[serde(default)]
    pub suppress: Vec<u64>,
    /// Clearly-labelled synthetic observations appended after the canonical
    /// max seq. Source `steer:hypothesis` so every surface that prints a
    /// source shows the row is not canonical — the no-silent-escalation rule
    /// rides in the data.
    #[serde(default)]
    pub hypothesize: Vec<Hypothetical>,
}

/// One synthetic future observation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hypothetical {
    pub subject: String,
    #[serde(default)]
    pub body: String,
}

impl BranchSpec {
    /// fnv-1a over the serialized spec. Same pattern as the snapshot cache
    /// keys: content-addressed, so an edited branch invalidates itself.
    pub fn spec_hash(&self) -> u64 {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        let mut hash: u64 = 0xcbf29ce484222325;
        for b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }
}

impl SteeringIntent {
    /// Parse from JSON text (file contents or inline).
    pub fn parse(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("intent JSON invalid: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_roundtrips_through_json() {
        let intent = SteeringIntent {
            focus: "place:milazzo".into(),
            pins: vec![Pin {
                subject: "place:milazzo".into(),
                evidence: 3,
            }],
            constraints: vec![Constraint::EdgeAbsent {
                from: "geo:usgs:quakes:x".into(),
                pred: "CAUSES".into(),
                to: "asset:depot-milazzo".into(),
            }],
            objectives: vec![Objective {
                dimension: ObjectiveDimension::Risk,
                weight: 0.8,
            }],
            branch: BranchSpec {
                suppress: vec![1, 2],
                hypothesize: vec![Hypothetical {
                    subject: "rel|DEPENDS_ON|org:a|asset:b".into(),
                    body: String::new(),
                }],
            },
        };
        let json = serde_json::to_string(&intent).unwrap();
        let back = SteeringIntent::parse(&json).unwrap();
        assert_eq!(intent, back);
    }

    #[test]
    fn empty_objectives_and_branch_are_defaults() {
        let intent = SteeringIntent::parse(r#"{"focus":"file:src/lib.rs"}"#).unwrap();
        assert_eq!(intent.focus, "file:src/lib.rs");
        assert!(intent.pins.is_empty() && intent.constraints.is_empty());
        assert!(intent.objectives.is_empty() && intent.branch.suppress.is_empty());
    }

    #[test]
    fn spec_hash_is_content_addressed() {
        let a = BranchSpec {
            suppress: vec![1],
            hypothesize: vec![],
        };
        let mut b = a.clone();
        assert_eq!(a.spec_hash(), b.spec_hash());
        b.suppress.push(2);
        assert_ne!(a.spec_hash(), b.spec_hash());
    }

    #[test]
    fn malformed_intent_is_refused_with_reason() {
        let err = SteeringIntent::parse("{not json").unwrap_err();
        assert!(err.starts_with("intent JSON invalid"), "{err}");
    }
}
