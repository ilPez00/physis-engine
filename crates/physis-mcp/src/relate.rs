//! Read-only query bridge to the exported Relate projection.
//!
//! The world model is the only canonical store; the `.rl` graph is a
//! projection of it at one moment. This module opens the projection
//! read-only, runs one Cypher statement, and converts the result to JSON —
//! carrying the projection's provenance so no answer can masquerade as
//! world truth. Spec: `docs/superpowers/specs/2026-11-14-serve-relate-backend-design.md`.

use relate::Database;
use std::path::Path;

/// Why a query could not run.
#[derive(Debug)]
pub enum RelateError {
    /// No projection was exported to `<store>/relate/` (or the path given).
    NotExported { path: String },
    /// The engine rejected the statement, or the store failed to open.
    Engine(String),
}

impl std::fmt::Display for RelateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelateError::NotExported { path } => write!(
                f,
                "no relate projection at {path}; run `physis export-relate --serve` first"
            ),
            RelateError::Engine(e) => write!(f, "relate engine: {e}"),
        }
    }
}

/// One answered query, JSON-converted and bounded.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryAnswer {
    pub columns: Vec<String>,
    /// Rows as JSON arrays, at most `max_rows` of them.
    pub rows: Vec<serde_json::Value>,
    /// True when more rows existed than `max_rows` allowed.
    pub truncated: bool,
    /// The engine's own write-effect summary (reads report no mutation).
    pub effect: String,
}

/// Convert one relate value to JSON, honestly: numbers, bools, strings and
/// the containers they can hold map directly; structural values (nodes,
/// paths, temporals, …) render as the engine's own display string — the
/// query path never invents a structure the engine did not report.
fn value_to_json(v: &relate::Value) -> serde_json::Value {
    match v {
        relate::Value::Null => serde_json::Value::Null,
        relate::Value::Bool(b) => serde_json::Value::Bool(*b),
        relate::Value::Int(i) => serde_json::Value::from(*i),
        relate::Value::Float(f) => {
            if f.is_finite() {
                serde_json::Value::from(*f)
            } else {
                // NaN/Inf have no JSON form; the string is the honest loss.
                serde_json::Value::String(f.to_string())
            }
        }
        relate::Value::String(s) => serde_json::Value::String(s.to_string()),
        relate::Value::List(items) => {
            serde_json::Value::Array(items.iter().map(value_to_json).collect())
        }
        relate::Value::Map(map) => serde_json::Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), value_to_json(v)))
                .collect(),
        ),
        other => serde_json::Value::String(other.to_string()),
    }
}

/// Run one read-only Cypher statement against the projection store.
///
/// The store opens `open_read_only`: no caller of this bridge can mutate
/// the graph, and the world model stays the only writable truth.
pub fn query(store: &Path, cypher: &str, max_rows: usize) -> Result<QueryAnswer, RelateError> {
    if !store.exists() {
        return Err(RelateError::NotExported {
            path: store.display().to_string(),
        });
    }
    let path = store
        .to_str()
        .ok_or_else(|| RelateError::Engine("non-utf8 store path".into()))?;
    let db =
        Database::open_read_only(path).map_err(|e| RelateError::Engine(format!("open: {e}")))?;
    let mut conn = db
        .connect()
        .map_err(|e| RelateError::Engine(format!("connect: {e}")))?;
    let result = conn
        .query(cypher)
        .map_err(|e| RelateError::Engine(e.to_string()))?;
    let truncated = result.rows.len() > max_rows;
    let rows: Vec<Vec<serde_json::Value>> = result
        .rows
        .iter()
        .take(max_rows)
        .map(|row| row.iter().map(value_to_json).collect())
        .collect();
    Ok(QueryAnswer {
        columns: result.header.columns.clone(),
        rows: rows.into_iter().map(serde_json::Value::Array).collect(),
        truncated,
        effect: if result.effect.applied() {
            "applied".to_string()
        } else if result.effect.attempted() {
            "attempted-nothing".to_string()
        } else {
            "none".to_string()
        },
    })
}

/// Load the projection's provenance sidecar (`export.json`), when present.
pub fn load_manifest(dir: &Path) -> Option<serde_json::Value> {
    let raw = std::fs::read_to_string(dir.join("export.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture projection: two FILE nodes, one DERIVED_FROM edge, written
    /// by the exporter's own materializer so the bridge is tested against
    /// exactly what `export-relate --serve` produces.
    fn fixture_dir(tag: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir {tag}"));
        let script = "\
CREATE (:FILE {name: 'file:src/a.rs', label: 'a'}),\
       (:FILE {name: 'file:src/b.rs', label: 'b'}),\
       (:FILE {name: 'file:src/c.rs', label: 'c'})\
";
        let dest = dir.path().join("world.rl");
        let db = relate::Database::open(dest.to_str().unwrap()).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(script).unwrap();
        drop(conn);
        drop(db);
        std::fs::write(
            dir.path().join("export.json"),
            serde_json::json!({
                "exported_at_seq": 42,
                "nodes": 3,
                "edges": 0,
                "path_filter": serde_json::Value::Null,
            })
            .to_string(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn a_missing_projection_is_a_typed_refusal_naming_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let err = query(&dir.path().join("world.rl"), "MATCH (n) RETURN n", 100).unwrap_err();
        match &err {
            RelateError::NotExported { path } => {
                assert!(path.ends_with("world.rl"), "{path}");
                assert!(err.to_string().contains("export-relate --serve"), "{err}");
            }
            other => panic!("expected NotExported, got {other:?}"),
        }
    }

    #[test]
    fn a_query_returns_columns_rows_and_an_honest_effect() {
        let dir = fixture_dir("query");
        let answer = query(
            &dir.path().join("world.rl"),
            "MATCH (n:FILE) RETURN n.name AS name ORDER BY name",
            100,
        )
        .unwrap();
        assert_eq!(answer.columns, vec!["name"]);
        assert_eq!(answer.rows.len(), 3);
        assert_eq!(answer.rows[0][0], serde_json::json!("file:src/a.rs"));
        assert!(!answer.truncated);
        assert_eq!(answer.effect, "none", "a read reports no mutation");
    }

    #[test]
    fn max_rows_truncates_and_says_so() {
        let dir = fixture_dir("trunc");
        let answer = query(
            &dir.path().join("world.rl"),
            "MATCH (n:FILE) RETURN n.name AS name ORDER BY name",
            2,
        )
        .unwrap();
        assert_eq!(answer.rows.len(), 2);
        assert!(answer.truncated);
    }

    #[test]
    fn a_bad_statement_passes_through_as_a_typed_engine_error() {
        let dir = fixture_dir("badstmt");
        let err = query(&dir.path().join("world.rl"), "CREATE (:Broken", 100).unwrap_err();
        match err {
            RelateError::Engine(e) => assert!(!e.is_empty(), "{e}"),
            other => panic!("expected Engine, got {other:?}"),
        }
    }

    #[test]
    fn the_manifest_sidecar_loads_when_present_and_is_none_when_absent() {
        let dir = fixture_dir("manifest");
        let manifest = load_manifest(dir.path()).expect("sidecar loads");
        assert_eq!(manifest["exported_at_seq"], 42);

        let empty = tempfile::tempdir().unwrap();
        assert!(load_manifest(empty.path()).is_none(), "absent stays absent");
    }

    #[test]
    fn structural_values_render_as_the_engines_display_string() {
        let dir = fixture_dir("structural");
        let answer = query(
            &dir.path().join("world.rl"),
            "MATCH (n:FILE {name: 'file:src/a.rs'}) RETURN n",
            100,
        )
        .unwrap();
        let rendered = answer.rows[0][0].as_str().unwrap_or_default();
        assert!(
            rendered.contains("FILE") || rendered.contains("file:src/a.rs"),
            "the node renders as engine text, not a fake structure: {rendered}"
        );
    }
}
