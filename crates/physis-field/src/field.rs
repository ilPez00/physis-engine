//! Sparse, bounded, deterministic activation over the concept graph.
//!
//! The field is deliberately not a neural simulator. It is a small recurrent
//! spreading-activation process with a declared decay, a declared predicate
//! weight, degree damping, a hard step/top-k budget, and a separate inhibition
//! map. Inhibition suppresses an interpretation without deleting its node or
//! edges; releasing it makes the same input eligible again.
//!
//! Ideas are taken from the Nengo SPA literature (semantic superposition,
//! associative memory, competition) but no GPLv2 code is copied. The
//! implementation is original and plain Rust.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::graph::{Assertion, Concept, ConceptGraph, Origin};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldConfig {
    /// Per-step multiplier on every active value.
    pub decay: f32,
    /// Fraction of an active value that crosses an edge.
    pub spread: f32,
    pub max_steps: usize,
    pub epsilon: f32,
    pub top_k: usize,
    /// Hard bound on nodes carried between steps. Sparse field, not a graph
    /// flood: a commonsense graph has thousands of neighbours.
    pub max_active: usize,
    pub cap: f32,
    pub min_activation: f32,
    /// Extra seed weight for context nodes.
    pub context_boost: f32,
    /// Degree exponent damping: 1 / (1 + damping * degree).
    pub degree_damping: f32,
    /// History ring size.
    pub history_cap: usize,
}

impl Default for FieldConfig {
    fn default() -> Self {
        Self {
            decay: 0.82,
            spread: 0.68,
            max_steps: 12,
            epsilon: 2e-3,
            top_k: 12,
            max_active: 128,
            cap: 8.0,
            min_activation: 1e-4,
            context_boost: 0.5,
            degree_damping: 0.08,
            history_cap: 32,
        }
    }
}

/// One hop in a supporting path. `forward` is false when the hop follows an
/// edge backwards; the path still carries the declared predicate direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportHop {
    pub from: String,
    pub predicate: String,
    pub to: String,
    pub forward: bool,
    pub weight: f32,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportPath {
    pub seed: String,
    pub hops: Vec<SupportHop>,
}

impl SupportPath {
    pub fn summary(&self) -> String {
        let mut out = self.seed.clone();
        for h in &self.hops {
            out.push_str(if h.forward { " --" } else { " <--" });
            out.push_str(&h.predicate);
            out.push_str("-- ");
            out.push_str(&h.to);
        }
        out
    }

    pub fn min_weight(&self) -> f32 {
        self.hops.iter().map(|h| h.weight).fold(1.0_f32, f32::min)
    }
}

/// One label-based reading of the input. Several may compete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interpretation {
    pub concept: String,
    pub label: String,
    pub source: String,
    pub score: f32,
    pub matched: Vec<String>,
}

/// Words that never select a concept on their own.
const STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "with", "and", "or", "is", "are", "was", "were", "this", "that",
    "these", "those", "to", "in", "on", "for", "as", "by", "at", "from", "it", "its", "be", "been",
    "being", "has", "have", "had", "some", "any", "my", "your", "our", "their", "there", "here",
];

/// One active concept, with why it is active.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveConcept {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub source: String,
    pub sources: Vec<String>,
    pub strength: f32,
    pub confidence: f32,
    pub inhibited: bool,
    pub origins: Vec<Origin>,
    pub support: Vec<SupportPath>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivationReport {
    pub seeds: Vec<String>,
    pub context: Vec<String>,
    pub missing_seeds: Vec<String>,
    pub interpretations: Vec<Interpretation>,
    pub active: Vec<ActiveConcept>,
    pub steps: usize,
    pub converged: bool,
    pub elapsed_ms: f64,
    pub inhibited: Vec<String>,
}

impl ActivationReport {
    pub fn top(&self) -> Option<&ActiveConcept> {
        self.active.first()
    }

    pub fn find(&self, id: &str) -> Option<&ActiveConcept> {
        self.active.iter().find(|a| a.id == id)
    }
}

/// A declarative graph change. `observe_delta` applies it and re-runs the last
/// seed set, so an incremental source update costs one activation pass.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphDelta {
    pub add_concepts: Vec<Concept>,
    pub add_assertions: Vec<Assertion>,
    pub remove_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaReport {
    pub added_concepts: usize,
    pub added_assertions: usize,
    pub removed_assertions: usize,
    pub elapsed_ms: f64,
    pub reactivated: Option<ActivationReport>,
}

/// Serializable view of the field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldSnapshot {
    pub activation: BTreeMap<String, f32>,
    pub inhibition: BTreeMap<String, f32>,
    pub last_seeds: Vec<String>,
    pub last_context: Vec<String>,
    pub graph_nodes: usize,
    pub graph_assertions: usize,
    pub config: FieldConfig,
}

#[derive(Clone)]
struct AdjEdge {
    to: String,
    predicate: String,
    forward: bool,
    weight: f32,
    origin: Origin,
    source: String,
}

/// The active field. One graph, one activation state, one inhibition state.
pub struct Field {
    pub graph: ConceptGraph,
    pub config: FieldConfig,
    activation: BTreeMap<String, f32>,
    inhibition: BTreeMap<String, f32>,
    last_seeds: Vec<String>,
    last_context: Vec<String>,
    history: Vec<ActivationReport>,
}

impl Field {
    pub fn new(graph: ConceptGraph) -> Self {
        Self::with_config(graph, FieldConfig::default())
    }

    pub fn with_config(graph: ConceptGraph, config: FieldConfig) -> Self {
        Self {
            graph,
            config,
            activation: BTreeMap::new(),
            inhibition: BTreeMap::new(),
            last_seeds: Vec::new(),
            last_context: Vec::new(),
            history: Vec::new(),
        }
    }

    /// One adjacency index per activation pass. `incident()` scans every
    /// assertion; on a 4k-node commonsense graph that turned a sub-10 ms field
    /// into an 18 s one.
    fn adjacency(&self) -> BTreeMap<String, Vec<AdjEdge>> {
        let mut adj: BTreeMap<String, Vec<AdjEdge>> = BTreeMap::new();
        for a in &self.graph.assertions {
            let weight =
                predicate_weight(&a.predicate) * a.confidence.clamp(0.0, 1.0) * a.origin.weight();
            adj.entry(a.subject.clone()).or_default().push(AdjEdge {
                to: a.object.clone(),
                predicate: a.predicate.clone(),
                forward: true,
                weight,
                origin: a.origin,
                source: a.source.clone(),
            });
            adj.entry(a.object.clone()).or_default().push(AdjEdge {
                to: a.subject.clone(),
                predicate: a.predicate.clone(),
                forward: false,
                weight,
                origin: a.origin,
                source: a.source.clone(),
            });
        }
        adj
    }

    /// Spreading activation from one or more equally weighted seeds.
    pub fn activate(
        &mut self,
        seeds: &[&str],
        context: &[&str],
        budget: usize,
    ) -> ActivationReport {
        let weighted: Vec<(String, f32)> = seeds.iter().map(|s| ((*s).to_string(), 1.0)).collect();
        self.activate_weighted(&weighted, context, budget, Vec::new())
    }

    /// Weighted spreading activation. Interpretation scores become seed weights,
    /// so a two-word label and a quality term can coexist without one drowning
    /// the other.
    pub fn activate_weighted(
        &mut self,
        seeds: &[(String, f32)],
        context: &[&str],
        budget: usize,
        interpretations: Vec<Interpretation>,
    ) -> ActivationReport {
        let started = Instant::now();
        let adj = self.adjacency();
        let mut missing = Vec::new();
        let mut seed_weights: BTreeMap<String, f32> = BTreeMap::new();
        for (s, w) in seeds {
            if self.graph.has(s) {
                *seed_weights.entry(s.clone()).or_insert(0.0) += w.max(0.05);
            } else {
                missing.push(s.clone());
            }
        }
        let context_ids: Vec<String> = context
            .iter()
            .filter(|c| self.graph.has(c))
            .map(|c| (*c).to_string())
            .collect();

        let mut act: BTreeMap<String, f32> = BTreeMap::new();
        for (s, w) in &seed_weights {
            act.insert(s.clone(), w.min(1.0));
        }
        for c in &context_ids {
            *act.entry(c.clone()).or_insert(0.0) += self.config.context_boost;
        }
        let seed_ids: BTreeSet<String> = seed_weights.keys().cloned().collect();
        self.last_seeds = seed_ids.iter().cloned().collect();
        self.last_context = context_ids.clone();

        let mut steps = 0;
        let mut converged = false;
        for _ in 0..self.config.max_steps {
            steps += 1;
            let mut next: BTreeMap<String, f32> = BTreeMap::new();
            for (id, a) in &act {
                next.insert(id.clone(), *a * self.config.decay);
            }
            for (id, a) in &act {
                let inh = self.inhibition.get(id).copied().unwrap_or(0.0);
                if *a <= inh {
                    continue;
                }
                for edge in adj.get(id).map(Vec::as_slice).unwrap_or(&[]) {
                    let other = &edge.to;
                    if !self.graph.has(other) {
                        continue;
                    }
                    // An inhibited concept is suppressed from the foreground:
                    // it neither receives activation nor propagates it. Its
                    // node and edges remain, so release is a state change, not
                    // a memory rewrite.
                    if self.inhibition.contains_key(other) {
                        continue;
                    }
                    let deg = adj.get(other).map(|v| v.len()).unwrap_or(1).max(1) as f32;
                    // Perceptual properties are the point of the cap query;
                    // do not let a broad hub's degree erase a direct match.
                    let damp = if edge.predicate.starts_with("has_") {
                        1.0
                    } else {
                        1.0 / (1.0 + self.config.degree_damping * deg)
                    };
                    *next.entry(other.clone()).or_insert(0.0) +=
                        *a * self.config.spread * edge.weight * damp;
                }
            }
            for id in self.inhibition.keys() {
                if let Some(v) = next.get_mut(id) {
                    *v = 0.0;
                }
            }
            for (id, inh) in &self.inhibition {
                if let Some(v) = next.get_mut(id) {
                    *v = (*v - *inh).max(0.0);
                }
            }
            // Keep total mass bounded: activation is a distribution, not an
            // amplifier. Without this, every shared hub saturates at the cap
            // and ranking carries no information.
            let mass: f32 = next.values().sum();
            let target_mass = seed_weights.values().sum::<f32>()
                + context_ids.len() as f32 * self.config.context_boost;
            if mass > 0.0 && target_mass > 0.0 {
                let scale = target_mass / mass;
                for v in next.values_mut() {
                    *v *= scale;
                }
            }
            for v in next.values_mut() {
                *v = v.min(self.config.cap);
            }
            if next.len() > self.config.max_active {
                let mut rows: Vec<(String, f32)> = next.into_iter().collect();
                rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                rows.truncate(self.config.max_active);
                next = rows.into_iter().collect();
            }
            next.retain(|id, v| {
                *v >= self.config.min_activation
                    || seed_ids.contains(id)
                    || context_ids.contains(id)
            });
            let delta: f32 = {
                let keys: BTreeSet<&String> = act.keys().chain(next.keys()).collect();
                keys.into_iter()
                    .map(|k| {
                        (act.get(k).copied().unwrap_or(0.0) - next.get(k).copied().unwrap_or(0.0))
                            .abs()
                    })
                    .sum()
            };
            act = next;
            if delta < self.config.epsilon {
                converged = true;
                break;
            }
        }
        self.activation = act.clone();

        let mut ranked: Vec<(String, f32)> = act.iter().map(|(id, v)| (id.clone(), *v)).collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        let limit = budget.min(self.config.top_k).max(1);
        let mut candidates = Vec::new();
        for (id, strength) in ranked.into_iter().take(self.config.max_active) {
            let Some(c) = self.graph.get(&id) else {
                continue;
            };
            // Quality nodes are shared evidence hubs, not interpretations.
            if c.kind == "quality" {
                continue;
            }
            let support = self.best_support(&adj, &seed_ids, &id, 3);
            let mut origins: BTreeSet<Origin> = BTreeSet::new();
            for p in &support {
                for h in &p.hops {
                    origins.insert(h.origin);
                }
            }
            let sources: BTreeSet<String> = adj
                .get(&id)
                .map(|edges| edges.iter().map(|e| e.source.clone()).collect())
                .unwrap_or_default();
            let confidence = if seed_ids.contains(&id) {
                1.0
            } else {
                let edge_conf = support.first().map(|p| p.min_weight()).unwrap_or(0.0);
                let hops = support.first().map(|p| p.hops.len()).unwrap_or(0);
                let path_decay = 0.9_f32.powi(hops.saturating_sub(1) as i32);
                (edge_conf * path_decay).clamp(0.0, 1.0)
            };
            candidates.push(ActiveConcept {
                id: id.clone(),
                label: c.label.clone(),
                kind: c.kind.clone(),
                source: c.source.clone(),
                sources: sources.into_iter().collect(),
                strength,
                confidence,
                inhibited: self.inhibition.contains_key(&id),
                origins: origins.into_iter().collect(),
                support,
            });
        }
        candidates.sort_by(|a, b| {
            rank_score(b)
                .partial_cmp(&rank_score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        candidates.truncate(limit);
        let active = candidates;
        let report = ActivationReport {
            seeds: seed_ids.iter().cloned().collect(),
            context: context_ids,
            missing_seeds: missing,
            interpretations,
            active,
            steps,
            converged,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            inhibited: self.inhibition.keys().cloned().collect(),
        };
        self.history.push(report.clone());
        while self.history.len() > self.config.history_cap {
            self.history.remove(0);
        }
        report
    }

    pub fn associate(&mut self, concept: &str, budget: usize) -> ActivationReport {
        self.activate(&[concept], &[], budget)
    }

    /// All label interpretations of the input, not one forced choice. This is
    /// how the field generalizes past a single demo concept: `bottle cap`
    /// contributes `bottle`, while `round`, `yellow`, and `plastic` seed the
    /// shared quality hubs that connect it to ontology/property neighbours.
    pub fn interpret(&self, input: &str) -> Vec<Interpretation> {
        let mut q = token_set(input);
        q.retain(|t| !STOPWORDS.contains(&t.as_str()));
        if q.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for c in self.graph.nodes.values() {
            let lt = token_set(&c.label);
            let matched: Vec<String> = lt.intersection(&q).cloned().collect();
            if matched.is_empty() {
                continue;
            }
            let label_score = matched.len() as f32 / lt.len().max(1) as f32;
            let query_score = matched.len() as f32 / q.len().max(1) as f32;
            let score = (0.65 * label_score + 0.35 * query_score).clamp(0.0, 1.0);
            if score < 0.2 {
                continue;
            }
            out.push(Interpretation {
                concept: c.id.clone(),
                label: c.label.clone(),
                source: c.source.clone(),
                score,
                matched,
            });
        }
        out.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.label.len().cmp(&b.label.len()))
                .then_with(|| a.concept.cmp(&b.concept))
        });
        // A one-word match inside a multiword label ("yellow" in "yellow star")
        // is noise when a stronger interpretation exists. Keep the strong set.
        if out.first().map(|i| i.score).unwrap_or(0.0) >= 0.5 {
            // Keep one-word object matches such as "cap" in "bottle cap"; drop
            // the 0.38 one-token matches from unrelated multiword labels.
            out.retain(|i| i.score >= 0.4);
        }
        out.truncate(8);
        out
    }

    /// Resolve free text to the single closest concept. `interpret` is the
    /// multi-hypothesis form; this is kept for callers that need one id.
    pub fn resolve(&self, text: &str) -> Option<String> {
        let interps = self.interpret(text);
        interps
            .iter()
            .find(|i| {
                self.graph
                    .get(&i.concept)
                    .map(|c| c.kind != "quality")
                    .unwrap_or(false)
            })
            .or_else(|| interps.first())
            .map(|i| i.concept.clone())
    }

    /// Interpret the input, then seed every interpretation with its score.
    pub fn activate_text(
        &mut self,
        input: &str,
        context: &[&str],
        budget: usize,
    ) -> ActivationReport {
        let interpretations = self.interpret(input);
        if interpretations.is_empty() {
            let started = Instant::now();
            let report = ActivationReport {
                seeds: Vec::new(),
                context: Vec::new(),
                missing_seeds: vec![input.to_string()],
                interpretations: Vec::new(),
                active: Vec::new(),
                steps: 0,
                converged: true,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                inhibited: self.inhibition.keys().cloned().collect(),
            };
            self.history.push(report.clone());
            while self.history.len() > self.config.history_cap {
                self.history.remove(0);
            }
            return report;
        }
        let seeds: Vec<(String, f32)> = interpretations
            .iter()
            .map(|i| (i.concept.clone(), i.score))
            .collect();
        self.activate_weighted(&seeds, context, budget, interpretations)
    }

    /// Suppress a concept from the foreground. The graph is untouched; the
    /// concept remains addressable and returns when inhibition is released.
    pub fn inhibit(&mut self, concept: &str, strength: f32) {
        let current = self.inhibition.get(concept).copied().unwrap_or(0.0);
        self.inhibition
            .insert(concept.to_string(), (current + strength.max(0.0)).min(4.0));
        if let Some(v) = self.activation.get_mut(concept) {
            *v = 0.0;
        }
    }

    pub fn release(&mut self, concept: &str) -> bool {
        self.inhibition.remove(concept).is_some()
    }

    pub fn release_all(&mut self) {
        self.inhibition.clear();
    }

    pub fn inhibition_of(&self, concept: &str) -> f32 {
        self.inhibition.get(concept).copied().unwrap_or(0.0)
    }

    /// Apply graph changes and re-run the last seed set. This is the
    /// incremental update path; it does not retrain anything.
    pub fn observe_delta(&mut self, delta: GraphDelta) -> DeltaReport {
        let started = Instant::now();
        let mut added_concepts = 0;
        for c in delta.add_concepts {
            self.graph.add_concept(c);
            added_concepts += 1;
        }
        let mut added_assertions = 0;
        for a in delta.add_assertions {
            let key = a.key();
            if !self.graph.assertions.iter().any(|x| x.key() == key) {
                self.graph.assertions.push(a);
                added_assertions += 1;
            }
        }
        let mut removed_assertions = 0;
        for key in delta.remove_keys {
            if self.graph.remove_assertion(&key) {
                removed_assertions += 1;
            }
        }
        let seeds = self.last_seeds.clone();
        let context = self.last_context.clone();
        let reactivated = if seeds.is_empty() {
            None
        } else {
            let refs: Vec<&str> = seeds.iter().map(String::as_str).collect();
            let ctx: Vec<&str> = context.iter().map(String::as_str).collect();
            Some(self.activate(&refs, &ctx, self.config.top_k))
        };
        DeltaReport {
            added_concepts,
            added_assertions,
            removed_assertions,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            reactivated,
        }
    }

    pub fn explain_association(&self, candidate: &str) -> Option<&ActiveConcept> {
        self.history.iter().rev().find_map(|r| r.find(candidate))
    }

    pub fn snapshot(&self) -> FieldSnapshot {
        FieldSnapshot {
            activation: self.activation.clone(),
            inhibition: self.inhibition.clone(),
            last_seeds: self.last_seeds.clone(),
            last_context: self.last_context.clone(),
            graph_nodes: self.graph.nodes.len(),
            graph_assertions: self.graph.assertions.len(),
            config: self.config.clone(),
        }
    }

    pub fn history(&self) -> &[ActivationReport] {
        &self.history
    }

    /// Best simple paths from any seed to `target`, bounded in depth and
    /// expansions. Deterministic: shorter paths first, then stronger.
    fn best_support(
        &self,
        adj: &BTreeMap<String, Vec<AdjEdge>>,
        seeds: &BTreeSet<String>,
        target: &str,
        max_hops: usize,
    ) -> Vec<SupportPath> {
        // One backward BFS from the target until it reaches a seed. The earlier
        // forward BFS ran once per seed per target and dominated the runtime.
        let mut paths: Vec<SupportPath> = Vec::new();
        let mut queue: VecDeque<(String, Vec<SupportHop>)> = VecDeque::new();
        queue.push_back((target.to_string(), Vec::new()));
        let mut expansions = 0usize;
        while let Some((current, path)) = queue.pop_front() {
            expansions += 1;
            if expansions > 300 || path.len() >= max_hops {
                continue;
            }
            for edge in adj.get(&current).map(Vec::as_slice).unwrap_or(&[]) {
                let other = &edge.to;
                if path.iter().any(|h| &h.from == other) || path.iter().any(|h| &h.to == other) {
                    continue;
                }
                let hop = SupportHop {
                    from: other.clone(),
                    predicate: edge.predicate.clone(),
                    to: current.clone(),
                    forward: !edge.forward,
                    weight: edge.weight,
                    origin: edge.origin,
                };
                let mut next = path.clone();
                next.insert(0, hop);
                if seeds.contains(other) {
                    paths.push(SupportPath {
                        seed: other.clone(),
                        hops: next,
                    });
                    if paths.len() >= 4 {
                        break;
                    }
                } else if next.len() < max_hops {
                    queue.push_back((other.clone(), next));
                }
            }
        }
        paths.sort_by(|a, b| {
            a.hops
                .len()
                .cmp(&b.hops.len())
                .then_with(|| {
                    b.min_weight()
                        .partial_cmp(&a.min_weight())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.summary().cmp(&b.summary()))
        });
        paths.truncate(2);
        paths
    }
}

/// Rank by activation plus corroboration: a concept asserted by two
/// independent sources ranks above a single-source hub; multiple support paths
/// add a smaller bonus. This is what lets the ontology and the property graph
/// reinforce one another ("keep both") instead of one drowning the other.
fn rank_score(a: &ActiveConcept) -> f32 {
    let corroboration = 1.0 + 0.25 * (a.sources.len().min(4).saturating_sub(1) as f32);
    let support = 1.0 + 0.1 * a.support.len().min(2) as f32;
    a.strength * corroboration * support
}

/// Declared predicate weight. Perceptual links carry less structure than a
/// causal or containment link; the numbers are a prior, not a probability.
pub fn predicate_weight(predicate: &str) -> f32 {
    match predicate {
        "has_color" | "has_shape" | "has_material" | "has_size" => 1.0,
        "has_property" => 0.8,
        "contains" | "part_of" | "has_part" => 0.9,
        "used_for" | "does" | "permits" => 0.6,
        "capable_of" => 0.35,
        "causes" | "produces" | "transforms" | "drives" | "rotates" | "orbits" => 1.0,
        "is_a" | "kind_of" => 0.45,
        "depends_on" | "requires" | "constrains" | "prevents" | "resists" => 0.85,
        _ => 0.6,
    }
}

/// Coarse relation class used by structural mapping and analogy typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RelationClass {
    Perceptual,
    Functional,
    Causal,
    Structural,
    Other,
}

pub fn relation_class(predicate: &str) -> RelationClass {
    match predicate {
        "has_color" | "has_shape" | "has_material" | "has_size" => RelationClass::Perceptual,
        "contains" | "part_of" | "has_part" | "used_for" | "does" | "permits" => {
            RelationClass::Functional
        }
        "causes" | "produces" | "transforms" | "drives" | "rotates" | "orbits" => {
            RelationClass::Causal
        }
        "is_a" | "kind_of" | "depends_on" | "requires" | "constrains" | "prevents" | "resists" => {
            RelationClass::Structural
        }
        _ => RelationClass::Other,
    }
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

fn token_set(text: &str) -> BTreeSet<String> {
    tokens(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Source;

    fn cap_graph() -> ConceptGraph {
        let mut g = ConceptGraph::new();
        g.add_source(Source::new("test", "CC0-1.0", "local"));
        g.concept("cap", "bottle cap", "artifact");
        g.concept("sun", "Sun", "celestial");
        g.concept("wheel", "wheel", "artifact");
        g.concept("book", "book", "artifact");
        g.property("cap", "color", "yellow", Origin::Observed, 1.0, "test");
        g.property("cap", "shape", "round", Origin::Observed, 1.0, "test");
        g.property("sun", "color", "yellow", Origin::Imported, 0.9, "test");
        g.property("sun", "shape", "round", Origin::Imported, 0.9, "test");
        g.property("wheel", "shape", "round", Origin::Imported, 0.9, "test");
        g.property(
            "book",
            "shape",
            "rectangular",
            Origin::Imported,
            0.9,
            "test",
        );
        g
    }

    #[test]
    fn shared_qualities_activate_related_concepts() {
        let mut f = Field::new(cap_graph());
        let r = f.activate(&["cap"], &[], 6);
        assert_eq!(r.seeds, vec!["cap"]);
        assert!(r.find("sun").is_some(), "sun should be active: {r:?}");
        assert!(r.find("wheel").is_some(), "wheel should be active: {r:?}");
        let sun = r.find("sun").unwrap();
        assert!(!sun.support.is_empty(), "sun must carry a why-path");
        assert!(sun
            .support
            .iter()
            .any(|p| p.summary().contains("has_shape") || p.summary().contains("has_color")));
        assert!(r.find("book").map(|b| b.strength).unwrap_or(0.0) < sun.strength);
    }

    #[test]
    fn partial_text_resolves_to_a_concept_and_activates_it() {
        let mut f = Field::new(cap_graph());
        assert_eq!(f.resolve("round yellow cap").as_deref(), Some("cap"));
        let r = f.activate_text("A small, round, yellow plastic bottle cap.", &[], 6);
        assert!(r.seeds.contains(&"cap".to_string()));
        assert!(r.seeds.iter().any(|s| s == "q:shape:round"));
        assert!(r.find("sun").is_some());
        assert!(f.resolve("unrelated zzzz").is_none());
    }

    #[test]
    fn activation_is_deterministic() {
        let mut f = Field::new(cap_graph());
        let a = f.activate(&["cap"], &[], 6);
        let b = f.activate(&["cap"], &[], 6);
        assert_eq!(
            a.active
                .iter()
                .map(|x| (&x.id, x.strength))
                .collect::<Vec<_>>(),
            b.active
                .iter()
                .map(|x| (&x.id, x.strength))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn inhibition_hides_without_deleting_and_release_restores() {
        let mut f = Field::new(cap_graph());
        let before = f.activate(&["cap"], &[], 6);
        assert!(before.find("sun").is_some());
        f.inhibit("sun", 2.0);
        let during = f.activate(&["cap"], &[], 6);
        assert!(
            during.find("sun").is_none(),
            "sun must be suppressed: {during:?}"
        );
        assert!(f.graph.has("sun"), "inhibition must not delete the node");
        assert!(f.graph.incoming("q:color:yellow").len() >= 2);
        assert!(f.release("sun"));
        let after = f.activate(&["cap"], &[], 6);
        assert!(
            after.find("sun").is_some(),
            "release must restore eligibility"
        );
    }

    #[test]
    fn delta_updates_the_field_without_rebuild() {
        let mut f = Field::new(cap_graph());
        f.activate(&["cap"], &[], 6);
        let d = f.observe_delta(GraphDelta {
            add_assertions: vec![Assertion {
                subject: "cap".into(),
                predicate: "used_for".into(),
                object: "sealing".into(),
                origin: Origin::Observed,
                confidence: 1.0,
                source: "test".into(),
                evidence: vec![],
            }],
            add_concepts: vec![Concept::new("sealing", "sealing", "function")],
            remove_keys: vec![],
        });
        assert_eq!(d.added_assertions, 1);
        assert!(d.reactivated.is_some());
        assert!(f.graph.has("sealing"));
    }
}
