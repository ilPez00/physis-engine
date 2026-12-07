//! `physis export-relate` — emit the world model as a Cypher 25 script for
//! [Relate](https://relatedb.ai).
//!
//! The mapping and honesty contract live in
//! `docs/superpowers/plans/2026-11-13-export-relate.md`. In short: nodes are
//! the derived world's entities, typed relations become edges, provenance
//! rides on everything, and scoping drops are counted, never silent.

use physis_query::engine::Snapshot;

/// What one export produced. The CLI prints it; tests assert on it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExportReport {
    pub nodes: usize,
    pub edges: usize,
    /// Edges whose source or target was removed by the scope filter.
    pub dropped_edges: usize,
    /// Entities removed by the scope filter.
    pub dropped_entities: usize,
    /// Entities that more than one source definition collapsed into; they
    /// export with `merged: true` so the merge is visible in the graph.
    pub merged_entities: usize,
    /// Values that carried ANSI escape sequences and were stripped before
    /// export — counted, never silent: the graph shows the readable text,
    /// the summary says how much was cleaned.
    pub sanitized_values: usize,
    /// Display values omitted because they carry non-strippable control
    /// characters (garbled captures). The node or edge itself still exports —
    /// identity is the `name`, never the label — and the count is public.
    pub unprintable_values: usize,
}

/// Options for [`export_relate`].
#[derive(Debug, Clone, Default)]
pub struct ExportOpts {
    /// Keep only ids containing this substring (the world's ids are paths
    /// and document refs, so a substring is the honest coarse filter).
    pub path_filter: Option<String>,
}

/// Entity kinds become Cypher labels: uppercase, non-alphanumeric to `_`,
/// and never a leading digit.
fn label_for(kind: &str) -> String {
    let t: String = kind
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if t.is_empty() {
        "Entity".to_string()
    } else if t.starts_with(|c: char| c.is_ascii_digit()) {
        format!("E{t}")
    } else {
        t
    }
}

/// Relation predicates become edge types: uppercase, non-alphanumeric to `_`.
fn edge_type(predicate: &str) -> String {
    let t: String = predicate
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if t.starts_with(|c: char| c.is_ascii_digit()) {
        format!("R{t}")
    } else {
        t
    }
}

/// Cypher string literal: escape backslash and single quote. Control
/// characters are refused — the world never contained them, so seeing one
/// means the input is not what the fold produced.
fn cy_str(s: &str) -> Result<String, String> {
    if s.chars().any(char::is_control) {
        return Err(format!("control character in exported value: {s:?}"));
    }
    Ok(format!(
        "'{}'",
        s.replace('\\', "\\\\").replace('\'', "\\'")
    ))
}

/// Strip ANSI escape sequences (CSI … final-byte and two-char ESC X forms).
/// Terminal captures leak colour codes into labels; the readable text is the
/// content, the codes are decoration a graph must not carry.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    // Consume until a final byte in @-~.
                    for f in chars.by_ref() {
                        if ('@'..='~').contains(&f) {
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Quote a world *display* value for Cypher. ANSI escapes are stripped and
/// counted. Other control characters make the value unprintable: `None` —
/// the caller omits the prop and counts it, because identity is the `name`
/// (which still refuses control characters outright), not the label. One
/// garbled capture must not block the whole export, and hiding it would
/// lie, so the summary carries the count.
fn cy_text(s: &str, report: &mut ExportReport) -> Option<String> {
    if !s.chars().any(char::is_control) {
        return Some(cy_str(s).expect("no control characters, so quoting cannot fail"));
    }
    let stripped = strip_ansi(s);
    if stripped.chars().any(char::is_control) {
        report.unprintable_values += 1;
        return None;
    }
    report.sanitized_values += 1;
    Some(cy_str(stripped.trim()).expect("ANSI-stripped, so quoting cannot fail"))
}

/// Edge temporal validity as Cypher properties, derived from the fold:
/// `valid_from` is when the triple was first observed. Absent props mean the
/// edge carries no recorded bound — never invented here. Expired edges keep
/// their expiry visible (`expired_at`), because a graph that hides when a
/// fact stopped holding lies by omission.
fn temporal_props(t: &physis_kernel::TemporalValidity) -> Result<String, String> {
    let mut parts = Vec::new();
    if let Some(from) = t.valid_from {
        parts.push(format!("valid_from: {}", cy_str(&from.to_rfc3339())?));
    }
    if let Some(until) = t.valid_until {
        parts.push(format!("valid_until: {}", cy_str(&until.to_rfc3339())?));
    }
    if let Some(at) = t.expired_at {
        parts.push(format!("expired_at: {}", cy_str(&at.to_rfc3339())?));
    }
    if let Some(trigger) = &t.trigger {
        parts.push(format!("trigger: {}", cy_str(trigger)?));
    }
    if parts.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!(", {}", parts.join(", ")))
    }
}

fn in_scope(id: &str, filter: &Option<String>) -> bool {
    match filter {
        Some(p) => id.contains(p.as_str()),
        None => true,
    }
}

/// Write the serve projection: the materialized `.rl` store plus the
/// provenance sidecar every query answer will carry.
///
/// The sidecar is the honesty contract of the bridge: a graph is a
/// projection of the world at one moment, and every answer from it names
/// that moment (exported-at seq), its scope (path filter) and what the
/// scope dropped. Absent props are absent facts; the counts are the
/// exporter's own report, never recomputed.
pub fn write_serve_projection(
    script: &str,
    report: &ExportReport,
    exported_at_seq: u64,
    path_filter: Option<String>,
    dir: &std::path::Path,
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let store = dir.join("world.rl");
    materialize(script, &store)?;
    let manifest = serde_json::json!({
        "exported_at_seq": exported_at_seq,
        "nodes": report.nodes,
        "edges": report.edges,
        "dropped_edges": report.dropped_edges,
        "dropped_entities": report.dropped_entities,
        "merged_entities": report.merged_entities,
        "sanitized_values": report.sanitized_values,
        "unprintable_values": report.unprintable_values,
        "path_filter": path_filter,
        "physis_version": env!("CARGO_PKG_VERSION"),
    });
    std::fs::write(
        dir.join("export.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .map_err(|e| format!("write sidecar: {e}"))?;
    Ok(())
}

/// Split a Cypher script into statements, quote-aware.
///
/// `;` inside a string literal (`'a;b'`) is not a terminator: the exporter
/// escapes quotes but not semicolons, so a naive split would corrupt any
/// label carrying one. Comment lines (the export header/summary) are
/// dropped — `query()` runs one statement and must not receive them.
fn statements(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut line_has_code = false;
    for line in script.lines() {
        let trimmed = line.trim_start();
        if !in_string && trimmed.starts_with("//") {
            continue;
        }
        for c in line.chars() {
            cur.push(c);
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '\'' {
                    in_string = false;
                }
            } else {
                match c {
                    '\'' => in_string = true,
                    ';' => {
                        if !cur.trim().is_empty() {
                            out.push(cur.trim().to_string());
                        }
                        cur.clear();
                        line_has_code = true;
                    }
                    _ => line_has_code = true,
                }
            }
        }
        cur.push('\n');
        let _ = line_has_code;
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Materialize an exported Cypher script into a Relate store at `dest`.
///
/// The script runs statement-by-statement inside one transaction on the
/// in-process relate engine (the crate is the engine — no server, no
/// subprocess). Any engine error aborts the whole store: the partial file
/// is removed and the error returned, because a half-populated graph that
/// looks complete would lie about the world.
pub fn materialize(script: &str, dest: &std::path::Path) -> Result<(), String> {
    let path = dest
        .to_str()
        .ok_or_else(|| "non-utf8 destination path".to_string())?;
    if dest.exists() {
        std::fs::remove_file(dest)
            .map_err(|e| format!("remove existing {}: {e}", dest.display()))?;
    }
    let db = relate::Database::open(path).map_err(|e| format!("open relate store: {e}"))?;
    let result = (|| -> Result<(), String> {
        let mut conn = db.connect().map_err(|e| format!("connect: {e}"))?;
        conn.begin().map_err(|e| format!("begin: {e}"))?;
        for stmt in statements(script) {
            if let Err(e) = conn.query(&stmt) {
                let _ = conn.rollback();
                return Err(format!("relate rejected a statement: {e}"));
            }
        }
        conn.commit().map_err(|e| format!("commit: {e}"))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(())
}

/// Emit the Cypher script for `snap` under `opts`.
///
/// Deterministic: same snapshot, same script byte-for-byte (BTreeMap order).
pub fn export_relate(snap: &Snapshot, opts: &ExportOpts) -> Result<(String, ExportReport), String> {
    let mut report = ExportReport::default();
    // Statements are collected first so the summary comment can sit in the
    // header: a trailing comment after the last `;` would be an empty query
    // part for Relate's script reader.
    let mut statements = String::new();

    // Collect labels for constraints and edge MATCH patterns.
    let mut labels = std::collections::BTreeSet::new();
    let mut kept = 0usize;

    // First pass: collect labels and build node statements.
    let mut node_stmts = Vec::new();
    for (key, entity) in &snap.entities {
        if !in_scope(key, &opts.path_filter) {
            report.dropped_entities += 1;
            continue;
        }
        let label = label_for(&entity.kind);
        labels.insert(label.clone());
        let name = cy_str(key)?;
        let mut props = vec![format!("name: {name}")];
        if !entity.label.is_empty() {
            if let Some(label) = cy_text(&entity.label, &mut report) {
                props.push(format!("label: {label}"));
            }
        }
        if !entity.evidence.is_empty() {
            let first = entity.evidence.iter().min().expect("non-empty");
            let last = entity.evidence.iter().max().expect("non-empty");
            props.push(format!("evidence_seqs: {}", entity.evidence.len()));
            props.push(format!("seq_first: {first}"));
            props.push(format!("seq_last: {last}"));
        }
        if snap.ambiguous_symbols.contains(key) {
            props.push("merged: true".to_string());
            report.merged_entities += 1;
        }
        node_stmts.push(format!("CREATE (:{label} {{{}}});\n", props.join(", ")));
        kept += 1;
    }

    // Emit uniqueness constraints before node creates.
    for (i, label) in labels.iter().enumerate() {
        let constraint_name = format!("physis_identity_{i}_{label}");
        statements.push_str(&format!(
            "CREATE CONSTRAINT {constraint_name} FOR (n:{label}) REQUIRE n.name IS UNIQUE;\n"
        ));
    }

    // Emit node statements.
    for stmt in node_stmts {
        statements.push_str(&stmt);
    }

    // Helper to get label for an entity id.
    let label_for_id =
        |id: &str| -> Option<String> { snap.entities.get(id).map(|e| label_for(&e.kind)) };

    let mut edges = 0usize;
    for rel in &snap.edges {
        if !in_scope(&rel.source.0, &opts.path_filter)
            || !in_scope(&rel.target.0, &opts.path_filter)
        {
            report.dropped_edges += 1;
            continue;
        }
        let derivation = rel
            .derivation
            .as_deref()
            .and_then(|d| cy_text(d, &mut report))
            .map(|d| format!(", derivation: {d}"))
            .unwrap_or_default();
        let temporal = temporal_props(&rel.temporal)?;
        // The citing seqs themselves, not a count: a reader (or a Cypher
        // query) can walk each hop back to the exact observations that
        // established it. Relate 1.0.1 carries list properties end-to-end
        // (probed 2026-11-19: CREATE/RETURN round-trip [3, 7]).
        let provenance = format!(
            "[{}]",
            rel.provenance
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );

        // Use labeled MATCH when both endpoint kinds are known.
        let src_label = label_for_id(&rel.source.0);
        let tgt_label = label_for_id(&rel.target.0);
        let both_labeled = src_label.is_some() && tgt_label.is_some();
        let (match_a, match_b, where_clause) = if both_labeled {
            (
                format!(
                    "(a:{} {{name: {}}})",
                    src_label.as_ref().unwrap(),
                    cy_str(&rel.source.0)?
                ),
                format!(
                    "(b:{} {{name: {}}})",
                    tgt_label.as_ref().unwrap(),
                    cy_str(&rel.target.0)?
                ),
                String::new(),
            )
        } else {
            (
                "(a)".to_string(),
                "(b)".to_string(),
                format!(
                    " WHERE a.name = {} AND b.name = {}",
                    cy_str(&rel.source.0)?,
                    cy_str(&rel.target.0)?
                ),
            )
        };
        statements.push_str(&format!(
            "MATCH {match_a}, {match_b}{where_clause} CREATE (a)-[:{} {{confidence: {}, provenance: {}{}{}}}]->(b);\n",
            edge_type(rel.predicate.as_str()),
            rel.confidence,
            provenance,
            derivation,
            temporal
        ));
        edges += 1;
    }

    let summary = format!(
        "// summary: {kept} nodes, {edges} edges, {} edges dropped by scope, {} entities out of scope{}{}{}\n",
        report.dropped_edges,
        report.dropped_entities,
        match snap.revision {
            Some(ref r) => format!(", revision {r}"),
            None => String::new(),
        },
        if report.sanitized_values > 0 {
            format!(
                ", {} values sanitized (ANSI stripped)",
                report.sanitized_values
            )
        } else {
            String::new()
        },
        if report.unprintable_values > 0 {
            format!(
                ", {} values omitted (unprintable control characters)",
                report.unprintable_values
            )
        } else {
            String::new()
        },
    );
    let script = format!(
        "// physis export-relate — the world model as Cypher 25\n\
         // physis writes the graph; `relate query --database <out.rl>` with this\n\
         // file on stdin executes it. Deterministic: same world snapshot, same\n\
         // script. Every node carries its evidence (seq span); entities that\n\
         // more than one source collapsed into carry merged: true — the merge\n\
         // is visible, never hidden. Edge valid_from is when the triple was
         // first observed; absent temporal props mean no recorded bound.\n{summary}\n{statements}"
    );

    report.nodes = kept;
    report.edges = edges;
    Ok((script, report))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    use physis_query::engine::Entity;

    pub(super) fn entity(id: &str, kind: &str) -> (String, Entity) {
        (
            id.to_string(),
            Entity {
                id: EntityId(id.to_string()),
                kind: kind.to_string(),
                label: id.to_string(),
                evidence: vec![3, 7],
            },
        )
    }

    #[test]
    fn temporal_validity_rides_on_the_edge_as_properties() {
        use chrono::TimeZone;
        let from = chrono::Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap();
        let until = chrono::Utc
            .with_ymd_and_hms(2026, 11, 14, 10, 0, 0)
            .unwrap();
        let mut rel = rel("concept:a", RelationType::DerivedFrom, "concept:b");
        rel.temporal = TemporalValidity {
            valid_from: Some(from),
            valid_until: Some(until),
            trigger: Some("deploy".into()),
            expired_at: None,
        };
        let (script, _) = export_relate(
            &snap(
                vec![
                    entity("concept:a", "concept"),
                    entity("concept:b", "concept"),
                ],
                vec![rel],
            ),
            &ExportOpts::default(),
        )
        .unwrap();
        assert!(
            script.contains("valid_from: '2026-11-01T10:00:00+00:00'"),
            "{script}"
        );
        assert!(
            script.contains("valid_until: '2026-11-14T10:00:00+00:00'"),
            "{script}"
        );
        assert!(script.contains("trigger: 'deploy'"), "{script}");
        assert!(!script.contains("expired_at:"), "{script}");
    }

    #[test]
    fn an_ansi_label_is_stripped_and_counted_never_silent() {
        let (id, mut e) = entity("doc:readme", "document");
        e.label = "\u{1b}[0m > plan · nemotron".into();
        let (script, report) =
            export_relate(&snap(vec![(id, e)], vec![]), &ExportOpts::default()).unwrap();
        assert!(script.contains("label: '> plan · nemotron'"), "{script}");
        assert!(!script.contains('\u{1b}'), "{script}");
        assert_eq!(report.sanitized_values, 1);
        assert!(script.contains("1 values sanitized"), "{script}");
    }

    #[test]
    fn a_non_ansi_control_character_omits_the_label_and_counts_it() {
        let (id, mut e) = entity("doc:readme", "document");
        e.label = "line one\nline two".into();
        let (script, report) =
            export_relate(&snap(vec![(id, e)], vec![]), &ExportOpts::default()).unwrap();
        // The node itself still exports — identity is the name — without the
        // display label, and the summary says how much was omitted.
        assert!(script.contains("name: 'doc:readme'"), "{script}");
        assert!(!script.contains("label:"), "{script}");
        assert!(!script.contains("line one"), "{script}");
        assert_eq!(report.unprintable_values, 1);
        assert!(script.contains("1 values omitted"), "{script}");
    }

    #[test]
    fn a_permanent_edge_carries_no_temporal_props() {
        let (script, _) = export_relate(
            &snap(
                vec![
                    entity("concept:a", "concept"),
                    entity("concept:b", "concept"),
                ],
                vec![rel("concept:a", RelationType::DerivedFrom, "concept:b")],
            ),
            &ExportOpts::default(),
        )
        .unwrap();
        assert!(!script.contains("valid_from: '"), "{script}");
        assert!(!script.contains("valid_until: '"), "{script}");
    }

    pub(super) fn rel(source: &str, predicate: RelationType, target: &str) -> Relation {
        Relation {
            source: EntityId(source.to_string()),
            predicate,
            target: EntityId(target.to_string()),
            confidence: 0.5,
            provenance: vec![1, 2],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    pub(super) fn snap(mut entities: Vec<(String, Entity)>, edges: Vec<Relation>) -> Snapshot {
        let mut s = Snapshot::default();
        for (k, e) in entities.drain(..) {
            s.entities.insert(k, e);
        }
        s.edges = edges;
        s
    }

    #[test]
    fn empty_world_is_an_honest_empty_script() {
        let (script, report) =
            export_relate(&snap(vec![], vec![]), &ExportOpts::default()).unwrap();
        assert!(script.contains("summary: 0 nodes, 0 edges"));
        assert_eq!(report, ExportReport::default());
    }

    #[test]
    fn entity_kind_becomes_the_label_and_evidence_rides() {
        let s = snap(vec![entity("file:src/main.rs", "file")], vec![]);
        let (script, report) = export_relate(&s, &ExportOpts::default()).unwrap();
        assert!(
            script.contains("CREATE (:FILE {name: 'file:src/main.rs', label: 'file:src/main.rs', evidence_seqs: 2, seq_first: 3, seq_last: 7})"),
            "{script}"
        );
        assert_eq!(report.nodes, 1);
    }

    #[test]
    fn relations_become_uppercased_edges_with_derivation() {
        let mut r = rel("file:a.rs", RelationType::Owns, "doc:b.md");
        r.derivation = Some("transitive closure of owns".to_string());
        let s = snap(
            vec![entity("file:a.rs", "file"), entity("doc:b.md", "doc")],
            vec![r],
        );
        let (script, report) = export_relate(&s, &ExportOpts::default()).unwrap();
        assert!(
            script.contains("-[:OWNS {confidence: 0.5, provenance: [1, 2], derivation: 'transitive closure of owns'}]->"),
            "{script}"
        );
        assert_eq!(report.edges, 1);
    }

    #[test]
    fn path_scope_drops_and_counts() {
        let s = snap(
            vec![entity("file:a.rs", "file"), entity("file:b.rs", "file")],
            vec![rel("file:a.rs", RelationType::Owns, "file:b.rs")],
        );
        let opts = ExportOpts {
            path_filter: Some("a.rs".into()),
        };
        let (script, report) = export_relate(&s, &opts).unwrap();
        assert!(script.contains("'file:a.rs'"));
        assert!(!script.contains("'file:b.rs'"), "{script}");
        assert_eq!(report.dropped_edges, 1, "the a->b edge lost its target");
        assert_eq!(report.dropped_entities, 1);
        assert!(script.contains("1 edges dropped by scope, 1 entities out of scope"));
    }

    #[test]
    fn merged_entities_export_with_merged_true() {
        let mut s = snap(vec![entity("symbol:a.rs::new", "symbol")], vec![]);
        s.ambiguous_symbols.insert("symbol:a.rs::new".to_string());
        let (script, report) = export_relate(&s, &ExportOpts::default()).unwrap();
        assert!(script.contains("merged: true"), "{script}");
        assert_eq!(report.merged_entities, 1);
    }

    #[test]
    fn escaping_and_control_refusal() {
        let (k, mut e) = entity("doc:q.md", "doc");
        e.label = "it's a 'quote' \\ path".to_string();
        let s = snap(vec![(k, e)], vec![]);
        let (script, _) = export_relate(&s, &ExportOpts::default()).unwrap();
        assert!(script.contains(r"it\'s a \'quote\' \\ path"), "{script}");
        // A control character that is not an ANSI escape no longer refuses
        // the export: the label is omitted and counted (identity is the
        // name), because one garbled capture must not block the world.
        let (k2, mut bad) = entity("doc:x.md", "doc");
        bad.label = "bad\u{7}value".to_string();
        let s2 = snap(vec![(k2, bad)], vec![]);
        let (script2, report2) = export_relate(&s2, &ExportOpts::default()).unwrap();
        assert!(script2.contains("name: 'doc:x.md'"), "{script2}");
        assert!(!script2.contains("bad"), "{script2}");
        assert_eq!(report2.unprintable_values, 1);
    }

    #[test]
    fn determinism_same_snapshot_same_script() {
        let s = snap(
            vec![entity("file:a.rs", "file"), entity("dir:src", "dir")],
            vec![rel("dir:src", RelationType::Contains, "file:a.rs")],
        );
        let (a, _) = export_relate(&s, &ExportOpts::default()).unwrap();
        let (b, _) = export_relate(&s, &ExportOpts::default()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn labels_and_edge_types_never_start_with_a_digit() {
        assert_eq!(label_for("2nd-kind"), "E2ND_KIND");
        assert_eq!(edge_type("owns-2"), "OWNS_2");
        assert_eq!(edge_type("2nd"), "R2ND");
        assert_eq!(label_for(""), "Entity");
    }
}

#[cfg(test)]
mod materialize_tests {
    use super::tests::{entity, rel, snap};
    use super::*;
    use physis_kernel::RelationType;

    #[test]
    fn materialize_writes_a_store_the_engine_can_query_back() {
        let (script, report) = export_relate(
            &snap(
                vec![entity("file:a.rs", "file"), entity("file:b.rs", "file")],
                vec![rel("file:a.rs", RelationType::DerivedFrom, "file:b.rs")],
            ),
            &ExportOpts::default(),
        )
        .unwrap();
        assert_eq!(report.nodes, 2);
        assert_eq!(report.edges, 1);

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("world.rl");
        materialize(&script, &dest).expect("materialize succeeds");

        let db = relate::Database::open_read_only(dest.to_str().unwrap()).unwrap();
        let mut conn = db.connect().unwrap();
        let result = conn
            .query(
                "MATCH (a:FILE)-[d:DERIVED_FROM]->(b:FILE) \
                 RETURN a.name AS a, b.name AS b",
            )
            .unwrap();
        assert_eq!(result.rows.len(), 1, "{:?}", result.rows);
        assert_eq!(result.rows[0][0].as_string().unwrap(), "file:a.rs");
        assert_eq!(result.rows[0][1].as_string().unwrap(), "file:b.rs");
    }

    #[test]
    fn materialize_refuses_a_bad_script_and_leaves_no_partial_store() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("world.rl");
        let err = materialize("CREATE (:Broken", &dest).unwrap_err();
        assert!(!err.is_empty(), "{err}");
        assert!(
            !dest.exists(),
            "a failed materialize must not leave a partial store"
        );
    }
}

#[cfg(test)]
mod serve_tests {
    use super::tests::{entity, rel, snap};
    use super::*;
    use physis_kernel::RelationType;
    use serde_json::Value;

    #[test]
    fn serve_projection_writes_a_queryable_store_and_an_honest_sidecar() {
        let (script, report) = export_relate(
            &snap(
                vec![
                    entity("file:src/a.rs", "file"),
                    entity("file:src/b.rs", "file"),
                ],
                vec![rel(
                    "file:src/a.rs",
                    RelationType::DerivedFrom,
                    "file:src/b.rs",
                )],
            ),
            &ExportOpts {
                path_filter: Some("src".into()),
            },
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        write_serve_projection(&script, &report, 42, Some("src".into()), dir.path()).unwrap();

        let store = dir.path().join("world.rl");
        assert!(store.exists(), "the projection store is written");
        let db = relate::Database::open_read_only(store.to_str().unwrap()).unwrap();
        let rows = db
            .connect()
            .unwrap()
            .query("MATCH (n:FILE) RETURN n.name AS name")
            .unwrap();
        assert_eq!(rows.rows.len(), 2, "the store holds the exported nodes");

        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("export.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["exported_at_seq"], 42);
        assert_eq!(manifest["nodes"], report.nodes);
        assert_eq!(manifest["edges"], report.edges);
        assert_eq!(manifest["dropped_edges"], report.dropped_edges);
        assert_eq!(manifest["dropped_entities"], report.dropped_entities);
        assert_eq!(manifest["merged_entities"], report.merged_entities);
        assert_eq!(manifest["path_filter"], "src");
        assert!(
            manifest["physis_version"]
                .as_str()
                .unwrap_or("")
                .starts_with("1."),
            "{manifest}"
        );
    }
}
