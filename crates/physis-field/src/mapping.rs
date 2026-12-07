//! Structural mapping: relational correspondence, systematicity, candidate
//! inferences, and analogy classification.
//!
//! The mechanism is an independent reimplementation of the ideas in SME4
//! (Forbus et al., BSD-2-Clause, Northwestern University): match relational
//! structure rather than surface labels, prefer connected (systematic)
//! correspondence, and emit candidate inferences without asserting them. No
//! SME4 source code was copied.
//!
//! The mapper never returns identity. `AnalogyKind` names the evidence it
//! found; `Mismatch` records structure that did not correspond.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::field::{relation_class, RelationClass};
use crate::graph::ConceptGraph;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnalogyKind {
    /// Shared perceptual properties dominate (colour, shape, material, size).
    Geometric,
    /// Shared role/use/part structure dominates.
    Functional,
    /// Shared cause/production/transformation structure dominates.
    Causal,
    /// Shared abstract relational pattern dominates (contains/requires/…).
    Structural,
    /// More than one class is comparably strong.
    Mixed,
    /// No coherent correspondence above the floor.
    None,
}

impl AnalogyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalogyKind::Geometric => "geometric",
            AnalogyKind::Functional => "functional",
            AnalogyKind::Causal => "causal",
            AnalogyKind::Structural => "structural",
            AnalogyKind::Mixed => "mixed",
            AnalogyKind::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeMatch {
    pub source: String,
    pub target: Option<String>,
    pub class: RelationClass,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Correspondence {
    pub source: String,
    pub target: String,
    pub score: f32,
    /// At least one incident edge matched (or this is the root pair).
    pub supported: bool,
    pub edges: Vec<EdgeMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mismatch {
    pub source: String,
    pub target: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inference {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub confidence: f32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    pub source_root: String,
    pub target_root: String,
    pub kind: AnalogyKind,
    pub score: f32,
    pub correspondences: Vec<Correspondence>,
    pub inferences: Vec<Inference>,
    pub mismatches: Vec<Mismatch>,
    pub note: String,
}

impl Mapping {
    pub fn explain(&self) -> String {
        let mut out = format!(
            "{} ↔ {} · {} · score {:.2}\n",
            self.source_root,
            self.target_root,
            self.kind.as_str(),
            self.score
        );
        for c in self.correspondences.iter().take(12) {
            out.push_str(&format!(
                "  {} ↔ {}  ({:.2}){}\n",
                c.source,
                c.target,
                c.score,
                if c.supported { "" } else { "  [unsupported]" }
            ));
            for e in c.edges.iter().take(4) {
                out.push_str(&format!(
                    "    {}  →  {}\n",
                    e.source,
                    e.target.as_deref().unwrap_or("(no target edge)")
                ));
            }
        }
        for i in self.inferences.iter().take(8) {
            out.push_str(&format!(
                "  candidate: {} --{}--> {}  ({:.2}) {}\n",
                i.subject, i.predicate, i.object, i.confidence, i.reason
            ));
        }
        for m in self.mismatches.iter().take(8) {
            out.push_str(&format!("  mismatch: {}  {}\n", m.source, m.reason));
        }
        out
    }
}

#[derive(Clone)]
struct State {
    pairs: BTreeMap<String, String>,
    used: BTreeSet<String>,
    score: f32,
}

impl State {
    fn new() -> Self {
        Self {
            pairs: BTreeMap::new(),
            used: BTreeSet::new(),
            score: 0.0,
        }
    }

    fn add(&self, s: &str, t: &str, score: f32) -> Self {
        let mut next = self.clone();
        next.pairs.insert(s.to_string(), t.to_string());
        next.used.insert(t.to_string());
        next.score += score;
        next
    }
}

/// Map two bounded subgraphs rooted at `source_root` / `target_root`.
pub fn map_structure(
    graph: &ConceptGraph,
    source_root: &str,
    target_root: &str,
    depth: usize,
    max_nodes: usize,
) -> Mapping {
    let src = graph.subgraph(source_root, depth, max_nodes);
    let tgt = graph.subgraph(target_root, depth, max_nodes);
    if !src.has(source_root) || !tgt.has(target_root) {
        return Mapping {
            source_root: source_root.into(),
            target_root: target_root.into(),
            kind: AnalogyKind::None,
            score: 0.0,
            correspondences: Vec::new(),
            inferences: Vec::new(),
            mismatches: vec![Mismatch {
                source: source_root.into(),
                target: Some(target_root.into()),
                reason: "one root is absent from the graph".into(),
            }],
            note: "cannot map a missing root".into(),
        };
    }

    let root_score = node_score(&src, source_root, &tgt, target_root);
    let mut states = vec![State::new().add(source_root, target_root, root_score)];
    // Beam over the neighbours of the mapped set.
    for _ in 0..max_nodes {
        let mut next: Vec<State> = Vec::new();
        for st in &states {
            let mut expanded = false;
            for (s, t) in st.pairs.clone() {
                for (edge, forward) in src.incident(&s) {
                    let other = if forward { &edge.object } else { &edge.subject };
                    if st.pairs.contains_key(other) || !src.has(other) {
                        continue;
                    }
                    let class = relation_class(&edge.predicate);
                    for (tedge, tforward) in tgt.incident(&t) {
                        let tother = if tforward {
                            &tedge.object
                        } else {
                            &tedge.subject
                        };
                        if st.used.contains(tother) || !tgt.has(tother) {
                            continue;
                        }
                        let same_direction = forward == tforward;
                        let class_match = relation_class(&tedge.predicate) == class;
                        if !class_match && !same_direction {
                            continue;
                        }
                        let mut score = node_score(&src, other, &tgt, tother);
                        if class_match {
                            score += 0.35;
                        }
                        if same_direction {
                            score += 0.1;
                        }
                        if score < 0.05 {
                            continue;
                        }
                        next.push(st.add(other, tother, score));
                        expanded = true;
                    }
                }
            }
            if !expanded {
                next.push(st.clone());
            }
        }
        if next.is_empty() {
            break;
        }
        next.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.pairs.len().cmp(&b.pairs.len()))
                .then_with(|| format!("{:?}", a.pairs).cmp(&format!("{:?}", b.pairs)))
        });
        next.dedup_by(|a, b| a.pairs == b.pairs);
        next.truncate(12);
        states = next;
    }

    let best = states
        .into_iter()
        .max_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.pairs.len().cmp(&a.pairs.len()))
        })
        .unwrap_or_else(State::new);

    let mut correspondences: Vec<Correspondence> = Vec::new();
    let mut mismatches: Vec<Mismatch> = Vec::new();
    let mut inferences: Vec<Inference> = Vec::new();
    let mut class_hits: BTreeMap<RelationClass, usize> = BTreeMap::new();
    let mut matched_source_edges: BTreeSet<String> = BTreeSet::new();

    for (s, t) in &best.pairs {
        let mut edges = Vec::new();
        for (edge, forward) in src.incident(s) {
            let other = if forward { &edge.object } else { &edge.subject };
            let Some(m_other) = best.pairs.get(other) else {
                continue;
            };
            let class = relation_class(&edge.predicate);
            let mut found: Option<String> = None;
            for (tedge, tforward) in tgt.incident(t) {
                let tother = if tforward {
                    &tedge.object
                } else {
                    &tedge.subject
                };
                if tother != m_other {
                    continue;
                }
                if relation_class(&tedge.predicate) == class || tedge.predicate == edge.predicate {
                    found = Some(format!(
                        "{} --{}--> {}",
                        tedge.subject, tedge.predicate, tedge.object
                    ));
                    break;
                }
            }
            if found.is_some() {
                *class_hits.entry(class).or_default() += 1;
                matched_source_edges.insert(edge.key());
            }
            edges.push(EdgeMatch {
                source: format!("{} --{}--> {}", edge.subject, edge.predicate, edge.object),
                target: found,
                class,
                score: if matched_source_edges.contains(&edge.key()) {
                    1.0
                } else {
                    0.0
                },
            });
        }
        correspondences.push(Correspondence {
            source: s.clone(),
            target: t.clone(),
            score: node_score(&src, s, &tgt, t),
            supported: !edges.is_empty() && edges.iter().any(|e| e.target.is_some())
                || (s == source_root && t == target_root),
            edges,
        });
    }

    for c in &correspondences {
        if !c.supported {
            mismatches.push(Mismatch {
                source: format!("{} ↔ {}", c.source, c.target),
                target: None,
                reason: "mapped by kind/label only; no observed relation supports it".into(),
            });
        }
        if let (Some(a), Some(b)) = (src.get(&c.source), tgt.get(&c.target)) {
            if a.kind == "scale" && b.kind == "scale" && a.label != b.label {
                mismatches.push(Mismatch {
                    source: format!("{} ↔ {}", c.source, c.target),
                    target: None,
                    reason: format!(
                        "opposed scale values ({} vs {}); the structural analogy is not a physical identity",
                        a.label, b.label
                    ),
                });
            }
        }
    }

    for edge in &src.assertions {
        let (Some(ms), Some(mo)) = (best.pairs.get(&edge.subject), best.pairs.get(&edge.object))
        else {
            continue;
        };
        if matched_source_edges.contains(&edge.key()) {
            continue;
        }
        let target_has = tgt.assertions.iter().any(|t| {
            t.subject == *ms
                && t.object == *mo
                && relation_class(&t.predicate) == relation_class(&edge.predicate)
        });
        if target_has {
            continue;
        }
        inferences.push(Inference {
            subject: ms.clone(),
            predicate: edge.predicate.clone(),
            object: mo.clone(),
            confidence: (0.55 * edge.confidence.clamp(0.0, 1.0)).clamp(0.0, 0.7),
            reason: format!(
                "projected from {} ({}); candidate, not observed",
                edge.key(),
                relation_class(&edge.predicate).to_string()
            ),
        });
        mismatches.push(Mismatch {
            source: edge.key(),
            target: Some(format!("{ms} ? {mo}")),
            reason: format!(
                "no target {} edge between the mapped endpoints",
                relation_class(&edge.predicate).to_string()
            ),
        });
    }

    // Extra target structure between mapped nodes is reported, not silently
    // ignored: an analogy that hides disanalogy is not an explanation.
    for tedge in &tgt.assertions {
        let (Some(ms), Some(mo)) = (
            best.pairs.get(&tedge.subject),
            best.pairs.get(&tedge.object),
        ) else {
            continue;
        };
        let source_has = src.assertions.iter().any(|s| {
            s.subject == *ms
                && s.object == *mo
                && relation_class(&s.predicate) == relation_class(&tedge.predicate)
        });
        if !source_has {
            mismatches.push(Mismatch {
                source: format!("{ms} ↔ {mo}"),
                target: Some(tedge.key()),
                reason: format!(
                    "target has extra {} edge with no source counterpart",
                    relation_class(&tedge.predicate).to_string()
                ),
            });
        }
    }

    let matched_edges: usize = class_hits.values().sum();
    let unmatched: usize = src
        .assertions
        .iter()
        .filter(|e| best.pairs.contains_key(&e.subject) && best.pairs.contains_key(&e.object))
        .count()
        .saturating_sub(matched_edges);
    let base = best.score + matched_edges as f32
        - 0.35 * unmatched as f32
        - 0.6 * correspondences.iter().filter(|c| !c.supported).count() as f32
        - 0.3
            * mismatches
                .iter()
                .filter(|m| m.reason.contains("opposed scale"))
                .count() as f32;
    let denom = (src.nodes.len().max(tgt.nodes.len()) + matched_edges + unmatched).max(1) as f32;
    let score = (base / denom).clamp(0.0, 1.0);
    let kind = classify(&class_hits, matched_edges, score);
    let note = if matched_edges == 0 {
        "no relational correspondence above the floor; resemblance is surface-only".into()
    } else if matched_edges < 2 {
        "one relational correspondence; too thin for a structural analogy".into()
    } else {
        format!(
            "{matched_edges} relational correspondences, {} supported pairs, {unmatched} unmatched source edges",
            correspondences.iter().filter(|c| c.supported).count()
        )
    };

    Mapping {
        source_root: source_root.into(),
        target_root: target_root.into(),
        kind,
        score,
        correspondences,
        inferences,
        mismatches,
        note,
    }
}

fn classify(hits: &BTreeMap<RelationClass, usize>, total: usize, score: f32) -> AnalogyKind {
    if total == 0 || score < 0.15 {
        return AnalogyKind::None;
    }
    let mut ranked: Vec<(RelationClass, usize)> = hits.iter().map(|(k, v)| (*k, *v)).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let (top, n) = ranked[0];
    let dominant = n as f32 / total as f32;
    if dominant < 0.55 {
        return AnalogyKind::Mixed;
    }
    match top {
        RelationClass::Perceptual => AnalogyKind::Geometric,
        RelationClass::Functional => AnalogyKind::Functional,
        RelationClass::Causal => AnalogyKind::Causal,
        RelationClass::Structural | RelationClass::Other => AnalogyKind::Structural,
    }
}

impl RelationClass {
    fn to_string(self) -> &'static str {
        match self {
            RelationClass::Perceptual => "perceptual",
            RelationClass::Functional => "functional",
            RelationClass::Causal => "causal",
            RelationClass::Structural => "structural",
            RelationClass::Other => "other",
        }
    }
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let union = a.union(b).count() as f32;
    inter / union.max(1.0)
}

fn node_score(src: &ConceptGraph, s: &str, tgt: &ConceptGraph, t: &str) -> f32 {
    let (Some(a), Some(b)) = (src.get(s), tgt.get(t)) else {
        return 0.0;
    };
    let kind = if a.kind == b.kind {
        0.25
    } else if a.kind == "quality" && b.kind == "quality" {
        0.15
    } else {
        0.0
    };
    let label = jaccard(&tokens(&a.label), &tokens(&b.label)) * 0.2;
    let out_a: BTreeSet<String> = src
        .outgoing(s)
        .into_iter()
        .map(|e| e.predicate.clone())
        .collect();
    let out_b: BTreeSet<String> = tgt
        .outgoing(t)
        .into_iter()
        .map(|e| e.predicate.clone())
        .collect();
    let in_a: BTreeSet<String> = src
        .incoming(s)
        .into_iter()
        .map(|e| e.predicate.clone())
        .collect();
    let in_b: BTreeSet<String> = tgt
        .incoming(t)
        .into_iter()
        .map(|e| e.predicate.clone())
        .collect();
    // Direction matters: a planet (outgoing orbit) is not the same role as the
    // orbited body (incoming orbit). Matching only the outgoing set inverted
    // the atom/solar mapping in the first pass.
    let signature = (jaccard(&out_a, &out_b) + jaccard(&in_a, &in_b)) * 0.15;
    let da = src.degree(s).max(1) as f32;
    let db = tgt.degree(t).max(1) as f32;
    let degree = (1.0 - (da - db).abs() / da.max(db)) * 0.15;
    (kind + label + signature + degree).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Origin, Source};

    fn two_systems() -> ConceptGraph {
        let mut g = ConceptGraph::new();
        g.add_source(Source::new("test", "CC0-1.0", "local"));
        for (id, label, kind) in [
            ("atom", "atom", "system"),
            ("nucleus", "nucleus", "part"),
            ("electron", "electron", "part"),
            ("electrostatic", "electrostatic force", "force"),
            ("orbit_a", "orbit", "process"),
            ("solar", "solar system", "system"),
            ("sun", "Sun", "part"),
            ("planet", "planet", "part"),
            ("gravity", "gravity", "force"),
            ("orbit_s", "orbit", "process"),
        ] {
            g.concept(id, label, kind);
        }
        g.relation("atom", "contains", "nucleus", Origin::Imported, 0.9, "test");
        g.relation(
            "atom",
            "contains",
            "electron",
            Origin::Imported,
            0.9,
            "test",
        );
        g.relation(
            "electron",
            "orbits",
            "nucleus",
            Origin::Imported,
            0.9,
            "test",
        );
        g.relation(
            "electrostatic",
            "causes",
            "orbit_a",
            Origin::Imported,
            0.9,
            "test",
        );
        g.relation("solar", "contains", "sun", Origin::Imported, 0.9, "test");
        g.relation("solar", "contains", "planet", Origin::Imported, 0.9, "test");
        g.relation("planet", "orbits", "sun", Origin::Imported, 0.9, "test");
        g.relation(
            "gravity",
            "causes",
            "orbit_s",
            Origin::Imported,
            0.9,
            "test",
        );
        g
    }

    #[test]
    fn finds_containment_and_orbit_structure() {
        let g = two_systems();
        let m = map_structure(&g, "atom", "solar", 2, 24);
        assert!(m.kind != AnalogyKind::None, "{:?}", m);
        let pairs: BTreeSet<(&str, &str)> = m
            .correspondences
            .iter()
            .map(|c| (c.source.as_str(), c.target.as_str()))
            .collect();
        assert!(pairs.contains(&("nucleus", "sun")), "{pairs:?}");
        assert!(pairs.contains(&("electron", "planet")), "{pairs:?}");
        assert!(m.score > 0.2, "score {}", m.score);
    }

    #[test]
    fn missing_root_is_honest() {
        let g = two_systems();
        let m = map_structure(&g, "atom", "absent", 2, 24);
        assert_eq!(m.kind, AnalogyKind::None);
        assert!(m.note.contains("missing root") || !m.mismatches.is_empty());
    }

    #[test]
    fn inferences_are_candidates_not_facts() {
        let g = two_systems();
        let m = map_structure(&g, "atom", "solar", 2, 24);
        for i in &m.inferences {
            assert!(i.confidence <= 0.7);
            assert!(i.reason.contains("candidate"));
        }
        // The mapper never mutates the graph.
        assert_eq!(g.assertions.len(), 8);
    }
}
