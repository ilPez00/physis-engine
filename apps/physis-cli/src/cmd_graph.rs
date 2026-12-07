//! Four surfaces borrowed from the GitNexus playbook (ideas only — its code is
//! PolyForm Noncommercial, so nothing here is copied):
//!
//! * `export` — a zero-server, single-file HTML view of the world
//! * `flows` — forward CALLS chains ("show me the flow")
//! * `review` — a structured change-review packet from `diff` + impact + tests
//! * `wiki` — a generated markdown wiki of the observed world
//!
//! Every number comes from the same MCP tools the agent surface uses; nothing
//! is inferred locally.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::mcp_call;

pub(crate) fn call(
    rt: &mut physis_runtime::Runtime,
    path: &Path,
    tool: &str,
    args: Value,
) -> Result<Value> {
    let pairs: Vec<(String, String)> = match args {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        _ => Vec::new(),
    };
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let out = mcp_call(rt, path, tool, &refs)?;
    Ok(out.structured)
}

fn rows(v: &Value) -> &[Value] {
    v.get("rows")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[])
}

fn objects(v: &Value) -> &[Value] {
    v.get("objects")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[])
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn short_id(id: &str) -> String {
    let no_prefix = id.split_once(':').map(|(_, rest)| rest).unwrap_or(id);
    match no_prefix.rsplit_once("::") {
        Some((file, name)) => {
            let base = file.rsplit('/').next().unwrap_or(file);
            format!("{base}::{name}")
        }
        None => no_prefix
            .rsplit('/')
            .next()
            .unwrap_or(no_prefix)
            .to_string(),
    }
}

/// `physis path` — shortest path between two objects (GitNexus "highlight
/// path" behaviour, computed here so it is testable without a browser).
pub fn path_between(
    path: &Path,
    from: &str,
    to: &str,
    max_hops: usize,
    predicate: Option<&str>,
    json_out: bool,
) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let mut prev: BTreeMap<String, String> = BTreeMap::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    seen.insert(from.to_string());
    queue.push_back((from.to_string(), 0));
    let mut found = false;
    while let Some((cur, d)) = queue.pop_front() {
        if d >= max_hops {
            continue;
        }
        let mut args = json!({ "id": cur, "limit": 200 });
        if let Some(p) = predicate {
            args["predicate"] = json!(p);
        }
        let rel = call(&mut rt, path, "physis.object.relations", args)?;
        for r in rows(&rel) {
            let other = if s(r, "source") == cur {
                s(r, "target")
            } else {
                s(r, "source")
            };
            if other.is_empty() || !seen.insert(other.to_string()) {
                continue;
            }
            prev.insert(other.to_string(), cur.clone());
            if other == to {
                found = true;
                break;
            }
            queue.push_back((other.to_string(), d + 1));
        }
        if found {
            break;
        }
    }

    let mut chain: Vec<String> = Vec::new();
    if found {
        let mut cur = to.to_string();
        chain.push(cur.clone());
        while let Some(p) = prev.get(&cur) {
            chain.push(p.clone());
            if p == from {
                break;
            }
            cur = p.clone();
        }
        chain.reverse();
    }
    let value = json!({
        "from": from, "to": to, "found": found,
        "hops": chain.len().saturating_sub(1),
        "path": chain,
        "predicate": predicate,
    });
    if json_out {
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut text = String::new();
    if !found {
        let _ = writeln!(text, "no path within {max_hops} hops");
    } else {
        let _ = writeln!(text, "path ({} hops):", chain.len() - 1);
        for (i, id) in chain.iter().enumerate() {
            let _ = writeln!(text, "  {}{}", "  ".repeat(i.min(6)), short_id(id));
        }
    }
    Ok(text)
}

/// `physis processes` — entry points and the call chains they start.
/// The GitNexus "Process / stepCount" idea, computed from observed CALLS.
pub fn processes(path: &Path, limit: usize, depth: usize, json_out: bool) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let list = call(
        &mut rt,
        path,
        "physis.object.list",
        json!({ "kind": "symbol", "limit": 600 }),
    )?;
    let mut roots: Vec<(String, usize, usize)> = Vec::new(); // id, incoming, outgoing
    for o in objects(&list).iter().take(200) {
        let id = s(o, "id").to_string();
        if id.starts_with("symbol:.") {
            continue;
        }
        let rel = call(
            &mut rt,
            path,
            "physis.object.relations",
            json!({ "id": id, "predicate": "CALLS", "limit": 200 }),
        )?;
        let mut inc = 0;
        let mut out = 0;
        for r in rows(&rel) {
            if s(r, "source") == id {
                out += 1;
            } else {
                inc += 1;
            }
        }
        // An entry point is called by nothing and calls something: the same
        // definition the ProcessesPanel uses (roots, not cycles).
        if inc == 0 && out > 0 {
            roots.push((id, inc, out));
        }
    }
    roots.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    roots.truncate(limit);

    let mut out_rows: Vec<Value> = Vec::new();
    for (id, _, out) in &roots {
        let mut steps = 0usize;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(id.clone());
        let mut q: VecDeque<(String, usize)> = VecDeque::new();
        q.push_back((id.clone(), 0));
        while let Some((cur, d)) = q.pop_front() {
            if d >= depth {
                continue;
            }
            let rel = call(
                &mut rt,
                path,
                "physis.object.relations",
                json!({ "id": cur, "predicate": "CALLS", "limit": 40 }),
            )?;
            let mut targets: Vec<String> = rows(&rel)
                .iter()
                .filter(|r| s(r, "source") == cur)
                .map(|r| s(r, "target").to_string())
                .collect();
            targets.sort();
            targets.dedup();
            for t in targets {
                if seen.insert(t.clone()) {
                    steps += 1;
                    q.push_back((t, d + 1));
                }
            }
        }
        out_rows.push(json!({
            "root": id, "label": short_id(id), "outgoing": out, "reachable": steps
        }));
    }
    out_rows.sort_by(|a, b| {
        b.get("reachable")
            .and_then(Value::as_u64)
            .cmp(&a.get("reachable").and_then(Value::as_u64))
    });
    let value = json!({ "count": out_rows.len(), "depth": depth, "processes": out_rows });
    if json_out {
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut text = String::new();
    let _ = writeln!(text, "entry points (depth {depth}):");
    for row in &out_rows {
        let _ = writeln!(
            text,
            "  {:>3} reachable · {}",
            row.get("reachable").and_then(Value::as_u64).unwrap_or(0),
            row.get("label").and_then(Value::as_str).unwrap_or("")
        );
    }
    Ok(text)
}

/// `physis export` — one HTML file, no server, no network.
pub fn export(
    path: &Path,
    out: &Path,
    focus: Option<String>,
    limit: usize,
    code: bool,
    mermaid: Option<&Path>,
) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let health = call(&mut rt, path, "physis.health", json!({}))?;
    let revision = health
        .pointer("/workspace/revision")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    let focus_mode = focus.is_some();
    let mut keep: BTreeMap<String, (String, String)> = BTreeMap::new(); // id -> (kind, label)
    let mut edges: BTreeSet<(String, String, String)> = BTreeSet::new();

    match focus {
        Some(id) => {
            let one = call(&mut rt, path, "physis.object.get", json!({ "id": id }))?;
            keep.insert(
                id.clone(),
                ("focus".to_string(), s(&one, "label").to_string()),
            );
            let incident = one
                .get("relations")
                .and_then(Value::as_array)
                .map(|a| a.as_slice())
                .unwrap_or(&[]);
            for rel in incident {
                let other = s(rel, "other");
                let pred = s(rel, "predicate");
                if other.is_empty() || pred.is_empty() {
                    continue;
                }
                let (src, tgt) = match s(rel, "direction") {
                    "incoming" | "in" => (other.to_string(), id.clone()),
                    _ => (id.clone(), other.to_string()),
                };
                keep.insert(other.to_string(), ("symbol".to_string(), String::new()));
                edges.insert((src, tgt, pred.to_string()));
            }
            // One batch get fills the labels (and therefore declaration kinds)
            // for every incident object; `ids` is a documented tool argument.
            let batch: Vec<String> = keep.keys().cloned().collect();
            let got = call(&mut rt, path, "physis.object.get", json!({ "ids": batch }))?;
            for o in objects(&got) {
                let oid = s(o, "id");
                if let Some(entry) = keep.get_mut(oid) {
                    *entry = (s(o, "kind").to_string(), s(o, "label").to_string());
                }
            }
            // The focus keeps its own kind (it drives the accent colour and the
            // UI's focus marker); the real declaration lives in `decl`.
            if let Some(entry) = keep.get_mut(&id) {
                let label = entry.1.clone();
                *entry = ("focus".to_string(), label);
            }
        }
        None => {
            // Package level is where file→file edges do not exist (a file's
            // IMPORTS point at symbols), so the honest default graph is the
            // package dependency graph: packages → deps with DEPENDS_ON.
            let list = call(
                &mut rt,
                path,
                "physis.object.list",
                json!({ "kind": "package", "limit": limit }),
            )?;
            for o in objects(&list) {
                keep.insert(
                    s(o, "id").to_string(),
                    ("package".to_string(), s(o, "label").to_string()),
                );
            }
            let ids: Vec<String> = keep.keys().cloned().collect();
            for id in ids {
                let rel = call(
                    &mut rt,
                    path,
                    "physis.object.relations",
                    json!({ "id": id, "predicate": "DEPENDS_ON", "limit": 40 }),
                )?;
                for r in rows(&rel) {
                    let (src, tgt, pred) = (s(r, "source"), s(r, "target"), s(r, "predicate"));
                    if src.is_empty() || tgt.is_empty() {
                        continue;
                    }
                    let tgt_kind = if tgt.starts_with("dep:") {
                        "dep"
                    } else {
                        "package"
                    };
                    keep.insert(tgt.to_string(), (tgt_kind.to_string(), short_id(tgt)));
                    edges.insert((src.to_string(), tgt.to_string(), pred.to_string()));
                }
            }
        }
    }

    // ---- deterministic ring layout, computed here (not in the browser) ----
    let ids: Vec<String> = keep.keys().cloned().collect();
    let index: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for (a, b, _) in &edges {
        if let (Some(&ia), Some(&ib)) = (index.get(a.as_str()), index.get(b.as_str())) {
            adjacency[ia].push(ib);
            adjacency[ib].push(ia);
        }
    }
    let root = (0..ids.len())
        .max_by_key(|&i| adjacency[i].len())
        .unwrap_or(0);
    let mut dist = vec![usize::MAX; ids.len()];
    // An empty keep set (no edges survived the filter) must still export: the
    // rings and positions below are no-ops on empty, only this BFS would
    // index out of bounds.
    if !ids.is_empty() {
        dist[root] = 0;
        let mut queue: VecDeque<usize> = VecDeque::new();
        queue.push_back(root);
        while let Some(u) = queue.pop_front() {
            for &v in &adjacency[u] {
                if dist[v] == usize::MAX {
                    dist[v] = dist[u] + 1;
                    queue.push_back(v);
                }
            }
        }
    }
    let mut rings: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, &d) in dist.iter().enumerate() {
        rings
            .entry(if d == usize::MAX { 4 } else { d.min(4) })
            .or_default()
            .push(i);
    }
    let mut pos = vec![(0f64, 0f64); ids.len()];
    for (ring, members) in &rings {
        let r = if *ring == 0 {
            0.0
        } else {
            190.0 * *ring as f64
        };
        for (k, &i) in members.iter().enumerate() {
            let a = if *ring == 0 {
                0.0
            } else {
                (k as f64 / members.len() as f64) * std::f64::consts::TAU + *ring as f64 * 0.6
            };
            pos[i] = (a.cos() * r, a.sin() * r);
        }
    }
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in &pos {
        minx = minx.min(*x);
        miny = miny.min(*y);
        maxx = maxx.max(*x);
        maxy = maxy.max(*y);
    }
    let pad = 80.0;
    let (w, h) = ((maxx - minx) + pad * 2.0, (maxy - miny) + pad * 2.0);
    let stroke = |pred: &str| match pred {
        "CALLS" => "#f59e0b",
        "MAY_CALL" => "#6b7280",
        "IMPORTS" => "#14b8a6",
        "DEPENDS_ON" => "#6366f1",
        "TESTS" => "#ec4899",
        _ => "#3a4656",
    };
    let mut svg = String::new();
    let _ = write!(svg, "<g id=\"g\">");
    let tx = pad - minx;
    let ty = pad - miny;
    for (a, b, p) in &edges {
        let (Some(&ia), Some(&ib)) = (index.get(a.as_str()), index.get(b.as_str())) else {
            continue;
        };
        let _ = write!(
            svg,
            "<line class=\"e\" data-p=\"{}\" data-a=\"{}\" data-b=\"{}\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\" stroke-opacity=\"{}\" stroke-width=\"{}\"{} />",
            html_escape(p),
            html_escape(a),
            html_escape(b),
            pos[ia].0,
            pos[ia].1,
            pos[ib].0,
            pos[ib].1,
            stroke(p),
            if p == "DEPENDS_ON" { 0.38 } else if p == "MAY_CALL" { 0.55 } else { 0.8 },
            if p == "CALLS" { 1.6 } else { 1.0 },
            if p == "MAY_CALL" { " stroke-dasharray=\"4 3\"" } else { "" }
        );
    }
    let mut nodes_json: Vec<Value> = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let (kind, long_label) = keep
            .get(id)
            .cloned()
            .unwrap_or_else(|| (String::new(), String::new()));
        let label = short_id(id);
        let decl = declaration_kind(&long_label);
        let colour = match kind.as_str() {
            "package" => "#6366f1",
            "file" => "#3b82f6",
            "dep" => "#6b7280",
            "focus" => "#ffb020",
            "test" => "#ec4899",
            _ => "#10b981",
        };
        let deg = adjacency[i].len() as f64;
        let r = if kind == "focus" {
            7.0
        } else {
            3.0 + deg.min(9.0) * 0.45
        };
        let _ = write!(
            svg,
            "<circle class=\"node\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{}\" fill=\"{}\" data-id=\"{}\" data-label=\"{}\" data-kind=\"{}\"><title>{}</title></circle>",
            pos[i].0,
            pos[i].1,
            r,
            colour,
            html_escape(id),
            html_escape(&label),
            html_escape(&kind),
            html_escape(&format!("{label} · {kind}"))
        );
        let dense = ids.len() > 40;
        let label_this =
            kind == "focus" || kind == "package" || adjacency[i].len() >= if dense { 8 } else { 4 };
        if label_this {
            let _ = write!(
                svg,
                "<text class=\"lbl\" data-for=\"{}\" x=\"{:.1}\" y=\"{:.1}\" fill=\"#c8d3de\" font-size=\"11\" text-anchor=\"middle\">{}</text>",
                html_escape(id),
                pos[i].0,
                pos[i].1 - 10.0,
                html_escape(&label)
            );
        }
        let mut node = json!({ "id": id, "label": label, "kind": kind, "decl": decl });
        if code && id.starts_with("symbol:") {
            let linked = crate::source_link::resolve(&rt, id);
            node["source_link"] = linked.receipt;
            if let Some(snippet) = linked.code {
                node["code"] = snippet;
            }
        }
        nodes_json.push(node);
    }
    svg.push_str("</g>");

    let payload = json!({
        "source_link_schema": if code {
            physis_ontology::Ontology::canonical().relations.remove(physis_ontology::SOURCE_LINK)
        } else { None },
        "revision": revision,
        "generated": now_rfc3339(),
        "mode": if focus_mode { "focus neighbourhood" } else { "package dependency graph" },
        "embedder": rt.embedder_status().0,
        "root": health.pointer("/workspace/root").and_then(Value::as_str).unwrap_or("."),
        "tx": tx,
        "ty": ty,
        "nodes": nodes_json,
        "edges": edges.iter().map(|(a, b, p)| json!({
            "a": a, "b": b, "p": p,
            "al": keep.get(a).map(|_| short_id(a)).unwrap_or_default(),
            "bl": keep.get(b).map(|_| short_id(b)).unwrap_or_default(),
        })).collect::<Vec<_>>(),
    });
    let html = HTML_TEMPLATE
        .replace(
            "<svg id=\"svg\" xmlns=\"http://www.w3.org/2000/svg\">",
            &format!(
                "<svg id=\"svg\" xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.0}\" height=\"{:.0}\" viewBox=\"0 0 {:.0} {:.0}\">",
                w, h, w, h
            ),
        )
        .replace("__PHYSIS_SVG__", &svg)
        // Source is data, even when it contains an HTML script terminator.
        .replace("__PHYSIS_DATA__", &payload.to_string().replace('<', "\\u003c"));
    if let Some(mpath) = mermaid {
        let mut mm = String::from("graph TD\n");
        for (i, id) in ids.iter().enumerate() {
            let _ = writeln!(mm, "  n{i}[\"{}\"]", html_escape(&short_id(id)));
        }
        for (a, b, p2) in &edges {
            if let (Some(&ia), Some(&ib)) = (index.get(a.as_str()), index.get(b.as_str())) {
                let _ = writeln!(mm, "  n{ia} -->|{p2}| n{ib}");
            }
        }
        if let Some(parent) = mpath.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(mpath, mm)?;
    }
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(out, html)?;
    Ok(format!(
        "exported {} nodes / {} edges to {} (revision {})",
        keep.len(),
        edges.len(),
        out.display(),
        &revision[..revision.len().min(8)]
    ))
}

/// Declaration keyword from an object label ("fn advance" → "fn").
fn declaration_kind(label: &str) -> String {
    let first = label.split_whitespace().next().unwrap_or("");
    match first {
        "fn" | "struct" | "trait" | "enum" | "mod" | "test" | "impl" | "type" | "const" => {
            first.to_string()
        }
        _ => String::new(),
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `physis flows` — forward CALLS chain from one symbol.
pub fn flows(path: &Path, id: &str, depth: usize, limit: usize, json_out: bool) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    seen.insert(id.to_string());
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((id.to_string(), 0));
    let mut steps: Vec<Value> = Vec::new();
    let mut truncated = false;

    while let Some((cur, d)) = queue.pop_front() {
        if d >= depth {
            continue;
        }
        let rel = call(
            &mut rt,
            path,
            "physis.object.relations",
            json!({ "id": cur, "predicate": "CALLS", "limit": 50 }),
        )?;
        let mut targets: Vec<String> = rows(&rel)
            .iter()
            .filter(|r| s(r, "source") == cur)
            .map(|r| s(r, "target").to_string())
            .collect();
        targets.sort();
        for t in targets {
            if steps.len() >= limit {
                truncated = true;
                break;
            }
            if !seen.insert(t.clone()) {
                continue;
            }
            steps.push(json!({ "depth": d + 1, "from": cur, "to": t }));
            queue.push_back((t, d + 1));
        }
    }

    let covered = steps.len();
    let gap = if truncated {
        format!(
            "TRUNCATED at {limit} steps (raise --limit); gap: uncovered reachable nodes unknown"
        )
    } else {
        "full coverage within depth/limit".to_string()
    };
    let value = json!({
        "root": id,
        "depth": depth,
        "steps": steps,
        "truncated": truncated,
        "coverage": covered,
        "gap": gap,
        "honest": true,
    });
    if json_out {
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut text = String::new();
    let _ = writeln!(text, "flow from {}\n", short_id(id));
    if steps.is_empty() {
        let _ = writeln!(text, "(no outgoing CALLS edges observed)");
    }
    for st in &steps {
        let d = st.get("depth").and_then(Value::as_u64).unwrap_or(0);
        let to = st.get("to").and_then(Value::as_str).unwrap_or("");
        let _ = writeln!(
            text,
            "{:indent$}→ {to}",
            "",
            indent = (d as usize) * 2,
            to = short_id(to)
        );
    }
    if truncated {
        let _ = writeln!(text, "\n(truncated at {limit} steps; raise --limit)");
    }
    let _ = writeln!(text, "\n[honest coverage: {covered} steps; gap: {gap}]");
    Ok(text)
}

/// `physis review` — change-review packet: structural diff + impact + tests.
pub fn review(path: &Path, from: &str, to: &str, json_out: bool, cap: usize) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let diff = call(
        &mut rt,
        path,
        "physis.diff",
        json!({ "from": from, "to": to }),
    )?;
    // `physis.diff` returns prose rows: "files: a, b, c" is the changed set.
    let files: Vec<String> = rows(&diff)
        .iter()
        .filter_map(Value::as_str)
        .find_map(|row| row.strip_prefix("files: "))
        .map(|list| {
            list.split(", ")
                .filter(|f| !f.trim().is_empty())
                .map(|f| f.trim().to_string())
                .collect()
        })
        .unwrap_or_default();

    // Review code first: a dotfile has no tests, so it must not eat the cap.
    let mut ordered = files.clone();
    ordered.sort_by_key(|f| {
        let code = [".rs", ".ts", ".tsx", ".py", ".go", ".java", ".c", ".cpp"]
            .iter()
            .any(|ext| f.ends_with(ext));
        (!code, f.clone())
    });

    let mut entries: Vec<Value> = Vec::new();
    let mut checks_missing = 0usize;
    for f in ordered.iter().take(cap) {
        let id = format!("file:{f}");
        let deps = call(
            &mut rt,
            path,
            "physis.dependencies",
            json!({ "target": id }),
        )?;
        let tests = call(&mut rt, path, "physis.tests_for", json!({ "target": id }))?;
        let dependents: Vec<String> = deps
            .get("rows")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let test_rows = tests
            .get("rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if test_rows.is_empty() {
            checks_missing += 1;
        }
        entries.push(json!({
            "file": f,
            "dependents": dependents.len(),
            "dependents_rows": dependents,
            "tests": test_rows.len(),
            "tests_rows": test_rows,
        }));
    }

    let value = json!({
        "from": from,
        "to": to,
        "changed_files": files.len(),
        "examined": entries.len(),
        "files_without_observed_tests": checks_missing,
        "entries": entries,
        "verdict": "not executed: this is a review packet. Run `physis solve` (or the project gates) to verify.",
    });
    if json_out {
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut text = String::new();
    let _ = writeln!(text, "# Review {from}..{to}\n");
    let _ = writeln!(
        text,
        "{} changed files; {} examined; {} with no observed test.\n",
        files.len(),
        entries.len(),
        checks_missing
    );
    for e in &entries {
        let _ = writeln!(
            text,
            "- `{}` — {} dependents, {} covering tests",
            e.get("file").and_then(Value::as_str).unwrap_or(""),
            e.get("dependents").and_then(Value::as_u64).unwrap_or(0),
            e.get("tests").and_then(Value::as_u64).unwrap_or(0),
        );
    }
    let _ = writeln!(
        text,
        "\nVerdict: not executed — this is a packet. `physis solve` or the project gates verify."
    );
    Ok(text)
}

/// `physis wiki` — generated markdown of the observed world.
pub fn wiki(path: &Path, out_dir: &Path, limit: usize) -> Result<String> {
    let mut rt = physis_runtime::Runtime::load(path)?;
    let health = call(&mut rt, path, "physis.health", json!({}))?;
    let revision = health
        .pointer("/workspace/revision")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let all_pkgs = call(
        &mut rt,
        path,
        "physis.object.list",
        json!({ "kind": "package", "limit": (limit * 6).max(400) }),
    )?;
    let mut pkg_names: Vec<String> = objects(&all_pkgs)
        .iter()
        .map(|o| s(o, "label").to_string())
        .collect();
    // Workspace crates have no npm scope; put them first so the wiki leads
    // with the repository's own packages instead of transitive npm deps.
    // Workspace crates first, then everything else alphabetically.
    pkg_names.sort_by_key(|n| (!n.starts_with("physis"), n.starts_with('@'), n.clone()));
    pkg_names.truncate(limit);
    let packages = json!({
        "objects": pkg_names.iter().map(|n| json!({
            "id": format!("package:{n}"), "kind": "package", "label": n
        })).collect::<Vec<_>>()
    });
    // File objects are dominated by observed build-artifact directories
    // (.autonomy-*/target), so a file listing here would be noise. The wiki
    // reports the package structure plus the world's own counts instead.
    let arch = rt.architecture();

    std::fs::create_dir_all(out_dir)?;
    // Stale pages from an earlier revision would contradict this one.
    if let Ok(rd) = std::fs::read_dir(out_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == "index.md" || name.starts_with("pkg-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let mut index = String::new();
    let _ = writeln!(index, "# World wiki\n");
    let _ = writeln!(
        index,
        "Generated from observation revision `{}` on {}.\n",
        &revision[..revision.len().min(8)],
        now_rfc3339()
    );
    let _ = writeln!(
        index,
        "## Packages ({})\n\nSelection: packages named `physis-*` first, then alphabetical.\n",
        objects(&packages).len()
    );
    for p in objects(&packages).iter().take(limit) {
        let id = s(p, "id");
        let slug = id.trim_start_matches("package:").replace(['/', '@'], "-");
        let _ = writeln!(index, "- [`{}`](pkg-{slug}.md)", s(p, "label"));
        let rel = call(
            &mut rt,
            path,
            "physis.object.relations",
            json!({ "id": id, "limit": 40 }),
        )?;
        let deps: Vec<&str> = rows(&rel)
            .iter()
            .filter(|r| s(r, "predicate") == "DEPENDS_ON")
            .map(|r| s(r, "target"))
            .collect();
        let mut page = String::new();
        let _ = writeln!(page, "# `{}`\n", s(p, "label"));
        let _ = writeln!(page, "Revision `{}`.\n", &revision[..revision.len().min(8)]);
        let _ = writeln!(page, "## Depends on ({})\n", deps.len());
        for d in &deps {
            let _ = writeln!(page, "- `{}`", d.trim_start_matches("dep:"));
        }
        std::fs::write(out_dir.join(format!("pkg-{slug}.md")), page)?;
    }
    let _ = writeln!(index, "\n## World\n");
    let _ = writeln!(index, "- modules: {}", arch.modules);
    let _ = writeln!(index, "- symbols: {}", arch.symbols);
    let _ = writeln!(index, "- tests: {}", arch.tests);
    let _ = writeln!(index, "- entities: {}", arch.entities);
    let _ = writeln!(index, "- relations: {}", arch.relations);
    std::fs::write(out_dir.join("index.md"), index)?;
    Ok(format!(
        "wiki: index + package pages in {} ({} packages, {} modules, revision {})",
        out_dir.display(),
        objects(&packages).len(),
        arch.modules,
        &revision[..revision.len().min(8)]
    ))
}

fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Date only: enough for a receipt, no chrono dependency here.
    let days = secs / 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}T00:00:00Z")
}

/// Howard Hinnant's days-from-civil, inverted. Kept tiny and dependency-free.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const HTML_TEMPLATE: &str = r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<title>physis world</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
:root{
 --void:#06060a; --deep:#0a0a10; --surface:#101018; --elevated:#16161f; --hover:#1c1c28;
 --border:#1e1e2a; --border2:#2a2a3a;
 --fg:#e4e4ed; --fg2:#8888a0; --fg3:#5a5a70;
 --accent:#ffb020; --teal:#14b8a6;
 --n-file:#3b82f6; --n-package:#6366f1; --n-symbol:#10b981; --n-dep:#6b7280; --n-test:#ec4899; --n-focus:#ffb020;
 --sans:"Outfit","Inter",system-ui,-apple-system,"Segoe UI",sans-serif;
 --mono:"JetBrains Mono","Fira Code",ui-monospace,SFMono-Regular,Menlo,monospace;
}
*{box-sizing:border-box}html,body{height:100%}
body{margin:0;background:var(--void);color:var(--fg);font:13px/1.55 var(--sans);overflow:hidden}
/* layered background: vignette + faint grid, no image assets */
body::before{content:"";position:fixed;inset:0;pointer-events:none;
 background:radial-gradient(1100px 600px at 50% -10%,rgba(255,176,32,.07),transparent 60%),
            radial-gradient(900px 500px at 85% 110%,rgba(20,184,166,.06),transparent 60%);}
body::after{content:"";position:fixed;inset:0;pointer-events:none;opacity:.25;
 background-image:linear-gradient(var(--border) 1px,transparent 1px),linear-gradient(90deg,var(--border) 1px,transparent 1px);
 background-size:64px 64px;mask-image:radial-gradient(ellipse at 50% 40%,#000 20%,transparent 75%)}
header{position:relative;z-index:5;display:flex;align-items:center;gap:14px;padding:10px 18px;
 border-bottom:1px solid var(--border);background:rgba(10,10,16,.72);backdrop-filter:blur(10px)}
header .brand{font:600 14px/1 var(--sans);letter-spacing:.16em;color:var(--accent)}
header .stats{color:var(--fg2);font:12px/1 var(--mono)}
header .chip{margin-left:auto;display:flex;gap:8px;align-items:center}
.chip span{font:11px/1 var(--mono);color:var(--fg2);border:1px solid var(--border2);
 background:var(--elevated);padding:4px 8px;border-radius:6px}
.chip b{color:var(--fg);font-weight:500}
#stage{position:absolute;inset:48px 0 0 0;display:grid;grid-template-columns:260px 1fr 360px;gap:0;transition:grid-template-columns .18s ease}
body.noleft #stage{grid-template-columns:0 1fr 360px}
body.noright #stage{grid-template-columns:260px 1fr 0}
body.noleft.noright #stage{grid-template-columns:0 1fr 0}
body.noleft #left,body.noright #right{display:none}
.railbtn{position:absolute;top:8px;z-index:7;background:rgba(22,22,31,.9);border:1px solid var(--border2);
 color:var(--fg2);border-radius:6px;font:12px/1 var(--mono);padding:4px 7px;cursor:pointer;backdrop-filter:blur(6px)}
.railbtn:hover{color:var(--accent);border-color:var(--accent)}
#tl{left:8px}#tr{right:8px}
#left,#right{background:linear-gradient(180deg,rgba(16,16,24,.92),rgba(10,10,16,.92));
 overflow:auto;padding:12px 14px;z-index:4}
#left{border-right:1px solid var(--border)}#right{border-left:1px solid var(--border)}
h3{margin:14px 0 6px;font:600 10px/1 var(--sans);letter-spacing:.16em;text-transform:uppercase;color:var(--fg3)}
h3:first-child{margin-top:2px}
.e{padding:5px 6px;border-radius:5px;color:var(--fg2);font:12px/1.4 var(--mono);cursor:pointer;
 border-bottom:1px solid rgba(30,30,42,.6);transition:background .12s ease,color .12s ease}
.e:hover{background:var(--hover);color:var(--fg)}
.e b{color:var(--fg);font-weight:500}
.k{padding:1px 5px;border:1px solid var(--border2);border-radius:4px;font:10px/1.4 var(--mono);color:var(--fg3)}
.dot{display:inline-block;width:7px;height:7px;border-radius:50%;margin-right:6px;vertical-align:middle}
#canvaswrap{position:relative;display:flex;align-items:center;justify-content:center;overflow:hidden}
svg{max-width:100%;max-height:100%;width:auto;height:auto;display:block;cursor:grab}
line{stroke-linecap:round;transition:opacity .12s ease}
circle.node{cursor:pointer;transition:opacity .12s ease,filter .12s ease}
circle.node:hover{filter:drop-shadow(0 0 6px rgba(255,176,32,.55))}
circle.sel{filter:drop-shadow(0 0 10px rgba(255,176,32,.85))}
/* floating controls, blurred like the reference UI */
#ctl{position:absolute;top:60px;left:50%;transform:translateX(-50%);display:flex;gap:10px;align-items:center;
 background:rgba(22,22,31,.86);border:1px solid var(--border2);border-radius:9px;padding:6px 10px;
 backdrop-filter:blur(10px);box-shadow:0 8px 30px rgba(0,0,0,.45);font:11px/1 var(--mono);z-index:6}
#ctl input[placeholder]{background:var(--deep);border:1px solid var(--border);color:var(--fg);
 padding:5px 8px;border-radius:6px;width:190px;font:11px/1 var(--mono)}
#ctl input[placeholder]:focus{outline:none;border-color:var(--accent)}
#ctl input[type=number]{background:var(--deep);border:1px solid var(--border);color:var(--fg);width:48px;padding:4px;border-radius:6px}
#ctl label{display:flex;gap:5px;align-items:center;color:var(--fg2);cursor:pointer}
#fab{position:absolute;left:50%;bottom:14px;transform:translateX(-50%);width:min(620px,calc(100% - 40px));
 background:rgba(16,16,24,.92);border:1px solid var(--border2);border-radius:10px;color:var(--fg);
 padding:9px 12px;font:12px/1 var(--mono);backdrop-filter:blur(10px);
 box-shadow:0 10px 40px rgba(0,0,0,.5);z-index:6}
#fab:focus{outline:none;border-color:var(--accent);box-shadow:0 0 0 3px rgba(255,176,32,.12)}
#hint{position:static;margin-top:12px;padding-top:9px;border-top:1px solid var(--border);color:var(--fg3);font:11px/1.5 var(--mono)}
pre.code{background:var(--deep);border:1px solid var(--border);border-radius:7px;padding:9px;
 overflow:auto;max-height:320px;font:11px/1.5 var(--mono);color:#c8d3de;margin:6px 0 0}
pre.code .ln{color:#3f4b5a;display:inline-block;width:3.1em;text-align:right;margin-right:8px;user-select:none}
table.res{width:100%;border-collapse:collapse;font:11px/1.5 var(--mono);margin-top:6px}
table.res td{padding:3px 5px;border-bottom:1px solid var(--border);color:var(--fg2)}
table.res td:first-child{color:var(--fg)}
tr.row{cursor:pointer}tr.row:hover td{background:var(--hover)}
button.act{background:var(--elevated);border:1px solid var(--border2);color:var(--fg);border-radius:6px;
 padding:4px 9px;font:11px/1 var(--sans);cursor:pointer;margin:6px 5px 0 0;transition:border-color .12s}
button.act:hover{border-color:var(--accent);color:var(--accent)}
a.ed{color:var(--teal);font:11px/1 var(--mono);text-decoration:none}a.ed:hover{text-decoration:underline}
.legend{display:flex;align-items:center;gap:6px;padding:4px 0;color:var(--fg2);font:11px/1.4 var(--mono)}
</style></head><body>
<header>
 <span class="brand">PHYSIS</span>
 <span class="stats" id="meta"></span>
 <span class="chip"><span>revision <b id="rev">—</b></span><span>embedder <b id="emb">—</b></span></span>
</header>
<div id="stage">
 <button class="railbtn" id="tl" title="collapse files panel">⟨</button>
 <aside id="left">
  <h3>files</h3><div id="files"></div>
  <h3>legend</h3>
  <div class="legend"><span class="dot" style="background:#f59e0b"></span>CALLS · definite</div>
  <div class="legend"><span class="dot" style="background:#6b7280"></span>MAY_CALL · conditional (dashed)</div>
  <div class="legend"><span class="dot" style="background:#14b8a6"></span>IMPORTS</div>
  <div class="legend"><span class="dot" style="background:#6366f1"></span>DEPENDS_ON</div>
  <div class="legend"><span class="dot" style="background:#3a4656"></span>DEFINES · OWNED_BY</div>
  <h3>nodes</h3>
  <div class="legend"><span class="dot" style="background:#10b981"></span>symbol</div>
  <div class="legend"><span class="dot" style="background:#6366f1"></span>package</div>
  <div class="legend"><span class="dot" style="background:#3b82f6"></span>file</div>
  <div class="legend"><span class="dot" style="background:#ffb020"></span>focus</div>
 <div id="hint">drag · wheel zoom · hover neighbours · click to inspect · / focuses query</div>
 </aside>
 <div id="canvaswrap"><svg id="svg" xmlns="http://www.w3.org/2000/svg">__PHYSIS_SVG__</svg></div>
 <aside id="right"><h3>selection</h3><div id="sel" class="e">click a node</div></aside>
 <button class="railbtn" id="tr" title="collapse inspector">⟩</button>
</div>
<div id="ctl">
 <input id="q" placeholder="search nodes…" autocomplete="off">
 <label>depth <input id="depth" type="number" min="0" max="6" value="0"></label>
 <label><input type="checkbox" data-p="CALLS" checked> CALLS</label>
 <label><input type="checkbox" data-p="MAY_CALL" checked> MAY_CALL</label>
 <label><input type="checkbox" data-p="OTHER" checked> other</label>
</div>
<input id="fab" placeholder="query: calls NAME · imports NAME · deps NAME · flows NAME depth 3 · find TEXT" autocomplete="off">
<script>
const DATA=__PHYSIS_DATA__;
document.getElementById("meta").textContent =
  `${DATA.nodes.length} nodes · ${DATA.edges.length} edges · ${DATA.mode}`;
document.getElementById("rev").textContent = (DATA.revision||"").slice(0,8);
document.getElementById("emb").textContent = DATA.embedder||"none";
const svg=document.getElementById("svg"),side=document.getElementById("sel");
// panel collapse state persists per browser (GitNexus-style rail toggles)
try{if(localStorage.getItem("physis.left")==="0")document.body.classList.add("noleft");
 if(localStorage.getItem("physis.right")==="0")document.body.classList.add("noright")}catch(e){}
function toggleRail(sideName){
 const cls=sideName==="left"?"noleft":"noright";
 document.body.classList.toggle(cls);
 try{localStorage.setItem("physis."+sideName,document.body.classList.contains(cls)?"0":"1")}catch(e){}}
document.getElementById("tl").addEventListener("click",()=>toggleRail("left"));
document.getElementById("tr").addEventListener("click",()=>toggleRail("right"));
const N=DATA.nodes;let sel=null;
let view={x:DATA.tx||0,y:DATA.ty||0,z:1},g=document.getElementById("g");
function apply(){g.setAttribute("transform",`translate(${view.x} ${view.y}) scale(${view.z})`)}
let drag=null;
svg.addEventListener("mousedown",e=>{drag={x:e.clientX,y:e.clientY,m:0}});
addEventListener("mousemove",e=>{if(!drag)return;view.x+=e.clientX-drag.x;view.y+=e.clientY-drag.y;drag.x=e.clientX;drag.y=e.clientY;drag.m++;apply()});
addEventListener("mouseup",()=>{drag=null});
svg.addEventListener("wheel",e=>{e.preventDefault();const f=e.deltaY<0?1.12:0.89,px=e.offsetX,py=e.offsetY;
 const nx=px-(px-view.x)*f,ny=py-(py-view.y)*f;view.x=nx;view.y=ny;view.z=Math.max(.3,Math.min(4,view.z*f));apply()},{passive:false});
const incidents=new Map();
for(const e of DATA.edges){if(!incidents.has(e.a))incidents.set(e.a,[]);if(!incidents.has(e.b))incidents.set(e.b,[]);
 incidents.get(e.a).push(e.b);incidents.get(e.b).push(e.a)}
function escHtml(v){return String(v).replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;")}
function hoverNeighbours(id){
 const set=id?new Set(incidents.get(id)||[]):null;
 for(const c of svg.querySelectorAll("circle.node")){
  if(!set){c.style.opacity="";continue}
  c.style.opacity=(set.has(c.dataset.id)||c.dataset.id===id)?"1":"0.18"}
 for(const l of svg.querySelectorAll("line.e")){
  if(!set){l.style.opacity="";continue}
  const on=set.has(l.dataset.a)&&set.has(l.dataset.b);
  l.style.opacity=on?"1":"0.10"}
}
function selectNode(id){
 const rec=N.find(x=>x.id===id);if(!rec){side.innerHTML="click a node";sel=null;return}
 sel=N.indexOf(rec);
 for(const c of svg.querySelectorAll("circle.node")){c.classList.toggle("sel",c.dataset.id===id)}
 const out=DATA.edges.filter(x=>x.a===id),inn=DATA.edges.filter(x=>x.b===id);
 let html=`<h3>selected</h3><div class="e"><b>${escHtml(rec.label)}</b><br><span class="k">${escHtml(rec.kind)}</span></div>`;
 html+=`<div><button class="act" data-blast="1">blast radius (2 hops)</button><button class="act" data-clear="1">clear</button></div>`;
 html+=`<h3>out (${out.length})</h3>`+out.slice(0,20).map(x=>`<div class="e" data-target="${escHtml(x.b)}"><b>${escHtml(x.p)}</b> → ${escHtml(x.bl)}</div>`).join("");
 html+=`<h3>in (${inn.length})</h3>`+inn.slice(0,20).map(x=>`<div class="e" data-target="${escHtml(x.a)}">${escHtml(x.al)} <b>${escHtml(x.p)}</b></div>`).join("");
 if(rec.code){
  const start=parseInt((rec.code.range||"0-").split("-")[0],10)||0;
  const body=rec.code.text.split("\n").map((ln,i)=>`<span class="ln">${start+i}</span>${escHtml(ln)}`).join("\n");
  const file=(DATA.root||".")+"/"+rec.id.replace(/^symbol:/,"").split("::")[0];
  html+=`<h3>source ${escHtml(rec.code.range||"")} <a class="ed" href="vscode://file${file}:${start}">open in editor</a></h3><pre class="code">${body}</pre>`;
 }
 side.innerHTML=html;
}
svg.addEventListener("click",e=>{const n=e.target.closest("circle.node");if(!n)return;selectNode(n.dataset.id)});
svg.addEventListener("mouseover",e=>{const n=e.target.closest("circle.node");if(n)hoverNeighbours(n.dataset.id)});
svg.addEventListener("mouseout",e=>{if(e.target.closest("circle.node"))hoverNeighbours(null)});
side.addEventListener("click",e=>{
 if(e.target.closest("[data-blast]")){blast();return}
 if(e.target.closest("[data-clear]")){clearMarks();return}
 const r=e.target.closest("[data-target]");if(r)selectNode(r.dataset.target);
});
function clearMarks(){for(const c of svg.querySelectorAll("circle.node")){c.removeAttribute("stroke");c.removeAttribute("stroke-opacity");c.removeAttribute("stroke-width");c.style.opacity=""}
 for(const l of svg.querySelectorAll("line.e"))l.style.opacity=""}
function neighboursOf(start,hops){
 const seen=new Set([start]),q=[[start,0]];
 while(q.length){const [u,d]=q.shift();if(d>=hops)continue;
  for(const v of incidents.get(u)||[]){if(!seen.has(v)){seen.add(v);q.push([v,d+1])}}}
 return seen}
function blast(){
 if(sel===null)return;
 const set=neighboursOf(N[sel].id,2);
 for(const c of svg.querySelectorAll("circle.node")){
  const inSet=set.has(c.dataset.id);
  c.setAttribute("stroke",inSet?"#e5484d":"#ffb020");
  c.setAttribute("stroke-opacity",inSet?"1":"0.15");
  c.setAttribute("stroke-width",inSet?"2":"1");
  c.style.opacity=inSet?"1":"0.15"}
}
const qEl=document.getElementById("q"),depthEl=document.getElementById("depth");
const boxes=[...document.querySelectorAll("#ctl input[data-p]")];
function edgeVisible(p){const b=boxes.find(x=>x.dataset.p===p)||boxes.find(x=>x.dataset.p==="OTHER");
 return b?b.checked:true}
function hopsFrom(root,max){const d=new Map([[root,0]]),q=[root];
 while(q.length){const u=q.shift();if(d.get(u)>=max)continue;
  for(const v of incidents.get(u)||[]){if(!d.has(v)){d.set(v,d.get(u)+1);q.push(v)}}}
 return d}
function refresh(){
 const term=qEl.value.trim().toLowerCase(),max=parseInt(depthEl.value||"0",10)||0;
 const root=sel!==null?N[sel].id:null,dist=(root&&max>0)?hopsFrom(root,max):null;
 for(const el of svg.querySelectorAll("line.e")){
  const show=edgeVisible(el.dataset.p);let inDepth=true;
  if(dist){const a=el.dataset.a,b=el.dataset.b;inDepth=(a&&dist.has(a))||(b&&dist.has(b))}
  el.style.display=(show&&inDepth)?"":"none"}
 for(const n of N){
  const c=svg.querySelector('circle.node[data-id="'+CSS.escape(n.id)+'"]');if(!c)continue;
  const inDepth=!dist||dist.has(n.id);
  const match=!term||n.id.toLowerCase().includes(term)||n.label.toLowerCase().includes(term);
  c.style.display=inDepth?"":"none";c.style.opacity=(inDepth&&match)?1:0.12}
 for(const t of svg.querySelectorAll("text.lbl")){
  const id=t.dataset.for,node=N.find(x=>x.id===id);
  const inDepth=!dist||dist.has(id);
  const match=!term||(node&&(node.id.toLowerCase().includes(term)||node.label.toLowerCase().includes(term)));
  t.style.display=(inDepth&&match)?"":"none"}
}
function filesPanel(){
 const groups=new Map();
 for(const n of N){const p=n.id.replace(/^(symbol|file|package|dep):/,"").split("::")[0];
  if(!groups.has(p))groups.set(p,[]);groups.get(p).push(n)}
 const top=[...groups.entries()].sort((a,b)=>b[1].length-a[1].length).slice(0,13);
 return top.map(([p,ns])=>`<div class="e" data-target="${escHtml(ns[0].id)}">${escHtml(p)} <span class="k">${ns.length}</span></div>`).join("")}
document.getElementById("files").innerHTML=filesPanel();
document.getElementById("files").addEventListener("click",e=>{const r=e.target.closest("[data-target]");if(r)selectNode(r.dataset.target)});
// Cypher-subset backup over the embedded graph. Same grammar as the CLI's
// `physis cypher` (off by default there; here it is a query-bar prefix, and it
// answers only from the graph already on the page).
function cypherRun(qtext){
 const q=qtext.trim();
 const retIdx=q.toLowerCase().lastIndexOf(" return ");
 if(retIdx<0)return `<h3>cypher</h3><div class="e">expected MATCH … RETURN …</div>`;
 let pattern=q.slice(0,retIdx).replace(/^cypher\s+/i,"").replace(/^MATCH\s+/i,"").trim();
 const tail=q.slice(retIdx+8).trim();
 const limAt=tail.toLowerCase().lastIndexOf(" limit ");
 const limit=limAt>=0?Math.min(parseInt(tail.slice(limAt+7),10)||50,200):50;
 const proj=(limAt>=0?tail.slice(0,limAt):tail).split(",").map(x=>x.trim());
 let where=null;const wAt=pattern.toLowerCase().lastIndexOf(" where ");
 if(wAt>=0){where=pattern.slice(wAt+7).trim();pattern=pattern.slice(0,wAt).trim()}
 const kindOf=(lbl,kind,decl)=>{
  if(!lbl)return true;
  const k=lbl.toLowerCase();
  if(k==="function"||k==="method")return kind==="symbol"&&decl==="fn";
  if(k==="class"||k==="struct")return kind==="symbol"&&decl==="struct";
  if(k==="interface"||k==="trait")return kind==="symbol"&&decl==="trait";
  if(k==="enum")return kind==="symbol"&&decl==="enum";
  if(k==="test")return kind==="symbol"&&decl==="test";
  if(k==="file")return kind==="file";
  if(k==="package")return kind==="package";
  if(k==="symbol")return kind==="symbol";
  return false};
 const cond=(obj,vn)=>{
  if(!where)return true;
  return where.split(/\s+and\s+/i).every(part=>{
   const m=part.trim().match(/^(\w+)\.(\w+)\s*(contains|=)\s*"([^"]*)"$/i);
   if(!m)return true;
   if(m[1]!==vn)return true;
   const f=m[2].toLowerCase(),v=m[4].toLowerCase();
   const val=f==="id"?obj.id:(f==="name"||f==="label")?obj.label:(f==="kind"?obj.kind:"");
   return m[3].toLowerCase()==="contains"?String(val).toLowerCase().includes(v):String(val).toLowerCase()===v});
 };
 const rows=[];
 const edgeM=pattern.match(/^\(\s*(\w+)\s*(?::\s*(\w+))?\s*\)-\[\s*\w*\s*(?::\s*(\w+))?\s*\]->\(\s*(\w+)\s*(?::\s*(\w+))?\s*\)$/);
 if(edgeM){
  const [,va,ka,pred,vb,kb]=edgeM;
  for(const e of DATA.edges){
   if(pred&&e.p!==pred)continue;
   const A=N.find(n=>n.id===e.a),B=N.find(n=>n.id===e.b);
   if(!A||!B)continue;
   if(!kindOf(ka,A.kind,A.decl)||!kindOf(kb,B.kind,B.decl))continue;
   if(!cond(A,va)||!cond(B,vb))continue;
   rows.push(proj.map(p=>{const[v,f]=p.split(".");const o=v===va?A:B;return f==="id"?o.id:(f==="name"||f==="label")?o.label:o.kind}).join(" | "));
   if(rows.length>=limit)break}
 }else{
  const nm=pattern.match(/^\(\s*(\w+)\s*(?::\s*(\w+))?\s*\)$/);
  if(!nm)return `<h3>cypher</h3><div class="e">unsupported pattern</div>`;
  const [,v,k]=nm;
  for(const n of N){
   if(!kindOf(k,n.kind,n.decl)||!cond(n,v))continue;
   rows.push(proj.map(p=>{const[vv,f]=p.split(".");return f==="id"?n.id:(f==="name"||f==="label")?n.label:n.kind}).join(" | "));
   if(rows.length>=limit)break}
 }
 return `<h3>cypher (${rows.length})</h3>`+(rows.length?`<table class="res">`+rows.map(r=>`<tr class="row"><td>${escHtml(r)}</td></tr>`).join("")+`</table>`:`<div class="e">(no rows)</div>`)}

function runQuery(text){
 if(/^cypher\s/i.test(text.trim()))return cypherRun(text);
 const m=text.trim().match(/^(calls|imports|deps|flows|find)\s+(.+?)(?:\s+depth\s+(\d+))?$/i);
 if(!m)return `<h3>query</h3><div class="e">patterns: calls NAME · imports NAME · deps NAME · flows NAME [depth N] · find TEXT</div>`
 const kind=m[1].toLowerCase(),term=m[2].trim().toLowerCase(),depth=parseInt(m[3]||"3",10);
 if(kind==="find"){
  const hits=N.filter(n=>n.id.toLowerCase().includes(term)||n.label.toLowerCase().includes(term)).slice(0,40);
  return `<h3>find ${escHtml(m[2])} (${hits.length})</h3>`+hits.map(n=>`<div class="e" data-target="${escHtml(n.id)}"><b>${escHtml(n.label)}</b> <span class="k">${escHtml(n.kind)}</span></div>`).join("")}
 const pred={calls:"CALLS",imports:"IMPORTS",deps:"DEPENDS_ON"}[kind];
 if(pred){
  const rows=DATA.edges.filter(e=>e.p===pred&&(e.al.toLowerCase().includes(term)||e.bl.toLowerCase().includes(term)||e.a.toLowerCase().includes(term)||e.b.toLowerCase().includes(term))).slice(0,60);
  return `<h3>${kind} ${escHtml(m[2])} (${rows.length})</h3><table class="res">`+
   rows.map(e=>`<tr class="row" data-target="${escHtml(e.a)}"><td>${escHtml(e.al)}</td><td>${escHtml(e.p)}</td><td>${escHtml(e.bl)}</td></tr>`).join("")+`</table>`}
 const start=N.find(n=>n.label.toLowerCase().includes(term)||n.id.toLowerCase().includes(term));
 if(!start)return `<h3>flows ${escHtml(m[2])}</h3><div class="e">no node matches</div>`;
 const seen=new Set([start.id]),q=[[start.id,0]],rows=[];
 while(q.length){const [u,d]=q.shift();if(d>=depth)continue;
  for(const e of DATA.edges){if(e.a!==u||e.p!=="CALLS")continue;
   if(seen.has(e.b))continue;seen.add(e.b);rows.push([d+1,e.bl,start.id]);
   q.push([e.b,d+1])}}
 return `<h3>flows from ${escHtml(start.label)} (${rows.length})</h3>`+
  rows.map(r=>`<div class="e" data-target="${escHtml(r[2])}">${"&nbsp;&nbsp;".repeat(r[0])}→ ${escHtml(r[1])}</div>`).join("")}
const fab=document.getElementById("fab");
fab.addEventListener("keydown",e=>{
 if(e.key!=="Enter")return;
 side.innerHTML=runQuery(fab.value);});
addEventListener("keydown",e=>{
 if(e.key==="/"&&document.activeElement!==fab){e.preventDefault();fab.focus()}
 if(e.key==="Escape"){fab.value="";clearMarks();refresh()}});
qEl.addEventListener("input",refresh);
depthEl.addEventListener("change",refresh);
boxes.forEach(b=>b.addEventListener("change",refresh));
apply();refresh();
// Headless self-check (#selftest-pick): proves the engines ran, no browser driver.
if(location.hash.includes("selftest")){
 qEl.value="generation";qEl.dispatchEvent(new Event("input"));
 const m=[...svg.querySelectorAll("circle.node")].filter(c=>parseFloat(c.style.opacity||1)>0.5).length;
 sel=0;depthEl.value="2";depthEl.dispatchEvent(new Event("change"));
 const d=[...svg.querySelectorAll("circle.node")].filter(c=>c.style.display!=="none").length;
 document.title="MATCHES="+m+" DEPTH2="+d+" TOTAL="+DATA.nodes.length;
 if(location.hash.includes("pick")){
  const t=svg.querySelector('circle.node[data-kind="focus"]')||svg.querySelector("circle.node");
  t.dispatchEvent(new MouseEvent("click",{bubbles:true}));
  document.title+=" PANE="+(side.querySelector("pre.code")?"code":"none");
  const out=runQuery("calls advance");
  const rows=(out.match(/<tr class="row"/g)||[]).length;
  blast();
  const marked=[...svg.querySelectorAll("circle.node")].filter(c=>c.getAttribute("stroke")==="#e5484d").length;
  const cy=cypherRun('cypher MATCH (n:Function) WHERE n.name CONTAINS "advance" RETURN n.name LIMIT 3');
  const crows=(cy.match(/<tr class="row"/g)||[]).length;
  document.title+=" QROWS="+rows+" CROWS="+crows+" BLAST="+marked;}}
</script></body></html>"##;
