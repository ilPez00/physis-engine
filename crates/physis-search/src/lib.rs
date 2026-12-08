//! physis-search: unified retrieval over a snapshot.
//!
//! Goal (Stage 4): CLI, HUD, agents and MCP all call one service instead of
//! each implementing its own substring/BM25/graph blend. Lower-level retrieval
//! (QueryEngine::search, Bm25Projection) stays directly callable; this crate
//! only *orchestrates*.
//!
//! Fusion is Reciprocal Rank Fusion (RRF): rank each backend's results, then
//! `score = sum(1 / (k + rank))` for a position-constant blend. Cheap, no
//! model calls, deterministic.
//!
//! Resolution ladder matches the magic-textbox contract:
//!   exact id → substring → graph traversal → BM25.
//! All stages are optional toggles on SearchRequest so callers can bound cost.

use physis_projection::{Bm25Index, Bm25Projection, Projection, SearchResult};
use physis_query::{QueryEngine, Snapshot};

/// Search modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// exact-match an entity id → substring → graph → BM25.
    Auto,
    Exact,
    Substring,
    Graph,
    Bm25,
    /// Vector cosine over entity labels (requires an embedder).
    Semantic,
}

/// One search request.
#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub mode: SearchMode,
    pub limit: usize,
    /// Filter to these entity kinds (empty = all).
    pub kinds: Vec<String>,
    /// Budget for context-packing when assembling snippets (token cap, unused
    /// for ranking but reserved for downstream packing).
    pub budget: usize,
    /// Containment ceiling as a class rank (`0 public … 3 secret`). `None`
    /// keeps the legacy unfiltered read; a rank withdraws every hit whose
    /// object carries a higher folded class (`Snapshot::class_ranks`), which
    /// includes a copy of a classified record. Filtered before ranking, never
    /// after: a post-filter of returned ids would leak their existence.
    pub clearance: Option<u8>,
}

impl SearchRequest {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            mode: SearchMode::Auto,
            limit: 20,
            kinds: vec![],
            budget: 800,
            clearance: None,
        }
    }
    pub fn clearance(mut self, rank: Option<u8>) -> Self {
        self.clearance = rank;
        self
    }
    pub fn limit(mut self, n: usize) -> Self {
        self.limit = n;
        self
    }
    pub fn mode(mut self, m: SearchMode) -> Self {
        self.mode = m;
        self
    }
    pub fn kinds(mut self, k: Vec<String>) -> Self {
        self.kinds = k;
        self
    }
}

/// Fusion service over one snapshot.
pub struct SearchService<'a> {
    snap: &'a Snapshot,
    engine: QueryEngine<'a>,
    /// Optional vector leg. `None` is the labelled offline baseline: semantic
    /// search returns nothing and `Auto` stays lexical+structural.
    embedder: Option<&'a dyn physis_projection::Embed>,
    /// Built on first BM25 use, not in `new`.
    ///
    /// Building it costs ~67s on the live 22MB store (44M token occurrences),
    /// and the resolution ladder means most queries never reach BM25 at all:
    /// `Exact` and `Substring` return before it is consulted, and `Auto` only
    /// falls through to it when the cheaper stages are empty. Building eagerly
    /// made `physis search <exact-id>` pay the full index for a lookup that
    /// never read it. `OnceCell` keeps the build once-per-service on the paths
    /// that do need it, and this service is not shared across threads.
    index: std::cell::OnceCell<Bm25Index>,
}

impl<'a> SearchService<'a> {
    pub fn new(snap: &'a Snapshot) -> Self {
        Self {
            snap,
            engine: QueryEngine::new(snap),
            embedder: None,
            index: std::cell::OnceCell::new(),
        }
    }

    /// Attach a vector embedder. Callers pass `None` when no model is
    /// available; the service then reports lexical+structural behaviour.
    pub fn with_embedder(mut self, embedder: Option<&'a dyn physis_projection::Embed>) -> Self {
        self.embedder = embedder;
        self
    }

    /// The BM25 index, built at most once, on first use.
    fn index(&self) -> &Bm25Index {
        self.index.get_or_init(|| Bm25Projection::build(self.snap))
    }

    pub fn search(&self, req: &SearchRequest) -> Vec<SearchResult> {
        let hits = self.search_unfiltered(req);
        let hits = if req.kinds.is_empty() {
            hits
        } else {
            self.filter_kinds(hits, &req.kinds)
        };
        // Containment before ranking: a hit above the caller's ceiling never
        // enters the fused list, so ranking and the result count cannot reveal
        // that it existed. Derived from the folded class table (`class_ranks`),
        // which already carries a copy's inherited class.
        let hits = match req.clearance {
            None => hits,
            Some(ceiling) => hits
                .into_iter()
                .filter(|h| {
                    self.snap
                        .class_of(&h.entity_id)
                        .is_none_or(|c| c <= ceiling)
                })
                .collect(),
        };
        // Exact mode resolves ids/labels, not chunks. Adding a containing file
        // here would turn an exact symbol answer into a lowercase/case
        // collision and break the one-id contract the exact mode exists for.
        if matches!(req.mode, SearchMode::Exact) {
            return hits.into_iter().take(req.limit).collect();
        }
        self.with_containing_files(hits, &req.kinds, req.limit)
    }

    /// A hit inside a file names a chunk. Keep the containing file in the
    /// answer too: a prose phrase must find the document, not only its
    /// paragraph. Not applied when `kinds` excludes files — an explicit kind
    /// filter is a promise.
    fn with_containing_files(
        &self,
        hits: Vec<SearchResult>,
        kinds: &[String],
        limit: usize,
    ) -> Vec<SearchResult> {
        if !kinds.is_empty() && !kinds.iter().any(|k| k == "file") {
            return hits.into_iter().take(limit).collect();
        }
        let best = hits.iter().map(|h| h.score).fold(0.0_f64, f64::max);
        let mut seen: std::collections::HashSet<String> =
            hits.iter().map(|h| h.entity_id.clone()).collect();
        let parents: Vec<String> = hits
            .iter()
            .filter_map(|h| {
                let orig = self.snap.original_id(&h.entity_id);
                orig.split_once("::").map(|(head, _)| head.to_string())
            })
            .filter_map(|head| {
                let path = head
                    .strip_prefix("document:")
                    .or_else(|| head.strip_prefix("doc:"))
                    .or_else(|| head.strip_prefix("symbol:"))
                    .or_else(|| head.strip_prefix("test:"))?;
                Some(format!("file:{path}"))
            })
            .collect();
        let mut out = hits;
        for id in parents {
            if out.len() >= limit {
                break;
            }
            if self.snap.entities.contains_key(&id) && seen.insert(id.clone()) {
                out.push(SearchResult {
                    entity_id: id,
                    score: best,
                    snippet: String::new(),
                    lane_score: None,
                });
            }
        }
        out
    }

    fn filter_kinds(&self, hits: Vec<SearchResult>, kinds: &[String]) -> Vec<SearchResult> {
        if kinds.is_empty() {
            return hits;
        }
        hits.into_iter()
            .filter(|h| {
                self.snap
                    .entities
                    .get(&h.entity_id)
                    .map(|e| kinds.iter().any(|k| k == &e.kind))
                    .unwrap_or(false)
            })
            .collect()
    }

    fn search_unfiltered(&self, req: &SearchRequest) -> Vec<SearchResult> {
        let q = req.query.trim();
        if q.is_empty() {
            return vec![];
        }
        let lim = req.limit;
        match req.mode {
            SearchMode::Exact => exact(self.snap, q, lim),
            SearchMode::Substring => substring(&self.engine, q, lim, &req.kinds),
            SearchMode::Bm25 => Bm25Projection::search(self.index(), q, lim),
            SearchMode::Graph => graph(&self.engine, q, lim),
            SearchMode::Semantic => self.semantic(q, lim, &req.kinds),
            SearchMode::Auto => {
                // Absence lane: an implementation-discovery question whose
                // plain-word vocabulary the CODE surface never uses names a
                // subsystem this world has no implementation evidence for.
                // Measured 2026-12-07 (the world-demo store, 27,484 code chunks):
                // all eighteen registered real-task questions have ZERO
                // absent content tokens; all five registered negative
                // controls have ≥1 (grpc, kafka, snowflake, oauth2,
                // elect/leadership/lease) — and their best semantic
                // cosines (0.66–0.76) EXCEED the real tasks', so no
                // score threshold separates them. The vocabulary check
                // does. The cost is recorded: a real question phrased
                // with a synonym the code never uses abstains too — the
                // contract of this lane is implementation discovery, and
                // it refuses to guess about what it cannot see.
                // Bench/operator kill-switch (rename-invariance protocol,
                // evidence benchmark/PREREG-2026-12-07-rename-invariance.md):
                // PHYSIS_ABSENCE_LANE=off skips the vocabulary surface check.
                let absence_off = std::env::var("PHYSIS_ABSENCE_LANE")
                    .map(|v| v == "off")
                    .unwrap_or(false);
                // Two-tier surface: the absence lane guards CODE
                // questions. In a world with no code files there is
                // no code surface to guard, so prose queries proceed
                // to the doc/semantic lanes instead of abstaining on
                // every word. Code worlds keep the full guard (the
                // registered negative controls depend on it; unioning
                // doc bodies into the surface was measured to break
                // them on post-pin docs and reverted in #582).
                if !absence_off && has_code_files(self.snap) {
                    // Two measured bypasses, both because the caller
                    // already knows the surface they want:
                    // (1) an id-shaped query (contains ':') looks up a
                    //     subject the caller knows exists — quake ids are
                    //     not code vocabulary;
                    // (2) a kind-scoped query (`--kind geo`) names the
                    //     surface explicitly — world vocabulary (the feed
                    //     says "CA", the question says "California") lives
                    //     outside the code surface by construction.
                    // The unscoped, prose-shaped question keeps the gate:
                    // that is where the five controls live.
                    if !q.contains(':') && req.kinds.is_empty() {
                        if let Some(absent) = first_absent_code_word(self.snap, q) {
                            let _ = absent;
                            return vec![];
                        }
                    }
                }
                let exact = self.filter_kinds(exact(self.snap, q, lim), &req.kinds);
                if !exact.is_empty() {
                    return exact;
                }
                let sub =
                    self.filter_kinds(substring(&self.engine, q, lim, &req.kinds), &req.kinds);
                if !sub.is_empty() {
                    let semantic = self.semantic(q, lim, &req.kinds);
                    if semantic.is_empty() {
                        return sub;
                    }
                    let semantic_top = semantic.first().cloned();
                    let fused = self.filter_kinds(rrf_weighted(sub, semantic, 2.0), &req.kinds);
                    return semantic_lead(fused, semantic_top.as_ref(), SEMANTIC_LEAD_COSINE, lim);
                }
                let mut fused = rrf(
                    graph(&self.engine, q, lim),
                    Bm25Projection::search(self.index(), q, lim),
                );
                let semantic = self.semantic(q, lim, &req.kinds);
                if !semantic.is_empty() {
                    let semantic_top = semantic.first().cloned();
                    fused = rrf_weighted(fused, semantic, 2.0);
                    fused = self.filter_kinds(fused, &req.kinds);
                    return semantic_lead(fused, semantic_top.as_ref(), SEMANTIC_LEAD_COSINE, lim);
                }
                fused
            }
        }
    }

    /// Vector leg: cosine over entity text, highest first. An empty query
    /// vector (backend failure) returns nothing, never a fabricated score.
    ///
    /// The embedded text is `kind + label`, not the bare label: a question
    /// like "where is the MCP tool X implemented" must reach the file
    /// entity whose label is a path, and the kind word (`file`, `machine`)
    /// carries the discriminative signal the bare path lacks. Costs one
    /// embed per entity at query time — the DiskMemoEmbedder (model-
    /// namespaced, beside the store) makes repeat queries warm; a cold
    /// world pays the sweep once. Measured 2026-12-06: a cold sweep over a
    /// 71,673-entity world exceeds 900 s — warm the cache before scoring.
    fn semantic(&self, q: &str, lim: usize, kinds: &[String]) -> Vec<SearchResult> {
        let Some(embedder) = self.embedder else {
            return vec![];
        };
        let qv = embedder.embed(q);
        if qv.is_empty() {
            return vec![];
        }
        // A kind-scoped search filters INSIDE the sweep, not after the
        // fusion: measured on the world demo, the geo labels lost the
        // cosine race to 71k code/doc entities and were dropped by the
        // take() before the caller's kind filter ever ran — a scoped
        // `--kind geo` question returned EMPTY. Scoping first is also
        // cheaper: 228 quake labels sweep instead of 83k entities.
        let kind_ok = |e: &physis_query::Entity| -> bool {
            kinds.is_empty() || kinds.iter().any(|k| k.eq_ignore_ascii_case(&e.kind))
        };
        let scoped: Vec<&physis_query::Entity> =
            self.snap.entities.values().filter(|e| kind_ok(e)).collect();
        let scoped_any = !scoped.is_empty() || !kinds.is_empty();
        // Symbol names per file path: the file entity's own text is
        // `file <path>` — a bare path — while the discriminative tokens for
        // "which code implements X" live in the symbol NAMES the file
        // declares. Grouping them into the file's embedded text gives the
        // file lane that signal without a schema change (the symbol entities
        // are already in the snapshot; each is also embedded on its own).
        let mut syms: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
        for e in self.snap.entities.values() {
            // Group by the ORIGINAL symbol id: under opaque renaming
            // `e.id` is a handle, and parsing it would silently drop
            // every symbol name from the file texts (amendment-6
            // channel: semantic ranking shifted on code tasks only).
            let orig = self.snap.original_id(&e.id.0);
            if let Some(rest) = orig.strip_prefix("symbol:") {
                if let Some((path, name)) = rest.split_once("::") {
                    syms.entry(path).or_default().push(name);
                }
            }
        }
        // Original -> current id (opaque mode only; empty named): the
        // doc lift resolves the containing file by its original id,
        // then maps back to the handle the entity lives under.
        let rev: std::collections::BTreeMap<String, String> = if self.snap.opaque_ids.is_empty() {
            Default::default()
        } else {
            self.snap
                .opaque_ids
                .iter()
                .map(|(h, o)| (o.clone(), h.clone()))
                .collect()
        };
        let sweep: Box<dyn Iterator<Item = &physis_query::Entity>> = if kinds.is_empty() {
            Box::new(self.snap.entities.values())
        } else {
            Box::new(scoped.into_iter())
        };
        let _ = scoped_any;
        let mut scored: Vec<(String, f32)> = sweep
            .map(|e| {
                let text = match e.kind.as_str() {
                    "file" => {
                        let names = syms
                            .get(e.label.as_str())
                            .map(|v| {
                                let mut s = v.join(" ");
                                s.truncate(400);
                                s
                            })
                            .unwrap_or_default();
                        format!("{} {} {names}", e.kind, e.label)
                    }
                    _ => semantic_text(e),
                };
                (
                    e.id.0.clone(),
                    physis_projection::embed::cosine(&qv, &embedder.embed(&text)),
                )
            })
            .filter(|(_, c)| *c > 0.0)
            .collect();
        // doc-body leg: the newest observation body per doc:/document:
        // subject, embedded once (memoized) and scored like an entity.
        // Skipped for scopes that cannot use it: the leg lifts to file
        // entities, so a kind scope without `file` gains nothing from it.
        let doc_leg_useful = kinds.is_empty() || kinds.iter().any(|k| k.eq_ignore_ascii_case("file"));
        for (subject, text) in if doc_leg_useful {
            doc_texts(self.snap)
        } else {
            Vec::new()
        } {
            let c = physis_projection::embed::cosine(&qv, &embedder.embed(&text));
            if c > 0.0 {
                scored.push((subject, c));
            }
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored
            .into_iter()
            .take(lim * 3)
            .filter_map(|(id, score)| {
                // doc hits are observation subjects, not entities; the
                // containing-file law lifts them to their parent file.
                let (id, snippet) = match self.snap.entities.get(&id) {
                    Some(e) => (id, e.label.clone()),
                    None => {
                        let orig = self.snap.original_id(&id);
                        let file_orig = containing_file(orig)?;
                        let fe_id = rev
                            .get(&file_orig)
                            .map(String::as_str)
                            .unwrap_or(file_orig.as_str());
                        let fe = self.snap.entities.get(fe_id)?;
                        (fe_id.to_string(), format!("doc → {}", fe.label))
                    }
                };
                Some(SearchResult {
                    entity_id: id,
                    score: score as f64,
                    snippet,
                    lane_score: Some(score as f64),
                })
            })
            .take(lim)
            .collect()
    }
}

/// The text one entity contributes to the semantic lane: kind + label.
/// A shared helper so the leg and its tests cannot drift from the rule.
fn semantic_text(e: &physis_query::Entity) -> String {
    format!("{} {}", e.kind, e.label)
}

/// The code surface's word set: lowercase `[a-z0-9_]{3,}` words across
/// bodies of `document:` observations naming code files, plus symbol
/// names and file paths from entities. Built per semantic call — this
/// is the evidence base the absence lane checks against.
///
/// Fix (2026-12-07 go-all audit): the original surface counted only
/// `crates/|apps/|scripts/`-prefixed docs and tokenized lowercase-only,
/// so (a) `src/`-layout worlds abstained on every query and
/// (b) uppercase acronyms in code (`MCP`, `HTTP`) never entered the
/// surface while query tokens are lowercased — both measured as
/// failing `physis-mcp` tests on clean main. Membership is now:
/// code-file extensions (any top directory) OR the legacy prefixes,
/// bodies lowercased before tokenizing, ∪ symbol/test names and file
/// paths. The tolerance matcher below is unchanged; negative-control
/// abstention re-verified empirically after the fix (rename bench
/// protocol, the world-demo store's controls 101–105 still abstain).
fn code_surface_words(snap: &Snapshot) -> std::collections::HashSet<String> {
    const CODE_EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".c", ".h", ".cpp", ".cc", ".java",
        ".rb", ".sh",
    ];
    fn push_words(words: &mut std::collections::HashSet<String>, text: &str) {
        for w in text
            .to_ascii_lowercase()
            .split(|c: char| !(c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()))
        {
            if w.len() >= 3 {
                words.insert(w.to_string());
            }
        }
    }
    let mut words = std::collections::HashSet::new();
    for e in snap.entities.values() {
        // Names resolve via originals: handles carry no `symbol:` prefix.
        let orig = snap.original_id(&e.id.0);
        match e.kind.as_str() {
            "symbol" | "test" => {
                if let Some(rest) = orig
                    .strip_prefix("symbol:")
                    .or_else(|| orig.strip_prefix("test:"))
                {
                    if let Some((_, name)) = rest.rsplit_once("::") {
                        push_words(&mut words, name);
                    }
                }
            }
            "file" => {
                if let Some(rest) = orig.strip_prefix("file:") {
                    push_words(&mut words, rest);
                }
            }
            _ => {}
        }
    }
    for o in &snap.observations {
        // Subjects are remapped under opaque renaming; resolve the
        // denotation before parsing (handles carry no path/ext).
        let subject = snap.original_id(&o.subject);
        if let Some(rest) = subject.strip_prefix("document:") {
            let path = rest.split("::").next().unwrap_or(rest);
            let code_named = rest.starts_with("crates/")
                || rest.starts_with("apps/")
                || rest.starts_with("scripts/")
                || CODE_EXTS.iter().any(|ext| path.ends_with(ext));
            if code_named {
                push_words(&mut words, &o.body);
            }
        }
    }
    // NOTE: document bodies are deliberately NOT unioned here. An
    // earlier revision did so; on the world-demo store the five registered
    // negative controls (lure words present in post-pin docs) then
    // stopped abstaining. Doc-only worlds are handled at the lane
    // guard instead (two-tier surface): without code files the
    // absence check does not run.
    words
}

/// True when the world derives at least one code file entity —
/// the absence lane's jurisdiction (see the two-tier guard in
/// `search`). Path resolved via originals (handles carry no ext).
fn has_code_files(snap: &Snapshot) -> bool {
    const CODE_EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".c", ".h", ".cpp", ".cc", ".java",
        ".rb", ".sh",
    ];
    snap.entities.values().any(|e| {
        e.kind == "file"
            && snap
                .original_id(&e.id.0)
                .strip_prefix("file:")
                .is_some_and(|rel| CODE_EXTS.iter().any(|ext| rel.ends_with(ext)))
    })
}

/// The first plain-word content token of `q` that the code surface
/// never uses, or `None`. Dotted tokens (tool names like
/// `physis.subject`) are skipped: they are string literals whose chunk
/// boundaries are not guaranteed, and the lanes check them anyway.
/// Stopwords excluded.
fn first_absent_code_word(snap: &Snapshot, q: &str) -> Option<String> {
    const STOP: &[&str] = &[
        "where", "does", "the", "and", "how", "which", "module", "that", "what", "this", "with",
        "from", "for", "are", "was", "its", "when", "who", "into", "onto", "per", "via", "not",
        "but", "all", "any", "can", "out", "new", "old", "use", "using", "used", "runs", "run",
        // measured 2026-12-08: "near" and "were" absent-fired on a real
        // quake question ("which earthquakes were recorded near california")
        // — ordinary function words are not vocabulary evidence.
        "were", "near", "about", "under", "over", "between", "during", "across", "against", "above",
        "below", "while", "since", "until", "after", "before", "those", "these", "there", "their",
        "them", "they", "been", "being", "have", "has", "had", "will", "would", "should", "could",
        "shall", "must", "may", "might", "more", "most", "much", "many", "some", "each", "both",
        "every", "other", "same", "only", "also", "just", "very", "well", "than", "then", "once",
        "here",
    ];
    let words = code_surface_words(snap);
    q.split(|c: char| {
        !(c.is_ascii_lowercase()
            || c.is_ascii_uppercase()
            || c == '_'
            || c.is_ascii_digit()
            || c == '.')
    })
    .filter(|t| {
        t.len() >= 3 && !t.contains('.') && !STOP.contains(&t.to_ascii_lowercase().as_str())
    })
    .map(|t| t.to_ascii_lowercase())
    .find(|t| !code_word_present(t, &words))
}

/// Is `token` present in the code surface, allowing for the surface forms
/// a writer legitimately varies? Measured 2026-12-07 against the five
/// negative controls so the tolerance cannot re-open them: morphological
/// stems (plural, gerund, past: `locks`/`locking`/`retired` →
/// `lock`/`retire`, with the silent-e repairs `cach`→`cache`,
/// `retir`→`retire`) and a prefix family at ≥5 chars both sides
/// (`embed`/`embedder`, `oauth`/`oauth2`) — one direction only: the
/// question's token may extend a code word; a code word extending the
/// question's token is not evidence (`electric` must not claim `elect`,
/// `leases` must not claim `lease` — measured on control 101). No
/// substring rule — `rpc` is a
/// suffix of `grpc` and the code says `rpc`; no 4-char prefixes — the code
/// says `snow` and must not claim `snowflake`. A true synonym the code
/// never uses (`cache` vs `memoize`) still abstains: that cost is the
/// lane's contract, not a bug.
fn code_word_present(token: &str, words: &std::collections::HashSet<String>) -> bool {
    if words.contains(token) {
        return true;
    }
    let mut stems: Vec<String> = Vec::new();
    for suffix in ["s", "es", "ing", "ed"] {
        if let Some(stem) = token.strip_suffix(suffix) {
            if stem.len() >= 3 {
                stems.push(stem.to_string());
                if suffix == "ing" || suffix == "ed" {
                    stems.push(format!("{stem}e"));
                }
            }
        }
    }
    if stems.iter().any(|s| words.contains(s.as_str())) {
        return true;
    }
    if token.len() >= 5 {
        return words
            .iter()
            // One direction only: the question's token is a MORE SPECIFIC
            // form of a word the code uses (`oauth2` extends `oauth`,
            // `embeddings` extends `embed`). The reverse is measured-wrong:
            // control 101's `elect` was claimed by the code's `electric`,
            // `lease` by `leases` — a longer code word is not evidence for
            // the question's shorter one.
            .any(|w| w.len() >= 5 && token.starts_with(w.as_str()));
    }
    false
}

/// The newest observation body per `doc:`/`document:` subject, truncated
/// for embedding. Built per semantic call from the snapshot: the
/// observations are the only prose the semantic lane can reach without a
/// schema change (entity labels are paths; file rows are hash lines).
fn doc_texts(snap: &Snapshot) -> Vec<(String, String)> {
    let mut latest: std::collections::BTreeMap<&str, &str> = Default::default();
    for o in &snap.observations {
        // Filter on the ORIGINAL subject: under opaque renaming the
        // subject is a handle and the doc leg would go silently empty.
        let orig = snap.original_id(&o.subject);
        if (orig.starts_with("doc:") || orig.starts_with("document:")) && !o.body.is_empty() {
            latest.insert(o.subject.as_str(), o.body.as_str());
        }
    }
    latest
        .into_iter()
        .map(|(s, b)| (s.to_string(), b.chars().take(400).collect()))
        .collect()
}

/// The file a scoped subject lives in: strip the prefix, then the
/// `::<line>` chunk suffix. `None` when the id is not file-scoped.
fn containing_file(id: &str) -> Option<String> {
    let head = id.split("::").next()?;
    let path = head
        .strip_prefix("document:")
        .or_else(|| head.strip_prefix("doc:"))
        .or_else(|| head.strip_prefix("symbol:"))
        .or_else(|| head.strip_prefix("test:"))?;
    Some(format!("file:{path}"))
}

/// Exact entity-id / label match.
fn exact(s: &Snapshot, q: &str, lim: usize) -> Vec<SearchResult> {
    let hits: Vec<SearchResult> = s
        .entities
        .values()
        .filter(|e| {
            e.id.0 == q
                || e.label == q
                || e.id.0.ends_with(&format!("::{q}"))
                || e.label.ends_with(&q)
        })
        .take(lim)
        .map(|e| SearchResult {
            entity_id: e.id.0.clone(),
            score: 1.0,
            snippet: e.label.clone(),
            lane_score: None,
        })
        .collect();
    hits
}

/// Substring over entity id/label.
fn substring(
    engine: &QueryEngine<'_>,
    q: &str,
    lim: usize,
    _kinds: &[String],
) -> Vec<SearchResult> {
    engine
        .search(q, lim)
        .into_iter()
        .map(|id| SearchResult {
            entity_id: id,
            score: 0.5,
            snippet: String::new(),
            lane_score: None,
        })
        .collect()
}

/// Graph traversal: DEPENDS_ON/DEFINES/DERIVED_FROM neighbors + related tests.
fn graph(engine: &QueryEngine<'_>, q: &str, lim: usize) -> Vec<SearchResult> {
    let mut out: Vec<String> = Vec::new();
    out.extend(engine.depends_on(q));
    out.extend(engine.used_by(q));
    out.extend(engine.related_tests(q).into_iter().take(lim));
    let mut seen = std::collections::HashSet::new();
    out.into_iter()
        .filter(|s| seen.insert(s.clone()))
        .take(lim)
        .map(|id| SearchResult {
            entity_id: id,
            score: 0.3,
            snippet: String::new(),
            lane_score: None,
        })
        .collect()
}

/// Reciprocal Rank Fusion (k=60).
fn rrf(a: Vec<SearchResult>, b: Vec<SearchResult>) -> Vec<SearchResult> {
    rrf_weighted(a, b, 1.0)
}

/// When the embedding model is this confident about its top hit (the raw
/// cosine), that hit leads the fused list even if a lexical coincidence
/// out-ranked it: measured 2026-12-07, the mxbai lane scored the memory
/// retire/purge implementation 0.60 while the fused top-1 was retirement
/// paperwork — right model, wrong leader. Below the threshold the fusion
/// order stands untouched.
const SEMANTIC_LEAD_COSINE: f64 = 0.55;

/// Put the confident semantic top hit first. Only reorders: the row keeps
/// its own score and lane score, so the confidence floor still judges the
/// same evidence. No-op when the semantic lane is empty, below the
/// threshold, not actually higher-scoring than the current leader, or
/// already first.
fn semantic_lead(
    mut fused: Vec<SearchResult>,
    semantic_top: Option<&SearchResult>,
    threshold: f64,
    lim: usize,
) -> Vec<SearchResult> {
    let Some(top) = semantic_top else {
        fused.truncate(lim);
        return fused;
    };
    let top_raw = top.lane_score.unwrap_or(top.score);
    if top_raw < threshold {
        fused.truncate(lim);
        return fused;
    }
    let leader_raw = fused
        .first()
        .map(|f| f.lane_score.unwrap_or(f.score))
        .unwrap_or(0.0);
    if fused
        .first()
        .map(|f| f.entity_id == top.entity_id)
        .unwrap_or(false)
        || top_raw <= leader_raw
    {
        fused.truncate(lim);
        return fused;
    }
    fused.retain(|r| r.entity_id != top.entity_id);
    fused.insert(0, top.clone());
    fused.truncate(lim);
    fused
}

/// RRF with a lane weight: `weight_b` multiplies lane b's votes. The
/// semantic lane runs at 2.0 when a real embedder is attached: a lexical
/// leg cannot tell "retire this memory" from "the repository is retired"
/// — the token overlap is identical — while the embedding of the behaviour
/// prose is near the question. Equal votes let a lexical coincidence bury
/// the semantically right row (measured: the memory retire/purge answer
/// chunk sat outside the fused top 12 behind retirement paperwork).
fn rrf_weighted(a: Vec<SearchResult>, b: Vec<SearchResult>, weight_b: f64) -> Vec<SearchResult> {
    let k = 60.0_f64;
    let mut scores: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    let mut meta: std::collections::HashMap<&str, SearchResult> = std::collections::HashMap::new();
    let mut raw: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for (i, r) in a.iter().enumerate() {
        *scores.entry(r.entity_id.clone()).or_insert(0.0) += 1.0 / (k + i as f64);
        *raw.entry(r.entity_id.clone()).or_insert(0.0) = raw
            .get(&r.entity_id)
            .copied()
            .unwrap_or(0.0)
            .max(r.lane_score.unwrap_or(r.score));
        meta.entry(r.entity_id.as_str())
            .or_insert_with(|| r.clone());
    }
    for (i, r) in b.iter().enumerate() {
        *scores.entry(r.entity_id.clone()).or_insert(0.0) += weight_b / (k + i as f64);
        *raw.entry(r.entity_id.clone()).or_insert(0.0) = raw
            .get(&r.entity_id)
            .copied()
            .unwrap_or(0.0)
            .max(r.lane_score.unwrap_or(r.score));
        meta.entry(r.entity_id.as_str())
            .or_insert_with(|| r.clone());
    }
    let mut ranked: Vec<(String, f64)> = scores.into_iter().collect();
    ranked.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    ranked
        .into_iter()
        .map(|(id, score)| {
            let raw_lane = raw.remove(id.as_str()).unwrap_or(0.0);
            let mut m = meta.remove(id.as_str()).unwrap_or(SearchResult {
                entity_id: id.clone(),
                score,
                snippet: String::new(),
                lane_score: None,
            });
            m.score = score;
            m.lane_score = Some(raw_lane);
            m
        })
        .collect()
}

/// Notebook / ask retrieval (Q7).
pub mod notebook;
pub use notebook::{ask_prompt, count_tokens, pack_token_budgeted, SearchNodeHit, ASK_MAX_TOKENS};

/// Context compilation: candidates → selection → bounded packet with receipts.
pub mod context;
pub use context::{
    compile_context, compile_context_with, compile_context_with_extra, fuse_rrf, valid_clearance,
    CompileConfig, CompiledContext, ContextCandidate, ContextStats, ExtraLegs, Reason, Strategy,
    CLEARANCE_LEVELS,
};

/// Dependency-aware semantic cache (RedisVL mechanism, Physis twist).
pub mod cache;
pub use cache::{CachedComputation, Fingerprint, Lookup, SemanticCache};

/// Cache-stable prompt prefixes for provider prompt caches: canonical order,
/// append-only history, volatile suffix last.
pub mod cache_stable;
pub use cache_stable::{PrefixStats, SessionPrefix};

/// DeepSeek usage parsing and input-only cache economics.
pub mod cache_usage;
pub use cache_usage::{
    cost, off_peak, parse_anthropic_usage, parse_deepseek_usage, parse_openai_usage,
    parse_usage_auto, rates_for, DeepSeekCost, DeepSeekRates, DeepSeekUsage, UsageError,
    UsageFormat,
};

/// S14 one-shot context: explore composes retrieval legs, the world graph,
/// impact relations, compiler receipts and freshness checks into one bounded
/// packet. Orchestration only — no second graph, compiler, or cache.
pub mod explore;
pub use explore::{
    explore, file_freshness, render_packet, ExploreConfig, ExploreImpact, ExplorePacket,
    ExploreSource, Freshness,
};

/// Phase-2 semantic-router bench (test-only, `embed-http` gated).
#[cfg(test)]
#[cfg(feature = "embed-http")]
pub mod router_bench;

/// S5 / D3 impact-analysis bench (test-only). Deterministic, no network, no
/// `embed-http`: its verdict gates S6, so it must run in the default gate.
/// Run: `cargo test -p physis-search impact -- --nocapture`.
#[cfg(test)]
pub mod impact_bench;

/// S6 scale-aware context bench (test-only): three arms under equal budgets
/// over five task shapes. Deterministic, offline.
/// Run: `cargo test -p physis-search scale_earns -- --nocapture`.
#[cfg(test)]
pub mod scale_context_bench;

/// S6d emendation bench (test-only): rate x distortion x latency over
/// representation arms A-G, with a computed frontier verdict.
/// Run: `cargo test -p physis-search emendation -- --nocapture`.
#[cfg(test)]
pub mod emendation_bench;

/// Shared, fresh in-memory workspace baseline for test-only real-repository
/// benchmarks. Never reads or writes an operator's Physis store.
#[cfg(test)]
mod test_support;

#[cfg(test)]
mod kind_filter_tests {
    use super::*;
    use physis_kernel::EntityId;
    use physis_query::{Entity, Snapshot};

    fn entity(kind: &str, key: &str) -> Entity {
        Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![1],
        }
    }

    fn snapshot() -> Snapshot {
        let mut snap = Snapshot::default();
        for e in [
            entity("file", "same"),
            entity("symbol", "same"),
            entity("service", "same"),
        ] {
            snap.entities.insert(e.id.0.clone(), e);
        }
        snap
    }

    #[test]
    fn kinds_filter_applies_to_exact_results() {
        let snap = snapshot();
        let service = SearchService::new(&snap);
        let hits = service.search(
            &SearchRequest::new("same")
                .mode(SearchMode::Exact)
                .kinds(vec!["symbol".into()]),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entity_id, "symbol:same");
    }

    #[test]
    fn empty_kinds_keeps_every_kind() {
        let snap = snapshot();
        let service = SearchService::new(&snap);
        let hits = service.search(&SearchRequest::new("same").mode(SearchMode::Exact));
        assert_eq!(hits.len(), 3);
    }

    #[test]
    fn kind_filter_falls_through_exact_to_substring() {
        let mut snap = Snapshot::default();
        for e in [
            entity("dir", "nietzsche"),
            entity("file", "nietzsche/dawn_of_day.txt"),
        ] {
            snap.entities.insert(e.id.0.clone(), e);
        }
        let service = SearchService::new(&snap);
        let hits = service.search(
            &SearchRequest::new("nietzsche")
                .mode(SearchMode::Auto)
                .kinds(vec!["file".into()]),
        );
        assert!(
            hits.iter()
                .any(|h| h.entity_id == "file:nietzsche/dawn_of_day.txt"),
            "a filtered-out exact hit must not stop the substring leg: {hits:?}"
        );
    }

    #[test]
    fn a_chunk_hit_also_names_its_file() {
        let mut snap = Snapshot::default();
        let mut chunk = entity("document", "retirement-policy.md::3");
        chunk.label = "five unused days".into();
        for e in [entity("file", "retirement-policy.md"), chunk] {
            snap.entities.insert(e.id.0.clone(), e);
        }
        let hits = SearchService::new(&snap)
            .search(&SearchRequest::new("five unused days").mode(SearchMode::Substring));
        assert!(
            hits.iter()
                .any(|h| h.entity_id == "file:retirement-policy.md"),
            "a phrase from a document body must also name the document: {hits:?}"
        );
    }

    #[test]
    fn a_kind_filter_without_file_never_appends_the_parent() {
        let mut snap = Snapshot::default();
        let mut chunk = entity("document", "retirement-policy.md::3");
        chunk.label = "five unused days".into();
        for e in [entity("file", "retirement-policy.md"), chunk] {
            snap.entities.insert(e.id.0.clone(), e);
        }
        let hits = SearchService::new(&snap).search(
            &SearchRequest::new("five unused days")
                .mode(SearchMode::Substring)
                .kinds(vec!["document".into()]),
        );
        assert!(
            !hits.iter().any(|h| h.entity_id.starts_with("file:")),
            "an explicit kind filter must not be widened: {hits:?}"
        );
    }

    struct LabelEmbed;

    impl physis_projection::Embed for LabelEmbed {
        fn embed(&self, text: &str) -> Vec<f32> {
            let mut v = vec![0.0; 2];
            if text.contains("alpha") {
                v[0] = 1.0;
            }
            if text.contains("beta") {
                v[1] = 1.0;
            }
            v
        }

        fn dimension(&self) -> usize {
            2
        }
    }

    #[test]
    fn semantic_leg_ranks_by_vector() {
        let mut snap = Snapshot::default();
        for e in [entity("file", "alpha"), entity("file", "beta")] {
            snap.entities.insert(e.id.0.clone(), e);
        }
        let embed = LabelEmbed;
        let hits = SearchService::new(&snap)
            .with_embedder(Some(&embed))
            .search(&SearchRequest::new("alpha").mode(SearchMode::Semantic));
        assert_eq!(hits[0].entity_id, "file:alpha");
    }

    #[test]
    fn semantic_leg_absent_without_embedder() {
        let snap = snapshot();
        let hits = SearchService::new(&snap)
            .search(&SearchRequest::new("alpha").mode(SearchMode::Semantic));
        assert!(hits.is_empty());
    }

    /// The enriched text rule: the KIND word is embedded alongside the
    /// label, so a question naming the kind reaches entities whose label
    /// (a bare path) carries no lexical trace of it.
    #[test]
    fn semantic_leg_embeds_kind_and_label_not_label_alone() {
        let mut snap = Snapshot::default();
        let e = entity("machine", "pansa"); // label has no trace of "machine"
        snap.entities.insert(e.id.0.clone(), e);
        let embed = KindEmbed;
        let hits = SearchService::new(&snap)
            .with_embedder(Some(&embed))
            .search(&SearchRequest::new("machine").mode(SearchMode::Semantic));
        assert_eq!(hits.len(), 1, "kind word must reach the entity");
        assert_eq!(hits[0].entity_id, "machine:pansa");
    }

    /// The doc-body leg: a question whose words appear only in a doc
    /// chunk's prose reaches the chunk's parent FILE entity (the
    /// containing-file law), even though neither the file label nor any
    /// entity text carries the word.
    #[test]
    fn semantic_doc_body_reaches_parent_file() {
        let mut snap = Snapshot::default();
        let e = entity("file", "crates/areas/memory.rs");
        snap.entities.insert(e.id.0.clone(), e);
        snap.observations.push(physis_kernel::Observation {
            subject: "doc:crates/areas/memory.rs::40".into(),
            body: "the retire step marks a memory retired while purge deletes it".into(),
            ..physis_kernel::Observation::new("test", "doc:crates/areas/memory.rs::40")
        });
        // DocEmbed fires only on the doc prose, never on kind+label —
        // the hit must arrive as the parent file entity.
        let embed = DocEmbed;
        let hits = SearchService::new(&snap)
            .with_embedder(Some(&embed))
            .search(&SearchRequest::new("retire").mode(SearchMode::Semantic));
        assert_eq!(hits.len(), 1, "doc prose must reach the parent file");
        assert_eq!(hits[0].entity_id, "file:crates/areas/memory.rs");
        assert!(hits[0].snippet.starts_with("doc → "));
        // A single-lane row IS its evidence: `Semantic` returns the lane's own
        // rows, so the cosine is both the score and the raw lane score. The
        // raw-vs-fused divergence happens only in fusion, and is asserted
        // there (next test) rather than here, where both numbers are one.
        assert_eq!(hits[0].lane_score, Some(hits[0].score));
    }

    /// Amendment-6 channel, pinned: semantic composition must not
    /// parse identity out of renamed ids. Under `apply_opaque` the
    /// file-text symbol grouping and the doc-body leg both silently
    /// emptied (handles carry no `symbol:`/`doc:` prefix), shifting
    /// code rankings while lexical legs kept documents put. Same
    /// fixture named vs opaque: the original-id hit SET is equal.
    #[test]
    fn semantic_leg_invariant_under_opaque_renaming() {
        fn build() -> Snapshot {
            let mut snap = Snapshot::default();
            let f = entity("file", "crates/areas/memory.rs");
            snap.entities.insert(f.id.0.clone(), f);
            let s = entity("symbol", "crates/areas/memory.rs::retire_memory");
            snap.entities.insert(s.id.0.clone(), s);
            snap.observations.push(physis_kernel::Observation {
                subject: "doc:crates/areas/memory.rs::40".into(),
                body: "the retire step marks a memory retired while purge deletes it".into(),
                ..physis_kernel::Observation::new("test", "doc:crates/areas/memory.rs::40")
            });
            snap
        }
        struct RetireEmbed;
        impl physis_projection::Embed for RetireEmbed {
            fn embed(&self, text: &str) -> Vec<f32> {
                if text.contains("retire") {
                    vec![1.0]
                } else {
                    vec![0.0]
                }
            }
            fn dimension(&self) -> usize {
                1
            }
        }
        let embed = RetireEmbed;
        let named = build();
        let named_hits = SearchService::new(&named)
            .with_embedder(Some(&embed))
            .search(&SearchRequest::new("retire").mode(SearchMode::Semantic));
        assert!(!named_hits.is_empty(), "named semantic must hit");
        let named_set: std::collections::BTreeSet<&str> =
            named_hits.iter().map(|h| h.entity_id.as_str()).collect();
        assert!(
            named_set.contains("file:crates/areas/memory.rs"),
            "named hits must include the file: {named_set:?}"
        );
        let mut opaque = build();
        opaque.apply_opaque("");
        let opaque_hits = SearchService::new(&opaque)
            .with_embedder(Some(&embed))
            .search(&SearchRequest::new("retire").mode(SearchMode::Semantic));
        assert!(
            !opaque_hits.is_empty(),
            "opaque semantic must not go silent (symbol grouping + doc leg resolve originals)"
        );
        let opaque_set: std::collections::BTreeSet<&str> = opaque_hits
            .iter()
            .map(|h| opaque.original_id(&h.entity_id))
            .collect();
        assert_eq!(
            opaque_set, named_set,
            "opaque semantic acts on the same originals as named"
        );
    }

    /// Fusion must hand the confidence floor a raw score, not RRF points.
    /// `1/(60+rank)` (top-1 = 2/60 = 0.0333 at the semantic weight) is not
    /// comparable to a calibrated cosine/substring floor of 0.10: a fused row
    /// that reported only its rank points made every found answer look
    /// unconfident, and the CLI abstained on rows the lanes had found. The
    /// fused row keeps its RRF score for ranking and carries the strongest raw
    /// lane score behind it for the floor.
    #[test]
    fn fused_row_carries_the_raw_lane_score_not_rrf_points() {
        let found = SearchResult {
            entity_id: "file:crates/areas/memory.rs".into(),
            score: 0.71,
            snippet: "doc → crates/areas/memory.rs".into(),
            lane_score: Some(0.71),
        };
        let fused = rrf_weighted(vec![], vec![found], 2.0);
        assert_eq!(fused.len(), 1);
        let row = &fused[0];
        assert_eq!(
            row.lane_score,
            Some(0.71),
            "the raw lane score survives fusion"
        );
        assert!(
            row.score < 0.1,
            "the fused score is RRF points ({}), under the 0.10 floor",
            row.score
        );
        assert!(
            row.lane_score.unwrap() > row.score,
            "raw {} must exceed fused {}",
            row.lane_score.unwrap(),
            row.score
        );
    }

    /// The file lane carries the symbol NAMES the file declares: a
    /// question naming a symbol reaches the file even when the file's own
    /// path carries none of the question's words. SymbolEmbed fires only
    /// on the joined symbol names — the file text, not any label.
    #[test]
    fn semantic_file_text_carries_symbol_names() {
        let mut snap = Snapshot::default();
        let f = entity("file", "crates/areas/log.rs");
        snap.entities.insert(f.id.0.clone(), f);
        let s = entity("symbol", "crates/areas/log.rs::append_observation");
        snap.entities.insert(s.id.0.clone(), s);
        let hits = SearchService::new(&snap)
            .with_embedder(Some(&SymEmbed))
            .search(&SearchRequest::new("append_observation").mode(SearchMode::Semantic));
        assert_eq!(hits.len(), 2, "file and symbol both carry the name");
        assert!(hits
            .iter()
            .any(|h| h.entity_id == "file:crates/areas/log.rs"));
    }

    /// Embeds 1.0 only when the text contains "append_observation" — the
    /// symbol name — proving the file text joins its symbols.
    struct SymEmbed;

    impl physis_projection::Embed for SymEmbed {
        fn dimension(&self) -> usize {
            1
        }
        fn embed(&self, text: &str) -> Vec<f32> {
            vec![if text.contains("append_observation") {
                1.0
            } else {
                0.0
            }]
        }
    }

    /// Embeds 1.0 only when the text contains the word "machine" — the
    /// kind, not the label — proving the leg embeds `kind + label`.
    struct KindEmbed;

    impl physis_projection::Embed for KindEmbed {
        fn dimension(&self) -> usize {
            1
        }
        fn embed(&self, text: &str) -> Vec<f32> {
            vec![if text.contains("machine") { 1.0 } else { 0.0 }]
        }
    }

    /// Embeds 1.0 only when the text contains "retire" — the doc-body
    /// leg — proving the prose is embedded and lifted to the file.
    struct DocEmbed;

    impl physis_projection::Embed for DocEmbed {
        fn dimension(&self) -> usize {
            1
        }
        fn embed(&self, text: &str) -> Vec<f32> {
            vec![if text.contains("retire") { 1.0 } else { 0.0 }]
        }
    }

    /// The semantic lead: when the model's top cosine clears the
    /// threshold, that row leads the fused list even though a lexical
    /// row out-scored it in the fusion; below the threshold, when already
    /// leading, or when the leader's raw score is higher, order stands.
    #[test]
    fn confident_semantic_top_leads_the_fusion() {
        let leader = SearchResult {
            entity_id: "file:docs/retirement.md".into(),
            score: 0.0167,
            snippet: "paper".into(),
            lane_score: Some(0.2),
        };
        let confident = SearchResult {
            entity_id: "file:crates/memory.rs".into(),
            score: 0.0160,
            snippet: "code".into(),
            lane_score: Some(0.60),
        };
        // Confident semantic top beats a lexical leader: it leads.
        let out = semantic_lead(vec![leader.clone()], Some(&confident), 0.55, 10);
        assert_eq!(out[0].entity_id, "file:crates/memory.rs");
        assert_eq!(out[0].lane_score, Some(0.60));
        assert_eq!(out[0].score, confident.score, "the row keeps its own score");
        // Below the threshold: the fusion order stands.
        let low = SearchResult {
            entity_id: "file:x".into(),
            score: 0.016,
            snippet: String::new(),
            lane_score: Some(0.30),
        };
        let out = semantic_lead(vec![leader.clone()], Some(&low), 0.55, 10);
        assert_eq!(out[0].entity_id, "file:docs/retirement.md");
        // Already leading: no duplicate is inserted.
        let out = semantic_lead(vec![confident.clone()], Some(&confident), 0.55, 10);
        assert_eq!(out.len(), 1);
        // The leader's raw score is higher: order stands.
        let strong = SearchResult {
            entity_id: "file:strong".into(),
            score: 1.0,
            snippet: String::new(),
            lane_score: Some(0.90),
        };
        let out = semantic_lead(vec![strong], Some(&confident), 0.55, 10);
        assert_eq!(out[0].entity_id, "file:strong");
    }

    /// The absence lane's tolerance: morphological variants and prefix
    /// families count as present; the negative controls' terms do not.
    #[test]
    fn absence_tolerance_accepts_morphology_not_synonyms() {
        let words: std::collections::HashSet<String> = [
            "lock", "retire", "cache", "embed", "oauth", "rpc", "snow", "symbol",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // morphological variants pass:
        for t in [
            "locks",
            "locking",
            "retired",
            "caching",
            "embeddings",
            "symbols",
        ] {
            assert!(code_word_present(t, &words), "{t} must count as present");
        }
        // the controls' terms do not:
        for t in ["grpc", "kafka", "snowflake", "election", "lease"] {
            assert!(!code_word_present(t, &words), "{t} must stay absent");
        }
        // ordinary function words never fire the lane (measured:
        // "near" and "were" false-fired on a real quake question).
        let narrow: std::collections::HashSet<String> = ["earthquake", "recorded", "california"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        for t in ["near", "were", "the"] {
            // function words are skipped by the stoplist, not present-by-tolerance
            assert!(
                !code_word_present(t, &narrow) || t == "earthquake",
                "{t} handling changed"
            );
        }
        // one direction only: a longer CODE word must not claim the
        // question's shorter token (measured on control 101).
        let words: std::collections::HashSet<String> = ["electric", "leases", "leader"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        for t in ["elect", "lease"] {
            assert!(
                !code_word_present(t, &words),
                "code's longer form must not claim {t}"
            );
        }
        assert!(
            code_word_present("leadership", &words),
            "the question's longer form extends a code word"
        );
    }
}
