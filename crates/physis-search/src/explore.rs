//! S14 one-shot context: `explore` composes existing retrieval legs, the
//! world graph, impact relations, the context compiler's receipts, and
//! freshness checks into ONE bounded packet. No second graph, no second
//! compiler, no second cache — orchestration over capabilities that already
//! exist, so an agent call chain (search → read → callers → impact → reread)
//! becomes a single call.

use physis_discover::content_fingerprint;
use physis_query::budget::count_tokens;
use physis_query::{Entity, QueryEngine, Snapshot};

use crate::context::{
    anchor_candidate, compile_context_with, CompileConfig, CompiledContext, ContextCandidate,
    Reason,
};

/// Freshness of one source object. The check performed is documented, not
/// implied: FRESH means the current bytes hash to the observed fingerprint
/// when the observation carries one, else match on byte size (size-gated).
/// STALE means reality demonstrably changed (different hash/size, or gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Freshness {
    Fresh,
    Stale,
    Truncated,
    Unobserved,
}

impl Freshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Freshness::Fresh => "FRESH",
            Freshness::Stale => "STALE",
            Freshness::Truncated => "TRUNCATED",
            Freshness::Unobserved => "UNOBSERVED",
        }
    }
}

/// One verbatim source fragment with its freshness receipt.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExploreSource {
    pub id: String,
    pub bytes: usize,
    pub hash: String,
    pub freshness: Freshness,
    pub truncated: bool,
    pub text: String,
    /// One-based starting line of this verbatim source fragment.
    pub start_line: usize,
}

/// Callers/dependents/tests around the focus, reusing engine relations.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ExploreImpact {
    pub target: String,
    pub used_by: Vec<String>,
    pub depends_on: Vec<String>,
    pub related_tests: Vec<String>,
}

/// One bounded answer packet. Sections with no evidence are empty, never
/// fabricated.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExplorePacket {
    pub query: String,
    pub focus: Option<String>,
    pub orientation: Vec<String>,
    pub orientation_total: usize,
    pub sources: Vec<ExploreSource>,
    pub flow: Vec<String>,
    pub impact: ExploreImpact,
    pub receipts: Vec<String>,
    pub receipts_total: usize,
    pub world_revision: Option<String>,
    pub fresh: usize,
    pub stale: usize,
    pub truncated: usize,
    pub unobserved: usize,
    pub budget: usize,
    pub used: usize,
    pub truncated_packet: bool,
}

/// Whether a source line declares `name`.
///
/// This is a plausibility check on an observed line hint, not name
/// resolution: the caller uses it to decide whether to trust a stored line
/// number before quoting that line as the declaration. It deliberately
/// recognises the declaration forms of every language `physis-discover`
/// parses, because a check that only understood `fn name(` would reject every
/// TypeScript and Python hint and silently drop the source fragment.
fn declares(line: &str, name: &str) -> bool {
    let mut line = line.trim_start_matches([' ', '\t']);
    // Strip the modifiers a declaration may carry in front of its keyword.
    // Looped, because `export default function` and `pub(crate) fn` are two
    // layers, and the order is not fixed.
    loop {
        let before = line;
        // `pub(in crate::x)` first: it closes with a paren, not a space, so it
        // must be consumed whole before the plain-keyword pass can chew the
        // `pub(in ` prefix and leave `crate::x) fn f(` behind.
        if let Some(rest) = line.strip_prefix("pub(in ") {
            if let Some(close) = rest.find(')') {
                line = rest[close + 1..].trim_start();
            }
        }
        for kw in [
            // Longest first: `export ` would otherwise match the prefix of
            // `export default ` and leave a bare `default` behind.
            "export default ",
            "export ",
            "pub(crate) ",
            "pub(super) ",
            "pub ",
            "declare ",
            "async ",
            "static ",
            "default ",
        ] {
            if let Some(rest) = line.strip_prefix(kw) {
                line = rest.trim_start();
            }
        }
        if line == before {
            return checked(line, name);
        }
    }
}

/// The keyword match, once modifiers are gone.
fn checked(line: &str, name: &str) -> bool {
    let after = |kw: &str| {
        line.strip_prefix(kw)
            .map(|r| r.trim_start().starts_with(name))
            .unwrap_or(false)
    };
    // Rust (`struct`/`trait` were missing: a "where is `Excludes`" query
    // anchored on the struct still fell back to a heuristic window)
    after("fn ")
        || after("struct ")
        || after("trait ")
        // TypeScript / JavaScript
        || after("function ")
        || after("class ")
        || after("interface ")
        || after("type ")
        || after("enum ")
        || after("const ")
        || after("let ")
        || after("var ")
        // Python
        || after("def ")
        || after("class ") && line.trim_end().ends_with(&format!("{name}:"))
}

/// Find an indexed function's current declaration line in `rel`.
///
/// The stored line number is a hint, not proof: it can go stale if the file
/// changed without being re-observed, so the line it points at is re-checked
/// against the actual source text before it is quoted as a declaration.
fn symbol_line(snap: &Snapshot, id: &str, rel: &str, text: &str) -> Option<usize> {
    let symbol = snap.original_id(id).strip_prefix("symbol:")?;
    let (path, name) = symbol.rsplit_once("::")?;
    if path != rel {
        return None;
    }
    let declaration = |line: &str| declares(line, name);
    let observed = snap
        .observations
        .iter()
        .rev()
        // Any parsed language, not just Rust: the hint lives on the definition
        // observation, whatever grammar produced it.
        .filter(|o| physis_query::ingest::is_code_source(&o.source.0))
        .find(|o| physis_query::ingest::rust_symbol_id(&o.subject).as_deref() == Some(symbol));
    let hint = observed
        .and_then(|o| o.subject.split_once('#'))
        .and_then(|(_, item)| item.split_once(':'))
        .and_then(|(line, _)| line.parse::<usize>().ok());
    if let Some(line) = hint.filter(|line| *line > 0) {
        if text.lines().nth(line - 1).is_some_and(declaration) {
            return Some(line);
        }
    }
    text.lines().position(declaration).map(|line| line + 1)
}

/// One-based end line (inclusive) of the declaration block that
/// opens at line `start`, bounded by `max_lines`. `None` when no
/// boundary appears within the bound, so the caller falls back to
/// the byte cap. Brace/bracket/paren depth is tracked so a nested
/// body stays inside its parent; a declaration that never opens a
/// block ends at its terminating `;`. Depth is a heuristic over the
/// raw text: delimiters inside comments or strings can stop it too early
/// or keep it open too long. Rust callers prefer parser spans and mark this
/// fallback uncertain when parsing does not identify the declaration.
fn block_end_line(lines: &[&str], start: usize, max_lines: usize) -> Option<usize> {
    let end = (start + max_lines).min(lines.len());
    let mut depth: i64 = 0;
    let mut opened = false;
    for (i, line) in lines[start..end].iter().enumerate() {
        for ch in line.chars() {
            match ch {
                '{' | '(' | '[' => {
                    depth += 1;
                    opened = true;
                }
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
        }
        if opened && depth <= 0 {
            return Some(start + i + 1);
        }
        if !opened && line.trim_end().ends_with(';') {
            return Some(start + i + 1);
        }
    }
    None
}

/// Words that carry no retrieval signal in a question. A window chosen by
/// "where" or "defined" would be a window chosen by prose.
const QUERY_STOPWORDS: &[&str] = &[
    "where",
    "which",
    "what",
    "when",
    "why",
    "how",
    "does",
    "doesn",
    "defined",
    "definition",
    "implemented",
    "implement",
    "located",
    "find",
    "show",
    "tell",
    "the",
    "and",
    "for",
    "with",
    "from",
    "that",
    "this",
    "are",
    "was",
    "were",
    "into",
    "over",
    "than",
    "then",
    "not",
    "but",
    "all",
    "any",
    "its",
    // Packet vocabulary: an entity kind or a header field is not what the
    // reader asked about, and matching it picks a window full of headers.
    "file",
    "files",
    "symbol",
    "symbols",
    "package",
    "document",
    "bytes",
    "hash",
];

/// One-based line where the best query-matching window begins, or `None` when
/// the query's terms appear nowhere in the text.
///
/// This is the file-anchored half of D1: a candidate with no symbol anchor has
/// no declared location inside the file, and shipping the prefix instead meant
/// the packet answered "where is `collect_calls`" by pasting lines 1–120 of a
/// file whose definition is at line 813 (measured: D0 arm A, 2026-12-07). The
/// window is scored by how many distinct query terms it contains; ties go to
/// the earliest line, so the packet is deterministic for a given text and
/// query.
fn matched_window_start(text: &str, query: &str, window: usize) -> Option<usize> {
    let terms = query_terms(query);
    if terms.is_empty() || window == 0 {
        return None;
    }
    let lower: Vec<String> = text.lines().map(str::to_lowercase).collect();
    if lower.is_empty() {
        return None;
    }
    // Per-term prefix counts: a window contains a term iff its count rises
    // across the window, which keeps the scan O(lines × terms) rather than
    // re-reading every line of every window.
    let prefixes: Vec<Vec<usize>> = terms
        .iter()
        .map(|term| {
            let mut acc = Vec::with_capacity(lower.len() + 1);
            acc.push(0usize);
            for line in &lower {
                let hit = usize::from(line.contains(term.as_str()));
                acc.push(acc.last().copied().unwrap_or(0) + hit);
            }
            acc
        })
        .collect();
    let mut best = (0usize, 0usize);
    for start in 0..lower.len() {
        let end = (start + window).min(lower.len());
        let score = prefixes.iter().filter(|p| p[end] > p[start]).count();
        if score > best.0 {
            best = (score, start);
        }
    }
    (best.0 > 0).then_some(best.1 + 1)
}

/// The query's low-signal words removed, `_`-joined identifiers kept whole.
fn query_terms(query: &str) -> Vec<String> {
    // An id is not prose: `file:src/a.rs` must not be searched for "file".
    let query = query.trim();
    let query = ["file:", "symbol:", "package:", "dep:", "document:", "test:"]
        .iter()
        .find_map(|p| query.strip_prefix(p))
        .unwrap_or(query);
    let mut terms: Vec<String> = query
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map(|t| t.trim_matches('_').to_lowercase())
        .filter(|t| t.len() >= 4 && !QUERY_STOPWORDS.contains(&t.as_str()))
        .collect();
    terms.sort();
    terms.dedup();
    terms
}

/// Knobs for one explore call. Defaults are conservative; the packet stays
/// bounded no matter what.
#[derive(Debug, Clone)]
pub struct ExploreConfig {
    pub budget: usize,
    pub include_source: bool,
    pub include_flow: bool,
    pub include_impact: bool,
    pub max_source_files: usize,
    pub max_bytes_per_file: u64,
    /// Line ceiling for a symbol-anchored source fragment. The
    /// fragment stops at its declaration-block boundary (or this
    /// many lines, whichever is first) instead of shipping a fixed
    /// byte prefix of the whole file: a 2,500-byte prefix recurs in
    /// every later step's cache read, which is the measured dominant
    /// cost of the mcp arm. File-anchored fragments (no symbol
    /// match) keep the byte-prefix behaviour.
    pub source_window_lines: usize,
    /// Explicit id-prefix exclusions (benchmark instrument hygiene, e.g.
    /// `research/s14/` whose task file contains every answer key). Default
    /// empty: nothing is ever hidden silently; the caller names what to skip.
    pub exclude_prefixes: Vec<String>,
    /// Rank-ordered caps on metadata sections, measured into place (S14):
    /// uncapped orientation+receipts consumed a 1600-token budget before any
    /// source fit (Arm B pilot: 0 sources on all 21 tasks). Caps keep room
    /// for evidence; totals are recorded so the cut is explicit.
    pub max_orientation: usize,
    pub max_receipts: usize,
}

impl Default for ExploreConfig {
    fn default() -> Self {
        Self {
            budget: 1600,
            include_source: true,
            include_flow: true,
            include_impact: true,
            max_source_files: 5,
            max_bytes_per_file: 2500,
            source_window_lines: 48,
            exclude_prefixes: Vec::new(),
            max_orientation: 12,
            max_receipts: 12,
        }
    }
}

/// Compact one-line receipt for a selection reason. The Debug form spends
/// ~50 tokens per row; the packet needs the same audit signal for ~10.
/// Same information (why this object was selected), terse rendering — the
/// token-saving hypothesis applied to our own output.
fn short_reason(c: &crate::context::ContextCandidate) -> Option<String> {
    let r = c.reason.as_ref()?;
    let s = match r {
        crate::context::Reason::ExactMatch => "exact".to_string(),
        crate::context::Reason::Ranked { rank, .. } => format!("rank {rank}"),
        crate::context::Reason::Neighbor { predicate } => format!("neighbor:{predicate}"),
        crate::context::Reason::DuplicateOf { of } => format!("dup-of:{of}"),
        crate::context::Reason::BudgetExceeded { .. } => "over-budget".to_string(),
        crate::context::Reason::WindowClosed { .. } => "window-closed".to_string(),
        crate::context::Reason::Lifted {
            transition,
            support,
        } => {
            format!("lifted:{transition}x{support}")
        }
        crate::context::Reason::RepresentedBy { id } => format!("represented-by:{id}"),
        crate::context::Reason::PatternRepresented { support } => format!("pattern:{support}"),
        crate::context::Reason::CacheHit {
            deps_ok,
            similarity,
        } => format!("cache-hit:{deps_ok}/{similarity:.2}"),
        crate::context::Reason::CacheInvalidated {
            changed,
            similarity,
        } => format!("cache-invalid:{}@{similarity:.2}", changed.len()),
    };
    Some(format!("{} <- {}", c.id, s))
}

/// Latest `fs` observation body per file path, in log order (last wins).
fn observed_bodies(snap: &Snapshot) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for o in &snap.observations {
        if o.source.0 == "fs" {
            if let Some(rel) = snap.original_id(&o.subject).strip_prefix("file:") {
                out.insert(rel.to_string(), o.body.clone());
            }
        }
    }
    out
}

/// Parse an fs body of the form `bytes:<n>[ fnv:<hash>]`.
fn parse_body(body: &str) -> (u64, Option<String>) {
    let mut bytes = 0u64;
    let mut hash = None;
    for part in body.split_whitespace() {
        if let Some(n) = part.strip_prefix("bytes:") {
            bytes = n.parse().unwrap_or(0);
        } else if let Some(h) = part.strip_prefix("fnv:") {
            hash = Some(h.to_string());
        }
    }
    (bytes, hash)
}

/// Defensible freshness for one file: hash match when the observation carries
/// a fingerprint, else size match (size-gated — documented, not hidden).
/// A missing file is STALE (reality changed after the observation); a path
/// with no observation at all is UNOBSERVED.
pub fn file_freshness(
    _rel: &str,
    observed: Option<&str>,
    current: Option<&[u8]>,
) -> (Freshness, String) {
    let Some(body) = observed else {
        return (Freshness::Unobserved, "-".into());
    };
    let Some(bytes) = current else {
        return (Freshness::Stale, "gone".into());
    };
    let (_, observed_hash) = parse_body(body);
    let current_hash = content_fingerprint(bytes);
    // parse_body strips the `fnv:` prefix; the computed fingerprint keeps it.
    let current_bare = current_hash.strip_prefix("fnv:").unwrap_or(&current_hash);
    match observed_hash {
        Some(h) if h == current_bare => (Freshness::Fresh, current_hash),
        // Size-gated fallback: the observation carries no fingerprint (file
        // was over the read cap at scan time), so only size can be checked.
        None => {
            let (observed_bytes, _) = parse_body(body);
            if observed_bytes as usize == bytes.len() {
                (Freshness::Fresh, format!("size-gated:{current_hash}"))
            } else {
                (Freshness::Stale, current_hash)
            }
        }
        _ => (Freshness::Stale, current_hash),
    }
}

/// The object a query names outright, if it names one.
///
/// Retrieval is BM25 over prose, so a query that contains `cargo-util` can rank
/// a `clippy.toml` that merely mentions the string above the crate itself —
/// measured on rust-lang/cargo, where `explore "cargo-util"` put a lint config
/// first and the packet answered a question nobody asked. When a query token is
/// an object's exact name, that object is the anchor: exactness beats relevance.
pub(crate) fn exact_anchor_public(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
) -> Option<String> {
    exact_anchor(snap, engine, query)
}

/// Objects whose own NAME is exactly one of `tokens`, found by index over the
/// store rather than by substring search. A symbol answers to its bare name,
/// a file to its basename, a package to its name; the id and label answer as
/// they are spelled.
fn named_objects<'s>(
    snap: &'s Snapshot,
    tokens: &[String],
) -> std::collections::BTreeMap<String, Vec<&'s Entity>> {
    let mut out: std::collections::BTreeMap<String, Vec<&'s Entity>> = Default::default();
    for e in snap.entities.values() {
        for name in std::iter::once(e.id.0.as_str())
            .chain(std::iter::once(e.label.as_str()))
            .chain(e.id.0.split_once("::").map(|(_, n)| n))
            .chain(e.id.0.rsplit_once('/').map(|(_, base)| base))
            .chain(e.label.rsplit_once('/').map(|(_, base)| base))
        {
            let Some(token) = tokens.iter().find(|t| t.eq_ignore_ascii_case(name)) else {
                continue;
            };
            let bucket = out.entry(token.clone()).or_default();
            if !bucket.iter().any(|x| x.id.0 == e.id.0) {
                bucket.push(e);
            }
        }
    }
    out
}

/// Preference among objects that answer to the same name: the definition the
/// caller asked for, not a thing that merely carries the word.
fn anchor_kind_rank(kind: &str) -> u8 {
    match kind {
        "symbol" => 0,
        "file" => 1,
        "package" => 2,
        "test" => 3,
        "document" => 4,
        _ => 5,
    }
}

/// The object a query names outright, if it names one.
///
/// A name is resolved against the store's own names, not by a substring sweep:
/// `engine.find` is a case-insensitive `contains` over every entity, so its
/// first match is whichever object the store happens to hold first, and on
/// 2026-12-07 it answered "where is `resolve_relative` defined?" with a
/// `benchmarks/…/ripgrep-tasks.json` entry — the defining `scan.rs` was never
/// even a candidate. An exact name is a fact about the store, so it is looked
/// up as one.
fn exact_anchor(snap: &Snapshot, _engine: &QueryEngine<'_>, query: &str) -> Option<String> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|raw| {
            raw.trim_matches(|c: char| {
                !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':' || c == '/')
            })
            .to_string()
        })
        .filter(|t| t.len() >= 3)
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let named = named_objects(snap, &tokens);
    // Longest token wins (`cargo-util-schemas` over `cargo-util`); within one
    // token, the object the name *denotes* wins over the ones that carry it,
    // and a file-scoped id wins over a crate-logical one
    // (`symbol:crates/x/src/lib.rs::f` over `symbol:crate::f`): the packet
    // needs a file to read, and the logical id has none.
    let mut best: Option<((usize, u8, u8), &String, &Entity)> = None;
    for (token, entities) in &named {
        for e in entities {
            let score = (
                token.len(),
                u8::MAX - anchor_kind_rank(&e.kind),
                u8::from(e.id.0.contains('/')),
            );
            if best.as_ref().map(|(s, _, _)| score > *s).unwrap_or(true) {
                best = Some((score, token, *e));
            }
        }
    }
    best.map(|(_, _, e)| e.id.0.clone())
}

/// Compose one bounded packet from existing capabilities. Pure over the
/// snapshot except for the freshness rehash, which reads the files the packet
/// itself names (bounded by max_bytes_per_file each).
pub fn explore(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
    focus: Option<&str>,
    cfg: &ExploreConfig,
) -> ExplorePacket {
    // A named object anchors the packet; otherwise the caller's focus stands.
    let anchor = focus
        .map(|f| f.to_string())
        .or_else(|| exact_anchor(snap, engine, query));
    let cc: CompiledContext = compile_context_with(
        snap,
        engine,
        query,
        anchor.as_deref(),
        &CompileConfig {
            budget: cfg.budget,
            ..Default::default()
        },
        None,
    );
    let mut used = 0usize;
    let mut truncated_packet = cc.stats.truncated;
    // Visible selection: explicit exclusions apply to orientation, receipts
    // and sources alike, so an excluded instrument is absent from the packet,
    // not merely unread.
    let mut visible: Vec<ContextCandidate> = cc
        .candidates
        .iter()
        .filter(|c| c.selected && !cfg.exclude_prefixes.iter().any(|p| c.id.starts_with(p)))
        .cloned()
        .collect();
    // A named object leads the packet even when fusion ranks a prose match
    // above it, and it is present even when selection never reached it: the
    // compiler selects by fused rank under a window, so a definition can fall
    // outside the window while a result file that merely records the name sits
    // inside it (measured 2026-12-07: "where is `resolve_relative` defined?"
    // selected `benchmarks/…/ripgrep-tasks.json`, not the `scan.rs` that
    // defines it). Exactness is not a budget question — the entity is in the
    // store because it was observed — so the anchor is inserted with the
    // reason the packet must be able to show.
    if let Some(a) = &anchor {
        if cfg.exclude_prefixes.iter().any(|p| a.starts_with(p)) {
            // An excluded instrument stays excluded; the anchor is no exception.
        } else {
            match visible.iter().position(|c| &c.id == a) {
                Some(pos) => {
                    let lead = visible.remove(pos);
                    visible.insert(0, lead);
                }
                None => {
                    if snap.entities.contains_key(a) {
                        let mut c = anchor_candidate(snap, a);
                        c.selected = true;
                        c.reason = Some(Reason::ExactMatch);
                        c.fused_rank = Some(0);
                        visible.insert(0, c);
                    }
                }
            }
        }
    }
    // Orientation: top selected candidate ids, in rank order, capped so
    // metadata cannot starve evidence (measured S14 pilot). Every row is
    // budget-checked: the hard invariant holds for every section, so even an
    // unsatisfiable budget yields an explicit truncated packet, never an
    // over-budget one.
    let orientation_ids: Vec<String> = visible
        .iter()
        .take(cfg.max_orientation)
        .map(|c| c.id.clone())
        .collect();
    let orientation_total = visible.len();
    let mut orientation = Vec::new();
    for id in &orientation_ids {
        if used + count_tokens(id) + 1 > cfg.budget {
            truncated_packet = true;
            break;
        }
        used += count_tokens(id) + 1;
        orientation.push(id.clone());
    }
    // Receipts: the compiler's own per-candidate reasons, compactly rendered
    // (short_reason): same audit signal as the Debug form for ~1/5 the tokens.
    let mut receipts = Vec::new();
    let mut receipts_total = 0usize;
    for c in &visible {
        if c.reason.is_none() {
            continue;
        }
        receipts_total += 1;
        if receipts.len() >= cfg.max_receipts {
            continue;
        }
        if let Some(row) = short_reason(c) {
            if used + count_tokens(&row) + 1 > cfg.budget {
                truncated_packet = true;
                break;
            }
            used += count_tokens(&row) + 1;
            receipts.push(row);
        }
    }
    let observed = observed_bodies(snap);
    let root = snap.root.clone();
    // SOURCE: verbatim fragments of top-ranked file candidates. Symbol
    // candidates resolve to their owning file (the agent-visible equivalent
    // of clicking a symbol hit and opening its file); files dedupe so one
    // file is never emitted twice.
    let mut sources = Vec::new();
    let (mut fresh, mut stale, mut truncated_n, mut unobserved) = (0, 0, 0, 0);
    if cfg.include_source {
        let mut files = 0usize;
        let mut seen_files: std::collections::BTreeSet<String> = Default::default();
        for c in &visible {
            if files >= cfg.max_source_files {
                break;
            }
            let rel = if c.kind == "file" {
                snap.original_id(&c.id)
                    .strip_prefix("file:")
                    .map(str::to_string)
            } else if c.kind == "symbol" {
                // symbol:<path>::<name> -> owning file; crate::x logical ids
                // have no repo file and contribute no source.
                snap.original_id(&c.id)
                    .strip_prefix("symbol:")
                    .and_then(|rest| {
                        rest.rsplit_once("::").and_then(|(head, _)| {
                            if head.contains('/') || head.ends_with(".rs") {
                                Some(head.to_string())
                            } else {
                                None
                            }
                        })
                    })
            } else {
                None
            };
            let Some(rel) = rel else { continue };
            if !seen_files.insert(rel.clone()) {
                continue;
            }
            let abs = root.as_ref().and_then(|r| {
                let base = r.canonicalize().ok()?;
                let path = base.join(&rel).canonicalize().ok()?;
                path.starts_with(&base).then_some(path)
            });
            let current: Option<Vec<u8>> = abs.as_ref().and_then(|p| std::fs::read(p).ok());
            let (freshness, hash) = file_freshness(
                &rel,
                observed.get(rel.as_str()).map(|s| s.as_str()),
                current.as_deref(),
            );
            let (text, truncated, bytes, start_line) = match current {
                Some(b) => {
                    let full = String::from_utf8_lossy(&b);
                    // Prefer the requested symbol over a file's ranked candidate.
                    // Declarations supply observed line hints; disk edits can move
                    // them, so validate the declaration before using its offset.
                    // The object the query NAMES leads: `exact_anchor` already
                    // decided that `collect_calls` is `symbol:…::collect_calls`,
                    // and a fragment that ignored it answered a locate question
                    // with whatever the term-window heuristic picked. Named
                    // object first, then an explicit focus, then the raw query,
                    // then the candidate's own id.
                    let anchor = [
                        anchor.as_deref().unwrap_or(""),
                        focus.unwrap_or(""),
                        query,
                        c.id.as_str(),
                    ]
                    .iter()
                    .find_map(|id| symbol_line(snap, id, &rel, &full).map(|line| (*id, line)));
                    // No symbol says where the answer is, so the query's own
                    // terms do: the fragment is the best-matching window, not
                    // the file's head. A file ranked for a term at line 800
                    // used to ship lines 1–48 of it (D1, measured 2026-12-07).
                    let windowed = match &anchor {
                        None => matched_window_start(&full, query, cfg.source_window_lines),
                        Some(_) => None,
                    };
                    // The two/three-line lead-in is part of the fragment, so
                    // it extends the window instead of pushing the matched
                    // line past its end.
                    const WINDOW_LEAD: usize = 2;
                    let start_line = match (&anchor, windowed) {
                        (Some((_, line)), _) => line.saturating_sub(WINDOW_LEAD + 1).max(1),
                        (None, Some(line)) => line.saturating_sub(WINDOW_LEAD).max(1),
                        (None, None) => 1,
                    };
                    let file_window = windowed.is_some();
                    let start = full
                        .split_inclusive('\n')
                        .take(start_line - 1)
                        .map(str::len)
                        .sum::<usize>();
                    let tail = &full[start..];
                    // Symbol-anchored fragments end at the declaration
                    // block, not at a fixed byte prefix: the answer a
                    // caller needs lives inside the block, and the
                    // prefix bytes after it are pure cache-read cost in
                    // every later step. No anchor means a file query,
                    // which keeps the whole-prefix behaviour.
                    let (cut, block_ended, byte_capped, uncertain_boundary) = match anchor {
                        Some((anchor_id, anchor_line)) => {
                            let lines: Vec<&str> = tail.split_inclusive('\n').collect();
                            let target = anchor_line - start_line;
                            let rust = rel.ends_with(".rs");
                            let rust_end_line = rust
                                .then(|| {
                                    let name = snap
                                        .original_id(anchor_id)
                                        .strip_prefix("symbol:")?
                                        .rsplit_once("::")?
                                        .1;
                                    physis_discover::rust_function_end_line(
                                        &full,
                                        name,
                                        anchor_line,
                                    )
                                })
                                .flatten();
                            let rust_end = rust_end_line.and_then(|line| {
                                let end = line.checked_sub(start_line)?.checked_add(1)?;
                                (end <= cfg.source_window_lines && end <= lines.len())
                                    .then_some(end)
                            });
                            let rust_boundary_uncertain = rust
                                && rust_end_line.is_none_or(|line| {
                                    line.saturating_sub(start_line) + 1 > cfg.source_window_lines
                                });
                            // Rust uses its parsed function span. If parsing or
                            // matching fails, retain the bounded heuristic as a
                            // fallback, but report that boundary as uncertain.
                            let end = if rust && rust_end_line.is_some() {
                                rust_end
                            } else {
                                block_end_line(&lines, target, cfg.source_window_lines)
                            };
                            let natural_cut = end
                                .map(|e| lines[..e].iter().map(|l| l.len()).sum())
                                .unwrap_or_else(|| tail.len().min(cfg.max_bytes_per_file as usize));
                            let mut cut = natural_cut.min(cfg.max_bytes_per_file as usize);
                            while !tail.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            (
                                cut,
                                end.is_some(),
                                end.is_some() && cut < natural_cut,
                                rust_boundary_uncertain,
                            )
                        }
                        None => {
                            // A matched window is capped by lines, so it stays a
                            // readable passage; a file with no match keeps the
                            // byte-prefix behaviour it always had.
                            let window_bytes = if file_window {
                                tail.split_inclusive('\n')
                                    .take(cfg.source_window_lines + WINDOW_LEAD)
                                    .map(str::len)
                                    .sum::<usize>()
                            } else {
                                tail.len()
                            };
                            let mut cut = window_bytes.min(cfg.max_bytes_per_file as usize);
                            while !tail.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            (cut, false, false, false)
                        }
                    };
                    (
                        tail[..cut].to_string(),
                        // A parser-bounded symbol fragment is complete by
                        // design unless the byte cap cuts it; raw Rust
                        // fallbacks carry uncertainty in their receipt.
                        ((start > 0 || cut < tail.len()) && !block_ended)
                            || byte_capped
                            || uncertain_boundary,
                        b.len(),
                        start_line,
                    )
                }
                None => (
                    "(unreadable: file not present at snapshot root)".to_string(),
                    false,
                    0,
                    1,
                ),
            };
            let cost = count_tokens(&text) + count_tokens(&c.id) + 8;
            // Skip-and-continue like the compiler's own selection: one huge
            // top-ranked file must not starve every smaller evidence source
            // behind it. Skips are explicit via truncated_packet.
            if used + cost > cfg.budget {
                truncated_packet = true;
                continue;
            }
            // Count freshness only for sources actually emitted: a dropped
            // source is not evidence and must not move the counters.
            match freshness {
                Freshness::Fresh => fresh += 1,
                Freshness::Stale => stale += 1,
                Freshness::Truncated => truncated_n += 1,
                Freshness::Unobserved => unobserved += 1,
            }
            if truncated {
                truncated_n += 1;
            }
            used += cost;
            files += 1;
            sources.push(ExploreSource {
                id: format!("file:{rel}"),
                bytes,
                hash,
                freshness,
                truncated,
                text,
                start_line,
            });
        }
    }
    // FLOW: incident edges of the focus (or top entity), predicate-generic.
    let mut flow = Vec::new();
    if cfg.include_flow {
        let anchor = focus
            .map(str::to_string)
            .or_else(|| orientation.first().cloned());
        if let Some(a) = anchor {
            for e in &snap.edges {
                if e.source.0 == a || e.target.0 == a {
                    let row = format!(
                        "{} --{}--> {}",
                        e.source.0,
                        e.predicate.as_str(),
                        e.target.0
                    );
                    if used + count_tokens(&row) + 1 > cfg.budget {
                        truncated_packet = true;
                        break;
                    }
                    used += count_tokens(&row) + 1;
                    flow.push(row);
                    if flow.len() >= 20 {
                        break;
                    }
                }
            }
        }
    }
    // IMPACT: callers, dependencies, tests around the same anchor.
    let mut impact = ExploreImpact::default();
    if cfg.include_impact {
        let anchor = focus
            .map(str::to_string)
            .or_else(|| orientation.first().cloned());
        if let Some(a) = anchor {
            impact.target = a.clone();
            for row in engine.used_by(&a).into_iter().take(10) {
                if used + count_tokens(&row) + 1 > cfg.budget {
                    truncated_packet = true;
                    break;
                }
                used += count_tokens(&row) + 1;
                impact.used_by.push(row);
            }
            for row in engine.depends_on(&a).into_iter().take(10) {
                if used + count_tokens(&row) + 1 > cfg.budget {
                    truncated_packet = true;
                    break;
                }
                used += count_tokens(&row) + 1;
                impact.depends_on.push(row);
            }
            for row in engine.related_tests(&a).into_iter().take(10) {
                if used + count_tokens(&row) + 1 > cfg.budget {
                    truncated_packet = true;
                    break;
                }
                used += count_tokens(&row) + 1;
                impact.related_tests.push(row);
            }
        }
    }
    ExplorePacket {
        query: query.to_string(),
        focus: focus.map(str::to_string),
        orientation,
        orientation_total,
        sources,
        flow,
        impact,
        receipts,
        receipts_total,
        world_revision: snap.revision.clone(),
        fresh,
        stale,
        truncated: truncated_n,
        unobserved,
        budget: cfg.budget,
        used,
        truncated_packet,
    }
}

/// Render the packet as the model-visible text arm (structured JSON travels
/// alongside in `structuredContent`; both count toward input tokens).
pub fn render_packet(p: &ExplorePacket) -> String {
    let mut s = format!("QUERY {}\n", p.query);
    if let Some(f) = &p.focus {
        s.push_str(&format!("FOCUS {f}\n"));
    }
    s.push_str(&format!(
        "WORLD_REVISION {}\nSOURCE_OBJECTS {} FRESH {} STALE {} TRUNCATED {} UNOBSERVED {}\n",
        p.world_revision.as_deref().unwrap_or("-"),
        p.sources.len(),
        p.fresh,
        p.stale,
        p.truncated,
        p.unobserved,
    ));
    s.push_str("ORIENTATION\n");
    for id in &p.orientation {
        s.push_str(&format!("  {id}\n"));
    }
    if !p.sources.is_empty() {
        s.push_str("SOURCE\n");
        for src in &p.sources {
            // A fragment that does not start at line 1 must say where it
            // starts: the reader is being shown a passage, not the file.
            let lines = src.text.lines().count().max(1);
            let span = if src.start_line > 1 {
                format!(" lines {}-{}", src.start_line, src.start_line + lines - 1)
            } else {
                String::new()
            };
            s.push_str(&format!(
                "  === {} [{} {} bytes hash:{}]{} ===\n{}\n",
                src.id,
                src.freshness.as_str(),
                src.bytes,
                src.hash,
                span,
                src.text,
            ));
        }
    }
    if !p.flow.is_empty() {
        s.push_str("FLOW\n");
        for row in &p.flow {
            s.push_str(&format!("  {row}\n"));
        }
    }
    if !p.impact.used_by.is_empty()
        || !p.impact.depends_on.is_empty()
        || !p.impact.related_tests.is_empty()
    {
        s.push_str(&format!("IMPACT {}\n", p.impact.target));
        for row in &p.impact.used_by {
            s.push_str(&format!("  used_by: {row}\n"));
        }
        for row in &p.impact.depends_on {
            s.push_str(&format!("  depends_on: {row}\n"));
        }
        for row in &p.impact.related_tests {
            s.push_str(&format!("  test: {row}\n"));
        }
    }
    if !p.receipts.is_empty() {
        s.push_str("RECEIPTS\n");
        for row in &p.receipts {
            s.push_str(&format!("  {row}\n"));
        }
    }
    s.push_str(&format!(
        "BUDGET used {}/{} truncated:{}\n",
        p.used, p.budget, p.truncated_packet
    ));
    s
}

#[cfg(test)]
mod explore_tests {
    use super::*;
    use physis_kernel::Observation;

    fn obs(source: &str, subject: &str, body: &str) -> Observation {
        Observation::new(source, subject).with_body(body).by("test")
    }

    /// Fixture world over a temp dir with one real file, so freshness can be
    /// checked against actual bytes. Returns (snapshot, dir).
    fn fixture_world(content: &[u8]) -> (Snapshot, tempdir_path::Temp) {
        let dir = tempdir_path::Temp::new("physis-explore-test");
        std::fs::write(dir.path().join("a.rs"), content).unwrap();
        let body = format!(
            "bytes:{} {}",
            content.len(),
            physis_discover::content_fingerprint(content)
        );
        let rows = vec![obs("fs", "file:a.rs", &body)];
        let snap = physis_query::build_snapshot(
            &rows,
            Some("rev-1".into()),
            Some(dir.path().to_path_buf()),
        );
        (snap, dir)
    }

    /// Minimal tempdir to avoid a dev-dependency on the tempfile crate.
    mod tempdir_path {
        pub struct Temp(std::path::PathBuf);
        impl Temp {
            pub fn new(tag: &str) -> Self {
                let p = std::env::temp_dir().join(format!(
                    "{tag}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn freshness_of(snap: &Snapshot, rel: &str) -> Freshness {
        let observed = observed_bodies(snap);
        let path = snap.root.as_ref().unwrap().join(rel);
        let current = std::fs::read(&path).ok();
        file_freshness(
            rel,
            observed.get(rel).map(|s| s.as_str()),
            current.as_deref(),
        )
        .0
    }

    #[cfg(unix)]
    #[test]
    fn a_retargeted_symlink_cannot_export_source_outside_the_repo() {
        let (snap, dir) = fixture_world(b"pub fn local() {}\n");
        let foreign = tempdir_path::Temp::new("physis-foreign");
        std::fs::write(foreign.path().join("secret.rs"), "OUTSIDE_REPO_SECRET").unwrap();
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        std::os::unix::fs::symlink(foreign.path().join("secret.rs"), dir.path().join("a.rs"))
            .unwrap();
        let engine = QueryEngine::new(&snap);
        let packet = explore(&snap, &engine, "file:a.rs", None, &ExploreConfig::default());
        assert!(packet
            .sources
            .iter()
            .all(|source| !source.text.contains("OUTSIDE_REPO_SECRET")));
    }

    #[test]
    fn capped_unicode_source_is_a_verbatim_fragment() {
        let text = "// αβγδεζ\n".repeat(20);
        let (snap, _dir) = fixture_world(text.as_bytes());
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "file:a.rs",
            None,
            &ExploreConfig {
                budget: 4000,
                max_bytes_per_file: 10,
                ..Default::default()
            },
        );
        assert_eq!(packet.sources.len(), 1);
        assert!(text.starts_with(&packet.sources[0].text));
        assert!(!packet.sources[0].text.contains('�'));
    }

    #[test]
    fn source_fragment_follows_a_deep_exact_symbol_instead_of_file_prefix() {
        let text = format!(
            "{}pub fn buried() -> u32 {{ 73 }}\n",
            "// unrelated prelude\n".repeat(300)
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#301:fn buried", "function buried"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::buried",
            None,
            &ExploreConfig {
                budget: 4000,
                max_bytes_per_file: 500,
                ..Default::default()
            },
        );
        assert!(
            packet
                .sources
                .iter()
                .any(|source| source.text.contains("pub fn buried() -> u32 { 73 }")),
            "exact-symbol source must show the actual function, not just unrelated prelude"
        );
    }

    /// A file-anchored fragment (no symbol location) is the window around the
    /// query's own terms. Shipping the prefix meant a packet answered "where is
    /// X" with lines 1–48 of a file whose X sits at line 301.
    #[test]
    fn file_fragment_is_the_matched_window_not_the_file_prefix() {
        let text = format!(
            "{}fn target_here() {{}}\n",
            "// unrelated prelude\n".repeat(300)
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "file:a.rs target_here",
            None,
            &ExploreConfig {
                budget: 4000,
                max_bytes_per_file: 4000,
                source_window_lines: 6,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|s| s.id == "file:a.rs")
            .expect("the file must still be a source");
        assert!(
            source.text.contains("fn target_here()"),
            "the window must contain the matched line, got: {:?}",
            source.text
        );
        assert_eq!(
            source.text.lines().count(),
            8,
            "a 6-line window plus its 2-line lead-in, not the file: {:?}",
            source.text
        );
        assert!(
            source.start_line > 290,
            "a mid-file fragment must say where it starts: {}",
            source.start_line
        );
    }

    #[test]
    fn matched_window_prefers_more_query_terms_and_breaks_ties_earliest() {
        let text = "alpha\nalpha\nbeta here\nnothing\nalpha\n";
        assert_eq!(matched_window_start(text, "beta", 1), Some(3));
        // alpha appears on lines 1, 2 and 5: the first 1-line window wins.
        assert_eq!(matched_window_start(text, "alpha", 1), Some(1));
        // A 3-line window scores the pair (alpha+beta) highest at line 1.
        assert_eq!(matched_window_start(text, "alpha beta", 3), Some(1));
        assert_eq!(matched_window_start(text, "absent", 2), None);
        // Entity ids are not searched for their kind word.
        assert_eq!(matched_window_start(text, "file:alpha", 1), Some(1));
        assert_eq!(matched_window_start(text, "nothing", 1), Some(4));
    }

    #[test]
    fn symbol_fragment_stops_at_the_declaration_block() {
        // The whole-file prefix used to ship every sibling after the
        // target; those bytes recur in every later step's cache read
        // and are the measured dominant cost of the mcp arm.
        let text = concat!(
            "pub fn calculate_price(units: u32) -> u32 {\n",
            "    units * 13\n",
            "}\n",
            "pub fn calculate_price_preview(units: u32) -> u32 {\n",
            "    units * 9\n",
            "}\n",
            "pub fn calculate_price_archive(units: u32) -> u32 {\n",
            "    units * 7\n",
            "}\n",
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs(
            "rust",
            "a.rs#1:fn calculate_price",
            "function calculate_price",
        ));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::calculate_price",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        let src = packet
            .sources
            .iter()
            .find(|s| s.id == "file:a.rs")
            .expect("anchored source present");
        assert!(
            src.text.contains("units * 13"),
            "target expression must be present: {}",
            src.text
        );
        assert!(
            !src.text.contains("units * 9") && !src.text.contains("units * 7"),
            "sibling declarations must stay outside the window: {}",
            src.text
        );
        assert!(
            src.text.len() < text.len() / 2,
            "window must be smaller than the whole-file prefix ({} vs {})",
            src.text.len(),
            text.len()
        );
    }

    #[test]
    fn symbol_fragment_skips_preceding_impl_block_when_finding_end() {
        let text = concat!(
            "impl Request {\n",
            "    pub fn earlier() -> u32 {\n",
            "        0\n",
            "    }\n",
            "}\n",
            "pub fn request() -> u32 {\n",
            "    73\n",
            "}\n",
            "pub fn later() -> u32 {\n",
            "    99\n",
            "}\n",
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#6:fn request", "function request"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::request",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|source| source.id == "file:a.rs")
            .expect("anchored source present");
        assert!(
            source.text.contains("pub fn request() -> u32"),
            "{}",
            source.text
        );
        assert!(source.text.contains("73"), "{}", source.text);
        assert!(
            !source.text.contains("99"),
            "sibling declaration must stay outside the window: {}",
            source.text
        );
    }

    #[test]
    fn rust_symbol_fragment_ignores_braces_in_comments_and_strings() {
        let text = concat!(
            "pub fn request() {\n",
            "    // } must not end the function\n",
            "    let brace = \"}\";\n",
            "    timeout();\n",
            "}\n",
            "pub fn sibling() { 99 }\n",
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#1:fn request", "function request"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::request",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|source| source.id == "file:a.rs")
            .expect("anchored source present");
        assert!(source.text.contains("timeout();"), "{}", source.text);
        assert!(!source.text.contains("99"), "{}", source.text);
        assert!(
            !source.truncated,
            "complete AST-bounded function is not truncated"
        );
    }

    #[test]
    fn rust_method_fragment_ignores_braces_in_strings() {
        let text = concat!(
            "impl Client {\n",
            "    pub fn request(&self) {\n",
            "        let brace = r#\"}\"#;\n",
            "        timeout();\n",
            "    }\n",
            "    pub fn sibling(&self) { 99 }\n",
            "}\n",
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#2:fn request", "function request"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::request",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|source| source.id == "file:a.rs")
            .expect("anchored source present");
        assert!(source.text.contains("timeout();"), "{}", source.text);
        assert!(!source.text.contains("99"), "{}", source.text);
        assert!(
            !source.truncated,
            "complete AST-bounded method is not truncated"
        );
    }

    #[test]
    fn byte_cap_inside_rust_function_marks_source_truncated() {
        let text = concat!(
            "pub fn request() {\n",
            "    let first = 1;\n",
            "    let second = 2;\n",
            "    timeout();\n",
            "}\n",
        );
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#1:fn request", "function request"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::request",
            None,
            &ExploreConfig {
                budget: 4000,
                max_bytes_per_file: 30,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|source| source.id == "file:a.rs")
            .expect("anchored source present");
        assert!(source.text.len() <= 30, "{} bytes", source.text.len());
        assert!(
            !source.text.contains("timeout();"),
            "fixture must be cut inside body"
        );
        assert!(
            source.truncated,
            "a byte-capped partial body must be marked truncated"
        );
    }

    #[test]
    fn malformed_rust_symbol_fallback_is_marked_uncertain() {
        let text = "pub fn request() {\n    timeout();\n";
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#1:fn request", "function request"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let packet = explore(
            &snap,
            &engine,
            "symbol:a.rs::request",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        let source = packet
            .sources
            .iter()
            .find(|source| source.id == "file:a.rs")
            .expect("anchored source present");
        assert!(source.text.contains("timeout();"), "{}", source.text);
        assert!(
            source.truncated,
            "failed Rust parse cannot prove a complete fragment"
        );
    }

    /// A name resolves to an object that ANSWERS to it, not to every entity
    /// whose id contains the characters: `engine.find` is a case-insensitive
    /// `contains` sweep, so its first match could be any file under `a/`. The
    /// index keys on the name each object answers to — a symbol's bare name, a
    /// file's basename, a package's name.
    #[test]
    fn a_name_finds_objects_named_it_not_every_id_containing_it() {
        let (snap, _dir) = fixture_world(b"pub fn f() {}\n");
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#1:fn f", "function f"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let by_name = named_objects(&snap, &["f".to_string()]);
        let ids: Vec<&str> = by_name
            .get("f")
            .map(|es| es.iter().map(|e| e.id.0.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(ids, vec!["symbol:a.rs::f"], "the definition, by its name");
        assert!(
            named_objects(&snap, &["a".to_string()]).is_empty(),
            "`a` is not a name any object answers to, though every id contains it"
        );
    }

    /// Longest token wins: a query naming both `f` and `longest_name` anchors
    /// on the second, because the caller wrote the more specific name.
    #[test]
    fn anchor_prefers_the_longest_name_the_query_writes() {
        let (snap, _dir) = fixture_world(b"pub fn f() {}\npub fn longest_name() {}\n");
        let mut rows = snap.observations.clone();
        rows.push(obs("rust", "a.rs#1:fn f", "function f"));
        rows.push(obs(
            "rust",
            "a.rs#2:fn longest_name",
            "function longest_name",
        ));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        assert_eq!(
            exact_anchor_public(&snap, &engine, "where is `f` or `longest_name`?"),
            Some("symbol:a.rs::longest_name".to_string())
        );
    }

    #[test]
    fn unchanged_file_is_fresh() {
        let (snap, _dir) = fixture_world(b"pub fn a() {}\n");
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Fresh);
    }

    #[test]
    fn edit_makes_the_object_stale() {
        let (snap, dir) = fixture_world(b"pub fn a() {}\n");
        std::fs::write(dir.path().join("a.rs"), b"pub fn a() {}\npub fn b() {}\n").unwrap();
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Stale);
    }

    #[test]
    fn same_size_edit_makes_the_object_stale() {
        // The hash gate exists precisely for this case: size alone would pass.
        let (snap, dir) = fixture_world(b"aaaa\n");
        std::fs::write(dir.path().join("a.rs"), b"bbbb\n").unwrap();
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Stale);
    }

    #[test]
    fn deletion_makes_the_object_stale() {
        let (snap, dir) = fixture_world(b"pub fn a() {}\n");
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Stale);
    }

    #[test]
    fn recreation_with_identical_bytes_is_fresh_again() {
        let (snap, dir) = fixture_world(b"pub fn a() {}\n");
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Stale);
        std::fs::write(dir.path().join("a.rs"), b"pub fn a() {}\n").unwrap();
        assert_eq!(freshness_of(&snap, "a.rs"), Freshness::Fresh);
    }

    #[test]
    fn path_with_no_observation_is_unobserved() {
        let (snap, _dir) = fixture_world(b"pub fn a() {}\n");
        assert_eq!(freshness_of(&snap, "b.rs"), Freshness::Unobserved);
    }

    #[test]
    fn explore_packet_is_bounded_and_names_its_evidence() {
        let (snap, _dir) = fixture_world(b"pub fn alpha() {}\npub fn beta() {}\n");
        let engine = QueryEngine::new(&snap);
        let cfg = ExploreConfig {
            budget: 400,
            ..Default::default()
        };
        let p = explore(&snap, &engine, "alpha", None, &cfg);
        assert!(
            p.used <= p.budget,
            "hard budget invariant: {} <= {}",
            p.used,
            p.budget
        );
        assert_eq!(p.world_revision.as_deref(), Some("rev-1"));
        assert!(!p.receipts.is_empty(), "selection must carry reasons");
        assert_eq!(
            p.fresh,
            p.sources.len(),
            "an unchanged fixture is all fresh"
        );
        let text = render_packet(&p);
        assert!(text.contains("WORLD_REVISION rev-1"));
        assert!(text.contains("BUDGET"));
    }

    /// Multi-file fixture for the fair-packing adversarial tests.
    fn packing_world(files: &[(&str, String)]) -> (Snapshot, tempdir_path::Temp) {
        let dir = tempdir_path::Temp::new("physis-explore-pack");
        let mut rows = Vec::new();
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content.as_bytes()).unwrap();
            let body = format!(
                "bytes:{} {}",
                content.len(),
                physis_discover::content_fingerprint(content.as_bytes())
            );
            rows.push(obs("fs", &format!("file:{name}"), &body));
        }
        let snap = physis_query::build_snapshot(
            &rows,
            Some("rev-1".into()),
            Some(dir.path().to_path_buf()),
        );
        (snap, dir)
    }

    fn source_ids(p: &ExplorePacket) -> Vec<&str> {
        p.sources.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn huge_top_file_does_not_starve_small_evidence() {
        // 20k-token file ranked first (term frequency) + three small files.
        // Skip-and-continue: the huge file is skipped at a small budget, the
        // small evidence still surfaces, and the cut is explicit.
        let big = "alpha ".repeat(20000);
        let (snap, _dir) = packing_world(&[
            ("big.rs", big),
            ("s1.rs", "alpha one".into()),
            ("s2.rs", "alpha two".into()),
            ("s3.rs", "alpha three".into()),
        ]);
        let engine = QueryEngine::new(&snap);
        let p = explore(
            &snap,
            &engine,
            "alpha",
            None,
            &ExploreConfig {
                budget: 800,
                max_bytes_per_file: 6000,
                ..Default::default()
            },
        );
        assert!(p.used <= p.budget, "hard budget invariant");
        let ids = source_ids(&p);
        assert!(
            ids.contains(&"file:s1.rs")
                && ids.contains(&"file:s2.rs")
                && ids.contains(&"file:s3.rs"),
            "small evidence survives a huge top candidate: {ids:?}"
        );
        assert!(p.truncated_packet, "the skipped huge file must be explicit");
    }

    #[test]
    fn huge_exact_target_still_surfaces() {
        // A named exact target is never accidentally starved: the exact leg
        // puts it first and orientation names it even when its body is cut.
        let big = "needle ".repeat(20000);
        let (snap, _dir) = packing_world(&[("big.rs", big), ("s1.rs", "needle small".into())]);
        let engine = QueryEngine::new(&snap);
        let p = explore(
            &snap,
            &engine,
            "file:big.rs",
            None,
            &ExploreConfig {
                budget: 800,
                ..Default::default()
            },
        );
        assert!(
            p.orientation.contains(&"file:big.rs".to_string()),
            "exact target must be named: {:?}",
            p.orientation
        );
        assert!(p.used <= p.budget);
    }

    #[test]
    fn all_small_candidates_fit_without_truncation() {
        let (snap, _dir) = packing_world(&[
            ("s1.rs", "alpha one".into()),
            ("s2.rs", "alpha two".into()),
            ("s3.rs", "alpha three".into()),
        ]);
        let engine = QueryEngine::new(&snap);
        let p = explore(
            &snap,
            &engine,
            "alpha",
            None,
            &ExploreConfig {
                budget: 1600,
                ..Default::default()
            },
        );
        assert!(!p.truncated_packet, "everything fits: nothing cut");
        assert_eq!(p.sources.len(), 3);
        assert!(p.used <= p.budget);
    }

    #[test]
    fn budget_too_small_for_anything_is_explicit() {
        let (snap, _dir) =
            packing_world(&[("s1.rs", "alpha one".into()), ("s2.rs", "alpha two".into())]);
        let engine = QueryEngine::new(&snap);
        let p = explore(
            &snap,
            &engine,
            "alpha",
            None,
            &ExploreConfig {
                budget: 20,
                ..Default::default()
            },
        );
        assert!(p.truncated_packet, "an unsatisfiable budget must say so");
        assert!(
            p.used <= p.budget,
            "hard budget invariant even when starved"
        );
    }

    #[test]
    fn single_evidence_is_fully_present() {
        let (snap, _dir) = packing_world(&[("only.rs", "alpha only".into())]);
        let engine = QueryEngine::new(&snap);
        let p = explore(&snap, &engine, "alpha", None, &ExploreConfig::default());
        assert_eq!(p.sources.len(), 1);
        assert_eq!(p.sources[0].id, "file:only.rs");
        assert!(!p.sources[0].truncated);
        assert_eq!(p.sources[0].freshness, Freshness::Fresh);
    }

    #[test]
    fn declares_recognises_every_supported_language() {
        // `symbol_line` uses this to decide whether a stored line hint may be
        // quoted as the declaration. A form it does not recognise means the
        // source fragment is silently dropped for that language.
        for line in [
            "fn alpha() -> u32 { 1 }",
            "pub fn alpha() -> u32 { 1 }",
            "pub(crate) fn alpha() -> u32 { 1 }",
            "pub(in crate::x) fn alpha() -> u32 { 1 }",
            "export function alpha(): void {}",
            "export default function alpha(): void {}",
            "export async function alpha(): Promise<void> {}",
            "async function alpha(): Promise<void> {}",
            "class alpha { }",
            "export default class alpha { }",
            "interface alpha { x: string }",
            "type alpha = { x: string };",
            "enum alpha { A }",
            "const alpha = () => 1;",
            "declare function alpha(): void;",
            "def alpha():",
            "async def alpha():",
            "  def alpha(self):",
            "class alpha:",
        ] {
            assert!(declares(line, "alpha"), "not recognised: {line:?}");
        }
    }

    #[test]
    fn declares_rejects_a_different_name() {
        // The check exists to reject a line that no longer declares the symbol,
        // so it must not be a loose substring test.
        for line in [
            "fn beta() -> u32 { 1 }",
            "export function beta(): void {}",
            "def beta():",
            "class beta:",
            "const beta = 1;",
        ] {
            assert!(!declares(line, "alpha"), "wrongly accepted: {line:?}");
        }
    }

    #[test]
    fn typescript_symbol_resolves_a_source_fragment() {
        // The whole point of extending the scanner: a TypeScript symbol has to
        // reach the caller with real source, not just a graph edge.
        let text = "export function alpha(): number {\n  return 1;\n}\n";
        let (snap, _dir) = fixture_world(text.as_bytes());
        let mut rows = snap.observations.clone();
        rows.push(obs("typescript", "a.rs#1:fn alpha", "fn alpha"));
        let snap = physis_query::build_snapshot(&rows, Some("test".into()), snap.root);
        let engine = QueryEngine::new(&snap);
        let p = explore(
            &snap,
            &engine,
            "symbol:a.rs::alpha",
            None,
            &ExploreConfig {
                budget: 4000,
                ..Default::default()
            },
        );
        assert!(
            p.sources.iter().any(|s| s.text.contains("return 1;")),
            "no TypeScript source fragment: {:?}",
            p.sources
        );
    }
}
