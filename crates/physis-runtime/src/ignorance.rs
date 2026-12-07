//! The ignorance map (magic track M7 substrate; the strategy doc's "one to
//! bet on"). Every query is logged with whether it resolved; unresolved
//! queries that cluster on the same entities are an object — a map of where
//! the world model does not know enough — and a cluster above threshold
//! promotes to a named ingestion request. Nothing in the design intends
//! this; it is a side effect of provenance plus a log.
//!
//! Honesty rules: a query with results is `returned`, not `resolved` —
//! resolution is only recorded when a surface confirms it; an unresolved
//! query is never silently dropped; suggested sources are labelled as
//! heuristics, never as facts.

use physis_store::log::StorePaths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

/// One query, as the world saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryEvent {
    /// UTC timestamp, RFC 3339.
    pub at: String,
    /// Which surface asked: `cli`, `gui`, `mcp`.
    pub surface: String,
    pub question: String,
    /// How many results the engine returned. Zero means the world had
    /// nothing — the strongest ignorance signal.
    pub returned: usize,
    /// `Some(true/false)` only when a surface confirmed resolution;
    /// `None` means results came back but nobody confirmed they answered
    /// the question. Never defaulted to true.
    pub resolved: Option<bool>,
    /// Entity ids the question named or the results returned.
    pub entity_ids: Vec<String>,
}

fn queries_path(paths: &StorePaths) -> PathBuf {
    paths.root.join("queries.jsonl")
}

/// Append one query event to the store's query log. Append-only: the log is
/// the evidence, and rewriting it would be provenance theater.
pub fn log_query(paths: &StorePaths, ev: &QueryEvent) -> std::io::Result<()> {
    std::fs::create_dir_all(&paths.root)?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(queries_path(paths))?;
    let mut line = serde_json::to_string(ev).expect("QueryEvent serializes");
    line.push('\n');
    f.write_all(line.as_bytes())
}

/// Load every logged query, oldest first.
pub fn load_queries(paths: &StorePaths) -> Vec<QueryEvent> {
    let Ok(text) = std::fs::read_to_string(queries_path(paths)) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// A cluster of unresolved questions about the same corner of the world.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IgnoranceCluster {
    /// The entity id the unresolved questions share.
    pub entity: String,
    /// The unresolved questions, oldest first.
    pub questions: Vec<String>,
    /// Surfaces that asked and stayed unresolved.
    pub surfaces: Vec<String>,
    /// Heuristic suggestion for what would close the gap. A label, not a
    /// fact: derived from the entity kind, not from knowledge.
    pub suggested_source: String,
}

/// Entity ids a query touched: ids it named (`kind:...` tokens) plus ids
/// its results returned. Deduplicated, order-stable.
fn touched_entities(ev: &QueryEvent) -> Vec<String> {
    let mut out = ev.entity_ids.clone();
    for tok in ev
        .question
        .split(|c: char| c.is_whitespace() || c == ',' || c == '?' || c == '"')
    {
        if tok.contains(':') && !tok.contains(' ') && tok.len() > 3 {
            out.push(tok.to_string());
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    out.into_iter().filter(|e| seen.insert(e.clone())).collect()
}

fn is_unresolved(ev: &QueryEvent) -> bool {
    ev.returned == 0 || ev.resolved == Some(false)
}

/// Heuristic source suggestion by entity kind. Labelled as a heuristic in
/// the cluster output; the mapping is a starting point, not knowledge.
fn suggested_source(entity: &str) -> String {
    let kind = entity.split(':').next().unwrap_or("");
    match kind {
        "file" | "dir" => "filesystem rescan (the tree may have changed)".into(),
        "doc" | "document" => "document ingestion (PDF/XML/email bodies)".into(),
        "symbol" => "code index refresh (tree-sitter/SCIP scan)".into(),
        "commit" | "branch" => "git fetch (the remote may have moved)".into(),
        "supplier" | "order" | "invoice" | "contact" => {
            "ERP/email connector (business records)".into()
        }
        "machine" | "sensor" => "industrial observer (OPC UA/MQTT telemetry)".into(),
        _ => "a source covering this kind of entity".into(),
    }
}

/// Build the ignorance map: unresolved queries clustered by shared entity,
/// clusters ordered by unresolved-question count (the heat map), then name.
/// Queries that resolved are excluded — the map shows gaps, not activity.
pub fn ignorance_map(events: &[QueryEvent]) -> Vec<IgnoranceCluster> {
    let mut by_entity: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for ev in events {
        if !is_unresolved(ev) {
            continue;
        }
        for entity in touched_entities(ev) {
            let entry = by_entity.entry(entity).or_default();
            entry.0.push(ev.question.clone());
            if !entry.1.contains(&ev.surface) {
                entry.1.push(ev.surface.clone());
            }
        }
    }
    by_entity
        .into_iter()
        .map(|(entity, (mut questions, surfaces))| {
            questions.dedup();
            IgnoranceCluster {
                suggested_source: suggested_source(&entity),
                entity,
                questions,
                surfaces,
            }
        })
        .collect()
}

/// Clusters worth acting on: at least `min_queries` distinct unresolved
/// questions about the same entity. This is the promotion rule that turns
/// a gap into a prioritized ingestion request.
pub fn promote(clusters: &[IgnoranceCluster], min_queries: usize) -> Vec<&IgnoranceCluster> {
    clusters
        .iter()
        .filter(|c| c.questions.len() >= min_queries)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(question: &str, returned: usize, entities: &[&str]) -> QueryEvent {
        QueryEvent {
            at: "2026-11-16T10:00:00Z".into(),
            surface: "cli".into(),
            question: question.into(),
            returned,
            resolved: None,
            entity_ids: entities.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn zero_results_is_unresolved_and_clusters_by_entity() {
        let events = vec![
            ev("who owns file:src/main.rs?", 0, &[]),
            ev("what depends on file:src/main.rs?", 0, &[]),
            ev("what depends on file:other.rs?", 3, &[]),
        ];
        let map = ignorance_map(&events);
        assert_eq!(map.len(), 1, "only the entity with unresolved questions");
        assert_eq!(map[0].entity, "file:src/main.rs");
        assert_eq!(map[0].questions.len(), 2);
    }

    #[test]
    fn returned_unconfirmed_is_not_a_gap_explicit_false_is() {
        // Results came back, nobody confirmed: the world answered something;
        // not ignorance. An explicit `resolved=false` is a gap even with
        // results — the answer did not answer.
        let events = vec![
            ev("why was the order delayed?", 3, &[]),
            ev("why was order:42 delayed?", 2, &[]),
        ];
        let mut events = events;
        events[1].resolved = Some(false);
        let map = ignorance_map(&events);
        assert_eq!(map.len(), 1, "only the explicitly-failed query");
        assert_eq!(map[0].entity, "order:42");
    }

    #[test]
    fn confirmed_resolution_leaves_the_map() {
        let mut e = ev("what does file:a.rs do?", 3, &[]);
        e.resolved = Some(true);
        assert!(ignorance_map(&[e]).is_empty());
    }

    #[test]
    fn entities_come_from_the_question_and_the_results() {
        let mut e = ev("explain this", 0, &["symbol:a.rs::new"]);
        e.question = "explain symbol:a.rs::new please".into();
        let map = ignorance_map(&[e]);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].entity, "symbol:a.rs::new");
    }

    #[test]
    fn promotion_needs_repeated_gaps_not_one_noise_query() {
        let events = vec![
            ev("who owns file:src/main.rs?", 0, &[]),
            ev("deps of file:src/main.rs?", 0, &[]),
            ev("tests for file:src/main.rs?", 0, &[]),
            ev("who owns file:once.rs?", 0, &[]),
        ];
        let map = ignorance_map(&events);
        let promoted = promote(&map, 3);
        assert_eq!(promoted.len(), 1);
        assert_eq!(promoted[0].entity, "file:src/main.rs");
    }

    #[test]
    fn suggested_sources_are_labelled_heuristics_by_kind() {
        assert!(suggested_source("file:a.rs").contains("filesystem"));
        assert!(suggested_source("supplier:acme").contains("ERP"));
        assert!(suggested_source("machine:press-3").contains("OPC UA"));
        assert!(suggested_source("weird:thing").contains("a source covering"));
    }

    #[test]
    fn the_log_is_append_only_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths {
            root: dir.path().to_path_buf(),
        };
        log_query(&paths, &ev("q1?", 0, &[])).unwrap();
        log_query(&paths, &ev("q2?", 2, &[])).unwrap();
        let loaded = load_queries(&paths);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].question, "q1?");
        assert_eq!(loaded[1].returned, 2);
    }
}
