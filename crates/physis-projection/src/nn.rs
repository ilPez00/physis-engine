//! Exact nearest-neighbour search over embedded world text.
//!
//! Deliberately brute-force: every candidate text (file, symbol, document —
//! the same candidate set the BM25 projection indexes) is embedded through
//! the resolved embedder and cosine-ranked against the query vector. No ANN
//! index, no approximation: the label says "exact", and the cost is honest —
//! the first run embeds every candidate (slow with a model backend), after
//! which the caller's disk-memoized embedder makes it cache-speed.
//!
//! Embeddings are NOT canonical identity (see lib.rs): they are a projection,
//! regenerated here on demand, never stored in the world.

use physis_query::Snapshot;
use serde::Serialize;

use crate::embed::{cosine, Embed};

/// One nearest-neighbour hit.
#[derive(Debug, Clone, Serialize)]
pub struct NnHit {
    pub entity_id: String,
    pub kind: String,
    pub score: f32,
    pub snippet: String,
}

/// Knobs for one nn-search run.
#[derive(Debug, Clone)]
pub struct NnConfig {
    /// Keep the top k hits.
    pub k: usize,
    /// Embed at most this many chars of any body (char-boundary safe). A long
    /// document is represented by its prefix; that is a stated limitation,
    /// not a silent one.
    pub max_body_chars: usize,
    /// Hits below this cosine are dropped. 0.0 keeps everything (random
    /// projections produce small non-zero scores for unrelated text).
    pub min_score: f32,
}

impl Default for NnConfig {
    fn default() -> Self {
        Self {
            k: 10,
            max_body_chars: 4000,
            min_score: 0.0,
        }
    }
}

fn snippet(body: &str) -> String {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = flat.chars().take(160).collect();
    if flat.chars().count() > 160 {
        s.push('…');
    }
    s
}

fn prefix_chars(body: &str, max: usize) -> &str {
    if body.len() <= max {
        return body;
    }
    let mut end = max;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    &body[..end]
}

/// Exact brute-force NN search over the snapshot's file/symbol/document text.
///
/// Dimension mismatches (an embedder changed under a warm cache) skip the
/// candidate rather than panic or mis-score: a stale vector must not masquerade
/// as a neighbour.
pub fn nn_search(snap: &Snapshot, embedder: &dyn Embed, query: &str, cfg: &NnConfig) -> Vec<NnHit> {
    let q = embedder.embed(query);
    let mut hits: Vec<NnHit> = Vec::new();
    for (id, ent) in &snap.entities {
        if ent.kind != "file" && ent.kind != "symbol" && ent.kind != "document" {
            continue;
        }
        let body = crate::file_body(snap, ent);
        if body.trim().is_empty() {
            continue;
        }
        let v = embedder.embed(prefix_chars(&body, cfg.max_body_chars));
        if v.len() != q.len() {
            continue;
        }
        let score = cosine(&q, &v);
        if score < cfg.min_score {
            continue;
        }
        hits.push(NnHit {
            entity_id: id.clone(),
            kind: ent.kind.clone(),
            score,
            snippet: String::new(),
        });
    }
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits.truncate(cfg.k);
    // Snippets only for the returned hits: building one per candidate allocated
    // 25k strings per scan on the NAS world for 10 shown rows.
    for h in &mut hits {
        if let Some(ent) = snap.entities.get(&h.entity_id) {
            h.snippet = snippet(&crate::file_body(snap, ent));
        }
    }
    hits
}

/// Number of candidates nn_search would consider right now (for honest
/// "scanned N texts" reporting without running the embeddings twice).
pub fn nn_candidate_count(snap: &Snapshot) -> usize {
    snap.entities
        .values()
        .filter(|e| e.kind == "file" || e.kind == "symbol" || e.kind == "document")
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::RandomProjectionEmbedder;

    fn ent(id: &str, kind: &str, label: &str) -> physis_query::Entity {
        physis_query::Entity {
            id: physis_kernel::EntityId(id.to_string()),
            kind: kind.to_string(),
            label: label.to_string(),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn ranks_the_exact_topic_first_and_skips_empty() {
        let mut snap = Snapshot::default();
        snap.entities.insert(
            "document:a::1".to_string(),
            ent(
                "document:a::1",
                "document",
                "plumbing invoice for the bathroom repair",
            ),
        );
        snap.entities.insert(
            "document:b::1".to_string(),
            ent(
                "document:b::1",
                "document",
                "tomato seedlings need watering every evening",
            ),
        );
        snap.entities.insert(
            "document:empty::1".to_string(),
            ent("document:empty::1", "document", "   "),
        );
        let e = RandomProjectionEmbedder::new(256);
        let hits = nn_search(&snap, &e, "plumbing invoice repair", &NnConfig::default());
        assert!(!hits.is_empty());
        assert_eq!(hits[0].entity_id, "document:a::1");
        assert!(hits.iter().all(|h| h.entity_id != "document:empty::1"));
    }

    #[test]
    fn respects_k_and_reports_candidate_count() {
        let mut snap = Snapshot::default();
        for i in 0..7 {
            snap.entities.insert(
                format!("document:d{i}::1"),
                ent(
                    &format!("document:d{i}::1"),
                    "document",
                    &format!("note number {i} about plumbing"),
                ),
            );
        }
        assert_eq!(nn_candidate_count(&snap), 7);
        let e = RandomProjectionEmbedder::new(128);
        let hits = nn_search(
            &snap,
            &e,
            "plumbing",
            &NnConfig {
                k: 3,
                ..Default::default()
            },
        );
        assert_eq!(hits.len(), 3);
    }

    #[test]
    fn prefix_respects_char_boundaries() {
        let s = "héllo wörld émore";
        let p = prefix_chars(s, 6);
        assert!(s.is_char_boundary(p.len()));
    }
}
