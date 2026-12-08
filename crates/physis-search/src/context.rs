//! Context compilation: candidates → selection → bounded packet with receipts.
//!
//! Salvage provenance: `physis-core` `src/rag.rs` (RRF fusion, BM25 semantics,
//! MMR-with-fix, hard token budget) + `src/map.rs::compile_context` (honest
//! baseline accounting: both sides count the string a model would actually be
//! handed). Adapted: physis-next candidates are snapshot entities with
//! structural scores from the QueryEngine graph, not bare text chunks.
//!
//! Invariants:
//! - hard budget is never exceeded (selected_tokens <= budget)
//! - determinism: same snapshot + query + budget → identical selection
//! - every selected/dropped candidate carries a reason
//! - degradation is labelled (strategy list reports what actually ran)

use physis_projection::{Bm25Projection, Projection};
use physis_query::budget::count_tokens;
use physis_query::{QueryEngine, Snapshot};
use serde::Serialize;

/// Which retrieval strategy produced a candidate's score. Reported, never
/// inferred — the HUD context lens prints these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Strategy {
    /// Exact id/label match (highest confidence, always survives).
    Exact,
    /// Lexical BM25 over entity bodies.
    Lexical,
    /// Graph neighbourhood (depends_on / used_by / related tests).
    Structural,
    /// Semantic cosine (requires an embedder; absent offline).
    Semantic,
    /// Lifted higher-scale relation (crate-level), with lower-scale support.
    Scale,
}

impl Strategy {
    pub fn label(self) -> &'static str {
        match self {
            Strategy::Exact => "exact",
            Strategy::Lexical => "bm25",
            Strategy::Structural => "graph",
            Strategy::Semantic => "semantic",
            Strategy::Scale => "scale",
        }
    }
}

/// Why a candidate was selected or dropped. Enumerated so the HUD can answer
/// "why is this context here?" and "why was that left out?" without guessing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Reason {
    /// Exact match on id or label.
    ExactMatch,
    /// Ranked by fused retrieval within the selection window.
    Ranked { rank: usize, fused_score: f32 },
    /// Structural neighbour of the focus (predicate named).
    Neighbor { predicate: &'static str },
    /// Duplicate of an already-selected candidate (jaccard over term sets).
    DuplicateOf { of: String },
    /// Would exceed the hard budget.
    BudgetExceeded { needed: usize, remaining: usize },
    /// Selection window closed before this candidate was reached.
    WindowClosed { window: usize },
    /// Higher-scale relation standing in for lower-scale facts. `support`
    /// counts the lower-scale facts it represents; the audit path lives in
    /// `ContextStats::lifted_receipts`.
    Lifted {
        transition: &'static str,
        support: usize,
    },
    /// Dropped because the named higher-scale relation already represents it.
    /// The candidate is NOT lost: the representing relation's receipt lists
    /// the lower-scale facts, so the evidence is reachable by drill-down.
    RepresentedBy { id: String },
    /// Compressed statistical pattern covering repeated observations (Redis
    /// Agent Memory working→long-term lifecycle idea). `support` counts the
    /// raw events compressed; the audit path is the pattern's `derived_from`.
    PatternRepresented { support: usize },
    /// Semantic cache hit: same query neighbourhood, all dependencies fresh.
    CacheHit { deps_ok: usize, similarity: f32 },
    /// Semantically similar cached result, but a dependency changed — not
    /// selected; surfaced so the HUD can show the invalidation reason.
    CacheInvalidated {
        changed: Vec<String>,
        similarity: f32,
    },
}

/// One retrievable piece of the world, before or after selection.
/// One line of assembled context. Both the budget arithmetic and the assembler
/// call this, so the cost that is charged against the budget is exactly the text
/// that ships — ids, the `[kind]` marker and separators included.
fn render_line(kind: &str, id: &str, label: &str) -> String {
    format!("[{kind}] {id}: {label}")
}

/// Whether a path holds the OUTPUT of a run rather than a thing a question
/// can be answered from: benchmark result dumps, eval tables, evidence
/// receipts, loop cards. They name every term of the task they record, so
/// lexical overlap ranks them high while telling a caller nothing about the
/// code (D0, 2026-12-07: "where is `resolve_relative` defined?" selected
/// `benchmarks/…/ripgrep-tasks.json`, a file that lists the query).
fn is_result_path(id: &str) -> bool {
    let path = id
        .split_once("::")
        .map(|(head, _)| head)
        .unwrap_or(id)
        .trim_start_matches("./");
    let path = path
        .strip_prefix("file:")
        .or_else(|| path.strip_prefix("dir:"))
        .or_else(|| path.strip_prefix("document:"))
        .or_else(|| path.strip_prefix("doc:"))
        .or_else(|| path.strip_prefix("test:"))
        .or_else(|| path.strip_prefix("symbol:"))
        .unwrap_or(path);
    // A `results` directory anywhere is a run's output by construction.
    if path.split('/').any(|seg| seg == "results") {
        return true;
    }
    let recorded = [
        "research/eval/",
        "research/loops/",
        "evidence/",
        "benchmarks/",
    ]
    .iter()
    .any(|root| path.starts_with(*root));
    // Under a recording tree, only the data files are output: benchmark
    // harness source is source, and stays reachable at full weight.
    recorded
        && ["json", "jsonl", "ndjson", "tsv", "csv", "txt"]
            .iter()
            .any(|ext| path.ends_with(&format!(".{ext}")))
}

/// Retrieval grade: ingested `document:` facts rank below every hand-authored
/// kind, and a run's own output ranks below both. Lower grade is an ordering,
/// not a filter — the fact stays retrievable, it just never displaces the
/// facts it annotates.
fn evidence_grade(snap: &Snapshot, kind: &str, id: &str) -> u8 {
    // Resolve handles first: result-path grading parses denotations.
    if is_result_path(snap.original_id(id)) {
        2
    } else if kind == "document" {
        1
    } else {
        0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextCandidate {
    /// Canonical entity id (never a display string — HUD rows stay addressable).
    pub id: String,
    pub kind: String,
    pub label: String,
    /// Body/snippet text the model would receive.
    pub body: String,
    pub tokens: usize,
    /// Per-strategy scores. `None` = strategy did not run or did not score it.
    pub score_lexical: Option<f32>,
    pub score_structural: Option<f32>,
    pub score_semantic: Option<f32>,
    pub score_exact: bool,
    /// Fused rank (RRF over the legs that ran), `None` before fusion.
    pub fused_rank: Option<usize>,
    pub fused_score: Option<f32>,
    /// Selected or dropped, with the reason.
    pub selected: bool,
    pub reason: Option<Reason>,
}

impl ContextCandidate {
    fn best_fused_score(&self) -> f32 {
        // RRF fused score when present; else the max available leg (for the
        // no-strategy-can-run degenerate case).
        self.fused_score
            .or(self.score_lexical)
            .or(self.score_structural)
            .or(self.score_semantic)
            .unwrap_or(0.0)
    }
}

/// Audit path for one compressed (lifted) relation: which lower-scale facts
/// stand behind it. A human or agent must be able to answer "why did this
/// compressed relation appear, and which raw facts support it?" from receipts
/// alone — the supporting edge keys are canonical, addressable ids.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiftedReceipt {
    pub source: String,
    pub target: String,
    pub predicate: &'static str,
    /// Number of lower-scale facts represented. Equals `supporting.len()`.
    pub support: usize,
    /// The lower-scale facts themselves, as canonical edge keys
    /// (`"<src>|<PREDICATE>|<tgt>"`). This is the drill-down target.
    pub supporting: Vec<String>,
}

/// Accounting for one compilation. Numbers are measured, not estimated:
/// token counts come from the same heuristic counter used at pack time, and
/// `reduction_pct` compares selected vs candidate tokens of THIS run.
/// This is a retrieval-reduction figure — never a monetary saving.
///
/// Scale fields are zero/empty when `CompileConfig::scale` is off, so
/// baseline stats are byte-identical to the pre-scale compiler.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextStats {
    pub budget: usize,
    pub candidate_objects: usize,
    pub candidate_tokens: usize,
    pub selected_objects: usize,
    pub selected_tokens: usize,
    pub dropped_tokens: usize,
    pub duplicate_objects: usize,
    pub truncated: bool,
    /// Strategies that actually ran and scored at least one candidate.
    pub strategies: Vec<&'static str>,
    /// selected_tokens / budget ∈ 0..=1.
    pub utilization: f32,
    /// 1 − selected/candidate ∈ 0..=1 over this run's candidates.
    pub reduction_pct: f32,
    // ---- scale-aware extension (all zero/empty when scale is off) ----
    /// Lifted relations selected into the context.
    pub lifted_selected: usize,
    /// Lower-scale facts dropped because a selected lift represents them.
    pub represented_facts: usize,
    /// Raw fact tokens avoided by representation (the compression win).
    pub represented_tokens: usize,
    /// Tokens spent on the compressed representation itself.
    pub compressed_tokens: usize,
    /// represented_tokens / compressed_tokens (∞ clamp 0 when no lifts).
    pub compression_ratio: f32,
    /// Raw facts retained despite a covering lift — exact/lexical evidence
    /// is never represented; that is the exceptions contract.
    pub exceptions_retained: usize,
    /// Audit path: one entry per selected lifted relation.
    pub lifted_receipts: Vec<LiftedReceipt>,
    // ---- pattern/cache extension (all zero/empty when off) ----
    /// Certified patterns surfaced as context candidates.
    pub pattern_candidates: usize,
    pub pattern_certified: usize,
    /// Cache results: hits reused, invalidated entries surfaced.
    pub cache_hits: usize,
    pub cache_invalidated: usize,
    /// Containment: candidates withheld because their classification exceeded
    /// the effective clearance. Absent or unrecognized clearance is treated as
    /// `internal` (safe by default), so restricted/secret candidates are
    /// withheld unless an explicit sufficient clearance is supplied.
    pub withheld_restricted: usize,
    /// S19: this packet was served from the warm-session cache.
    pub cache_hit: bool,
    /// S19: tokens a fresh compile would have cost (0 when not a hit).
    pub saved_tokens: usize,
    /// S19: the delta that invalidated the cached packet, when one did.
    pub invalidated_by: Option<String>,
}

/// The compiled result: selection + stats + the assembled text a model would
/// receive. `assembled_tokens` counts the joined string (separators included),
/// matching physis-core's honest-accounting rule.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompiledContext {
    pub query: String,
    /// Embedder provenance, filled by the caller (the compiler only knows
    /// whether a semantic leg ran). Defaults name the offline truth.
    pub embedder_label: &'static str,
    pub embedder_semantic: bool,
    pub focus: Option<String>,
    pub candidates: Vec<ContextCandidate>,
    pub stats: ContextStats,
    pub assembled: String,
    pub assembled_tokens: usize,
}

/// Configuration for one compilation. Deterministic by default; the only
/// optional input is an embedder closure for the semantic leg.
#[derive(Debug, Clone)]
pub struct CompileConfig {
    /// Hard ceiling. Never exceeded, ever.
    pub budget: usize,
    /// Candidates considered from the fused ranking before budget cuts.
    pub window: usize,
    /// Enable the graph-structural leg (depends_on/used_by/tests of the focus).
    pub structural: bool,
    /// Enable dedup (jaccard >= threshold ⇒ later candidate is a duplicate).
    pub dedup: bool,
    pub dedup_threshold: f32,
    /// MMR-like diversity discount (0 = pure relevance). Default 0: the
    /// physis-core benchmark showed naive MMR can starve the budget; enable
    /// deliberately after measuring on your corpus.
    pub diversity: f32,
    /// Scale-aware compilation (S6). Adds lifted crate-level relations as
    /// candidates anchored at the focus crate. Default **false**: the S6 bench
    /// decides whether this earns its tokens; the flag stays off until the
    /// numbers justify defaulting it on.
    pub scale: bool,
    /// Scale-summary mode (arm C, implies `scale`): covered raw structural
    /// facts are dropped as `RepresentedBy` instead of being selected, even
    /// when the budget would hold them. Only exact/lexical evidence survives
    /// as exceptions — that is the contract, never a heuristic.
    pub scale_summary: bool,
    /// Pattern leg: certify compressed statistical patterns (Redis Agent
    /// Memory working→long-term idea) from supplied events. Default off →
    /// baseline byte-identical. Supply via `ExtraLegs::patterns`.
    pub patterns: bool,
    /// Cache leg: surface dependency-aware semantic cache results. Default
    /// off → baseline byte-identical. Supply via `ExtraLegs::cache`.
    pub cache: bool,
    /// CALLS-edge leg: surface the anchor's callees and callers as
    /// structural candidates. Default **false** → baseline byte-identical.
    /// A name query ("how invoice totals are calculated") lexically
    /// matches only the caller; without this leg the callee it delegates
    /// to never becomes a candidate, so the packet hides the very call
    /// the user asked about. Opt in where packets should carry it.
    pub calls: bool,
    /// Containment: maximum classification the caller may see. `None`, absent,
    /// or an unrecognized level is treated as `internal` (safe by default), so
    /// candidates whose supporting observations carry a `class` above internal
    /// (`restricted`, `secret`) are withheld from the packet and counted in
    /// [`ContextStats::withheld_restricted`]. Only an explicit, known
    /// clearance level at or above a candidate's class permits it. Derived,
    /// never stored — the log stays the single truth source.
    pub clearance: Option<String>,
    /// Top-1 ranking objective. Selection (coverage under the budget) is
    /// unchanged; the packet's *order* is re-sorted so the first path shown is
    /// the file with the best lexical relevance to the query. Ranking and
    /// selection are separate objectives; historical RepoQA coverage figures
    /// were withdrawn because the harness counted unselected diagnostics.
    /// Default **false** → baseline byte-identical.
    pub top1: bool,
}

impl Default for CompileConfig {
    fn default() -> Self {
        Self {
            budget: 1600,
            window: 40,
            structural: true,
            dedup: true,
            dedup_threshold: 0.8,
            diversity: 0.0,
            scale: false,
            scale_summary: false,
            patterns: false,
            cache: false,
            calls: false,
            clearance: None,
            top1: false,
        }
    }
}

/// Jaccard similarity over lowercase alphanumeric term sets. Cheap, deterministic,
/// no model. Good enough to catch near-identical passages.
fn jaccard(a: &str, b: &str) -> f32 {
    let terms = |s: &str| -> std::collections::BTreeSet<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (sa, sb) = (terms(a), terms(b));
    if sa.is_empty() && sb.is_empty() {
        return 1.0; // two empty bodies communicate identical information
    }
    let inter = sa.intersection(&sb).count();
    let union = sa.union(&sb).count();
    if union == 0 {
        0.0
    } else {
        inter as f32 / union as f32
    }
}

/// Containment: rank a classification level. Higher = more restricted.
fn class_rank(level: &str) -> u8 {
    match level.to_ascii_lowercase().as_str() {
        "public" => 0,
        "internal" => 1,
        "restricted" => 2,
        "secret" => 3,
        _ => 1,
    }
}

/// The clearance levels every entry point must accept, in rank order. One
/// list so the CLI, MCP and GUI cannot drift apart on what a clearance is.
pub const CLEARANCE_LEVELS: [&str; 4] = ["public", "internal", "restricted", "secret"];

/// Validate a caller-declared clearance. Unknown values are REFUSED, not
/// silently demoted: `class_rank` maps unknown to internal, so a typo like
/// `restrcted` would silently widen what the caller sees. Entry points
/// (CLI flag, MCP tool arg) must call this before compiling a packet.
pub fn valid_clearance(level: &str) -> bool {
    CLEARANCE_LEVELS.contains(&level.to_ascii_lowercase().as_str())
}

/// Containment: the classification of an entity, derived from its supporting
/// observations' `class` prop. A release observation (props `released=true`)
/// lowers the effective class to its target; otherwise the most restrictive
/// (highest rank) class among supporting observations wins. Defaults to
/// `internal` when none is declared.
fn entity_class(snap: &Snapshot, id: &str) -> String {
    let Some(e) = snap.entities.get(id) else {
        return "internal".to_string();
    };
    let mut released: Option<String> = None;
    let mut max_rank: u8 = 1; // internal
    let mut found = false;
    // Supporting observations (by evidence seq) plus subject matches.
    let mut candidates: Vec<&physis_kernel::Observation> = snap
        .observations
        .iter()
        .filter(|o| e.evidence.contains(&o.seq) || o.subject == id)
        .collect();
    for obs in candidates.drain(..) {
        if let Some(c) = obs.props.get("class") {
            if obs
                .props
                .get("released")
                .map(|v| v == "true")
                .unwrap_or(false)
            {
                // Release lowers the class; keep the most permissive release.
                if released
                    .as_ref()
                    .map(|r| class_rank(c) < class_rank(r))
                    .unwrap_or(true)
                {
                    released = Some(c.clone());
                }
            } else {
                found = true;
                let r = class_rank(c);
                if r > max_rank {
                    max_rank = r;
                }
            }
        }
    }
    if let Some(c) = released {
        return c;
    }
    if found {
        // Map max_rank back to a level name.
        match max_rank {
            0 => "public".to_string(),
            2 => "restricted".to_string(),
            3 => "secret".to_string(),
            _ => "internal".to_string(),
        }
    } else {
        "internal".to_string()
    }
}

/// Compile a bounded, receipt-carrying context for `query` over the snapshot.
///
/// Pipeline: gather candidates (exact + BM25 + structural neighbours of the
/// best exact/BM25 hit) → fuse (RRF over the legs that ran) → dedup →
/// select under the hard budget (greedy, skip-and-continue) → account.
pub fn compile_context(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
    focus: Option<&str>,
    cfg: &CompileConfig,
) -> CompiledContext {
    compile_context_with(snap, engine, query, focus, cfg, None)
}

/// As [`compile_context`], with an optional semantic embedder. `None` = the
/// offline default: the semantic leg does not run, and the stats say so
/// (strategies omit `semantic` — degradation labelled, never silent).
pub fn compile_context_with(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
    focus: Option<&str>,
    cfg: &CompileConfig,
    embedder: Option<&dyn physis_projection::Embed>,
) -> CompiledContext {
    compile_context_impl(
        snap,
        engine,
        query,
        focus,
        cfg,
        embedder,
        &ExtraLegs::default(),
    )
}

/// Context compiler with optional pattern + cache legs. `ExtraLegs::default()`
/// reproduces `compile_context_with` exactly. Supply patterns from
/// `physis_reasoning::detect` and a `SemanticCache`+`deps`+`world` fingerprint
/// to surface compressed patterns / validated cache hits as context candidates.
pub fn compile_context_with_extra(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
    focus: Option<&str>,
    cfg: &CompileConfig,
    embedder: Option<&dyn physis_projection::Embed>,
    extra: &ExtraLegs,
) -> CompiledContext {
    compile_context_impl(snap, engine, query, focus, cfg, embedder, extra)
}

/// Extra legs for the context compiler. All `None` → `compile_context_with`
/// behaves byte-identically to the baseline compiler (patterns/cache off).
#[derive(Default)]
pub struct ExtraLegs<'a> {
    pub patterns: Option<Vec<physis_reasoning::CertifiedPattern>>,
    pub cache: Option<(
        &'a crate::cache::SemanticCache,
        &'a [crate::cache::Fingerprint],
    )>,
    pub world: Option<&'a str>,
}

/// Compile implementation. `extra` drives the pattern + cache legs; when
/// default the pipeline is the baseline compiler (no patterns/cache).
#[doc(hidden)]
pub fn compile_context_impl(
    snap: &Snapshot,
    engine: &QueryEngine<'_>,
    query: &str,
    focus: Option<&str>,
    cfg: &CompileConfig,
    embedder: Option<&dyn physis_projection::Embed>,
    extra: &ExtraLegs,
) -> CompiledContext {
    let q = query.trim();
    let mut candidates: Vec<ContextCandidate> = Vec::new();
    let mut by_id: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();

    let push = |c: ContextCandidate,
                candidates: &mut Vec<ContextCandidate>,
                by_id: &mut std::collections::BTreeMap<String, usize>| {
        match by_id.get(&c.id) {
            Some(&i) => {
                // Merge scores into the existing candidate (a candidate can be
                // lexical AND structural at once).
                let e = &mut candidates[i];
                if c.score_exact {
                    e.score_exact = true;
                }
                if c.score_lexical.is_some() {
                    e.score_lexical = c.score_lexical;
                }
                if c.score_structural.is_some() {
                    e.score_structural = c.score_structural;
                }
                if c.score_semantic.is_some() {
                    e.score_semantic = c.score_semantic;
                }
            }
            None => {
                by_id.insert(c.id.clone(), candidates.len());
                candidates.push(c);
            }
        }
    };

    // Leg 1: exact id/label match.
    let mut exact_ran = false;
    for e in snap.entities.values() {
        if e.id.0 == q || e.label == q {
            exact_ran = true;
            push(
                ContextCandidate {
                    id: e.id.0.clone(),
                    kind: e.kind.clone(),
                    label: e.label.clone(),
                    body: e.label.clone(),
                    tokens: count_tokens(&e.label),
                    score_lexical: None,
                    score_structural: None,
                    score_semantic: None,
                    score_exact: true,
                    fused_rank: None,
                    fused_score: None,
                    selected: false,
                    reason: None,
                },
                &mut candidates,
                &mut by_id,
            );
        }
    }

    // Leg 2: BM25 over entity bodies (projection indexes file/symbol text).
    let index = Bm25Projection::build(snap);
    let bm_ranked = Bm25Projection::search(&index, q, cfg.window);
    let lexical_ran = !bm_ranked.is_empty();
    let mut lexical_ids: Vec<String> = Vec::new();
    for (rank, hit) in bm_ranked.iter().enumerate() {
        if let Some(e) = snap.entities.get(&hit.entity_id) {
            lexical_ids.push(hit.entity_id.clone());
            push(
                ContextCandidate {
                    id: e.id.0.clone(),
                    kind: e.kind.clone(),
                    label: e.label.clone(),
                    body: e.label.clone(),
                    tokens: count_tokens(&e.label),
                    score_lexical: Some(hit.score as f32),
                    score_structural: None,
                    score_semantic: None,
                    score_exact: false,
                    fused_rank: None,
                    fused_score: None,
                    selected: false,
                    reason: None,
                },
                &mut candidates,
                &mut by_id,
            );
            let _ = rank;
        }
    }

    // Leg 3: semantic cosine (only when an embedder is provided). Query and
    // candidate labels embed in the same space; an empty vector (backend
    // failure) means the leg did not run, never a fake score.
    //
    // The pool is the candidates the exact and lexical legs already produced,
    // not every entity in the world. Embedding the whole world was O(entities)
    // HTTP calls on the first compile against a real repository (18,659
    // labels, ~10 min on rust-lang/cargo, measured 2026-11-02), and its
    // This is shortlist scoring, not independent semantic retrieval: entities
    // outside the exact/lexical pool cannot be discovered by this leg.
    let mut semantic_ran = false;
    let mut semantic_ids: Vec<String> = Vec::new();
    if let Some(emb) = embedder {
        let qv = emb.embed(q);
        if !qv.is_empty() {
            let pool: Vec<String> = candidates
                .iter()
                .map(|c| c.id.clone())
                .take(cfg.window.max(1))
                .collect();
            let mut scored: Vec<(String, f32)> = pool
                .into_iter()
                .filter_map(|id| {
                    let e = snap.entities.get(&id)?;
                    Some((
                        id,
                        physis_projection::embed::cosine(&qv, &emb.embed(&e.label)),
                    ))
                })
                .filter(|(_, c)| *c > 0.0)
                .collect();
            scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            if !scored.is_empty() {
                semantic_ran = true;
                for (id, score) in scored.into_iter().take(cfg.window) {
                    if let Some(e) = snap.entities.get(&id) {
                        semantic_ids.push(id);
                        push(
                            ContextCandidate {
                                id: e.id.0.clone(),
                                kind: e.kind.clone(),
                                label: e.label.clone(),
                                body: e.label.clone(),
                                tokens: count_tokens(&e.label),
                                score_lexical: None,
                                score_structural: None,
                                score_semantic: Some(score),
                                score_exact: false,
                                fused_rank: None,
                                fused_score: None,
                                selected: false,
                                reason: None,
                            },
                            &mut candidates,
                            &mut by_id,
                        );
                    }
                }
            }
        }
    }

    // Leg 4: scale-aware lift (S6, only when cfg.scale). Groups the
    // lower-scale IMPORTS facts incident to the anchor's crate into crate-level
    // relations, each carrying its supporting edge keys as the audit path.
    // Pushed BEFORE the raw structural leg so, inside the structural ranking,
    // the compressed representation outranks the facts it can stand in for.
    // Anchor-crate only: bounded to the focus's neighbourhood, never the
    // whole graph.
    let anchor = focus
        .map(str::to_string)
        .or_else(|| lexical_ids.first().cloned());
    let anchor_crate = if cfg.scale {
        anchor.as_deref().and_then(px_owner_crate)
    } else {
        None
    };
    let lifted: Vec<LiftedReceipt> = match &anchor_crate {
        Some(c) => lift_imports_with_provenance(snap, c),
        None => Vec::new(),
    };
    let scale_ran = cfg.scale && !lifted.is_empty();
    let mut lifted_ids: Vec<String> = Vec::new();
    if scale_ran {
        for r in &lifted {
            let body = format!(
                "{} {} {} — support: {} lower-scale facts",
                r.source, r.predicate, r.target, r.support
            );
            let id = format!("lift:{} {} {}", r.source, r.predicate, r.target);
            lifted_ids.push(id.clone());
            push(
                ContextCandidate {
                    id,
                    kind: "lift".into(),
                    label: body.clone(),
                    body,
                    tokens: count_tokens(&format!("{} {} {}", r.source, r.predicate, r.target)),
                    score_lexical: None,
                    score_structural: Some(1.0),
                    score_semantic: None,
                    score_exact: false,
                    fused_rank: None,
                    fused_score: None,
                    selected: false,
                    reason: None,
                },
                &mut candidates,
                &mut by_id,
            );
        }
    }

    // Leg 5: structural neighbourhood of the focus (or the top lexical hit
    // when no explicit focus). Depth 1, typed edges — never a raw dump.
    let mut structural_ran = false;
    if cfg.structural {
        if let Some(anchor) = &anchor {
            if snap.entities.contains_key(anchor) {
                structural_ran = true;
                // S11: the anchor ITSELF is structural evidence. The earlier
                // legs only ever added the anchor's neighbours, so a focus
                // that literally names the target (e.g. package:physis-query
                // for "what depends on physis-query") could not reach the
                // context. Measured in S6 as baseline arm A missing the
                // impact-style target while the scale-gated IMPORTS leg
                // recovered it — the fix belongs here, not in the lift.
                push(anchor_candidate(snap, anchor), &mut candidates, &mut by_id);
                // …and a package anchor's member files: the crate's own
                // sources are the evidence a package-level question asks for.
                // Deterministic (BTreeMap order), capped at the window.
                for id in member_files(snap, anchor, cfg.window) {
                    push(anchor_candidate(snap, &id), &mut candidates, &mut by_id);
                }
                for (id, predicate) in neighbours(engine, anchor) {
                    if let Some(e) = snap.entities.get(&id) {
                        push(
                            ContextCandidate {
                                id: e.id.0.clone(),
                                kind: e.kind.clone(),
                                label: e.label.clone(),
                                body: e.label.clone(),
                                tokens: count_tokens(&e.label),
                                score_lexical: None,
                                score_structural: Some(1.0),
                                score_semantic: None,
                                score_exact: false,
                                fused_rank: None,
                                fused_score: None,
                                selected: false,
                                reason: None,
                            },
                            &mut candidates,
                            &mut by_id,
                        );
                        let _ = predicate; // predicate recorded in Reason::Neighbor at selection
                    }
                }
                // Scale-only: also surface the anchor's lower-scale IMPORTS
                // neighbours — precisely the facts the lift above compresses.
                // Without this leg the compiler selects DEPENDS_ON/DEFINES
                // evidence while the lift compresses IMPORTS, so the compressed
                // lines are additive cost rather than a replacement (measured:
                // 0 represented facts). Gated on cfg.scale so baseline
                // selection is untouched.
                if cfg.scale {
                    for n in engine.neighbor_ids(anchor, physis_kernel::RelationType::Imports) {
                        if let Some(e) = snap.entities.get(&n) {
                            push(
                                ContextCandidate {
                                    id: e.id.0.clone(),
                                    kind: e.kind.clone(),
                                    label: e.label.clone(),
                                    body: e.label.clone(),
                                    tokens: count_tokens(&e.label),
                                    score_lexical: None,
                                    score_structural: Some(1.0),
                                    score_semantic: None,
                                    score_exact: false,
                                    fused_rank: None,
                                    fused_score: None,
                                    selected: false,
                                    reason: None,
                                },
                                &mut candidates,
                                &mut by_id,
                            );
                        }
                    }
                }

                // CALLS-edge leg: the anchor's callees and callers are
                // the behavior a name query asks about
                // (invoice_total -> calculate_price). Gated like the
                // IMPORTS sweep so baseline selection is untouched.
                if cfg.calls {
                    for n in
                        engine.neighbor_ids(anchor, physis_kernel::relation::RelationType::Calls)
                    {
                        if let Some(e) = snap.entities.get(&n) {
                            push(
                                ContextCandidate {
                                    id: e.id.0.clone(),
                                    kind: e.kind.clone(),
                                    label: e.label.clone(),
                                    body: e.label.clone(),
                                    tokens: count_tokens(&e.label),
                                    score_lexical: None,
                                    score_structural: Some(1.0),
                                    score_semantic: None,
                                    score_exact: false,
                                    fused_rank: None,
                                    fused_score: None,
                                    selected: false,
                                    reason: None,
                                },
                                &mut candidates,
                                &mut by_id,
                            );
                        }
                    }
                }
            }
        }
    }

    // Pattern/cache accounting (zero when legs off).
    let mut pattern_candidates = 0usize;
    let mut pattern_certified = 0usize;
    let mut cache_hits = 0usize;
    let mut cache_invalidated = 0usize;

    // Leg 6: pattern compression candidates — certified statistical patterns
    // (Redis Agent Memory working→long-term lifecycle idea) replacing their raw
    // events. Pushed before selection so they compete in the fused ranking;
    // their `Reason::PatternRepresented` audit path is the pattern's
    // `derived_from`. Off by default → baseline untouched.
    let mut pattern_ran = false;
    if cfg.patterns {
        if let Some(patterns) = &extra.patterns {
            pattern_ran = true;
            for p in patterns {
                pattern_candidates += 1;
                let support = p.derived_from.len();
                push(
                    ContextCandidate {
                        id: format!("pattern:{}", p.id),
                        kind: "pattern".into(),
                        label: p.body.clone(),
                        body: p.body.clone(),
                        tokens: count_tokens(&p.body),
                        score_lexical: None,
                        score_structural: Some(p.confidence),
                        score_semantic: None,
                        score_exact: false,
                        fused_rank: None,
                        fused_score: None,
                        selected: false,
                        reason: Some(Reason::PatternRepresented { support }),
                    },
                    &mut candidates,
                    &mut by_id,
                );
                pattern_certified += 1;
            }
        }
    }

    // Leg 7: dependency-aware semantic cache (RedisVL cosine-threshold idea,
    // Physis twist = dependency validator). A hit is a candidate only when
    // deps are fresh; an invalidated entry is recorded for the HUD but not
    // selected, so "why did this NOT come from cache" is inspectable.
    let mut cache_ran = false;
    if cfg.cache {
        if let Some((cache, deps)) = extra.cache {
            if let Some(world) = extra.world {
                if let Some(emb) = embedder {
                    cache_ran = true;
                    let qv = emb.embed(q);
                    if !qv.is_empty() {
                        let label: &'static str = "hash";
                        let lookup = cache.lookup(q, &qv, deps, world, label, false);
                        inject_cache_candidate(
                            &lookup,
                            &mut candidates,
                            &mut by_id,
                            &mut cache_hits,
                            &mut cache_invalidated,
                            deps.len(),
                        );
                    }
                }
            }
        }
    }
    let _ = cache_ran;
    let _ = pattern_ran;

    // Containment: safe by default. Absent, unset, or unrecognized clearance
    // is treated as `internal` (rank 1), so candidates classified above internal
    // (`restricted`, `secret`) never reach the packet or its assembled text.
    // Only an explicit, known clearance level at or above a candidate's class
    // permits it. Derived from supporting observations; never stored.
    let clr_name = cfg.clearance.as_deref().unwrap_or("internal");
    let clr_rank = class_rank(clr_name);
    let before = candidates.len();
    candidates.retain(|c| class_rank(&entity_class(snap, &c.id)) <= clr_rank);
    // Rebuild the id index after retain so lexical ordering stays valid.
    by_id.clear();
    for (i, c) in candidates.iter().enumerate() {
        by_id.insert(c.id.clone(), i);
    }
    let withheld_restricted = before - candidates.len();

    // Fuse: RRF over the legs that ran (physis-core `fuse_rrf`, k=60).
    let mut rankings: Vec<Vec<usize>> = Vec::new();
    if exact_ran {
        rankings.push(
            candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| c.score_exact)
                .map(|(i, _)| i)
                .collect(),
        );
    }
    if lexical_ran {
        // order of first appearance in lexical_ids
        let order: Vec<usize> = lexical_ids
            .iter()
            .filter_map(|id| by_id.get(id).copied())
            .collect();
        rankings.push(order);
    }
    if semantic_ran {
        // order of first appearance in semantic_ids (best cosine first)
        let order: Vec<usize> = semantic_ids
            .iter()
            .filter_map(|id| by_id.get(id).copied())
            .collect();
        rankings.push(order);
    }
    if structural_ran {
        rankings.push(
            candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| c.score_structural.is_some())
                .map(|(i, _)| i)
                .collect(),
        );
    }
    let fused = fuse_rrf(
        &rankings.iter().map(|r| r.as_slice()).collect::<Vec<_>>(),
        60.0,
    );
    for (rank, (idx, score)) in fused.iter().enumerate() {
        candidates[*idx].fused_rank = Some(rank);
        candidates[*idx].fused_score = Some(*score);
    }
    // Lower grade sorts last: an ingested `document:` fact never outranks a
    // hand-authored one — a doc comment is knowledge about the code, not a fact
    // the code states — and a recorded run (result dump, eval table, evidence
    // receipt) never outranks either. Stable within a grade by fused rank.
    candidates.sort_by(|a, b| {
        let ka = (
            evidence_grade(snap, &a.kind, &a.id),
            a.fused_rank.unwrap_or(usize::MAX),
        );
        let kb = (
            evidence_grade(snap, &b.kind, &b.id),
            b.fused_rank.unwrap_or(usize::MAX),
        );
        ka.cmp(&kb)
    });
    // Anchoring: when the query names an object outright, that object leads.
    // Retrieval is BM25 over prose, so `explore "cargo-util"` on rust-lang/cargo
    // ranked a `clippy.toml` that merely mentions the string above the crate —
    // and the review built from that packet answered a question about the lint
    // config. Exactness beats relevance when the caller named the thing.
    if let Some(anchor) = focus
        .map(|f| f.to_string())
        .or_else(|| super::explore::exact_anchor_public(snap, engine, q))
    {
        if let Some(pos) = candidates.iter().position(|c| c.id == anchor) {
            let lead = candidates.remove(pos);
            candidates.insert(0, lead);
        }
    }
    // The receipt's rank must name the position the candidate actually
    // holds: grade demotion moves candidates after the fusion stamped
    // them, so re-stamp here.
    for (pos, c) in candidates.iter_mut().enumerate() {
        if c.fused_rank.is_some() {
            c.fused_rank = Some(pos);
        }
    }

    // Select: exact always survives; then fused order under the hard budget,
    // skip-and-continue (a smaller later candidate can still fit).
    let mut strategies: Vec<&'static str> = Vec::new();
    if exact_ran {
        strategies.push(Strategy::Exact.label());
    }
    if lexical_ran {
        strategies.push(Strategy::Lexical.label());
    }
    if semantic_ran {
        strategies.push(Strategy::Semantic.label());
    }
    if scale_ran {
        strategies.push(Strategy::Scale.label());
    }
    if structural_ran {
        strategies.push(Strategy::Structural.label());
    }
    if pattern_ran {
        strategies.push("pattern");
    }
    if cache_ran {
        strategies.push("cache");
    }

    // Inject hit/invalidated candidates from a cache lookup result.
    // Invalidated entries surface for the HUD but are NOT selected.
    fn inject_cache_candidate(
        lookup: &crate::cache::Lookup,
        candidates: &mut Vec<ContextCandidate>,
        by_id: &mut std::collections::BTreeMap<String, usize>,
        hits: &mut usize,
        invalidated: &mut usize,
        deps_len: usize,
    ) {
        match lookup {
            crate::cache::Lookup::Hit { entry, similarity } => {
                let c = ContextCandidate {
                    id: format!("cache:hit:{}", entry.id),
                    kind: "cache".into(),
                    label: entry.result.clone(),
                    body: entry.result.clone(),
                    tokens: count_tokens(&entry.result),
                    score_lexical: None,
                    score_structural: None,
                    score_semantic: Some(*similarity),
                    score_exact: false,
                    fused_rank: None,
                    fused_score: None,
                    selected: false,
                    reason: Some(Reason::CacheHit {
                        deps_ok: deps_len,
                        similarity: *similarity,
                    }),
                };
                let i = by_id.len();
                by_id.insert(c.id.clone(), i);
                candidates.push(c);
                *hits += 1;
            }
            crate::cache::Lookup::Invalidated {
                stale,
                similarity,
                changed,
            } => {
                candidates.push(ContextCandidate {
                    id: format!("cache:inv:{}", stale.id),
                    kind: "cache".into(),
                    label: stale.result.clone(),
                    body: stale.result.clone(),
                    tokens: count_tokens(&stale.result),
                    score_lexical: None,
                    score_structural: None,
                    score_semantic: Some(*similarity),
                    score_exact: false,
                    fused_rank: None,
                    fused_score: None,
                    selected: false,
                    reason: Some(Reason::CacheInvalidated {
                        changed: changed.clone(),
                        similarity: *similarity,
                    }),
                });
                *invalidated += 1;
            }
            crate::cache::Lookup::Miss => {}
        }
    }

    // ── Charge what will actually be emitted ────────────────────────────────
    // Candidates were built with the cost of their label alone, so ids, the
    // `[kind]` marker and the line separators were free: `selected_tokens`
    // under-counted the packet and `assembled_tokens` — measured honestly on the
    // joined string — could exceed the budget it was supposedly capped by.
    //
    // The cost and the assembler now share one line renderer, so the number the
    // budget is enforced against is the text that ships. `+ 1` is the newline
    // that joins this line to the next.
    let header_cost = if candidates.iter().any(|c| c.kind == "lift") {
        count_tokens("STRUCTURAL") + count_tokens("EXCEPTIONS") + 2
    } else {
        0
    };
    for c in candidates.iter_mut() {
        c.tokens = count_tokens(&render_line(&c.kind, &c.id, &c.label)) + 1;
    }

    // The headers only exist if a lift is actually selected, so their cost is
    // charged when the first lift is — charging them up front would report a
    // cost for text the packet does not contain.
    let mut header_charged = false;
    let mut selected_tokens = 0usize;
    let mut duplicates = 0usize;
    // Scale accounting (S6). Zero when scale is off; baseline behaviour and
    // stats are untouched in that case.
    let mut represented_facts = 0usize;
    let mut represented_tokens = 0usize;
    let mut exceptions_retained = 0usize;
    // Lower-scale fact id → representing lift id, filled as lifts are
    // selected. Summary mode drops a raw structural fact when it is an
    // endpoint of a selected lift's supporting evidence — the precise
    // relation, not a guess from crate shapes.
    let mut covered_facts: std::collections::BTreeMap<String, String> = Default::default();
    for i in 0..candidates.len() {
        let (exact, tokens, rank, score, body, cid, kind, lexical_evidence) = {
            let c = &candidates[i];
            // Task evidence is a lexical hit that actually discriminates: a
            // zero BM25 score means the term matched but carries no
            // information (idf = 0 — it appears everywhere), which is not
            // evidence and must not block representation.
            let lex = c.score_lexical.map(|s| s > 0.0).unwrap_or(false);
            (
                c.score_exact,
                c.tokens,
                c.fused_rank,
                c.best_fused_score(),
                c.body.clone(),
                c.id.clone(),
                c.kind.clone(),
                lex,
            )
        };
        if exact {
            // Exact relevance does not exempt content from the cap. A budget is a
            // budget: at budget 0 nothing is selected, however exact it is, and
            // the candidate says why it was left out.
            if tokens <= cfg.budget.saturating_sub(selected_tokens) {
                candidates[i].selected = true;
                candidates[i].reason = Some(Reason::ExactMatch);
                selected_tokens += tokens;
                if scale_ran {
                    exceptions_retained += 1;
                }
            } else {
                candidates[i].reason = Some(Reason::BudgetExceeded {
                    needed: tokens,
                    remaining: cfg.budget.saturating_sub(selected_tokens),
                });
            }
            continue;
        }
        // Summary mode, checked BEFORE dedup: a raw structural-only fact
        // covered by an already selected lift is dropped as RepresentedBy.
        // Representation is exact (the fact is an endpoint of the lift's
        // audited supporting edges) and names its audit path; dedup is a
        // heuristic text similarity. The precise reason wins, or the receipt
        // would blame a duplicate instead of the compression.
        if cfg.scale_summary && kind != "lift" && !lexical_evidence {
            if let Some(lift_id) = covered_facts.get(&cid) {
                candidates[i].reason = Some(Reason::RepresentedBy {
                    id: lift_id.clone(),
                });
                represented_facts += 1;
                represented_tokens += tokens;
                continue;
            }
        }
        if cfg.dedup {
            let dup_of = candidates[..i]
                .iter()
                .filter(|p| p.selected)
                .find(|p| jaccard(&p.body, &body) >= cfg.dedup_threshold)
                .map(|p| p.id.clone());
            if let Some(of) = dup_of {
                candidates[i].reason = Some(Reason::DuplicateOf { of });
                duplicates += 1;
                continue;
            }
        }
        // A lift carries the two structural headers with it: charge them to the
        // first one so the cap covers the whole emitted text.
        let structural = if kind == "lift" && !header_charged {
            header_cost
        } else {
            0
        };
        let remaining = cfg.budget.saturating_sub(selected_tokens);
        if tokens + structural <= remaining {
            candidates[i].selected = true;
            candidates[i].reason = Some(if kind == "lift" {
                Reason::Lifted {
                    transition: "file/symbol → crate",
                    support: lift_support(&cid, &lifted),
                }
            } else {
                Reason::Ranked {
                    rank: rank.unwrap_or(usize::MAX),
                    fused_score: score,
                }
            });
            selected_tokens += tokens + structural;
            if kind == "lift" {
                if structural > 0 {
                    header_charged = true;
                }
                if let Some(r) = lift_receipt(&cid, &lifted) {
                    for key in &r.supporting {
                        if let Some((src, tgt)) = endpoints_of(key) {
                            covered_facts.insert(src, cid.clone());
                            covered_facts.insert(tgt, cid.clone());
                        }
                    }
                }
            } else if scale_ran && !lexical_evidence {
                exceptions_retained += 1;
            }
        } else if selected_tokens + tokens > cfg.budget {
            candidates[i].reason = Some(Reason::BudgetExceeded {
                needed: tokens,
                remaining,
            });
        }
    }
    // Window-closed reasons for unranked leftovers.
    for c in candidates.iter_mut() {
        if !c.selected && c.reason.is_none() {
            c.reason = Some(Reason::WindowClosed { window: cfg.window });
        }
    }

    // Ranking objective (opt-in) runs BEFORE assembly: a reader receives the
    // assembled text, so sorting candidates afterwards changed only the
    // receipts while the payload kept the old first line. Coverage was decided
    // above; this reorders the selected block and leaves unselected rows in
    // their original relative order.
    if cfg.top1 {
        let mut file_score: std::collections::BTreeMap<String, f32> = Default::default();
        for hit in &bm_ranked {
            if let Some(e) = snap.entities.get(&hit.entity_id) {
                if e.kind == "file" {
                    // Keyed by original id: score_of resolves handles
                    // the same way (named mode: identity both sides).
                    file_score.insert(snap.original_id(&e.id.0).to_string(), hit.score as f32);
                }
            }
        }
        let score_of = |c: &ContextCandidate| -> f32 {
            let orig = snap.original_id(&c.id);
            let file = if let Some(rest) = orig.strip_prefix("symbol:") {
                rest.split_once("::").map(|(p, _)| format!("file:{p}"))
            } else if orig.starts_with("file:") {
                Some(orig.to_string())
            } else {
                None
            };
            file.and_then(|f| file_score.get(&f).copied())
                .unwrap_or(0.0)
        };
        let mut selected: Vec<ContextCandidate> = Vec::new();
        let mut unselected: Vec<ContextCandidate> = Vec::new();
        for candidate in candidates.drain(..) {
            if candidate.selected {
                selected.push(candidate);
            } else {
                unselected.push(candidate);
            }
        }
        selected.sort_by(|a, b| {
            score_of(b)
                .partial_cmp(&score_of(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.fused_rank
                        .unwrap_or(usize::MAX)
                        .cmp(&b.fused_rank.unwrap_or(usize::MAX))
                })
        });
        candidates.extend(selected);
        candidates.extend(unselected);
    }

    // Assemble + account. Both sides count the joined string (honest
    // accounting, physis-core map.rs rule).
    // Assemble + account. Both sides count the joined string (honest
    // accounting, physis-core map.rs rule).
    //
    // Baseline (scale off) is byte-identical to the pre-scale compiler: a flat
    // list. With selected lifts, the compressed relations are grouped under
    // STRUCTURAL and the retained raw facts under EXCEPTIONS, so a reader can
    // see what was compressed and what deliberately was not.
    let any_lift_selected = candidates.iter().any(|c| c.selected && c.kind == "lift");
    let assembled = if any_lift_selected {
        let mut out: Vec<String> = vec!["STRUCTURAL".into()];
        for c in candidates.iter().filter(|c| c.selected && c.kind == "lift") {
            out.push(render_line(&c.kind, &c.id, &c.label));
        }
        out.push("EXCEPTIONS".into());
        for c in candidates.iter().filter(|c| c.selected && c.kind != "lift") {
            out.push(render_line(&c.kind, &c.id, &c.label));
        }
        out.join("\n")
    } else {
        candidates
            .iter()
            .filter(|c| c.selected)
            .map(|c| render_line(&c.kind, &c.id, &c.label))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // `count_tokens` has a floor of one. An empty packet costs nothing, and
    // reporting it as one would make a budget-0 compile look like an overflow.
    let assembled_tokens = if assembled.is_empty() {
        0
    } else {
        count_tokens(&assembled)
    };
    debug_assert!(
        assembled_tokens <= cfg.budget,
        "assembled {} exceeds budget {} — the charge and the renderer disagree",
        assembled_tokens,
        cfg.budget
    );
    let candidate_tokens: usize = candidates.iter().map(|c| c.tokens).sum();
    let truncated = candidates
        .iter()
        .any(|c| matches!(c.reason, Some(Reason::BudgetExceeded { .. })));

    // Scale receipts: only for SELECTED lifts, support equal to the count of
    // backing lower-scale facts, each fact addressable by its canonical key.
    let selected_lift_ids: std::collections::BTreeSet<&String> = candidates
        .iter()
        .filter(|c| c.selected && c.kind == "lift")
        .map(|c| &c.id)
        .collect();
    let lifted_receipts: Vec<LiftedReceipt> = lifted
        .iter()
        .filter(|r| selected_lift_ids.contains(&lift_id_of(r)))
        .cloned()
        .collect();
    let lifted_selected = lifted_receipts.len();
    let compressed_tokens: usize = candidates
        .iter()
        .filter(|c| c.selected && c.kind == "lift")
        .map(|c| c.tokens)
        .sum();

    let stats = ContextStats {
        budget: cfg.budget,
        candidate_objects: candidates.len(),
        candidate_tokens,
        selected_objects: candidates.iter().filter(|c| c.selected).count(),
        selected_tokens,
        dropped_tokens: candidate_tokens.saturating_sub(selected_tokens),
        duplicate_objects: duplicates,
        truncated,
        strategies,
        utilization: if cfg.budget == 0 {
            0.0
        } else {
            (selected_tokens as f32 / cfg.budget as f32).min(1.0)
        },
        reduction_pct: if candidate_tokens == 0 {
            0.0
        } else {
            ((candidate_tokens.saturating_sub(selected_tokens)) as f32 / candidate_tokens as f32)
                .min(1.0)
        },
        lifted_selected,
        represented_facts,
        represented_tokens,
        compressed_tokens,
        compression_ratio: if compressed_tokens == 0 {
            0.0
        } else {
            represented_tokens as f32 / compressed_tokens as f32
        },
        exceptions_retained,
        lifted_receipts,
        pattern_candidates,
        pattern_certified,
        cache_hits,
        cache_invalidated,
        withheld_restricted,
        cache_hit: false,
        saved_tokens: 0,
        invalidated_by: None,
    };

    let result = CompiledContext {
        query: q.to_string(),
        embedder_label: if semantic_ran { "semantic-leg" } else { "none" },
        embedder_semantic: semantic_ran,
        focus: focus.map(str::to_string),
        candidates,
        stats,
        assembled,
        assembled_tokens,
    };
    if scale_ran {
        // Compression may represent structural facts, never silently discard
        // evidence the equal-budget raw packet could deliver. Scale is opt-in;
        // this verification costs one additional baseline compile when enabled.
        let mut raw = compile_context_impl(
            snap,
            engine,
            query,
            focus,
            &CompileConfig {
                scale: false,
                scale_summary: false,
                ..cfg.clone()
            },
            embedder,
            extra,
        );
        let lost = raw
            .candidates
            .iter()
            .filter(|c| {
                c.selected
                    && (c.score_exact
                        || c.score_lexical.is_some_and(|s| s > 0.0)
                        || focus == Some(c.id.as_str()))
            })
            .any(|candidate| {
                let retained = result
                    .candidates
                    .iter()
                    .any(|c| c.selected && c.id == candidate.id);
                let represented = !candidate.score_exact
                    && !candidate.score_lexical.is_some_and(|s| s > 0.0)
                    && result.stats.lifted_receipts.iter().any(|r| {
                        r.supporting
                            .iter()
                            .filter_map(|key| endpoints_of(key))
                            .any(|(a, b)| a == candidate.id || b == candidate.id)
                    });
                !retained && !represented
            });
        if lost {
            raw.stats.strategies.push("scale-evidence-fallback");
            return raw;
        }
    }
    result
}

/// Typed depth-1 neighbourhood: (id, predicate). Both directions (what X
/// depends on AND what depends on X), stable order, deduped.
fn neighbours(engine: &QueryEngine<'_>, id: &str) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (p, label) in [
        (physis_kernel::RelationType::DependsOn, "depends_on"),
        (physis_kernel::RelationType::ChangedIn, "changed_in"),
        (physis_kernel::RelationType::Defines, "defines"),
        (physis_kernel::RelationType::DerivedFrom, "derived_from"),
    ] {
        for n in engine.neighbor_ids(id, p) {
            if seen.insert(n.clone()) {
                out.push((n, label));
            }
        }
    }
    for t in engine.related_tests(id) {
        if seen.insert(t.clone()) {
            out.push((t, "tested_by"));
        }
    }
    out
}

// ---- S6 scale helpers ------------------------------------------------------

/// Structural candidate for one existing entity id. Shared by the anchor,
/// member-file and neighbour pushes so all three carry identical scoring.
pub(crate) fn anchor_candidate(snap: &Snapshot, id: &str) -> ContextCandidate {
    let e = snap
        .entities
        .get(id)
        .expect("anchor_candidate requires an existing entity");
    ContextCandidate {
        id: e.id.0.clone(),
        kind: e.kind.clone(),
        label: e.label.clone(),
        body: e.label.clone(),
        tokens: count_tokens(&e.label),
        score_lexical: None,
        score_structural: Some(1.0),
        score_semantic: None,
        score_exact: false,
        fused_rank: None,
        fused_score: None,
        selected: false,
        reason: None,
    }
}

/// Files owned by a `package:<name>` anchor's crate: the crate's own sources.
/// Deterministic BTreeMap order, capped so one package cannot flood the
/// candidate window. Non-package anchors have no member files (empty).
fn member_files(snap: &Snapshot, anchor: &str, cap: usize) -> Vec<String> {
    let Some(name) = anchor.strip_prefix("package:") else {
        return Vec::new();
    };
    let owners = [format!("crates/{name}"), format!("apps/{name}")];
    snap.entities
        .values()
        .filter(|e| e.kind == "file")
        .filter(|e| {
            physis_projection::scale::owner_crate(&e.id.0)
                .map(|o| owners.contains(&o))
                .unwrap_or(false)
        })
        .map(|e| e.id.0.clone())
        .take(cap)
        .collect()
}

/// Crate-owner resolution, re-exported from the projection layer so the
/// compiler and the lift share one definition of "which crate owns this id".
fn px_owner_crate(id: &str) -> Option<String> {
    physis_projection::scale::owner_crate(id)
}

/// Canonical candidate id for one lifted relation.
fn lift_id_of(r: &LiftedReceipt) -> String {
    format!("lift:{} {} {}", r.source, r.predicate, r.target)
}

/// Receipt for a lifted candidate id, if it exists in this run's lift set.
fn lift_receipt<'a>(
    lift_candidate_id: &str,
    lifted: &'a [LiftedReceipt],
) -> Option<&'a LiftedReceipt> {
    lifted.iter().find(|r| lift_id_of(r) == lift_candidate_id)
}

/// Support count of a lifted candidate id (0 when unknown — never guessed).
fn lift_support(lift_candidate_id: &str, lifted: &[LiftedReceipt]) -> usize {
    lift_receipt(lift_candidate_id, lifted)
        .map(|r| r.support)
        .unwrap_or(0)
}

/// Split a canonical edge key `<src>|<PRED>|<tgt>` back into its endpoints.
/// Keys are built by `Relation::key`, so this is exact, not heuristic.
fn endpoints_of(edge_key: &str) -> Option<(String, String)> {
    let mut it = edge_key.splitn(3, '|');
    let src = it.next()?.to_string();
    let pred = it.next()?;
    if pred.is_empty() {
        return None;
    }
    let tgt = it.next()?.to_string();
    if tgt.is_empty() {
        return None;
    }
    Some((src, tgt))
}

/// Lift the lower-scale IMPORTS facts incident to `crate_dir` into crate-level
/// relations, keeping every supporting edge key as the audit path. Only
/// cross-crate facts lift; intra-crate facts and unresolvable ids are excluded
/// and reported by absence (the scale.rs contract, unchanged).
fn lift_imports_with_provenance(snap: &Snapshot, crate_dir: &str) -> Vec<LiftedReceipt> {
    let mut grouped: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = Default::default();
    for e in &snap.edges {
        if e.predicate != physis_kernel::RelationType::Imports {
            continue;
        }
        let (Some(s), Some(t)) = (px_owner_crate(&e.source.0), px_owner_crate(&e.target.0)) else {
            continue;
        };
        if s == t {
            continue; // intra-crate: nothing to compress
        }
        if s != crate_dir && t != crate_dir {
            continue; // anchor-crate neighbourhood only: bounded, relevant
        }
        // Dedupe by canonical edge key: several `use` statements between the
        // same pair are ONE lower-scale fact, and support must count facts.
        grouped.entry((s, t)).or_default().insert(e.key());
    }
    grouped
        .into_iter()
        .map(|((s, t), supporting)| {
            let supporting: Vec<String> = supporting.into_iter().collect();
            LiftedReceipt {
                support: supporting.len(),
                source: s,
                target: t,
                predicate: "IMPORTS",
                supporting,
            }
        })
        .collect()
}

/// Reciprocal rank fusion (physis-core `fuse_rrf`, verbatim semantics):
/// `score = Σ 1/(k + rank)`, 1-based rank, ties keep ascending index order.
pub fn fuse_rrf(rankings: &[&[usize]], k: f32) -> Vec<(usize, f32)> {
    let mut acc: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
    for list in rankings {
        for (rank, doc) in list.iter().enumerate() {
            let contribution = 1.0_f32 / (k + (rank + 1) as f32);
            let score = acc.get(doc).copied().unwrap_or(0.0) + contribution;
            acc.insert(*doc, score);
        }
    }
    let mut out: Vec<(usize, f32)> = acc.into_iter().collect();
    out.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::RelationType;
    use physis_kernel::{EntityId, Relation, TemporalValidity};
    use std::collections::BTreeMap;

    pub(crate) fn ent(kind: &str, key: &str) -> physis_query::Entity {
        physis_query::Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![],
        }
    }

    fn rel(a: &str, p: RelationType, b: &str) -> Relation {
        Relation {
            source: EntityId::new("file", a),
            predicate: p,
            target: EntityId::new("file", b),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    fn classified_snap() -> Snapshot {
        // Two entities: one public, one restricted (class prop on its
        // supporting observation). Same query hit so both compete for the
        // packet; only clearance decides who survives.
        let mut entities = BTreeMap::new();
        for k in ["query topic pub", "query topic sec"] {
            let e = ent("file", k);
            entities.insert(e.id.0.clone(), e);
        }
        let mut observations = Vec::new();
        for (i, (subject, class)) in [
            ("file:query topic pub", "public"),
            ("file:query topic sec", "restricted"),
        ]
        .iter()
        .enumerate()
        {
            let mut o = physis_kernel::Observation::new("test", *subject)
                .with_body(format!("{subject} mentions the query topic"));
            o.seq = (i + 1) as u64;
            o.props.insert("class".into(), class.to_string());
            observations.push(o);
        }
        let e = entities.get_mut("file:query topic pub").unwrap();
        e.evidence = vec![1];
        let e = entities.get_mut("file:query topic sec").unwrap();
        e.evidence = vec![2];
        Snapshot {
            entities,
            edges: Vec::new(),
            observations,
            contradictions: Vec::new(),
            revision: None,
            ambiguous_symbols: std::collections::BTreeSet::new(),
            base_commit: None,
            worktree_dirty: None,
            root: None,
            class_ranks: std::collections::BTreeMap::new(),
            opaque_paths: BTreeMap::new(),
            opaque_ids: Default::default(),
            aliases: BTreeMap::new(),
            package_dirs: BTreeMap::new(),
            retracted: Vec::new(),
        }
    }

    #[test]
    fn clearance_withholds_above_level_and_counts() {
        let snap = classified_snap();
        let engine = QueryEngine::new(&snap);
        // NOTE: entity_class baselines at internal (rank 1) — a
        // `class:public` observation cannot lower an entity below the
        // baseline — so "internal" is the lowest clearance that admits the
        // public-classed entity. The baseline choice is recorded as an
        // operator decision item in the L-P2 receipt.
        let cfg = CompileConfig {
            budget: 1600,
            clearance: Some("internal".into()),
            ..Default::default()
        };
        let cc = compile_context(&snap, &engine, "query topic", None, &cfg);
        assert!(
            cc.candidates.iter().all(|c| c.id != "file:query topic sec"),
            "restricted candidate must be withheld at public clearance"
        );
        assert_eq!(
            cc.stats.withheld_restricted, 1,
            "withheld count must say so"
        );
        assert!(
            cc.candidates.iter().any(|c| c.id == "file:query topic pub"),
            "public candidate must survive"
        );
    }

    #[test]
    fn clearance_none_defaults_to_internal_and_withholds_restricted() {
        // SAFE BY DEFAULT (L-P2 card b): absent/None clearance is treated as
        // `internal`, so restricted and secret candidates never reach the
        // packet, and the withheld count says so. This pins the semantics —
        // a regression back to "None = no filtering" cannot pass unnoticed.
        let snap = classified_snap();
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(
            &snap,
            &engine,
            "query topic",
            None,
            &CompileConfig::default(),
        );
        assert!(
            cc.candidates.iter().all(|c| c.id != "file:query topic sec"),
            "restricted candidate must be withheld when no clearance is declared"
        );
        assert_eq!(cc.stats.withheld_restricted, 1);
        assert!(
            cc.candidates.iter().any(|c| c.id == "file:query topic pub"),
            "internal-or-below candidate must survive the default"
        );
    }

    #[test]
    fn clearance_secret_admits_everything_and_counts_zero_withheld() {
        let snap = classified_snap();
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 1600,
            clearance: Some("secret".into()),
            ..Default::default()
        };
        let cc = compile_context(&snap, &engine, "query topic", None, &cfg);
        assert!(cc.candidates.iter().any(|c| c.id == "file:query topic sec"));
        assert!(cc.candidates.iter().any(|c| c.id == "file:query topic pub"));
        assert_eq!(cc.stats.withheld_restricted, 0);
    }

    #[test]
    fn unknown_clearance_values_are_refused_not_demoted() {
        // class_rank maps unknown to internal; validation must catch the
        // typo BEFORE compiling, or `restrcted` silently widens the packet.
        assert!(valid_clearance("public"));
        assert!(valid_clearance("SECRET"));
        assert!(!valid_clearance("restrcted"));
        assert!(!valid_clearance(""));
        assert!(!valid_clearance("topsecret"));
    }

    pub(crate) fn snap_with(query_hit: bool) -> Snapshot {
        let mut entities = BTreeMap::new();
        for k in ["ctxpack", "budget", "engine", "unrelated"] {
            let e = ent("symbol", k);
            entities.insert(e.id.0.clone(), e);
        }
        if query_hit {
            let e = ent("file", "ctx.rs");
            entities.insert(e.id.0.clone(), e);
            // The edge fixture targets file:budget, so it must exist as a file
            // entity for the structural leg to merge a candidate.
            let b = ent("file", "budget");
            entities.insert(b.id.0.clone(), b);
        }
        let edges = vec![
            rel("ctx.rs", RelationType::DependsOn, "budget"),
            rel("engine", RelationType::DependsOn, "ctx.rs"),
        ];
        Snapshot {
            entities,
            edges,
            ..Default::default()
        }
    }

    #[test]
    fn calls_leg_surfaces_callee_only_when_enabled() {
        let mut entities = BTreeMap::new();
        for k in ["invoice_total", "calculate_price", "preview_total"] {
            let e = ent("symbol", k);
            entities.insert(e.id.0.clone(), e);
        }
        let edges = vec![Relation {
            source: EntityId::new("symbol", "invoice_total"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "calculate_price"),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }];
        let snap = Snapshot {
            entities,
            edges,
            ..Default::default()
        };
        let engine = QueryEngine::new(&snap);
        let cc_off = compile_context(
            &snap,
            &engine,
            "invoice total",
            None,
            &CompileConfig {
                calls: false,
                ..CompileConfig::default()
            },
        );
        assert!(
            cc_off
                .candidates
                .iter()
                .all(|c| !c.id.ends_with("calculate_price")),
            "baseline (calls off): the callee must not be a candidate"
        );
        let cc_on = compile_context(
            &snap,
            &engine,
            "invoice total",
            None,
            &CompileConfig {
                calls: true,
                ..CompileConfig::default()
            },
        );
        assert!(
            cc_on
                .candidates
                .iter()
                .any(|c| c.id.ends_with("calculate_price")),
            "calls leg on: the callee becomes a candidate"
        );
    }

    #[test]
    fn budget_never_exceeded_and_truncation_reported() {
        // Fixture with several same-prefix entities so the query surfaces many
        // candidates and the tiny budget actually binds.
        let mut entities = BTreeMap::new();
        for k in ["dup_a", "dup_b", "dup_c", "dup_d", "dup_e"] {
            let e = ent("symbol", k);
            entities.insert(e.id.0.clone(), e);
        }
        let snap = Snapshot {
            entities,
            ..Default::default()
        };
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 2,
            window: 40,
            ..Default::default()
        };
        let cc = compile_context(&snap, &engine, "dup", None, &cfg);
        assert!(
            cc.stats.selected_tokens <= cc.stats.budget,
            "hard budget breached: {:?}",
            cc.stats
        );
        assert!(cc.stats.truncated, "tiny budget must report truncation");
        assert!(cc.stats.selected_objects < cc.stats.candidate_objects);
    }

    #[test]
    fn exact_match_always_survives_and_is_reasoned() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(&snap, &engine, "ctxpack", None, &CompileConfig::default());
        let exact = cc
            .candidates
            .iter()
            .find(|c| c.score_exact)
            .expect("exact candidate");
        assert!(exact.selected);
        assert_eq!(exact.reason, Some(Reason::ExactMatch));
    }

    #[test]
    fn document_facts_rank_below_hand_authored_facts() {
        // The document's prose is the STRONGER lexical match for the
        // query — BM25 scores it above the symbol — so without the
        // lower-grade discount it would lead the fused order. The
        // discount must hold it below the hand-authored fact.
        let mut entities = BTreeMap::new();
        // Fillers give the query terms a non-zero idf: with two docs
        // both containing "retry", BM25's idf collapses to zero and
        // nothing discriminates.
        for k in ["alpha", "beta", "gamma"] {
            let e = ent("symbol", k);
            entities.insert(e.id.0.clone(), e);
        }
        let sym = ent("symbol", "retry");
        entities.insert(sym.id.0.clone(), sym);
        // The engine sets a document entity's label to its doc prose
        // (whitespace flattened); mirror that here.
        let doc = physis_query::Entity {
            id: EntityId::new("document", "src/lib.rs::1"),
            kind: "document".into(),
            label: "retry the retry loop with backoff".into(),
            evidence: vec![],
        };
        entities.insert(doc.id.0.clone(), doc);
        let snap = Snapshot {
            entities,
            ..Default::default()
        };
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(
            &snap,
            &engine,
            "retry loop",
            None,
            &CompileConfig::default(),
        );

        let sym_at = cc
            .candidates
            .iter()
            .position(|c| c.id == "symbol:retry")
            .expect("the symbol is a candidate");
        let doc_at = cc
            .candidates
            .iter()
            .position(|c| c.id == "document:src/lib.rs::1")
            .expect("the document fact is retrievable");
        assert!(
            sym_at < doc_at,
            "the lower-grade document must rank below the hand-authored \
             symbol (symbol@{sym_at}, document@{doc_at})"
        );
        // Lower grade is an ordering, not a filter: the ingested fact
        // survives selection with a ranked receipt.
        assert!(
            cc.candidates[doc_at].selected,
            "the document fact is selected"
        );
        assert!(
            matches!(cc.candidates[doc_at].reason, Some(Reason::Ranked { .. })),
            "the document fact carries a ranked receipt"
        );
        // The packet the model receives shows the hand-authored fact first.
        let sym_line = cc
            .assembled
            .find("symbol:retry")
            .expect("symbol line in packet");
        let doc_line = cc
            .assembled
            .find("document:src/lib.rs::1")
            .expect("document line in packet");
        assert!(sym_line < doc_line, "packet order matches candidate order");
    }

    #[test]
    fn determinism_same_input_same_selection() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let a = compile_context(&snap, &engine, "ctxpack", None, &CompileConfig::default());
        let b = compile_context(&snap, &engine, "ctxpack", None, &CompileConfig::default());
        assert_eq!(a, b);
    }

    #[test]
    fn every_candidate_has_a_reason() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(&snap, &engine, "ctxpack", None, &CompileConfig::default());
        assert!(
            cc.candidates.iter().all(|c| c.reason.is_some()),
            "unreasoned candidate in: {:?}",
            cc.candidates
        );
    }

    #[test]
    fn stats_internally_consistent() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(&snap, &engine, "ctxpack", None, &CompileConfig::default());
        let s = &cc.stats;
        assert_eq!(
            s.selected_objects,
            cc.candidates.iter().filter(|c| c.selected).count()
        );
        assert_eq!(
            s.selected_tokens,
            cc.candidates
                .iter()
                .filter(|c| c.selected)
                .map(|c| c.tokens)
                .sum::<usize>()
        );
        assert_eq!(s.dropped_tokens, s.candidate_tokens - s.selected_tokens);
        assert!(s.utilization <= 1.0 && s.reduction_pct <= 1.0);
    }

    #[test]
    fn structural_neighbours_pulled_for_focus() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(
            &snap,
            &engine,
            "ctx.rs",
            Some("file:ctx.rs"),
            &CompileConfig::default(),
        );
        assert!(
            cc.stats.strategies.contains(&"graph"),
            "strategies: {:?}",
            cc.stats.strategies
        );
        assert!(cc.candidates.iter().any(|c| c.score_structural.is_some()));
    }

    #[test]
    fn fuse_rrf_is_deterministic_and_tie_stable() {
        let r1 = vec![0usize, 1, 2];
        let r2 = vec![2usize, 1];
        let a = fuse_rrf(&[&r1, &r2], 60.0);
        let b = fuse_rrf(&[&r1, &r2], 60.0);
        assert_eq!(a, b);
        // doc 2 appears in both lists → fused top
        assert_eq!(a[0].0, 2);
    }

    #[test]
    fn zero_budget_selects_nothing_and_says_why() {
        // BEHAVIOR CHANGE (card L01). This test used to assert that exact
        // candidates bypass the budget gate. They do not any more: exact
        // relevance does not exempt content from the cap, so a budget-0 compile
        // returns no selected content and every candidate carries a reason.
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 0,
            ..Default::default()
        };
        let cc = compile_context(&snap, &engine, "ctxpack", None, &cfg);
        assert!(
            cc.candidates.iter().all(|c| !c.selected),
            "budget 0 must select nothing; selected: {:?}",
            cc.candidates
                .iter()
                .filter(|c| c.selected)
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(cc.assembled, "", "budget 0 assembles no content");
        assert_eq!(cc.assembled_tokens, 0);
        assert_eq!(cc.stats.selected_tokens, 0);
        assert!(
            cc.candidates
                .iter()
                .all(|c| matches!(c.reason, Some(Reason::BudgetExceeded { .. }))),
            "every omitted candidate must say the budget is why; reasons: {:?}",
            cc.candidates
                .iter()
                .map(|c| c.reason.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn exact_candidates_pay_their_own_line_cost() {
        // The other half of the behavior change: an exact hit is still selected
        // when the budget can pay for the line it emits — id, marker and
        // separator included, not just the label.
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let tight = compile_context(
            &snap,
            &engine,
            "ctxpack",
            None,
            &CompileConfig {
                budget: 8,
                ..Default::default()
            },
        );
        assert!(
            tight.assembled_tokens <= 8,
            "budget 8 must hold: {}",
            tight.assembled_tokens
        );
        let roomy = compile_context(
            &snap,
            &engine,
            "ctxpack",
            None,
            &CompileConfig {
                budget: 800,
                ..Default::default()
            },
        );
        assert!(
            roomy.stats.selected_tokens <= 800,
            "selected tokens are charged against the budget"
        );
        assert!(
            roomy.candidates.iter().any(|c| c.score_exact && c.selected),
            "an exact hit is still selected when it fits"
        );
        for c in roomy.candidates.iter().filter(|c| c.selected) {
            let charged = count_tokens(&render_line(&c.kind, &c.id, &c.label)) + 1;
            assert_eq!(c.tokens, charged, "charge must match the emitted line");
        }
    }

    #[test]
    fn every_budget_the_packet_holds_including_odd_text() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        for budget in [0usize, 1, 7, 10, 800] {
            let cfg = CompileConfig {
                budget,
                ..Default::default()
            };
            let a = compile_context(&snap, &engine, "ctxpack", None, &cfg);
            assert!(
                a.assembled_tokens <= budget,
                "budget {budget} overflowed: {}",
                a.assembled_tokens
            );
            assert!(
                a.stats.selected_tokens <= budget,
                "budget {budget} selected_tokens overflowed: {}",
                a.stats.selected_tokens
            );
            // Determinism: the same snapshot, query and budget give the same
            // packet, byte for byte.
            let b = compile_context(&snap, &engine, "ctxpack", None, &cfg);
            assert_eq!(
                a.assembled, b.assembled,
                "budget {budget} is not deterministic"
            );
            assert_eq!(
                a.stats, b.stats,
                "budget {budget} stats are not deterministic"
            );
            // Every candidate is either selected or explains itself.
            for c in &a.candidates {
                assert!(
                    c.selected || c.reason.is_some(),
                    "candidate {} is neither selected nor explained",
                    c.id
                );
            }
        }
    }

    #[test]
    fn non_ascii_and_oversized_items_are_charged_like_any_other() {
        let mut snap = snap_with(true);
        // One enormous label and one non-ASCII label, both exact-addressable.
        let big = "é".repeat(4000);
        for (id, label) in [
            ("file:src/huge.rs", big),
            ("file:src/ünïcode.rs", "naïve — 日本語 — résumé".to_string()),
        ] {
            snap.entities.insert(
                id.into(),
                physis_query::Entity {
                    id: physis_kernel::EntityId::new("file", id.trim_start_matches("file:")),
                    kind: "file".into(),
                    label,
                    evidence: vec![],
                },
            );
        }
        let engine = QueryEngine::new(&snap);
        for budget in [0usize, 5, 50, 4000] {
            let cc = compile_context(
                &snap,
                &engine,
                "file:src/huge.rs",
                None,
                &CompileConfig {
                    budget,
                    ..Default::default()
                },
            );
            assert!(
                cc.assembled_tokens <= budget,
                "oversized/non-ascii item overflowed budget {budget}: {}",
                cc.assembled_tokens
            );
        }
        // An item that cannot fit is dropped with a reason, not truncated
        // silently and not shipped over budget.
        let cc = compile_context(
            &snap,
            &engine,
            "file:src/huge.rs",
            None,
            &CompileConfig {
                budget: 10,
                ..Default::default()
            },
        );
        assert!(
            !cc.assembled.contains("huge.rs"),
            "budget 10 must not ship a 4000-char label"
        );
        assert!(cc
            .candidates
            .iter()
            .filter(|c| c.id == "file:src/huge.rs")
            .all(|c| !c.selected && c.reason.is_some()));
    }

    #[test]
    fn pattern_leg_beats_raw_events_under_equal_budget() {
        // 14 cpu observations → one certified pattern. Under a tight budget
        // the compressed pattern candidate must win over emitting 14 raw
        // facts. This is the spine demo: events compress to a pattern.
        use physis_kernel::{ActorId, Delta, EntityId, Fact, Mutation};
        let events: Vec<physis_kernel::Event> = (0..14u64)
            .map(|i| physis_kernel::Event {
                seq: i,
                at: chrono::Utc::now(),
                actor: ActorId("test:t".into()),
                cause: "observe".into(),
                delta: Delta {
                    base_revision: None,
                    mutations: vec![Mutation::FactAdded {
                        fact: Fact {
                            subject: EntityId("service:collibri".into()),
                            predicate: "cpu".into(),
                            object: format!("{}%", 10 + (i % 5)),
                            confidence: 0.9,
                            derived_from: vec![i],
                            method: None,
                        },
                    }],
                },
                evidence: vec![],
                provenance: None,
            })
            .collect();
        let report = physis_reasoning::detect(&events, 3);
        assert_eq!(report.certified.len(), 1);
        let patterns = report.certified;

        let snap = snap_with(false);
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 40,
            patterns: true,
            ..Default::default()
        };
        let extra = crate::ExtraLegs {
            patterns: Some(patterns),
            cache: None,
            world: None,
        };
        let cc = compile_context_with_extra(&snap, &engine, "collibri", None, &cfg, None, &extra);
        let selected = cc
            .candidates
            .iter()
            .filter(|c| c.selected)
            .collect::<Vec<_>>();
        assert!(cc.stats.strategies.contains(&"pattern"));
        assert!(
            selected.iter().any(|c| c.kind == "pattern"),
            "pattern must win; selected: {:?}",
            selected.iter().map(|c| &c.kind).collect::<Vec<_>>()
        );
        assert!(cc.stats.pattern_candidates >= 1 && cc.stats.pattern_certified >= 1);
        // pattern tokens << raw 14-fact tokens
        let _ = events;
    }

    /// Spine Experiment A: raw events vs CertifiedPattern token reduction.
    /// Uses the same counter the context compiler accounts with so the number
    /// is comparable to ContextStats::reduction_pct.
    #[test]
    fn bench_redis_experiment_a_event_to_pattern_reduction() {
        use physis_kernel::{ActorId, Delta, EntityId, Fact, Mutation};
        let events: Vec<physis_kernel::Event> = (0..14u64)
            .map(|i| physis_kernel::Event {
                seq: i,
                at: chrono::Utc::now(),
                actor: ActorId("test:t".into()),
                cause: "observe".into(),
                delta: Delta {
                    base_revision: None,
                    mutations: vec![Mutation::FactAdded {
                        fact: Fact {
                            subject: EntityId("service:collibri".into()),
                            predicate: "cpu".into(),
                            object: format!("{}%", 10 + (i % 5)),
                            confidence: 0.9,
                            derived_from: vec![i],
                            method: None,
                        },
                    }],
                },
                evidence: vec![],
                provenance: None,
            })
            .collect();
        let report = physis_reasoning::detect(&events, 3);
        let pat = &report.certified[0];
        let raw: String = events
            .iter()
            .flat_map(|e| {
                e.delta.mutations.iter().filter_map(|m| {
                    if let Mutation::FactAdded { fact } = m {
                        Some(fact.object.clone())
                    } else {
                        None
                    }
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
        let raw_tokens = count_tokens(&raw);
        let pat_tokens = count_tokens(&pat.body);
        let reduction = (raw_tokens as f32 - pat_tokens as f32) / raw_tokens as f32 * 100.0;
        eprintln!("SPINE-A raw_events=14 raw_tokens={raw_tokens} pattern_tokens={pat_tokens} reduction_pct={reduction:.1} support={} confidence={:.3}", pat.derived_from.len(), pat.confidence);
        assert!(
            reduction > 40.0,
            "pattern must compress raw events by a measurable ratio"
        );
    }
}

/// Adversarial fixture suite + token-economy benchmark (mission §7).
///
/// Not `criterion` — no new deps. The `#[ignore]`d test prints a metrics table;
/// `cargo test -p physis-search --lib -- --ignored --nocapture bench_` runs it.
/// Pass/fail assertions guard the invariants; the printout is for before/after
/// comparison against equal token ceilings.
#[cfg(test)]
mod bench {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    use physis_query::Entity;
    use std::collections::BTreeMap;

    /// Build a snapshot from (id, label) pairs + edges.
    fn fixture(
        ents: &[(&str, &str, &str)], // (kind, key, label)
        edges: &[(&str, RelationType, &str)],
    ) -> Snapshot {
        let mut entities = BTreeMap::new();
        for (kind, key, label) in ents {
            let e = Entity {
                id: EntityId::new(kind, key),
                kind: kind.to_string(),
                label: label.to_string(),
                evidence: vec![],
            };
            entities.insert(e.id.0.clone(), e);
        }
        let edges: Vec<Relation> = edges
            .iter()
            .map(|(a, p, b)| Relation {
                source: EntityId::new("file", a),
                predicate: *p,
                target: EntityId::new("file", b),
                confidence: 1.0,
                provenance: vec![],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            })
            .collect();
        Snapshot {
            entities,
            edges,
            ..Default::default()
        }
    }

    fn engine_of(snap: &Snapshot) -> QueryEngine<'_> {
        QueryEngine::new(snap)
    }

    /// The adversarial corpus: 9 fixture tasks in one snapshot.
    fn adversarial() -> Snapshot {
        fixture(
            &[
                // near-beginning evidence (lexically first in BTreeMap order)
                ("file", "aaa_target.rs", "budget packer core implementation"),
                // near-end evidence
                (
                    "file",
                    "zzz_late.rs",
                    "budget packer regression fix at corpus end",
                ),
                // many duplicates
                (
                    "file",
                    "dup1.rs",
                    "turbine rotor bearing vibration maintenance",
                ),
                (
                    "file",
                    "dup2.rs",
                    "turbine rotor bearing vibration maintenance",
                ),
                (
                    "file",
                    "dup3.rs",
                    "turbine rotor bearing vibration maintenance",
                ),
                // semantically similar distractors (share domain words)
                (
                    "file",
                    "distract_sem1.rs",
                    "turbine blade inspection schedule",
                ),
                (
                    "file",
                    "distract_sem2.rs",
                    "rotor balancing procedure manual",
                ),
                // lexically similar distractors (share tokens, wrong meaning)
                (
                    "file",
                    "distract_lex.rs",
                    "budget approval workflow packer form",
                ),
                // one rare exact identifier
                ("symbol", "physis_q7_rare_symbol", "physis_q7_rare_symbol"),
                // dependency-chain question fixture
                ("file", "dep_a.rs", "dep_a module"),
                ("file", "dep_b.rs", "dep_b module"),
                ("file", "dep_c.rs", "dep_c module"),
            ],
            &[
                ("dep_c.rs", RelationType::DependsOn, "dep_b.rs"),
                ("dep_b.rs", RelationType::DependsOn, "dep_a.rs"),
                ("aaa_target.rs", RelationType::ChangedIn, "zzz_late.rs"),
            ],
        )
    }

    fn run(snap: &Snapshot, query: &str, budget: usize, focus: Option<&str>) -> CompiledContext {
        let engine = engine_of(snap);
        let cfg = CompileConfig {
            budget,
            ..Default::default()
        };
        compile_context(snap, &engine, query, focus, &cfg)
    }

    #[test]
    fn top1_reorders_the_assembled_payload_not_only_receipts() {
        let snap = fixture(
            &[
                (
                    "file",
                    "zzz_distractor.rs",
                    "needle calendar formatting helpers",
                ),
                (
                    "file",
                    "aaa_target.rs",
                    "needle resolver ranker needle needle objective",
                ),
            ],
            &[],
        );
        let engine = engine_of(&snap);
        let compile = |top1: bool| {
            let cfg = CompileConfig {
                budget: 400,
                structural: false,
                top1,
                ..Default::default()
            };
            compile_context(
                &snap,
                &engine,
                "needle resolver ranker",
                Some("file:zzz_distractor.rs"),
                &cfg,
            )
        };
        let base = compile(false);
        let ranked = compile(true);
        let order = |cc: &CompiledContext| -> Vec<String> {
            cc.candidates
                .iter()
                .filter(|c| c.selected)
                .map(|c| c.id.clone())
                .collect()
        };
        assert_eq!(
            order(&base)[0],
            "file:zzz_distractor.rs",
            "the anchor leads by default"
        );
        assert_eq!(
            order(&ranked)[0],
            "file:aaa_target.rs",
            "lexical relevance leads when ranked"
        );
        assert_ne!(
            base.assembled, ranked.assembled,
            "a reader receives `assembled`; reordering only `candidates` changes nothing they see"
        );
        assert!(
            ranked.assembled.starts_with("[file] file:aaa_target.rs"),
            "the assembled payload must start with the ranked first object: {}",
            ranked.assembled
        );
        let mut a = order(&base);
        let mut b = order(&ranked);
        a.sort();
        b.sort();
        assert_eq!(a, b, "ranking must not change what the budget selects");
        assert_eq!(base.assembled_tokens, ranked.assembled_tokens);
    }

    /// The top-1 objective must reorder the packet without changing what the
    /// budget selects: same selected set, same tokens, and the file that
    /// actually carries the query terms appears first. A 1,600-token packet is
    /// read top-down, so this is the difference between "contains the answer"
    /// and "answers".
    #[test]
    fn top1_orders_the_packet_without_changing_coverage() {
        let snap = fixture(
            &[
                (
                    "file",
                    "zzz_distractor.rs",
                    "unrelated calendar formatting helpers",
                ),
                (
                    "file",
                    "aaa_target.rs",
                    "needle resolver ranker top1 objective for packets",
                ),
            ],
            &[],
        );
        let engine = engine_of(&snap);
        let query = "needle resolver ranker";
        let base = {
            let cfg = CompileConfig {
                budget: 400,
                structural: false,
                ..Default::default()
            };
            compile_context(&snap, &engine, query, None, &cfg)
        };
        let ranked = {
            let cfg = CompileConfig {
                budget: 400,
                structural: false,
                top1: true,
                ..Default::default()
            };
            compile_context(&snap, &engine, query, None, &cfg)
        };
        let selected = |cc: &CompiledContext| -> Vec<(String, usize)> {
            cc.candidates
                .iter()
                .filter(|c| c.selected)
                .map(|c| (c.id.clone(), c.tokens))
                .collect()
        };
        let (mut a, mut b) = (selected(&base), selected(&ranked));
        a.sort();
        b.sort();
        assert_eq!(a, b, "top1 must not change what the budget selects");
        let first = ranked
            .candidates
            .iter()
            .find(|c| c.selected)
            .map(|c| c.id.clone())
            .unwrap_or_default();
        assert!(
            first.contains("aaa_target"),
            "the packet's first selected object must be the file that carries the query terms: {first}"
        );
    }

    #[test]
    fn fixture_rare_exact_identifier_survives() {
        let snap = adversarial();
        let cc = run(&snap, "physis_q7_rare_symbol", 1600, None);
        assert!(
            cc.candidates
                .iter()
                .any(|c| c.id.contains("physis_q7_rare_symbol") && c.selected),
            "rare identifier must survive: {:?}",
            cc.stats
        );
    }

    #[test]
    fn fixture_duplicates_suppressed() {
        let snap = adversarial();
        let cc = run(&snap, "turbine rotor bearing vibration", 1600, None);
        assert!(
            cc.stats.duplicate_objects >= 1,
            "duplicates not suppressed: {:?}",
            cc.stats
        );
    }

    #[test]
    fn fixture_dependency_chain_reachable_from_focus() {
        let snap = adversarial();
        // dependency-chain question: focus dep_b, structural leg must pull both ends
        let cc = run(&snap, "dep_b", 1600, Some("file:dep_b.rs"));
        assert!(
            cc.candidates
                .iter()
                .any(|c| c.id == "file:dep_a.rs" && c.score_structural.is_some()),
            "upstream dependency missed"
        );
        assert!(
            cc.candidates
                .iter()
                .any(|c| c.id == "file:dep_c.rs" && c.score_structural.is_some()),
            "downstream dependent missed"
        );
    }

    #[test]
    fn fixture_change_impact_via_changed_in() {
        let snap = adversarial();
        let cc = run(&snap, "aaa_target", 1600, Some("file:aaa_target.rs"));
        assert!(
            cc.candidates.iter().any(|c| c.id == "file:zzz_late.rs"),
            "changed-in neighbour missed"
        );
    }

    #[test]
    fn fixture_lexical_distractors_ranked_below_real_match() {
        let snap = adversarial();
        let cc = run(&snap, "budget packer", 1600, None);
        let real = cc
            .candidates
            .iter()
            .find(|c| c.id == "file:aaa_target.rs")
            .expect("target candidate present");
        let fake = cc
            .candidates
            .iter()
            .find(|c| c.id == "file:distract_lex.rs")
            .expect("distractor candidate present");
        let rr = real.fused_rank.unwrap_or(usize::MAX);
        let rf = fake.fused_rank.unwrap_or(usize::MAX);
        assert!(
            rr < rf,
            "real match must outrank lexical distractor (real={rr} fake={rf})"
        );
    }

    /// The metrics table. `#[ignore]`d: run explicitly for before/after numbers.
    #[test]
    #[ignore]
    fn bench_token_economy() {
        let snap = adversarial();
        let tasks: &[(&str, Option<&str>)] = &[
            ("budget packer core", None),
            ("turbine rotor bearing vibration", None),
            ("physis_q7_rare_symbol", None),
            ("dep_b", Some("file:dep_b.rs")),
            ("aaa_target", Some("file:aaa_target.rs")),
        ];
        println!(
            "\n{:<38} {:>6} {:>6} {:>8} {:>8} {:>6} {:>6} {:>7}  strategies",
            "task", "budget", "select", "cand.tok", "reduct%", "util%", "dups", "trunc"
        );
        for (q, focus) in tasks {
            let cc = run(&snap, q, 64, *focus);
            let s = &cc.stats;
            println!(
                "{:<38} {:>6} {:>6} {:>8} {:>7.1}% {:>5.1}% {:>6} {:>7}  {}",
                q,
                s.budget,
                s.selected_tokens,
                s.candidate_tokens,
                s.reduction_pct * 100.0,
                s.utilization * 100.0,
                s.duplicate_objects,
                s.truncated,
                s.strategies.join("+")
            );
        }
        // determinism check across the suite
        let a = run(&snap, "budget packer core", 64, None);
        let b = run(&snap, "budget packer core", 64, None);
        assert_eq!(a, b, "compilation must be deterministic");
    }

    /// Dogfood: does the semantic leg earn its tokens? Runs each task twice —
    /// RP-only (baseline) vs RP+ollama (live) — and prints recall@1 +
    /// reduction at an equal budget. `#[ignore]`d: gated behind the
    /// `embed-http` feature and a live ollama (`PHYSIS_OLLAMA_URL`).
    #[test]
    #[ignore]
    #[cfg(feature = "embed-http")]
    fn semantic_worth_bench() {
        let snap = adversarial();
        let tasks: &[(&str, Option<&str>, &str)] = &[
            ("budget packer core", None, "file:aaa_target.rs"),
            (
                "turbine rotor bearing vibration",
                None,
                "file:distract_sem1.rs",
            ),
            (
                "physis_q7_rare_symbol",
                None,
                "symbol:physis_q7_rare_symbol",
            ),
            ("dep_b module", Some("file:dep_b.rs"), "file:dep_a.rs"),
        ];
        let url = std::env::var("PHYSIS_OLLAMA_URL").unwrap_or("http://127.0.0.1:11434".into());
        let probe_host = url
            .strip_prefix("http://")
            .unwrap_or(&url)
            .trim_end_matches('/');
        let emb = match std::net::TcpStream::connect(probe_host) {
            Ok(_) => physis_projection::embed::http::HttpEmbed {
                endpoint: format!("{}/api/embeddings", url.trim_end_matches('/')),
                model: std::env::var("PHYSIS_EMBED_MODEL")
                    .unwrap_or("nomic-embed-text:latest".into()),
                dim: 768,
                flavor: physis_projection::embed::http::Flavor::Ollama,
                timeout: std::time::Duration::from_secs(10),
                auth: None,
            },
            Err(e) => {
                println!("semantic_worth_bench: ollama unreachable ({e}); skip");
                return;
            }
        };
        let dyn_emb: &dyn physis_projection::Embed = &emb;
        let engine = engine_of(&snap);
        let cfg = CompileConfig::default();
        println!(
            "\n{:<34} {:>9} {:>9} {:>8} {:>8} {:>7} {:>7} {:>7}",
            "task",
            "recall_RP",
            "recall_sem",
            "reduct_RP",
            "reduct_sem",
            "cand_RP",
            "cand_sem",
            "util_sem"
        );
        let mut strategies_seen: Vec<&str> = Vec::new();
        for (q, focus, target) in tasks {
            let base = compile_context(&snap, &engine, q, *focus, &cfg);
            let sem = compile_context_with(&snap, &engine, q, *focus, &cfg, Some(dyn_emb));
            strategies_seen = sem.stats.strategies.clone();
            let base_sel = base
                .candidates
                .iter()
                .find(|c| c.id == *target)
                .map(|c| c.selected)
                .unwrap_or(false);
            let sem_sel = sem
                .candidates
                .iter()
                .find(|c| c.id == *target)
                .map(|c| c.selected)
                .unwrap_or(false);
            println!(
                "{:<34} {:>9} {:>9} {:>7.1}% {:>7.1}% {:>7} {:>7} {:>6.1}%",
                q,
                base_sel,
                sem_sel,
                base.stats.reduction_pct * 100.0,
                sem.stats.reduction_pct * 100.0,
                base.stats.candidate_tokens,
                sem.stats.candidate_tokens,
                sem.stats.utilization * 100.0
            );
        }
        assert!(
            strategies_seen.iter().any(|s| *s == "semantic"),
            "semantic leg must engage under embed-http: saw {:?}",
            strategies_seen
        );
    }
}

/// A1: real-corpus semantic worth. Observes the workspace root (this repo),
/// then runs 10 human-asserted (query → target-file) tasks at 3 budgets with
/// RP vs RP+ollama, printing recall@1/@3 + reduction. `#[ignore]`d: needs a
/// live ollama (`PHYSIS_OLLAMA_URL`, default loopback) + the `embed-http`
/// feature. Recall = target filename among top-k SELECTED candidates.
#[cfg(test)]
#[cfg(feature = "embed-http")]
mod real_corpus_bench {
    use super::*;

    fn workspace_root() -> std::path::PathBuf {
        let mut d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        d.pop(); // crates/physis-search -> crates
        d.pop(); // crates -> repo root
        d
    }

    fn topk_selected(cc: &CompiledContext, k: usize) -> Vec<&str> {
        cc.candidates
            .iter()
            .filter(|c| c.selected)
            .take(k)
            .map(|c| c.id.as_str())
            .collect()
    }

    #[test]
    #[ignore]
    fn semantic_worth_real_corpus() {
        let root = workspace_root();
        let url = std::env::var("PHYSIS_OLLAMA_URL").unwrap_or("http://127.0.0.1:11434".into());
        let probe = url
            .strip_prefix("http://")
            .unwrap_or(&url)
            .trim_end_matches('/');
        if std::net::TcpStream::connect(probe).is_err() {
            println!("semantic_worth_real_corpus: ollama unreachable; skip");
            return;
        }
        let cfg = physis_discover::DiscoverConfig::default();
        let (rt, found) =
            physis_runtime::Runtime::observe(&root, &cfg).expect("observe workspace root");
        let engine = QueryEngine::new(&rt.snap);
        println!(
            "corpus: {} entities ({} files observed)",
            rt.snap.entities.len(),
            found.files
        );

        // (query, target filename substring — must exist as an entity)
        let tasks: &[(&str, &str)] = &[
            ("RRF fusion semantic leg compile", "context.rs"),
            ("lexically disjoint probes self test", "embed.rs"),
            ("chunked encoding ollama dechunk", "embed.rs"),
            ("magic textbox verb palette", "textbox.rs"),
            ("MCP tools call structured content", "tools.rs"),
            (
                "kernel has no model dependencies invariant",
                "kernel_bounds.rs",
            ),
            ("token economy context lens", "lens.rs"),
            ("focus state lens cycle trail", "focus.rs"),
            ("hypothesis propose evidence coherence", "hypothesis.rs"),
            ("bounded worktree agent task verify", "task_workflow.rs"),
        ];
        for (_, target) in tasks {
            assert!(
                rt.snap.entities.keys().any(|id| id.contains(target)),
                "setup: no entity contains {target:?} — corpus changed, update tasks"
            );
        }

        let rp = physis_projection::RandomProjectionEmbedder::new(768);
        let http = physis_projection::embed::http::HttpEmbed {
            endpoint: format!("{}/api/embeddings", url.trim_end_matches('/')),
            model: std::env::var("PHYSIS_EMBED_MODEL").unwrap_or("nomic-embed-text:latest".into()),
            dim: 768,
            flavor: physis_projection::embed::http::Flavor::Ollama,
            timeout: std::time::Duration::from_secs(15),
            auth: None,
        };
        // Memoize: labels repeat across queries; without this the bench
        // re-embeds ~2k labels per task (~3 min per backend on ollama).
        let memo = physis_projection::MemoEmbedder::new(Box::new(http));
        let rp_dyn: &dyn physis_projection::Embed = &rp;
        let sem_dyn: &dyn physis_projection::Embed = &memo;

        println!(
            "\n{:<42} {:>6} {:>4} {:>4} {:>4} {:>4} {:>7} {:>6}  backend",
            "task", "budget", "r@1", "r@3", "r@1", "r@3", "reduct", "cand"
        );
        println!(
            "{:<42} {:>6} {:>4} {:>4} {:>4} {:>4} {:>7} {:>6}  (RP then SEM)",
            "", "", "rp", "rp", "sem", "sem", "", ""
        );
        let mut sem_strategies_seen = false;
        for budget in [200usize, 600, 1600] {
            for (q, target) in tasks {
                let cc_rp = compile_context_with(
                    &rt.snap,
                    &engine,
                    q,
                    None,
                    &CompileConfig {
                        budget,
                        ..Default::default()
                    },
                    Some(rp_dyn),
                );
                let cc_sem = compile_context_with(
                    &rt.snap,
                    &engine,
                    q,
                    None,
                    &CompileConfig {
                        budget,
                        ..Default::default()
                    },
                    Some(sem_dyn),
                );
                sem_strategies_seen |= cc_sem.stats.strategies.contains(&"semantic");
                let hit = |cc: &CompiledContext, k: usize| {
                    topk_selected(cc, k).iter().any(|id| id.contains(target))
                };
                println!(
                    "{:<42} {:>6} {:>4} {:>4} {:>4} {:>4} {:>6.1}% {:>6}  rp:{:.1}%/{}",
                    q,
                    budget,
                    hit(&cc_rp, 1),
                    hit(&cc_rp, 3),
                    hit(&cc_sem, 1),
                    hit(&cc_sem, 3),
                    cc_sem.stats.reduction_pct * 100.0,
                    cc_sem.stats.candidate_objects,
                    cc_rp.stats.reduction_pct * 100.0,
                    cc_rp.stats.candidate_objects
                );
            }
        }
        assert!(
            sem_strategies_seen,
            "semantic leg must engage on the real corpus"
        );
        // RP determinism on the real corpus (ollama excluded — model-side).
        let a = compile_context_with(
            &rt.snap,
            &engine,
            tasks[0].0,
            None,
            &CompileConfig {
                budget: 600,
                ..Default::default()
            },
            Some(rp_dyn),
        );
        let b = compile_context_with(
            &rt.snap,
            &engine,
            tasks[0].0,
            None,
            &CompileConfig {
                budget: 600,
                ..Default::default()
            },
            Some(rp_dyn),
        );
        assert_eq!(a, b, "RP compilation must be deterministic");
    }
}

#[cfg(test)]
mod semantic_leg_tests {
    use super::*;
    use crate::context::tests::snap_with; // reuse fixture

    /// The semantic leg runs when an embedder is provided, labels itself, and
    /// keeps the hard budget. Uses the deterministic RP embedder (offline).
    #[test]
    fn semantic_leg_runs_and_labels_when_embedder_given() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let emb = physis_projection::RandomProjectionEmbedder::new(384);
        let cfg = CompileConfig::default();
        let cc = compile_context_with(&snap, &engine, "ctx.rs", None, &cfg, Some(&emb));
        assert!(
            cc.stats.strategies.contains(&"semantic"),
            "strategies: {:?}",
            cc.stats.strategies
        );
        assert!(cc.stats.selected_tokens <= cc.stats.budget);
        assert!(cc.candidates.iter().all(|c| c.reason.is_some()));
    }

    /// Without an embedder the leg is absent from strategies — labelled
    /// degradation, never silence.
    #[test]
    fn semantic_leg_absent_without_embedder() {
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(&snap, &engine, "ctx.rs", None, &CompileConfig::default());
        assert!(!cc.stats.strategies.contains(&"semantic"));
    }

    /// The shortlist leg embeds the query and at most `window` candidates,
    /// independent of world size. It also cannot discover a semantic-only
    /// match: with no lexical candidates the leg has nothing to score. Both
    /// halves are pinned so a future change cannot silently restore O(world)
    /// embedding (641 s on cargo) or claim recall it does not have.
    #[test]
    fn semantic_leg_embeds_a_window_bounded_shortlist() {
        struct Counting(std::sync::atomic::AtomicUsize);
        impl physis_projection::Embed for Counting {
            fn embed(&self, _t: &str) -> Vec<f32> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                vec![1.0, 0.0]
            }
            fn dimension(&self) -> usize {
                2
            }
        }
        let mut entities = std::collections::BTreeMap::new();
        for i in 0..100 {
            let e = crate::context::tests::ent("file", &format!("needle_{i}.rs"));
            entities.insert(e.id.0.clone(), e);
        }
        let snap = Snapshot {
            entities,
            ..Default::default()
        };
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            window: 5,
            structural: false,
            dedup: false,
            ..Default::default()
        };
        let emb = Counting(std::sync::atomic::AtomicUsize::new(0));
        let hit = compile_context_with(&snap, &engine, "needle", None, &cfg, Some(&emb));
        let calls = emb.0.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            calls <= 1 + cfg.window,
            "embedding fan-out {calls} exceeds query + window"
        );
        assert!(hit.stats.strategies.contains(&"semantic"));

        let emb = Counting(std::sync::atomic::AtomicUsize::new(0));
        let miss = compile_context_with(&snap, &engine, "unmatchedsynonym", None, &cfg, Some(&emb));
        assert_eq!(emb.0.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(
            !miss.stats.strategies.contains(&"semantic"),
            "an empty lexical pool means the leg has nothing to rank; it must not fake semantic recall"
        );
    }

    /// Empty vectors (backend failure) disable the leg honestly.
    #[test]
    fn empty_backend_vectors_disable_semantic_leg() {
        struct Broken;
        impl physis_projection::Embed for Broken {
            fn embed(&self, _t: &str) -> Vec<f32> {
                vec![]
            }
            fn dimension(&self) -> usize {
                768
            }
        }
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let cc = compile_context_with(
            &snap,
            &engine,
            "ctx.rs",
            None,
            &CompileConfig::default(),
            Some(&Broken),
        );
        assert!(
            !cc.stats.strategies.contains(&"semantic"),
            "broken backend must not fake semantic"
        );
    }
}

#[cfg(test)]
mod s6_tests {
    use super::*;
    use crate::context::tests::{ent, snap_with};
    use physis_kernel::RelationType;
    use physis_kernel::{EntityId, Relation, TemporalValidity};
    use std::collections::BTreeMap;

    // ---- S6: scale-aware compilation --------------------------------------

    /// Crate-tree fixture: b→a, d→a, c→b (arrow = IMPORTS). Two lower-scale
    /// edges per pair (file + symbol), mirroring the impact-bench fixture.
    fn snap_crate_tree() -> Snapshot {
        let mut entities = BTreeMap::new();
        let mut edges = Vec::new();
        for c in ["a", "b", "c", "d"] {
            entities.insert(
                ent("file", &format!("crates/{c}/src/lib.rs")).id.0.clone(),
                ent("file", &format!("crates/{c}/src/lib.rs")),
            );
            entities.insert(
                ent("symbol", &format!("crates/{c}/src/lib.rs::entry"))
                    .id
                    .0
                    .clone(),
                ent("symbol", &format!("crates/{c}/src/lib.rs::entry")),
            );
            entities.insert(ent("package", c).id.0.clone(), ent("package", c));
        }
        let imp = |s: &str, t: &str| Relation {
            source: EntityId::new("file", s),
            predicate: RelationType::Imports,
            target: EntityId::new("file", t),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        };
        edges.push(imp("crates/b/src/lib.rs", "crates/a/src/lib.rs"));
        edges.push(imp("crates/d/src/lib.rs", "crates/a/src/lib.rs"));
        edges.push(imp("crates/c/src/lib.rs", "crates/b/src/lib.rs"));
        // DEPENDS_ON mirrors the same pairs: this is what the structural leg
        // walks, so the raw facts that the lift represents are reachable
        // candidates (and therefore representable) in the first place.
        let dep = |s: &str, t: &str| Relation {
            source: EntityId::new("file", s),
            predicate: RelationType::DependsOn,
            target: EntityId::new("file", t),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        };
        edges.push(dep("crates/b/src/lib.rs", "crates/a/src/lib.rs"));
        edges.push(dep("crates/d/src/lib.rs", "crates/a/src/lib.rs"));
        edges.push(dep("crates/c/src/lib.rs", "crates/b/src/lib.rs"));
        Snapshot {
            entities,
            edges,
            ..Default::default()
        }
    }

    #[test]
    fn scale_disabled_is_baseline() {
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 400,
            ..Default::default()
        };
        let cc = compile_context(&snap, &engine, "crates/a/src/lib.rs", None, &cfg);
        // Scale accounting must be zero, the strategy absent, and the
        // assembly flat (no STRUCTURAL/EXCEPTIONS sections).
        assert_eq!(cc.stats.lifted_selected, 0);
        assert_eq!(cc.stats.represented_facts, 0);
        assert_eq!(cc.stats.compressed_tokens, 0);
        assert_eq!(cc.stats.exceptions_retained, 0);
        assert!(cc.stats.lifted_receipts.is_empty());
        assert!(!cc.stats.strategies.contains(&"scale"));
        assert!(!cc.assembled.contains("STRUCTURAL"));
        assert_eq!(
            cc.assembled,
            cc.candidates
                .iter()
                .filter(|c| c.selected)
                .map(|c| format!("[{}] {}: {}", c.kind, c.id, c.label))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn no_crate_structure_falls_back_to_raw() {
        // A snapshot with no crates/ paths: the lift has nothing to anchor on,
        // so scale=true must degrade to baseline, not emit empty lifts.
        let snap = snap_with(true);
        let engine = QueryEngine::new(&snap);
        let base = compile_context(
            &snap,
            &engine,
            "ctx.rs",
            None,
            &CompileConfig {
                budget: 400,
                ..Default::default()
            },
        );
        let scaled = compile_context(
            &snap,
            &engine,
            "ctx.rs",
            None,
            &CompileConfig {
                budget: 400,
                scale: true,
                ..Default::default()
            },
        );
        assert_eq!(
            base.assembled, scaled.assembled,
            "no lift possible: scale must fall back to raw"
        );
        assert_eq!(scaled.stats.lifted_selected, 0);
    }

    #[test]
    fn lifted_fact_carries_provenance() {
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        let cc = compile_context(
            &snap,
            &engine,
            "crates/a/src/lib.rs",
            None,
            &CompileConfig {
                budget: 1600,
                scale: true,
                ..Default::default()
            },
        );
        assert!(cc.stats.lifted_selected > 0, "fixture must lift something");
        for r in &cc.stats.lifted_receipts {
            assert_eq!(
                r.support,
                r.supporting.len(),
                "support must equal the audited backing count"
            );
            assert!(r.support > 0);
            for key in &r.supporting {
                let (src, tgt) = endpoints_of(key).expect("canonical edge keys parse");
                // Each supporting fact must really exist in the snapshot and
                // really resolve to the receipt's crates.
                assert!(
                    snap.edges.iter().any(|e| e.key() == *key),
                    "supporting key must be a real edge: {key}"
                );
                assert_eq!(px_owner_crate(&src).as_deref(), Some(r.source.as_str()));
                assert_eq!(px_owner_crate(&tgt).as_deref(), Some(r.target.as_str()));
            }
        }
        // And the assembled text carries the compressed form.
        assert!(
            cc.assembled.contains("STRUCTURAL"),
            "with lifts selected, assembly is sectioned"
        );
        assert!(
            cc.assembled.contains("support:"),
            "lifted lines name their support"
        );
    }

    #[test]
    fn exception_survives_compression() {
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        // A query that lexical-matches a file whose crate pair IS covered:
        // the fact is represented structurally, but it is also the task
        // evidence, so it must be retained as an exception.
        let cc = compile_context(
            &snap,
            &engine,
            "crates/b/src/lib.rs",
            None,
            &CompileConfig {
                budget: 1600,
                scale: true,
                scale_summary: true,
                ..Default::default()
            },
        );
        let hit = cc
            .candidates
            .iter()
            .find(|c| c.id == "file:crates/b/src/lib.rs");
        assert!(
            hit.is_some_and(|c| c.selected),
            "lexical task evidence must survive summary mode"
        );
        // Exact/lexical evidence is never RepresentedBy.
        for c in cc.candidates.iter().filter(|c| c.selected) {
            if c.score_exact || c.score_lexical.is_some() {
                assert!(
                    !matches!(c.reason, Some(Reason::RepresentedBy { .. })),
                    "task evidence {} must never be represented away",
                    c.id
                );
            }
        }
        assert!(cc.stats.exceptions_retained >= 1);
    }

    #[test]
    fn lifts_cannot_spend_the_budget_of_discriminating_lexical_evidence() {
        let mut snap = snap_crate_tree();
        // Keep "entry" discriminating: the four symbol hits are fewer than half the documents.
        for name in ["unrelated-one", "unrelated-two"] {
            let entity = ent("file", name);
            snap.entities.insert(entity.id.0.clone(), entity);
        }
        let engine = QueryEngine::new(&snap);
        for budget in [80, 120, 160, 240] {
            let cfg = CompileConfig {
                budget,
                ..Default::default()
            };
            let base = compile_context(
                &snap,
                &engine,
                "entry",
                Some("file:crates/a/src/lib.rs"),
                &cfg,
            );
            let evidence: Vec<_> = base
                .candidates
                .iter()
                .filter(|c| c.selected && c.score_lexical.is_some_and(|s| s > 0.0))
                .map(|c| c.id.as_str())
                .collect();
            assert!(
                !evidence.is_empty(),
                "fixture must select task evidence at budget {budget}"
            );
            for summary in [false, true] {
                let scaled = compile_context(
                    &snap,
                    &engine,
                    "entry",
                    Some("file:crates/a/src/lib.rs"),
                    &CompileConfig {
                        scale: true,
                        scale_summary: summary,
                        ..cfg.clone()
                    },
                );
                for id in &evidence {
                    assert!(
                        scaled.candidates.iter().any(|c| c.id == *id && c.selected),
                        "scale summary={summary} displaced {id} at budget {budget}"
                    );
                }
                assert!(scaled.stats.selected_tokens <= budget);
            }
        }
    }

    #[test]
    fn represented_raw_not_duplicated() {
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        // Query "entry" with the file as explicit focus: b-file is pulled in
        // by the STRUCTURAL leg only (it does not lexically match "entry"), so
        // it is representable. A fact that DID match the query would be an
        // exception and would stay — see `exception_survives_compression`.
        let cc = compile_context(
            &snap,
            &engine,
            "entry",
            Some("file:crates/a/src/lib.rs"),
            &CompileConfig {
                budget: 1600,
                scale: true,
                scale_summary: true,
                ..Default::default()
            },
        );
        // Every RepresentedBy fact must be an endpoint of a supporting edge of
        // the lift that represented it — and must NOT also be selected.
        let receipts: BTreeMap<String, &LiftedReceipt> = cc
            .stats
            .lifted_receipts
            .iter()
            .map(|r| (lift_id_of(r), r))
            .collect();
        for c in cc
            .candidates
            .iter()
            .filter(|c| matches!(c.reason, Some(Reason::RepresentedBy { .. })))
        {
            let Some(Reason::RepresentedBy { id }) = &c.reason else {
                unreachable!()
            };
            let r = receipts
                .get(id)
                .unwrap_or_else(|| panic!("RepresentedBy names an unselected lift: {id}"));
            let is_endpoint = r.supporting.iter().any(|k| {
                endpoints_of(k)
                    .map(|(s, t)| s == c.id || t == c.id)
                    .unwrap_or(false)
            });
            assert!(
                is_endpoint,
                "represented fact {} is not behind its lift {}",
                c.id, id
            );
            assert!(!c.selected, "represented fact must not be double-selected");
        }
        assert!(
            cc.stats.represented_facts > 0,
            "summary mode must have represented something"
        );
        assert!(cc.stats.compression_ratio > 0.0);
    }

    #[test]
    fn scale_never_exceeds_hard_budget() {
        // BEHAVIOR CHANGE (card L01). This test used to encode the bypass
        // directly: "exact always survives", so the bound was
        // `budget + exact_tokens`. Exact relevance no longer exempts content from
        // the cap, so the bound is the budget itself — including the
        // STRUCTURAL/EXCEPTIONS headers the scale mode emits.
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        for budget in [0usize, 10, 50, 200] {
            for summary in [false, true] {
                let cc = compile_context(
                    &snap,
                    &engine,
                    "crates/a/src/lib.rs",
                    None,
                    &CompileConfig {
                        budget,
                        scale: true,
                        scale_summary: summary,
                        ..Default::default()
                    },
                );
                assert!(
                    cc.stats.selected_tokens <= budget,
                    "budget {budget} summary {summary}: selected {} exceeds the budget {}",
                    cc.stats.selected_tokens,
                    budget
                );
                assert!(
                    cc.assembled_tokens <= budget,
                    "budget {budget} summary {summary}: assembled {} exceeds the budget {}",
                    cc.assembled_tokens,
                    budget
                );
            }
        }
    }

    #[test]
    fn scale_results_deterministic() {
        let snap = snap_crate_tree();
        let engine = QueryEngine::new(&snap);
        let cfg = CompileConfig {
            budget: 300,
            scale: true,
            scale_summary: true,
            ..Default::default()
        };
        let a = compile_context(&snap, &engine, "crates/a/src/lib.rs", None, &cfg);
        let b = compile_context(&snap, &engine, "crates/a/src/lib.rs", None, &cfg);
        assert_eq!(a, b, "same inputs, same compilation");
    }
}
