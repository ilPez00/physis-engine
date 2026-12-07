//! physis-projection: derived state behind an interface.
//!
//! A projection is regenerable from canonical observations. BM25 is the
//! first implementation (salvaged from llmwiki inverted.rs). Embeddings are
//! NOT canonical entity identity — they live in their own projection.
//!
//! P13: Transplant BM25/RRF retrieval behind Projection trait.

use std::collections::{BTreeMap, HashMap};

use physis_query::Snapshot;
use serde::{Deserialize, Serialize};

/// A projection: derived, regenerable state over a snapshot.
pub mod embed;
pub mod lens;
pub mod nn;
pub mod scale;
pub mod verify;
pub mod viewspec;
pub use embed::{
    cosine, select, select_with_cache, semantic_self_test, DiskMemoEmbedder, MemoEmbedder,
    RandomProjectionEmbedder, Selected,
};
pub use lens::{ConceptLens, Direction, ExcludeReason, Exclusion, LensCounts, LensRow, UseRole};
pub use scale::{
    control_flipped_direction, control_shuffled_containment, crate_of, lift, lift_depends_on,
    observed_crate_deps, observed_crate_deps_scoped, owner_crate, signature, signature_for,
    workspace_packages, Edge, ObservedDeps, Origin, ScaleSignature,
};
pub use verify::{
    overall as overall_proof_status, status_word, verify_symbol, Leg, SubmittedLean,
    SymbolVerification,
};
pub use viewspec::{
    binding_is_known, compile_named, compile_named_with_layout, is_native_gui_view, Action,
    ClaimRow, ComponentKind, ComponentRegistry, InteractionContext, NavigationDimension,
    PaneBehaviour, PaneBinding, PaneDirection, PaneNode, Refusal, RendererLevel, ViewSpec,
    WorkspaceInstance, WorkspaceRefusal, WorkspaceSpec, BINDING_VOCABULARY, NATIVE_GUI_VIEWS,
};

pub trait Projection {
    type Index;
    fn build(snap: &Snapshot) -> Self::Index;
    fn search(index: &Self::Index, query: &str, limit: usize) -> Vec<SearchResult>;
}

/// One ranked search result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub entity_id: String,
    pub score: f64,
    pub snippet: String,
    /// The strongest RAW lane score behind this row when it went through
    /// fusion. Fusion ranks by Reciprocal Rank Fusion, whose scores
    /// (1/(60+rank), max 1/61) live on a different scale than the lanes'
    /// raw scores (cosine 0..1, exact 1.0) — a confidence floor calibrated
    /// on raw scores must judge this field, never the fused rank points.
    /// `None` = the row was not fused (its `score` is already raw).
    #[serde(default)]
    pub lane_score: Option<f64>,
}

/// BM25 projection (salvaged from llmwiki src/inverted.rs).
pub struct Bm25Projection;

/// BM25 index over file, symbol and document content.
///
/// Document ids are interned to `u32`. The inner posting map is written once
/// per **token occurrence** — 44.3M times on this checkout — and a `String` key
/// there cost an allocation and a string comparison on every one of them. A
/// `u32` costs neither, and the reverse direction is a `Vec` lookup.
///
/// `doc_freq` is deliberately absent: it was a separate map whose value is
/// always `tokens[term].len()`. Materialising it cloned 1.8M term strings to
/// store a length.
#[derive(Debug, Clone, Default)]
pub struct Bm25Index {
    pub docs: BTreeMap<String, String>, // doc_id -> body (only for snippets)
    pub doc_ids: Vec<String>,           // interned index -> doc_id
    pub doc_len: Vec<usize>,            // interned index -> token count
    pub tokens: HashMap<String, HashMap<u32, usize>>, // term -> (doc idx -> tf)
    pub n_docs: usize,
    pub avgdl: f64,
}

impl Projection for Bm25Projection {
    type Index = Bm25Index;

    /// Index every `file`, `symbol` and `document` entity in `snap`, and
    /// nothing else.
    ///
    /// There is no junk filter here, by design. The input is whatever
    /// `build_snapshot` considers live, so junk in the world becomes junk in
    /// the index: an un-tombstoned chat-export directory will be indexed and
    /// can outrank real source. Which paths may enter the world at all is
    /// owned in exactly one place — the `skip_dir` name denylist in
    /// `physis-discover`'s `scan.rs`, plus the dead-path tombstone pass in
    /// `physis-query` — so this projection does not carry a second copy of
    /// that policy that could drift from it. The invariant is asserted in
    /// `tests/invariants/bm25_junk.rs`.
    ///
    /// `document` entities are the ingested lower grade (doc comments and
    /// natural-language paragraphs). Their label is the prose itself, set by
    /// the engine's `doc` projection, so `file_body`'s label fallback
    /// indexes the prose and the fact is retrievable by its own words.
    fn build(snap: &Snapshot) -> Self::Index {
        let mut idx = Bm25Index::default();
        for (id, ent) in &snap.entities {
            if ent.kind == "file" || ent.kind == "symbol" || ent.kind == "document" {
                let body = file_body(snap, ent);
                let di = idx.doc_ids.len() as u32;
                idx.doc_ids.push(id.clone());
                // Tokens are streamed straight into the posting map rather than
                // collected first: materialising them allocated every token
                // twice, once for the `Vec` and once for the map key.
                let mut len = 0usize;
                let lower = body.to_ascii_lowercase();
                for t in tokenize_each(&lower) {
                    len += 1;
                    *idx.tokens.entry(t).or_default().entry(di).or_insert(0) += 1;
                }
                idx.doc_len.push(len);
                idx.docs.insert(id.clone(), body);
            }
        }
        idx.n_docs = idx.docs.len();
        idx.avgdl = if idx.n_docs > 0 {
            idx.doc_len.iter().sum::<usize>() as f64 / idx.n_docs as f64
        } else {
            0.0
        };
        idx
    }

    fn search(index: &Self::Index, query: &str, limit: usize) -> Vec<SearchResult> {
        search_bm25(index, query, limit)
    }
}

/// File body resolved against the snapshot's explicit root context.
/// Relative entity paths join onto `snap.root`; with no root set no disk
/// read happens (label fallback) so results never depend on process CWD.
fn file_body(snap: &Snapshot, ent: &physis_query::Entity) -> String {
    if ent.kind == "file" {
        if let Some(rel) = ent.id.0.strip_prefix("file:") {
            if let Some(root) = &snap.root {
                if let Ok(body) = std::fs::read_to_string(root.join(rel)) {
                    return body;
                }
            }
        }
    }
    ent.label.clone()
}

/// Tokenize an ALREADY-lowercased string: split on whitespace and punctuation.
///
/// Yields lazily so the caller can insert each token as it arrives. Collecting
/// into a `Vec<String>` first allocated every token twice — once for the vector,
/// once for the map key it becomes — and there are tens of millions of them.
///
/// Takes the lowercased text rather than lowering here, because a returned
/// iterator cannot borrow the temporary that `to_ascii_lowercase` produces.
fn tokenize_each(lower: &str) -> impl Iterator<Item = String> + '_ {
    lower
        .split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// BM25 parameters. Field names follow the literature (`k1` term-frequency
/// saturation, `b` length normalisation) so a measurement can be read against
/// any reference. `Default` is standard Okapi, and every production call path
/// uses it — `search_bm25_with` exists so a relevance harness can measure a
/// candidate without a second copy of the scorer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bm25Params {
    pub k1: f64,
    pub b: f64,
}

impl Default for Bm25Params {
    fn default() -> Self {
        Self { k1: 1.2, b: 0.75 }
    }
}

/// BM25 search over a built index with the standard parameters.
fn search_bm25(index: &Bm25Index, query: &str, limit: usize) -> Vec<SearchResult> {
    search_bm25_with(index, query, limit, Bm25Params::default())
}

/// BM25 search over a built index. k1=1.2, b=0.75 by default.
pub fn search_bm25_with(
    index: &Bm25Index,
    query: &str,
    limit: usize,
    params: Bm25Params,
) -> Vec<SearchResult> {
    let mut scores: BTreeMap<u32, f64> = BTreeMap::new();
    let Bm25Params { k1, b } = params;
    let lower_query = query.to_ascii_lowercase();
    for term in tokenize_each(&lower_query) {
        let Some(docs) = index.tokens.get(&term) else {
            continue;
        };
        // Document frequency is the size of the posting list; it was a separate
        // map cloned from every term purely to store this length.
        let df = docs.len() as f64;
        if df == 0.0 {
            continue;
        }
        // Standard BM25 IDF is ln(1 + (N - df + 0.5)/(df + 0.5)). The `+1`
        // is load-bearing: without it any term present in most of a small
        // corpus gets ln(ratio < 1), clamps to 0, and two documents with
        // different relevance tie at 0.0.
        let idf = (1.0 + (index.n_docs as f64 - df + 0.5) / (df + 0.5)).ln();
        for (di, count) in docs {
            let dl = index.doc_len.get(*di as usize).copied().unwrap_or(1) as f64;
            let tf = *count as f64;
            let denom = 1.0 - b + b * dl / index.avgdl;
            let score = idf * (tf * (k1 + 1.0)) / (tf + k1 * denom);
            *scores.entry(*di).or_insert(0.0) += score;
        }
    }
    if index.n_docs == 0 {
        return vec![];
    }
    let mut ranked: Vec<(u32, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let results: Vec<SearchResult> = ranked
        .into_iter()
        .take(limit)
        .filter_map(|(di, score)| {
            let doc_id = index.doc_ids.get(di as usize)?.clone();
            let body = index.docs.get(&doc_id).cloned().unwrap_or_default();
            let snippet = body.chars().take(120).collect();
            Some(SearchResult {
                entity_id: doc_id,
                score,
                snippet,
                lane_score: None,
            })
        })
        .collect();
    results
}

/// Embedding projection: text → fixed-dimension vector, regenerable from a
/// model. NOT canonical entity identity (see crate docs); the semantic leg of
/// a hybrid scorer. The quarry's `src/embed/mod.rs` `VectorEmbed` trait,
/// trimmed to one `embed` + `dimension` and a batch default — backends (onnx,
/// http, hash) are feature-gated adapters, never kernel.
pub trait Embed {
    /// Embed one text into a fixed-dimension vector.
    fn embed(&self, text: &str) -> Vec<f32>;
    /// Vector dimension.
    fn dimension(&self) -> usize;
    /// Batch default: serial, reuse `embed`. Backends override when bulk helps.
    fn embed_batch(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        texts.iter().map(|t| self.embed(t)).collect()
    }
}

/// Lexical-only embedder (feature-hashing style), the honest offline default.
/// Non-zero vectors over any text, so the semantic leg never silently fails.
#[derive(Default)]
pub struct HashEmbed {
    pub dim: usize,
}

impl Embed for HashEmbed {
    fn embed(&self, text: &str) -> Vec<f32> {
        let d = self.dim.max(1);
        let mut v = vec![0.0f32; d];
        let mut h: u64 = 0xcbf29f484222325;
        for b in text.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
            v[(h % d as u64) as usize] += 1.0;
        }
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in &mut v {
                *x /= norm;
            }
        }
        v
    }
    fn dimension(&self) -> usize {
        self.dim.max(1)
    }
}

/// Semantic self-test probe triples (quarry `src/embed/mod.rs`): a real
/// embedder must score `related` pairs distinctly above `unrelated`. Used by
/// any cascade that selects an embedder to gate candidates — a model that
/// loads yet emits noise (fp16-as-f32, truncated dims) cannot clear this.
pub const SEMANTIC_PROBES: [(&str, &str, &str); 3] = [
    ("car", "automobile", "banana"),
    ("dog", "puppy", "spreadsheet"),
    (
        "spindle motor overheated and tripped",
        "thermal fault shut down the drive",
        "invoice payment terms net thirty days",
    ),
];

/// Required margin between the related-pair cosine and the distractor cosine.
pub const SEMANTIC_PROBE_MARGIN: f32 = 0.05;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bm25_scores_rare_terms_and_never_zeroes_a_matching_document() {
        // Standard IDF is ln(1 + (N - df + 0.5)/(df + 0.5)). Without the +1,
        // any term present in most of a small corpus gets ln(<1) and is
        // clamped to zero: on a two-file fixture *every* score became 0.0, so
        // lexical ranking and `--rank-top1` were fed a flat tie.
        let mut index = Bm25Index::default();
        for (id, body) in [
            ("file:target", "needle resolver ranker needle needle"),
            ("file:other", "needle calendar formatting"),
        ] {
            let di = index.doc_ids.len() as u32;
            index.doc_ids.push(id.to_string());
            let mut len = 0;
            for t in tokenize_each(body) {
                len += 1;
                *index.tokens.entry(t).or_default().entry(di).or_insert(0) += 1;
            }
            index.doc_len.push(len);
            index.docs.insert(id.to_string(), body.to_string());
        }
        index.n_docs = 2;
        index.avgdl = index.doc_len.iter().sum::<usize>() as f64 / 2.0;
        let hits = search_bm25(&index, "needle resolver ranker", 10);
        assert_eq!(
            hits.len(),
            2,
            "a matching document must never score out of the result"
        );
        assert_eq!(hits[0].entity_id, "file:target");
        assert!(
            hits[0].score > 0.0,
            "a matching term must carry positive weight"
        );
        assert!(
            hits[0].score > hits[1].score,
            "rare query terms must outrank a single common one: {hits:?}"
        );
    }

    #[test]
    fn hash_embed_is_unit_length_and_stable_dim() {
        let e = HashEmbed { dim: 768 };
        let v = e.embed("hello world");
        assert_eq!(v.len(), 768);
        let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-4, "not unit length: {n}");
    }

    #[test]
    fn hash_embed_batch_matches_serial() {
        let e = HashEmbed { dim: 128 };
        let texts = ["alpha", "beta", "gamma"];
        let serial = vec![e.embed("alpha"), e.embed("beta"), e.embed("gamma")];
        assert_eq!(e.embed_batch(&texts), serial);
    }

    #[test]
    fn hash_embed_distinguishes_texts() {
        let e = HashEmbed { dim: 64 };
        let a = e.embed("the quick brown fox");
        let b = e.embed("invoice payment terms net thirty days");
        assert_ne!(a, b, "distinct texts must hash apart");
    }
}
