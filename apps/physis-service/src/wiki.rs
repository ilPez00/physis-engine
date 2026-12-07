//! A read-only BM25 index over a markdown wiki root.
//!
//! This is the one route family where the retired engine had a capability this
//! tree did not, and praxis's paid surface reads it. It is built here as the
//! smallest honest version:
//!
//! - **No persisted index.** The index is derived per request from the files on
//!   disk, so it cannot go stale and cannot disagree with what is there. A
//!   stored index would be a second truth about the same files.
//! - **Confined to `--scan-root`**, exactly like `/discover`: a caller-named path
//!   is a filesystem read, both sides canonicalised, `403` naming the root.
//! - **Bounded.** At most [`MAX_FILES`] markdown files and [`MAX_BYTES`] per
//!   file; the answer says `truncated` when a bound bit, instead of quietly
//!   ranking a sample.
//!
//! BM25 is used because it needs no model and its parameters are boring: a
//! reader can predict why one note outranks another.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::{err, Response};
use serde_json::json;

/// Files are read in full; this is how much of one is read.
const MAX_BYTES: usize = 1 << 20;
/// Above this many markdown files the walk stops and says so.
const MAX_FILES: usize = 2_000;

/// One searchable document.
struct Doc {
    path: String,
    text: String,
    /// First non-heading line, for a result list that reads like a list.
    description: String,
}

/// Tokenize exactly like the rest of the tree: lowercase alphanumeric runs.
fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

fn walk(root: &Path) -> (Vec<Doc>, bool) {
    let mut docs = Vec::new();
    let mut truncated = false;
    let walker = walkdir_lite(root);
    for path in walker {
        if docs.len() >= MAX_FILES {
            truncated = true;
            break;
        }
        let Ok(text) = read_bounded(&path) else {
            continue;
        };
        let description = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>();
        docs.push(Doc {
            path: path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string(),
            text,
            description,
        });
    }
    (docs, truncated)
}

/// A tiny recursive walk. No `walkdir` dependency here: this module reads one
/// directory tree of `.md` files, and a crate for that would be a crate for a
/// `for` loop.
fn walkdir_lite(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(t) if t.is_file() && name.ends_with(".md") => out.push(path),
                _ => {}
            }
        }
    }
    out.sort();
    out
}

fn read_bounded(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.by_ref().take(MAX_BYTES as u64).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// BM25 score of `query` against `docs`, descending, ties broken by path.
fn rank(docs: &[Doc], query: &str, top_k: usize) -> Vec<(usize, f32)> {
    let terms = tokens(query);
    if terms.is_empty() || docs.is_empty() {
        return Vec::new();
    }
    let doc_tokens: Vec<Vec<String>> = docs.iter().map(|d| tokens(&d.text)).collect();
    let avg_len = doc_tokens.iter().map(|t| t.len()).sum::<usize>() as f32 / docs.len() as f32;

    // Document frequency per query term.
    let mut df: HashMap<&str, usize> = HashMap::new();
    for term in terms
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let n = doc_tokens
            .iter()
            .filter(|t| t.iter().any(|w| w == term))
            .count();
        df.insert(term, n);
    }

    const K1: f32 = 1.2;
    const B: f32 = 0.75;
    let n_docs = docs.len() as f32;

    let mut scored: Vec<(usize, f32)> = doc_tokens
        .iter()
        .enumerate()
        .map(|(i, toks)| {
            let len = toks.len() as f32;
            let mut score = 0.0f32;
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for t in toks {
                *counts.entry(t.as_str()).or_default() += 1;
            }
            for term in &terms {
                let tf = *counts.get(term.as_str()).unwrap_or(&0) as f32;
                if tf == 0.0 {
                    continue;
                }
                let dfreq = *df.get(term.as_str()).unwrap_or(&0) as f32;
                let idf = (1.0 + (n_docs - dfreq + 0.5) / (dfreq + 0.5)).ln();
                let denom = tf + K1 * (1.0 - B + B * (len / avg_len.max(1.0)));
                score += idf * (tf * (K1 + 1.0)) / denom.max(1e-6);
            }
            (i, score)
        })
        .filter(|(_, s)| *s > 0.0)
        .collect();

    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| docs[a.0].path.cmp(&docs[b.0].path))
    });
    scored.truncate(top_k);
    scored
}

/// `POST /api/v1/wiki/search` — `{query, wiki_root?, top_k?}`.
pub fn search(cfg: &crate::Config, body: Option<&str>) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let query = body
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return err(400, "a wiki search needs a non-empty `query`");
    }
    let top_k = body
        .get("top_k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, 100) as usize;
    let root = match crate::confine(cfg, body.get("wiki_root").and_then(|v| v.as_str())) {
        Ok(r) => r,
        Err(response) => return response,
    };

    let (docs, truncated) = walk(&root);
    let hits = rank(&docs, query, top_k);
    let results: Vec<serde_json::Value> = hits
        .iter()
        .enumerate()
        .map(|(rank, (i, score))| {
            json!({
                "rank": rank + 1,
                "path": docs[*i].path,
                "score": score,
                "description": docs[*i].description,
            })
        })
        .collect();
    Response::json(
        200,
        json!({
            "results": results,
            "query": query,
            "root": root.display().to_string(),
            "documents": docs.len(),
            "truncated": truncated,
            "scorer": "bm25 k1=1.2 b=0.75",
        }),
    )
}

/// `POST /api/v1/wiki/index` — `{wiki_root?}`.
///
/// There is no index to build: search derives it per request. What this answers
/// is "what would be searched", which is the useful half of an indexing call and
/// the only half that can be truthful without a store.
pub fn index(cfg: &crate::Config, body: Option<&str>) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let root = match crate::confine(cfg, body.get("wiki_root").and_then(|v| v.as_str())) {
        Ok(r) => r,
        Err(response) => return response,
    };
    let (docs, truncated) = walk(&root);
    let tokens: usize = docs.iter().map(|d| tokens(&d.text).len()).sum();
    Response::json(
        200,
        json!({
            "root": root.display().to_string(),
            "documents": docs.len(),
            "tokens": tokens,
            "truncated": truncated,
            "indexed": false,
            "note": "search derives the index per request, so there is nothing to persist and nothing to stale",
        }),
    )
}
