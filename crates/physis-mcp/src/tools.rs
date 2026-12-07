//! Tool catalogue + dispatch. Thin projection: every arm is a typed service
//! call into physis-runtime / physis-agent / physis-registry / physis-store.
//! Argument validation is ported from `PROLIVE system_mcp.rs` (no capability
//! lost) — required keys enforced, unknown keys rejected, types checked.

use std::path::Path;

use anyhow::{bail, Context, Result};
pub(crate) use physis_kernel::Observation;
use physis_runtime::Runtime;
use serde_json::{json, Value};

use crate::schema::{Access, ErrorCode, Hit, ObservationRow, SearchResponse, ToolOutcome};

pub mod areas;

/// One tool definition: name, description, access class, JSON schema.
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub access: Access,
    pub schema: Value,
    /// Functional area, resolved once at definition time.
    ///
    /// Areas are the unit of mid-level disclosure: an agent that needs exactly
    /// one more capability pulls one area (~5-12 tools) instead of the whole
    /// catalogue. Storing it on the definition (rather than re-deriving it from
    /// the name at every call site) means the grouping is declared once, next
    /// to the tool it describes, and cannot fall out of sync with the
    /// catalogue.
    pub area: &'static str,
}

/// Functional area a tool belongs to, derived from the name.
///
/// This is the single source of truth for the name → area mapping; `def()`
/// stamps the result onto each [`ToolDef`] at construction. Kept public
/// because the CLI and the HUD group by area too, and they must agree with
/// the MCP surface exactly.
pub fn area_of(name: &str) -> &'static str {
    let tail = name.strip_prefix("physis.").unwrap_or(name);
    match tail.split('.').next().unwrap_or("") {
        "explore" | "search" | "find" | "read" | "context" | "pack" | "context_stats" | "nav"
        | "explain" | "navigate" | "dependencies" | "federate" | "rerank" | "tests_for"
        | "route" | "as_of" | "values" | "score" | "series" | "attribution" | "accuracy"
        | "act_verify" | "subject" | "impact" | "cache_economics" | "confidence" | "learning" => {
            "find"
        }
        "object" | "claim" | "assistant" => "object",
        "provider" => "memory",
        "diff" | "delta" | "whatif" | "tms" | "retract" => "diff",
        "hypothesis" | "contradictions" => "reasoning",
        // Heavy operational tools, kept out of `core`/`native` and paged in on
        // demand: genuinely useful, but they cost the most catalogue bytes and
        // are needed for a minority of turns. See docs/MCP_SURFACE.md.
        "exec" | "action" | "delegate" | "test" | "aion" | "transcribe" | "terminal" | "flow" => {
            "ops"
        }
        "remember" | "recall" | "memory" | "predict" | "history" | "changes" | "pipelines"
        | "pipeline" | "note_conflicts" | "document" | "settings" | "link" | "harness"
        | "actor" | "goal" | "event" | "operator" | "sanctions" => "memory",
        "interview" | "prim" => "interview",
        "ontology" | "globe" => "ontology",
        // `workspace.*`, `focus.*` and `actions.here` are the lens area's
        // document, shared cursor and self-explanation, not the `workspace`
        // area (which holds world bookkeeping: capabilities, health, observe).
        // The name prefixes would put them in the wrong area, so they are named
        // here explicitly.
        "lens" | "viewspec" | "workspace" | "focus" | "actions" => "lens",
        // `physis.relate_query` has no second segment, so the tail itself is
        // the area name. The projection is read-only and belongs beside the
        // other read surfaces, not in `other`.
        "relate" | "relate_query" => "relate",
        "semantic" => "semantic",
        "corpus" => "semantic",
        "language" => "language",
        // Traces and recorded failures are what a task leaves behind, so they
        // live in `task` rather than opening two more disclosure areas for
        // three tools.
        "task" | "trace" | "fixture" => "task",
        "decide" | "intelligence" | "loop" | "cognition" | "model" => "cognition",
        // `observe` is here because it acts on the workspace itself: it is the
        // only tool that makes the world this surface then reads.
        "capabilities" | "health" | "modules" | "tools" | "inspect" | "invariants" | "config"
        | "describe" | "guide" | "observe" | "usage" | "control" => "workspace",
        "conventions" | "diagnose" => "workspace",
        "notebook" => "notebook",
        _ => "other",
    }
}

/// The full catalogue (existing 11 tools + merged system-serve surface).
/// `physis.explore` is listed first: it is the primary discovery/context
/// tool, composing retrieval, impact, source, receipts and freshness into one
/// bounded packet so agent chains collapse into a single call.
pub fn tools() -> Vec<ToolDef> {
    all_tools()
}

/// Tools kept working but no longer advertised.
///
/// `physis.find` and `physis.pack` were literal aliases of `physis.search` and
/// `physis.context` (their own descriptions said so). Advertising both spellings
/// costs catalogue bytes on every turn and, worse, gives the model two names for
/// one behavior — an ambiguity that shows up as a wasted round-trip picking
/// between them.
///
/// They are dropped from the advertised surface but still dispatch, so any
/// client that learned the old name keeps working instead of breaking.
pub const DEPRECATED: &[&str] = &["physis.find", "physis.pack"];

pub fn is_deprecated(name: &str) -> bool {
    DEPRECATED.contains(&name)
}

/// Minimal default agent surface (S14): explore + the canonical write path +
/// the bounded delegate. Everything else stays available in full mode.
/// Chosen by loop necessity, not intuition: discover/understand needs explore;
/// mutation needs the one write path; escalation needs delegate. Reads beyond
/// explore's packet use explore itself (freshness-gated), not hidden tools.
pub const MINIMAL_SURFACE: &[&str] = &[
    "physis.explore",
    // The one question grep cannot answer, and the one that won the tokio
    // benchmark outright: nine crates, at crate granularity, in one call.
    // Leaving it out of `core` meant a routed prompt naming it failed with
    // "doesn't exist in this surface" — the minimal surface was minimal in the
    // wrong dimension.
    "physis.dependencies",
    "physis.object.write",
    "physis.delegate",
];

/// Curated read-only structural surface for clients that want the canonical
/// id → evidence → impact path without the full catalogue. This changes only
/// discovery (`tools/list` / `tools/describe`); `tools/call` remains governed by
/// the existing dispatcher and access classes.
pub const ENGINEERING_SURFACE: &[&str] = &[
    "physis.search",
    "physis.object.get",
    "physis.object.relations",
    "physis.delta.affected",
    "physis.context",
    "physis.changes",
    "physis.describe",
];

/// Every area present in the catalogue, sorted, for discovery.
pub fn areas() -> Vec<&'static str> {
    let mut seen: Vec<&'static str> = tools().iter().map(|t| t.area).collect();
    seen.sort_unstable();
    seen.dedup();
    seen
}

/// Tools in one area, as full definitions.
pub fn tools_in_area(area: &str) -> Vec<ToolDef> {
    tools().into_iter().filter(|t| t.area == area).collect()
}

/// Tools that a client with ordinary filesystem/text tools can already do.
///
/// An agent that has `read_file`, `read_directory`, `grep` and `glob` does not
/// need physis to re-offer raw file reading, raw text search, or directory
/// listings. Paying catalogue bytes for those is pure waste, and the duplicate
/// names compete with the native tools for the model's choice.
///
/// **This list is deliberately conservative.** Only tools that are *purely*
/// text/filesystem-shaped belong here. Anything that resolves, structures, or
/// reasons stays, because the host cannot do it:
///
/// - `physis.search` stays: it returns canonical `symbol:path::name` ids, which
///   is the handle the whole graph API needs. `grep` returns text lines and
///   cannot mint that id, so dropping search would strand every structural tool.
/// - `physis.changes`, `physis.contradictions`, `physis.diagnose`,
///   `physis.conventions`, `physis.decide` stay: no native equivalent exists.
const NATIVE_PARITY_EXCLUDE: &[&str] = &[
    // Raw file reading: read_file does this better (format-aware, typed).
    "physis.read",
    // Raw text search / listing: grep + glob do this better.
    "physis.find",
    "physis.pack",
    "physis.navigate",
    "physis.inspect",
    "physis.modules",
    "physis.capabilities",
    "physis.tools.list",
    // Plain file listing: read_directory does this better.
    "physis.object.list",
    // Single-file context: read_file + the agent's own judgement.
    "physis.context",
];

/// Areas held back from the `native` tier.
///
/// Measured: these carry the largest catalogue cost while being needed on a
/// minority of turns. Dropping raw text/filesystem duplicates saved only 9% of
/// tool bytes; holding back the heavy areas is where the real reduction is.
/// They stay one `physis.describe {area}` call away, and the `area:ops` tier
/// exposes them when wanted.
const NATIVE_PARITY_HOLD_BACK: &[&str] = &["ops", "interview", "language"];

/// Core tools that must survive the `native` tier even though their area is
/// held back.
///
/// `physis.delegate` is part of the minimum agent loop (it is how an agent
/// escalates), but it lives in the heavy `ops` area. Area-level exclusion
/// would drop a core tool and break the `core ⊆ native` invariant, so this one
/// is exempted by name. Measured cost of keeping it: ~281 bytes.
const NATIVE_TIER_EXEMPT: &[&str] = &["physis.delegate"];

/// Tools the client can satisfy with its own built-ins, or that belong to a
/// held-back area (unless explicitly exempted).
pub fn is_native_duplicate(name: &str) -> bool {
    if NATIVE_TIER_EXEMPT.contains(&name) {
        return false;
    }
    NATIVE_PARITY_EXCLUDE.contains(&name) || NATIVE_PARITY_HOLD_BACK.contains(&area_of(name))
}

/// Catalogue filtered by surface mode.
///
/// Tiers, so an agent pays only for the loop it is actually running:
///
/// - `core`   — the minimum agent loop (see [`MINIMAL_SURFACE`]). 4 tools.
/// - `engineering` — exactly seven read-only structural/context tools, with
///   their full definitions unchanged; discovery convenience, not access control.
/// - `area:<name>` — core plus one functional area (see [`area_of`]).
/// - `native` — everything EXCEPT tools a client with ordinary file/text tools
///   can already do (see [`NATIVE_PARITY_EXCLUDE`]). The right default for a
///   client that ships `read_file` / `grep` / `glob`, which is most of them.
///   Structural tools stay because the host cannot mint canonical ids or
///   traverse the graph.
/// - `full`   — everything, including deprecated aliases. The default when
///   unset, for backwards compatibility.
///
/// `minimal` is accepted as a legacy alias for `core`.
pub fn tools_with_mode(mode: &str) -> Vec<ToolDef> {
    let mode = mode.trim();
    if mode.is_empty() || mode == "full" {
        return tools();
    }
    if mode == "native" {
        return tools()
            .into_iter()
            .filter(|t| !is_deprecated(t.name) && !is_native_duplicate(t.name))
            .collect();
    }
    if mode == "engineering" {
        return tools()
            .into_iter()
            .filter(|t| ENGINEERING_SURFACE.contains(&t.name))
            .collect();
    }
    // Legacy alias: `minimal` predates the area tier.
    let core = if mode == "core" || mode == "minimal" {
        MINIMAL_SURFACE
    } else {
        // `area:<name>`: core + that area.
        if let Some(area) = mode.strip_prefix("area:") {
            let mut extra: Vec<&str> = tools_in_area(area).iter().map(|t| t.name).collect();
            extra.sort_unstable();
            let mut names: Vec<&str> = MINIMAL_SURFACE.to_vec();
            for n in extra {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            // Leak-free: names are all 'static catalogue entries, resolved below.
            return tools()
                .into_iter()
                .filter(|t| names.contains(&t.name))
                .collect();
        }
        MINIMAL_SURFACE
    };
    tools()
        .into_iter()
        .filter(|t| core.contains(&t.name))
        .collect()
}

/// The raw, unfiltered catalogue: every `ToolDef` in declaration order.
fn all_tools() -> Vec<ToolDef> {
    use Access::*;
    fn def(
        name: &'static str,
        description: &'static str,
        access: Access,
        schema: Value,
    ) -> ToolDef {
        ToolDef {
            name,
            description,
            access,
            schema,
            // Resolved here, once, so every consumer reads the same grouping.
            area: area_of(name),
        }
    }
    let obj = |props: Value, required: &[&str]| json!({"type":"object","properties":props,"required":required});
    let mut all = vec![
        def("physis.explore", "one-shot repository understanding (S14): ONE bounded packet composing retrieval hits, verbatim source fragments, dependency/call flow, impact (callers/tests), per-object selection receipts, freshness vs world revision, and budget accounting. Prefer this over search/read/context/explain chains.", ReadOnly,
            obj(json!({"query":{"type":"string"},"focus":{"type":"string"},"budget":{"type":"integer"},"include_source":{"type":"boolean"},"include_flow":{"type":"boolean"},"include_impact":{"type":"boolean"},"exclude":{"type":"array","items":{"type":"string"}}}), &["query"])),
        def("physis.search", "resolve a name to its CANONICAL object id (`file:`/`symbol:`/`package:`) — the handle every other graph tool needs. Combines exact, substring, graph and BM25 (RRF). Reach for this, not text grep, when the next step is structural (relations, impact, callers, tests). `kinds` filters the fused result by entity kind (file, symbol, test, document, service, process, ...).", ReadOnly,
            obj(json!({"q":{"type":"string"},"limit":{"type":"integer"},"kinds":{"type":"array","items":{"type":"string"}}}), &["q"])),
        def("physis.claim", "check one claim against the world: `source --PREDICATE--> target`. Answers verified / refuted / no_evidence — an unknown endpoint is missing evidence, not a refutation. Every verified row carries the edge and the observation seq behind it.", ReadOnly,
            obj(json!({"source":{"type":"string"},"predicate":{"type":"string"},"target":{"type":"string"}}), &["source","predicate","target"])),
        def("physis.context", "bounded context packet for one object (token budget, truncation flag). `resolve_dispatch` adds the call sites that only resolve through a trait/`dyn` receiver, labelled MAY_CALL; without it the caller list stays certain-edge only.", ReadOnly,
            obj(json!({"target":{"type":"string"},"budget":{"type":"integer"},"resolve_dispatch":{"type":"boolean","default":false}}), &["target"])),
        def("physis.context.set", "bounded context for a multi-selection: one packet per object (the budget divided across the set, never below the packet floor) plus the aggregate view — values every object shares, which objects carry rows the others do not, neighbours shared by some but not all, and evidence coverage. A dead or withheld id refuses the whole set and names itself; two spellings of one object are one object; a set the budget cannot cover at the packet floor is refused rather than compiled over budget; a section no packet carries stays unnamed (unknown, not absent).", ReadOnly,
            obj(json!({"objects":{"type":"array","items":{"type":"string"},"minItems":2},"budget":{"type":"integer"},"resolve_dispatch":{"type":"boolean","default":false}}), &["objects"])),
        def("physis.context_stats", "compile a bounded, receipt-carrying context for a query: per-candidate scores + reasons, measured token stats (candidate/selected/dropped, utilization, reduction), strategies that ran. Hard budget never exceeded. Optional `tokenizer` adds exact target-tokenizer accounting (impossibLLM L1): a GGUF path or name resolved over the tokenizer scan roots; a missing/unreadable vocab is reported honestly, never silently skipped. Optional `cache_stable` advances the persistent provider-cache-stable prompt prefix for `session` (canonical id order, append-only history, clock/query last) and reports its hash, generation and reuse ratio; `include_prompt` also returns the full prompt bytes.", ReadOnly,
            obj(json!({"query":{"type":"string"},"budget":{"type":"integer"},"focus":{"type":"string"},"record_receipt":{"type":"boolean"},"clearance":{"type":"string"},"tokenizer":{"type":"string"},"cache_stable":{"type":"boolean"},"session":{"type":"string"},"include_prompt":{"type":"boolean"}}), &["query"])),
        def("physis.find", "alias of search with explicit limit (system-serve parity).", ReadOnly,
            obj(json!({"query":{"type":"string"},"limit":{"type":"integer"}}), &["query"])),
        def("physis.event.put", "record a dated event for a subject: event:<ms> with event_kind and the event's real `at`. Attribution reads these; no event means no claimed cause.", Mutating,
            obj(json!({"subject":{"type":"string"},"kind":{"type":"string"},"text":{"type":"string"},"at":{"type":"string"}}), &["subject","text"])),
        def("physis.accuracy", "aggregate calibration over recorded plan verdicts: met/under/over counts, unverifiable counted separately, met rate. Since-seq filter.", ReadOnly,
            obj(json!({"since_seq":{"type":"integer"}}), &[])),
        def("physis.attribution", "explain a series drop only by dated events on the same subject inside the window ± lag: attributed | unattributed | no-drop | insufficient-history.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"lag_days":{"type":"integer"}}), &["subject"])),
        def("physis.series.put", "append one time-series row: series:<subject>:<period> with value, kpi, optional backdated `at` and source. `seq` stays append order; `at` is when the fact was true.", Mutating,
            obj(json!({"subject":{"type":"string"},"period":{"type":"string"},"kpi":{"type":"string"},"value":{"type":"number"},"at":{"type":"string"},"source":{"type":"string"}}), &["subject","period","value"])),
        def("physis.series", "read a subject's series in period order with step deltas; below `min_periods` (default 8, floor 2) the status is insufficient-history, never a scaled guess. `prefix: true` reads a subject *prefix*, for rows whose period is part of the identity (connectors), taking the value from `value_usd` else the `value=` body token and reporting which source supplied each point.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"window":{"type":"integer"},"prefix":{"type":"boolean","default":false},"min_periods":{"type":"integer","default":8,"minimum":2}}), &["subject"])),
        def("physis.sanctions.ingest", "ingest OpenSanctions-style CSV rows (header: id, name, schema + optional countries/topics/entity) as listed entities and sanctions. Duplicates re-observe; the log stays append-only. Recursive add of tool surface is development-time, not user-time.", Mutating,
            obj(json!({"csv":{"type":"string"},"dataset":{"type":"string"}}), &["csv"])),
        def("physis.operator.put", "declare a domain operator: subject, preconditions (list of `field op value`), cost_eur, lead_days, authority, reversible. Preconditions are evaluated by physis.operator.preview against effective values.", Mutating,
            obj(json!({"name":{"type":"string"},"subject":{"type":"string"},"preconditions":{"type":"array","items":{"type":"string"}},"cost_eur":{"type":"number"},"lead_days":{"type":"integer"},"authority":{"type":"string"},"reversible":{"type":"boolean"},"description":{"type":"string"},"effects":{"type":"array","items":{"type":"string"}}}), &["name","subject"])),
        def("physis.operator.sequence", "ordered plan simulation: evaluate preconditions against effective values, apply each feasible operator's declared effects to a scratch state, and let later steps see the predicted world. feasible | blocked | unverifiable per step and overall; `record: true` appends a plan-sequence receipt. The real world is not mutated.", Mutating,
            obj(json!({"names":{"type":"array","items":{"type":"string"}},"record":{"type":"boolean"}}), &["names"])),
        def("physis.operator.preview", "evaluate an operator's preconditions against effective values: feasible | blocked | unverifiable (missing field). Returns cost, lead time, authority and reversibility with the blockers.", ReadOnly,
            obj(json!({"name":{"type":"string"}}), &["name"])),
        def("physis.impact", "impact chain for one id: BFS over derived edges (any predicate, depth<=5), downstream only. Host/code/service/socket edges from the same world; empty is an honest answer.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"depth":{"type":"integer"}}), &["subject"])),
        def("physis.goal.set", "record a goal as an observation: goal:<kpi>:<subject> with target and floor (default 90% of target). Append-only; scoring is physis.score.", Mutating,
            obj(json!({"subject":{"type":"string"},"kpi":{"type":"string"},"target":{"type":"number"},"floor":{"type":"number"},"period":{"type":"string"}}), &["subject","target"])),
        def("physis.score", "derive met | at-risk | missed | unknown per goal: actual comes from effective values (corrections count), a missing actual is unknown, never missed.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.values", "effective declared fields for any subject: latest body observation with typed corrections (set:<field>) applied in log order, each value carrying the seq that supplied it. Works for stores, SKUs, staff, parameters — the grammar is generic.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"until_seq":{"type":"integer"}}), &["subject"])),
        def("physis.as_of", "answer a question against the world as it stood at `until_seq`: the snapshot is rebuilt from the log prefix (entities, edges, answers), then the live snapshot is restored. Read-only.", ReadOnly,
            obj(json!({"question":{"type":"string"},"until_seq":{"type":"integer"},"limit":{"type":"integer"}}), &["question","until_seq"])),
        def("physis.route", "plan a deterministic one-day visit route for one rep over distribution stores (nearest-neighbour + 2-opt, road factor 1.25, 55 km/h, windows and day capacity). HEURISTIC, not optimal: ordered stops with leg km/arrive/wait/late and open opportunity, total km and drive hours, `hq` as \"lat,lon\". Stores without coordinates are counted, not invented. `record: true` appends a plan:<ms> receipt (objective, constraints, expected visits/opportunity, stop list) and switches the result to Mutating.", Mutating,
            obj(json!({"rep":{"type":"string"},"max_stops":{"type":"integer"},"day_start":{"type":"string"},"day_end":{"type":"string"},"service_min":{"type":"integer"},"record":{"type":"boolean"},"hq":{"type":"string"}}), &["rep"])),
        def("physis.rerank", "bi-encoder cosine rerank over candidate strings (CLM-style: embed query + candidates, rank by cosine similarity). Model: multi-qa-mpnet-base-dot-v1 (6/6 tool-selection accuracy). Returns ranked candidates with scores. Requires sentence-transformers (omo or install locally).", ReadOnly,
            obj(json!({"query":{"type":"string"},"candidates":{"type":"array","items":{"type":"string"}}}), &["query","candidates"])),
        def("physis.pack", "context pack for a target (system-serve parity). `resolve_dispatch` adds labelled MAY_CALL callers.", ReadOnly,
            obj(json!({"target":{"type":"string"},"budget":{"type":"integer"},"resolve_dispatch":{"type":"boolean","default":false}}), &["target"])),
        def("physis.read", "read a file INSIDE the workspace root (symlink-resolved confinement, byte-capped). Accepts a workspace-relative path or a canonical `file:<rel>` id. `offset` (1-indexed line) + `limit` read a line window, so reaching the back of a large file costs one bounded call instead of re-reading the head; the response reports the window, a `continuation` offset when more remains, and a `digest`. Pass that digest back as `if_digest` and an unchanged file answers `{unchanged:true}` instead of the body — `force` overrides.", ReadOnly,
            obj(json!({"path":{"type":"string"},"max_bytes":{"type":"integer"},"offset":{"type":"integer"},"limit":{"type":"integer"},"if_digest":{"type":"string"},"force":{"type":"boolean","default":false}}), &["path"])),
        def("physis.changes", "what changed since a point in the observation log: observations with seq >= `since_seq`, plus the resulting world revision. Default 20 summary rows; include_bodies and body_cap request bounded bodies. The cheap way to poll for change — `physis.history` only substring-matches subjects and cannot page forward.", ReadOnly,
            obj(json!({"since_seq":{"type":"integer"},"until_seq":{"type":"integer"},"limit":{"type":"integer","minimum":1,"maximum":5000,"default":20},"include_bodies":{"type":"boolean","default":false},"include_props":{"type":"boolean","default":false},"body_cap":{"type":"integer","minimum":100,"maximum":4096},"source":{"type":"string"},"clearance":{"type":"string"}}), &[])),
        def("physis.pipelines", "ingestion pipeline registry derived from the append-only log: per source, observation count, seq range, last timestamp, producers and classes seen. Counts are observations, not certified truth. The answer to \"what fed this world, and when?\".", ReadOnly,
            obj(json!({}), &[])),
        def("physis.pipeline.expect", "record the ingestion contract a source is held to: cadence in hours and an owner. Append-only; `physis.pipelines` derives the stale verdict by comparing the newest expectation with the newest observation of that source.", Mutating,
            obj(json!({"source":{"type":"string"},"cadence_h":{"type":"number"},"owner":{"type":"string"}}), &["source","cadence_h"])),
        def("physis.task.plan", "append a task row (task:<id>): assignee, store, text, due_days, status open|done|blocked. Append-only: the latest row per id is the current state; nothing is edited.", Mutating,
            obj(json!({"id":{"type":"string"},"assignee":{"type":"string"},"store":{"type":"string"},"text":{"type":"string"},"due_days":{"type":"integer"},"status":{"type":"string"}}), &[])),
        def("physis.document.ingest", "ingest a text document as a doc:<name> observation (bounded 16k chars): the document console's write path. Tags are optional; the log keeps the bytes and the provenance.", Mutating,
            obj(json!({"name":{"type":"string"},"text":{"type":"string"},"tag":{"type":"string"}}), &["name","text"])),
        def("physis.actor.manage", "manage actor tokens in .physis-next/actors.json (mode 600): list (masked), add, rotate (revokes the actor's old tokens), remove. A generated token is returned once; the engine reads the file at startup.", Mutating,
            obj(json!({"op":{"type":"string"},"actor":{"type":"string"},"clearance":{"type":"string"},"token":{"type":"string"}}), &["op"])),
        def("physis.settings.set", "save a local setting (e.g. llm.api_key, llm.base_url) to .physis-next/settings.json — outside the append-only log, file mode 600, values never echoed back.", Mutating,
            obj(json!({"key":{"type":"string"},"value":{"type":"string"}}), &["key","value"])),
        def("physis.provider.list", "configured LLM provider (id, base_url, model, key presence, clearance, declared modalities) plus every preset id the resolver understands. Keys are never returned; nothing is probed (no request is opened).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.provider.set", "save one provider for the server-side assistant: id must be a resolver preset; key/base_url/model are stored in .physis-next/settings.json (mode 600), never echoed and never in the log. clearance caps the context packet; modalities declares text|vision|audio|tools.", Mutating,
            obj(json!({"id":{"type":"string"},"base_url":{"type":"string"},"model":{"type":"string"},"key":{"type":"string"},"clearance":{"type":"string"},"modalities":{"type":"array","items":{"type":"string"}},"timeout_secs":{"type":"integer"}}), &["id"])),
        def("physis.provider.probe", "open one request to the configured provider — or to a named preset with `id` — and report ready/not-ready with the reason. A named preset without its conventional key is reported unprobed, never guessed. Explicit only: nothing probes a provider on load.", External,
            obj(json!({"id":{"type":"string"}}), &[])),
        def("physis.assistant.ask", "ask the configured model about a world object: builds a token-budgeted, clearance-filtered context packet, sends it server-side through a provider chain, and returns the answer with provider, citations (canonical ids), token accounting and every attempt. `media` attaches images or audio (base64, capped) only where the provider's wire and declared modality allow it; audio without a multimodal provider falls back to the local transcriber. The answer is advisory: not evidence, not stored, and any action it proposes must go through a staged action receipt.", External,
            obj(json!({"question":{"type":"string"},"object":{"type":"string"},"budget":{"type":"integer"},"clearance":{"type":"string","enum":["public","internal","restricted","secret"]},
                "fallback":{"type":"array","items":{"type":"string"}},
                "media":{"type":"array","items":{"type":"object","properties":{"mime":{"type":"string"},"data_b64":{"type":"string"}},"required":["mime","data_b64"]}}}), &["question"])),
        def("physis.learning", "loop telemetry: count transition:/run: rows, plan verdicts (and how many are not met) and context receipts. Counts observations only; no promotion happens here.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.confidence", "quality of a subject's numbers (item 9): worst declared method (measured|reported|modelled|negotiated|estimate), precision (exact|band|rounded), as_of, and a tier. Missing props are unknown, never assumed exact.", ReadOnly,
            obj(json!({"subject":{"type":"string"}}), &["subject"])),
        def("physis.cache_economics", "derive cache economics from W1 context receipts: runs, hits, hit rate, selected/saved token estimates, invalidations. Estimates are labelled, never billed amounts.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.settings.get", "read saved settings with secret values masked. The file is local; the log keeps no secret.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.globe.project", "project latest visible observations as selectable subject/seq/kind/source/class features, nullable lat/lon, unmapped/withheld counts and canonical relation choices. No inferred coordinates or ingestion; actor-capped and as-of filtered.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"clearance":{"type":"string","enum":["public","internal","restricted","secret"]},"until_seq":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":1000}}), &[])),
        def("physis.globe.map", "read-only, non-executable mapping proposal using canonical ontology vocabulary and typed endpoints. Cited seqs must be visible, in the as-of bound and belong to either endpoint. Never commits an edge, ontology edit or staged act.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"target":{"type":"string"},"predicate":{"type":"string"},"evidence":{"type":"array","items":{"type":"integer","minimum":1},"minItems":1,"maxItems":100},"clearance":{"type":"string","enum":["public","internal","restricted","secret"]},"until_seq":{"type":"integer","minimum":0}}), &["subject","target","predicate","evidence"])),
        def("physis.globe.commit", "record a previously validated mapping as ONE asserted `link:` observation, only with explicit confirm:true. Re-validates the same ontology types, clearance and cited seqs first, so stale or withheld evidence is refused. Appends evidence, never edits ontology, never creates a folded edge or an executable act; the UI draws it dashed.", Mutating,
            obj(json!({"subject":{"type":"string"},"target":{"type":"string"},"predicate":{"type":"string"},"evidence":{"type":"array","items":{"type":"integer","minimum":1},"minItems":1,"maxItems":100},"clearance":{"type":"string","enum":["public","internal","restricted","secret"]},"until_seq":{"type":"integer","minimum":0},"confirm":{"type":"boolean"}}), &["subject","target","predicate","evidence","confirm"])),
        def("physis.link.assert", "assert a link between two ids as its own observation (link:<ts>); drawn dashed by the graph UI. Not a folded relation — the engine's vocabulary stays closed.", Mutating,
            obj(json!({"from":{"type":"string"},"to":{"type":"string"},"label":{"type":"string"},"quote":{"type":"string"},"evidence":{"type":"array","items":{"type":"integer"}}}), &["from","to"])),
        def("physis.act_verify", "verify a recorded plan:<id> against effective values in this world: executed visits (last_visit_days <= 7) and opportunity, tolerance in %; missing store values are unverifiable, never under. Appends plan-verdict:<id> for the accuracy panel.", Mutating,
            obj(json!({"plan":{"type":"string"},"tolerance_pct":{"type":"number"}}), &["plan"])),
        def("physis.harness.list", "probe which coding harnesses and tools exist on this host (bash, git, cargo, node, opencode, hermes, cline, claude, codex, python3) plus every registered delegation adapter with its declared capabilities and text-only modalities. `probe: true` runs `<bin> --version` bounded and records the answer; without it, availability is a PATH fact and capabilities stay declared, not verified. Read-only.", ReadOnly,
            obj(json!({"probe":{"type":"boolean","default":false}}), &[])),
        def("physis.terminal.run", "run an argv command inside the world root and return its bounded stdout/stderr with the exit code. Execution is confined by Linux bubblewrap, the same sandbox the CLI uses: PHYSIS_ALLOW_TERMINAL=1 and the sandbox are both required, and missing bubblewrap or failed namespace setup is refused — never an unconfined fallback. Every command is logged as run:<argv> with its exit code, never its output. Optional expect_* declares a postcondition the world must satisfy afterwards (path present/absent, exact content, matching line count); it is checked AFTER the run and reported in `postcondition`, because a process cannot be prevented from changing the world — the same report-only limit as `physis act check`.", Mutating,
            obj(json!({"cmd":{"type":"array","items":{"type":"string"}},"timeout_s":{"type":"integer"},
                "expect_present":{"type":"array","items":{"type":"string"}},
                "expect_absent":{"type":"array","items":{"type":"string"}},
                "expect_content":{"type":"array","items":{"type":"string"}},
                "expect_count":{"type":"array","items":{"type":"string"}}}), &["cmd"])),
        def("physis.ontology.edit", "arbitrary world-ontology surgery: add an entity kind or relation to <world>/.physis/ontology.json. Validation runs before the write; a schema that fails its own checks is refused. Governs checks/export, not folded edge derivation (kernel-gated).", Mutating,
            obj(json!({"op":{"type":"string"},"id":{"type":"string"},"name":{"type":"string"},"props":{"type":"array","items":{"type":"string"}},"from":{"type":"string"},"to":{"type":"string"}}), &["op","id","name"])),
        def("physis.pipeline.enforce", "turn a broken ingestion contract into work: for every source past its recorded cadence, append one open task (id stale-<source>) unless an open one exists. Idempotent; closure uses physis.task.plan status=done.", Mutating,
            obj(json!({}), &[])),
        def("physis.ontology.proposals", "vocabulary from usage: group asserted links by (verb, endpoint kinds) and propose a relation once the same claim repeats (min_count, default 2). Each proposal carries a schema diff and the evidence link seqs; promotion stays explicit and records that evidence.", ReadOnly,
            obj(json!({"min_count":{"type":"integer"}}), &[])),
        def("physis.ontology.promote", "promote an asserted link into declared vocabulary: requires both endpoint kinds to exist in the world ontology, refuses dangling relations, writes the relation and records an ontology-change observation. Folded edges remain kernel-gated.", Mutating,
            obj(json!({"from":{"type":"string"},"to":{"type":"string"},"label":{"type":"string"},"evidence":{"type":"array","items":{"type":"integer"}}}), &["from","to"])),
        def("physis.inspect", "architecture inventory: packages, modules, symbols, tests, entities, relations.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.interview", "technical knowledge as atomic primitives (Kubernetes, Rust, architecture) plus composed recipes. Verbs: q (direct answer + primitives + commands + failure modes), arch (architecture with why each primitive exists), quiz (grade with `answer`), prim (one primitive, 30s or deep), related (concept graph), cheat (one line per primitive under a budget).", ReadOnly,
            obj(json!({"verb":{"type":"string"},"target":{"type":"string"},"track":{"type":"string"},"answer":{"type":"string"},"budget":{"type":"integer"},"depth":{"type":"string"},"llm":{"type":"boolean"}}), &["verb"])),
        def("physis.capabilities", "workspace + catalogue + adapter capabilities.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.health", "structured subsystem status (store, search, reasoning, delta, registry, adapters, workspace).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.control.status", "read-only operator projection of the loop ledgers: queue lifecycle, gate verdicts (PASS/FAIL/UNVERIFIABLE kept apart), blockers and the event tail. No writes, no model calls.", ReadOnly,
            obj(json!({"tail":{"type":"integer","minimum":0,"maximum":200}}), &[])),
        def("physis.control.fleet", "read-only queue rows: id, kind, status, host, gate. No writes.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.control.lab", "read-only experiment findings: total/pass/fail and the newest rows. No writes, no model calls.", ReadOnly,
            obj(json!({"tail":{"type":"integer","minimum":0,"maximum":200}}), &[])),
        def("physis.control.brief", "one deterministic operator brief: queue, three-valued gates, lab findings, blockers, and the next action (blocker > failing finding > failing gate). Spawns the bounded AoE probe and reads AOS state; no writes, no model calls.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.control.check", "one line per control source (queue, results, repair, day-loop, lab, aoe, aos) with availability and the reason when absent. Read-only; bounded external probe.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.control.cues", "cue-triggered delivery from the persisted ledgers: failure returns matching repair packets and the newest matching FAIL rows; file returns invariants, repairs, FAIL rows and the last fix for a path; release returns version, tags, the last release note and recorded constraints; resume reconstructs queue, receipt, blockers and the last events from evidence, not a summary. Read-only, no model calls.", ReadOnly,
            obj(json!({"failure":{"type":"string"},"file":{"type":"string"},"release":{"type":"boolean"},"resume":{"type":"boolean"},"limit":{"type":"integer","minimum":1,"maximum":50}}), &[])),
        def("physis.control.explain", "why a card is in this state: its queue row, the recorded verdict rows (PASS/FAIL/UNVERIFIABLE kept apart) with `path:line` citations, the Lab finding and the repair packet. Optional `against` names one receipt file to compare with the newest: only verdict, why, session and goal are reported as changed. A `done` card with no verdict row reports `none`, not PASS. Read-only, no model calls.", ReadOnly,
            obj(json!({"id":{"type":"string"},"against":{"type":"string"}}), &["id"])),
        def("physis.usage", "per-session MCP tool usage: calls, request bytes, response text bytes, structured bytes, and compact savings. Reports the live session when served over MCP; reads the bounded append-only summary history when called through the CLI.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.recall", "remembered outcomes (`note:` observations) ranked by term match then recency, with actor/outcome/seq/time/age. Default is the current-state fold: a note that a later note names in `supersedes` is history and is withheld (`superseded_hidden` counts it), while competing successors of one predecessor are both returned with `conflicts_with` — never resolved by recency. `history=true` returns the full lineage instead. `as_of` is a transaction-time cut: observations after that seq are invisible, including successor pointers, so the note current at that cut is returned (the response echoes `as_of` and `head_seq`). `verify` checks every repo path a note cites against the world and returns the ones the world no longer knows (`stale`) — a citation check, not a proof. `max_age_days` enforces a decay policy. `semantic` ranks by embedder similarity instead of terms; on by default when the selected embedder is semantic (auto-degrades to lexical otherwise, and the response reports what ran).", ReadOnly,
            obj(json!({"query":{"type":"string"},"limit":{"type":"integer"},"verify":{"type":"boolean"},"max_age_days":{"type":"integer","minimum":0},"semantic":{"type":"boolean"},"history":{"type":"boolean"},"as_of":{"type":"integer","minimum":0}}), &[])),
        def("physis.note_conflicts", "candidate conflicts between remembered notes, for a person to judge. Report-only and deterministic: unlike `physis.contradictions` (stored hypotheses) and `physis.corpus.contradictions` (caller-structured claims), this scans free-text notes and raises a pair only when the notes share at least two rare subject words (and 40% of the shorter note's content words) AND a concrete signal fires — a differing number, a differing unit with the same number, a negation asymmetry, a differing modality, or an antonym. Revision chains are skipped (a revision is not a conflict). `truncated` says the cap was reached; it is not proof of a contradiction.", ReadOnly,
            obj(json!({"limit":{"type":"integer","minimum":1,"maximum":2000,"default":100}}), &[])),
        def("physis.history", "query the observation log (newest first, structured rows).", ReadOnly,
            obj(json!({"query":{"type":"string"},"limit":{"type":"integer"}}), &[])),
        def("physis.subject", "provenance chain for one subject id: rows with subject==id and corrections naming it (ref), incl. verdict rows and context receipts.", ReadOnly,
            obj(json!({"subject":{"type":"string"},"path":{"type":"string"},"until_seq":{"type":"integer"},"limit":{"type":"integer"}}), &["subject"])),
        def("physis.remember", "record an outcome note as an observation. Reported evidence — never certified truth. `supersedes` names an earlier note seq this one revises: the log stays append-only, the predecessor becomes history, and recall hides it by default. The seq must be a recorded note; if it already has another successor, both are kept and recall reports the conflict instead of picking a winner. Optional structured payloads (WO-9): `transition` {action, state_before, state_after, outcome} also appends a `transition:<action>` observation so the deterministic transition cache sees it immediately; `invariant` appends `invariant:<text>`; `trace` appends `decision:<seq>`. All optional — the base {text, actor, outcome} contract is unchanged.", Mutating,
            obj(json!({"text":{"type":"string"},"outcome":{"type":"string"},"actor":{"type":"string"},"subject":{"type":"string"},"supersedes":{"type":"integer"},"fields":{"type":"object"},"transition":{"type":"object"},"invariant":{"type":"string"},"trace":{"type":"object"}}), &["text","actor"])),
        def("physis.memory.retire", "retire a remembered note: it stops being current evidence but stays in the append-only log, and history recall still returns it. Retirement is recorded as its own control observation (`memory-retire:<seq>`); the target note is never rewritten, and `as_of` before the retirement sees it current again.", Mutating,
            obj(json!({"seq":{"type":"integer","minimum":0},"reason":{"type":"string"}}), &["seq"])),
        def("physis.memory.purge", "purge a remembered note from recall entirely while keeping the append-only log intact: purged notes are hidden even from history recall. Recorded as `memory-purge:<seq>`; the observation bytes are not deleted. Administrative — prefer retire when the history may still matter.", Mutating,
            obj(json!({"seq":{"type":"integer","minimum":0},"reason":{"type":"string"}}), &["seq"])),
        def("physis.object.write", "canonical write path for a file object: validates the `file:<rel>` id (no escape), atomically writes, appends a provenance observation, re-observes, and returns a receipt (bytes, symbol delta, observations added, revision). The only write path; every surface shares it. Optional `expected_hash`: when present, the write refuses unless the file is still at that Act fingerprint (optimistic concurrency); absent means last-writer-wins as before. A mismatch refusal names the hash the file is actually at, so a caller retries with it.", Mutating,
            obj(json!({"id":{"type":"string"},"content":{"type":"string"},"expected_hash":{"type":"string"}}), &["id","content"])),        def("physis.object.write_symbol", "write one symbol's bytes instead of the whole file: the id is a symbol id (`symbol:<rel>::<name>`), the symbol's exact byte range is located in the live file, only those bytes are replaced, and the write goes through the same canonical path as `physis.object.write` (atomic write, provenance observation, re-observe, receipt). Optional `expected_hash`: the token is the *file's* (`physis.object.get` on `file:<rel>` reports it) and a stale one refuses before the splice, leaving the file byte-identical. Refuses without writing when the symbol cannot be located exactly.", Mutating,
            obj(json!({"id":{"type":"string"},"content":{"type":"string"},"expected_hash":{"type":"string"}}), &["id","content"])),        def("physis.predict", "prior evidence for a command: matching past runs + reported failure rate.", ReadOnly,
            obj(json!({"argv":{"type":"array","items":{"type":"string"}}}), &["argv"])),
        def("physis.dependencies", "what depends on X, one hop by default. `depth` (up to 5) walks transitively breadth-first and reports each dependent's hop plus a `truncated` flag, so \"what is downstream of this change\" is one bounded call instead of a chain of them. `max_nodes` caps the answer (default 50). `granularity=package` rolls file ids up to their owning crate — that is what \"which crates depend on this\" asks.", ReadOnly,
            obj(json!({"target":{"type":"string"},"depth":{"type":"integer","minimum":1,"maximum":5,"default":1},"max_nodes":{"type":"integer","minimum":1,"maximum":500,"default":50},"granularity":{"type":"string","enum":["file","package"],"default":"file"}}), &["target"])),
        def("physis.navigate", "resolve module:<id> to its quarry home + descriptor.", ReadOnly,
            obj(json!({"target":{"type":"string"}}), &["target"])),
        def("physis.federate", "answer one relations query across several roots at once (in-memory world from `observe_roots`): `target` with `predicate` and a `roots` array. Ids keep their `r0:`/`r1:` root tags, so a row says which world it came from.", ReadOnly,
            obj(json!({"target":{"type":"string"},"predicate":{"type":"string"},"roots":{"type":"array","items":{"type":"string"}}}), &["target","predicate","roots"])),
        def("physis.modules", "list federation modules + harness adapters.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.ontology.schemas", "list ontology schema names (bounded registry surface).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.ontology.entity", "get one entity definition by id from the default ontology.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.ontology.related", "list relation ids outgoing from an entity id in the default ontology.", ReadOnly,
            obj(json!({"from":{"type":"string"}}), &["from"])),
        def("physis.ontology.find", "find entity ids in the default ontology by a property name.", ReadOnly,
            obj(json!({"prop":{"type":"string"}}), &["prop"])),
        def("physis.ontology.check", "typed-relation violations the fold found against the active ontology (domain/range/cardinality), each with the observation seq behind it, plus stale fingerprints: file records whose declared hash no longer matches the file they name (actual: null means gone or outside the tree). Report-only: a violation never silently drops the edge.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.delegate", "spawn a REGISTERED harness adapter (jev-review/hermes/opencode/commandcode) with bounded args. Registry-resolved; caller cannot name binaries.", External,
            obj(json!({"id":{"type":"string"},"args":{"type":"array","items":{"type":"string"}}}), &["id"])),
        def("physis.transcribe", "transcribe a local audio file with whisper.cpp and record the text as evidence: one `doc:<rel>::t{secs}` observation per timestamped segment (or one `doc:<rel>::transcript` for unstamped output), model named in provenance. Runs only the local binary; never leaves the machine. Idempotent per segment; `redo` appends a revision.", External,
            obj(json!({"file":{"type":"string"},"model":{"type":"string"},"redo":{"type":"boolean"}}), &["file"])),
        def("physis.explain", "deterministic structural answer (depends-on / used-by / tests / search). `verbose` additionally surfaces the interpretation trace when the runtime produces one; when it does not, the tool says so explicitly rather than inventing a trace.", ReadOnly,
            obj(json!({"question":{"type":"string"},"verbose":{"type":"boolean"}}), &["question"])),
        def("physis.tests_for", "tests related to an object.", ReadOnly,
            obj(json!({"target":{"type":"string"}}), &["target"])),
        def("physis.diff", "structural diff between two git refs.", ReadOnly,
            obj(json!({"from":{"type":"string"},"to":{"type":"string"}}), &["from","to"])),
        def("physis.whatif", "evaluate a counterfactual branch without writing: suppress observation seqs and/or add labelled hypotheses, refold under the canonical ontology, and report the diff, constraint verdicts, unresolved assumptions and the revision-pinned scenario id. Nothing canonical is mutated; the answer is a hypothetical, not a prediction of the world. Pass `base_revision` to pin the evaluation to a specific world revision; a mismatch refuses with a typed error.", ReadOnly,
            obj(json!({
                "focus": {"type":"string"},
                "suppress": {"type":"array","items":{"type":"integer"},"maxItems":32},
                "suppress_edges": {"type":"array","maxItems":16,"items":{"type":"object","properties":{"source":{"type":"string"},"predicate":{"type":"string"},"target":{"type":"string"}},"required":["source","predicate","target"]}},
                "hypothesize": {"type":"array","maxItems":16,"items":{"type":"object","properties":{"subject":{"type":"string"},"body":{"type":"string"}},"required":["subject"]}},
                "base_revision": {"type":"string"}
            }), &["focus"])),
        def("physis.retract", "preview or append a retraction decision. `operation: retract` with `from`/`to` (and optional `casefile`) returns the counterfactual report and the sha256 `digest` the world currently authorizes; nothing is written unless `record: true` AND that digest is passed back with `reason` and `authorized_by`. `operation: revoke` with `revoke: <retraction seq>` previews or appends the withdrawal that returns the rows to the fold. History is append-only: a retraction and its revoke stay in the log. This is the write sibling of the read-only `physis.tms`; two access classes on one tool would be a contradiction.", Mutating,
            obj(json!({
                "operation": {"type":"string","enum":["retract","revoke"]},
                "from": {"type":"integer"},
                "to": {"type":"integer"},
                "digest": {"type":"string"},
                "reason": {"type":"string"},
                "authorized_by": {"type":"string"},
                "claims": {"type":"array","items":{"type":"string"},"maxItems":64},
                "walk": {"type":"string"},
                "casefile": {"type":"string"},
                "revoke": {"type":"integer"},
                "record": {"type":"boolean"}
            }), &["operation"])),
        def("physis.tms", "truth maintenance for a retracted seq range: refold the log without seqs `from`..`to` under the SAME ontology and classify every affected derived edge — lost (no surviving premise), weakened (fewer/different premises, confidence and validity window change), survived-as-asserted (an observation now states it outright), unchanged (counted). Each row carries the premise seqs that justified it, so the answer is `why this conclusion existed`, not a confidence score. Optional `casefile` (workspace-relative JSON) links the casefile's claims to the observations they rest on as COUNTERFACTUAL premises, so retracting a premise reports the claim lost with that seq instead of `affected=0`; the link report names every claim it refused to link and why. Counterfactual: nothing is written.", ReadOnly,
            obj(json!({"from":{"type":"integer"},"to":{"type":"integer"},"casefile":{"type":"string"},"preview_base":{"type":"string","description":"Optional: 'capture' returns a pin over the evaluated evidence. Pass the returned pin to refuse if the input changes."}}), &["from"])),
        def("physis.observe", "scan a tree into the append-only observation log and return what the pass found. The CLI's `physis observe`; without this an MCP client can read a world and write objects into it but cannot make one.", Mutating,
            obj(json!({"path":{"type":"string"},"max_files":{"type":"integer"}}), &[])),
        def("physis.invariants", "evaluate kernel invariants over the snapshot.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.object.list", "list snapshot objects (optionally by kind: file/symbol/package/commit/dep/dir/adapter/branch/test).", ReadOnly,
            obj(json!({"kind":{"type":"string"},"limit":{"type":"integer"}}), &[])),
        def("physis.object.get", "get one object by id (file:…, symbol:…, package:…) + its incident relations. A `file:` object also carries `hash`, the token `physis.object.write` accepts as `expected_hash`, so read-then-write needs no refused write to learn it. Pass `ids: [...]` to fetch many in one call; a missing id is reported per-row rather than failing the whole call.", ReadOnly,
            obj(json!({"id":{"type":"string"},"ids":{"type":"array","items":{"type":"string"}}}), &[])),
        def("physis.object.relations", "incident edges of an object, optionally filtered by predicate (CHANGED_IN, IMPORTS, DEPENDS_ON, CALLS, DEFINES, IMPLEMENTS, DERIVED_FROM…). Paged: pass `offset`/`limit`; the response carries `page` {total, offset, returned, truncated, next_offset}.", ReadOnly,
            obj(json!({"id":{"type":"string"},"predicate":{"type":"string"},"offset":{"type":"integer"},"limit":{"type":"integer"}}), &["id"])),
        def("physis.object.patch", "append-only object mutation log: each op (add|remove|link|annotate|delete) is recorded in the append-only observation log (source mcp:physis.object.patch, certified:false). It does NOT edit source files and does NOT write the graph in place — mutations re-derive from the log. Destructive ops (delete) accepted but flagged + recorded-only.", Mutating,
            obj(json!({"id":{"type":"string"},"ops":{"type":"array"}}), &["id","ops"])),
        def("physis.nav.query", "navigation: where am I, what surrounds this object, where can I move? (find + incident relations, structured).", ReadOnly,
            obj(json!({"query":{"type":"string"},"limit":{"type":"integer"}}), &["query"])),
        def("physis.delta.compare", "structural diff between two git refs + affected dependencies and related tests.", ReadOnly,
            obj(json!({"from":{"type":"string"},"to":{"type":"string"}}), &["from","to"])),
        def("physis.delta.affected", "what a change to an object affects: callers, related tests, invariants at risk. Callers come from the CALLS graph, which resolves same-file, cross-file, imported, inherent-impl and uniquely-resolvable trait calls across the workspace. An ambiguity is reported as a labelled MAY_CALL candidate under `may_call_candidates`, never silently promoted to a certain edge, so a caller you see in `used_by` is a caller that exists. Callers are paged: pass `offset`/`limit`; the response carries `page` {total, offset, returned, truncated, next_offset}. Still unresolved, and therefore absent rather than guessed: receiver types that need data-flow analysis (field-access chains, `match` bindings, generic instantiation), macros, `dyn` dispatch, and a trait method with several impls.", ReadOnly,
            obj(json!({"target":{"type":"string"},"offset":{"type":"integer"},"limit":{"type":"integer"}}), &["target"])),
        def("physis.hypothesis.propose", "propose a hypothesis (stored with deterministic embedding; status=candidate). Evidence is appended separately.", Mutating,
            obj(json!({"statement":{"type":"string"}}), &["statement"])),
        def("physis.hypothesis.list", "list stored hypotheses with status/coherence/fitness. Paged: pass `offset`/`limit`; the response carries `page` {total, offset, returned, truncated, next_offset}.", ReadOnly,
            obj(json!({"offset":{"type":"integer"},"limit":{"type":"integer"}}), &[])),
        def("physis.hypothesis.get", "one hypothesis: full evidence, predictions, revisions.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.hypothesis.about", "reverse reasoning query: which hypotheses cite this object, and which evidence only mentions it. Attachment is exact — evidence whose source equals the object id; claim-text mentions and sources that resolve to no object are listed separately, never counted as support.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.hypothesis.evidence", "append traceable evidence (polarity supports|contradicts) to a hypothesis.", Mutating,
            obj(json!({"id":{"type":"string"},"claim":{"type":"string"},"source":{"type":"string"},"polarity":{"type":"string"},"weight":{"type":"integer"}}), &["id","claim","source","polarity"])),
        def("physis.hypothesis.graph", "read projection over the observation log: the proposal -> evidence -> verdict chain for one hypothesis, ordered by seq. Wires the reasoning edges the HUD history shows chronologically into a queryable graph.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.hypothesis.accept", "authority-driven status transition (candidate/supported -> certified); emits a verdict observation.", Mutating,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.hypothesis.reject", "authority-driven status transition (-> failed); refutes a hypothesis by authority, emits a verdict observation.", Mutating,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.hypothesis.validate", "signal-gated read step before accept: reports coherence/fitness/evidence tallies and the current predictive-signal status. No signal exists yet (model routing killed by measurement, HALF_WIRED row 5), so acceptance stays authority-driven - run this to inspect whether a signal-gated gate could one day fire, then physis.hypothesis.accept certifies by authority.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.config.set", "set a workspace config knob (query_limit, ctx_budget, diff_depth, history_limit, embed_dim); persists only changed keys.", Mutating,
            obj(json!({"key":{"type":"string"},"value":{"type":"integer"}}), &["key","value"])),
        def("physis.task.list", "list tracked agent tasks (worktrees/).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.task.get", "task details: goal, affected entities, expected tests, invariants.", ReadOnly,
            obj(json!({"task_id":{"type":"string"}}), &["task_id"])),
        def("physis.action.run", "record the canonical physis CLI command for a registry-validated module action (deterministic-record only; no subprocess; see physis.action.execute for execution).", External,
            obj(json!({"module":{"type":"string"},"action":{"type":"string"},"args":{"type":"array"}}), &["module","action"])),
        def("physis.action.execute", "execute a registry-validated module action as a bounded physis CLI subprocess (cwd=workspace root, hard timeout; only the physis binary is invoked — no shell, no arbitrary bins). Captures bounded stdout/stderr. Long-running-op P1.", External,
            obj(json!({"module":{"type":"string"},"action":{"type":"string"},"args":{"type":"array"},"timeout_secs":{"type":"integer"}}), &["module","action"])),
        def("physis.flow.propose", "propose a write and get a token. Stores the exact bytes and their sha256 beside the proposal and executes nothing: this is how an agent asks, not how it acts. `reason` and `scenario` are recorded so an approval can be traced back to the branch that justified it.", External,
            obj(json!({"target":{"type":"string"},"content":{"type":"string"},"op":{"type":"string"},"reason":{"type":"string"},"scenario":{"type":"integer"}}), &["target","content"])),
        def("physis.flow.list", "proposals with status, proposer, reason and scenario. Read-only: approval is a separate, explicit call.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.flow.approve", "with `confirm:true`, execute a proposal and record who approved it; without it, show the proposal and execute nothing. Refuses when the proposed content no longer hashes to the proposed sha256 (TOCTOU), so the bytes executed are the bytes reviewed. Approval is bound to the caller's bearer token: a token shared between a human and an agent cannot distinguish them, and the recorded actor says so rather than inventing a name. With `require_unchanged:true` it refuses when the world gained observations since the proposal, so a decision made on older evidence is not executed silently.", External,
            obj(json!({"token":{"type":"string"},"confirm":{"type":"boolean"},"require_unchanged":{"type":"boolean"}}), &["token"])),
        def("physis.flow.verify", "compare the target file's current hash against the approved content: MATCH, or DIVERGED (with `reason` naming an absent file). Never guesses — a target that cannot be read is a divergence, never a pass.", External,
            obj(json!({"token":{"type":"string"}}), &["token"])),
        def("physis.test.run", "the kernel invariant gate: evaluates physis-kernel invariants over the CURRENT SNAPSHOT (observation-log integrity, e.g. monotonicity) and reports pass/fail per invariant. This means snapshot/kernel invariants — NOT the caller's project test suite: no cargo test runs, no subprocess, the workspace's own tests are not executed.", External,
            obj(json!({}), &[])),
        def("physis.tools.list", "dynamic tool catalogue from the registry: modules, capabilities, lenses, actions, and which map to live MCP tools.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.guide", "WHICH TOOL: routes a task to the cheapest tool. If the client has its own read_file/grep/glob, use those for raw file reading and text matching — physis deliberately does not re-offer them. Use physis when you need a CANONICAL id (`file:`/`symbol:`/`package:`), STRUCTURAL edges (who calls this, what imports it), IMPACT of a change (blast radius, guarding tests, invariants at risk), or the project's own conventions, history, and decisions. Returns the routing table for this client's surface.", ReadOnly,
            obj(json!({"task":{"type":"string"}}), &[])),
        def("physis.describe", "progressive disclosure: describe a tool (`name`), list the tools in an `area`, or list every `area` with tool counts. Use this to page in capability from a narrow surface instead of loading the whole catalogue.", ReadOnly,
            obj(json!({"name":{"type":"string"},"area":{"type":"string"}}), &[])),
        def("physis.decide", "structured choice over candidates you supply. Each option is `\"id|description\"`. This SELECTS among the options you pass — it never generates text, never invents options, and never calls a language model on the decision path. Returns the decision trace: per-candidate probabilities, selected id, backend, confidence, and the escalation path. Runs the deterministic escalation cascade rebuilt from current config on every call (no restart needed).", ReadOnly,
            obj(json!({"state":{"type":"string"},"question":{"type":"string"},"options":{"type":"array","items":{"type":"string"}}}), &["state","options"])),
        def("physis.loop.decide", "advisory next step for the research loop: reads the newest research/loops/results/*.jsonl (or an explicit `receipt` path) and tallies recorded PASS/FAIL/UNVERIFIABLE rows. Receipt counts alone are untrusted; until the Python controller validates bindings to the current root, source, artifact, and cards, return propose-hypothesis at confidence 0.0. A syntax-valid receipt cannot authorize declare-done or emit-repair-card. Fixed ranking; no model on the decision path.", ReadOnly,
            obj(json!({"receipt":{"type":"string"}}), &[])),
        def("physis.cognition.confirm", "crystallization confirmation: pair task outcomes whose derived verdict is `Success` with the decision trace that preceded them, persist the acceptances, and compile those traces into quarantined rules. Compilation never activates a rule — activation stays an explicit human call. Returns accepted/compiled counts and each rule's pattern, candidate, confidence and sources.", Mutating,
            obj(json!({"min_confidence":{"type":"number"}}), &[])),
        def("physis.intelligence", "System-One configuration and status: the resolved sys1_* / lang_backend / escalation settings, decision telemetry counters, and the registered model descriptors. Read-only. Backends behind default-off cargo features report as not-built rather than silently absent.", ReadOnly,
            obj(json!({}), &[])),
        def("physis.model.artifact", "Model weight-artifact provenance: for a declared model id, the path its descriptor names plus the byte count and sha256 of that local file. Remote ollama/HTTP tags report `remote` with no digest; an unreadable path reports `missing`, never an invented hash. Read-only.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.conventions", "project conventions an agent would otherwise have to guess: discovered AGENTS.md / justfile / CLAUDE.md / .mcp.json, plus the declared test and build gates. Returns content, not just paths.", ReadOnly,
            obj(json!({"name":{"type":"string"},"max_bytes":{"type":"integer"}}), &[])),
        def("physis.diagnose", "parse compiler/test output into structured diagnostics {code, severity, file, line, message, related symbols} and map each to the objects in the world graph. Feed it raw stderr; never guess at an error code.", ReadOnly,
            obj(json!({"output":{"type":"string"},"toolchain":{"type":"string"}}), &["output"])),
        def("physis.aion.list-nodes", "list aion nodes configured for the bridge (.physis/aion-nodes.json; fail-open if none).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.aion.node-status", "GET /status on one aion node (host:port, token). Reports what the node advertises; physis does NOT certify it.", External,
            obj(json!({"node_id":{"type":"string"}}), &["node_id"])),
        def("physis.aion.node-run", "POST /run {prompt,harness} on one aion node. Recorded as an observation (certified:false). /run is arbitrary-command execution, so token safety lives on the aion side; physis only forwards a registry node id + prompt.", External,
            obj(json!({"node_id":{"type":"string"},"prompt":{"type":"string"},"harness":{"type":"string"}}), &["node_id","prompt"])),
        def("physis.contradictions", "contradictions recorded on stored hypotheses (competing claims preserved, never auto-collapsed).", ReadOnly,
            obj(json!({}), &[])),
        def("physis.semantic.transitive_closure", "Derived transitive closure; with source, inspect bounded dependency paths and their evidence.", ReadOnly,
            obj(json!({"predicate":{"type":"string"},"source":{"type":"string"},"target":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":50}}), &[])),
        def("physis.semantic.track", "Append a source-scoped semantic tracking checkpoint and return its receipt. This writes to the observation log.", Mutating,
            obj(json!({"predicate":{"type":"string"},"source":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":50}}), &["source"])),
        def("physis.semantic.compress", "SCC-based multiscale compression of the world graph for a given predicate. Returns supernode count, ratio, inter-edge count, reversibility.", ReadOnly,
            obj(json!({"predicate":{"type":"string"}}), &[])),
        def("physis.object.inspect", "Bounded recorded causes, evidence, related objects, and persisted Act receipts for an object. Missing causes remain unknown; this does not verify inferred relationships.", ReadOnly,
            obj(json!({"id":{"type":"string"},"limit":{"type":"integer","minimum":0,"maximum":200}}), &["id"])),
        def("physis.corpus.contradictions", "Compare two caller-supplied structured claim fragments and return candidate numeric or polarity contradictions. Cited entities must exist in this world; spans, revisions and truth are not verified, and no text is extracted.", ReadOnly,
            obj(json!({"left":{"type":"object"},"right":{"type":"object"},"limit":{"type":"integer","minimum":1,"maximum":64}}), &["left","right"])),
        def("physis.object.correct", "Append a self-declared human correction assertion to the canonical observation log. Does not authenticate the reviewer, change a classifier, or certify truth. Rollback records a new withdrawal event.", Mutating,
            obj(json!({"request":{"type":"object"}}), &["request"])),
        def("physis.object.corrections", "Read recorded human correction assertions for an object. Assertions are not applied classifier rules or verified facts.", ReadOnly,
            obj(json!({"id":{"type":"string"}}), &["id"])),
        def("physis.ontology.publish", "Explicitly publish a validated ontology draft through the Act transaction path, refusing stale expected hashes. Returns the verified action receipt. Does not change classification rules.", Mutating,
            obj(json!({"draft":{"type":"object"},"expected_hash":{"type":"string"}}), &["draft","expected_hash"])),
        def("physis.ontology.rollback", "Explicitly undo a recorded ontology promotion by action ID through Act's guarded undo path. Refuses intervening edits.", Mutating,
            obj(json!({"action_id":{"type":"string"}}), &["action_id"])),
        def("physis.semantic.attention", "Read-only investigation proposals from recorded failed exec receipts. Explicit scan/output/time budgets; no approval, execution, or certification.", ReadOnly,
            obj(json!({"max_observations":{"type":"integer","minimum":0,"maximum":10000},"max_proposals":{"type":"integer","minimum":0,"maximum":100},"max_duration_ms":{"type":"integer","minimum":0,"maximum":1000}}), &[])),
        def("physis.exec", "compile an action into the smallest environment it needs: declare required capabilities, route them deterministically to an executor (local/mirrord/ssh), return the structured plan (chosen executor, supplied/borrowed/excess capabilities, per-rejected-executor gaps). Plan mode is the default and never spawns; run=true executes and records a world receipt. Do NOT use this to read files or search text — use your own tools for that.", External,
            obj(json!({
                "intent":{"type":"string"},
                "caps":{"type":"array","items":{"type":"string"}},
                "command":{"type":"array","items":{"type":"string"}},
                "target":{"type":"string"},
                "run":{"type":"boolean"},
                "incoming_mode":{"type":"string","enum":["off","steal"]},
                "incoming_ports":{"type":"array","items":{"type":"integer"}},
                "session_key":{"type":"string"},
                "timeout_secs":{"type":"integer"}
            }), &["caps","command"])),
    ];
    all.extend(areas::task::trace_and_fixture_definitions());
    all.extend(areas::language::definitions());
    all.extend(areas::lens::definitions());
    all.extend(areas::notebook::definitions());
    all.extend(areas::relate::definitions());
    all
}

// ---- argument validation (ported from system_mcp.rs) ----

fn validate(value: &Value, schema: &Value) -> Result<()> {
    match schema["type"].as_str().unwrap_or("") {
        "string" => {
            if !value.is_string() {
                bail!("expected string")
            }
            // A declared `enum` is a constraint, not documentation:
            // an out-of-set value is an argument error naming the
            // allowed values, never a silent fallthrough to a
            // default at the dispatch arm.
            if let Some(allowed) = schema["enum"].as_array() {
                let value = value.as_str().unwrap_or_default();
                if !allowed.iter().any(|a| a.as_str() == Some(value)) {
                    let names: Vec<&str> = allowed.iter().filter_map(|a| a.as_str()).collect();
                    bail!("must be one of: {}", names.join(", "));
                }
            }
        }
        "integer" => {
            if !value.is_u64() {
                if value.is_number() {
                    bail!("expected a non-negative integer")
                }
                bail!("expected integer")
            }
            // Declared `minimum`/`maximum` bounds are enforced here so
            // every tool inherits them: an out-of-range value is an
            // argument error naming the bound, never a silent clamp or
            // a silent wrap at a narrower cast. Fields without a
            // declared bound (e.g. `offset`, `budget`) keep accepting
            // zero and any in-type value.
            let n = value.as_u64().unwrap_or_default();
            if let Some(min) = schema["minimum"].as_u64() {
                if n < min {
                    bail!("must be >= {min}")
                }
            }
            if let Some(max) = schema["maximum"].as_u64() {
                if n > max {
                    bail!("must be <= {max}")
                }
            }
        }
        "boolean" => {
            if !value.is_boolean() {
                bail!("expected boolean")
            }
        }
        "array" => {
            let arr = value.as_array().context("expected array")?;
            if let Some(items) = schema.get("items") {
                for v in arr {
                    validate(v, items)?;
                }
            }
        }
        "object" => {
            value.as_object().context("expected object")?;
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn validate_args(definition: &ToolDef, args: &Value) -> Result<()> {
    let object = args.as_object().context("arguments must be an object")?;
    for key in definition.schema["required"].as_array().unwrap_or(&vec![]) {
        let key = key.as_str().unwrap();
        if !object.contains_key(key) {
            bail!("missing argument: {key}");
        }
    }
    let properties = definition.schema["properties"]
        .as_object()
        .context("tool schema lacks properties")?;
    for (key, value) in object {
        // `format` is a reserved per-call argument (tokensave's "reserved
        // flags" idea): a display-arm choice valid on this tool without being
        // repeated in its schema. Zero catalogue bytes for 85 tools, and the
        // enum is still enforced rather than defaulted.
        if key == "format" {
            let v = value.as_str().context("format must be a string")?;
            if !matches!(v, "compact" | "text") {
                bail!("bad value for format: must be one of: compact, text");
            }
            continue;
        }
        let prop = properties
            .get(key)
            .with_context(|| format!("unexpected argument: {key}"))?;
        validate(value, prop).with_context(|| format!("bad value for {key}"))?;
    }
    Ok(())
}

// ---- helpers ----

/// Revision of the catalogue contract (docs/MCP_CONTRACT.md). Bumps only on a
/// breaking change: a removed/retyped required input or output field, or a
/// removed tool without a deprecated alias. Additive changes keep the number.
pub const CATALOGUE_CONTRACT: u32 = 1;

pub(crate) fn s(args: &Value, key: &str) -> String {
    args[key].as_str().unwrap_or_default().to_string()
}
pub(crate) fn n(args: &Value, key: &str, default: usize) -> usize {
    args[key].as_u64().map(|v| v as usize).unwrap_or(default)
}
/// Interview `q` arm, with the semantic leg when the caller asks for it.
///
/// A missing or unreachable provider is reported in the text (never silently
/// downgraded): `retrieval` in the answer says which legs actually ran.
pub(crate) fn interview_q(
    corpus: &physis_interview::Corpus,
    index: &physis_interview::InterviewIndex,
    question: &str,
    opts: &physis_interview::ComposeOptions,
    use_llm: bool,
    root: &Path,
) -> (physis_interview::QAnswer, String) {
    #[cfg(feature = "llm")]
    {
        if use_llm {
            let mut provider = physis_interview::Llm::from_env(root);
            let (ans, text, note) = physis_interview::answer_q_with_llm(
                corpus,
                index,
                None,
                &mut provider,
                question,
                opts,
            );
            let text = match note {
                Some(n) => format!("{text}  [llm: {n}]\n"),
                None => text,
            };
            return (ans, text);
        }
        physis_interview::answer_q(corpus, index, question, opts)
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (use_llm, root);
        physis_interview::answer_q(corpus, index, question, opts)
    }
}

/// Grade one answer, with the model filling the declared rubric when asked.
fn interview_grade(
    corpus: &physis_interview::Corpus,
    q: &physis_interview::QuizQuestion,
    answer: &str,
    use_llm: bool,
    root: &Path,
) -> physis_interview::QuizResult {
    #[cfg(feature = "llm")]
    {
        if use_llm {
            let mut provider = physis_interview::Llm::from_env(root);
            return physis_interview::grade_with(corpus, q, answer, Some(&mut provider));
        }
        physis_interview::grade_with(corpus, q, answer, None)
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (use_llm, root);
        physis_interview::grade(corpus, q, answer)
    }
}

/// Interview `quiz` arm: ask, or grade a supplied answer.
pub(crate) fn interview_quiz(
    corpus: &physis_interview::Corpus,
    track: &str,
    args: &Value,
    use_llm: bool,
    root: &Path,
) -> (Value, String) {
    match physis_interview::quiz_ask(corpus, track, 0) {
        Some(q) => {
            let text = match args.get("answer").and_then(|v| v.as_str()) {
                Some(a) => {
                    let r = interview_grade(corpus, &q, a, use_llm, root);
                    physis_interview::render_result(corpus, &q, &r)
                }
                None => physis_interview::render_question(&q, &Default::default()),
            };
            (
                json!({
                    "verb": "quiz", "id": q.id, "track": q.track,
                    "question": q.question, "expects": q.expects,
                }),
                text,
            )
        }
        None => (
            json!({"verb": "quiz", "track": track, "items": 0}),
            format!("no quiz items for track `{track}`"),
        ),
    }
}

/// Interview `prim` arm: exact id at depth, else ranked hits.
pub(crate) fn interview_prim(
    corpus: &physis_interview::Corpus,
    index: &physis_interview::InterviewIndex,
    target: &str,
    depth: physis_interview::Depth,
) -> (Value, String) {
    match corpus.by_id(target) {
        Some(p) => (
            json!({
                "verb": "prim", "id": p.id, "kind": p.kind,
                "hash": p.content_hash(), "tokens": p.tokens(depth),
            }),
            p.render(depth),
        ),
        None => {
            let hits = physis_interview::retrieve(corpus, index, target, 5);
            let text = hits
                .iter()
                .map(|h| format!("{:.3} {} [{}]", h.score, h.id, h.why.join(",")))
                .collect::<Vec<_>>()
                .join("\n");
            let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
            (json!({"verb": "prim", "query": target, "hits": ids}), text)
        }
    }
}

/// Build a list-shaped tool outcome where the structured rows are authoritative.
///
/// `rows` is the machine payload (injected at `structured.rows`); `display` is
/// the parallel human rendering, one line per row. Keeping the two as parallel
/// vectors (rather than re-parsing text) is what stops the two from drifting.
/// The crate contract (schema.rs) is that structured data is never flattened
/// into the text arm alone.
pub(crate) fn rows_tool(structured: Value, rows: Vec<Value>, display: Vec<String>) -> ToolOutcome {
    debug_assert_eq!(
        rows.len(),
        display.len(),
        "rows_tool: structured rows and display lines must be 1:1"
    );
    let count = rows.len();
    let mut s = structured;
    s["rows"] = Value::Array(rows);
    s["count"] = json!(count);
    let text = if display.is_empty() {
        "no rows: nothing matched, or the target was not observed. Verify the object id with physis.search before treating absence as a finding.".to_string()
    } else {
        display.join("\n")
    };
    ToolOutcome::ok(s, text)
}

/// Convenience: every row is a bare string (no extra fields).
pub(crate) fn rows_tool_strings(structured: Value, items: Vec<String>) -> ToolOutcome {
    let display = items.clone();
    rows_tool(
        structured,
        items.into_iter().map(Value::String).collect(),
        display,
    )
}

/// Serialize a typed row slice into `Value` rows. A serialization failure
/// degrades to an empty array rather than dropping the whole call; the text
/// arm is built from the same source so the two cannot disagree on count.
fn rows_to_values<T: serde::Serialize>(rows: &[T]) -> Vec<Value> {
    rows.iter()
        .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
        .collect()
}

/// Page a full row set.
///
/// Without this, a list tool either returns everything (an unbounded response
/// the caller cannot budget for) or silently truncates with no way to continue.
/// Returns the page plus the cursor and a `truncated` flag, so "there is more"
/// is distinguishable from "that was everything".
///
/// `offset` is 0-based over the *full* result set, so a caller can resume with
/// the returned `next_offset` without re-deriving where it stopped.
pub(crate) fn paginate(all: Vec<Value>, offset: usize, limit: usize) -> (Vec<Value>, Value) {
    let total = all.len();
    let start = offset.min(total);
    let end = (start + limit).min(total);
    let page: Vec<Value> = all[start..end].to_vec();
    let truncated = end < total;
    let meta = json!({
        "total": total,
        "offset": start,
        "returned": page.len(),
        "truncated": truncated,
        "next_offset": end,
    });
    (page, meta)
}

/// Read `offset` / `limit` paging args, clamped to a sane range so a hostile or
/// mistaken caller cannot ask for an unbounded page.
pub(crate) fn paging_args(args: &Value, default_limit: usize, max_limit: usize) -> (usize, usize) {
    let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(default_limit as u64)
        .clamp(1, max_limit as u64) as usize;
    (offset, limit)
}

/// Per-stream capture cap for `physis.action.execute`. Mirrors the mirrord
/// runner's bounded read: a kept head, with the drain continuing past the cap
/// so the child can never block on a full pipe.
const EXEC_OUTPUT_LIMIT: usize = 64 * 1024;

/// One tool as the JSON object `tools/list` emits, with the standard MCP
/// `annotations` alongside the physis `_meta`. Standard clients read
/// `annotations.readOnlyHint` / `destructiveHint`; the non-standard `_meta`
/// stays for physis's own access matrix.
pub fn tool_json(t: &ToolDef) -> Value {
    let mut def = json!({
        "name": t.name,
        "description": t.description,
        "inputSchema": t.schema,
        "annotations": {
            "readOnlyHint": t.access == Access::ReadOnly,
            "destructiveHint": t.access == Access::Destructive,
        },
        "area": t.area,
        "_meta": {"access": t.access.as_str()},
    });
    // Only tools with a declared response contract advertise one; a missing
    // `outputSchema` means "not declared", never "same as the input".
    if let Some(schema) = crate::contract::output_schema(t.name) {
        def["outputSchema"] = schema;
    }
    def
}

/// Workspace-relative path of `p` under `root`, for the confinement check in
/// `read_confined` (which requires a relative path and rejects `..`).
pub(crate) fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .into_owned()
}

fn read_bounded<R: std::io::Read>(mut r: R, limit: usize) -> String {
    let mut buf = [0u8; 8192];
    let mut kept: Vec<u8> = Vec::new();
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if kept.len() < limit {
                    let remaining = limit - kept.len();
                    kept.extend_from_slice(&buf[..n.min(remaining)]);
                }
                // Keep draining past the limit so the child never blocks.
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Test-only entry point for the bounded read above.
#[cfg(test)]
pub(crate) fn read_bounded_for_test(bytes: &[u8], limit: usize) -> String {
    read_bounded(bytes, limit)
}

/// Bounded human text for an exec route plan (mirrors the CLI rendering).
pub(crate) fn render_plan_text(plan: &physis_exec::RoutePlan) -> String {
    let mut out = String::new();
    if !plan.intent.is_empty() {
        out.push_str(&format!("INTENT {}\n", plan.intent));
    }
    out.push_str(&format!("REQUIRES {}\n", plan.requirements.join(", ")));
    match plan.executor.as_deref() {
        Some(executor) => {
            out.push_str(&format!(
                "ROUTE {executor} ({} process)\n",
                plan.execution_process
            ));
            if let Some(target) = &plan.target {
                out.push_str(&format!("TARGET {target}\n"));
            }
            if !plan.borrowed.is_empty() {
                out.push_str(&format!("BORROWED {}\n", plan.borrowed.join(", ")));
            }
        }
        None => {
            out.push_str("ROUTE none\n");
            for r in &plan.rejected {
                out.push_str(&format!("WHY NOT {}: {}\n", r.executor, r.reason));
            }
        }
    }
    out.push_str(&format!("WILL EXECUTE {}", plan.will_execute));
    out
}

/// Search dispatch shared by `physis.search` and `physis.find`.
/// A near-zero score is not a match, but it *reads* as one: asked for a module
/// that does not exist, `physis.search` returned 0.02-scored noise and a model
/// answered with one of those filenames — reproducibly, four runs out of four.
/// Below the floor the honest rendering is "no confident match", and absence
/// stays unknown rather than becoming a list of files.
pub const SEARCH_CONFIDENCE_FLOOR: f64 = 0.10;

/// Render search hits the same way everywhere. The CLI and the MCP arm used to
/// format them separately, which is how the confidence floor reached one
/// surface and not the other.
pub fn search_text(query: &str, hits: &[Hit]) -> String {
    let best = hits.first().map(|h| h.score).unwrap_or(0.0);
    if hits.is_empty() {
        return format!("no match for \"{query}\"");
    }
    if best < SEARCH_CONFIDENCE_FLOOR {
        return format!(
            "no confident match for \"{query}\" (best score {best:.2}, floor \
             {SEARCH_CONFIDENCE_FLOOR:.2}). The rows below are noise, not evidence: treat \
             the answer as UNKNOWN, not as a list of files.",
        );
    }
    hits.iter()
        .map(|h| format!("{:.2} {} {}", h.score, h.object_id, h.excerpt))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn search_structured(
    rt: &Runtime,
    query: &str,
    limit: usize,
    kinds: &[String],
) -> SearchResponse {
    // The HTTP layer caps a configured actor's clearance and sets it here; a
    // stdio caller has no actor and keeps the legacy unfiltered read.
    search_structured_at(
        rt,
        query,
        limit,
        kinds,
        crate::transport::current_actor().map(|(_, rank)| rank),
    )
}

pub(crate) fn search_structured_at(
    rt: &Runtime,
    query: &str,
    limit: usize,
    kinds: &[String],
    clearance: Option<u8>,
) -> SearchResponse {
    let results = rt.search_kinds_at(query, limit, kinds, clearance);
    let hits: Vec<Hit> = results
        .iter()
        .map(|r| Hit {
            object_id: r.entity_id.clone(),
            kind: r
                .entity_id
                .split(':')
                .next()
                .unwrap_or("entity")
                .to_string(),
            label: r.snippet.chars().take(80).collect(),
            score: r.score,
            excerpt: r.snippet.clone(),
            relations: vec![],
            provenance: json!({"backend": "search-service", "mode": "auto-rrf"}),
        })
        .collect();
    let (embedder_label, semantic) = rt.embedder_status();
    SearchResponse {
        query: query.to_string(),
        method: "auto-rrf".into(),
        representation: if semantic {
            "lexical+structural+semantic".into()
        } else {
            "lexical+structural".into()
        },
        truncated: results.len() >= limit,
        hits,
        note: Some(if semantic {
            format!("semantic embedder: {embedder_label}")
        } else {
            "no semantic embedder stage on this host; lexical+structural only".into()
        }),
    }
}

pub(crate) fn observation_rows(rt: &Runtime, query: &str, limit: usize) -> Vec<ObservationRow> {
    let q = query.to_ascii_lowercase();
    rt.snap
        .observations
        .iter()
        .rev()
        .filter(|o| {
            q.is_empty()
                || o.subject.to_ascii_lowercase().contains(&q)
                || o.body.to_ascii_lowercase().contains(&q)
        })
        .take(limit)
        .map(|o| ObservationRow {
            seq: o.seq,
            at: o.at.to_rfc3339(),
            source: o.source.0.clone(),
            subject: o.subject.clone(),
            body: o.body.clone(),
            produced_by: o.produced_by.clone(),
        })
        .collect()
}

/// What the blob archive could do for a deleted file's `read`.
pub(crate) enum BlobRead {
    /// The body was retained at observe time; serve it, labelled.
    Restored { bytes: Vec<u8>, last_seen_seq: u64 },
    /// The world knows the file existed (and its fnv) but no blob holds the
    /// body — pre-feature worlds, oversized bodies, or a full store.
    NotRetained { fnv_hex: String, last_seen_seq: u64 },
    /// The world has no `fs` row for this path at all.
    Unknown,
}

/// When the live path is gone, the last `fs` row for `file:<rel>` carries the
/// content hash, and the store's `blobs/` archive may hold the body retained
/// at observe time. Serves what it can and labels it; never invents content.
pub(crate) fn read_from_blob(rt: &Runtime, rel: &str) -> BlobRead {
    let id = format!("file:{rel}");
    let Some(row) = rt
        .snap
        .observations
        .iter()
        .rev()
        .find(|o| o.source.0 == "fs" && o.subject == id)
    else {
        return BlobRead::Unknown;
    };
    let not_retained = || BlobRead::NotRetained {
        fnv_hex: String::new(),
        last_seen_seq: row.seq,
    };
    let Some(fp) = row.props.get("fingerprint") else {
        return not_retained();
    };
    let Some(hex) = fp.strip_prefix("fnv:") else {
        return not_retained();
    };
    match std::fs::read(rt.paths.blobs().join(hex)) {
        Ok(bytes) => BlobRead::Restored {
            bytes,
            last_seen_seq: row.seq,
        },
        Err(_) => BlobRead::NotRetained {
            fnv_hex: hex.to_string(),
            last_seen_seq: row.seq,
        },
    }
}

/// Workspace-confined file read. Symlink-resolved prefix check; byte cap.
pub fn read_confined(root: &Path, rel: &str, max_bytes: usize) -> Result<(PathBuf, Vec<u8>, bool)> {
    use std::path::PathBuf;
    if rel.contains("..") {
        bail!("path traversal rejected");
    }
    let candidate = PathBuf::from(rel);
    if candidate.is_absolute() {
        bail!("absolute paths rejected; use a workspace-relative path");
    }
    let full = root.join(&candidate);
    let resolved = full
        .canonicalize()
        .with_context(|| format!("cannot resolve {rel}"))?;
    let root_resolved = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if !resolved.starts_with(&root_resolved) {
        bail!("path escapes the workspace root");
    }
    let bytes = std::fs::read(&resolved).with_context(|| format!("cannot read {rel}"))?;
    let truncated = bytes.len() > max_bytes;
    Ok((
        resolved,
        bytes[..bytes.len().min(max_bytes)].to_vec(),
        truncated,
    ))
}
use std::path::PathBuf;

pub(crate) fn partial_world_append_err(e: impl std::fmt::Display) -> ToolOutcome {
    ToolOutcome::err(format!("side store was saved; world observation is missing (world observation log write failed: {e})"))
}

/// Transition a stored hypothesis to a new status (e.g. accept/reject) and
/// reify the verdict as an observation so it surfaces in the HUD history +
/// physis.history, closing the crystallisation loop: proposal -> evidence ->
/// verdict. Shared by `physis.hypothesis.accept` and `physis.hypothesis.reject`.
pub(crate) fn set_hypothesis_status(
    rt: &mut Runtime,
    root: &Path,
    id: &str,
    to: physis_reasoning::HypothesisStatus,
    tool: &str,
) -> ToolOutcome {
    let mut all = crate::memory::load(root);
    let Some(h) = all.iter_mut().find(|h| h.id == id) else {
        return ToolOutcome::err_code(
            ErrorCode::NotFound,
            format!("no hypothesis {id}"),
            Some("call physis.hypothesis.list to see stored hypotheses"),
        );
    };
    let previous = h.status;
    h.set_status(to, format!("mcp:{tool}"));
    let sup = h.supporting_evidence.len();
    let con = h.contradicting_evidence.len();
    if let Err(e) = crate::memory::save_all(root, &all) {
        return ToolOutcome::err(format!("hypothesis store write failed: {e}"));
    }
    match physis_store::append_observation(
        &rt.paths,
        Observation::new("verdict", format!("verdict:{id}"))
            .with_body(format!(
                "hypothesis {id}: {} -> {} (via {tool}, {sup} supporting / {con} contradicting)",
                previous.as_str(),
                to.as_str(),
            ))
            .by(format!("mcp:{tool}")),
    ) {
        Ok(saved) => std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .push(saved),
        Err(e) => return partial_world_append_err(e),
    }
    let structured = json!({
        "id": id,
        "from": previous.as_str(),
        "to": to.as_str(),
        "supporting": sup,
        "contradicting": con,
    });
    ToolOutcome::ok(
        structured,
        format!("{id}: {} -> {}", previous.as_str(), to.as_str()),
    )
}

/// Per-process tool options that are not derived from the world.
///
/// They belong to the *serve handle*, not to the store: two servers may read
/// different projections over one world. Every field defaults to absent, and
/// absent means today's resolution — an option only ever names something an
/// operator asked for explicitly, never a redirect a tool invents.
#[derive(Clone, Debug, Default)]
pub struct ToolOptions {
    /// `physis serve --relate-store <path>`: the projection file
    /// `physis.relate_query` opens, instead of `<store>/relate/world.rl`.
    /// Read-only — nothing here exports or refreshes the graph.
    pub relate_store: Option<std::path::PathBuf>,
}

/// Dispatch one tool call. Errors become `ToolOutcome::err` (is_error=true),
/// not JSON-RPC errors — the protocol stays clean for transport failures.
pub fn call(rt: &mut Runtime, root: &Path, name: &str, args: &Value) -> ToolOutcome {
    call_with_usage(rt, root, name, args, None)
}

/// `call`, with an optional live MCP usage ledger.
///
/// The protocol layer passes the server's ledger so `physis.usage` can report
/// the current session. Every other caller, including the CLI, passes `None`
/// and the tool reads the bounded summary history instead.
pub fn call_with_usage(
    rt: &mut Runtime,
    root: &Path,
    name: &str,
    args: &Value,
    usage: Option<&crate::ledger::UsageLedger>,
) -> ToolOutcome {
    call_with_options(rt, root, name, args, usage, &ToolOptions::default())
}

/// `call_with_usage`, with the serve handle's per-process options.
///
/// Only tools whose resolution is *not* a function of the world read these
/// (`--relate-store` today); every other arm ignores them.
pub fn call_with_options(
    rt: &mut Runtime,
    root: &Path,
    name: &str,
    args: &Value,
    usage: Option<&crate::ledger::UsageLedger>,
    options: &ToolOptions,
) -> ToolOutcome {
    let definition = match tools().into_iter().find(|t| t.name == name) {
        Some(d) => d,
        None => {
            // Do not serialize the whole catalogue into the error: with 59
            // tools that is ~1 kB of noise for what is usually a typo. Point at
            // the discovery tool instead.
            return ToolOutcome::err_code(
                ErrorCode::NotFound,
                format!("unknown tool: {name}"),
                Some("call physis.describe to list the areas and tools available"),
            );
        }
    };
    if let Err(e) = validate_args(&definition, args) {
        // `{e:#}` renders the whole context chain, so the
        // constraint detail (which bound, which allowed values)
        // reaches the client instead of stopping at the
        // outermost "bad value for <key>" frame.
        return ToolOutcome::err_code(
            ErrorCode::InvalidArgument,
            format!("invalid arguments: {e:#}"),
            Some("see the tool's inputSchema in physis.describe"),
        );
    }
    if name == "physis.usage" {
        return crate::ledger::usage_outcome(usage, root);
    }
    // Route by area: each module owns its own arms and declares the names it
    // handles, so the catalogue taxonomy and the code layout cannot drift.
    // Plain if/else (not a match) because the guard is a function call, not a
    // pattern.

    if crate::tools::areas::assistant::handles(name) {
        crate::tools::areas::assistant::dispatch(rt, root, name, args)
    } else if crate::tools::areas::find::handles(name) {
        crate::tools::areas::find::dispatch(rt, root, name, args)
    } else if crate::tools::areas::object::handles(name) {
        crate::tools::areas::object::dispatch(rt, root, name, args)
    } else if crate::tools::areas::diff::handles(name) {
        crate::tools::areas::diff::dispatch(rt, root, name, args)
    } else if crate::tools::areas::reasoning::handles(name) {
        crate::tools::areas::reasoning::dispatch(rt, root, name, args)
    } else if crate::tools::areas::ops::handles(name) {
        crate::tools::areas::ops::dispatch(rt, root, name, args)
    } else if crate::tools::areas::memory::handles(name) {
        crate::tools::areas::memory::dispatch(rt, root, name, args)
    } else if crate::tools::areas::interview::handles(name) {
        crate::tools::areas::interview::dispatch(rt, root, name, args)
    } else if crate::tools::areas::ontology::handles(name) {
        crate::tools::areas::ontology::dispatch(rt, root, name, args)
    } else if crate::tools::areas::lens::handles(name) {
        crate::tools::areas::lens::dispatch(rt, root, name, args)
    } else if crate::tools::areas::semantic::handles(name) {
        crate::tools::areas::semantic::dispatch(rt, root, name, args)
    } else if crate::tools::areas::language::handles(name) {
        crate::tools::areas::language::dispatch(rt, name, args)
    } else if crate::tools::areas::relate::handles(name) {
        crate::tools::areas::relate::dispatch(rt, root, name, args, options.relate_store.as_deref())
    } else if crate::tools::areas::task::handles(name) {
        crate::tools::areas::task::dispatch(rt, root, name, args)
    } else if crate::tools::areas::cognition::handles(name) {
        crate::tools::areas::cognition::dispatch(rt, root, name, args)
    } else if crate::tools::areas::notebook::handles(name) {
        crate::tools::areas::notebook::dispatch(rt, root, name, args)
    } else if crate::tools::areas::workspace::handles(name) {
        let mut outcome = crate::tools::areas::workspace::dispatch(rt, root, name, args);
        // S17: the guide carries this session's budget (calls, bytes, top
        // tool) — the agentic-operations hook, measured from the live ledger.
        if name == "physis.guide" {
            if let Some(ledger) = usage {
                crate::ledger::attach_session_budget(&mut outcome, ledger, root);
            }
        }
        outcome
    } else {
        ToolOutcome::err_code(
            ErrorCode::NotFound,
            format!("unknown tool: {name}"),
            Some("the tool is declared but has no dispatch arm; this is a server bug"),
        )
    }
}

fn investigation_outcome(result: Result<Value, String>) -> ToolOutcome {
    match result {
        Ok(value) => ToolOutcome::ok(
            value,
            "uncertified investigation result; no evidence committed".into(),
        ),
        Err(error) => ToolOutcome::err(error),
    }
}

/// Resolve a registry module + action to a deterministic physis CLI command.
/// Validates `module` exists in the live registry and `action` is declared,
/// then returns the mapped command. Fail-closed: unknown module/action → Err.
pub(crate) struct ResolvedCmd {
    bin: &'static str,
    argv: Vec<String>,
}

pub(crate) fn registry_command(
    rt: &Runtime,
    module: &str,
    action: &str,
    extra: &[String],
) -> Result<ResolvedCmd, String> {
    let Some(m) = rt.registry().module(module) else {
        return Err(format!("module not registered: {module}"));
    };
    if !m.actions.iter().any(|a| a == action) {
        return Err(format!(
            "module {module} does not expose action {action} (has: {:?})",
            m.actions
        ));
    }
    let Some(base) = (match (module, action) {
        ("physis-task", "create") | ("physis-task", "new") => Some(&["task", "new"][..]),
        ("physis-task", "verify") => Some(&["task", "verify"][..]),
        ("physis-agent", "delegate") => Some(&["agent"][..]),
        ("physis-query", "search") => Some(&["search"][..]),
        ("physis-language", "inspect") => Some(&["language", "inspect"][..]),
        ("physis-language", "normalize") => Some(&["language", "normalize"][..]),
        ("physis-language", "infer") => Some(&["language", "infer"][..]),
        ("physis-language", "explain") => Some(&["language", "explain"][..]),
        _ => None,
    }) else {
        return Err(format!(
            "no deterministic command mapping for {module}/{action} — refuses arbitrary execution"
        ));
    };
    let argv: Vec<String> = base
        .iter()
        .map(|s| s.to_string())
        .chain(extra.iter().cloned())
        .collect();
    Ok(ResolvedCmd {
        bin: "physis",
        argv,
    })
}

/// Tiny timestamp helper (evidence intake ids).
pub(crate) fn chrono_now_rfc3339() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix-{now}")
}
