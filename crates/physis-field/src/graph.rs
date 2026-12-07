//! Typed concept graph: the substrate the field activates and maps.
//!
//! This is a *derived projection*, not a second canonical store. Every node and
//! assertion carries an origin (`Observed`, `Imported`, `Inferred`, `User`) and
//! a source id; inferred material is never presented as observed. The graph can
//! be built from hand-authored demo data, an imported licensed subset, or an
//! adapter over Physis's canonical `Snapshot` (the adapter is intentionally
//! separate; this crate does not mutate the canonical log).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

/// Where an assertion came from. This is the difference between "the cap is
/// yellow" (observed), "a sun is round" (imported knowledge), and "the cap is
/// like a sun" (inferred).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
pub enum Origin {
    /// Received in the current input or an observation.
    Observed,
    /// Imported from a licensed external source.
    Imported,
    /// Produced by the engine (analogy, candidate inference).
    Inferred,
    /// Explicitly asserted or corrected by the user.
    User,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Observed => "observed",
            Origin::Imported => "imported",
            Origin::Inferred => "inferred",
            Origin::User => "user",
        }
    }

    /// Inferred edges are weaker than observed/user ones; imported edges sit
    /// between. This is a declared prior, not a learned probability.
    pub fn weight(self) -> f32 {
        match self {
            Origin::Observed => 1.0,
            Origin::Imported => 0.85,
            Origin::Inferred => 0.55,
            Origin::User => 1.0,
        }
    }
}

/// A named source with its licence. Kept even when the source is only a demo,
/// so a reader can never mistake hand-authored data for imported knowledge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub license: String,
    pub url: String,
}

impl Source {
    pub fn new(id: impl Into<String>, license: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            license: license.into(),
            url: url.into(),
        }
    }
}

/// One concept node. Stable identity is `id`; `label` is display only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Concept {
    pub id: String,
    pub label: String,
    pub kind: String,
    /// Source id of the assertion that introduced the concept (attribution).
    #[serde(default)]
    pub source: String,
    /// Licence of that source (`CC-BY-4.0`, `CC-BY-SA-4.0`, `CC0-1.0`, …).
    #[serde(default)]
    pub license: String,
    /// Convenience view of `has_*` assertions. The assertions are authoritative.
    #[serde(default)]
    pub properties: BTreeMap<String, Vec<String>>,
    /// Optional compact vector; candidate retrieval only, never identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
}

impl Concept {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind: kind.into(),
            source: String::new(),
            license: String::new(),
            properties: BTreeMap::new(),
            vector: None,
        }
    }
}

/// One directed, typed assertion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assertion {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub origin: Origin,
    pub confidence: f32,
    /// Id of the [`Source`] that supplied it.
    pub source: String,
    /// Opaque evidence handles (observation seqs, user edit ids, demo rows).
    #[serde(default)]
    pub evidence: Vec<String>,
}

impl Assertion {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.subject, self.predicate, self.object)
    }
}

/// A concept graph with no dangling quality nodes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConceptGraph {
    pub nodes: BTreeMap<String, Concept>,
    pub assertions: Vec<Assertion>,
    pub sources: BTreeMap<String, Source>,
}

impl ConceptGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_source(&mut self, source: Source) -> &mut Self {
        self.sources.insert(source.id.clone(), source);
        self
    }

    pub fn add_concept(&mut self, concept: Concept) -> &mut Self {
        self.nodes.insert(concept.id.clone(), concept);
        self
    }

    pub fn concept(&mut self, id: &str, label: &str, kind: &str) -> &mut Self {
        self.add_concept(Concept::new(id, label, kind))
    }

    pub fn set_source(&mut self, id: &str, source: &str, license: &str) {
        if let Some(c) = self.nodes.get_mut(id) {
            if c.source.is_empty() {
                c.source = source.to_string();
                c.license = license.to_string();
            }
        }
    }

    /// Load attributed JSONL facts. Every record keeps its own source,
    /// licence and evidence; nothing is promoted to a different origin.
    pub fn from_jsonl(text: &str) -> anyhow::Result<Self> {
        #[derive(serde::Deserialize)]
        struct Fact {
            subject: String,
            predicate: String,
            object: String,
            #[serde(default)]
            subject_label: Option<String>,
            #[serde(default)]
            object_label: Option<String>,
            source: String,
            license: String,
            #[serde(default)]
            origin: Option<String>,
            #[serde(default)]
            confidence: Option<f32>,
            #[serde(default)]
            evidence: Vec<String>,
        }
        let mut g = ConceptGraph::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let f: Fact = serde_json::from_str(line)
                .map_err(|e| anyhow::anyhow!("jsonl line {}: {e}", n + 1))?;
            let url = if f.source.starts_with("nextkb") {
                "https://qrg.northwestern.edu/nextkb/index.html"
            } else if f.source.starts_with("conceptnet") {
                "https://conceptnet.io"
            } else {
                ""
            };
            g.sources
                .entry(f.source.clone())
                .or_insert_with(|| Source::new(f.source.clone(), f.license.clone(), url));
            let kind = if f.subject.starts_with("q:") {
                "quality"
            } else {
                "concept"
            };
            g.nodes
                .entry(f.subject.clone())
                .or_insert_with(|| Concept::new(&f.subject, &f.subject, kind))
                .source = f.source.clone();
            if let Some(label) = f.subject_label {
                if let Some(c) = g.nodes.get_mut(&f.subject) {
                    if !label.is_empty() {
                        c.label = label;
                        c.license = f.license.clone();
                    }
                }
            }
            let okind = if f.object.starts_with("q:") {
                "quality"
            } else {
                "concept"
            };
            g.nodes
                .entry(f.object.clone())
                .or_insert_with(|| Concept::new(&f.object, &f.object, okind))
                .source = f.source.clone();
            if let Some(label) = f.object_label {
                if let Some(c) = g.nodes.get_mut(&f.object) {
                    if !label.is_empty() {
                        c.label = label;
                        c.license = f.license.clone();
                    }
                }
            }
            let origin = match f.origin.as_deref().unwrap_or("imported") {
                "observed" => Origin::Observed,
                "inferred" => Origin::Inferred,
                "user" => Origin::User,
                _ => Origin::Imported,
            };
            let a = Assertion {
                subject: f.subject,
                predicate: f.predicate,
                object: f.object,
                origin,
                confidence: f.confidence.unwrap_or(0.8).clamp(0.0, 1.0),
                source: f.source,
                evidence: f.evidence,
            };
            if seen.insert(a.key()) {
                g.assertions.push(a);
            }
        }
        Ok(g)
    }

    /// Adapter over the canonical snapshot. Canonical ids are preserved; every
    /// relation becomes an `Observed` assertion sourced from `physis-observe`.
    /// This is how the field runs over a real code/document world without a
    /// second store.
    pub fn from_snapshot(snap: &physis_query::Snapshot) -> Self {
        let mut g = ConceptGraph::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        g.sources.insert(
            "physis-observe".into(),
            Source::new("physis-observe", "Apache-2.0", "local"),
        );
        for e in snap.entities.values() {
            let mut c = Concept::new(&e.id.0, &e.label, &e.kind);
            c.source = "physis-observe".into();
            c.license = "Apache-2.0".into();
            g.nodes.insert(e.id.0.clone(), c);
        }
        for r in &snap.edges {
            let a = Assertion {
                subject: r.source.0.clone(),
                predicate: r.predicate.as_str().to_ascii_lowercase(),
                object: r.target.0.clone(),
                origin: Origin::Observed,
                confidence: r.confidence,
                source: "physis-observe".into(),
                evidence: r.provenance.iter().map(|s| format!("#{s}")).collect(),
            };
            if seen.insert(a.key()) {
                g.assertions.push(a);
            }
        }
        g
    }

    pub fn get(&self, id: &str) -> Option<&Concept> {
        self.nodes.get(id)
    }

    pub fn has(&self, id: &str) -> bool {
        self.nodes.contains_key(id)
    }

    /// Insert a quality node (`q:<key>:<value>`) if absent. Quality nodes make
    /// shared perceptual evidence explicit: two concepts that are both round
    /// point at the same `q:shape:round`, so activation and mapping can find the
    /// shared structure without string heuristics.
    pub fn quality(&mut self, key: &str, value: &str) -> String {
        let id = format!("q:{key}:{}", slug(value));
        self.nodes
            .entry(id.clone())
            .or_insert_with(|| Concept::new(id.clone(), value.to_string(), "quality"));
        id
    }

    /// Assert `id --has_<key>--> q:<key>:<value>` and record the property.
    pub fn property(
        &mut self,
        id: &str,
        key: &str,
        value: &str,
        origin: Origin,
        confidence: f32,
        source: &str,
    ) -> &mut Self {
        let q = self.quality(key, value);
        self.nodes
            .entry(id.to_string())
            .or_insert_with(|| Concept::new(id, id, "concept"))
            .properties
            .entry(key.to_string())
            .or_default()
            .push(value.to_string());
        self.relation(id, &format!("has_{key}"), &q, origin, confidence, source)
    }

    pub fn relation(
        &mut self,
        subject: &str,
        predicate: &str,
        object: &str,
        origin: Origin,
        confidence: f32,
        source: &str,
    ) -> &mut Self {
        let assertion = Assertion {
            subject: subject.to_string(),
            predicate: predicate.to_string(),
            object: object.to_string(),
            origin,
            confidence: confidence.clamp(0.0, 1.0),
            source: source.to_string(),
            evidence: Vec::new(),
        };
        if !self.assertions.iter().any(|a| a.key() == assertion.key()) {
            self.assertions.push(assertion);
        }
        self
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        if let Some(last) = self.assertions.last_mut() {
            last.evidence.push(evidence.into());
        }
        self
    }

    /// Directed assertions.
    pub fn outgoing(&self, id: &str) -> Vec<&Assertion> {
        self.assertions.iter().filter(|a| a.subject == id).collect()
    }

    pub fn incoming(&self, id: &str) -> Vec<&Assertion> {
        self.assertions.iter().filter(|a| a.object == id).collect()
    }

    pub fn incident(&self, id: &str) -> Vec<(&Assertion, bool)> {
        self.assertions
            .iter()
            .filter_map(|a| {
                if a.subject == id {
                    Some((a, true))
                } else if a.object == id {
                    Some((a, false))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn degree(&self, id: &str) -> usize {
        self.incident(id).len()
    }

    /// Deterministic edge order, independent of insertion history.
    pub fn sorted_assertions(&self) -> Vec<&Assertion> {
        let mut rows: Vec<&Assertion> = self.assertions.iter().collect();
        rows.sort_by(|a, b| {
            (&a.subject, &a.predicate, &a.object).cmp(&(&b.subject, &b.predicate, &b.object))
        });
        rows
    }

    /// Text used only for lexical/embedding candidate retrieval — never for
    /// structural scoring.
    pub fn text(&self, id: &str) -> String {
        let Some(c) = self.nodes.get(id) else {
            return id.to_string();
        };
        let mut out = format!("{} {} {}", c.label, c.kind, id);
        for (k, vals) in &c.properties {
            out.push(' ');
            out.push_str(k);
            for v in vals {
                out.push(' ');
                out.push_str(v);
            }
        }
        for a in self.outgoing(id).into_iter().take(12) {
            out.push(' ');
            out.push_str(&a.predicate.replace('_', " "));
            if let Some(o) = self.nodes.get(&a.object) {
                out.push(' ');
                out.push_str(&o.label);
            }
        }
        out
    }

    /// Bounded subgraph around `root` (both directions). Deterministic order:
    /// nearest ring, then id.
    pub fn subgraph(&self, root: &str, depth: usize, max_nodes: usize) -> ConceptGraph {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut order: Vec<String> = Vec::new();
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        if self.nodes.contains_key(root) {
            queue.push_back((root.to_string(), 0));
            seen.insert(root.to_string());
        }
        while let Some((id, d)) = queue.pop_front() {
            if order.len() >= max_nodes {
                break;
            }
            order.push(id.clone());
            if d >= depth {
                continue;
            }
            let mut next: BTreeSet<String> = BTreeSet::new();
            for (a, _) in self.incident(&id) {
                let other = if a.subject == id {
                    &a.object
                } else {
                    &a.subject
                };
                if self.nodes.contains_key(other) && seen.insert(other.clone()) {
                    next.insert(other.clone());
                }
            }
            for n in next {
                queue.push_back((n, d + 1));
            }
        }
        let keep: BTreeSet<&String> = order.iter().collect();
        let mut g = ConceptGraph::new();
        g.sources = self.sources.clone();
        for id in &order {
            if let Some(c) = self.nodes.get(id) {
                g.nodes.insert(id.clone(), c.clone());
            }
        }
        for a in &self.assertions {
            if keep.contains(&a.subject) && keep.contains(&a.object) {
                g.assertions.push(a.clone());
            }
        }
        g
    }

    /// Structural defect check. An assertion whose endpoint is absent is
    /// reported, never silently retained as a ghost.
    pub fn dangling(&self) -> Vec<String> {
        let mut out = Vec::new();
        for a in &self.assertions {
            if !self.nodes.contains_key(&a.subject) {
                out.push(format!("{} (missing subject)", a.key()));
            }
            if !self.nodes.contains_key(&a.object) {
                out.push(format!("{} (missing object)", a.key()));
            }
        }
        out
    }

    pub fn remove_assertion(&mut self, key: &str) -> bool {
        let before = self.assertions.len();
        self.assertions.retain(|a| a.key() != key);
        before != self.assertions.len()
    }

    pub fn nodes_of_kind(&self, kind: &str) -> Vec<&Concept> {
        self.nodes.values().filter(|c| c.kind == kind).collect()
    }
}

fn slug(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> ConceptGraph {
        let mut g = ConceptGraph::new();
        g.add_source(Source::new("test", "CC0-1.0", "local"));
        g.concept("cap", "bottle cap", "artifact");
        g.concept("sun", "Sun", "celestial");
        g.property("cap", "shape", "round", Origin::Observed, 1.0, "test");
        g.property("sun", "shape", "round", Origin::Imported, 0.9, "test");
        g
    }

    #[test]
    fn shared_quality_is_one_node_and_two_edges() {
        let g = graph();
        assert!(g.has("q:shape:round"));
        assert_eq!(g.incoming("q:shape:round").len(), 2);
        assert_eq!(g.degree("q:shape:round"), 2);
        assert!(g.dangling().is_empty());
    }

    #[test]
    fn subgraph_is_bounded_and_keeps_edges_between_kept_nodes() {
        let g = graph();
        let s = g.subgraph("cap", 2, 10);
        assert!(s.has("cap") && s.has("sun") && s.has("q:shape:round"));
        assert_eq!(s.assertions.len(), 2);
    }

    #[test]
    fn snapshot_adapter_preserves_canonical_ids() {
        use physis_kernel::{EntityId, Relation, TemporalValidity};
        use physis_query::{Entity, Snapshot};
        let a = Entity {
            id: EntityId::new("file", "src/lib.rs"),
            kind: "file".into(),
            label: "src/lib.rs".into(),
            evidence: vec![1],
        };
        let b = Entity {
            id: EntityId::new("symbol", "src/lib.rs::alpha"),
            kind: "symbol".into(),
            label: "alpha".into(),
            evidence: vec![2],
        };
        let mut snap = Snapshot::default();
        snap.entities.insert(a.id.0.clone(), a.clone());
        snap.entities.insert(b.id.0.clone(), b.clone());
        snap.edges.push(Relation {
            source: a.id.clone(),
            predicate: physis_kernel::RelationType::Defines,
            target: b.id.clone(),
            confidence: 1.0,
            provenance: vec![2],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let g = ConceptGraph::from_snapshot(&snap);
        assert!(g.has("file:src/lib.rs"));
        assert!(g.has("symbol:src/lib.rs::alpha"));
        let e = g
            .assertions
            .iter()
            .find(|x| x.predicate == "defines")
            .expect("canonical relation mapped");
        assert_eq!(e.subject, "file:src/lib.rs");
        assert_eq!(e.object, "symbol:src/lib.rs::alpha");
        assert_eq!(e.origin, Origin::Observed);
    }

    #[test]
    fn removing_an_assertion_does_not_delete_nodes() {
        let mut g = graph();
        assert!(g.remove_assertion("cap|has_shape|q:shape:round"));
        assert!(g.has("cap") && g.has("q:shape:round"));
        assert_eq!(g.incoming("q:shape:round").len(), 1);
    }
}
