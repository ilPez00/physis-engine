//! Root-scoped source correspondence. Index freshness remains explicitly unknown.
use std::io::Read;
use std::path::{Component, Path};
use std::time::Duration;

use physis_runtime::Runtime;
use physis_search::explore::{file_freshness, Freshness};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) struct SourceLink {
    pub receipt: Value,
    pub code: Option<Value>,
}

impl SourceLink {
    fn gap(status: &str, reason: &str) -> Self {
        Self {
            receipt: json!({"status": status, "reason": reason}),
            code: None,
        }
    }
}

#[derive(Deserialize)]
struct Reply {
    match_count: usize,
    #[serde(default)]
    matches: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    id: String,
    file: String,
    qualified_name: String,
    start_line: usize,
    end_line: usize,
    signature: String,
    body: String,
}

pub(crate) fn resolve(rt: &Runtime, id: &str) -> SourceLink {
    let Some(qualified) = id.strip_prefix("symbol:") else {
        return SourceLink::gap("unsupported", "expected a symbol id");
    };
    let Some((file, name)) = qualified.split_once("::") else {
        return SourceLink::gap("unsupported", "symbol has no file-qualified name");
    };
    if file.is_empty()
        || !Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return SourceLink::gap(
            "unsafe_path",
            "source path must stay inside the selected root",
        );
    }
    if !rt.snap.entities.contains_key(id) {
        return SourceLink::gap("missing", "symbol is not observed in this world");
    }
    let Ok(root) = rt.tree.canonicalize() else {
        return SourceLink::gap("unavailable", "workspace root cannot be resolved");
    };
    let Some(root_arg) = root.to_str() else {
        return SourceLink::gap(
            "unsupported",
            "tokensave project argument requires a UTF-8 root",
        );
    };
    let Ok(path) = root.join(file).canonicalize() else {
        return SourceLink::gap("stale", "source file is missing");
    };
    if !path.starts_with(&root) {
        return SourceLink::gap("unsafe_path", "source symlink leaves the selected root");
    }
    // Reuse the bounded runner: 5 seconds and 8 KiB per output stream.
    // JSON avoids tokensave's @file expansion on ordinary argument values.
    let args = json!({"symbol": qualified, "format": "json"}).to_string();
    let argv = [
        "tokensave",
        "tool",
        "body",
        "--args",
        &args,
        "--project",
        root_arg,
    ]
    .map(String::from);
    let output = match physis_exec::mirrord::run_bounded(&argv, Duration::from_secs(5)) {
        Ok(out) if !out.timed_out && out.exit_code == Some(0) => out,
        _ => {
            return SourceLink::gap(
                "unavailable",
                "tokensave failed, timed out, or is not installed",
            )
        }
    };
    let reply: Reply = match serde_json::from_str(&output.stdout) {
        Ok(reply) => reply,
        Err(_) => {
            return SourceLink::gap(
                "invalid_response",
                "tokensave JSON is invalid or exceeds the capture limit",
            )
        }
    };
    if reply.match_count == 0 && reply.matches.is_empty() {
        return SourceLink::gap(
            "missing",
            "no tokensave definition matched the qualified identity",
        );
    }
    if reply.match_count > 1 {
        return SourceLink::gap(
            "ambiguous",
            "multiple definitions matched; no first-match fallback",
        );
    }
    if reply.match_count != 1 || reply.matches.len() != 1 {
        return SourceLink::gap(
            "invalid_response",
            "candidate count does not match the response",
        );
    }
    let candidate = &reply.matches[0];
    if candidate.file != file || candidate.qualified_name != qualified || candidate.id.is_empty() {
        return SourceLink::gap(
            "identity_mismatch",
            "candidate is not the requested file-qualified symbol",
        );
    }
    let mut bytes = Vec::new();
    if std::fs::File::open(&path)
        .and_then(|f| f.take(200_001).read_to_end(&mut bytes))
        .is_err()
    {
        return SourceLink::gap("stale", "source cannot be read");
    }
    if bytes.len() > 200_000 {
        return SourceLink::gap(
            "unsupported",
            "source exceeds the 200000-byte verification limit",
        );
    }
    let file_id = format!("file:{file}");
    let observed = rt
        .snap
        .observations
        .iter()
        .rev()
        .find(|o| o.source.0 == "fs" && o.subject == file_id)
        .map(|o| o.body.as_str());
    let (freshness, hash) = file_freshness(file, observed, Some(&bytes));
    if freshness != Freshness::Fresh || !hash.starts_with("fnv:") {
        return SourceLink::gap(
            "stale",
            "current file must match an observed content fingerprint",
        );
    }
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return SourceLink::gap("unsupported", "source is not UTF-8");
    };
    let Some(span) = physis_discover::symbol_span(file, source, name) else {
        return SourceLink::gap(
            "unsupported",
            "parser cannot locate this definition exactly",
        );
    };
    let definition = &source[span.start..span.end];
    let end_line = span.lineno + definition.lines().count().saturating_sub(1);
    if candidate.start_line != span.lineno
        || candidate.end_line != end_line
        || candidate.body.trim_end() != definition.trim_end()
        || candidate.signature.is_empty()
        || !definition.contains(&candidate.signature)
    {
        return SourceLink::gap(
            "stale",
            "indexed range, signature or body disagrees with the current parsed definition",
        );
    }
    let text = definition.lines().take(60).collect::<Vec<_>>().join("\n");
    SourceLink {
        receipt: json!({"status":"verified", "predicate":physis_ontology::SOURCE_LINK,
            "from":id, "to":candidate.id, "root":root, "file":file,
            "qualified_name":qualified, "start_line":span.lineno, "end_line":end_line,
            "source_fingerprint":hash, "index_freshness":"unknown",
            "evidence":"observed content fingerprint and current parser span match"}),
        code: Some(
            json!({"spec":format!("file: {file}:{}-{end_line}: {name}", span.lineno),
            "range":format!("{}-{end_line}", span.lineno), "text":text,
            "truncated":definition.lines().count() > 60}),
        ),
    }
}
