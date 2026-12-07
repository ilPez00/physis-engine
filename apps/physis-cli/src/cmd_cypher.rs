//! Cypher-subset backup surface (config-gated).
//!
//! Physis's primary query surface is typed verbs (`object relations`,
//! `dependencies`, `flows`, `path`). This module exists as a *backup* for
//! ad-hoc questions, and it is deliberately:
//!
//! * **off by default** — `PHYSIS_CYPHER=1` must be set, or the command refuses;
//! * **a subset** — node/edge patterns, one edge, `CONTAINS`/`=` conditions,
//!   a projection and a limit. No WITH, no variable-length paths, no writes;
//! * **honest** — it maps Cypher labels onto the world's real kinds
//!   (`Function` → `fn` symbols, `Class` → `struct`, `Interface` → `trait`,
//!   `File`/`Package` → object kinds) and says so in the output header.
//!
//! The grammar is small on purpose: every shape it can answer is also
//! answerable by a typed verb, so a wrong answer is a parser bug, not a new
//! truth about the world.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Result};
use physis_config::env::{self, Env};
use serde_json::{json, Value};

use crate::cmd_graph::call as call_tool;

#[derive(Debug, Clone, PartialEq)]
pub struct Cond {
    pub var: String,
    pub field: String,
    pub op: Op,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Contains,
    Eq,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodePat {
    pub var: String,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgePat {
    pub from: NodePat,
    pub pred: Option<String>,
    pub to: NodePat,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub edge: Option<EdgePat>,
    pub node: Option<NodePat>,
    pub conds: Vec<Cond>,
    pub ret: Vec<(String, String)>, // (var, field)
    pub limit: usize,
}

fn split_once_ci<'a>(s: &'a str, needle: &str) -> Option<(&'a str, &'a str)> {
    let low = s.to_ascii_lowercase();
    let at = low.find(needle)?;
    Some((&s[..at], &s[at + needle.len()..]))
}

fn parse_paren(s: &str) -> Option<(String, Option<String>)> {
    let inner = s.trim().trim_start_matches('(').trim_end_matches(')');
    if inner.is_empty() {
        return None;
    }
    match inner.split_once(':') {
        Some((v, k)) => Some((v.trim().to_string(), Some(k.trim().to_string()))),
        None => Some((inner.trim().to_string(), None)),
    }
}

pub fn parse(query: &str) -> Result<Query> {
    let q = query.trim().trim_end_matches(';').trim();
    let rest = q
        .strip_prefix("MATCH")
        .or_else(|| q.strip_prefix("match"))
        .ok_or_else(|| anyhow::anyhow!("expected MATCH … RETURN …"))?
        .trim();
    let (pattern, tail) =
        split_once_ci(rest, "return").ok_or_else(|| anyhow::anyhow!("missing RETURN"))?;
    let pattern = pattern.trim();
    let tail = tail.trim();

    // WHERE before RETURN
    let (pattern, where_part) = match split_once_ci(pattern, "where") {
        Some((p, w)) => (p.trim(), Some(w.trim())),
        None => (pattern, None),
    };

    let mut conds = Vec::new();
    if let Some(w) = where_part {
        for part in w.split(" AND ").flat_map(|p| p.split(" and ")) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (op, neg) = if let Some(idx) = part.to_ascii_uppercase().find(" CONTAINS ") {
                (&part[..idx], &part[idx + " CONTAINS ".len()..])
            } else if let Some(idx) = part.find(" = ") {
                (&part[..idx], &part[idx + 3..])
            } else {
                bail!("unsupported condition `{part}` (use CONTAINS or =)");
            };
            let neg = neg.trim().trim_matches('"').trim_matches('\'');
            let (var, field) = op
                .trim()
                .split_once('.')
                .ok_or_else(|| anyhow::anyhow!("condition needs VAR.field, got `{op}`"))?;
            conds.push(Cond {
                var: var.trim().to_string(),
                field: field.trim().to_string(),
                op: if part.to_ascii_uppercase().contains(" CONTAINS ") {
                    Op::Contains
                } else {
                    Op::Eq
                },
                value: neg.to_string(),
            });
        }
    }

    // pattern: node or edge
    let mut node = None;
    let mut edge = None;
    if pattern.contains("-[") {
        // (a:K1)-[r:TYPE]->(b:K2)
        let arrow_at = pattern
            .find("]->")
            .ok_or_else(|| anyhow::anyhow!("edge pattern must be (a)-[r:TYPE]->(b)"))?;
        let left = &pattern[..arrow_at];
        let right = pattern[arrow_at + 3..].trim();
        let open = left
            .find("-[\"")
            .or_else(|| left.find("-["))
            .ok_or_else(|| anyhow::anyhow!("expected -[r:TYPE]- in pattern"))?;
        let from = parse_paren(left[..open].trim())
            .ok_or_else(|| anyhow::anyhow!("left node pattern missing"))?;
        let rel_txt = left[open + 2..].trim().trim_end_matches(']');
        let pred = rel_txt.split_once(':').map(|(_, t)| t.trim().to_string());
        let to = parse_paren(right).ok_or_else(|| anyhow::anyhow!("right node pattern missing"))?;
        edge = Some(EdgePat {
            from: NodePat {
                var: from.0,
                kind: from.1,
            },
            pred,
            to: NodePat {
                var: to.0,
                kind: to.1,
            },
        });
    } else {
        let (var, kind) = parse_paren(pattern)
            .ok_or_else(|| anyhow::anyhow!("node pattern missing: MATCH (n:Kind)"))?;
        node = Some(NodePat { var, kind });
    }

    // projection + optional LIMIT
    let (proj, limit_part) = split_once_ci(tail, "limit").unwrap_or((tail, ""));
    let limit = if limit_part.trim().is_empty() {
        50
    } else {
        limit_part
            .trim()
            .parse::<usize>()
            .unwrap_or(50)
            .clamp(1, 200)
    };
    let mut ret = Vec::new();
    for field in proj.split(',') {
        let field = field.trim();
        if field.is_empty() {
            continue;
        }
        match field.split_once('.') {
            Some((v, f)) => ret.push((v.trim().to_string(), f.trim().to_string())),
            None => bail!("RETURN needs VAR.field, got `{field}`"),
        }
    }
    if ret.is_empty() {
        bail!("RETURN is empty");
    }
    Ok(Query {
        edge,
        node,
        conds,
        ret,
        limit,
    })
}

/// Cypher label → the world's own selector.
fn selector(label: &str) -> (&'static str, Option<&'static str>) {
    let lower = label.to_ascii_lowercase();
    match lower.as_str() {
        "function" | "method" => ("symbol", Some("fn ")),
        "class" | "struct" => ("symbol", Some("struct ")),
        "interface" | "trait" => ("symbol", Some("trait ")),
        "enum" => ("symbol", Some("enum ")),
        "test" => ("symbol", Some("test ")),
        "module" | "mod" => ("symbol", Some("mod ")),
        "symbol" => ("symbol", None),
        "file" => ("file", None),
        "package" => ("package", None),
        "dep" | "dependency" => ("dep", None),
        _ => ("__unknown", None),
    }
}

fn node_matches(o: &Value, pat: &NodePat) -> bool {
    let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
    let label = o.get("label").and_then(Value::as_str).unwrap_or("");
    match pat.kind.as_deref() {
        None => true,
        Some(k) => {
            let (sel, prefix) = selector(k);
            if sel == "__unknown" {
                return false;
            }
            if kind != sel {
                return false;
            }
            match prefix {
                Some(p) => label.starts_with(p),
                None => true,
            }
        }
    }
}

fn field_value(o: &Value, field: &str) -> String {
    match field.to_ascii_lowercase().as_str() {
        "id" => o
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "name" | "label" => o
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "filepath" | "file" | "path" => o
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split_once(':')
            .map(|(_, rest)| rest.split("::").next().unwrap_or(rest))
            .unwrap_or("")
            .to_string(),
        "kind" => o
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

fn cond_holds(o: &Value, c: &Cond) -> bool {
    let v = match c.field.to_ascii_lowercase().as_str() {
        "id" => o
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "name" | "label" => o
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "kind" => o
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    match c.op {
        Op::Contains => v.to_lowercase().contains(&c.value.to_lowercase()),
        Op::Eq => v.eq_ignore_ascii_case(&c.value),
    }
}

pub fn run(path: &Path, query_text: &str, json_out: bool) -> Result<String> {
    if env::system().get("PHYSIS_CYPHER").as_deref() != Some("1") {
        bail!(
            "cypher is a backup surface and is disabled. Set PHYSIS_CYPHER=1 to enable it, \
             or use the typed verbs (object relations, dependencies, flows, path)."
        );
    }
    let q = parse(query_text)?;
    let mut rt = physis_runtime::Runtime::load(path)?;

    let mut rows: Vec<BTreeMap<String, String>> = Vec::new();

    match (&q.node, &q.edge) {
        (Some(n), _) => {
            // A WHERE on the node is routed through search first: the object
            // list is alphabetical and paged, so `CONTAINS "advance"` would
            // otherwise only ever see the first page of symbols.
            let mut objs: Vec<Value> = Vec::new();
            let mut used_search = false;
            for c in &q.conds {
                let field = c.field.to_ascii_lowercase();
                if c.var == n.var
                    && matches!(field.as_str(), "name" | "label" | "id")
                    && c.op == Op::Contains
                {
                    let found = call_tool(
                        &mut rt,
                        path,
                        "physis.search",
                        json!({ "q": c.value, "limit": 60 }),
                    )?;
                    let hits = found
                        .get("hits")
                        .or_else(|| found.get("results"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for r in hits {
                        let id = r
                            .get("object_id")
                            .or_else(|| r.get("entity_id"))
                            .and_then(Value::as_str);
                        let Some(id) = id else { continue };
                        let got =
                            call_tool(&mut rt, path, "physis.object.get", json!({ "id": id }))?;
                        objs.push(json!({
                            "id": id,
                            "kind": got.get("kind").and_then(Value::as_str).unwrap_or("symbol"),
                            "label": got.get("label").and_then(Value::as_str).unwrap_or(""),
                        }));
                    }
                    used_search = true;
                    break;
                }
            }
            if !used_search || objs.is_empty() {
                let (kind, _) = selector(n.kind.as_deref().unwrap_or("symbol"));
                let list = call_tool(
                    &mut rt,
                    path,
                    "physis.object.list",
                    json!({ "kind": kind, "limit": 500 }),
                )?;
                objs = list
                    .get("objects")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
            for o in objs {
                if !node_matches(&o, n) {
                    continue;
                }
                let mut bind = BTreeMap::new();
                bind.insert(n.var.clone(), o.clone());
                let mut ok = true;
                for c in &q.conds {
                    if c.var == n.var && !cond_holds(&o, c) {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                rows.push(project(&bind, &q.ret));
                if rows.len() >= q.limit {
                    break;
                }
            }
        }
        (None, Some(e)) => {
            // Candidate sources: a WHERE on the from-var is routed through
            // search so a symbol beyond the first page is still found;
            // otherwise list the kind (paged by the tool's own limit).
            let mut objs: Vec<Value> = Vec::new();
            let mut used_search = false;
            for c in &q.conds {
                let field = c.field.to_ascii_lowercase();
                if c.var == e.from.var
                    && matches!(field.as_str(), "name" | "label" | "id")
                    && c.op == Op::Contains
                {
                    let found = call_tool(
                        &mut rt,
                        path,
                        "physis.search",
                        json!({ "q": c.value, "limit": 60 }),
                    )?;
                    // MCP search returns `hits[].object_id`; the CLI's own
                    // search verb returns `results[].entity_id`. Accept both.
                    let hits = found
                        .get("hits")
                        .or_else(|| found.get("results"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for r in hits {
                        let id = r
                            .get("object_id")
                            .or_else(|| r.get("entity_id"))
                            .and_then(Value::as_str);
                        let Some(id) = id else { continue };
                        let got =
                            call_tool(&mut rt, path, "physis.object.get", json!({ "id": id }))?;
                        objs.push(json!({
                            "id": id,
                            "kind": got.get("kind").and_then(Value::as_str).unwrap_or("symbol"),
                            "label": got.get("label").and_then(Value::as_str).unwrap_or(""),
                        }));
                    }
                    used_search = true;
                }
            }
            if !used_search || objs.is_empty() {
                let (kind_a, _) = selector(e.from.kind.as_deref().unwrap_or("symbol"));
                let list = call_tool(
                    &mut rt,
                    path,
                    "physis.object.list",
                    json!({ "kind": kind_a, "limit": 600 }),
                )?;
                objs = list
                    .get("objects")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
            'outer: for a in objs {
                if !node_matches(&a, &e.from) {
                    continue;
                }
                let id = a.get("id").and_then(Value::as_str).unwrap_or("");
                let mut args = json!({ "id": id, "limit": 200 });
                if let Some(p) = &e.pred {
                    args["predicate"] = json!(p);
                }
                let rel = call_tool(&mut rt, path, "physis.object.relations", args)?;
                let rws = rel
                    .get("rows")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for r in rws {
                    let (s, t) = (
                        r.get("source").and_then(Value::as_str).unwrap_or(""),
                        r.get("target").and_then(Value::as_str).unwrap_or(""),
                    );
                    if s != id {
                        continue;
                    }
                    let Some(mut bind) = bind_pair(&mut rt, path, &e.from, &a, &e.to, t)? else {
                        continue;
                    };
                    let mut ok = true;
                    for c in &q.conds {
                        if let Some(o) = bind.get(&c.var) {
                            if !cond_holds(o, c) {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    rows.push(project(&bind, &q.ret));
                    if rows.len() >= q.limit {
                        break 'outer;
                    }
                    bind.clear();
                }
            }
        }
        _ => bail!("pattern has neither a node nor an edge"),
    }

    if json_out {
        return Ok(serde_json::to_string_pretty(&json!({
            "query": query_text,
            "rows": rows,
            "count": rows.len(),
            "surface": "cypher-subset (backup)",
        }))?);
    }
    let mut text = String::new();
    text.push_str("cypher subset (backup) · labels map: Function=fn, Class=struct, Interface=trait, File, Package\n");
    if rows.is_empty() {
        text.push_str("(no rows)\n");
        return Ok(text);
    }
    let cols: Vec<String> = q.ret.iter().map(|(v, f)| format!("{v}.{f}")).collect();
    text.push_str(&cols.join(" | "));
    text.push('\n');
    for r in &rows {
        let vals: Vec<String> = cols
            .iter()
            .map(|c| r.get(c).cloned().unwrap_or_default())
            .collect();
        text.push_str(&vals.join(" | "));
        text.push('\n');
    }
    Ok(text)
}

fn bind_pair(
    rt: &mut physis_runtime::Runtime,
    path: &Path,
    from_pat: &NodePat,
    from_obj: &Value,
    to_pat: &NodePat,
    to_id: &str,
) -> Result<Option<BTreeMap<String, Value>>> {
    let got = call_tool(rt, path, "physis.object.get", json!({ "id": to_id }))?;
    let obj = json!({
        "id": to_id,
        "kind": got.get("kind").and_then(Value::as_str).unwrap_or("symbol"),
        "label": got.get("label").and_then(Value::as_str).unwrap_or(""),
    });
    if !node_matches(&obj, to_pat) {
        return Ok(None);
    }
    let mut bind = BTreeMap::new();
    bind.insert(from_pat.var.clone(), from_obj.clone());
    bind.insert(to_pat.var.clone(), obj);
    Ok(Some(bind))
}

fn project(bind: &BTreeMap<String, Value>, ret: &[(String, String)]) -> BTreeMap<String, String> {
    let mut row = BTreeMap::new();
    for (var, field) in ret {
        let key = format!("{var}.{field}");
        let val = bind
            .get(var)
            .map(|o| field_value(o, field))
            .unwrap_or_default();
        row.insert(key, val);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_node_query_with_where_and_limit() {
        let q = parse(
            r#"MATCH (n:Function) WHERE n.name CONTAINS "parse" RETURN n.id, n.name LIMIT 7"#,
        )
        .unwrap();
        assert_eq!(q.limit, 7);
        assert_eq!(q.ret.len(), 2);
        assert_eq!(q.conds.len(), 1);
        assert_eq!(q.node.unwrap().kind.as_deref(), Some("Function"));
    }

    #[test]
    fn parses_edge_query() {
        let q =
            parse("MATCH (a:File)-[r:CALLS]->(b:Function) RETURN a.name, b.name LIMIT 5").unwrap();
        let e = q.edge.unwrap();
        assert_eq!(e.pred.as_deref(), Some("CALLS"));
        assert_eq!(e.from.kind.as_deref(), Some("File"));
        assert_eq!(e.to.kind.as_deref(), Some("Function"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("SELECT * FROM nope").is_err());
        assert!(parse("MATCH (n) LIMIT 3").is_err());
    }

    #[test]
    fn label_mapping_is_explicit() {
        assert_eq!(selector("Function"), ("symbol", Some("fn ")));
        assert_eq!(selector("Class"), ("symbol", Some("struct ")));
        assert_eq!(selector("Interface"), ("symbol", Some("trait ")));
        assert_eq!(selector("File"), ("file", None));
        assert_eq!(selector("Package"), ("package", None));
    }
}
