//! Counterfactual planning over the semiotic grid.
//!
//! A planner run compares two classifications of the same bounded corpus — the
//! live ontology versus a candidate — and reports what would move. It is a pure
//! derivation: nothing here reads a store or mutates live state. The output is
//! the answer to "if the ontology changed, which records would I gain, which
//! would I lose, and whose numbers would move".
//!
//! The distinction that matters is *coverage*: a record counts as classified
//! when both sides agree it landed in a real cell at acceptable confidence.
//! `unknown×unknown` never counts, at any score — an ontology that says nothing
//! has not thereby seen something.

use std::collections::BTreeMap;

/// One record's landing under one ontology.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CellOutcome {
    pub domain: String,
    pub mode: String,
    pub score: f32,
}

impl CellOutcome {
    pub fn key(&self) -> String {
        format!("{}×{}", self.domain, self.mode)
    }

    /// A cell the ontology actually claims: not `unknown`, at or above the bar.
    pub fn is_covered(&self, threshold: f32) -> bool {
        self.domain != "unknown" && self.mode != "unknown" && self.score >= threshold
    }
}

/// One record, classified before and after.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlannerItem {
    pub id: String,
    /// Provenance: the record's own source string (path, uri, whatever the
    /// producer uses). Carried through so an impact row can be traced back.
    pub source: String,
    pub before: CellOutcome,
    pub after: CellOutcome,
}

/// How many records moved from one cell to another.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Transition {
    pub from: String,
    pub to: String,
    pub count: usize,
}

/// The result of one scenario over a corpus.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlannerSimulation {
    pub scenario_id: String,
    pub records_scanned: usize,
    pub changed: usize,
    pub unchanged: usize,
    pub low_confidence: usize,
    pub transitions: Vec<Transition>,
    pub items: Vec<PlannerItem>,
}

/// Summarize a before/after run. `low_confidence` is explicit rather than
/// folded into `changed`: a moved record with a weak score on either side
/// belongs in human review, not in a confident diff.
pub fn simulate(
    scenario_id: impl Into<String>,
    items: Vec<PlannerItem>,
    low_confidence_threshold: f32,
) -> PlannerSimulation {
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut changed = 0;
    let mut low_confidence = 0;

    for item in &items {
        if item.before.key() != item.after.key() {
            changed += 1;
            *counts
                .entry((item.before.key(), item.after.key()))
                .or_default() += 1;
        }
        if item.before.score < low_confidence_threshold
            || item.after.score < low_confidence_threshold
        {
            low_confidence += 1;
        }
    }

    PlannerSimulation {
        scenario_id: scenario_id.into(),
        records_scanned: items.len(),
        changed,
        unchanged: items.len().saturating_sub(changed),
        low_confidence,
        transitions: counts
            .into_iter()
            .map(|((from, to), count)| Transition { from, to, count })
            .collect(),
        items,
    }
}

/// How one record's coverage moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageShift {
    /// Weak or absent before, confident after — the candidate sees it.
    NewlyCovered,
    /// Confident before, weak or absent after — the candidate blinds us here.
    NewlyUncovered,
    /// Coverage verdict unchanged.
    Stable,
}

/// Per-cell population delta: a cell with a non-zero delta is, transitively, a
/// report line whose number would move.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CellDelta {
    pub cell: String,
    pub before_count: usize,
    pub after_count: usize,
    pub delta: i64,
}

/// The impact diff over a saved simulation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImpactAnalysis {
    pub newly_covered: Vec<String>,
    pub newly_uncovered: Vec<String>,
    /// Largest absolute movement first.
    pub cell_deltas: Vec<CellDelta>,
    pub mean_confidence_delta: f32,
}

impl ImpactAnalysis {
    /// Derive the impact. Coverage is judged at `threshold`; cells are counted
    /// over every record, including the ones whose coverage did not change,
    /// because a cell's population is what a report line reads.
    pub fn derive(sim: &PlannerSimulation, threshold: f32) -> Self {
        let mut newly_covered = Vec::new();
        let mut newly_uncovered = Vec::new();
        let mut before_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut after_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut total_delta = 0.0f32;

        for item in &sim.items {
            match (
                item.before.is_covered(threshold),
                item.after.is_covered(threshold),
            ) {
                (false, true) => newly_covered.push(item.id.clone()),
                (true, false) => newly_uncovered.push(item.id.clone()),
                _ => {}
            }
            *before_counts.entry(item.before.key()).or_default() += 1;
            *after_counts.entry(item.after.key()).or_default() += 1;
            total_delta += item.after.score - item.before.score;
        }

        let cells: std::collections::BTreeSet<&String> =
            before_counts.keys().chain(after_counts.keys()).collect();
        let mut cell_deltas: Vec<CellDelta> = cells
            .into_iter()
            .map(|cell| {
                let before_count = before_counts.get(cell).copied().unwrap_or(0);
                let after_count = after_counts.get(cell).copied().unwrap_or(0);
                CellDelta {
                    cell: cell.clone(),
                    before_count,
                    after_count,
                    delta: after_count as i64 - before_count as i64,
                }
            })
            .filter(|d| d.delta != 0)
            .collect();
        cell_deltas.sort_by(|a, b| {
            b.delta
                .abs()
                .cmp(&a.delta.abs())
                .then_with(|| a.cell.cmp(&b.cell))
        });

        Self {
            newly_covered,
            newly_uncovered,
            cell_deltas,
            mean_confidence_delta: if sim.items.is_empty() {
                0.0
            } else {
                total_delta / sim.items.len() as f32
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, before: (&str, &str, f32), after: (&str, &str, f32)) -> PlannerItem {
        PlannerItem {
            id: id.into(),
            source: format!("src/{id}"),
            before: CellOutcome {
                domain: before.0.into(),
                mode: before.1.into(),
                score: before.2,
            },
            after: CellOutcome {
                domain: after.0.into(),
                mode: after.1.into(),
                score: after.2,
            },
        }
    }

    #[test]
    fn simulate_counts_moves_and_weak_scores_separately() {
        let items = vec![
            item("a", ("HEAL", "LIFT", 0.9), ("HEAL", "REST", 0.8)),
            item("b", ("unknown", "unknown", 0.1), ("STUDY", "LEARN", 0.7)),
            item("c", ("BOND", "WORK", 0.9), ("BOND", "WORK", 0.9)),
        ];
        let sim = simulate("candidate", items, 0.4);
        assert_eq!(sim.records_scanned, 3);
        assert_eq!(sim.changed, 2);
        assert_eq!(sim.unchanged, 1);
        assert_eq!(sim.low_confidence, 1, "only b has a sub-threshold score");
        assert_eq!(
            sim.transitions,
            vec![
                Transition {
                    from: "HEAL×LIFT".into(),
                    to: "HEAL×REST".into(),
                    count: 1
                },
                Transition {
                    from: "unknown×unknown".into(),
                    to: "STUDY×LEARN".into(),
                    count: 1
                },
            ]
        );
    }

    #[test]
    fn unknown_never_counts_as_covered_even_at_high_score() {
        let high = CellOutcome {
            domain: "unknown".into(),
            mode: "LIFT".into(),
            score: 0.99,
        };
        assert!(!high.is_covered(0.1));
    }

    #[test]
    fn impact_separates_gained_from_lost() {
        let items = vec![
            item("gain", ("unknown", "unknown", 0.2), ("HEAL", "REST", 0.9)),
            item("lose", ("BOND", "WORK", 0.9), ("unknown", "unknown", 0.2)),
            item("still", ("BOND", "WORK", 0.9), ("BOND", "REST", 0.9)),
        ];
        let sim = simulate("c", items, 0.5);
        let impact = ImpactAnalysis::derive(&sim, 0.5);
        assert_eq!(impact.newly_covered, vec!["gain"]);
        assert_eq!(impact.newly_uncovered, vec!["lose"]);
        assert_eq!(impact.cell_deltas.len(), 3);
        // BOND×WORK loses two records (lose + still leave it): biggest move.
        assert_eq!(impact.cell_deltas[0].cell, "BOND×WORK");
        assert_eq!(impact.cell_deltas[0].delta, -2);
    }

    #[test]
    fn empty_simulation_has_no_mean_not_a_perfect_one() {
        let sim = simulate("c", vec![], 0.5);
        let impact = ImpactAnalysis::derive(&sim, 0.5);
        assert_eq!(impact.mean_confidence_delta, 0.0);
        assert!(impact.cell_deltas.is_empty());
    }
}
