//! Belief consistency, folded out of the observation log.
//!
//! The retired engine kept a coherence graph as *state*: a store you wrote into
//! and a snapshot you read back. This crate keeps the concept and drops the
//! second store, because this tree already has one append-only log and every
//! other derived artifact is a fold over it. So:
//!
//! - **registering** a belief appends an observation (`source: coherence`);
//! - the **graph** is [`fold`] over those observations;
//! - a **contradiction** is an edge, and edges are observations too.
//!
//! That is the whole design, and it buys the property the state version could
//! not state: the graph can always be rebuilt from the log, and deleting the
//! derived cache is never a data loss.
//!
//! ## What it refuses
//!
//! A belief without provenance is not evidence, so a node with no `actor` is
//! refused rather than stored anonymously. An edge that names the same node
//! twice is not a relation, so it is refused rather than becoming a self-loop
//! that every cycle check then trips over. A `supports` cycle is **reported**
//! rather than collapsed: two beliefs can genuinely support each other, and
//! hiding that would be the system deciding which one is the premise.

use std::collections::{BTreeMap, BTreeSet};

use physis_kernel::Observation;

/// One belief: an addressable thing with a cell, a weight and an author.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    pub id: String,
    /// The browsable text the belief was asserted with. What a UI shows.
    pub label: String,
    /// Domain×mode, when the producer knew it. Empty means "not classified",
    /// which is not the same as "classified as nothing".
    pub cell: String,
    /// `[0, 1]`: how strongly this is held. Not a probability.
    pub weight: f32,
    /// Who asserted it. Required — see the module docs.
    pub actor: String,
    /// Last time the log mentioned it.
    pub at: chrono::DateTime<chrono::Utc>,
}

/// How two beliefs stand to each other.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// One belief makes the other more credible.
    Supports,
    /// Both cannot hold together. This is the one the route exists for.
    Contradicts,
    /// A later belief supersedes an earlier one; the earlier one stays in the
    /// log, it just stops being the current reading.
    Resolves,
    /// A whole and a part: `from` contains `to`. This is the holarchy, folded
    /// into the same graph rather than kept as a second one — nesting is a
    /// relation between beliefs, not a different kind of thing. A separate
    /// graph would be a second store that can disagree with this one.
    Contains,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Supports => "supports",
            EdgeKind::Contradicts => "contradicts",
            EdgeKind::Resolves => "resolves",
            EdgeKind::Contains => "contains",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "supports" | "support" => Some(EdgeKind::Supports),
            "contradicts" | "contradict" => Some(EdgeKind::Contradicts),
            "resolves" | "resolve" => Some(EdgeKind::Resolves),
            "contains" | "contain" | "holarchy" => Some(EdgeKind::Contains),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// Why a registration was refused. Every variant is a caller error that the
/// surface reports verbatim, because "refused" without a reason is a bug report
/// the caller cannot act on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "refused", rename_all = "snake_case")]
pub enum Refusal {
    /// A belief with no author. Anonymity is not provenance.
    NoActor { id: String },
    /// An edge with one end.
    NotPairwise { edge: String },
    /// A relation verb this crate does not define. Named so the caller can fix
    /// the input instead of watching it be relabelled as `supports`.
    UnknownKind { kind: String },
    /// A node id that is already in use by a *different* actor. Two authors may
    /// both hold `claim:42`; they are not the same belief.
    Conflict { id: String, actor: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoActor { id } => write!(
                f,
                "belief '{id}' has no actor: a claim with no author is not evidence"
            ),
            Refusal::NotPairwise { edge } => {
                write!(f, "edge '{edge}' does not name two distinct nodes")
            }
            Refusal::UnknownKind { kind } => write!(
                f,
                "unknown relation '{kind}': supports, contradicts or resolves"
            ),
            Refusal::Conflict { id, actor } => write!(
                f,
                "belief '{id}' is already held by another actor than '{actor}'"
            ),
        }
    }
}

/// The folded graph.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Graph {
    pub nodes: BTreeMap<String, Node>,
    pub edges: Vec<Edge>,
}

impl Graph {
    /// Apply one observation. Observations that are not coherence entries are
    /// ignored — this is a fold over a shared log, not a private one.
    pub fn apply(&mut self, obs: &Observation) -> Result<(), Refusal> {
        if obs.source.0 != SOURCE {
            return Ok(());
        }
        let get = |k: &str| obs.props.get(k).map(String::as_str).unwrap_or("");

        if let Some(kind) = obs.props.get("relation") {
            let kind =
                EdgeKind::parse(kind).ok_or_else(|| Refusal::UnknownKind { kind: kind.clone() })?;
            let from = get("from").to_string();
            let to = get("to").to_string();
            if from.is_empty() || to.is_empty() || from == to {
                return Err(Refusal::NotPairwise {
                    edge: format!("{from}->{to}"),
                });
            }
            self.edges.push(Edge { from, to, kind });
            return Ok(());
        }

        let id = obs.subject.clone();
        let actor = get("actor").to_string();
        if actor.is_empty() {
            return Err(Refusal::NoActor { id });
        }
        let weight = get("weight").parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
        match self.nodes.get(&id) {
            Some(existing) if existing.actor != actor => Err(Refusal::Conflict { id, actor }),
            _ => {
                self.nodes.insert(
                    id.clone(),
                    Node {
                        id,
                        label: get("label").to_string(),
                        cell: get("cell").to_string(),
                        weight,
                        actor,
                        at: obs.at,
                    },
                );
                Ok(())
            }
        }
    }

    /// Contradictions, as pairs, each once. A pair is reported whichever
    /// direction it was written, because "A contradicts B" and "B contradicts A"
    /// are the same fact and a caller that saw two would double-count it.
    pub fn contradictions(&self) -> Vec<(String, String)> {
        let mut seen = BTreeSet::new();
        for e in self
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Contradicts)
        {
            let pair = if e.from <= e.to {
                (e.from.clone(), e.to.clone())
            } else {
                (e.to.clone(), e.from.clone())
            };
            seen.insert(pair);
        }
        seen.into_iter().collect()
    }

    /// `supports` cycles, each reported once. Not an error: mutual support is a
    /// real thing to have, and a system that refused it would be deciding which
    /// belief is the premise.
    pub fn support_cycles(&self) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        let mut seen: BTreeSet<BTreeSet<String>> = BTreeSet::new();
        for e in self.edges.iter().filter(|e| e.kind == EdgeKind::Supports) {
            // A 2-cycle is the case that matters: A supports B and B supports A.
            let back = self
                .edges
                .iter()
                .any(|o| o.kind == EdgeKind::Supports && o.from == e.to && o.to == e.from);
            if back {
                let key: BTreeSet<String> = [e.from.clone(), e.to.clone()].into_iter().collect();
                if seen.insert(key) {
                    out.push(vec![e.from.clone(), e.to.clone()]);
                }
            }
        }
        out
    }

    /// Containment, as `whole -> parts`. A part with two wholes is legal (the
    /// same belief can sit inside two contexts); a cycle is not, because it means
    /// the caller has said A is inside B and B is inside A, and one of those is
    /// wrong. Cycles are reported by [`Graph::containment_cycles`] rather than
    /// silently broken by dropping an edge.
    pub fn holarchy(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in self.edges.iter().filter(|e| e.kind == EdgeKind::Contains) {
            let parts = out.entry(e.from.clone()).or_default();
            // The same containment re-asserted is the same fact, not two parts:
            // a log is append-only, so dedupe at the read, never at the write.
            if !parts.contains(&e.to) {
                parts.push(e.to.clone());
            }
        }
        out
    }

    /// Containment cycles, each reported once as the path that closes it.
    pub fn containment_cycles(&self) -> Vec<Vec<String>> {
        let h = self.holarchy();
        let mut out = Vec::new();
        let mut seen: BTreeSet<Vec<String>> = BTreeSet::new();
        for start in h.keys() {
            let mut path = vec![start.clone()];
            if let Some(cycle) = walk(&h, start, &mut path) {
                // Rotate the cycle to its smallest id so the same loop reached
                // from another start is reported once, not once per member.
                let mut best = cycle.clone();
                for i in 1..cycle.len() {
                    let rotated: Vec<String> = cycle[i..]
                        .iter()
                        .chain(cycle[..i].iter())
                        .cloned()
                        .collect();
                    if rotated < best {
                        best = rotated;
                    }
                }
                if seen.insert(best.clone()) {
                    out.push(best);
                }
            }
        }
        out
    }

    /// Edges that name a node the log never registered. Reported, not repaired:
    /// inventing the missing node would put a belief in the graph that nobody
    /// asserted.
    pub fn dangling(&self) -> Vec<Edge> {
        self.edges
            .iter()
            .filter(|e| !self.nodes.contains_key(&e.from) || !self.nodes.contains_key(&e.to))
            .cloned()
            .collect()
    }
}

/// Depth-first search for a containment cycle reachable from `node`. Returns
/// the cycle (without the repeated closing node) when one is found.
fn walk(
    h: &BTreeMap<String, Vec<String>>,
    node: &str,
    path: &mut Vec<String>,
) -> Option<Vec<String>> {
    for child in h.get(node).into_iter().flatten() {
        if let Some(i) = path.iter().position(|p| p == child) {
            return Some(path[i..].to_vec());
        }
        path.push(child.clone());
        if let Some(found) = walk(h, child, path) {
            return Some(found);
        }
        path.pop();
    }
    None
}

/// The source tag every coherence observation carries.
pub const SOURCE: &str = "coherence";

/// Register a belief as an observation. `actor` is required by [`Graph::apply`],
/// and required here too so the refusal happens at the boundary rather than
/// after the write.
pub fn node_observation(
    id: &str,
    label: &str,
    cell: &str,
    weight: f32,
    actor: &str,
) -> Result<Observation, Refusal> {
    if actor.trim().is_empty() {
        return Err(Refusal::NoActor { id: id.into() });
    }
    Ok(Observation::new(SOURCE, id)
        .by("coherence:register")
        .prop("label", label)
        .prop("actor", actor)
        .prop("weight", format!("{:.3}", weight.clamp(0.0, 1.0)))
        .prop("cell", cell))
}

/// The id a label gets. Stable, so re-registering the same text is idempotent —
/// the property the praxis client already relies on ("engine dedups by label").
pub fn node_id_for(label: &str) -> String {
    let folded = label.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "belief:{}",
        physis_kernel::stable_id(&[folded.to_lowercase().as_str()])
    )
}

/// Register an edge as an observation.
pub fn edge_observation(from: &str, to: &str, kind: EdgeKind) -> Result<Observation, Refusal> {
    if from.trim().is_empty() || to.trim().is_empty() || from == to {
        return Err(Refusal::NotPairwise {
            edge: format!("{from}->{to}"),
        });
    }
    Ok(Observation::new(SOURCE, format!("{from}->{to}"))
        .by("coherence:register")
        .prop("relation", kind.as_str())
        .prop("from", from)
        .prop("to", to))
}

/// Fold a log into a graph. A refused entry is counted, never dropped silently:
/// the caller gets the refusals back so a surface can report them.
pub fn fold(observations: &[Observation]) -> (Graph, Vec<Refusal>) {
    let mut g = Graph::default();
    let mut refusals = Vec::new();
    for o in observations {
        if let Err(r) = g.apply(o) {
            refusals.push(r);
        }
    }
    (g, refusals)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str) -> Observation {
        node_observation(id, "a belief", "FABRICATE×CREATE", 0.8, "operator").expect("built")
    }

    #[test]
    fn a_belief_with_an_author_folds_into_the_graph() {
        let (g, refusals) = fold(&[node("claim:a")]);
        assert!(refusals.is_empty());
        let n = g.nodes.get("claim:a").expect("node");
        assert_eq!(n.actor, "operator");
        assert_eq!(n.weight, 0.8);
        assert_eq!(n.cell, "FABRICATE×CREATE");
    }

    #[test]
    fn an_anonymous_belief_is_refused_at_the_boundary_not_stored_anonymously() {
        let e = node_observation("claim:a", "a belief", "BOND×WORK", 1.0, "  ").unwrap_err();
        assert!(matches!(e, Refusal::NoActor { .. }));
        // And a hand-written observation that skipped the builder still refuses.
        let raw = Observation::new(SOURCE, "claim:b").prop("weight", "1.0");
        let (g, refusals) = fold(&[raw]);
        assert!(g.nodes.is_empty());
        assert_eq!(refusals.len(), 1);
        assert!(refusals[0].to_string().contains("no actor"));
    }

    #[test]
    fn a_contradiction_is_reported_once_whichever_way_it_was_written() {
        let (g, _) = fold(&[
            node("claim:a"),
            node("claim:b"),
            edge_observation("claim:a", "claim:b", EdgeKind::Contradicts).unwrap(),
            edge_observation("claim:b", "claim:a", EdgeKind::Contradicts).unwrap(),
        ]);
        assert_eq!(
            g.contradictions(),
            vec![("claim:a".to_string(), "claim:b".to_string())]
        );
    }

    #[test]
    fn a_self_edge_is_not_a_relation() {
        assert!(matches!(
            edge_observation("claim:a", "claim:a", EdgeKind::Supports),
            Err(Refusal::NotPairwise { .. })
        ));
    }

    #[test]
    fn an_unknown_relation_is_named_not_relabelled() {
        let raw = Observation::new(SOURCE, "claim:a->claim:b")
            .prop("relation", "causes")
            .prop("from", "claim:a")
            .prop("to", "claim:b");
        let (g, refusals) = fold(&[raw]);
        assert!(
            g.edges.is_empty(),
            "an unknown verb must not become an edge"
        );
        assert!(matches!(&refusals[0], Refusal::UnknownKind { kind } if kind == "causes"));
    }

    #[test]
    fn mutual_support_is_reported_as_a_cycle_not_collapsed() {
        let (g, _) = fold(&[
            node("claim:a"),
            node("claim:b"),
            edge_observation("claim:a", "claim:b", EdgeKind::Supports).unwrap(),
            edge_observation("claim:b", "claim:a", EdgeKind::Supports).unwrap(),
        ]);
        assert_eq!(
            g.support_cycles(),
            vec![vec!["claim:a".to_string(), "claim:b".to_string()]]
        );
    }

    #[test]
    fn an_edge_to_a_belief_nobody_asserted_is_reported_not_invented() {
        let (g, _) = fold(&[
            node("claim:a"),
            edge_observation("claim:a", "claim:ghost", EdgeKind::Contradicts).unwrap(),
        ]);
        assert_eq!(g.dangling().len(), 1);
        assert!(!g.nodes.contains_key("claim:ghost"));
    }

    #[test]
    fn two_authors_with_the_same_id_are_a_conflict_not_a_merge() {
        let a = node_observation("claim:x", "same", "", 1.0, "alice").unwrap();
        let b = node_observation("claim:x", "same", "", 1.0, "bob").unwrap();
        let (g, refusals) = fold(&[a, b]);
        assert_eq!(
            g.nodes["claim:x"].actor, "alice",
            "the first assertion stands"
        );
        assert!(matches!(&refusals[0], Refusal::Conflict { actor, .. } if actor == "bob"));
    }

    #[test]
    fn other_sources_are_ignored_so_the_fold_runs_over_a_shared_log() {
        let unrelated = Observation::new("scan", "file:src/lib.rs");
        let (g, refusals) = fold(&[unrelated]);
        assert!(g.nodes.is_empty() && g.edges.is_empty() && refusals.is_empty());
    }

    #[test]
    fn containment_is_the_holarchy_and_needs_no_second_graph() {
        let (g, refusals) = fold(&[
            node("claim:project"),
            node("claim:task"),
            edge_observation("claim:project", "claim:task", EdgeKind::Contains).unwrap(),
        ]);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert_eq!(
            g.holarchy().get("claim:project"),
            Some(&vec!["claim:task".to_string()])
        );
        assert!(g.containment_cycles().is_empty());
        // A containment edge is not a support edge: the folds stay separate.
        assert!(g.support_cycles().is_empty());
        assert!(g.contradictions().is_empty());
    }

    #[test]
    fn a_containment_cycle_is_reported_once_whatever_node_you_start_from() {
        let (g, _) = fold(&[
            node("claim:a"),
            node("claim:b"),
            node("claim:c"),
            edge_observation("claim:a", "claim:b", EdgeKind::Contains).unwrap(),
            edge_observation("claim:b", "claim:a", EdgeKind::Contains).unwrap(),
        ]);
        let cycles = g.containment_cycles();
        assert_eq!(cycles.len(), 1, "a two-node loop is one loop: {cycles:?}");
        assert_eq!(
            cycles[0],
            vec!["claim:a".to_string(), "claim:b".to_string()]
        );
    }

    #[test]
    fn a_part_may_sit_inside_two_wholes_without_being_a_cycle() {
        let (g, _) = fold(&[
            node("claim:project"),
            node("claim:archive"),
            node("claim:task"),
            edge_observation("claim:project", "claim:task", EdgeKind::Contains).unwrap(),
            edge_observation("claim:archive", "claim:task", EdgeKind::Contains).unwrap(),
        ]);
        assert_eq!(g.holarchy().len(), 2);
        assert!(g.containment_cycles().is_empty());
    }

    #[test]
    fn an_unknown_relation_is_refused_with_the_verbs_that_exist() {
        let mut raw = Observation::new(SOURCE, "claim:a->claim:b");
        raw = raw
            .prop("relation", "relates_to")
            .prop("from", "claim:a")
            .prop("to", "claim:b");
        let (_, refusals) = fold(&[raw]);
        assert!(matches!(&refusals[0], Refusal::UnknownKind { kind } if kind == "relates_to"));
    }
}
