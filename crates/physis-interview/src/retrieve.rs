//! Retrieval: normalize → lexical legs → RRF → related/recipe expansion.
//!
//! One retrieval stack, not two: the BM25 scorer is
//! `physis_projection::Bm25Projection` (the same one `physis search` uses) and
//! fusion is `physis_search::fuse_rrf` (the same RRF the context compiler
//! uses). This module only decides *what* is indexed (primitive concept text,
//! not commands or examples) and *what* gets expanded afterwards.
//!
//! Legs, in the order the pipeline runs:
//! ```text
//! 1. exact   — id, alias or listed interview question matches verbatim
//! 2. lexical — BM25 over concept text (title/aliases/tags/questions/invariant
//!              /when_to_use/avoid_when/failure_modes)
//! 3. related — depth-1 neighbours of the winners, decayed
//! 4. recipe  — a matched recipe contributes its composed primitives
//! ```
//! Every hit carries `why`: reasons are data, so a composed answer can show
//! why each primitive is present instead of asserting it.

use std::collections::{BTreeMap, BTreeSet};

use physis_projection::{Bm25Index, Bm25Projection, Projection, SearchResult};

use crate::corpus::Corpus;
use crate::primitive::Primitive;

/// Score decay applied to a primitive reached through a `related` edge.
const RELATED_DECAY: f32 = 0.35;
/// Score decay applied to a primitive contributed by a matched recipe.
const COMPOSE_DECAY: f32 = 0.55;
/// RRF constant, matching `physis-search`'s fusion.
const RRF_K: f32 = 60.0;

/// Words dropped during normalization. Deliberately tiny and stable: dropping
/// too much would make "how do I not lose data" and "how do I lose data"
/// collide.
pub const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "could", "do", "does", "for", "from",
    "have", "how", "i", "if", "in", "into", "is", "it", "me", "my", "of", "on", "or", "should",
    "that", "the", "their", "them", "then", "there", "this", "to", "us", "was", "we", "what",
    "when", "which", "why", "will", "with", "would", "you", "your",
];

/// Normalize a question for lookup and cache keying. Deterministic, no model.
pub fn normalize(q: &str) -> String {
    q.to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .filter(|w| !STOPWORDS.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Conservative plural folding: `replicas` → `replica`, `retries` → `retry`,
/// `policies` → `policy`. Not a stemmer — `class`, `bus` and `status` are left
/// alone (they end in `ss`/`us`). Applied identically to indexed text and to
/// query text, so "how do pods roll" finds `pod` without inventing morphology:
/// an interviewer asking about "replicas" must not miss the `replica` primitive.
pub fn fold(token: &str) -> String {
    let t = token.to_ascii_lowercase();
    if t.len() > 4 && t.ends_with("ies") {
        return format!("{}y", &t[..t.len() - 3]);
    }
    if t.len() > 3
        && t.ends_with('s')
        && !t.ends_with("ss")
        && !t.ends_with("us")
        && !t.ends_with("is")
    {
        return t[..t.len() - 1].to_string();
    }
    t
}

/// Fold a whole query string: split, fold each token, rejoin. Used before
/// handing a query to the BM25 scorer, whose own tokenizer we do not control.
pub fn fold_text(text: &str) -> String {
    text.split_whitespace()
        .map(fold)
        .collect::<Vec<_>>()
        .join(" ")
}

/// One ranked primitive, with the reasons it was retrieved.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: String,
    pub score: f32,
    /// Human-readable reasons (`alias:rolling update`, `related-of:k8s.deployment`,
    /// `bm25`, `question`, `compose-of:recipe.webhook-receiver`). Data, never
    /// narrative: the composed answer prints them verbatim.
    pub why: Vec<String>,
}

/// Derived indices over one corpus. Rebuildable from the corpus at any time —
/// this is a projection, not a store.
#[derive(Debug, Clone, Default)]
pub struct InterviewIndex {
    /// BM25 over retrievable primitives' concept text.
    primaries: Bm25Index,
    /// BM25 over recipes (`title`/`question`/`aliases`/`properties`).
    recipes: Bm25Index,
    /// primitive id per document index, in index order.
    primary_ids: Vec<String>,
    recipe_ids: Vec<String>,
    /// normalized alias → primitive ids.
    aliases: BTreeMap<String, Vec<String>>,
    /// normalized listed question → primitive ids.
    questions: BTreeMap<String, Vec<String>>,
    /// normalized id → canonical id (so `:q rolling update` hits the id too).
    ids: BTreeMap<String, String>,
    /// corpus content address the index was built from.
    pub corpus_fp: String,
}

/// Build the same index structure `Bm25Projection::build` builds, over
/// arbitrary documents instead of a snapshot: `(id, body)` pairs in.
fn build_bm25(docs: &[(String, String)]) -> (Bm25Index, Vec<String>) {
    let mut idx = Bm25Index::default();
    let mut ids: Vec<String> = Vec::new();
    for (id, body) in docs {
        let di = idx.doc_ids.len() as u32;
        idx.doc_ids.push(id.clone());
        let mut len = 0usize;
        for t in body
            .to_ascii_lowercase()
            .split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
            .filter(|s| !s.is_empty())
            .map(fold)
        {
            len += 1;
            *idx.tokens.entry(t).or_default().entry(di).or_insert(0) += 1;
        }
        idx.doc_len.push(len);
        idx.docs.insert(id.clone(), body.clone());
        ids.push(id.clone());
    }
    idx.n_docs = idx.docs.len();
    idx.avgdl = if idx.n_docs > 0 {
        idx.doc_len.iter().sum::<usize>() as f64 / idx.n_docs as f64
    } else {
        0.0
    };
    (idx, ids)
}

impl InterviewIndex {
    /// Build both indices from a corpus. O(corpus), no model calls.
    pub fn build(corpus: &Corpus) -> Self {
        let primary_docs: Vec<(String, String)> = corpus
            .primitives()
            .map(|p| (p.id.clone(), p.search_text()))
            .collect();
        let recipe_docs: Vec<(String, String)> = corpus
            .recipes()
            .map(|p| (p.id.clone(), recipe_text(p)))
            .collect();
        let (primaries, primary_ids) = build_bm25(&primary_docs);
        let (recipes, recipe_ids) = build_bm25(&recipe_docs);

        let mut aliases: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut questions: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        for p in corpus.all() {
            ids.insert(normalize(&p.id), p.id.clone());
            for a in p.aliases() {
                aliases.entry(normalize(&a)).or_default().push(p.id.clone());
            }
            for q in p.questions() {
                questions
                    .entry(normalize(&q))
                    .or_default()
                    .push(p.id.clone());
            }
        }
        for v in aliases.values_mut().chain(questions.values_mut()) {
            v.sort();
            v.dedup();
        }

        Self {
            primaries,
            recipes,
            primary_ids,
            recipe_ids,
            aliases,
            questions,
            ids,
            corpus_fp: corpus.fingerprint().to_string(),
        }
    }

    /// Raw BM25 over primitive concept text (the lexical leg). The query is
    /// folded the same way the indexed text was, so `replicas` and `replica`
    /// are the same token on both sides.
    pub fn lexical(&self, query: &str, limit: usize) -> Vec<SearchResult> {
        Bm25Projection::search(&self.primaries, &fold_text(query), limit)
    }

    /// The lexical leg under explicit BM25 parameters. Same index, same fold;
    /// only the scorer changes, so a relevance harness measures the real
    /// pipeline instead of a re-implementation of it.
    pub fn lexical_with(
        &self,
        query: &str,
        limit: usize,
        params: physis_projection::Bm25Params,
    ) -> Vec<SearchResult> {
        physis_projection::search_bm25_with(&self.primaries, &fold_text(query), limit, params)
    }

    /// Raw BM25 over recipes (the architecture leg), folded identically.
    pub fn lexical_recipes(&self, problem: &str, limit: usize) -> Vec<SearchResult> {
        Bm25Projection::search(&self.recipes, &fold_text(problem), limit)
    }

    /// Document index of a primitive id inside the primary index.
    pub fn doc_index(&self, id: &str) -> Option<usize> {
        self.primary_ids.iter().position(|d| d == id)
    }

    /// Index order (deterministic reports and tests).
    pub fn indexed_primitive_ids(&self) -> &[String] {
        &self.primary_ids
    }

    pub fn indexed_recipe_ids(&self) -> &[String] {
        &self.recipe_ids
    }

    /// Why a primitive matched through the exact legs. Empty means "BM25 only".
    fn exact_reasons(&self, id: &str, normalized_q: &str) -> Vec<String> {
        let mut why: Vec<String> = Vec::new();
        if self.ids.get(normalized_q).is_some_and(|canon| canon == id) {
            why.push("id".to_string());
        }
        for (alias, ids) in &self.aliases {
            if !alias.is_empty() && alias.contains(normalized_q) && ids.iter().any(|i| i == id) {
                why.push(format!("alias:{alias}"));
            }
        }
        for (q, ids) in &self.questions {
            if !q.is_empty() && q.contains(normalized_q) && ids.iter().any(|i| i == id) {
                why.push("question".to_string());
            }
        }
        why.sort();
        why.dedup();
        why
    }

    /// Exact-leg hits: normalized id / alias / listed-question matches.
    fn exact_hits(&self, corpus: &Corpus, normalized_q: &str, limit: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if normalized_q.is_empty() {
            return out;
        }
        if let Some(canon) = self.ids.get(normalized_q) {
            out.push(canon.clone());
        }
        for (key, ids) in self.aliases.iter().chain(self.questions.iter()) {
            if key.is_empty() {
                continue;
            }
            if key == normalized_q || key.contains(normalized_q) || normalized_q.contains(key) {
                out.extend(ids.iter().cloned());
            }
        }
        // A fully-qualified id asked for by its tail (`rolling-update`).
        if out.is_empty() {
            for p in corpus.all() {
                if normalize(p.short()) == normalized_q {
                    out.push(p.id.clone());
                }
            }
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        out.retain(|id| seen.insert(id.clone()));
        out.truncate(limit);
        out
    }

    /// `k` ranked retrievable primitives for a question: exact + lexical legs
    /// fused with RRF.
    pub fn search(&self, corpus: &Corpus, question: &str, k: usize) -> Vec<Hit> {
        let nq = normalize(question);
        if nq.is_empty() {
            return Vec::new();
        }
        let k = k.max(1);
        let exact = self.exact_hits(corpus, &nq, k * 2);
        let lexical = self.lexical(&nq, k * 3);

        let exact_rank: Vec<usize> = exact.iter().filter_map(|id| self.doc_index(id)).collect();
        let lex_rank: Vec<usize> = lexical
            .iter()
            .filter_map(|r| self.doc_index(&r.entity_id))
            .collect();
        let fused = physis_search::fuse_rrf(&[&exact_rank, &lex_rank], RRF_K);

        let mut hits: Vec<Hit> = Vec::new();
        for (doc, score) in fused.into_iter().take(k) {
            let Some(id) = self.primary_ids.get(doc).cloned() else {
                continue;
            };
            let mut why = self.exact_reasons(&id, &nq);
            if lex_rank.contains(&doc) {
                why.push("bm25".to_string());
            }
            if why.is_empty() {
                // It reached the fused list through the exact leg, just not
                // through a named id/alias/question match. Saying so keeps the
                // "every hit states why" contract honest.
                why.push("exact".to_string());
            }
            hits.push(Hit { id, score, why });
        }
        hits
    }

    /// `k` ranked primitives with the semantic leg added when an embedder is
    /// available: exact + lexical + semantic, fused with the same RRF.
    ///
    /// The semantic leg can only *reorder* what the corpus contains; it cannot
    /// introduce an id, because every candidate comes from the corpus itself.
    #[cfg(feature = "llm")]
    pub fn search_with_semantic(
        &self,
        corpus: &Corpus,
        llm: &mut crate::llm::Llm,
        question: &str,
        k: usize,
    ) -> (Vec<Hit>, Option<String>) {
        let k = k.max(1);
        let nq = normalize(question);
        if nq.is_empty() {
            return (Vec::new(), None);
        }
        let exact = self.exact_hits(corpus, &nq, k * 2);
        let lexical = self.lexical(&nq, k * 3);
        let semantic = llm.semantic_rank(corpus, question, k * 3);
        let (semantic_hits, semantic_error) = match semantic {
            Ok(h) => (h, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let exact_rank: Vec<usize> = exact.iter().filter_map(|id| self.doc_index(id)).collect();
        let lex_rank: Vec<usize> = lexical
            .iter()
            .filter_map(|r| self.doc_index(&r.entity_id))
            .collect();
        let sem_rank: Vec<usize> = semantic_hits
            .iter()
            .filter_map(|h| self.doc_index(&h.id))
            .collect();
        let fused = physis_search::fuse_rrf(&[&exact_rank, &lex_rank, &sem_rank], RRF_K);
        let mut hits: Vec<Hit> = Vec::new();
        for (doc, score) in fused.into_iter().take(k) {
            let Some(id) = self.primary_ids.get(doc).cloned() else {
                continue;
            };
            let mut why = self.exact_reasons(&id, &nq);
            if lex_rank.contains(&doc) {
                why.push("bm25".to_string());
            }
            if sem_rank.contains(&doc) {
                why.push("semantic".to_string());
            }
            if why.is_empty() {
                why.push("exact".to_string());
            }
            hits.push(Hit { id, score, why });
        }
        (hits, semantic_error)
    }

    /// `k` ranked recipes for an architecture problem. Recipes rank on their
    /// own text (question/title/properties), never on their composition.
    pub fn search_recipes(&self, problem: &str, k: usize) -> Vec<Hit> {
        let nq = normalize(problem);
        if nq.is_empty() {
            return Vec::new();
        }
        self.lexical_recipes(&nq, k.max(1) * 2)
            .into_iter()
            .enumerate()
            .map(|(rank, r)| Hit {
                id: r.entity_id,
                score: 1.0 / (RRF_K + (rank + 1) as f32),
                why: vec!["recipe".to_string()],
            })
            .take(k.max(1))
            .collect()
    }
}

/// The full retrieval pipeline for one question.
///
/// ```text
/// normalize → exact + lexical legs → RRF → related expansion → recipe expansion
/// ```
/// Returned hits are the union of direct hits and expanded neighbours, sorted
/// by score (id as a deterministic tie-break). Callers pick how many to
/// compose; this function never truncates knowledge silently.
pub fn retrieve(corpus: &Corpus, index: &InterviewIndex, question: &str, k: usize) -> Vec<Hit> {
    let direct = index.search(corpus, question, k);
    let mut hits = direct.clone();
    let mut present: BTreeSet<String> = hits.iter().map(|h| h.id.clone()).collect();

    // 1. related expansion: depth-1 concept neighbours of the strongest hits.
    for h in direct.iter().take(3) {
        let Some(p) = corpus.by_id(&h.id) else {
            continue;
        };
        for (pred, other) in corpus.edges_of(p) {
            if pred == "composes" {
                continue; // recipe→primitive edges are followed in step 2
            }
            if !present.insert(other.clone()) {
                continue;
            }
            hits.push(Hit {
                id: other.clone(),
                score: h.score * RELATED_DECAY,
                why: vec![format!("related-of:{}", h.id)],
            });
        }
    }

    // 2. recipe expansion: a matched recipe contributes what it is built from.
    let nq = normalize(question);
    for r in index.search_recipes(question, 2) {
        let Some(recipe) = corpus.by_id(&r.id) else {
            continue;
        };
        if !recipe_matches(recipe, &nq) {
            continue;
        }
        for c in recipe.compose() {
            let score = r.score * COMPOSE_DECAY;
            if let Some(existing) = hits.iter_mut().find(|h| h.id == c.cmd) {
                existing.why.push(format!("compose-of:{}", recipe.id));
                existing.why.sort();
                existing.why.dedup();
                if existing.score < score {
                    existing.score = score;
                }
                continue;
            }
            present.insert(c.cmd.clone());
            hits.push(Hit {
                id: c.cmd,
                score,
                why: vec![format!("compose-of:{}", recipe.id)],
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    hits
}

/// A recipe expands into its composition only when the question really lands
/// on it: one shared token is noise, two concept tokens or an exact alias hit
/// is a signal.
pub fn recipe_matches(recipe: &Primitive, normalized_q: &str) -> bool {
    let q: BTreeSet<&str> = normalized_q.split_whitespace().collect();
    if q.is_empty() {
        return false;
    }
    let ask = recipe.text("question").unwrap_or("").to_string();
    let text = format!("{} {} {}", recipe.title, ask, recipe.aliases().join(" "));
    let overlap = normalize(&text)
        .split_whitespace()
        .filter(|t| q.contains(t))
        .count();
    overlap >= 2
        || recipe
            .aliases()
            .iter()
            .any(|a| normalize(a) == normalized_q)
}

/// Recipe ranking text: its own question, title, aliases and stated properties
/// — not its composed primitives (those are reached by expansion).
fn recipe_text(p: &Primitive) -> String {
    let mut parts = vec![p.title.clone()];
    if let Some(q) = p.text("question") {
        parts.push(q.to_string());
    }
    parts.extend(p.questions());
    parts.extend(p.aliases());
    parts.extend(p.tags());
    parts.extend(p.properties());
    if !p.invariant().is_empty() {
        parts.push(p.invariant().to_string());
    }
    parts.join("\n")
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::test_support::temp_corpus;

    const RECIPE_ID: &str = "recipe.stateless-http-service";

    const DEPLOY: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
aliases: workload controller
questions:
  - how do Kubernetes rolling updates work?
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the controller own the ReplicaSets.
when_to_use:
  - stateless services
related:
  - k8s.readiness-probe
";
    const READY: &str = "\
id: k8s.readiness-probe
kind: kubernetes
title: Readiness probe
aliases: readiness
invariant: A pod receives Service traffic only while its readiness probe passes.
answer_30s: Gate traffic on a probe that fails when the process cannot serve.
failure_modes:
  - probe passes while the app cannot serve
";
    const BACKPRESSURE: &str = "\
id: design.backpressure
kind: design
title: Backpressure
invariant: When producers outrun consumers, the queue must push back or drop.
answer_30s: Bound the queue and let the producer slow down instead of dying.
";
    const RECIPE: &str = "\
id: recipe.stateless-http-service
kind: recipe
title: Stateless HTTP service
question: how would you design a stateless HTTP service on Kubernetes?
properties:
  - horizontal scaling
  - zero downtime rollout
invariant: Every replica is interchangeable; capacity is the only variable.
compose:
  - k8s.deployment => replicas converge and roll without downtime
  - k8s.readiness-probe => broken pods leave the endpoint list
";

    fn fixture() -> (tempfile::TempDir, Corpus, InterviewIndex) {
        let dir = temp_corpus(&[
            ("k8s/deployment.prim", DEPLOY),
            ("k8s/readiness.prim", READY),
            ("design/backpressure.prim", BACKPRESSURE),
            ("recipes/http.prim", RECIPE),
        ]);
        let corpus = Corpus::load(dir.path()).unwrap();
        let index = InterviewIndex::build(&corpus);
        (dir, corpus, index)
    }

    #[test]
    fn normalize_is_deterministic_and_drops_stopwords() {
        assert_eq!(normalize("How do I design a  queue?"), "design queue");
        assert_eq!(normalize(""), "");
        assert_eq!(normalize("K8s.ROLLING-update"), "k8s.rolling-update");
        assert_eq!(normalize("how do I"), "");
    }

    #[test]
    fn index_covers_primitives_and_recipes_separately() {
        let (_d, corpus, index) = fixture();
        assert_eq!(
            index.indexed_primitive_ids().len(),
            3,
            "recipes are not primitives"
        );
        assert_eq!(
            index.indexed_recipe_ids(),
            [RECIPE_ID.to_string()].as_slice()
        );
        assert_eq!(index.corpus_fp, corpus.fingerprint());
    }

    #[test]
    fn alias_and_question_legs_carry_their_reason() {
        let (_d, corpus, index) = fixture();
        let hits = index.search(&corpus, "readiness", 3);
        assert_eq!(hits[0].id, "k8s.readiness-probe");
        assert!(
            hits[0].why.iter().any(|w| w.starts_with("alias:")),
            "{:?}",
            hits[0].why
        );

        let hits = index.search(&corpus, "how do Kubernetes rolling updates work?", 3);
        assert_eq!(hits[0].id, "k8s.deployment");
        assert!(
            hits[0].why.contains(&"question".to_string()),
            "{:?}",
            hits[0].why
        );
    }

    #[test]
    fn lexical_leg_finds_concept_text() {
        let (_d, corpus, index) = fixture();
        let hits = index.search(&corpus, "producers outrun consumers queue", 3);
        assert_eq!(hits[0].id, "design.backpressure", "{hits:?}");
        assert!(hits[0].why.contains(&"bm25".to_string()));
    }

    #[test]
    fn related_expansion_is_labelled_and_decayed() {
        let (_d, corpus, index) = fixture();
        let hits = retrieve(&corpus, &index, "readiness", 3);
        let direct = hits.iter().find(|h| h.id == "k8s.readiness-probe").unwrap();
        let expanded = hits.iter().find(|h| h.id == "k8s.deployment").unwrap();
        assert_eq!(expanded.why, vec!["related-of:k8s.readiness-probe"]);
        assert!(
            expanded.score < direct.score,
            "expansion must not outrank the direct hit"
        );
    }

    #[test]
    fn recipe_expansion_contributes_its_composition() {
        let (_d, corpus, index) = fixture();
        let hits = retrieve(
            &corpus,
            &index,
            "design a stateless http service zero downtime",
            5,
        );
        let composed = hits.iter().find(|h| h.id == "k8s.deployment").unwrap();
        assert!(
            composed
                .why
                .iter()
                .any(|w| w == &format!("compose-of:{RECIPE_ID}")),
            "{:?}",
            composed.why
        );
    }

    #[test]
    fn unrelated_question_returns_nothing_instead_of_guessing() {
        let (_d, corpus, index) = fixture();
        let hits = index.search(&corpus, "zzzz qqqq", 5);
        assert!(hits.is_empty(), "{hits:?}");
    }
}
