//! physis-runtime: the working loop — observe, snapshot, query, diff.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use physis_discover::{DiscoverConfig, Discovered};
use physis_projection::Projection;
use physis_query::{build_snapshot_with_ontology, ContextPacket, QueryEngine, Snapshot};
use physis_search::SearchService;
use physis_store::revision_for;
// Re-exported so a surface can resolve a tree's store paths through the runtime
// instead of naming the store crate directly (see surface_facade_guard).
pub use physis_store::StorePaths;

pub mod cache_report;
pub mod calibration;
pub mod canary;
pub mod cognition;
pub mod company;
pub mod corrections;
pub mod dialogue;
pub mod document_evidence;
pub mod facade;
pub mod flow;
pub mod ignorance;
pub mod inspection;
pub mod invariants;
pub mod investigation;
pub mod linear_rewriter;
pub mod llm_decompile;
pub mod llm_trace;
pub mod model_artifact;
pub mod note_conflicts;
pub mod reflex_world;
pub mod retraction;
mod roots;
pub mod series;
pub mod session_prefix;
mod snapshot_cache;
pub mod support;
pub mod trace_context;
pub mod voice_index;
pub use cache_report::{read_ledger, summarize, CacheReport, PrefixLedgerRow};
pub use series::{floor_status, read_series, validate_floor, SeriesPoint};
pub use session_prefix::SessionAdvance;
pub use trace_context::TraceContext;
#[cfg(feature = "llm")]
pub mod lang;
pub mod language;
pub mod ontology_edit;
pub mod primitives;
pub mod program;
pub mod semantic;
pub mod semantic_tracking;
pub mod terminal;
mod terminal_sandbox;
// The confined executor, so the MCP surface runs terminal effects through the
// same sandbox as the CLI instead of spawning them itself.
pub use cognition::{classify_intent, InterpretKind, InterpretationTrace};
pub use facade::{Computer, ContextCompiler, DecisionService, WorldDiffer, WorldView, WorldWriter};
pub use physis_query::lfmtokens;
pub use physis_query::{ComposeInput, ComposeOp, ComposeReport, EvidenceClass, LexicalOverlap};
/// Exact target-tokenizer surface (impossibLLM L1), re-exported so the MCP
/// tool lane gets the accounting without inheriting a new crate dependency
/// (physis-runtime already sits above physis-query).
pub use physis_query::{GgufTokenizer, RepresentationCost, TokenizerError};
pub use terminal_sandbox::{run_confined_at, BWRAP};

/// impossibLLM L1: tokenizer discovery defaults, read through the [`Env`]
/// provider (Law 7/8: `physis_config::env` is the only sanctioned reader of
/// the process environment; the library keeps none).
pub fn tokenizer_dirs(env: &impl physis_config::env::Env) -> Vec<PathBuf> {
    use physis_query::lfmtokens::default_scan_dirs;
    let tokenizer_dir = env.get("PHYSIS_TOKENIZER_DIR");
    let home = env.get("HOME");
    default_scan_dirs(
        tokenizer_dir.as_ref().map(std::ffi::OsStr::new),
        home.as_deref().map(Path::new),
    )
}

/// Resolve a tokenizer spec (a `.gguf` path, a directory/file slug, or a
/// name under the env-provided scan roots).
pub fn resolve_tokenizer(
    env: &impl physis_config::env::Env,
    spec: &str,
) -> Result<PathBuf, physis_query::TokenizerError> {
    physis_query::lfmtokens::resolve_in(spec, &tokenizer_dirs(env))
}

/// impossibLLM L3: per-role registry rows with gate verdicts, built from the
/// values `Runtime::load` actually resolved. Pure (no I/O): the surfaces
/// render selection + refusal together from this one account.
fn model_roles(
    embedder_label: &str,
    embedder_semantic: bool,
    causal_loaded: bool,
    causal_path: Option<&str>,
    lang_selected: bool,
    lang_label: Option<&str>,
) -> physis_cognition::ModelRegistry {
    use physis_cognition::{Capability, ModelDescriptor, ModelRegistry, ModelRole, ModelStatus};
    let mut reg = ModelRegistry::new();
    let row = |id: String,
               role: ModelRole,
               path: String,
               caps: Vec<Capability>,
               status: ModelStatus,
               note: Option<String>| ModelDescriptor {
        id,
        role,
        path,
        parameters: 0,
        memory_estimate: 0,
        capabilities: caps,
        status,
        note,
    };

    // Embedder role: the selected embedder is always labelled; only a model
    // that passed the disjoint semantic probes is LOADED.
    let (status, note) = if embedder_label == "random-projection" {
        (
            ModelStatus::Absent,
            Some("offline baseline (no model; semantic_self_test not attempted)".to_string()),
        )
    } else if embedder_semantic {
        (ModelStatus::Loaded, None)
    } else {
        (
            ModelStatus::GateFailed,
            Some(
                "semantic_self_test failed: semantic leg off, lexical labels suppressed"
                    .to_string(),
            ),
        )
    };
    reg.register(row(
        format!("embed:{embedder_label}"),
        ModelRole::Embed,
        embedder_label.to_string(),
        vec![Capability::Embed],
        status,
        note,
    ));

    // Tier-2 causal logit scorer.
    let (status, note) = if causal_loaded {
        (ModelStatus::Loaded, None)
    } else if cfg!(feature = "causal-local") {
        (
            ModelStatus::Absent,
            Some("weights not loaded (model_path/sys1_model)".to_string()),
        )
    } else {
        (
            ModelStatus::Absent,
            Some("feature causal-local not compiled".to_string()),
        )
    };
    reg.register(row(
        "causal:smollm2-135m".to_string(),
        ModelRole::Score,
        causal_path.unwrap_or("").to_string(),
        vec![Capability::Choose, Capability::Check, Capability::Score],
        status,
        note,
    ));

    // Tier-3 language-surface scorer (impossibLLM L2): selection only.
    let note = match lang_label {
        Some(label) => Some(format!(
            "provider {label}; selects among provided candidates only"
        )),
        None if !lang_selected => {
            Some("lang_backend=deterministic (tiny not selected)".to_string())
        }
        None if cfg!(feature = "llm") => {
            Some("provider unresolved (PHYSIS_LLM=off or no endpoint)".to_string())
        }
        None => Some("feature llm not compiled".to_string()),
    };
    let status = if lang_label.is_some() {
        ModelStatus::Loaded
    } else {
        ModelStatus::Absent
    };
    let lang_id = match lang_label {
        Some(label) => format!("lang:{label}"),
        None => "lang:tiny".to_string(),
    };
    reg.register(row(
        lang_id,
        ModelRole::Score,
        lang_label.unwrap_or("").to_string(),
        vec![Capability::Choose],
        status,
        note,
    ));

    // Tokenizer yardstick (impossibLLM L1): request-scoped, never loaded at
    // start; the per-call resolution report names the file that answered.
    reg.register(row(
        "gguf-tokenizer".to_string(),
        ModelRole::Tokenize,
        String::new(),
        Vec::new(),
        ModelStatus::Absent,
        Some("request-scoped (--tokenizer); resolved per call, not at load".to_string()),
    ));

    // Reranker role: flag-gated OFF by charter (never wired in this build).
    reg.register(row(
        "colbert-350m".to_string(),
        ModelRole::Rerank,
        String::new(),
        vec![Capability::Rerank],
        ModelStatus::Absent,
        Some("ColBERT rerank flag OFF (not wired in this build)".to_string()),
    ));

    reg
}

/// Opened world: store paths + derived snapshot.
/// One remembered outcome, with the citations the world no longer supports.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RecallRow {
    pub seq: u64,
    pub at: String,
    pub actor: String,
    pub outcome: String,
    pub text: String,
    /// Days since the note was recorded.
    pub age_days: u64,
    /// Cited repo paths absent from the world.
    pub stale: Vec<String>,
    /// The note this one revises, when the writer recorded `supersedes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    /// Later notes that name this one as revised. Non-empty means this row is
    /// history, not current state, and only `history` recall returns it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub superseded_by: Vec<u64>,
    /// Competing successors of the same predecessor. The fold keeps both and
    /// reports them instead of silently letting the later seq win.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts_with: Vec<u64>,
}

/// One page of recall: the rows, plus what the current-state fold withheld.
#[derive(Debug, Clone, PartialEq)]
pub struct RecallPage {
    pub rows: Vec<RecallRow>,
    /// Query-matching notes left out because a successor exists. `history`
    /// recall reports them instead, without rewriting any of them.
    pub superseded_hidden: usize,
    /// Query-matching notes left out because a later observation retired them.
    /// `history` recall reports them; the log keeps every retirement event.
    pub retired_hidden: usize,
    /// Query-matching notes left out because a later observation purged them.
    /// Hidden even from `history` recall; the log bytes are never deleted.
    pub purged_hidden: usize,
    /// Returned rows that share a predecessor with another successor.
    pub conflicted_rows: usize,
    /// The transaction-time cut requested, if any. `None` means the head.
    pub as_of: Option<u64>,
    /// The log head at read time, so "as of 0" and "as of head" differ.
    pub head_seq: u64,
}

/// Everything a recall call needs. Kept as a struct so adding a mode (the
/// as-of cut) does not grow a positional argument list no reader can check.
#[derive(Debug, Clone)]
pub struct RecallSpec {
    pub query: String,
    pub limit: usize,
    pub verify: bool,
    pub max_age_days: Option<u64>,
    pub semantic: bool,
    pub include_superseded: bool,
    pub as_of: Option<u64>,
}

impl RecallSpec {
    pub fn new(query: impl Into<String>, limit: usize) -> Self {
        Self {
            query: query.into(),
            limit,
            verify: false,
            max_age_days: None,
            semantic: false,
            include_superseded: false,
            as_of: None,
        }
    }
}

/// The predecessor a note names in its `supersedes` prop, if it parses.
fn note_supersedes(o: &physis_kernel::Observation) -> Option<u64> {
    o.props
        .get("supersedes")
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// A retirement/purge control observation names the note it targets in its
/// subject (`memory-retire:<seq>` / `memory-purge:<seq>`). The control event is
/// its own observation; the target note is never rewritten.
fn memory_control_target(subject: &str, prefix: &str) -> Option<u64> {
    subject.strip_prefix(prefix)?.trim().parse::<u64>().ok()
}

/// A record whose declared fingerprint no longer matches the file it names.
///
/// `actual: None` covers both "the file is gone" and "the path left the tree":
/// in either case there is no current hash to compare against, and the finding
/// is reported rather than skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleFingerprint {
    pub subject: String,
    /// The `fnv:` hash the record carries, from scan time.
    pub declared: String,
    /// The hash on disk now, or `None` when there is nothing to read.
    pub actual: Option<String>,
    /// The observation that made the claim, so a reader can judge its age.
    pub seq: u64,
}

/// The input from a remembered note that a person can turn into a claims file
/// (see [`Runtime::note_draft`]). Shipped as a separate crate-level struct so
/// tests and the launcher can display it without the whole `Runtime`.
#[derive(Debug, Clone)]
pub struct NoteDraft {
    pub seq: u64,
    pub subject: String,
    pub body: String,
    pub cited: Vec<String>,
}

/// Repo-looking paths a note cites: `*.rs`, `*.md`, `*.toml`, `*.json`,
/// `*.py`, with a trailing `:line` stripped and URLs excluded.
pub fn cited_paths(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for raw in body.split_whitespace() {
        let token = raw.trim_matches(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '-' | ':'))
        });
        // Strip a trailing `:line` number (the convention of `file:12`) and the
        // `file.rs::method` symbol suffix alike: both cite the same path.
        let token = if let Some(pos) = token.rfind("::") {
            // `file.rs::method` cites the same file: strip the symbol suffix.
            &token[..pos]
        } else {
            match token.rsplit_once(':') {
                Some((path, tail)) if tail.chars().all(|c| c.is_ascii_digit()) => path,
                _ => token,
            }
        };
        if token.len() <= 4 || token.contains("://") {
            continue;
        }
        if [".rs", ".md", ".toml", ".json", ".py"]
            .iter()
            .any(|ext| token.ends_with(ext))
            && !out.contains(&token)
        {
            out.push(token);
        }
    }
    out
}

pub struct Runtime {
    pub tree: PathBuf,
    pub paths: StorePaths,
    pub snap: Arc<Snapshot>,
    /// File count the discovering scan recorded (0 when the Runtime was
    /// built without a fresh scan). Sizing the post-write re-observe's
    /// walk budget to the tree the scan actually saw, instead of the
    /// default cap, is what keeps writes verifiable on a repo that has
    /// grown past the cap.
    pub discovered_files: usize,
    /// The excludes the discovering scan ran with. The post-write
    /// re-observe reuses them: verification must look at the world through
    /// the same lens that built it. With bare defaults a repo whose
    /// worktrees/ or vendored trees are excluded at observe time walks
    /// 100k+ files post-write, truncates, and every write refuses (found
    /// live: demo-native-loop on this repo).
    pub scan_excludes: Vec<String>,
    /// Resolved embedder (selected once per Runtime). `semantic: false` for
    /// the offline baseline — the label travels with the embedder so every
    /// caller reports what it is running on.
    pub embedder: physis_projection::embed::Selected,
    /// Tier-1 local embedder (feature `embed-local`), constructed once at load
    /// and cached as `Arc<dyn DecisionEngine>`. `embed_engine_loaded` is the
    /// honest `is_loaded()` snapshot captured at construction so callers don't
    /// need to downcast.
    embed_engine: Option<Arc<dyn cognition::DecisionEngine>>,
    embed_engine_loaded: bool,
    /// Tier-2 causal logit scorer (feature `causal-local`), constructed once at
    /// load as `Arc<dyn DecisionEngine>`. `causal_engine_loaded` mirrors it.
    causal_engine: Option<Arc<dyn cognition::DecisionEngine>>,
    causal_engine_loaded: bool,
    /// Tier-3 language-surface scorer (impossibLLM L2, feature `llm`),
    /// constructed once at load when `config.lang_backend == "tiny"` and the
    /// provider table resolved. Absence is an honest not-loaded tier; the
    /// registration gate is re-checked in `build_cascade`, so
    /// `reload_config` can flip it without a restart. The field is always
    /// present (plain `None` in feature-off builds) so the engine-constant
    /// shape of `Runtime` does not fork by feature; without the `llm`
    /// feature nothing reads it, hence the allow with this reason.
    #[allow(dead_code)]
    lang_engine: Option<Arc<dyn cognition::DecisionEngine>>,
    #[allow(dead_code)]
    lang_engine_loaded: bool,
    /// System-One intelligence settings (loaded from `.physis/config.json`).
    /// `decide()` reads this fresh on every call via `build_cascade()` so a
    /// config change takes effect without restarting the process.
    pub config: physis_config::RuntimeConfig,
    /// Module registry for the federation shell, discovered once at load and
    /// owned by this Runtime (never a process-wide singleton).
    registry: physis_registry::ModuleRegistry,
    /// Model role registry (impossibLLM L3): one row per role
    /// (embedder / causal / language scorer / tokenizer / reranker) carrying
    /// the gate verdict observed at load — loaded, gate-failed, or absent —
    /// with the one-line reason. Read through [`Runtime::model_registry`];
    /// surfaces render selection and refusal together from this account.
    model_registry: physis_cognition::ModelRegistry,
    /// In-memory cognition counters, updated on every `decide()` call.
    /// Shared via `Arc<Mutex<..>>` so surfaces (HUD/MCP/CLI) can read a
    /// consistent snapshot via `cognition_snapshot()`.
    cognition: Arc<Mutex<cognition::CognitionState>>,
    /// S19: the warm-session context cache — a repeat compile of the same
    /// query serves the packet it built last time while every dependency
    /// still holds.
    context_cache: Arc<Mutex<Vec<ContextCacheEntry>>>,
}

/// Default embedding dimension for the cascade (768: nomic/bge-class models).
pub const DEFAULT_EMBED_DIM: usize = 768;

/// One cached snapshot plus the log stamps it was built from. `Runtime::load`
/// reuses the snapshot while both logs are unchanged (same length and mtime),
/// so repeated loads of a large store — test suites, a re-opening desktop —
/// skip re-reading and re-deriving a world that has not moved. Any append,
/// from any path or process, moves at least one stamp and forces a rebuild.
struct CachedSnapshot {
    observations_stamp: Option<(u64, std::time::SystemTime)>,
    events_stamp: Option<(u64, std::time::SystemTime)>,
    /// The ontology the fold ran under. Two edits with the same log stamps
    /// can produce different verdicts, and a warm hit that ignored this
    /// returned the pre-edit world (ONT-02).
    ontology_hash: String,
    snap: Arc<Snapshot>,
}

static SNAPSHOT_CACHE: std::sync::LazyLock<Mutex<HashMap<PathBuf, CachedSnapshot>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Length + mtime of a log file, or `None` when it does not exist.
fn log_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// The snapshot for `tree`, reused from the cache while both logs are
/// unchanged since the cached build, else freshly derived (and cached).
///
/// `ready` is observations this process already parsed from the current log —
/// `observe` has them and handing them over saves a second 1.5 s parse. The
/// caller guarantees the stamps: either the log has not moved since that
/// parse, or the caller is not passing anything.
fn snapshot_for(
    tree: &Path,
    paths: &StorePaths,
    ready: Option<Vec<physis_kernel::Observation>>,
) -> Arc<Snapshot> {
    let observations_stamp = log_stamp(&paths.observations());
    let events_stamp = log_stamp(&paths.events());
    // Read before the cache check, not after: the ontology is a semantic input
    // of the fold, so a hit that has not compared it is not a hit.
    let ontology =
        physis_ontology::Ontology::load_or_default(tree.join(".physis").join("ontology.json"));
    let ontology_key = format!("{}|{}", ontology.hash, physis_query::REASONING_MODE);
    if let Ok(cache) = SNAPSHOT_CACHE.lock() {
        if let Some(entry) = cache.get(tree) {
            if entry.observations_stamp == observations_stamp
                && entry.events_stamp == events_stamp
                && entry.ontology_hash == ontology_key
            {
                return Arc::clone(&entry.snap);
            }
        }
    }
    let observations =
        ready.unwrap_or_else(|| physis_store::load_observations(&paths.observations()).0);
    // The class table is folded from the whole log, including rows a retraction
    // removed from the world: the claim was withdrawn, the bytes were still
    // restricted. Computed on both the cached and the fresh path because the
    // observations are never cached.
    let class_ranks = physis_query::class_ranks(&observations);
    // Retractions are read *before* the fold: the seqs a record names are
    // withheld from it, and the record itself derives nothing (no arm handles
    // its source). `observations` keeps every row — `as_of` must still be able
    // to show a row that was evidence at its cut — while entities and edges
    // come from `fold_input` only.
    let retracted = retraction::ranges(&observations);
    let fold_input = retraction::fold_input(&observations, &retracted);
    let (events, _) = physis_store::load_events(&paths.events());
    let revision = if events.is_empty() {
        None
    } else {
        Some(revision_for(&events).id.0)
    };
    // The fold costs ~10 s on a 1.36 M-observation log and every CLI call is a
    // new process, so the derived half is persisted beside the log and reused
    // while the stamps match. A miss is exactly the old behaviour.
    let observations_stamp_fs = snapshot_cache::stamp(&paths.observations());
    let events_stamp_fs = snapshot_cache::stamp(&paths.events());
    let snap = match snapshot_cache::load(
        paths,
        observations_stamp_fs,
        events_stamp_fs,
        &ontology_key,
        revision.as_deref(),
    ) {
        Some(parts) => {
            let aliases = physis_query::engine::collect_document_aliases(fold_input.as_ref());
            let snap = Snapshot {
                entities: parts.entities,
                edges: parts.edges,
                observations,
                revision: parts.revision,
                ambiguous_symbols: parts.ambiguous_symbols,
                base_commit: parts.base_commit,
                // Not cached: dirtiness is a property of the working tree right
                // now, not of the log, so a cached answer would go stale while
                // the log sat still.
                worktree_dirty: physis_query::freshness::worktree_dirty_at(tree),
                root: Some(tree.to_path_buf()),
                aliases,
                package_dirs: parts.package_dirs,
                opaque_paths: std::collections::BTreeMap::new(),
                opaque_ids: Default::default(),
                contradictions: parts.contradictions,
                retracted,
                class_ranks,
            };
            Arc::new(snap)
        }
        None => {
            let mut snap = build_snapshot_with_ontology(
                fold_input.as_ref(),
                revision.clone(),
                Some(tree.to_path_buf()),
                Some(&ontology),
            );
            // The fold's input is the surviving rows, but the snapshot keeps the
            // whole log: `as_of` must still be able to show a row that was
            // evidence at a cut before its retraction, and the retraction record
            // is part of the history even though it derives nothing.
            snap.observations = observations;
            snap.retracted = retracted;
            snap.class_ranks = class_ranks;
            let snap = Arc::new(snap);
            // Only an existing store directory can hold a cache. A read-only
            // query against a path that was never opened (onboarding, `--path`
            // typo) must not print a write failure: there is nothing to cache
            // into yet, and the noise reads like an error in a clean run.
            let store_dir = paths
                .observations()
                .parent()
                .map(|dir| dir.is_dir())
                .unwrap_or(false);
            if store_dir {
                if let Err(e) = snapshot_cache::store(
                    paths,
                    observations_stamp_fs,
                    events_stamp_fs,
                    &ontology_key,
                    revision.as_deref(),
                    &snap,
                ) {
                    // A cache that cannot be written is a slower next load,
                    // never a different answer.
                    eprintln!("physis: snapshot cache not written ({e})");
                }
            }
            snap
        }
    };
    if let Ok(mut cache) = SNAPSHOT_CACHE.lock() {
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(
            tree.to_path_buf(),
            CachedSnapshot {
                observations_stamp,
                events_stamp,
                ontology_hash: ontology_key,
                snap: Arc::clone(&snap),
            },
        );
    }
    // Opaque derivation (PHYSIS_OPAQUE): rename ids in the loaded
    // snapshot; the cache above keeps real ids. "1" = canonical salt
    // ""; any other non-off value is a literal salt (derangement).
    match std::env::var("PHYSIS_OPAQUE") {
        Ok(v) if !v.is_empty() && v != "0" && v != "off" => {
            let salt = if v == "1" { String::new() } else { v };
            let mut owned = snap;
            Arc::make_mut(&mut owned).apply_opaque(&salt);
            return owned;
        }
        _ => {}
    }
    snap
}

/// One warm-session context packet plus the fingerprints of the objects it
/// read. S19: a repeat compile of the same query serves this packet while
/// every dependency still holds.
#[derive(Debug, Clone)]
struct ContextCacheEntry {
    key: String,
    packet: physis_search::CompiledContext,
    /// `(entity id, evidence seq)` for every selected candidate: a file that
    /// changes gets new observations, so its seq moves and the entry is stale.
    deps: Vec<(String, u64)>,
}

impl Runtime {
    /// Observe a tree: run discovery, append fresh observations, rebuild.
    ///
    /// Change detection (ported from physis-core `watch_fs`): for the
    /// content-bearing sources (`fs`, `rust`, `cargo`) an observation is
    /// appended when its `(source, subject, body)` triple is new — so a file
    /// whose content changed re-enters the log as a new observation, while
    /// re-running observe on an unchanged tree appends nothing. Other sources
    /// (scan/git/harness summaries) dedupe by `(source, subject)` as before.
    pub fn observe(tree: &Path, cfg: &DiscoverConfig) -> anyhow::Result<(Self, Discovered)> {
        Self::observe_with_env(tree, cfg, &physis_config::env::system())
    }

    /// As [`observe`](Self::observe), with the store redirect decided by the
    /// caller's `Env` (branch-scoped worlds, tests).
    pub fn observe_with_env(
        tree: &Path,
        cfg: &DiscoverConfig,
        env: &dyn physis_config::env::Env,
    ) -> anyhow::Result<(Self, Discovered)> {
        let tree = tree.canonicalize().unwrap_or_else(|_| tree.to_path_buf());
        let paths = StorePaths::for_tree_with(&tree, env);
        paths.ensure()?;
        // The store keeps itself out of the world it observes. When the
        // resolved store root sits inside the scanned tree (a redirected
        // `PHYSIS_STORE_DIR`, as tests and benchmark fixtures use), the
        // name-based denylist cannot know it — the store's directory would
        // be walked like source and its entries would enter the world as
        // `dir:store`-shaped self-inclusion noise. Prune it by absolute
        // path instead. Canonicalize both sides so the component-wise
        // prefix compare cannot be defeated by symlinked or relative
        // redirects; when canonicalization fails (the store does not exist
        // yet) the raw path still matches a raw walk root.
        let store_root = paths
            .root
            .canonicalize()
            .unwrap_or_else(|_| paths.root.clone());
        let store_inside_tree = store_root.starts_with(&tree);
        // Read-side incrementality. The log already holds every unchanged
        // file's facts, so re-reading them is pure cost: this repo's own scan
        // spent 53 s of a 76 s no-change pass reading and parsing 7758 files
        // whose size and mtime had not moved. The state is trusted only when
        // the scan config matches the one that produced it — `doc_comments`,
        // `excludes` and the caps change what a skipped file would emit.
        let index_path = paths.root.join(SCAN_INDEX);
        let mut scan_cfg = cfg.clone();
        if store_inside_tree {
            scan_cfg.exclude_paths.push(store_root);
        }
        // The fingerprint covers the EFFECTIVE config (store exclusion
        // included): an index written by a store-inside scan must not be
        // reused by a store-outside scan of the same tree, and vice versa —
        // the skip set each side recorded describes files the other side
        // would have read.
        let fingerprint = scan_config_fingerprint(&scan_cfg);
        scan_cfg.previous = read_scan_index(&index_path, &fingerprint);
        let mut found = physis_discover::discover_tree_with_blobs(
            &tree,
            &scan_cfg,
            cfg.blobs.as_ref().map(|_| paths.blobs()).as_deref(),
        );
        let (existing, _) = physis_store::load_observations(&paths.observations());
        // The reuse guard, captured before the diff: if the log has not moved
        // and nothing is appended below, `existing` IS the world, and the load
        // at the end can take it instead of parsing the log a second time.
        let log_stamp_before = snapshot_cache::stamp(&paths.observations());
        // Everything this pass wants to add: the facts the log has never seen
        // plus the tombstones and restorations that make the world honest. The
        // computation lives in physis-query so the commercial product — which
        // the boundary forbids from linking this crate — shares one mechanism
        // instead of reimplementing half of it.
        //
        // Batch every observation into one sequential write. Appending one by
        // one reloaded the whole log to assign each seq — O(N) per observation,
        // O(N×M) for M observations against an N-line log. A real observe of
        // this repo appended hundreds of tombstones against a ~90k-line log
        // and spent minutes in the reload alone.
        let skipped: std::collections::BTreeSet<String> = found.skipped.iter().cloned().collect();
        // Declared company shapes join the same append path as file facts. A
        // document row stays a document row; these are additional cited rows.
        let company = company::read(&found);
        found.interpretation_refusals.extend(company.refused);
        found.observations.extend(company.observations);
        let mut pending = physis_query::ingest::pending_observations_excluding(
            &existing,
            &found.observations,
            found.truncated,
            cfg.host,
            &skipped,
        );
        if let Some(marker) =
            physis_query::world_base_observation(&tree, &existing, found.truncated)
        {
            pending.push(marker);
        }
        // Reconcile any gap a previous pass recorded before adding this pass's
        // events. Observation deduplication means a retry cannot rebuild an
        // event from the scan delta, so the journal is the only thing that
        // still knows which rows owed one (measured 2026-11-21).
        reconcile_pending_events(&paths);
        let skip_append = pending.is_empty();
        let appended = if skip_append {
            Vec::new()
        } else {
            physis_store::append_observations(&paths, pending)?
        };
        // The event cites the observation row it was built from, so it is built
        // AFTER the append: a pending row has seq 0 and nothing to cite.
        let gap_rows: Vec<ObservedFile> = appended
            .iter()
            .filter(|observation| observation.source.0 == "fs")
            .filter_map(|observation| {
                let file = observation.subject.strip_prefix("file:")?.to_string();
                Some(ObservedFile {
                    seq: observation.seq,
                    fingerprint: observation
                        .get("fingerprint")
                        .unwrap_or("unknown")
                        .to_string(),
                    file,
                })
            })
            .collect();
        let file_events: Vec<physis_kernel::Event> =
            gap_rows.iter().map(ObservedFile::event).collect();
        let mut causal_gap = false;
        if !file_events.is_empty() {
            // Durable before the attempt: if this process dies between the two
            // appends the gap is still known to the next observe.
            if let Err(error) = write_pending_events(&paths, &gap_rows) {
                causal_gap = true;
                eprintln!(
                    "physis: causal event journal not written ({error}); an unrecorded cause may be lost"
                );
            } else if let Err(error) = physis_store::append_events(&paths, file_events) {
                // An observed world is not wrong because its causal record
                // failed to land, so this does not fail the observe; the journal
                // survives and the next observe reconciles it.
                causal_gap = true;
                eprintln!(
                    "physis: causal events not recorded ({error}); the next observe reconciles them from the observation log"
                );
            } else {
                let _ = std::fs::remove_file(pending_events_path(&paths));
            }
        }
        if causal_gap {
            // Deliberately leave the previous index in place. It still
            // describes files that were not part of this delta, and the files
            // that were will be re-read because their size/mtime moved.
            eprintln!("physis: scan index not advanced so the unrecorded causes can be retried");
        } else if let Err(e) = write_scan_index(&index_path, &fingerprint, &found.state) {
            // Degrades to a full scan next time, never to a wrong world, so it
            // is reported but does not fail an observe that already landed.
            eprintln!("physis: scan index not written ({e}); the next observe reads every file");
        }
        let appended_nothing = skip_append;
        let ready = if appended_nothing
            && snapshot_cache::stamp(&paths.observations()) == log_stamp_before
        {
            Some(existing)
        } else {
            None
        };
        let mut rt = Self::load_from_with_env(&tree, ready, env)?;
        rt.discovered_files = found.files;
        rt.scan_excludes = cfg.excludes.clone();
        // Feed the invariant pipeline from the world itself: structural ratios
        // after every observe that actually landed something. Best-effort — a
        // metric that failed to record must not fail an observe that already
        // wrote its observations.
        if !appended_nothing {
            if let Err(error) = rt.record_world_metrics() {
                eprintln!("physis: world metrics not recorded ({error})");
            }
        }
        Ok((rt, found))
    }

    /// Append one namespaced remote host scan and its receipt to this world.
    pub fn ingest_remote_host(
        &self,
        node: &str,
        observations: &[physis_kernel::Observation],
    ) -> anyhow::Result<physis_kernel::Observation> {
        anyhow::ensure!(
            matches!(node, "pansa" | "omo" | "feather" | "air"),
            "invalid fleet node"
        );
        anyhow::ensure!(
            observations.iter().all(|o| o.source.0 == "host"),
            "invalid remote observation source"
        );
        let entity_in_scope = |subject: &str| {
            subject.split_once(':').is_some_and(|(kind, rest)| {
                (kind == "machine" && rest == node)
                    || (matches!(
                        kind,
                        "boot"
                            | "service"
                            | "process"
                            | "socket"
                            | "iface"
                            | "route"
                            | "remote-file"
                            | "remote-dir"
                    ) && rest
                        .strip_prefix(node)
                        .is_some_and(|s| s.starts_with(':') && s.len() > 1))
            })
        };
        anyhow::ensure!(
            observations.iter().all(|o| {
                if matches!(o.subject.as_str(), "scan:host:ifaces" | "scan:host:routes") {
                    return true;
                }
                if let Some(rel) = o.subject.strip_prefix("rel|") {
                    let parts: Vec<_> = rel.split('|').collect();
                    return parts.len() == 3
                        && matches!(
                            parts[0],
                            "RUNS"
                                | "OWNS"
                                | "EXECUTES"
                                | "WORKS_IN"
                                | "LISTENS"
                                | "ATTACHES"
                                | "ROUTES_THROUGH"
                        )
                        && entity_in_scope(parts[1])
                        && entity_in_scope(parts[2]);
                }
                entity_in_scope(&o.subject)
            }),
            "remote observation is outside its node namespace"
        );
        anyhow::ensure!(
            observations
                .iter()
                .any(|o| o.subject == format!("machine:{node}")),
            "remote scan has no machine observation"
        );
        let source = format!("host-remote:{node}");
        self.paths.ensure()?;
        for _ in 0..3 {
            let (existing, truncated) = physis_store::load_observations(&self.paths.observations());
            anyhow::ensure!(!truncated, "observation log has a torn tail");
            let last = existing.last().map(|o| o.seq);
            let mut scoped: Vec<_> = existing
                .into_iter()
                .filter(|o| o.source.0 == source)
                .collect();
            for o in &mut scoped {
                o.source.0 = "host".into();
            }
            let mut pending =
                physis_query::ingest::pending_observations(&scoped, observations, false, true);
            // Remote process/service scans can be partial; only network kinds
            // carry the complete-scan receipts needed to prove absence.
            pending.retain(|o| {
                !o.subject.starts_with("gone:")
                    || o.subject.starts_with("gone:iface:")
                    || o.subject.starts_with("gone:route:")
            });
            for o in &mut pending {
                o.source.0 = source.clone();
            }
            pending.push(
                physis_kernel::Observation::new(
                    "fleet",
                    format!("scan:{node}:{}", last.map_or(0, |n| n.saturating_add(1))),
                )
                .with_body(format!("observations={}", observations.len()))
                .by("fleet_scan"),
            );
            if let Some(mut written) =
                physis_store::append_observations_if(&self.paths, pending, |rows| {
                    Ok(rows.last().map(|o| o.seq) == last)
                })?
            {
                return written
                    .pop()
                    .ok_or_else(|| anyhow::anyhow!("missing scan receipt"));
            }
        }
        anyhow::bail!("observation log changed while recording remote scan")
    }

    /// Append a receipt through the same observation path the engine uses, so
    /// a notebook step's verdict shows in `history` and the next snapshot. The
    /// append is the caller's to report on failure, never silently swallowed.
    pub fn append_receipt(
        &self,
        source: &str,
        subject: impl Into<String>,
    ) -> anyhow::Result<physis_kernel::Observation> {
        physis_store::append_observation(
            &self.paths,
            physis_kernel::Observation::new(source, subject.into()),
        )
    }

    /// Airlock: release a restricted object for wider use. Append-only: the
    /// original (restricted) observation stays in the log; a new observation
    /// records the release with actor + reason + the target class. The
    /// entity's effective class becomes the most permissive released class.
    /// Refuses when the object id is not present in the world.
    pub fn release_object(
        &self,
        id: &str,
        reason: &str,
        target_class: &str,
    ) -> anyhow::Result<physis_kernel::Observation> {
        if !self.snap.entities.contains_key(id) {
            anyhow::bail!("unknown object: {id}");
        }
        let obs = physis_kernel::Observation::new("physis", id)
            .with_body(format!("released: {reason}"))
            .prop("kind", "release")
            .prop("class", target_class)
            .prop("released", "true")
            .prop("released_from", "restricted")
            .prop("reason", reason)
            .prop("actor", "operator");
        physis_store::append_observation(&self.paths, obs)
    }

    /// Record a validated assertion in the same observation log as the world.
    pub fn record_claim(&self, claim: &physis_interface::Claim) -> anyhow::Result<u64> {
        physis_interface::record(&self.tree, claim)
    }

    /// Declared properties no producer supplied, per kind.
    ///
    /// The observation-to-kind mapping is stated by the producer in
    /// `props["kind"]`; guessing it from the subject string would make the
    /// check depend on naming conventions instead of a declaration.
    pub fn prop_gaps(&self) -> Vec<physis_ontology::PropGap> {
        let mut produced: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            std::collections::BTreeMap::new();
        let mut records: std::collections::BTreeMap<
            String,
            Vec<std::collections::BTreeSet<String>>,
        > = std::collections::BTreeMap::new();
        for observation in &self.snap.observations {
            let Some(kind) = observation.get("kind") else {
                continue;
            };
            let supplied: std::collections::BTreeSet<String> = observation
                .props
                .keys()
                .filter(|key| key.as_str() != "kind")
                .cloned()
                .collect();
            produced
                .entry(kind.to_string())
                .or_default()
                .extend(supplied.iter().cloned());
            records.entry(kind.to_string()).or_default().push(supplied);
        }
        let (ontology, _) = physis_ontology::Ontology::load_reporting(
            self.tree.join(".physis").join("ontology.json"),
        );
        let mut gaps = ontology.prop_gaps(&produced);
        // The aggregate above says "somebody supplies it"; this says whether
        // every record does. Merged so a surface prints one list.
        for partial in ontology.prop_instance_gaps(&records) {
            match gaps.iter_mut().find(|gap| gap.kind == partial.kind) {
                Some(gap) => gap.partial = partial.partial,
                None => gaps.push(partial),
            }
        }
        gaps
    }

    /// Declared fingerprints that no longer match the file they name.
    ///
    /// A `file`-kind observation carries `props.fingerprint` (the fnv-1a hash
    /// of the bytes at scan time) and `props.path`. Nothing verified that pair
    /// against the disk, so a file edited after observation left a record that
    /// claimed a hash the world no longer holds — invisible to
    /// `ontology-check`, which is the silent gap the props surface exists to
    /// close.
    ///
    /// Only records that carry a fingerprint are checked: files over the scan
    /// read cap are size-only by design and are skipped rather than flagged.
    /// A record whose path escapes the tree is reported, never followed — the
    /// path comes from the log, so it is caller-influenced data.
    pub fn stale_fingerprints(&self) -> Vec<StaleFingerprint> {
        let root = self
            .tree
            .canonicalize()
            .unwrap_or_else(|_| self.tree.clone());
        let mut out = Vec::new();
        for observation in &self.snap.observations {
            if observation.get("kind") != Some("file") {
                continue;
            }
            let Some(declared) = observation.get("fingerprint") else {
                continue;
            };
            let Some(rel) = observation.get("path") else {
                continue;
            };
            let path = root.join(rel);
            // Confine before reading: a log-supplied path that resolves
            // outside the tree is a finding, not a filesystem read.
            let resolved = match path.canonicalize() {
                Ok(p) => p,
                Err(_) => {
                    out.push(StaleFingerprint {
                        subject: observation.subject.clone(),
                        declared: declared.to_string(),
                        actual: None,
                        seq: observation.seq,
                    });
                    continue;
                }
            };
            if !resolved.starts_with(&root) {
                out.push(StaleFingerprint {
                    subject: observation.subject.clone(),
                    declared: declared.to_string(),
                    actual: None,
                    seq: observation.seq,
                });
                continue;
            }
            let Ok(bytes) = std::fs::read(&resolved) else {
                out.push(StaleFingerprint {
                    subject: observation.subject.clone(),
                    declared: declared.to_string(),
                    actual: None,
                    seq: observation.seq,
                });
                continue;
            };
            let actual = physis_discover::content_fingerprint(&bytes);
            if actual != declared {
                out.push(StaleFingerprint {
                    subject: observation.subject.clone(),
                    declared: declared.to_string(),
                    actual: Some(actual),
                    seq: observation.seq,
                });
            }
        }
        out
    }

    /// Remembered outcomes (`note:` observations), newest first.
    ///
    /// `query` is a case-insensitive substring over the note text. With
    /// `verify`, every repo path the note cites is checked against the world
    /// and the lost ones are returned in `stale` — a citation check, not a
    /// proof. Shared by `physis memory` and the MCP `physis.recall` tool so
    /// the two surfaces cannot disagree.
    pub fn recall(
        &self,
        query: &str,
        limit: usize,
        verify: bool,
        max_age_days: Option<u64>,
        semantic: bool,
    ) -> Vec<RecallRow> {
        self.recall_scoped(query, limit, verify, max_age_days, semantic, false)
            .rows
    }

    /// [`Runtime::recall`] with the revision fold made explicit.
    ///
    /// A note that names a predecessor in `supersedes` does not overwrite it:
    /// the log stays append-only. The default view is the *current* fold — a
    /// note with a successor is history and is withheld. `include_superseded`
    /// returns the full lineage instead. Two successors of one predecessor are
    /// both current and both carry `conflicts_with`; this fold never resolves
    /// that by recency.
    #[allow(clippy::too_many_arguments)]
    pub fn recall_scoped(
        &self,
        query: &str,
        limit: usize,
        verify: bool,
        max_age_days: Option<u64>,
        semantic: bool,
        include_superseded: bool,
    ) -> RecallPage {
        self.recall_page(&RecallSpec {
            query: query.to_string(),
            limit,
            verify,
            max_age_days,
            semantic,
            include_superseded,
            as_of: None,
        })
    }

    /// The same fold with an optional transaction-time cut.
    ///
    /// `as_of` is an observation sequence: rows written after it are invisible,
    /// including successor pointers, so the predecessor is current again at
    /// that cut. It answers "what did recall return then", not "what was true
    /// then" — validity lives on relations, not on notes.
    pub fn recall_page(&self, spec: &RecallSpec) -> RecallPage {
        let needle = spec.query.to_lowercase();
        let terms: Vec<String> = needle
            .split_whitespace()
            .filter(|t| t.len() > 1)
            .map(str::to_string)
            .collect();
        let now = chrono::Utc::now();
        let head_seq = self
            .snap
            .observations
            .iter()
            .map(|o| o.seq)
            .max()
            .unwrap_or(0);
        // Semantic mode ranks every note by embedding similarity, including
        // notes that share no word with the query — that is the point. It is
        // opt-in and refused upstream when the selected embedder is not
        // semantic (`random-projection` is a lexical hasher by contract).
        let semantic = spec.semantic && self.embedder.semantic;
        let query_vec = if semantic && !spec.query.trim().is_empty() {
            Some(self.embedder.embedder.embed(&spec.query))
        } else {
            None
        };
        // The revision fold is over the whole note log, not the query result:
        // a successor can be matched by a different query than its predecessor.
        let notes: Vec<&physis_kernel::Observation> = self
            .snap
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("note:"))
            .filter(|o| spec.as_of.map(|cut| o.seq <= cut).unwrap_or(true))
            .collect();
        let note_seqs: std::collections::HashSet<u64> = notes.iter().map(|o| o.seq).collect();
        // Retirement and purge are control observations, not rewrites: the
        // latest control event per target wins and every event stays in the
        // log. `as_of` hides control events written after the cut, so a note
        // retired later is current again at an earlier cut.
        let mut retired: HashMap<u64, u64> = HashMap::new();
        let mut purged: HashMap<u64, u64> = HashMap::new();
        for o in self.snap.observations.iter() {
            if spec.as_of.map(|cut| o.seq <= cut).unwrap_or(true) {
                if let Some(t) = memory_control_target(&o.subject, "memory-retire:") {
                    if note_seqs.contains(&t) {
                        let e = retired.entry(t).or_insert(0);
                        *e = (*e).max(o.seq);
                    }
                } else if let Some(t) = memory_control_target(&o.subject, "memory-purge:") {
                    if note_seqs.contains(&t) {
                        let e = purged.entry(t).or_insert(0);
                        *e = (*e).max(o.seq);
                    }
                }
            }
        }
        let mut successors: HashMap<u64, Vec<u64>> = HashMap::new();
        for o in &notes {
            if let Some(prev) = note_supersedes(o) {
                if prev != o.seq && note_seqs.contains(&prev) {
                    successors.entry(prev).or_default().push(o.seq);
                }
            }
        }
        for seqs in successors.values_mut() {
            seqs.sort_unstable();
        }
        let mut ranked: Vec<(f32, RecallRow)> = notes
            .into_iter()
            .filter_map(|o| {
                let body = o.body.to_lowercase();
                let score = if let Some(qv) = &query_vec {
                    physis_projection::embed::cosine(qv, &self.embedder.embedder.embed(&o.body))
                } else {
                    let mut lexical = 0usize;
                    if !needle.is_empty() {
                        // The whole phrase is stronger evidence than one term;
                        // each matching term adds one. A note with no match is
                        // dropped, so ranking never invents recall.
                        if body.contains(&needle) {
                            lexical += 10;
                        }
                        lexical += terms.iter().filter(|t| body.contains(t.as_str())).count();
                        if lexical == 0 {
                            return None;
                        }
                    }
                    lexical as f32
                };
                let rest = o.subject.trim_start_matches("note:");
                let (actor, outcome) = rest.split_once(':').unwrap_or((rest, ""));
                let stale = if spec.verify {
                    cited_paths(&o.body)
                        .into_iter()
                        .filter(|p| !self.world_cites(p))
                        .map(str::to_string)
                        .collect()
                } else {
                    Vec::new()
                };
                let age_days = now.signed_duration_since(o.at).num_days().max(0) as u64;
                let supersedes = note_supersedes(o).filter(|p| note_seqs.contains(p));
                let superseded_by = successors.get(&o.seq).cloned().unwrap_or_default();
                let conflicts_with = supersedes
                    .and_then(|prev| successors.get(&prev))
                    .map(|v| {
                        v.iter()
                            .copied()
                            .filter(|s| *s != o.seq)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Some((
                    score,
                    RecallRow {
                        seq: o.seq,
                        at: o.at.to_rfc3339(),
                        actor: actor.to_string(),
                        outcome: outcome.to_string(),
                        text: o.body.clone(),
                        age_days,
                        stale,
                        supersedes,
                        superseded_by,
                        conflicts_with,
                    },
                ))
            })
            .collect();
        if let Some(max_age) = spec.max_age_days {
            ranked.retain(|(_, row)| row.age_days <= max_age);
        }
        let purged_hidden = {
            // A purge is administrative and hides the note from every recall
            // read, including history; the observation bytes remain.
            let before = ranked.len();
            ranked.retain(|(_, row)| !purged.contains_key(&row.seq));
            before - ranked.len()
        };
        let mut superseded_hidden = 0;
        let mut retired_hidden = 0;
        if !spec.include_superseded {
            let before = ranked.len();
            ranked.retain(|(_, row)| row.superseded_by.is_empty());
            superseded_hidden = before - ranked.len();
            // A retired note is history, so `history` recall still returns it.
            let before = ranked.len();
            ranked.retain(|(_, row)| !retired.contains_key(&row.seq));
            retired_hidden = before - ranked.len();
        }
        // Deterministic: score first, recency (later seq) as the tie-break.
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.seq.cmp(&a.1.seq))
        });
        let rows: Vec<RecallRow> = ranked
            .into_iter()
            .map(|(_, row)| row)
            .take(spec.limit)
            .collect();
        let conflicted_rows = rows
            .iter()
            .filter(|row| !row.conflicts_with.is_empty())
            .count();
        RecallPage {
            rows,
            superseded_hidden,
            retired_hidden,
            purged_hidden,
            conflicted_rows,
            as_of: spec.as_of,
            head_seq,
        }
    }

    /// Candidate conflicts between remembered notes: deterministic signals,
    /// report-only. Notes in one revision chain are skipped (a revision is not
    /// a conflict); see [`note_conflicts`] for the exact heuristics.
    pub fn note_conflicts(&self, limit: usize) -> note_conflicts::NoteConflictReport {
        let observations: Vec<&physis_kernel::Observation> = self
            .snap
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("note:"))
            .collect();
        let notes: Vec<(u64, &str)> = observations
            .iter()
            .map(|o| (o.seq, o.body.as_str()))
            .collect();
        let mut lineage = HashMap::new();
        for o in &observations {
            if let Some(prev) = note_supersedes(o) {
                lineage.insert(o.seq, prev);
            }
        }
        note_conflicts::detect_note_conflicts(&notes, &lineage, limit)
    }

    /// Whether the embedder selected for this runtime can answer semantic
    /// recall. `random-projection` is a lexical hasher by contract and says so.
    pub fn semantic_recall_available(&self) -> bool {
        self.embedder.semantic
    }

    /// Embedder label, for honest messages when semantic mode is refused.
    pub fn embedder_label(&self) -> &'static str {
        self.embedder.label
    }

    /// The input from a remembered note that a person can turn into a claims
    /// file: the raw subject, the verbatim text, and the repo paths the note
    /// cites (the same extraction `memory --verify` uses for `stale`, so the
    /// two surfaces cannot disagree). This is a **draft**, not a claim: no
    /// predicate or target is invented here — every verdict still goes through
    /// the gate the person runs afterwards.
    pub fn note_draft(&self, seq: u64) -> Option<NoteDraft> {
        let o = self.snap.observations.iter().find(|o| o.seq == seq)?;
        if !o.subject.starts_with("note:") {
            return None;
        }
        Some(NoteDraft {
            seq,
            subject: o.subject.to_string(),
            body: o.body.to_string(),
            cited: cited_paths(&o.body)
                .into_iter()
                .map(str::to_string)
                .collect(),
        })
    }

    /// True when the operator chose the backend explicitly (`PHYSIS_EMBEDDER`).
    /// An auto-selected backend (encoder on by default) feeds memory ranking
    /// only: handing the world-sized candidate set to packet compilation on
    /// every request is not a default worth paying — `physis context` and the
    /// HUD stay offline until the backend is named.
    fn embedder_explicit() -> bool {
        Self::embedder_explicit_in(&physis_config::env::system())
    }

    fn embedder_explicit_in(env: &impl physis_config::env::Env) -> bool {
        env.get("PHYSIS_EMBEDDER").is_some()
    }

    /// The embedder packet compilation/search may use: semantic, but only when
    /// explicitly chosen (see [`Self::embedder_explicit`]). Recall does not go
    /// through here — it keeps the auto-selected leg.
    ///
    /// Public for the GUI's as-of search, which builds its own
    /// SearchService over the as-of snapshot (magic track M3) and needs the
    /// same embedder leg the now-search uses.
    pub fn compile_embedder(&self) -> Option<&dyn physis_projection::Embed> {
        (self.embedder.semantic && Self::embedder_explicit())
            .then(|| self.embedder.embedder.as_ref())
    }
    fn world_cites(&self, path: &str) -> bool {
        let file = format!("file:{path}");
        if self.snap.entities.contains_key(&file) {
            return true;
        }
        self.snap.entities.keys().any(|id| {
            id.strip_prefix("symbol:")
                .is_some_and(|rest| rest.starts_with(path))
        })
    }

    /// Canonical write path for a file object. Shared by every surface
    /// (HUD/CLI/MCP); no surface writes around it.
    pub fn write_object(&self, id: &str, content: &str) -> anyhow::Result<WriteReceipt> {
        self.write_object_checked(id, content, None)
    }

    /// The optimistic-concurrency token of a file object right now: the Act
    /// fingerprint `write_object_checked` would compare an `expected_hash`
    /// against. Same preview, so the read value and the guarded value cannot
    /// drift. `None` means the file does not exist (the write guard calls that
    /// state `absent`), never an error dressed as a hash.
    pub fn file_hash(&self, id: &str) -> anyhow::Result<Option<String>> {
        let rel = id
            .strip_prefix("file:")
            .ok_or_else(|| anyhow::anyhow!("file_hash needs a `file:<rel>` id, got `{id}`"))?;
        let engine = physis_act::ActEngine::new(&self.tree);
        let preview = engine.preview(&physis_act::Op::WriteFile {
            path: rel.to_string(),
            content: String::new(),
        })?;
        Ok(preview
            .entries
            .first()
            .and_then(|entry| entry.fingerprint.clone()))
    }

    /// `write_object` with an optimistic-concurrency token (HALF_WIRED row 2,
    /// planner candidate C2): `expected_hash` absent means today's behaviour
    /// byte-identical; present means the write refuses unless the file is
    /// still at the hash the caller saw. The hash is the Act fingerprint of
    /// the current content — the same value a refusal reports, so a
    /// two-step caller can recover without a new read surface.
    pub fn write_object_checked(
        &self,
        id: &str,
        content: &str,
        expected_hash: Option<&str>,
    ) -> anyhow::Result<WriteReceipt> {
        let rel = id
            .strip_prefix("file:")
            .ok_or_else(|| anyhow::anyhow!("write_object needs a `file:<rel>` id, got `{id}`"))?;
        let path = Path::new(rel);
        if path.components().any(|component| {
            matches!(component, std::path::Component::Normal(name)
                if name == ".physis-next" || name == ".physis-act")
        }) {
            anyhow::bail!("private Physis state path is reserved: {rel}");
        }
        let target = self.tree.join(rel);
        let parent = target
            .parent()
            .ok_or_else(|| anyhow::anyhow!("write target has no parent: {rel}"))?;
        let parent_meta = std::fs::metadata(parent)
            .with_context(|| format!("write target parent is unavailable: {rel}"))?;
        if !parent_meta.is_dir() {
            anyhow::bail!("write target parent is not a directory: {rel}");
        }
        let canonical_parent = parent.canonicalize()?;
        if !canonical_parent.starts_with(&self.tree) {
            anyhow::bail!("path escape refused (symlink): {rel}");
        }
        let engine = physis_act::ActEngine::new(&self.tree);
        let op = physis_act::Op::WriteFile {
            path: rel.to_string(),
            content: content.to_string(),
        };
        // Inspect through Act before opening the target. This refuses symlink
        // targets and binds execution to the inspected file identity.
        let preview = engine.preview(&op)?;
        if let Some(want) = expected_hash {
            let seen = preview.entries.first().and_then(|e| e.fingerprint.clone());
            if seen.as_deref() != Some(want) {
                // Typed refusal, no write: the caller names the hash it saw,
                // the mismatch names the hash the file is actually at, and a
                // two-step caller retries with that. Absence is its own case,
                // never reported as an empty hash.
                let seen = seen.unwrap_or_else(|| "absent".to_string());
                return Err(hash_mismatch(rel, &seen, want));
            }
        }
        if !preview.ok() {
            let blockers = preview.blockers.join("; ");
            // A refusal that leaves no record is the one action the log cannot
            // reconstruct afterwards. Best effort: the refusal still stands if
            // the append fails.
            let _ = physis_store::append_observation(
                &self.paths,
                physis_kernel::Observation::new("world", format!("write-refused|{rel}"))
                    .with_body(format!("blockers:{blockers}"))
                    .by("write_object"),
            );
            anyhow::bail!("write refused: {blockers}");
        }
        let old = if preview.entries.first().is_some_and(|entry| entry.exists) {
            std::fs::read_to_string(&target)
                .with_context(|| format!("cannot read existing write target {rel}"))?
        } else {
            String::new()
        };
        let old_syms = sym_lines(&old);
        let new_syms = sym_lines(content);
        // The canonical write is requested by a CLI caller; actor attribution
        // arrives via --actor/PHYSIS_ACTOR at the act layer, not here.
        let receipt = engine
            .execute_preview(&preview, false, None)
            .map_err(|error| {
                let detail = error.to_string();
                if detail.contains("action may remain because rollback failed") {
                    anyhow::anyhow!("PARTIAL: write action may have changed the file: {detail}")
                } else {
                    anyhow::anyhow!("write action failed: {detail}")
                }
            })?;
        let action_id = receipt.transaction.id.clone();
        if !receipt.verified {
            anyhow::bail!("PARTIAL: action {action_id} wrote the file but verification failed");
        }
        let bytes = content.len();
        let write_observation = match physis_store::append_observation(
            &self.paths,
            physis_kernel::Observation::new("world", format!("write|{rel}"))
                .with_body(format!("bytes:{bytes} action_id:{action_id}"))
                // The body stays unchanged for existing readers; these are the
                // same facts in a form a consumer can check instead of parse.
                .prop("kind", "file")
                .prop("path", rel)
                .prop("bytes", bytes.to_string())
                .prop("action_id", &action_id)
                .by("write_object"),
        ) {
            Ok(obs) => obs,
            Err(error) => anyhow::bail!(
                "PARTIAL: action {action_id} wrote the file but write observation failed: {error}"
            ),
        };
        // The causal record, not just the fact of writing: `physis why <file>`
        // walks these events, and without one every action Physis performs
        // leaves the file with no recorded producer.
        let event = physis_store::commit_event(
            "agent:physis.write_object",
            &format!("action {action_id}"),
            physis_kernel::Delta {
                base_revision: None,
                mutations: vec![
                    physis_kernel::delta::Mutation::FactAdded {
                        fact: physis_kernel::Fact {
                            subject: physis_kernel::ids::EntityId::new("file", rel),
                            predicate: "CHANGED".to_string(),
                            object: format!("action:{action_id}"),
                            confidence: physis_kernel::Fact::confidence_from(
                                &[write_observation.seq],
                                Some("write_object"),
                                None,
                            ),
                            derived_from: vec![write_observation.seq],
                            method: Some("write_object".to_string()),
                        },
                    },
                    // What the file now contains, in the same fingerprint
                    // discovery records when it re-reads it. Without it `why`
                    // cannot tell a write that produced the current bytes from
                    // one an external edit later overwrote.
                    physis_kernel::delta::Mutation::FactAdded {
                        fact: physis_kernel::Fact {
                            subject: physis_kernel::ids::EntityId::new("file", rel),
                            predicate: "CONTENT".to_string(),
                            object: physis_discover::content_fingerprint(content.as_bytes()),
                            confidence: physis_kernel::Fact::confidence_from(
                                &[write_observation.seq],
                                Some("write_object"),
                                None,
                            ),
                            derived_from: vec![write_observation.seq],
                            method: Some("write_object".to_string()),
                        },
                    },
                ],
            },
            vec![write_observation.seq],
        );
        if let Err(error) = physis_store::append_event(&self.paths, event) {
            anyhow::bail!(
                "PARTIAL: action {action_id} wrote the file but its causal event could not be recorded: {error}"
            );
        }
        // Re-observe: the change becomes new observations in the same log.
        // The walk budget is sized to the tree this snapshot already knows —
        // the file count it recorded, plus slack for the write and any
        // concurrent additions — NOT the default cap. A repo that has grown
        // past 4000 files would otherwise truncate the post-write scan, and
        // a truncated scan cannot verify full coverage, so every write
        // would refuse (found live: demo-native-loop on a 4000+ file repo).
        // Truncation still refuses: the budget is bigger, the rule is
        // unchanged.
        let discover_cfg = DiscoverConfig {
            max_files: self
                .discovered_files
                .saturating_add(256)
                .max(DiscoverConfig::default().max_files),
            excludes: self.scan_excludes.clone(),
            ..DiscoverConfig::default()
        };
        let (rt, found) = Runtime::observe(&self.tree, &discover_cfg).map_err(|error| {
            anyhow::anyhow!(
                "PARTIAL: action {action_id} wrote the file but re-observe failed: {error}"
            )
        })?;
        let expected_fs_body = if bytes as u64 <= discover_cfg.max_bytes_per_file {
            format!(
                "bytes:{bytes} {}",
                physis_discover::content_fingerprint(content.as_bytes())
            )
        } else {
            // Discovery records size only above its content-read cap.
            format!("bytes:{bytes}")
        };
        if found.truncated {
            anyhow::bail!(
                "PARTIAL: action {action_id} wrote the file, but post-write discovery was truncated before full coverage (snapshot saw {} files, scan covered {} with {} excludes)",
                self.discovered_files,
                found.files,
                self.scan_excludes.len()
            );
        }
        if !found.observations.iter().any(|observation| {
            observation.source.0 == "fs"
                && observation.subject == format!("file:{rel}")
                && observation.body == expected_fs_body
        }) {
            anyhow::bail!(
                "PARTIAL: action {action_id} wrote the file, but post-write discovery did not verify file:{rel}"
            );
        }
        let added: Vec<String> = new_syms.difference(&old_syms).take(30).cloned().collect();
        let removed: Vec<String> = old_syms.difference(&new_syms).take(30).cloned().collect();
        let observations_added = rt
            .snap
            .observations
            .len()
            .saturating_sub(self.snap.observations.len());
        Ok(WriteReceipt {
            id: id.to_string(),
            action_id: Some(action_id),
            bytes_written: bytes,
            added_symbols: added,
            removed_symbols: removed,
            observations_added,
            new_revision: rt.snap.revision.clone(),
        })
    }

    /// Write one symbol's bytes, not the whole file.
    ///
    /// The id is a symbol id (`symbol:<rel>::<name>`, the same addressing the
    /// graph and the editor outline use). The symbol's byte range is located
    /// in the live file, exactly those bytes are replaced, and the result goes
    /// through [`Runtime::write_object`] — so the atomic write, the re-observe,
    /// the observation and the receipt are the same ones a file write produces.
    /// No surface writes around the canonical path; this is that path, with a
    /// narrower target.
    ///
    /// The bytes before and after the symbol are provably untouched: the span
    /// is exact, and only its range is replaced.
    ///
    /// Refuses, without writing anything, when:
    /// - the id is not a symbol id,
    /// - the file cannot be parsed, so no byte range can be trusted,
    /// - the symbol is not defined in that file,
    /// - the symbol is defined more than once (ambiguous: refuse, never pick),
    /// - the path escapes the tree.
    pub fn write_symbol(&self, id: &str, content: &str) -> anyhow::Result<WriteReceipt> {
        self.write_symbol_checked(id, content, None)
    }

    /// `write_symbol` with the whole-file optimistic-concurrency token. A
    /// symbol id names a byte range *inside* a file, so the token is the
    /// file's ([`Self::file_hash`]) and a stale one refuses before the splice,
    /// leaving the file byte-identical. The check-then-splice window is the
    /// same one `write_object_checked` has; this does not make the pair atomic.
    pub fn write_symbol_checked(
        &self,
        id: &str,
        content: &str,
        expected_hash: Option<&str>,
    ) -> anyhow::Result<WriteReceipt> {
        let (rel, name) = split_symbol_id(id)?;
        if rel.contains("..") {
            anyhow::bail!("path escape refused: {rel}");
        }
        if let Some(want) = expected_hash {
            let seen = self
                .file_hash(&format!("file:{rel}"))?
                .unwrap_or_else(|| "absent".to_string());
            if seen != want {
                return Err(hash_mismatch(rel, &seen, want));
            }
        }
        let target = self.tree.join(rel);
        let old = std::fs::read_to_string(&target)?;
        let span = physis_discover::symbol_span(rel, &old, name).ok_or_else(|| {
            anyhow::anyhow!("symbol `{name}` not locatable in `{rel}` (no exact byte range)")
        })?;
        // The span must be inside the file and must not be empty: an empty or
        // out-of-range span would splice the file into nonsense.
        if span.start >= span.end || span.end > old.len() {
            anyhow::bail!("symbol `{name}` span is out of range in `{rel}`");
        }
        let mut new = String::with_capacity(old.len() + content.len());
        new.push_str(&old[..span.start]);
        new.push_str(content);
        new.push_str(&old[span.end..]);
        self.write_object(&format!("file:{rel}"), &new)
    }

    /// Ingest the result of a bounded agent delegation into the same world.
    ///
    /// Ground truth comes from a post-action re-observe, not from trusting the
    /// delegate's prose. The delegate output is retained as evidence; changed
    /// file objects are derived from fresh filesystem observations and
    /// materialised as one queryable delta object.
    pub fn ingest_delegate_result(
        &self,
        adapter: &str,
        output_items: &[String],
    ) -> anyhow::Result<(Self, DelegateDeltaReceipt)> {
        // Without the state the delegate acted on, no transition is recorded:
        // a transition without a state is a claim, not evidence.
        self.ingest_delegate_result_in(adapter, output_items, "")
    }

    /// Ingest a delegate result and record the **verified transition**.
    ///
    /// `state_before` is the state the delegate acted on (the task text). When
    /// the delegate passed and that state is known, the run is written twice:
    /// a `transition:<action>` observation (the transition cache can reuse a
    /// past success) and a **quarantined** `compiled-rule:<pattern>`
    /// observation (`validated: false` — it cannot fire until someone
    /// activates it explicitly).
    pub fn ingest_delegate_result_in(
        &self,
        adapter: &str,
        output_items: &[String],
        state_before: &str,
    ) -> anyhow::Result<(Self, DelegateDeltaReceipt)> {
        let before_observations = self.snap.observations.len();

        // First absorb actual filesystem changes caused by the delegate.
        // Same budget sizing as write_object: the walk must cover the tree
        // the snapshot saw, or a grown repo truncates the verification scan
        // and every symbol write refuses.
        let write_cfg = DiscoverConfig {
            max_files: self
                .discovered_files
                .saturating_add(256)
                .max(DiscoverConfig::default().max_files),
            excludes: self.scan_excludes.clone(),
            ..DiscoverConfig::default()
        };
        let (observed, _) = Runtime::observe(&self.tree, &write_cfg)?;

        let mut changed_files = std::collections::BTreeSet::new();
        let mut removed_files = std::collections::BTreeSet::new();
        for o in observed.snap.observations.iter().skip(before_observations) {
            if o.source.0 != "fs" {
                continue;
            }
            if let Some(rel) = o.subject.strip_prefix("removed:file:") {
                removed_files.insert(format!("file:{rel}"));
            } else if o.subject.starts_with("file:") {
                changed_files.insert(o.subject.clone());
            }
        }
        let changed_files: Vec<String> = changed_files.into_iter().collect();
        let removed_files: Vec<String> = removed_files.into_iter().collect();

        let status = output_items
            .iter()
            .find_map(|line| line.strip_prefix("status:").map(str::trim))
            .unwrap_or("unknown")
            .to_string();

        let delta_id = format!("delegate:{adapter}:{before_observations}");
        let evidence_body = serde_json::json!({
            "adapter": adapter,
            "status": status,
            "changed_files": changed_files,
            "removed_files": removed_files,
            "output": output_items.iter().take(12).cloned().collect::<Vec<_>>(),
        })
        .to_string();

        let delta_observation = physis_store::append_observation(
            &observed.paths,
            physis_kernel::Observation::new("delegate", format!("delta:{delta_id}"))
                .with_body(evidence_body)
                .by(format!("agent:{adapter}")),
        )?;

        // Crystallise the delegate outcome as a hypothesis claim in the world:
        // the delegate's reported status + file deltas become an inspectable
        // observation (source: "hypothesis") that the HUD surfaces in its history.
        physis_store::append_observation(
            &observed.paths,
            physis_kernel::Observation::new("hypothesis", format!("hypothesis:{delta_id}"))
                .with_body(format!(
                    "delegate '{}' {}: {} changed, {} removed",
                    adapter,
                    status,
                    changed_files.len(),
                    removed_files.len()
                ))
                .by(format!("agent:{adapter}")),
        )?;

        // S18: a delegate that passed its checks is a verified transition.
        let status_ok = matches!(
            status.as_str(),
            "ok" | "done" | "success" | "passed" | "pass"
        );
        if status_ok && !state_before.trim().is_empty() {
            let action = output_items
                .iter()
                .find_map(|l| l.strip_prefix("command: "))
                .map(|c| c.trim().to_string())
                .unwrap_or_else(|| format!("delegate/{adapter}"));
            let transition_body = serde_json::json!({
                "state_before": state_before,
                "outcome": "success",
                "action": action,
                "adapter": adapter,
                "changed_files": changed_files.len(),
            })
            .to_string();
            let transition = physis_store::append_observation(
                &observed.paths,
                physis_kernel::Observation::new("delegate", format!("transition:{action}"))
                    .with_body(transition_body)
                    .by(format!("agent:{adapter}")),
            )?;
            // The quarantined rule: same pattern, the action as the candidate,
            // `validated: false`. It cannot fire until an operator (or a
            // measured gate) activates it — never automatically.
            let rule = physis_cognition::CompiledRule {
                rule: physis_cognition::Rule {
                    pattern: state_before.to_string(),
                    candidate_id: action.clone(),
                    confidence: 1.0,
                },
                sources: vec![delta_id.clone()],
                created_at: transition.at.to_rfc3339(),
                validated: false,
                replays: 0,
                successes: 0,
                saved_ms: 0,
            };
            physis_store::append_observation(
                &observed.paths,
                physis_kernel::Observation::new(
                    "delegate",
                    format!("compiled-rule:{}", state_before),
                )
                .with_body(serde_json::to_string(&rule).unwrap_or_default())
                .by(format!("agent:{adapter}")),
            )?;
        }

        // Advance the event/revision log only for a real world mutation.
        if !changed_files.is_empty() || !removed_files.is_empty() {
            let mutations = changed_files
                .iter()
                .map(|file_id| ("changed", file_id))
                .chain(removed_files.iter().map(|file_id| ("removed", file_id)))
                .map(|(predicate, file_id)| physis_kernel::Mutation::FactAdded {
                    fact: physis_kernel::Fact {
                        subject: physis_kernel::ids::EntityId::new("delta", &delta_id),
                        predicate: predicate.into(),
                        object: file_id.clone(),
                        confidence: physis_kernel::Fact::confidence_from(
                            &[delta_observation.seq],
                            Some("post-delegate re-observe"),
                            None,
                        ),
                        derived_from: vec![delta_observation.seq],
                        method: Some("post-delegate re-observe".into()),
                    },
                })
                .collect();

            let delta = physis_kernel::Delta {
                base_revision: observed
                    .snap
                    .revision
                    .clone()
                    .map(physis_kernel::event::RevisionId),
                mutations,
            };
            let event = physis_store::commit_event(
                &format!("agent:{adapter}"),
                "delegate result ingested",
                delta,
                vec![delta_observation.seq],
            );
            physis_store::append_event(&observed.paths, event)?;
        }

        let mut rt = Runtime::load(&self.tree)?;
        // The warm-session cache belongs to the session, not to one snapshot:
        // a delegate run must not silently drop it.
        rt.context_cache = Arc::clone(&self.context_cache);
        let receipt = DelegateDeltaReceipt {
            delta_id,
            adapter: adapter.to_string(),
            status,
            changed_files,
            removed_files,
            observations_added: rt
                .snap
                .observations
                .len()
                .saturating_sub(before_observations),
            new_revision: rt.snap.revision.clone(),
        };
        Ok((rt, receipt))
    }

    /// Load stored observations + derive the snapshot.
    /// Cheap tree fingerprint for change detection: bounded walk counting
    /// files and folding (path, size, mtime) into a hash. Same tree = same
    /// fingerprint; a changed, added or removed file moves it. Used by the
    /// S13 watcher so a re-observe only happens when something actually
    /// moved. Skips the same directories discovery skips.
    pub fn tree_fingerprint(tree: &Path) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut count = 0usize;
        for entry in walkdir::WalkDir::new(tree)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                if physis_discover::is_build_output_dir(e.path()) {
                    return false;
                }
                !matches!(
                    e.file_name().to_string_lossy().as_ref(),
                    ".git"
                        | ".target"
                        | "node_modules"
                        | ".venv"
                        | "dist"
                        | "build"
                        | ".physis-next"
                        | "worktrees"
                )
            })
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            count += 1;
            if count > 4000 {
                break;
            } // same bound as discovery
            let rel = entry.path().strip_prefix(tree).unwrap_or(entry.path());
            rel.to_string_lossy().hash(&mut h);
            if let Ok(md) = entry.metadata() {
                md.len().hash(&mut h);
                if let Ok(mtime) = md.modified() {
                    if let Ok(d) = mtime.duration_since(std::time::UNIX_EPOCH) {
                        d.as_secs().hash(&mut h);
                    }
                }
            }
        }
        count.hash(&mut h);
        h.finish()
    }

    pub fn load(tree: &Path) -> anyhow::Result<Self> {
        Self::load_from(tree, None)
    }

    /// As [`load`](Self::load), with the store redirect decided by the
    /// caller's `Env`.
    pub fn load_with_env(tree: &Path, env: &dyn physis_config::env::Env) -> anyhow::Result<Self> {
        Self::load_from_with_env(tree, None, env)
    }

    /// Like [`Runtime::load`], but a caller that just parsed the log (a fresh
    /// `observe`) hands its observations over instead of forcing a re-read.
    /// `ready` must be the world as the log stands right now.
    pub fn load_from(
        tree: &Path,
        ready: Option<Vec<physis_kernel::Observation>>,
    ) -> anyhow::Result<Self> {
        Self::load_from_with_env(tree, ready, &physis_config::env::system())
    }

    /// [`load_from`](Self::load_from) with the store redirect decided by the
    /// caller's `Env`.
    pub fn load_from_with_env(
        tree: &Path,
        ready: Option<Vec<physis_kernel::Observation>>,
        env: &dyn physis_config::env::Env,
    ) -> anyhow::Result<Self> {
        let tree = tree.canonicalize().unwrap_or_else(|_| tree.to_path_buf());
        let paths = StorePaths::for_tree_with(&tree, env);
        let snap = snapshot_for(&tree, &paths, ready);
        // System-One config: typed intelligence knobs from `.physis/config.json`.
        // Missing file → all defaults (backwards-compatible with older stores).
        let config = physis_config::RuntimeConfig::load(Some(
            &physis_config::RuntimeConfig::path_for(&tree),
        ));
        // Resolve the local-embedder factory from config BEFORE selecting, so a
        // config-driven `sys1_backend = "embedding"` takes effect on this load.
        // Returned by value: no process-global factory is written.
        let local_factory = local_embedder_factory(&config);
        // Disk-memoized model embeddings live beside the store (content-hash
        // keyed, model-namespaced) so repeated compiles skip the network.
        let cache = paths.embed_cache();
        let embedder = physis_projection::embed::select_with_cache(
            DEFAULT_EMBED_DIM,
            Some(&cache),
            local_factory.as_ref(),
        );
        // WO-4: Tier-1/Tier-2 engines constructed once at load, not per decide.
        // Same model-path resolution as `local_embedder_factory`: explicit
        // `model_path` + `sys1_model`, else default XDG dir. Degraded engines
        // stay in `None` and the cascade skips them (honest abstain).
        #[cfg(any(feature = "embed-local", feature = "causal-local"))]
        let model_dir: Option<std::path::PathBuf> = {
            let mp = &config.model_path;
            let sm = &config.sys1_model;
            if mp.is_empty() {
                None
            } else if sm.is_empty() {
                Some(std::path::PathBuf::from(mp))
            } else {
                Some(std::path::PathBuf::from(mp).join(sm))
            }
        };
        #[cfg(feature = "embed-local")]
        let embed_engine: Option<Arc<dyn cognition::DecisionEngine>> = {
            let e = physis_cognition::embed::LocalEmbedder::new(model_dir.as_deref());
            if e.is_loaded() {
                Some(Arc::new(e))
            } else {
                None
            }
        };
        #[cfg(not(feature = "embed-local"))]
        let embed_engine: Option<Arc<dyn cognition::DecisionEngine>> = None;
        #[cfg(feature = "embed-local")]
        let embed_engine_loaded = embed_engine.is_some();
        #[cfg(not(feature = "embed-local"))]
        let embed_engine_loaded = false;
        #[cfg(feature = "causal-local")]
        let causal_engine: Option<Arc<dyn cognition::DecisionEngine>> = {
            let c = physis_cognition::CausalEngine::with_quant(
                model_dir.as_deref(),
                &config.sys1_quant,
            );
            if c.is_loaded() {
                Some(Arc::new(c))
            } else {
                None
            }
        };
        #[cfg(not(feature = "causal-local"))]
        let causal_engine: Option<Arc<dyn cognition::DecisionEngine>> = None;
        #[cfg(feature = "causal-local")]
        let causal_engine_loaded = causal_engine.is_some();
        #[cfg(not(feature = "causal-local"))]
        let causal_engine_loaded = false;
        // Tier-3 language-surface scorer (impossibLLM L2): constructed once at
        // load from the `physis llm` provider table only when
        // `lang_backend == "tiny"` and the provider resolved; absence is an
        // honest not-loaded tier (the cascade skips it). The provider table
        // itself is env-provided; the actual chat round-trip happens per
        // decision with its own timeout, never at load. Feature-gated: an
        // off-feature build never resolves a provider and stays
        // byte-identical to before (Law 19).
        #[cfg(feature = "llm")]
        let (lang_engine, lang_label): (
            Option<Arc<dyn cognition::DecisionEngine>>,
            Option<String>,
        ) = {
            if config.lang_backend == "tiny" {
                match lang::LlmScorer::from_env() {
                    Ok(scorer) if scorer.is_loaded() => {
                        // The label must be read before type erasure; the
                        // registry reports it as the role's verdict row.
                        let label = scorer.label().to_string();
                        (Some(Arc::new(scorer)), Some(label))
                    }
                    // off / unresolvable provider: the tier is absent.
                    _ => (None, None),
                }
            } else {
                (None, None)
            }
        };
        #[cfg(not(feature = "llm"))]
        let (lang_engine, lang_label): (
            Option<Arc<dyn cognition::DecisionEngine>>,
            Option<String>,
        ) = (None, None);
        #[cfg(feature = "llm")]
        let lang_engine_loaded = lang_engine.is_some();
        #[cfg(not(feature = "llm"))]
        let lang_engine_loaded = false;
        let cognition = Arc::new(Mutex::new(cognition::CognitionState::default()));

        // WO-9: seed counters from the newest `cognition-summary:<n>` observation
        // so the trend survives restart. Gated on `sys1_trace_log` (the same flag
        // that governs decision-trace persistence) — default builds never read
        // summaries, keeping behaviour byte-identical.
        if config.sys1_trace_log {
            {
                if let Some(summary) = cognition::load_latest_summary(&snap.observations) {
                    if let Ok(mut c) = cognition.lock() {
                        c.decisions = summary.decisions;
                        c.by_backend = summary.by_backend;
                        c.escalations = summary.escalations;
                        c.deterministic_ops = summary.deterministic_ops;
                        c.generated_ops = summary.generated_ops;
                        c.compiled_hits = summary.compiled_hits;
                        c.compiled_promotions = summary.compiled_promotions;
                        c.compiled_refusals = summary.compiled_refusals;
                        c.primitive_uses = summary.primitive_uses;
                        c.seeded_from_disk = true;
                    }
                }
            }
        }

        // impossibLLM L3: one role account for the surfaces.
        #[cfg(any(feature = "embed-local", feature = "causal-local"))]
        let model_dir_s = model_dir.as_ref().map(|p| p.display().to_string());
        #[cfg(not(any(feature = "embed-local", feature = "causal-local")))]
        let model_dir_s: Option<String> = None;
        let model_registry = model_roles(
            embedder.label,
            embedder.semantic,
            causal_engine_loaded,
            model_dir_s.as_deref(),
            config.lang_backend == "tiny",
            lang_label.as_deref(),
        );

        Ok(Self {
            tree,
            paths,
            snap,
            discovered_files: 0,
            scan_excludes: Vec::new(),
            embedder,
            embed_engine,
            embed_engine_loaded,
            causal_engine,
            causal_engine_loaded,
            lang_engine,
            lang_engine_loaded,
            config,
            registry: physis_registry::ModuleRegistry::discover(),
            model_registry,
            cognition,
            context_cache: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Semantic embedder status, honestly labelled: which backend was
    /// selected, whether it passed the lexically-disjoint semantic probes.
    pub fn embedder_status(&self) -> (&'static str, bool) {
        (self.embedder.label, self.embedder.semantic)
    }

    /// Live module/registry snapshot (federation shell). Owned per Runtime
    /// rather than borrowed from a process global, so two workspaces open in
    /// one process cannot observe each other's registry.
    pub fn registry(&self) -> &physis_registry::ModuleRegistry {
        &self.registry
    }

    /// Model role registry with gate verdicts (impossibLLM L3).
    pub fn model_registry(&self) -> &physis_cognition::ModelRegistry {
        &self.model_registry
    }

    /// The weight artifact a model id names: path, bytes and sha256 for a local
    /// file; `remote` with no digest for an ollama/HTTP tag. Falls back to the
    /// declared catalogue when this process did not resolve the id.
    pub fn model_artifact(&self, id: &str) -> Option<model_artifact::ModelArtifact> {
        let declared;
        let desc = match self.model_registry.get(id) {
            Some(d) => d,
            None => {
                declared = physis_cognition::ModelRegistry::declared_local_stack();
                declared.get(id)?
            }
        };
        Some(model_artifact::artifact_for_path(&desc.id, &desc.path))
    }

    pub fn engine(&self) -> QueryEngine<'_> {
        QueryEngine::new(&self.snap)
    }

    /// BM25 projection search over file/symbol bodies.
    pub fn bm25_search(&self, q: &str, limit: usize) -> Vec<physis_projection::SearchResult> {
        let idx = physis_projection::Bm25Projection::build(&self.snap);
        physis_projection::Bm25Projection::search(&idx, q, limit)
    }

    /// Unified retrieval: exact → substring → graph → BM25 (RRF fusion).
    pub fn search(&self, q: &str, limit: usize) -> Vec<physis_projection::SearchResult> {
        self.search_kinds(q, limit, &[])
    }

    /// Unified search with an optional entity-kind filter. The filter is
    /// applied after fusion so every mode (exact/substring/graph/BM25)
    /// answers from the same platform.
    pub fn search_kinds(
        &self,
        q: &str,
        limit: usize,
        kinds: &[String],
    ) -> Vec<physis_projection::SearchResult> {
        self.search_kinds_at(q, limit, kinds, None)
    }

    /// [`Self::search_kinds`] with a containment ceiling (class rank). `None`
    /// keeps the legacy unfiltered read; the HTTP surface passes the actor's
    /// rank so a classified object is withheld before ranking.
    pub fn search_kinds_at(
        &self,
        q: &str,
        limit: usize,
        kinds: &[String],
        clearance: Option<u8>,
    ) -> Vec<physis_projection::SearchResult> {
        SearchService::new(&self.snap)
            .with_embedder(self.compile_embedder())
            .search(
                &physis_search::SearchRequest::new(q)
                    .limit(limit)
                    .kinds(kinds.to_vec())
                    .clearance(clearance),
            )
    }

    /// Context compilation: candidates → selection → bounded packet with
    /// receipts. Hard budget never exceeded; every candidate carries a reason.
    /// Deterministic; offline (semantic leg absent by design until an embedder
    /// is wired).
    pub fn compile_context(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
    ) -> physis_search::CompiledContext {
        self.compile_context_with_clearance(query, budget, focus, None)
    }

    /// Like [`Self::compile_context`], but with a containment clearance level
    /// (public|internal|restricted|secret). `None` means no filtering.
    pub fn compile_context_with_clearance(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
        clearance: Option<String>,
    ) -> physis_search::CompiledContext {
        self.compile_context_clearance_ranked(query, budget, focus, clearance, false)
    }

    /// Containment plus the top-1 ranking objective, under one cache key: the
    /// ordering is part of the packet, so a ranked and an unranked compile must
    /// never share an entry.
    pub fn compile_context_clearance_ranked(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
        clearance: Option<String>,
        top1: bool,
    ) -> physis_search::CompiledContext {
        // S19: a warm session reuses the packet it built last time for the
        // same query, as long as every object it read still holds. A changed
        // dependency is a miss — and the miss says which delta invalidated
        // it, so the caller can see why the work was redone.
        let key = format!(
            "{query}|{}|{budget}|{}|{}",
            focus.unwrap_or(""),
            clearance.as_deref().unwrap_or(""),
            top1
        );
        if let Some(entry) = self.cached_packet(&key) {
            match self.deps_still_hold(&entry.deps) {
                Some(()) => {
                    let mut packet = entry.packet;
                    packet.stats.cache_hit = true;
                    packet.stats.saved_tokens = packet.stats.selected_tokens;
                    packet.stats.cache_hits += 1;
                    return packet;
                }
                None => {
                    let invalidator = self.invalidating_delta(&entry.deps);
                    let mut packet = self.compile_context_fresh_with_clearance(
                        query,
                        budget,
                        focus,
                        clearance.clone(),
                        top1,
                    );
                    packet.stats.cache_invalidated += 1;
                    packet.stats.invalidated_by = invalidator;
                    self.store_packet(key, packet.clone());
                    return packet;
                }
            }
        }
        let packet =
            self.compile_context_fresh_with_clearance(query, budget, focus, clearance, top1);
        self.store_packet(key, packet.clone());
        packet
    }

    /// Advance the persistent cache-stable prefix for `session` with the
    /// selected objects of `cc`: commits the packet lines, appends the
    /// volatile turn suffix, and returns this turn's prompt plus how much of
    /// it repeats the previous turn. State lives under the store dir. The
    /// world revision is part of the stable header, so a moved world starts a
    /// new generation instead of reusing a stale prefix.
    pub fn advance_session_prefix(
        &self,
        session: &str,
        cc: &physis_search::CompiledContext,
        now: &str,
        query: &str,
    ) -> anyhow::Result<SessionAdvance> {
        let world = self.snap.revision.as_deref().unwrap_or("unversioned");
        let pos = session_prefix::world_position(&self.snap);
        session_prefix::advance(&self.paths.root, world, &pos, session, cc, now, query)
    }

    /// Compile a packet from the snapshot, with no cache involved.
    fn compile_context_fresh_with_clearance(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
        clearance: Option<String>,
        top1: bool,
    ) -> physis_search::CompiledContext {
        let engine = self.engine();
        let cfg = physis_search::CompileConfig {
            budget,
            clearance,
            top1,
            ..Default::default()
        };
        let emb = self.compile_embedder();
        let mut cc =
            physis_search::compile_context_with(&self.snap, &engine, query, focus, &cfg, emb);
        cc.embedder_label = self.embedder.label;
        cc.embedder_semantic = self.embedder.semantic;
        cc
    }

    /// Compile a packet with the top-1 ranking objective: coverage is
    /// unchanged, and the selected block is ordered by file-level lexical
    /// relevance so the first path shown is the best lexical file.
    pub fn compile_context_ranked(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
    ) -> physis_search::CompiledContext {
        let engine = self.engine();
        let cfg = physis_search::CompileConfig {
            budget,
            top1: true,
            ..Default::default()
        };
        let emb = self
            .embedder
            .semantic
            .then(|| self.embedder.embedder.as_ref());
        let mut cc =
            physis_search::compile_context_with(&self.snap, &engine, query, focus, &cfg, emb);
        cc.embedder_label = self.embedder.label;
        cc.embedder_semantic = self.embedder.semantic;
        cc
    }

    /// The cached packet for `key`, if the session has one.
    fn cached_packet(&self, key: &str) -> Option<ContextCacheEntry> {
        let cache = self.context_cache.lock().ok()?;
        cache.iter().rev().find(|e| e.key == key).cloned()
    }

    /// Remember a packet with the fingerprints of the objects it read.
    fn store_packet(&self, key: String, packet: physis_search::CompiledContext) {
        let deps: Vec<(String, u64)> = packet
            .candidates
            .iter()
            .map(|c| {
                let seq = self
                    .snap
                    .entities
                    .get(&c.id)
                    .and_then(|e| e.evidence.iter().max().copied())
                    .unwrap_or(0);
                (c.id.clone(), seq)
            })
            .collect();
        if let Ok(mut cache) = self.context_cache.lock() {
            cache.retain(|e| e.key != key);
            cache.push(ContextCacheEntry { key, packet, deps });
            // A session keeps a handful of packets, not a history.
            if cache.len() > 8 {
                let drop = cache.len() - 8;
                cache.drain(0..drop);
            }
        }
    }

    /// `Some(())` when every dependency still holds; `None` when one moved.
    fn deps_still_hold(&self, deps: &[(String, u64)]) -> Option<()> {
        for (id, seq) in deps {
            let now = self
                .snap
                .entities
                .get(id)
                .and_then(|e| e.evidence.iter().max().copied())
                .unwrap_or(0);
            if now != *seq {
                return None;
            }
        }
        Some(())
    }

    /// The newest `delta:` observation that touched a dependency which moved.
    fn invalidating_delta(&self, deps: &[(String, u64)]) -> Option<String> {
        let mut moved: Vec<&str> = Vec::new();
        for (id, seq) in deps {
            let now = self
                .snap
                .entities
                .get(id)
                .and_then(|e| e.evidence.iter().max().copied())
                .unwrap_or(0);
            if now != *seq {
                moved.push(id.as_str());
            }
        }
        if moved.is_empty() {
            return None;
        }
        let mut found: Option<String> = None;
        for o in &self.snap.observations {
            if !o.subject.starts_with("delta:") {
                continue;
            }
            let Ok(body) = serde_json::from_str::<serde_json::Value>(o.body.trim()) else {
                continue;
            };
            let changed = body
                .get("changed_files")
                .and_then(|c| c.as_array())
                .map(|rows| {
                    rows.iter()
                        .filter_map(|r| r.as_str())
                        .collect::<Vec<&str>>()
                })
                .unwrap_or_default();
            if changed.iter().any(|f| moved.iter().any(|m| m == f)) {
                found = Some(o.subject.clone());
            }
        }
        found
    }

    /// Context compilation with the Redis-inspired pattern leg auto-run over the
    /// live event log. Repeated observations compress to CertifiedPatterns
    /// (physis-reasoning) and surface as context candidates with
    /// `Reason::PatternRepresented` so the HUD can show *why* a compressed
    /// representation entered context instead of N raw events.
    pub fn compile_context_with_patterns(
        &self,
        query: &str,
        budget: usize,
        focus: Option<&str>,
    ) -> physis_search::CompiledContext {
        let engine = self.engine();
        let cfg = physis_search::CompileConfig {
            budget,
            patterns: true,
            ..Default::default()
        };
        let emb = self.compile_embedder();
        let (events, _) = physis_store::load_events(&self.paths.events());
        let report = physis_reasoning::detect(&events, 3);
        // On-demand memory promotion: promote candidates/long-term, keep the
        // retained ones as context candidates so weak/noisy patterns decay out.
        let patterns = self.promote_patterns(report);
        let extra = physis_search::ExtraLegs {
            patterns: Some(patterns),
            cache: None,
            world: None,
        };
        let mut cc = physis_search::compile_context_with_extra(
            &self.snap, &engine, query, focus, &cfg, emb, &extra,
        );
        cc.embedder_label = self.embedder.label;
        cc.embedder_semantic = self.embedder.semantic;
        cc
    }

    /// Promote detected patterns into long-term memories; return the retained
    /// (LongTerm) CertifiedPatterns as context candidates. Weak/noisy patterns
    /// are forgotten (decay out of context) — the Agent Memory lifecycle,
    /// on-demand (no background thread). Each non-retained decision is recorded
    /// as an observation (`memory:{id}`) so decay is auditable + survives re-runs
    /// (a future compaction pass can read `memory:*` decisions to skip noise
    /// without re-scoring every historical event).
    fn promote_patterns(
        &self,
        report: physis_reasoning::PatternReport,
    ) -> Vec<physis_reasoning::CertifiedPattern> {
        use physis_reasoning::memory::{Memory, MemoryStatus};
        let mut mems: Vec<Memory> = report
            .certified
            .iter()
            .map(|p| Memory {
                id: p.id.clone(),
                entity: p.entity.clone(),
                predicate: p.predicate.clone(),
                body: p.body.clone(),
                derived_from: p.derived_from.clone(),
                recurrence: (p.derived_from.len() as f32) / (p.derived_from.len() as f32 + 2.0),
                recency: 0.9, // all from this log sweep; real clock wired from event `at`
                uniqueness: 0.7,
                relevance: 0.8,
                confidence: p.confidence,
                status: MemoryStatus::Working,
                updated_at: chrono::Utc::now(),
            })
            .collect();
        // Pattern-tuned thresholds: a certified pattern (support-gated,
        // confidence n/(n+2)) is evidence worth retaining — retain is lower than
        // the generic default so repetition survives the promotion gate.
        let th = physis_reasoning::memory::Thresholds {
            retain: 0.4,
            merge: 0.8,
            forget: 0.1,
        };
        let counts = physis_reasoning::memory::promote(&mut mems, &th);
        self.record_compaction(&mems, &counts);
        // keep only retained/merged patterns as context candidates; forgotten
        // and superseded patterns decay out of context.
        let retained: std::collections::HashSet<String> = mems
            .iter()
            .filter(|m| matches!(m.status, MemoryStatus::LongTerm | MemoryStatus::Merged))
            .map(|m| m.id.clone())
            .collect();
        report
            .certified
            .into_iter()
            .filter(|p| retained.contains(&p.id))
            .collect()
    }

    /// Background compaction record: emit one observation per non-retained
    /// memory decision so decay is auditable in the observation log and
    /// survives across observe cycles. `memory:{id}` bodies carry the decision
    /// plus strength so a future pass can short-circuit noisy patterns without
    /// re-scoring historical events.
    fn record_compaction(
        &self,
        mems: &[physis_reasoning::memory::Memory],
        counts: &physis_reasoning::memory::PromotionCounts,
    ) {
        if counts.forgotten == 0 && counts.superseded == 0 {
            return;
        }
        let decisions: Vec<physis_reasoning::memory::Memory> = mems
            .iter()
            .filter(|m| {
                matches!(
                    m.status,
                    physis_reasoning::memory::MemoryStatus::Forgotten
                        | physis_reasoning::memory::MemoryStatus::Superseded
                )
            })
            .cloned()
            .collect();
        for m in decisions {
            let strength = physis_reasoning::memory::memory_strength(&m);
            let body = format!("decided:status={:?} strength={strength:.3}", m.status);
            let obs = physis_kernel::Observation::new("memory", format!("memory:{}", m.id))
                .with_body(body)
                .by("physis-runtime:compact");
            let _ = physis_store::append_observation(&self.paths, obs);
        }
    }

    /// Natural-language-ish dispatch (deterministic patterns, no model):
    /// "what depends on X", "where is X used", "show tests related to X",
    /// otherwise substring search.
    ///
    /// Delegates to [`cognition::Runtime::answer_traced`]; the interpretation
    /// trace is discarded here so existing callers (`physis-agent` explain and
    /// `physis-cli` query) keep the `Vec<String>` contract unchanged.
    pub fn answer(&self, question: &str, limit: usize) -> Vec<String> {
        self.answer_traced(question, limit).0
    }

    /// Context receipt W1: why the agent saw this. Written once per fresh
    /// compilation (cache hits are not re-appended); id is stable across
    /// identical re-runs so `physis.subject context:<id>` replays it.
    pub fn write_context_receipt(
        &self,
        cc: &physis_search::CompiledContext,
    ) -> Option<physis_kernel::Observation> {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        for c in &cc.candidates {
            h.update(c.id.as_bytes());
            h.update(b"\x1f");
        }
        let stable = format!(
            "context:{query}|{focus}|{budget}|{sel}|{hash}|{hit}|{hits}",
            query = cc.query,
            focus = cc.focus.as_deref().unwrap_or("-"),
            budget = cc.stats.budget,
            sel = cc.stats.selected_objects,
            hash = &format!("{:x}", h.finalize())[..16],
            hit = cc.stats.cache_hit,
            hits = cc.stats.cache_hits,
        );
        if self.snap.observations.iter().any(|o| o.subject == stable) {
            return self
                .snap
                .observations
                .iter()
                .find(|o| o.subject == stable)
                .cloned();
        }
        let body = format!(
            "query={} selected={} dropped={} budget={} waves={} selected_tokens={} saved_tokens={} cache_hit={} cache_hits={} invalidated={}",
            cc.query.replace(' ', "_"),
            cc.stats.selected_objects,
            cc.stats.dropped_tokens,
            cc.stats.budget,
            cc.candidates.len(),
            cc.stats.selected_tokens,
            cc.stats.saved_tokens,
            cc.stats.cache_hit,
            cc.stats.cache_hits,
            cc.stats.invalidated_by.as_deref().unwrap_or("none"),
        );
        let mut obs = physis_kernel::Observation::new("world", stable.clone())
            .with_body(body)
            .prop("kind", "context-receipt".to_string())
            .prop("class", "internal".to_string())
            .prop("embedder", cc.embedder_label.to_string());
        for cand in cc.candidates.iter().filter(|c| c.selected).take(60) {
            obs = obs.prop(format!("sel:{}", cand.id), "1");
        }
        let paths = physis_store::StorePaths::for_tree(&self.tree);
        let saved = physis_store::append_observation(&paths, obs).ok()?;
        Some(saved)
    }

    /// Effective declared fields for one subject: the latest observation whose
    /// subject IS the id, with typed corrections (`set:<field>` props, `ref`
    /// naming the id, newer than that base row) applied in log order. Works for
    /// any subject with a body — stores, SKUs, staff, parameters — because the
    /// mechanism is the correction grammar, not a per-kind fold.
    pub fn effective_values(&self, subject: &str, until_seq: Option<u64>) -> EffectiveValues {
        let until = until_seq.unwrap_or(u64::MAX);
        let parse_body = |body: &str| -> std::collections::BTreeMap<String, String> {
            let mut m = std::collections::BTreeMap::new();
            for t in body.split_whitespace() {
                if let Some((k, v)) = t.split_once('=') {
                    m.insert(k.to_string(), v.to_string());
                } else if let Some((k, v)) = t.split_once(':') {
                    m.insert(k.to_string(), v.to_string());
                }
            }
            m
        };
        let mut base_seq: Option<u64> = None;
        let mut base: std::collections::BTreeMap<String, String> = Default::default();
        for o in &self.snap.observations {
            if o.seq <= until && o.subject == subject {
                base_seq = Some(o.seq);
                base = parse_body(&o.body);
            }
        }
        let mut overrides: std::collections::BTreeMap<String, (String, u64)> = Default::default();
        let mut corrections = 0usize;
        if let Some(bs) = base_seq {
            for o in &self.snap.observations {
                if o.seq <= bs || o.seq > until {
                    continue;
                }
                let about = o.props.get("ref").map(|r| r == subject).unwrap_or(false);
                let is_corr = o
                    .props
                    .get("kind")
                    .map(|k| k == "correction")
                    .unwrap_or(false);
                if !about || !is_corr {
                    continue;
                }
                corrections += 1;
                for (k, v) in &o.props {
                    if let Some(field) = k.strip_prefix("set:") {
                        overrides.insert(field.to_string(), (v.clone(), o.seq));
                    }
                }
            }
        }
        let mut fields: Vec<EffectiveField> = Vec::new();
        for (k, v) in &base {
            let (val, seq, overridden) = match overrides.get(k) {
                Some((nv, ns)) => (nv.clone(), *ns, true),
                None => (v.clone(), base_seq.unwrap_or(0), false),
            };
            fields.push(EffectiveField {
                field: k.clone(),
                value: val,
                seq,
                overridden,
            });
        }
        for (k, (val, seq)) in &overrides {
            if !base.contains_key(k) {
                fields.push(EffectiveField {
                    field: k.clone(),
                    value: val.clone(),
                    seq: *seq,
                    overridden: true,
                });
            }
        }
        EffectiveValues {
            subject: subject.to_string(),
            until_seq,
            base_seq,
            corrections,
            fields,
        }
    }

    /// Answer a question against the world as it stood at `until_seq`: the
    /// snapshot is rebuilt from the log prefix, so entities, edges and
    /// answers reflect only rows that existed then. The live snapshot is
    /// restored before returning — a read with a time argument, not a fork.
    pub fn answer_as_of(&mut self, until_seq: u64, question: &str, limit: usize) -> Vec<String> {
        let original = std::sync::Arc::clone(&self.snap);
        let cut = self.snapshot_as_of(until_seq);
        self.snap = std::sync::Arc::new(cut);
        let out = self.answer(question, limit);
        self.snap = original;
        out
    }

    /// Rebuild the world from the log prefix at `until_seq` and return that
    /// snapshot. The live snapshot is untouched: a graph-at-cut read every
    /// surface can share, rather than a browser-side projection of the cut.
    pub fn snapshot_as_of(&self, until_seq: u64) -> physis_query::Snapshot {
        // Recompute the live set over the prefix rather than filtering the live
        // one. A retraction appended after the cut did not exist at the cut, and
        // neither did a revoke: both are records with their own seq, so the
        // prefix is the only honest source for both directions and the record
        // seq — not wall clock — stays the temporal anchor.
        let prefix: Vec<physis_kernel::Observation> = self
            .snap
            .observations
            .iter()
            .filter(|o| o.seq <= until_seq)
            .cloned()
            .collect();
        let cut = retraction::ranges(&prefix);
        let observations: Vec<physis_kernel::Observation> = prefix
            .into_iter()
            .filter(|o| !cut.iter().any(|r| r.contains(o.seq)))
            .collect();
        let ontology = self.ontology();
        let mut snap = physis_query::build_snapshot_with_ontology(
            &observations,
            self.snap.revision.clone(),
            Some(self.tree.clone()),
            Some(&ontology),
        );
        snap.retracted = cut;
        snap
    }

    pub fn context(&self, target: &str, budget: usize) -> ContextPacket {
        self.engine().context(target, budget)
    }

    /// As [`context`](Self::context), with dispatch-resolved callers included
    /// and labelled (tokensave `resolve_dispatch`).
    pub fn context_dispatch(&self, target: &str, budget: usize) -> ContextPacket {
        self.engine().context_with(target, budget, true)
    }

    /// The active ontology for this world: `<root>/.physis/ontology.json` when
    /// present and valid, else the canonical in-code default (fail-open — a
    /// broken file never yields a half-loaded schema).
    ///
    /// The single loader every surface shares: MCP's `physis.ontology.*` ops,
    /// the GUI's Ontologies view and the HUD's tab all read it, so one world
    /// cannot serve three different schemas.
    pub fn ontology(&self) -> physis_ontology::Ontology {
        match self.snap.root.as_deref() {
            Some(root) => physis_ontology::Ontology::load_or_default(
                root.join(".physis").join("ontology.json"),
            ),
            None => physis_ontology::Ontology::canonical(),
        }
    }

    /// Structural diff between two git refs: file stats + added/removed
    /// symbols (line-scanned, deterministic) + affected dependents.
    pub fn diff(&self, from: &str, to: &str) -> anyhow::Result<DiffReport> {
        let stat = git(&self.tree, &["diff", "--stat", &format!("{from}..{to}")])?;
        let names = git(
            &self.tree,
            &["diff", "--name-only", &format!("{from}..{to}")],
        )?;
        let files: Vec<String> = names
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for f in files.iter().filter(|f| f.ends_with(".rs")).take(50) {
            let old = git(&self.tree, &["show", &format!("{from}:{f}")]).unwrap_or_default();
            let new = git(&self.tree, &["show", &format!("{to}:{f}")]).unwrap_or_default();
            let old_syms: std::collections::HashSet<String> = sym_lines(&old);
            let new_syms: std::collections::HashSet<String> = sym_lines(&new);
            for s in new_syms.difference(&old_syms).take(30) {
                added.push(format!("{f}#{s}"));
            }
            for s in old_syms.difference(&new_syms).take(30) {
                removed.push(format!("{f}#{s}"));
            }
        }
        let eng = self.engine();
        let mut affected = Vec::new();
        for a in added.iter().chain(removed.iter()).take(20) {
            let name = a.rsplit("::").next().unwrap_or(a);
            affected.extend(eng.used_by(name).into_iter().take(5));
        }
        affected.sort();
        affected.dedup();
        // The renderer used to print `run: cargo test -- <changed-module>` —
        // a placeholder with an unfilled hole, under a heading that promises
        // an answer. The world already knows which tests touch a file.
        let mut tests: Vec<String> = Vec::new();
        for file in files.iter().filter(|f| f.ends_with(".rs")).take(20) {
            tests.extend(eng.related_tests(file));
        }
        tests.sort();
        tests.dedup();
        Ok(DiffReport {
            from: from.into(),
            to: to.into(),
            files,
            stat,
            added,
            removed,
            affected,
            tests,
        })
    }

    /// Machine-derivable architecture: packages, module counts, public API
    /// surface, adapter/application inventory from observations.
    pub fn architecture(&self) -> Architecture {
        let mut packages = std::collections::BTreeSet::new();
        let mut modules = 0usize;
        let mut symbols = 0usize;
        let mut tests = 0usize;
        for o in &self.snap.observations {
            match o.source.0.as_str() {
                "cargo" => {
                    if let Some(p) = o.subject.strip_prefix("package:") {
                        packages.insert(p.to_string());
                    }
                }
                // `typescript` and `python` are definition-bearing languages too.
                // They used to fall through to `_ => {}`, so every symbol the
                // tree-sitter grammars produced was invisible here: a TypeScript
                // repo reported SYMBOLS as if nothing had been parsed, which is
                // the one number a buyer would use to judge coverage.
                //
                // Counted by the same rules as Rust, and — unlike the previous
                // version — counted only DEFINITION facts. A `rust` source also
                // carries `rel|CALLS|…`, `rel|IMPORTS|…` and
                // `relations-scanned:…`, so keying on the source alone counted
                // every edge and receipt as a symbol. That inflated the Rust
                // count already; extending the arm to two more languages would
                // have multiplied the error. The `#` is what distinguishes a
                // definition (`path#line:kind name`) from a relation triple,
                // and it is the same test the graph fold uses.
                "rust" | "typescript" | "python" | "go" => {
                    if !o.subject.contains('#') {
                        continue; // a relation triple or a parse receipt
                    }
                    if o.subject.contains(":test") {
                        tests += 1;
                    } else if o.subject.contains(":mod ") {
                        modules += 1;
                    } else {
                        symbols += 1;
                    }
                }
                _ => {}
            }
        }
        Architecture {
            packages: packages.into_iter().collect(),
            modules,
            symbols,
            tests,
            entities: self.snap.entities.len(),
            relations: self.snap.edges.len(),
            observations: self.snap.observations.len(),
            revision: self.snap.revision.clone(),
        }
    }
}

/// Resolve the local-embedder factory from config, if this build can build one.
///
/// Replaces the old `sync_local_embedder`, which wrote a process-global factory
/// *and* mutated `PHYSIS_EMBEDDER` on every `Runtime::load`. Two runtimes with
/// different `sys1_backend` values in one process overwrote each other through
/// that shared state; now each load returns its own factory by value.
///
/// - `sys1_backend == "embedding"` → `Some(factory)` when `embed-local` is
///   compiled in. The closure is feature-gated: with the feature off the
///   `LocalEmbedder` constructor does not exist, so this returns `None` and
///   selection degrades to the labelled random-projection baseline —
///   byte-identical to the previous feature-off behaviour.
///
/// - otherwise → `None`.
fn local_embedder_factory(
    config: &physis_config::RuntimeConfig,
) -> Option<physis_projection::embed::LocalEmbedderFactory> {
    if config.sys1_backend != "embedding" {
        return None;
    }
    // Only available when physis-cognition's `embed-local` feature is
    // compiled in. Mirrors the `#[cfg(feature = "embed-local")]` gate on
    // `physis_cognition::LocalEmbedder`'s re-export in
    // `crates/physis-cognition/src/lib.rs`.
    #[cfg(feature = "embed-local")]
    {
        let model_path = config.model_path.clone();
        let sys1_model = config.sys1_model.clone();
        let model_dir: Option<std::path::PathBuf> = if model_path.is_empty() {
            None
        } else if sys1_model.is_empty() {
            Some(std::path::PathBuf::from(model_path))
        } else {
            Some(std::path::PathBuf::from(model_path).join(&sys1_model))
        };
        return Some(Box::new(move || {
            let dir = model_dir.as_deref();
            Box::new(physis_cognition::LocalEmbedder::new(dir)) as Box<dyn physis_projection::Embed>
        }));
    }
    #[cfg(not(feature = "embed-local"))]
    {
        let _ = config;
        None
    }
}

fn after<'a>(lower: &'a str, prefix: &str) -> Option<&'a str> {
    lower
        .strip_prefix(prefix)
        .map(|s| s.trim().trim_matches(|c| c == '?' || c == '"' || c == '\''))
}

fn clean(s: &str) -> &str {
    s.trim().trim_matches(|c| c == '?' || c == '"' || c == '\'')
}

fn git(tree: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(tree)
        // Trust only the tree being observed, only for this invocation (env
        // config, never a global `safe.directory` write) so diff/history work
        // on checkouts owned by another user without weakening git globally.
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "safe.directory")
        .env("GIT_CONFIG_VALUE_0", tree.to_string_lossy().to_string())
        .args(args)
        .output()
        .with_context(|| "run git")?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn sym_lines(text: &str) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for raw in text.lines() {
        let line = raw.trim();
        for marker in [
            "pub fn ",
            "fn ",
            "pub struct ",
            "struct ",
            "pub enum ",
            "enum ",
            "pub trait ",
            "trait ",
        ] {
            if let Some(rest) = line.strip_prefix(marker) {
                let name = rest.split(['(', '<', ' ', '{']).next().unwrap_or("?");
                set.insert(name.to_string());
                break;
            }
        }
    }
    set
}

/// The one refusal both write arms speak, so a caller parsing "file is at …"
/// cannot meet two dialects.
fn hash_mismatch(rel: &str, seen: &str, want: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "expected_hash mismatch for {rel}: file is at {seen}, caller expected {want}; no write performed"
    )
}

/// Split a symbol id into its file path and its bare name.
///
/// The world addresses a symbol as `symbol:<rel>::<name>` — the same id the
/// graph, the relations view and the editor outline read. The path half is
/// the file it lives in; the name half is the definition's own name, with no
/// module path (a `crate::a::b` symbol is addressed as `b` in the file that
/// defines it, exactly as the scanner recorded it).
fn split_symbol_id(id: &str) -> anyhow::Result<(&str, &str)> {
    let rest = id.strip_prefix("symbol:").ok_or_else(|| {
        anyhow::anyhow!("write_symbol needs a `symbol:<rel>::<name>` id, got `{id}`")
    })?;
    let (rel, name) = rest
        .rsplit_once("::")
        .ok_or_else(|| anyhow::anyhow!("symbol id `{id}` has no `::<name>` half"))?;
    if rel.is_empty() || name.is_empty() {
        anyhow::bail!("symbol id `{id}` has an empty path or name half");
    }
    Ok((rel, name))
}

/// Structural diff report.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiffReport {
    pub from: String,
    pub to: String,
    pub files: Vec<String>,
    pub stat: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub affected: Vec<String>,
    /// Tests the world records for the changed files. Empty means none were
    /// recorded, which the renderer says instead of inventing a command.
    #[serde(default)]
    pub tests: Vec<String>,
}

/// Generated architecture facts.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Architecture {
    pub packages: Vec<String>,
    pub modules: usize,
    pub symbols: usize,
    pub tests: usize,
    pub entities: usize,
    pub relations: usize,
    pub observations: usize,
    pub revision: Option<String>,
}

/// Receipt for a delegated action after it has been re-observed and
/// crystallised into a delta world object.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DelegateDeltaReceipt {
    pub delta_id: String,
    pub adapter: String,
    pub status: String,
    pub changed_files: Vec<String>,
    /// Files the delegate removed. First-class since tombstones landed:
    /// discovery emits `fs removed:file:<rel>` and the delta names it.
    pub removed_files: Vec<String>,
    pub observations_added: usize,
    pub new_revision: Option<String>,
}

/// Receipt for a canonical write: what changed in the file AND in the world.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WriteReceipt {
    pub id: String,
    /// Native Act transaction that wrote this file. `None` for legacy receipts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    pub bytes_written: usize,
    pub added_symbols: Vec<String>,
    pub removed_symbols: Vec<String>,
    /// Observations appended by the post-write re-observe.
    pub observations_added: usize,
    pub new_revision: Option<String>,
}

/// Row 8 (cross-repository world): observe several trees into ONE snapshot with
/// namespaced ids, so the same subject on two roots cannot collide.
///
/// Lazy form: discover each root, namespace its observations with a per-root
/// `r{index}:` prefix on every subject + relation endpoint, then build a single
/// snapshot via the existing `build_snapshot` (tombstones/edges/keys untouched).
/// Per-root `fs removed:`/`restored:` handling is reused; only cross-root
/// tombstoned entities (removed in one root but present in another) are out of
/// scope here — that needs a shared store.
/// Sidecar holding the last scan's per-file state. Private, disposable: a
/// missing or unreadable index means a full scan, never a wrong world.
const SCAN_INDEX: &str = "scan-index.json";

/// Everything that changes what a scan emits for an unchanged file. The state
/// is reused only when this matches; otherwise the next pass reads every file.
fn scan_config_fingerprint(cfg: &DiscoverConfig) -> String {
    let mut excludes = cfg.excludes.clone();
    excludes.sort();
    let mut exclude_paths: Vec<String> = cfg
        .exclude_paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    exclude_paths.sort();
    physis_kernel::stable_id(&[
        "scan-index/1",
        // `max_files` is deliberately absent: a capped scan is already marked
        // `truncated`, which disables every liveness pass, so reusing the index
        // across a cap change cannot invent a deletion — and including it made
        // `observe .` after `observe . --max-files 10000` re-read everything.
        &cfg.max_bytes_per_file.to_string(),
        &cfg.git_log_limit.to_string(),
        &cfg.host.to_string(),
        &cfg.doc_comments.to_string(),
        &cfg.content.to_string(),
        // The content chunk cap is part of what a skip would have emitted:
        // raising it must invalidate the index or the new chunks never land.
        &physis_discover::scan::CONTENT_CHUNKS_PER_FILE.to_string(),
        &cfg.all_text.to_string(),
        &excludes.join(","),
        &exclude_paths.join(","),
    ])
}

fn read_scan_index(path: &Path, fingerprint: &str) -> Option<physis_discover::ScanState> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    if value.get("config")?.as_str()? != fingerprint {
        return None;
    }
    let mut state = physis_discover::ScanState::new();
    for (rel, pair) in value.get("files")?.as_object()? {
        state.insert(
            rel.clone(),
            (pair.get(0)?.as_u64()?, pair.get(1)?.as_i64()?),
        );
    }
    Some(state)
}

fn write_scan_index(
    path: &Path,
    fingerprint: &str,
    state: &physis_discover::ScanState,
) -> anyhow::Result<()> {
    let files: serde_json::Map<String, serde_json::Value> = state
        .iter()
        .map(|(rel, (bytes, mtime))| (rel.clone(), serde_json::json!([bytes, mtime])))
        .collect();
    let doc = serde_json::json!({"version": 1, "config": fingerprint, "files": files});
    std::fs::write(path, serde_json::to_vec(&doc)?)?;
    Ok(())
}

/// A file observation that owes a causal event.
///
/// Written to the store's journal *before* the event append and removed only
/// after it lands, so a refused or killed append leaves the debt on disk. The
/// row carries the seq and fingerprint it was built from: reconciliation reads
/// the debt, never a rescan, because observation deduplication has already
/// dropped the delta a rescan would need.
#[derive(serde::Serialize, serde::Deserialize)]
struct ObservedFile {
    seq: u64,
    file: String,
    fingerprint: String,
}

impl ObservedFile {
    fn event(&self) -> physis_kernel::Event {
        physis_kernel::Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("watcher:scan".into()),
            cause: "observe".into(),
            delta: physis_kernel::Delta {
                base_revision: None,
                mutations: vec![physis_kernel::delta::Mutation::FactAdded {
                    fact: physis_kernel::Fact {
                        subject: physis_kernel::ids::EntityId::new("file", &self.file),
                        predicate: "OBSERVED".into(),
                        object: self.fingerprint.clone(),
                        confidence: physis_kernel::Fact::confidence_from(
                            &[self.seq],
                            Some("observe"),
                            None,
                        ),
                        derived_from: vec![self.seq],
                        method: Some("observe".into()),
                    },
                }],
            },
            // The event cites the observation row it came from: that is what
            // makes `physis why` a walk over evidence rather than a story.
            evidence: vec![self.seq],
            // Provenance is what makes the status OBSERVED rather than UNKNOWN:
            // the event says who recorded it and from where.
            provenance: Some(physis_kernel::event::Provenance {
                source: "watcher:scan".into(),
                table: Some("observations".into()),
                row_key: None,
                watermark: None,
                model_stamp: None,
                ontology_version: None,
                recorded_at: chrono::Utc::now(),
            }),
        }
    }
}

fn pending_events_path(paths: &physis_store::StorePaths) -> PathBuf {
    paths.root.join("pending-events.json")
}

fn write_pending_events(
    paths: &physis_store::StorePaths,
    rows: &[ObservedFile],
) -> anyhow::Result<()> {
    let path = pending_events_path(paths);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(rows)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Append the events a previous pass could not record. Idempotent: an event
/// whose observation seq already appears as evidence is not rebuilt, so a pass
/// interrupted after the append but before the journal was removed is repaired
/// without duplicating anything.
fn reconcile_pending_events(paths: &physis_store::StorePaths) {
    let journal = pending_events_path(paths);
    let Ok(text) = std::fs::read_to_string(&journal) else {
        return;
    };
    let owed: Vec<ObservedFile> = match serde_json::from_str(&text) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!(
                "physis: causal event journal at {} is unreadable ({error}); it needs a human",
                journal.display()
            );
            return;
        }
    };
    let (events, _) = physis_store::load_events(&paths.events());
    let cited: std::collections::BTreeSet<u64> = events
        .iter()
        .flat_map(|event| event.evidence.iter().copied())
        .collect();
    let todo: Vec<physis_kernel::Event> = owed
        .iter()
        .filter(|row| !cited.contains(&row.seq))
        .map(ObservedFile::event)
        .collect();
    if todo.is_empty() {
        let _ = std::fs::remove_file(&journal);
        return;
    }
    match physis_store::append_events(paths, todo) {
        Ok(_) => {
            let _ = std::fs::remove_file(&journal);
            eprintln!(
                "physis: reconciled {} causal event(s) from the journal",
                owed.len()
            );
        }
        Err(error) => {
            eprintln!("physis: causal events still not recorded ({error}); the journal is kept")
        }
    }
}

/// One step of a causal chain, flattened so a surface can print it without
/// naming the kernel (the cost-centre invariant counts `use physis_*::` paths).
pub struct CausalStep {
    pub seq: u64,
    pub at: chrono::DateTime<chrono::Utc>,
    pub actor: String,
    pub mechanism: String,
    pub status: &'static str,
    pub cause: String,
    pub evidence: Vec<u64>,
}

/// The recorded history that produced one object, newest first.
pub struct CausalChain {
    pub object: String,
    pub steps: Vec<CausalStep>,
    /// Events read from the log, for the denominator.
    pub events: usize,
    pub log_truncated: bool,
}

impl CausalChain {
    /// True when the chain ends on a gap the record cannot fill.
    pub fn ends_unknown(&self) -> bool {
        self.steps.last().map(|s| s.status) == Some("UNKNOWN")
    }
}

/// Why an object exists, from the event log alone.
///
/// Loads events rather than the world: a causal question does not need a
/// snapshot, and building one on a large tree costs seconds for a lookup the
/// event log answers directly.
pub fn causal_chain(path: &std::path::Path, object: &str) -> anyhow::Result<CausalChain> {
    let paths = physis_store::StorePaths::for_tree(path);
    let (events, truncated) = physis_store::load_events(&paths.events());
    let adapter = physis_kernel::lineage::CausalLineage::from_events(&events);
    let mut steps: Vec<CausalStep> = adapter
        .lineage(object)
        .into_iter()
        .map(|step| CausalStep {
            seq: step.event.seq,
            at: step.event.at,
            actor: step.event.actor.0,
            mechanism: step.mechanism,
            status: step.status.label(),
            cause: step.event.cause,
            evidence: step.event.evidence,
        })
        .collect();
    let pipeline = pipeline_steps(&paths, object);
    if !pipeline.is_empty() {
        // The event chain ends in an explicit UNKNOWN when nothing in the event
        // log produced the object. The pipeline's records are that record, so
        // the marker is superseded, not stacked on top of them.
        steps.retain(|s| !(s.status == "UNKNOWN" && s.actor == "unknown"));
    }
    steps.extend(pipeline);
    Ok(CausalChain {
        object: object.to_string(),
        steps,
        events: events.len(),
        log_truncated: truncated,
    })
}

/// The development pipeline's own records as lineage steps.
///
/// The DEV: observations (scripts/dev-card.py and scripts/integrate.py via
/// `physis remember`, subject `note:dev-pipeline:*`) are the only record that
/// a development card was dispatched or merged, and they live in the
/// observation log, not the event log — so the event-based chain above ends
/// at UNKNOWN for every card the pipeline shipped. This reads them as steps,
/// honestly labelled OBSERVED: recorded by the pipeline, never VERIFIED —
/// the gate result is in the body but this chain does not certify it.
/// Observation steps come after event steps: the two logs have separate seq
/// spaces and merging them by number would be a fabricated ordering.
fn pipeline_steps(paths: &physis_store::StorePaths, object: &str) -> Vec<CausalStep> {
    let (observations, _) = physis_store::load_observations(&paths.observations());
    observations
        .iter()
        .filter(|o| o.subject.starts_with("note:dev-pipeline:"))
        .flat_map(|o| pipeline_steps_for_row(o, object))
        .collect()
}

/// The DEV: observations naming `object` as lineage steps — possibly more
/// than one per row, which is what makes the chain multi-hop.
///
/// Same body shape the fold arm reads: `DEV: [merged ]card <id> <facts>`.
/// A merge row carries a `commit <sha>` token, and that token is a second
/// hop in both directions:
/// - on the **card's** chain it appends a `produces` step naming the commit
///   entity the card produced (the same fact the `card -Produces-> commit`
///   edge lane records; here read from the row itself, reader-side);
/// - the **commit entity** answers `why` through the merge row that produced
///   it, so `physis why commit:<sha>` is no longer a dead end.
///
/// A dispatch row carries no commit token and answers for no commit — a
/// command string is not an entity, and absence stays absence.
fn pipeline_steps_for_row(o: &physis_kernel::Observation, object: &str) -> Vec<CausalStep> {
    let mut steps = Vec::new();
    let Some(facts) = o.body.strip_prefix("DEV: ") else {
        return steps;
    };
    let (merged, rest) = match facts.strip_prefix("merged ") {
        Some(r) => (true, r),
        None => (false, facts),
    };
    let Some(id) = rest
        .strip_prefix("card ")
        .and_then(|r| r.split_whitespace().next())
    else {
        return steps;
    };
    // The pr url is the one reference the body carries for what produced the
    // record; a dispatch row's `pr` names the branch's PR, a merge row's the
    // merged one. No pr token, no cause — absence stays absence.
    let cause = facts
        .split_whitespace()
        .skip_while(|t| *t != "pr")
        .nth(1)
        .unwrap_or("")
        .to_string();
    let commit = if merged {
        rest.split_whitespace()
            .skip_while(|t| *t != "commit")
            .nth(1)
            .map(|sha| format!("commit:{sha}"))
    } else {
        None
    };
    let remember = |cause: String| CausalStep {
        seq: o.seq,
        at: o.at,
        actor: "dev-pipeline".into(),
        mechanism: "remember".into(),
        status: physis_kernel::lineage::ClaimStatus::Observed.label(),
        cause,
        evidence: Vec::new(),
    };
    if object == id || object == format!("card:{id}") {
        steps.push(remember(cause));
        if let Some(target) = commit {
            steps.push(CausalStep {
                seq: o.seq,
                at: o.at,
                actor: "dev-pipeline".into(),
                mechanism: "produces".into(),
                status: physis_kernel::lineage::ClaimStatus::Observed.label(),
                cause: target,
                evidence: Vec::new(),
            });
        }
    } else if let Some(target) = commit {
        if object == target {
            steps.push(remember(cause));
        }
    }
    steps
}

/// What one persisted multi-root pass did, with the ids it used.
pub struct RootsMerge {
    pub snapshot: Snapshot,
    /// Observations appended, including tombstones.
    pub written: usize,
    /// `(id, canonical path)` in the order the ids were resolved.
    pub roots: Vec<(usize, PathBuf)>,
    /// Files tombstoned because the previous complete scan of that root saw
    /// them and this one did not.
    pub removed: usize,
    /// Credential-like names refused across every root (`r{id}:{rel}`), so a
    /// multi-root import reports what it left out instead of implying it read
    /// everything present.
    pub refused: Vec<String>,
    pub interpretation_refusals: Vec<(String, String)>,
}

/// Observe several roots into one persistent store under **stable** ids.
///
/// `observe_roots` answers in memory only and namespaces by argument position,
/// which is fine for one question and wrong for a store: reordering the
/// arguments would give the same ids to different trees and silently change
/// what `file:r0:src/lib.rs` means. The id is therefore assigned on first sight
/// and remembered in `roots.json`.
///
/// A file that was in the previous complete scan of a root and is gone now is
/// tombstoned, because this path does not use the single-root scan index: with
/// no tombstone the entity would stay in the world forever. A truncated scan
/// proves nothing about absence and tombstones nothing.
pub fn observe_roots_into(
    store: &std::path::Path,
    roots: &[PathBuf],
    cfg: &DiscoverConfig,
) -> anyhow::Result<RootsMerge> {
    let paths = physis_store::StorePaths::for_tree(store);
    paths.ensure()?;
    let registry_path = roots::RootRegistry::path_in(&paths.root);
    let mut registry = roots::RootRegistry::load(&registry_path);
    if registry.unreadable {
        anyhow::bail!(
            "{} is not a root registry; refusing to overwrite it. Move it aside to start over.",
            registry_path.display()
        );
    }

    // Same incrementality contract as a single-tree observe: a per-root scan
    // index feeds the skip set, and only observations the log has never seen
    // are appended. Without this every federated query re-appended the whole
    // world — measured 2026-11-05: two runs wrote 481k rows, 242k duplicates,
    // 216 MB, and the warm run was slower than the cold one.
    let fingerprint = scan_config_fingerprint(cfg);
    let (existing, _) = physis_store::load_observations(&paths.observations());
    let mut observations: Vec<physis_kernel::Observation> = Vec::new();
    let mut resolved: Vec<(usize, PathBuf)> = Vec::new();
    let mut removed = 0usize;
    let mut truncated_any = false;
    let mut skipped_all: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut refused_all: Vec<String> = Vec::new();
    let mut interpretation_refusals = Vec::new();
    // What each root walked, held back until its rows are in the log.
    let mut scan_states = Vec::new();
    for root in roots {
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let id = registry.assign(&canonical);
        let index_path = paths.root.join(format!("scan-index-r{id}.json"));
        let mut scan_cfg = cfg.clone();
        scan_cfg.previous = read_scan_index(&index_path, &fingerprint);
        let mut found = physis_discover::discover_tree_with_blobs(
            root,
            &scan_cfg,
            cfg.blobs.as_ref().map(|_| paths.blobs()).as_deref(),
        );
        let company = company::read(&found);
        found.interpretation_refusals.extend(company.refused);
        interpretation_refusals.extend(
            found
                .interpretation_refusals
                .into_iter()
                .map(|(file, reason)| (format!("r{id}:{file}"), reason)),
        );
        found.observations.extend(company.observations);
        truncated_any |= found.truncated;
        refused_all.extend(found.refused.iter().map(|rel| format!("r{id}:{rel}")));

        // `found.observations` is a DELTA once the scan index is warm, so it
        // cannot answer "which files exist": a no-change pass yielded an empty
        // set and tombstoned every file in the root. The scan state covers the
        // whole walk, unchanged files included.
        let current: std::collections::BTreeSet<String> = found.state.keys().cloned().collect();
        if !found.truncated {
            registry.set_files(id, current);
        }
        // Present but unread: the liveness pass must not tombstone a file the
        // scan skipped. Without this, every warm pass declared the whole tree
        // deleted (measured 2026-11-05 before the fix).
        for skipped_rel in &found.skipped {
            skipped_all.insert(namespace_subject(id, skipped_rel));
        }
        for mut observation in found.observations {
            observation.subject = namespace_subject(id, &observation.subject);
            observations.push(observation);
        }
        // The checkpoint is published ONLY after the append succeeds (below).
        // Writing it here acknowledged files whose observations the log had not
        // accepted yet: a refused append then made the retry skip the very files
        // it had failed to persist, so the source edit became invisible
        // (measured 2026-11-21).
        scan_states.push((index_path, std::mem::take(&mut found.state)));
        resolved.push((id, canonical));
    }

    if removed > 0 {
        eprintln!("physis: {removed} file(s) disappeared from the roots since the last pass");
    }
    let pending = physis_query::ingest::pending_observations_excluding(
        &existing,
        &observations,
        truncated_any,
        cfg.host,
        &skipped_all,
    );
    // The liveness pass owns tombstone creation (it has the last-known seq and
    // the restoration case); report what it decided, do not add a second kind.
    removed = pending
        .iter()
        .filter(|o| o.source.0 == "fs" && o.subject.contains("removed:file:"))
        .count();
    // Persist first. Every checkpoint below describes rows that are now in the
    // log, so a refusal leaves the store exactly as it was and the next pass
    // re-reads the files it could not record.
    let appended = if pending.is_empty() {
        Vec::new()
    } else {
        physis_store::append_observations(&paths, pending)?
    };
    for (index_path, state) in &scan_states {
        if let Err(error) = write_scan_index(index_path, &fingerprint, state) {
            // Degrades to a full read next time, never to a wrong world. The
            // rows are already durable, so this cannot hide evidence.
            eprintln!(
                "physis: scan index {} not written ({error}); the next query reads every file",
                index_path.display()
            );
        }
    }
    registry.save(&registry_path)?;
    let written = appended.len();
    // Fold what the store persisted -- redacted, with assigned sequence
    // numbers -- not the pending rows. An immediate answer and a reloaded one
    // are then the same world.
    let mut world = existing;
    world.extend(appended);
    let snapshot = build_snapshot_with_ontology(
        &world,
        None,
        None,
        Some(&physis_ontology::Ontology::canonical()),
    );
    Ok(RootsMerge {
        snapshot,
        written,
        roots: resolved,
        removed,
        refused: refused_all,
        interpretation_refusals,
    })
}

pub fn observe_roots(roots: &[PathBuf], cfg: &DiscoverConfig) -> anyhow::Result<Snapshot> {
    Ok(observe_roots_reported(roots, cfg)?.0)
}

/// `observe_roots`, plus the report a multi-root import owes its operator:
/// which credential-like names were refused, and whether the walk was cut.
pub fn observe_roots_reported(
    roots: &[PathBuf],
    cfg: &DiscoverConfig,
) -> anyhow::Result<(Snapshot, IntakeReport)> {
    let mut observations: Vec<physis_kernel::Observation> = Vec::new();
    let mut reported = IntakeReport::default();
    for (index, root) in roots.iter().enumerate() {
        let mut found = physis_discover::discover_tree(root, cfg);
        let company = company::read(&found);
        found.interpretation_refusals.extend(company.refused);
        reported.interpretation_refusals.extend(
            found
                .interpretation_refusals
                .into_iter()
                .map(|(file, reason)| (format!("r{index}:{file}"), reason)),
        );
        found.observations.extend(company.observations);
        reported.files += found.files;
        reported.truncated |= found.truncated;
        reported
            .refused
            .extend(found.refused.iter().map(|rel| format!("r{index}:{rel}")));
        for mut o in found.observations {
            o.subject = namespace_subject(index, &o.subject);
            observations.push(o);
        }
    }
    Ok((
        build_snapshot_with_ontology(
            &observations,
            None,
            None,
            Some(&physis_ontology::Ontology::canonical()),
        ),
        reported,
    ))
}

/// What a scan-first import would do, before anything is written.
///
/// Runs the same bounded walk as `observe_roots` and reports only what the
/// operator must see to decide: how many files were read, which names were
/// refused as credential-like, and whether the file budget truncated the walk.
/// No store is opened, so a preview cannot publish.
#[derive(Debug, Default, Clone)]
pub struct IntakeReport {
    /// Files the walk read (refused names are not files).
    pub files: usize,
    /// Relative paths refused by name and never read.
    pub refused: Vec<String>,
    /// Files/rows retained as generic documents but not interpreted as typed facts.
    pub interpretation_refusals: Vec<(String, String)>,
    /// `true` when `DiscoverConfig::max_files` cut the walk short.
    pub truncated: bool,
}

pub fn intake_preview(roots: &[PathBuf], cfg: &DiscoverConfig) -> IntakeReport {
    let mut report = IntakeReport::default();
    for (index, root) in roots.iter().enumerate() {
        let mut found = physis_discover::discover_tree(root, cfg);
        found
            .interpretation_refusals
            .extend(company::read(&found).refused);
        report.interpretation_refusals.extend(
            found
                .interpretation_refusals
                .into_iter()
                .map(|(file, reason)| (format!("r{index}:{file}"), reason)),
        );
        report.files += found.files;
        report.truncated |= found.truncated;
        report.refused.extend(found.refused);
    }
    report
}

/// Prefix an observation subject with `r{index}:` so two roots' views of the
/// same local subject cannot collide. Keeps `rel|`, `removed:`, `restored:`,
/// `gone:` markers outer (so `build_snapshot` still parses edges/tombstones
/// within a root) and prefixes only the identifiers inside.
fn namespace_subject(index: usize, subject: &str) -> String {
    let tag = format!("r{index}:");
    if let Some(rest) = subject.strip_prefix("rel|") {
        // rel| endpoints are BARE ids — a path (`src/lib.rs`), a module path
        // (`crate::run`), or a bare callee name — not `kind:rest` strings.
        // The tag therefore goes in front of each endpoint whole, so the
        // entity ids `build_snapshot` derives (`file:r0:src/lib.rs`,
        // `symbol:r0:crate::run`, …) line up with the entities derived from
        // the `fs`/`rust` observations of the same path. The predicate field
        // is left alone.
        let mut out = String::from("rel|");
        for (i, p) in rest.split('|').enumerate() {
            if i > 0 {
                out.push('|');
            }
            if i == 0 {
                out.push_str(p);
            } else {
                out.push_str(&tag);
                out.push_str(p);
            }
        }
        out
    } else if let Some(rest) = subject.strip_prefix("removed:") {
        format!("removed:{}", namespace_single(&tag, rest))
    } else if let Some(rest) = subject.strip_prefix("restored:") {
        format!("restored:{}", namespace_single(&tag, rest))
    } else if let Some(rest) = subject.strip_prefix("gone:") {
        format!("gone:{}", namespace_single(&tag, rest))
    } else {
        namespace_single(&tag, subject)
    }
}

/// Namespace one identifier given the resolved root tag.
///
/// A `kind:rest` subject (e.g. `file:src/lib.rs`) keeps the tag between
/// kind and rest so the entity id is `kind:r{index}:rest`. A code subject
/// `{rel}#{lineno}:{kind} {name}` has no kind tag — its first colon is the
/// line number — so the tag goes in front of the whole subject; that puts it
/// on the path half that `build_snapshot` splits off at `#`, which is the
/// half every derived entity id (`file:`, `symbol:`) is built from. Prefixing
/// after the first colon instead would bury the tag inside the item half and
/// leave the derived ids un-namespaced: two roots sharing one relative path
/// would then collapse into one entity. Subjects with no colon and no `#`
/// (bare names) are returned with a leading tag so they are still attributable.
fn namespace_single(tag: &str, subject: &str) -> String {
    let is_code_subject = subject
        .find('#')
        .map(|hash| subject.find(':').is_none_or(|colon| hash < colon))
        .unwrap_or(false);
    if is_code_subject {
        return format!("{tag}{subject}");
    }
    match subject.split_once(':') {
        Some((kind, rest)) => format!("{kind}:{tag}{rest}"),
        None => format!("{tag}{subject}"),
    }
}

// ── Distribution route planning (deterministic heuristic) ────────────────
//
// Not an optimizer: nearest-neighbour construction followed by 2-opt passes
// over an open path. Deterministic (stable iteration order, fixed tie-break
// by id), abstains on stores without coordinates, and labels itself
// HEURISTIC — a plan a human approves, never an optimality claim.

/// One field of an effective record, with the seq that supplied the value.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EffectiveField {
    pub field: String,
    pub value: String,
    /// Observation seq this value came from (base row or correcting row).
    pub seq: u64,
    /// True when a correction replaced the base row's value.
    pub overridden: bool,
}

/// A subject's effective fields at a point in the log.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EffectiveValues {
    pub subject: String,
    pub until_seq: Option<u64>,
    pub base_seq: Option<u64>,
    pub corrections: usize,
    pub fields: Vec<EffectiveField>,
}

/// One ordered stop in a proposed visit route.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RouteStop {
    pub id: String,
    pub name: String,
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    /// max(0, potential_90d − sales_90d); 0 when unscoreable.
    pub opportunity: f64,
    /// Great-circle km from the previous point (× 1.25 road factor).
    pub leg_km: f64,
    /// Opening window as written by the export ("HH:MM"), None = unknown.
    pub open: Option<String>,
    pub close: Option<String>,
    /// Minutes the visit takes (default applied by the planner).
    pub service_min: u32,
    /// Planned arrival ("HH:MM") after driving + waiting for opening.
    pub arrive: String,
    /// Minutes spent waiting for the window to open.
    pub wait_min: u32,
    /// Arrival + service exceeds the store's closing time.
    pub late: bool,
}

/// A proposed route for one rep over distribution stores.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RoutePlan {
    pub rep: String,
    pub hq: (f64, f64),
    pub stops: Vec<RouteStop>,
    pub total_km: f64,
    pub drive_hours: f64,
    pub considered: usize,
    pub skipped_no_coords: usize,
    /// Day bounds and capacity actually used for this plan.
    pub day_start: String,
    pub day_end: String,
    pub capacity_minutes: u32,
    pub used_minutes: u32,
    pub late_stops: usize,
    pub unplaced: usize,
    pub method: &'static str,
    pub note: &'static str,
}

fn haversine_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    const R: f64 = 6371.0;
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2 - lon1;
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().asin()
}

fn body_token<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.split_whitespace()
        .find_map(|t| t.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// Plan a one-day visit route for `rep` over `store:*` observations written by
/// the distribution adapter. `hq` = (lat, lon) start/end; `max_stops` bounds
/// the visit count (0 = all candidates with opportunity > 0).
/// Planning inputs beyond the store rows: day window, default service time
/// and speed. The plan receipt prints these so a result is reproducible.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RouteConfig {
    /// Minutes after midnight.
    pub day_start: u32,
    pub day_end: u32,
    pub default_service: u32,
    pub speed_kmh: f64,
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            day_start: 8 * 60,
            day_end: 18 * 60,
            default_service: 30,
            speed_kmh: 55.0,
        }
    }
}

pub fn parse_hhmm(v: &str) -> Option<u32> {
    let (h, m) = v.split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

pub fn fmt_hhmm(min: u32) -> String {
    format!("{:02}:{:02}", (min / 60) % 24, min % 60)
}

/// Backwards-compatible entry point with the default day (08:00–18:00, 30 min
/// visits, 55 km/h).
pub fn plan_route(
    snap: &physis_query::Snapshot,
    rep: &str,
    max_stops: usize,
    hq: (f64, f64),
) -> RoutePlan {
    plan_route_with(snap, rep, max_stops, hq, &RouteConfig::default())
}

/// Plan a one-day visit route respecting opening windows, service time and a
/// working-day budget. HEURISTIC (nearest-neighbour + 2-opt scored by driving +
/// waiting + lateness); stores that do not fit the day are reported as
/// `unplaced`, never silently dropped from the count.
pub fn plan_route_with(
    snap: &physis_query::Snapshot,
    rep: &str,
    max_stops: usize,
    hq: (f64, f64),
    cfg: &RouteConfig,
) -> RoutePlan {
    let mut candidates: Vec<RouteStop> = Vec::new();
    let mut skipped_no_coords = 0usize;
    for o in &snap.observations {
        if o.source.0 != "distribution" || !o.subject.starts_with("store:") {
            continue;
        }
        if body_token(&o.body, "rep") != Some(rep) {
            continue;
        }
        let (Some(lat), Some(lon)) = (
            body_token(&o.body, "lat").and_then(|v| v.parse::<f64>().ok()),
            body_token(&o.body, "lon").and_then(|v| v.parse::<f64>().ok()),
        ) else {
            skipped_no_coords += 1;
            continue;
        };
        let sales = body_token(&o.body, "sales_90d").and_then(|v| v.parse::<f64>().ok());
        let potential = body_token(&o.body, "potential_90d").and_then(|v| v.parse::<f64>().ok());
        let opportunity = match (sales, potential) {
            (Some(s), Some(p)) => (p - s).max(0.0),
            _ => 0.0,
        };
        let open = body_token(&o.body, "open")
            .filter(|v| *v != "none")
            .map(String::from);
        let close = body_token(&o.body, "close")
            .filter(|v| *v != "none")
            .map(String::from);
        let service_min = body_token(&o.body, "service_minutes")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(cfg.default_service);
        candidates.push(RouteStop {
            id: o.subject.clone(),
            name: body_token(&o.body, "name")
                .unwrap_or_default()
                .replace('_', " "),
            city: body_token(&o.body, "city")
                .unwrap_or_default()
                .replace('_', " "),
            lat,
            lon,
            opportunity,
            leg_km: 0.0,
            open,
            close,
            service_min,
            arrive: String::new(),
            wait_min: 0,
            late: false,
        });
    }
    let considered = candidates.len();
    candidates.sort_by(|a, b| {
        b.opportunity
            .partial_cmp(&a.opportunity)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    if max_stops > 0 && candidates.len() > max_stops {
        candidates.truncate(max_stops);
    }
    // Cost of an order: driving minutes + 0.25 × waiting + 5 × lateness minutes.
    let cost = |order: &[usize]| -> f64 {
        let mut t = cfg.day_start as f64;
        let mut prev = hq;
        let mut total = 0.0;
        for &i in order {
            let c = &candidates[i];
            let leg_km = haversine_km(prev, (c.lat, c.lon)) * 1.25;
            let drive_min = leg_km / cfg.speed_kmh * 60.0;
            let arrival = t + drive_min;
            let open = c
                .open
                .as_deref()
                .and_then(parse_hhmm)
                .map(f64::from)
                .unwrap_or(0.0);
            let start = arrival.max(open);
            let wait = start - arrival;
            let late = c
                .close
                .as_deref()
                .and_then(parse_hhmm)
                .map(|close| (start + c.service_min as f64 - close as f64).max(0.0))
                .unwrap_or(0.0);
            t = start + c.service_min as f64;
            total += drive_min + 0.25 * wait + 5.0 * late;
            prev = (c.lat, c.lon);
        }
        total
    };
    let mut order: Vec<usize> = Vec::with_capacity(candidates.len());
    let mut remaining: Vec<usize> = (0..candidates.len()).collect();
    let mut at = hq;
    while !remaining.is_empty() {
        let mut best = 0usize;
        let mut best_d = f64::INFINITY;
        for (idx, &ci) in remaining.iter().enumerate() {
            let d = haversine_km(at, (candidates[ci].lat, candidates[ci].lon));
            if d < best_d {
                best_d = d;
                best = idx;
            }
        }
        let ci = remaining.remove(best);
        order.push(ci);
        at = (candidates[ci].lat, candidates[ci].lon);
    }
    let mut improved = true;
    let mut passes = 0;
    while improved && passes < 60 {
        improved = false;
        passes += 1;
        for i in 0..order.len() {
            for j in (i + 2)..order.len() {
                let mut candidate = order.clone();
                candidate[i + 1..=j].reverse();
                if cost(&candidate) + 1e-9 < cost(&order) {
                    order = candidate;
                    improved = true;
                }
            }
        }
    }
    let mut prev = hq;
    let mut t = cfg.day_start as f64;
    let mut total_km = 0.0;
    let mut stops = Vec::with_capacity(order.len());
    let mut late_stops = 0usize;
    let mut unplaced = 0usize;
    for (pos, &i) in order.iter().enumerate() {
        let mut c = candidates[i].clone();
        let leg = haversine_km(prev, (c.lat, c.lon)) * 1.25;
        let drive_min = leg / cfg.speed_kmh * 60.0;
        let arrival = t + drive_min;
        let open = c
            .open
            .as_deref()
            .and_then(parse_hhmm)
            .map(f64::from)
            .unwrap_or(0.0);
        let start = arrival.max(open);
        let wait = (start - arrival).round() as u32;
        // Capacity: a stop that cannot finish inside the day stays unplaced
        // (with the rest), instead of producing an impossible plan.
        if start + c.service_min as f64 > cfg.day_end as f64 {
            unplaced = order.len() - pos;
            break;
        }
        c.leg_km = (leg * 10.0).round() / 10.0;
        c.arrive = fmt_hhmm(start.round() as u32);
        c.wait_min = wait;
        c.late = c
            .close
            .as_deref()
            .and_then(parse_hhmm)
            .map(|close| start + c.service_min as f64 > close as f64)
            .unwrap_or(false);
        if c.late {
            late_stops += 1;
        }
        total_km += leg;
        t = start + c.service_min as f64;
        prev = (c.lat, c.lon);
        stops.push(c);
    }
    RoutePlan {
        rep: rep.to_string(),
        hq,
        stops,
        total_km: (total_km * 10.0).round() / 10.0,
        drive_hours: ((total_km / cfg.speed_kmh) * 100.0).round() / 100.0,
        considered,
        skipped_no_coords,
        day_start: fmt_hhmm(cfg.day_start),
        day_end: fmt_hhmm(cfg.day_end),
        capacity_minutes: cfg.day_end.saturating_sub(cfg.day_start),
        used_minutes: (t - cfg.day_start as f64).max(0.0).round() as u32,
        late_stops,
        unplaced,
        method: "nearest-neighbour + 2-opt (open path; cost = drive + 0.25×wait + 5×late minutes)",
        note:
            "HEURISTIC, not optimal: windows and day capacity are respected; verify before dispatch",
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use physis_kernel::Observation;

    fn obs(subject: &str, body: &str) -> Observation {
        Observation::new("distribution", subject).with_body(body)
    }

    #[test]
    fn route_prefers_nearest_and_counts_missing_coords() {
        let snap = physis_query::Snapshot {
            observations: vec![
                obs(
                    "store:a",
                    "name=A city=X lat=45.550 lon=12.240 rep=r1 sales_90d=0 potential_90d=10000",
                ),
                obs(
                    "store:b",
                    "name=B city=Y lat=45.800 lon=12.500 rep=r1 sales_90d=0 potential_90d=10000",
                ),
                obs(
                    "store:c",
                    "name=C city=Z lat=45.500 lon=12.260 rep=r2 sales_90d=0 potential_90d=9000",
                ),
                obs(
                    "store:d",
                    "name=D city=W rep=r1 sales_90d=0 potential_90d=5000",
                ),
            ],
            ..Default::default()
        };
        let plan = plan_route(&snap, "r1", 5, (45.561, 12.235));
        assert_eq!(plan.stops.len(), 2, "only located r1 stores are planned");
        assert_eq!(
            plan.skipped_no_coords, 1,
            "missing coords are counted, not invented"
        );
        assert_eq!(plan.stops[0].id, "store:a", "nearest to HQ goes first");
        assert!(plan.total_km > 0.0);
        assert_eq!(plan.considered, 2);
    }

    #[test]
    fn route_max_stops_keeps_highest_opportunity() {
        let snap = physis_query::Snapshot {
            observations: vec![
                obs(
                    "store:a",
                    "name=A city=X lat=45.550 lon=12.240 rep=r1 sales_90d=1000 potential_90d=2000",
                ),
                obs(
                    "store:b",
                    "name=B city=Y lat=45.800 lon=12.500 rep=r1 sales_90d=1000 potential_90d=40000",
                ),
            ],
            ..Default::default()
        };
        let plan = plan_route(&snap, "r1", 1, (45.561, 12.235));
        assert_eq!(plan.stops.len(), 1);
        assert_eq!(
            plan.stops[0].id, "store:b",
            "higher opportunity wins the cut"
        );
    }
}

#[cfg(test)]
mod route_window_tests {
    use super::*;
    use physis_kernel::Observation;

    fn store(id: &str, lat: f64, lon: f64, body: &str) -> Observation {
        Observation::new("distribution", format!("store:{id}")).with_body(format!(
            "name={id} city=X lat={lat} lon={lon} rep=r1 {body}"
        ))
    }

    #[test]
    fn windows_make_the_plan_wait_for_opening() {
        let snap = physis_query::Snapshot {
            observations: vec![store(
                "a",
                45.561,
                12.235,
                "sales_90d=0 potential_90d=1000 open=10:00 close=11:00 service_minutes=60",
            )],
            ..Default::default()
        };
        let cfg = RouteConfig {
            default_service: 30,
            ..Default::default()
        };
        let plan = plan_route_with(&snap, "r1", 5, (45.561, 12.235), &cfg);
        assert_eq!(plan.stops.len(), 1);
        assert_eq!(plan.stops[0].arrive, "10:00", "must wait for the window");
        assert!(plan.stops[0].wait_min > 0);
        assert!(!plan.stops[0].late);
    }

    #[test]
    fn a_stop_that_cannot_fit_the_day_is_unplaced_not_dropped() {
        let snap = physis_query::Snapshot {
            observations: vec![
                store(
                    "a",
                    45.561,
                    12.235,
                    "sales_90d=0 potential_90d=1000 service_minutes=60",
                ),
                store(
                    "b",
                    45.565,
                    12.240,
                    "sales_90d=0 potential_90d=900 service_minutes=60",
                ),
                store(
                    "c",
                    45.570,
                    12.245,
                    "sales_90d=0 potential_90d=800 service_minutes=60",
                ),
            ],
            ..Default::default()
        };
        let cfg = RouteConfig {
            day_start: 8 * 60,
            day_end: 9 * 60 + 30,
            default_service: 60,
            ..Default::default()
        };
        let plan = plan_route_with(&snap, "r1", 5, (45.561, 12.235), &cfg);
        assert!(plan.stops.len() < 3);
        assert!(
            plan.unplaced >= 1,
            "rest of the day must be reported as unplaced"
        );
    }

    #[test]
    fn closing_before_service_ends_flags_late() {
        let snap = physis_query::Snapshot {
            observations: vec![store(
                "a",
                45.561,
                12.235,
                "sales_90d=0 potential_90d=1000 open=08:00 close=08:30 service_minutes=60",
            )],
            ..Default::default()
        };
        let plan = plan_route_with(&snap, "r1", 5, (45.561, 12.235), &RouteConfig::default());
        assert_eq!(plan.stops.len(), 1);
        assert!(plan.stops[0].late, "finish after close must be late");
        assert_eq!(plan.late_stops, 1);
    }
}

#[cfg(test)]
mod embedder_scope_tests {
    use super::Runtime;
    use physis_config::env::Env;
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    struct MapEnv(BTreeMap<&'static str, &'static str>);

    impl Env for MapEnv {
        fn get_raw(&self, key: &str) -> Option<OsString> {
            self.0.get(key).map(OsString::from)
        }
    }

    /// Encoder-on-default scopes the AUTO-selected backend to memory ranking:
    /// context compilation/search stay offline unless `PHYSIS_EMBEDDER` names
    /// a backend. A world-sized embed on every packet is not a default worth
    /// paying — measured 2026-11-06: `physis-hud --snapshot` spent >30 min
    /// embedding candidates when this gate was missing.
    #[test]
    fn compilation_needs_an_explicit_embedder() {
        assert!(!Runtime::embedder_explicit_in(&MapEnv(BTreeMap::new())));
        // "Set but empty means unset" is the workspace-wide env contract.
        assert!(!Runtime::embedder_explicit_in(&MapEnv(BTreeMap::from([(
            "PHYSIS_EMBEDDER",
            "  "
        ),]))));
        assert!(Runtime::embedder_explicit_in(&MapEnv(BTreeMap::from([(
            "PHYSIS_EMBEDDER",
            "ollama"
        ),]))));
        // Explicit lexical is still explicit; `semantic` stays false, so the
        // compiler receives no embedder either way.
        assert!(Runtime::embedder_explicit_in(&MapEnv(BTreeMap::from([(
            "PHYSIS_EMBEDDER",
            "rp"
        ),]))));
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Runtime) {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        (dir, rt)
    }

    /// `Runtime::load` reuses a built snapshot while both observation and
    /// event log stamps (length + mtime) are unchanged, and rebuilds when
    /// either log moves. Keyed by the canonical tree path.
    #[test]
    fn cache_rebuilds_when_observation_log_grows_and_is_stable_when_idle() {
        let (dir, rt) = fixture();
        let first = Runtime::load(dir.path()).unwrap();
        let n = first.snap.observations.len();

        // Append an observation straight to the log: this moves the
        // observations stamp, so a subsequent load must rebuild rather than
        // serve the stale cached snapshot.
        rt.append_receipt("test", "cache:invalidation:probe")
            .expect("append_receipt writes to the log");

        let invalidated = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            invalidated.snap.observations.len(),
            n + 1,
            "cache must rebuild after the log grows",
        );

        // Load again with no further writes: cache hit, same snapshot.
        let cached = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            cached.snap.observations.len(),
            invalidated.snap.observations.len(),
            "cache must hold steady once the log is idle",
        );
    }

    /// ONT-06: an alias declared by a `doc:` observation appended after the
    /// cache was written must resolve on the warm-cache load path, not only on
    /// a cold fold (the cache-hit arm re-derives aliases from the re-read log).
    #[test]
    fn warm_cache_resolves_an_alias_appended_after_the_cache() {
        let (dir, rt) = fixture();
        let first = Runtime::load(dir.path()).unwrap();
        assert!(
            physis_query::engine::name_candidates(&first.snap, "alpha-probe").is_empty(),
            "the alias is not declared yet"
        );

        physis_store::append_observation(
            &rt.paths,
            physis_kernel::Observation::new("doc", "doc:alias:probe")
                .with_body("declared alias")
                .prop("alias", "alpha-probe = symbol:probe::alpha")
                .by("test"),
        )
        .expect("append the declaring observation");

        let warm = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            physis_query::engine::name_candidates(&warm.snap, "alpha-probe"),
            vec!["symbol:probe::alpha".to_string()],
            "a warm-cache load must surface the alias appended after the cache"
        );
    }

    fn write_ontology(tree: &std::path::Path, cardinality: &str) {
        let ontology = physis_ontology::Ontology::new("warm-cache")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                cardinality,
            )
            .finalize();
        std::fs::create_dir_all(tree.join(".physis")).unwrap();
        std::fs::write(
            tree.join(".physis").join("ontology.json"),
            serde_json::to_string(&ontology).unwrap(),
        )
        .unwrap();
    }

    /// The audit's counterexample: edit the ontology, reopen in the same
    /// process, and the warm cache served the pre-edit verdict because it only
    /// compared log stamps (ONT-02).
    #[test]
    fn cache_rebuilds_when_only_the_ontology_changes() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        // Two targets from one source: a functional bound reports one
        // violation, an unbounded one reports none.
        let rel = "rel|CALLS|symbol:m1:a|symbol:m1:b";
        let rel2 = "rel|CALLS|symbol:m1:a|symbol:m1:c";
        write_ontology(dir.path(), "0..1");
        physis_store::append_observations(
            &physis_store::StorePaths::for_tree(dir.path()),
            [
                physis_kernel::Observation::new("host", rel).by("test"),
                physis_kernel::Observation::new("host", rel2).by("test"),
            ],
        )
        .unwrap();

        let strict = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            strict.snap.contradictions.len(),
            1,
            "the functional bound must be reported: {:?}",
            strict.snap.contradictions
        );

        // Same log, different schema.
        write_ontology(dir.path(), "n");
        let relaxed = Runtime::load(dir.path()).unwrap();
        assert!(
            relaxed.snap.contradictions.is_empty(),
            "the warm cache served a verdict from the previous ontology: {:?}",
            relaxed.snap.contradictions
        );
    }
}

#[cfg(test)]
mod remote_host_tests {
    use super::*;

    #[test]
    fn remote_scan_enters_world_and_local_scans_do_not_delete_it() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::load(dir.path()).unwrap();
        let scan = vec![
            physis_kernel::Observation::new("host", "machine:air"),
            physis_kernel::Observation::new("host", "iface:air:eth0").with_body("state:up"),
            physis_kernel::Observation::new("host", "rel|ATTACHES|machine:air|iface:air:eth0"),
            physis_kernel::Observation::new("host", "scan:host:ifaces").with_body("complete"),
        ];
        let receipt = rt.ingest_remote_host("air", &scan).unwrap();
        assert!(receipt.subject.starts_with("scan:air:"));
        let loaded = Runtime::load(dir.path()).unwrap();
        assert!(loaded.snap.entities.contains_key("iface:air:eth0"));
        let pending =
            physis_query::ingest::pending_observations(&loaded.snap.observations, &[], false, true);
        assert!(!pending.iter().any(|o| o.subject.contains("air:eth0")));
        let mut invalid = scan.clone();
        invalid.push(physis_kernel::Observation::new("host", "iface:omo:eth0"));
        assert!(rt.ingest_remote_host("air", &invalid).is_err());

        let removed = vec![scan[0].clone(), scan[3].clone()];
        rt.ingest_remote_host("air", &removed).unwrap();
        let updated = Runtime::load(dir.path()).unwrap();
        assert!(!updated.snap.entities.contains_key("iface:air:eth0"));
        rt.ingest_remote_host("air", &scan).unwrap();
        assert!(Runtime::load(dir.path())
            .unwrap()
            .snap
            .entities
            .contains_key("iface:air:eth0"));
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;
    #[test]
    fn a_code_subject_is_prefixed_at_the_path() {
        assert_eq!(
            namespace_subject(0, "src/lib.rs#12:fn alpha"),
            "r0:src/lib.rs#12:fn alpha"
        );
    }
    #[test]
    fn rel_endpoints_are_prefixed_whole() {
        assert_eq!(
            namespace_subject(0, "rel|CALLS|src/lib.rs::run|run"),
            "rel|CALLS|r0:src/lib.rs::run|r0:run"
        );
    }
    #[test]
    fn a_bare_endpoint_is_prefixed() {
        assert_eq!(
            namespace_subject(0, "rel|IMPORTS|src/lib.rs|helper"),
            "rel|IMPORTS|r0:src/lib.rs|r0:helper"
        );
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    use physis_kernel::Observation;

    /// Fixture: a tiny observed tree in a temp dir.
    fn fixture() -> (tempdir::TempDir, Runtime) {
        let dir = tempdir::TempDir::new("physis-write-test").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        (dir, rt)
    }

    #[test]
    fn deletion_emits_a_tombstone_and_the_world_rebuilds_without_it() {
        let (dir, _rt) = fixture();
        // The file and its symbol are in the world.
        let before = Runtime::load(dir.path()).unwrap();
        assert!(before.snap.entities.contains_key("file:src/lib.rs"));
        assert!(
            before
                .snap
                .entities
                .keys()
                .any(|k| k.contains("symbol:src/lib.rs")),
            "symbol exists before deletion"
        );

        std::fs::remove_file(dir.path().join("src/lib.rs")).unwrap();
        let (after, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();

        // The removal is first-class evidence, not a silent absence.
        let (obs, _) = physis_store::load_observations(&after.paths.observations());
        assert!(
            obs.iter()
                .any(|o| o.source.0 == "fs" && o.subject == "removed:file:src/lib.rs"),
            "a tombstone observation must be appended"
        );
        // The world rebuild drops the file, its symbols, and every edge
        // touching them — consistently, not partially.
        assert!(!after.snap.entities.contains_key("file:src/lib.rs"));
        assert!(
            !after
                .snap
                .entities
                .keys()
                .any(|k| k.contains("symbol:src/lib.rs")),
            "removed file takes its symbols with it: {:?}",
            after
                .snap
                .entities
                .keys()
                .filter(|k| k.contains("lib.rs"))
                .collect::<Vec<_>>()
        );
        assert!(
            !after
                .snap
                .edges
                .iter()
                .any(|e| e.source.0.contains("lib.rs") || e.target.0.contains("lib.rs")),
            "no edge may point at a removed object"
        );

        // Idempotent: re-observing the still-missing file appends no second
        // tombstone (same subject+body, deduped).
        let tombstones = |rt: &Runtime| {
            physis_store::load_observations(&rt.paths.observations())
                .0
                .iter()
                .filter(|o| o.subject == "removed:file:src/lib.rs")
                .count()
        };
        let n1 = tombstones(&after);
        let (again, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert_eq!(
            tombstones(&again),
            n1,
            "unchanged absence must not re-append"
        );

        // Recreate: the file is alive again, evidence-based, no manual fixup.
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn gamma() {}\n").unwrap();
        let (revived, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert!(
            revived.snap.entities.contains_key("file:src/lib.rs"),
            "recreate after delete revives the entity (last write wins)"
        );
    }

    #[test]
    fn same_size_edit_re_enters_the_world() {
        // The bug this guards: with a size-only `fs` body, the store's
        // (source, subject, body) dedupe swallowed a same-size edit — the
        // watcher fired, observe ran, nothing was appended, the world stayed
        // stale. The content hash in the body closes it.
        let dir = tempdir::TempDir::new("physis-samesize").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.txt"), "aaaa\n").unwrap();
        let (rt1, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        let fs_obs = |rt: &Runtime| {
            physis_store::load_observations(&rt.paths.observations())
                .0
                .iter()
                .filter(|o| o.source.0 == "fs" && o.subject == "file:src/a.txt")
                .count()
        };
        let before = fs_obs(&rt1);

        std::fs::write(dir.path().join("src/a.txt"), "bbbb\n").unwrap();
        let (rt2, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert!(
            fs_obs(&rt2) > before,
            "a same-size content edit must append a new observation, not be deduped away"
        );

        // And an unchanged tree stays quiet: no new observation, no churn.
        let quiet = fs_obs(&rt2);
        let (rt3, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert_eq!(fs_obs(&rt3), quiet, "unchanged content must not re-append");
    }

    /// S19 acceptance: a warm session reuses the packet, a changed dependency
    /// misses, and the miss names the delta that invalidated it.
    #[test]
    fn a_warm_session_reuses_then_names_the_invalidating_delta() {
        let (dir, rt) = fixture();

        let first = rt.compile_context("alpha", 400, None);
        assert!(!first.stats.cache_hit, "the first compile is a miss");
        assert!(
            !first.assembled.is_empty(),
            "the packet must carry content: {first:?}"
        );

        // A pure read session: same query, nothing changed → the packet is
        // served from the cache, with the same content.
        let second = rt.compile_context("alpha", 400, None);
        assert!(second.stats.cache_hit, "a pure read session reuses");
        assert_eq!(first.assembled, second.assembled, "no stale content");
        assert!(
            second.stats.saved_tokens > 0,
            "the reuse must report what it saved: {second:?}",
        );

        // Now the dependency moves: a delegate edits the file, the world
        // records the delta, and the next compile must miss and say which
        // delta invalidated the cache.
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "pub fn alpha() {}\npub fn beta() {}\n",
        )
        .unwrap();
        let items = vec![
            "command: cargo test --offline".to_string(),
            "status: ok".to_string(),
        ];
        let (rt2, _receipt) = rt
            .ingest_delegate_result_in("jev-review", &items, "the alpha check fails")
            .unwrap();

        let third = rt2.compile_context("alpha", 400, None);
        assert!(!third.stats.cache_hit, "a changed dependency must miss");
        assert!(
            third.stats.cache_invalidated >= 1,
            "the miss must be counted: {third:?}"
        );
        let invalidator = third
            .stats
            .invalidated_by
            .clone()
            .expect("the miss must name the invalidating delta");
        assert!(
            invalidator.starts_with("delta:"),
            "the invalidator is a delta: {invalidator}"
        );
    }

    /// S18 acceptance: a passing delegate records a verified transition and
    /// enqueues a *quarantined* rule; the rule cannot fire before activation.
    #[test]
    fn a_passing_delegate_records_a_transition_and_a_quarantined_rule() {
        let (_dir, rt) = fixture();
        let items = vec![
            "adapter: jev-review".to_string(),
            "command: cargo test --offline".to_string(),
            "status: ok".to_string(),
        ];
        let (rt2, _receipt) = rt
            .ingest_delegate_result_in("jev-review", &items, "the alpha check fails")
            .unwrap();

        let transition = rt2
            .snap
            .observations
            .iter()
            .find(|o| o.subject.starts_with("transition:"))
            .expect("a verified transition must be observed");
        let body: serde_json::Value =
            serde_json::from_str(transition.body.trim()).expect("transition body is JSON");
        assert_eq!(body["state_before"], "the alpha check fails");
        assert_eq!(body["outcome"], "success");
        assert_eq!(body["action"], "cargo test --offline");

        let rule_obs = rt2
            .snap
            .observations
            .iter()
            .find(|o| o.subject.starts_with("compiled-rule:"))
            .expect("a quarantined rule must be enqueued");
        let rule: physis_cognition::CompiledRule =
            serde_json::from_str(rule_obs.body.trim()).expect("rule body is JSON");
        assert!(!rule.validated, "an enqueued rule is quarantined");
        assert_eq!(rule.rule.pattern, "the alpha check fails");
        assert_eq!(rule.rule.candidate_id, "cargo test --offline");

        // It cannot fire: the cascade sees a matching pattern but the rule is
        // not activated, so the compiled backend must not answer.
        use crate::cognition::{OptionCandidate, State};
        let state = State {
            description: "the alpha check fails".into(),
            refs: vec![],
            metrics: std::collections::BTreeMap::new(),
        };
        let options = vec![OptionCandidate {
            id: "cargo test --offline".into(),
            semantic_description: "run the offline test suite".into(),
            tags: vec!["test".into()],
        }];
        let trace = rt2.decide(state, options);
        assert!(
            !trace.decision.backend.starts_with("compiled:"),
            "a quarantined rule must not fire: {}",
            trace.decision.backend
        );
    }

    /// S18 acceptance: the telemetry counters move — a refusal is counted while
    /// the rule is quarantined, and an explicit activation counts a promotion.
    #[test]
    fn telemetry_counts_refusals_and_explicit_promotions() {
        let (_dir, rt) = fixture();
        let items = vec![
            "command: cargo test --offline".to_string(),
            "status: ok".to_string(),
        ];
        let (rt2, _receipt) = rt
            .ingest_delegate_result_in("jev-review", &items, "the alpha check fails")
            .unwrap();

        use crate::cognition::{OptionCandidate, State};
        let state = || State {
            description: "the alpha check fails".into(),
            refs: vec![],
            metrics: std::collections::BTreeMap::new(),
        };
        let options = || {
            vec![OptionCandidate {
                id: "cargo test --offline".into(),
                semantic_description: "run the offline test suite".into(),
                tags: vec!["test".into()],
            }]
        };

        let before = rt2.cognition_snapshot();
        rt2.decide(state(), options());
        let after = rt2.cognition_snapshot();
        assert!(
            after.compiled_refusals > before.compiled_refusals,
            "a matching quarantined rule must count as a refusal: {before:?} -> {after:?}"
        );

        assert!(
            rt2.activate_compiled_rule("the alpha check fails").unwrap(),
            "the rule is in the world, so it can be activated"
        );
        let promoted = rt2.cognition_snapshot();
        assert_eq!(
            promoted.compiled_promotions,
            after.compiled_promotions + 1,
            "an explicit activation is one promotion: {promoted:?}"
        );
        // Activated is not the same as cleared for traffic: the engine still
        // wants the measured replay gate, so the rule stays quiet for now.
        let trace = rt2.decide(state(), options());
        assert!(
            !trace.decision.backend.starts_with("compiled:"),
            "an activated rule still waits for its measured replays: {}",
            trace.decision.backend
        );
    }

    #[test]
    fn delegate_delta_names_removed_files() {
        let (dir, rt) = fixture();
        assert!(rt.snap.entities.contains_key("file:src/lib.rs"));
        // Simulate a delegate that deleted the file, then ingest its result.
        std::fs::remove_file(dir.path().join("src/lib.rs")).unwrap();
        let (_rt2, receipt) = rt
            .ingest_delegate_result("opencode", &["status: done".to_string()])
            .unwrap();
        assert_eq!(
            receipt.removed_files,
            vec!["file:src/lib.rs".to_string()],
            "the delta must name removals: {receipt:?}"
        );
        assert!(
            receipt.changed_files.is_empty(),
            "nothing changed, one file was removed"
        );
        let (obs, _) = physis_store::load_observations(&rt.paths.observations());
        let delta = obs
            .iter()
            .find(|o| o.source.0 == "delegate")
            .expect("delta observation");
        assert!(
            delta.body.contains("removed_files"),
            "evidence carries removals: {}",
            delta.body
        );
    }

    #[test]
    fn write_object_writes_observes_and_reports_delta() {
        let (_dir, rt) = fixture();
        let rec = rt
            .write_object("file:src/lib.rs", "pub fn alpha() {}\npub fn beta() {}\n")
            .unwrap();
        assert_eq!(
            rec.bytes_written,
            "pub fn alpha() {}\npub fn beta() {}\n".len()
        );
        assert!(
            rec.added_symbols.iter().any(|s| s == "beta"),
            "added: {:?}",
            rec.added_symbols
        );
        assert!(rec.observations_added > 0, "write must append observations");
        let content = std::fs::read_to_string(rt.tree.join("src/lib.rs")).unwrap();
        assert!(content.contains("beta"));
        // The write itself is in the log, with provenance.
        let (obs, _) = physis_store::load_observations(&rt.paths.observations());
        assert!(obs
            .iter()
            .any(|o| o.source.0 == "world" && o.subject == "write|src/lib.rs"));
    }

    #[test]
    fn write_receipt_id_resolves_to_undoable_action_and_world_observation() {
        let (dir, rt) = fixture();
        let original = "pub fn alpha() {}\n";
        let receipt = rt
            .write_object("file:src/lib.rs", "pub fn beta() {}\n")
            .unwrap();
        let action_id = receipt.action_id.as_deref().expect("action id");
        let engine = physis_act::ActEngine::new(dir.path());
        let transaction = engine
            .history()
            .unwrap()
            .into_iter()
            .find(|transaction| transaction.id == action_id)
            .expect("receipt points to persisted Act transaction");
        assert!(matches!(transaction.op, physis_act::Op::WriteFile { .. }));

        let (observations, _) = physis_store::load_observations(&rt.paths.observations());
        let write_observation = observations
            .iter()
            .find(|o| o.source.0 == "world" && o.subject == "write|src/lib.rs")
            .expect("canonical write observation");
        assert!(write_observation
            .body
            .contains(&format!("action_id:{action_id}")));

        engine.undo(Some(action_id)).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap(),
            original
        );
        let (fresh, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert!(fresh.snap.entities.contains_key("symbol:src/lib.rs::alpha"));
        assert!(!fresh.snap.entities.contains_key("symbol:src/lib.rs::beta"));
    }

    #[test]
    fn legacy_write_receipt_without_action_id_deserializes_as_unknown() {
        let (_dir, rt) = fixture();
        let receipt = rt
            .write_object("file:src/lib.rs", "pub fn beta() {}\n")
            .unwrap();
        let mut legacy = serde_json::to_value(receipt).unwrap();
        legacy.as_object_mut().unwrap().remove("action_id");

        let parsed: WriteReceipt = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.action_id, None);
    }

    /// The watcher fingerprint must see exactly what discovery indexes. After
    /// `target` stopped meaning "Cargo build dir" by name, a source file under
    /// Ansible's `_util/target/` was indexed once and then invisible to change
    /// detection: edits never re-observed.
    #[test]
    fn tree_fingerprint_sees_source_under_a_non_build_target_directory() {
        let dir = tempdir::TempDir::new("physis-fingerprint-target").unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.path().join("tools/target")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname=\"f\"\n").unwrap();
        std::fs::write(dir.path().join("target/debug/generated.rs"), "a").unwrap();
        let source = dir.path().join("tools/target/importer.py");
        std::fs::write(&source, "one").unwrap();

        let before = Runtime::tree_fingerprint(dir.path());
        std::fs::write(
            dir.path().join("target/debug/generated.rs"),
            "build output moved",
        )
        .unwrap();
        assert_eq!(
            Runtime::tree_fingerprint(dir.path()),
            before,
            "Cargo build output is not source; it must not trigger re-observation"
        );
        std::fs::write(&source, "source changed and grew").unwrap();
        assert_ne!(
            Runtime::tree_fingerprint(dir.path()),
            before,
            "an indexed source file outside the watch set would go stale silently"
        );
    }

    #[test]
    fn write_object_reports_partial_when_discovery_skips_target() {
        let (_dir, rt) = fixture();
        // `target` is skipped because a manifest marks it as Cargo build
        // output, not because of its name (Ansible keeps source under
        // `_util/target/`). Make the fixture an actual Cargo project.
        std::fs::write(
            rt.tree.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let (rt, _) = Runtime::observe(&rt.tree, &DiscoverConfig::default()).unwrap();
        let skipped_dir = rt.tree.join("target");
        std::fs::create_dir_all(&skipped_dir).unwrap();
        std::fs::write(skipped_dir.join("generated.txt"), "before").unwrap();

        let error = rt
            .write_object("file:target/generated.txt", "after")
            .unwrap_err()
            .to_string();

        assert!(error.contains("PARTIAL"), "{error}");
        let action_id = physis_act::ActEngine::new(_dir.path())
            .history()
            .unwrap()
            .into_iter()
            .find(|transaction| matches!(&transaction.op, physis_act::Op::WriteFile { path, .. } if path == "target/generated.txt"))
            .expect("partial write retains Act history")
            .id;
        assert!(error.contains(&action_id), "{error}");
        assert_eq!(
            std::fs::read_to_string(skipped_dir.join("generated.txt")).unwrap(),
            "after"
        );
    }

    #[test]
    fn write_object_reports_partial_when_post_write_discovery_truncates() {
        // The post-write re-observe sizes its walk budget to what the
        // snapshot's scan saw (+256 slack), so a tree that merely grew past
        // the default cap no longer false-positives. Truncation still
        // refuses: this fixture creates the gap the honest way — observe a
        // SMALL tree, then add more files than any budget covers before the
        // write, so the post-write scan genuinely cannot see the whole tree.
        let dir = tempdir::TempDir::new("physis-write-truncated-test").unwrap();
        let bulk = dir.path().join("bulk");
        std::fs::create_dir(&bulk).unwrap();
        std::fs::write(bulk.join("file-0000.txt"), "x").unwrap();
        let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert_eq!(rt.discovered_files, 1, "the one file; dirs are not files");

        for index in 0..8_400 {
            std::fs::write(bulk.join(format!("file-{index:04}.txt")), "x").unwrap();
        }

        let error = rt
            .write_object("file:bulk/file-0000.txt", "changed")
            .unwrap_err()
            .to_string();

        assert!(error.contains("PARTIAL"), "{error}");
        assert!(error.contains("truncated"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("bulk/file-0000.txt")).unwrap(),
            "changed"
        );
    }

    #[test]
    fn write_object_sizes_the_post_write_budget_to_the_tree_the_scan_saw() {
        // A repo that grew past the default 4000-file cap between scans must
        // still be writable: the budget follows the snapshot's own file
        // count. Found live when this repo crossed the cap and
        // demo-native-loop's canonical write began refusing.
        let dir = tempdir::TempDir::new("physis-write-grown-tree-test").unwrap();
        let bulk = dir.path().join("bulk");
        std::fs::create_dir(&bulk).unwrap();
        for index in 0..4_005 {
            std::fs::write(bulk.join(format!("file-{index:04}.txt")), "x").unwrap();
        }
        let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert_eq!(rt.discovered_files, 4_005, "the whole tree, under the cap");

        rt.write_object("file:bulk/file-0000.txt", "changed")
            .unwrap_or_else(|e| panic!("write must succeed on a grown tree: {e}"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("bulk/file-0000.txt")).unwrap(),
            "changed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_object_does_not_follow_precreated_tmp_symlink() {
        let (_dir, rt) = fixture();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "outside-original").unwrap();
        let tmp = rt.tree.join("src/lib.physis-tmp");
        std::os::unix::fs::symlink(outside.path(), &tmp).unwrap();

        rt.write_object("file:src/lib.rs", "pub fn alpha() {}\n")
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(outside.path()).unwrap(),
            "outside-original"
        );
        assert!(std::fs::symlink_metadata(&tmp)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn write_object_refuses_escape_and_non_file_ids() {
        let (_dir, rt) = fixture();
        assert!(rt.write_object("file:../escape.rs", "x").is_err());
        assert!(rt.write_object("symbol:foo", "x").is_err());
        assert!(
            rt.write_object("file:src/nope/deep.rs", "x").is_err(),
            "missing parent dir"
        );
        // Nothing was written outside the tree.
        assert!(!rt.tree.parent().unwrap().join("escape.rs").exists());
    }

    #[test]
    fn a_refused_write_leaves_a_refusal_observation() {
        let (_dir, rt) = fixture();
        // A directory where a file would go: Act preview blocks the write.
        std::fs::create_dir_all(rt.tree.join("src/blocked.rs")).unwrap();

        let error = rt.write_object("file:src/blocked.rs", "x").unwrap_err();
        assert!(error.to_string().contains("write refused"), "{error}");

        let (obs, _) = physis_store::load_observations(&rt.paths.observations());
        let refusal = obs
            .iter()
            .find(|o| o.subject == "write-refused|src/blocked.rs")
            .expect("a refused write must leave a record");
        assert!(
            refusal.body.contains("is a folder"),
            "body: {}",
            refusal.body
        );
        // The target is untouched.
        assert!(rt.tree.join("src/blocked.rs").is_dir());
    }

    /// A write is only the cause of the bytes that are there now. An external
    /// edit after the write must not leave the write at the head of the chain.
    #[test]
    fn a_write_superseded_by_an_external_edit_is_not_reported_as_the_cause() {
        let (_dir, rt) = fixture();
        std::fs::write(rt.tree.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        rt.write_object("file:src/lib.rs", "pub fn alpha() {}\npub fn beta() {}\n")
            .unwrap();
        // Somebody else edits the file. No event says so; only the scan sees it.
        std::fs::write(
            rt.tree.join("src/lib.rs"),
            "pub fn alpha() {}\npub fn gamma() {}\n",
        )
        .unwrap();
        super::Runtime::observe(&rt.tree, &physis_discover::DiscoverConfig::default()).unwrap();

        let (events, _) = physis_store::load_events(&rt.paths.events());
        let adapter = physis_kernel::lineage::CausalLineage::from_events(&events);
        let steps = adapter.lineage("file:src/lib.rs");
        assert!(
            !steps
                .iter()
                .any(|s| s.event.actor.0 == "agent:physis.write_object"),
            "the overwritten write must not be the cause of today's bytes: {steps:?}"
        );
        // The scan is what recorded the current state, so it is the honest answer.
        assert_eq!(steps[0].event.actor.0, "watcher:scan");
    }

    /// A failed causal append used to be forgotten: the scan index advanced
    /// anyway, so the next observe skipped the same files and the events were
    /// gone for good. Withholding the index makes the next pass retry them.
    #[test]
    fn a_failed_causal_append_does_not_advance_the_scan_index() {
        let dir = tempdir::TempDir::new("physis-scan-index-retry").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let paths = physis_store::StorePaths::for_tree(dir.path());
        paths.ensure().unwrap();
        // Make the event log unopenable for append. `load_events` then sees an
        // empty log, and the write side fails with EISDIR.
        std::fs::create_dir_all(paths.events()).unwrap();

        let (_rt, _found) =
            super::Runtime::observe(dir.path(), &physis_discover::DiscoverConfig::default())
                .expect("an observed world is not wrong because its causes were lost");

        assert!(
            !paths.root.join(super::SCAN_INDEX).exists(),
            "the index advanced over files whose causes were never recorded"
        );
    }

    #[test]
    fn a_write_records_the_causal_event_that_why_walks() {
        let (_dir, rt) = fixture();
        std::fs::write(rt.tree.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        rt.write_object("file:src/lib.rs", "pub fn alpha() {}\npub fn beta() {}\n")
            .unwrap();

        let (events, _) = physis_store::load_events(&rt.paths.events());
        let adapter = physis_kernel::lineage::CausalLineage::from_events(&events);
        let steps = adapter.lineage("file:src/lib.rs");
        assert!(
            !steps.is_empty(),
            "a write must leave a cause `physis why` can resolve"
        );
        // The write cause is in the chain, but it is no longer the newest: the
        // re-observe that follows the write appends its own scan event, and the
        // chain reports the latest. Both are real; assert both.
        assert!(
            steps
                .iter()
                .any(|s| s.event.actor.0 == "agent:physis.write_object"),
            "the write must be recorded: {steps:?}"
        );
        assert!(
            steps.iter().any(|s| s.event.cause.contains("action ")),
            "the write cause should name the action: {steps:?}"
        );
    }

    /// The same facts in a checkable form, without changing the body shape that
    /// existing readers parse.
    #[test]
    fn a_write_observation_carries_typed_facts_and_keeps_its_body() {
        let (_dir, rt) = fixture();
        std::fs::write(rt.tree.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let content = "pub fn alpha() {}\npub fn beta() {}\n";
        rt.write_object("file:src/lib.rs", content).unwrap();

        let (observations, _) = physis_store::load_observations(&rt.paths.observations());
        let write = observations
            .iter()
            .find(|o| o.subject == "write|src/lib.rs")
            .expect("a write observation");
        assert_eq!(write.get("kind"), Some("file"));
        assert_eq!(write.get("path"), Some("src/lib.rs"));
        assert_eq!(write.get("bytes"), Some(content.len().to_string().as_str()));
        assert!(write.get("action_id").is_some());
        assert!(
            write.body.starts_with("bytes:"),
            "body shape changed: {}",
            write.body
        );
    }

    #[test]
    fn write_symbol_replaces_only_that_symbol() {
        let (_dir, rt) = fixture();
        let before = "pub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    2\n}\n";
        std::fs::write(rt.tree.join("src/lib.rs"), before).unwrap();
        // The invariant, stated exactly: the bytes before the symbol and the
        // bytes after it are byte-identical after the write.
        let span = physis_discover::symbol_span("src/lib.rs", before, "beta").expect("beta");
        let (prefix, suffix) = (&before[..span.start], &before[span.end..]);

        let rec = rt
            .write_symbol(
                "symbol:src/lib.rs::beta",
                "pub fn beta() -> u8 {\n    99\n}\n",
            )
            .unwrap();

        let after = std::fs::read_to_string(rt.tree.join("src/lib.rs")).unwrap();
        // The symbol changed…
        assert!(after.contains("99"), "got {after}");
        assert!(!after.contains("    2\n"), "got {after}");
        // …and the bytes around it are provably the same bytes.
        assert!(after.starts_with(prefix), "prefix changed: {after}");
        assert!(after.ends_with(suffix), "suffix changed: {after}");
        // The write is still the canonical one: an observation and a receipt.
        assert!(rec.observations_added > 0);
        let (obs, _) = physis_store::load_observations(&rt.paths.observations());
        assert!(obs
            .iter()
            .any(|o| o.source.0 == "world" && o.subject == "write|src/lib.rs"));
    }

    #[test]
    fn write_symbol_refuses_an_unknown_symbol_and_leaves_the_file_alone() {
        let (_dir, rt) = fixture();
        let before = "pub fn alpha() {}\n";
        std::fs::write(rt.tree.join("src/lib.rs"), before).unwrap();
        assert!(rt
            .write_symbol("symbol:src/lib.rs::not_here", "pub fn not_here() {}")
            .is_err());
        assert_eq!(
            std::fs::read_to_string(rt.tree.join("src/lib.rs")).unwrap(),
            before
        );
    }

    #[test]
    fn write_object_refuses_private_state_paths() {
        let (_dir, rt) = fixture();
        assert!(rt.write_object("file:.physis-next/private", "x").is_err());
        assert!(rt
            .write_object("file:sub/.physis-act/private", "x")
            .is_err());
    }

    #[test]
    fn write_object_reports_partial_when_world_evidence_cannot_be_saved() {
        let (_dir, rt) = fixture();
        let observations = rt.paths.observations();
        std::fs::remove_file(&observations).unwrap();
        std::fs::create_dir(&observations).unwrap();

        let error = rt
            .write_object("file:src/lib.rs", "pub fn changed() {}\n")
            .unwrap_err()
            .to_string();

        assert!(error.contains("PARTIAL"), "{error}");
        let retained_id = physis_act::ActEngine::new(_dir.path())
            .history()
            .unwrap()
            .into_iter()
            .find(|transaction| matches!(&transaction.op, physis_act::Op::WriteFile { path, .. } if path == "src/lib.rs"))
            .expect("failed evidence write retains Act history");
        assert!(error.contains(&retained_id.id), "{error}");
        assert_eq!(
            std::fs::read_to_string(rt.tree.join("src/lib.rs")).unwrap(),
            "pub fn changed() {}\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_object_refuses_symlink_target_before_reading_it() {
        let (_dir, rt) = fixture();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "outside-original").unwrap();
        let target = rt.tree.join("src/link.rs");
        std::os::unix::fs::symlink(outside.path(), &target).unwrap();

        assert!(rt.write_object("file:src/link.rs", "replacement").is_err());
        assert_eq!(
            std::fs::read_to_string(outside.path()).unwrap(),
            "outside-original"
        );
    }

    #[test]
    fn write_symbol_refuses_a_non_symbol_id() {
        let (_dir, rt) = fixture();
        std::fs::write(rt.tree.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        assert!(rt.write_symbol("file:src/lib.rs", "x").is_err());
        assert!(rt.write_symbol("symbol:src/lib.rs", "x").is_err());
    }

    #[test]
    fn delegate_ingest_creates_queryable_delta_from_observed_files() {
        let (_dir, rt) = fixture();
        std::fs::write(
            rt.tree.join("src/lib.rs"),
            "pub fn alpha() {}\npub fn beta() {}\n",
        )
        .unwrap();

        let output = vec![
            "adapter: opencode".to_string(),
            "status: exit:0".to_string(),
            "changed src/lib.rs".to_string(),
        ];
        let (rt2, rec) = rt.ingest_delegate_result("opencode", &output).unwrap();

        assert_eq!(rec.status, "exit:0");
        assert!(rec.changed_files.iter().any(|f| f == "file:src/lib.rs"));
        assert!(
            rt2.snap
                .entities
                .contains_key(&format!("delta:{}", rec.delta_id)),
            "delta entity must be queryable"
        );
        assert!(rt2.snap.edges.iter().any(|e| {
            e.source == physis_kernel::ids::EntityId::new("file", "src/lib.rs")
                && e.predicate == physis_kernel::RelationType::ChangedIn
                && e.target == physis_kernel::ids::EntityId::new("delta", &rec.delta_id)
        }));
        let (events, _) = physis_store::load_events(&rt2.paths.events());
        assert!(
            events
                .iter()
                .any(|e| e.actor.0 == "agent:opencode" && !e.delta.is_empty()),
            "real delegate changes must advance the event log"
        );
    }

    #[test]
    fn delegate_result_crystallizes_hypothesis_observation() {
        let (_dir, rt) = fixture();
        std::fs::write(rt.tree.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();

        let (rt2, rec) = rt
            .ingest_delegate_result("opencode", &["status: done".to_string()])
            .unwrap();

        let (obs, _) = physis_store::load_observations(&rt2.paths.observations());
        let hyp = obs
            .iter()
            .find(|o| o.source.0 == "hypothesis")
            .expect("delegate result crystallises a hypothesis observation");
        assert_eq!(hyp.subject, format!("hypothesis:{}", rec.delta_id));
        assert!(
            hyp.body.contains("done"),
            "body carries delegate status: {}",
            hyp.body
        );
        assert!(
            rt2.snap
                .observations
                .iter()
                .any(|o| o.source.0 == "hypothesis"),
            "hypothesis surfaces in the snapshot the HUD history renders"
        );
    }

    #[test]
    fn reobserve_detects_content_change_as_new_observation() {
        let dir = tempdir::TempDir::new("physics-watch-test").unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let (rt1, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        let n1 = rt1.snap.observations.len();
        // Unchanged re-observe appends nothing.
        let (rt2, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert_eq!(
            rt2.snap.observations.len(),
            n1,
            "unchanged tree must not grow the log"
        );
        // Content change re-enters the log (watch_fs pattern).
        std::fs::write(dir.path().join("a.txt"), "changed").unwrap();
        let (rt3, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        assert!(
            rt3.snap.observations.len() > n1,
            "content change must append a new observation"
        );
    }

    #[test]
    fn host_observe_tombstones_a_vanished_process() {
        // Seed the store with a host process the live scan cannot see (fake
        // boot + a pid verified absent), then re-observe with the host pass:
        // the runtime must tombstone it exactly like a deleted file.
        let dir = tempdir::TempDir::new("physis-host-tombstone").unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        let cfg = DiscoverConfig {
            host: true,
            ..Default::default()
        };
        let (rt1, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        // A pid no real process holds right now.
        let mut ghost = 3_000_001u32;
        while Path::new(&format!("/proc/{ghost}")).exists() {
            ghost += 1;
        }
        let subject = format!("process:h0-test-boot:{ghost}");
        physis_store::append_observation(
            &rt1.paths,
            physis_kernel::Observation::new("host", &subject)
                .with_body("comm:ghost exe:- cwd:- ppid:0 start:1")
                .by("host_scan"),
        )
        .unwrap();
        let alive = Runtime::load(dir.path()).unwrap();
        assert!(
            alive
                .snap
                .entities
                .contains_key(&format!("process:h0-test-boot:{ghost}")),
            "seeded ghost process must be in the world before re-observe"
        );

        let (rt2, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        let (obs, _) = physis_store::load_observations(&rt2.paths.observations());
        assert!(
            obs.iter()
                .any(|o| o.source.0 == "host" && o.subject == format!("gone:{subject}")),
            "a vanished host process must get a gone: tombstone"
        );
        assert!(
            !rt2.snap
                .entities
                .contains_key(&format!("process:h0-test-boot:{ghost}")),
            "the tombstoned process must drop out of the rebuilt world"
        );
        // Real host state survives alongside: the machine entity stays.
        assert!(
            rt2.snap.entities.keys().any(|k| k.starts_with("machine:")),
            "the machine entity must survive a host re-observe"
        );
    }

    #[test]
    fn observe_records_latest_commit_even_when_returning_to_an_old_head() {
        let dir = tempdir::TempDir::new("physis-world-base").unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("a.rs"), "pub fn a() {}\n").unwrap();
        git(&["add", "a.rs"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "A",
        ]);
        let a = git(&["rev-parse", "HEAD"]);
        let cfg = DiscoverConfig::default();
        let (rt, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        let base = |rt: &Runtime| {
            rt.snap
                .observations
                .iter()
                .rev()
                .find(|o| o.source.0 == "git" && o.subject == "world-base")
                .map(|o| o.body.clone())
        };
        assert_eq!(
            base(&rt),
            Some(a.clone()),
            "observation must record its own HEAD"
        );
        std::fs::write(dir.path().join("a.rs"), "pub fn b() {}\n").unwrap();
        git(&["add", "a.rs"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "B",
        ]);
        let b = git(&["rev-parse", "HEAD"]);
        let loaded = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            base(&loaded),
            Some(a.clone()),
            "load must not rewrite recorded identity"
        );
        let answer = loaded.answer("what depends on missing", 20).join("\n");
        assert!(answer.contains("STALE WORLD"), "{answer}");
        let (fresh, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        assert_eq!(base(&fresh), Some(b));
        let (again, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        assert_eq!(fresh.snap.observations.len(), again.snap.observations.len());
        git(&["checkout", "-q", &a]);
        let (returned, _) = Runtime::observe(dir.path(), &cfg).unwrap();
        assert_eq!(base(&returned), Some(a));
    }

    #[test]
    fn empty_relation_answer_reports_unknown_recorded_identity() {
        let (_dir, rt) = fixture();
        for q in [
            "what depends on missing",
            "where is missing used",
            "show tests related to missing",
        ] {
            let answer = rt.answer(q, 20).join("\n");
            assert!(
                answer.contains("NO ") && answer.contains("recorded commit"),
                "{q}: {answer}"
            );
            assert!(!answer.contains("genuinely does not exist"));
        }
    }

    // Minimal tempdir to avoid a dev-dependency on the tempfile crate.
    mod tempdir {
        pub struct TempDir(std::path::PathBuf);
        impl TempDir {
            pub fn new(tag: &str) -> std::io::Result<Self> {
                let p = std::env::temp_dir().join(format!(
                    "{tag}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&p)?;
                Ok(Self(p))
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    /// A code subject is `{rel}#{lineno}:{kind} {name}`. Its first colon
    /// is the line number, not a kind tag, so the tag must go in front of
    /// the whole subject — on the path half that `build_snapshot` splits
    /// off at `#`. Namespacing after the first colon instead puts the tag
    /// inside the item half, and the file and symbol entities derived
    /// from the path come out un-namespaced: two roots that both contain
    /// `src/lib.rs` collapse into one entity, which is the collision
    /// this function exists to prevent.
    #[test]
    fn a_code_subject_namespaces_the_path_not_the_line() {
        let namespaced = namespace_subject(0, "src/lib.rs#12:fn alpha");
        assert_eq!(namespaced, "r0:src/lib.rs#12:fn alpha");
        let (path, _item) = namespaced.split_once('#').unwrap();
        assert_eq!(path, "r0:src/lib.rs");
    }

    #[test]
    fn two_roots_sharing_one_relative_path_do_not_collide_on_symbols() {
        let a = tempdir::TempDir::new("physis-row8-sym-a").unwrap();
        let b = tempdir::TempDir::new("physis-row8-sym-b").unwrap();
        std::fs::create_dir_all(a.path().join("src")).unwrap();
        std::fs::create_dir_all(b.path().join("src")).unwrap();
        std::fs::write(a.path().join("src/lib.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
        std::fs::write(b.path().join("src/lib.rs"), "pub fn beta() -> u32 { 2 }\n").unwrap();
        let cfg = physis_discover::DiscoverConfig::default();
        let roots = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        let snap = super::observe_roots(&roots, &cfg).unwrap();

        let alpha = snap
            .entities
            .keys()
            .filter(|k| k.contains("::alpha"))
            .collect::<Vec<_>>();
        let beta = snap
            .entities
            .keys()
            .filter(|k| k.contains("::beta"))
            .collect::<Vec<_>>();
        assert_eq!(
            alpha.len(),
            1,
            "alpha must exist exactly once, got {alpha:?}"
        );
        assert_eq!(beta.len(), 1, "beta must exist exactly once, got {beta:?}");
        assert!(
            alpha[0].contains("r0:") && !alpha[0].contains("r1:"),
            "alpha must belong to root 0: {}",
            alpha[0]
        );
        assert!(
            beta[0].contains("r1:") && !beta[0].contains("r0:"),
            "beta must belong to root 1: {}",
            beta[0]
        );
        // And every entity in the merged world must be attributable.
        for id in snap.entities.keys() {
            assert!(
                id.contains("r0:") || id.contains("r1:"),
                "entity not namespaced: {id}"
            );
        }
    }

    /// The gap phase 4 closed: observe now records a cause per changed file,
    /// so `why` answers on a freshly observed tree instead of UNKNOWN.
    #[test]
    fn observe_records_a_causal_event_per_changed_file() {
        let dir = tempdir::TempDir::new("physis-observe-cause").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}").unwrap();

        let (_rt, _found) =
            super::Runtime::observe(dir.path(), &physis_discover::DiscoverConfig::default())
                .unwrap();

        let chain = super::causal_chain(dir.path(), "file:src/lib.rs").unwrap();
        assert!(!chain.steps.is_empty(), "observe must leave a cause");
        assert_eq!(chain.steps[0].actor, "watcher:scan");
        assert_eq!(
            chain.steps[0].status, "OBSERVED",
            "provenance must make the step observed, not unknown"
        );
    }

    #[test]
    fn observe_roots_into_persists_a_namespaced_world() {
        let a = tempdir::TempDir::new("physis-roots-into-a").unwrap();
        let b = tempdir::TempDir::new("physis-roots-into-b").unwrap();
        std::fs::create_dir_all(a.path().join("src")).unwrap();
        std::fs::create_dir_all(b.path().join("src")).unwrap();
        std::fs::write(a.path().join("src/lib.rs"), "pub const A: u32 = 1;").unwrap();
        std::fs::write(b.path().join("src/lib.rs"), "pub const B: u32 = 2;").unwrap();
        let store = tempdir::TempDir::new("physis-roots-into-store").unwrap();

        let cfg = physis_discover::DiscoverConfig::default();

        // The two-run scenario the identity contract names as the real test
        // of stability: the roots are never passed together. Run 1 observes
        // root a alone; run 2 observes root b alone, into the SAME store.
        // The registry (roots.json) must hand b a fresh id and keep a's.
        let run1 =
            super::observe_roots_into(store.path(), &[a.path().to_path_buf()], &cfg).unwrap();
        assert!(run1.written > 0, "run 1 must write observations");
        let run2 =
            super::observe_roots_into(store.path(), &[b.path().to_path_buf()], &cfg).unwrap();
        assert!(run2.written > 0, "run 2 must write observations");

        let paths = physis_store::StorePaths::for_tree(store.path());
        let (rows, truncated) = physis_store::load_observations(&paths.observations());
        assert!(!truncated);
        assert_eq!(
            rows.len(),
            run1.written + run2.written,
            "every written row must load back"
        );
        // The namespacing survives the round trip, which is the whole point:
        // a merged world that only exists in memory cannot be queried later.
        assert!(rows.iter().any(|o| o.subject.starts_with("file:r0:")));
        assert!(rows.iter().any(|o| o.subject.starts_with("file:r1:")));
        // Both runs' worlds coexist: a's rows were not displaced by run 2.
        assert!(
            rows.iter()
                .any(|o| o.subject.starts_with("file:r0:") && o.subject.contains("lib.rs")),
            "run 1's namespaced rows survive run 2"
        );
        assert!(
            rows.iter()
                .any(|o| o.subject.starts_with("file:r1:") && o.subject.contains("lib.rs")),
            "run 2's namespaced rows land beside run 1's"
        );
    }

    /// Position is not identity: a stored world must mean the same thing when
    /// the same roots are named in the other order.
    #[test]
    fn stored_root_ids_follow_the_path_not_the_argument_order() {
        let a = tempdir::TempDir::new("physis-roots-order-a").unwrap();
        let b = tempdir::TempDir::new("physis-roots-order-b").unwrap();
        std::fs::create_dir_all(a.path().join("src")).unwrap();
        std::fs::create_dir_all(b.path().join("src")).unwrap();
        std::fs::write(a.path().join("src/lib.rs"), "pub fn alpha() {}").unwrap();
        std::fs::write(b.path().join("src/lib.rs"), "pub fn beta() {}").unwrap();
        let store = tempdir::TempDir::new("physis-roots-order-store").unwrap();
        let cfg = physis_discover::DiscoverConfig::default();

        let first = super::observe_roots_into(
            store.path(),
            &[a.path().to_path_buf(), b.path().to_path_buf()],
            &cfg,
        )
        .unwrap();
        let a_id = first.roots[0].0;
        let b_id = first.roots[1].0;
        assert_ne!(a_id, b_id);

        // Reversed arguments, same store.
        let second = super::observe_roots_into(
            store.path(),
            &[b.path().to_path_buf(), a.path().to_path_buf()],
            &cfg,
        )
        .unwrap();
        assert_eq!(
            second.roots[0].0, b_id,
            "b must keep the id it was first given"
        );
        assert_eq!(second.roots[1].0, a_id, "a must keep its id");

        // And the ids still resolve to the right trees.
        let snap = super::Runtime::load(store.path()).unwrap().snap;
        let alpha = snap
            .entities
            .keys()
            .find(|id| id.contains("::alpha"))
            .cloned()
            .unwrap_or_default();
        assert!(
            alpha.contains(&format!("r{a_id}:src/lib.rs")),
            "alpha must stay under a's id {a_id}: {alpha}"
        );
    }

    /// Without a tombstone the deleted file stays in the merged world forever:
    /// this path does not use the single-root scan index.
    #[test]
    fn a_file_deleted_from_a_root_is_tombstoned_on_the_next_merge() {
        let a = tempdir::TempDir::new("physis-roots-delete-a").unwrap();
        let b = tempdir::TempDir::new("physis-roots-delete-b").unwrap();
        std::fs::create_dir_all(a.path().join("src")).unwrap();
        std::fs::create_dir_all(b.path().join("src")).unwrap();
        std::fs::write(a.path().join("src/lib.rs"), "pub fn alpha() {}").unwrap();
        std::fs::write(a.path().join("src/gone.rs"), "pub fn doomed() {}").unwrap();
        std::fs::write(b.path().join("src/lib.rs"), "pub fn beta() {}").unwrap();
        let store = tempdir::TempDir::new("physis-roots-delete-store").unwrap();
        let cfg = physis_discover::DiscoverConfig::default();
        let roots = vec![a.path().to_path_buf(), b.path().to_path_buf()];

        let first = super::observe_roots_into(store.path(), &roots, &cfg).unwrap();
        assert_eq!(first.removed, 0, "nothing to remove on the first scan");

        std::fs::remove_file(a.path().join("src/gone.rs")).unwrap();
        let second = super::observe_roots_into(store.path(), &roots, &cfg).unwrap();
        assert_eq!(second.removed, 1, "the deleted file must be tombstoned");
        assert_eq!(second.roots[0].0, first.roots[0].0);

        let paths = physis_store::StorePaths::for_tree(store.path());
        let (rows, _) = physis_store::load_observations(&paths.observations());
        assert!(
            rows.iter()
                .any(|row| row.subject == "removed:file:r0:src/gone.rs"),
            "expected a namespaced tombstone, got: {:?}",
            rows.iter()
                .filter(|row| row.subject.contains("gone"))
                .map(|row| row.subject.clone())
                .collect::<Vec<_>>()
        );

        let snap = super::Runtime::load(store.path()).unwrap().snap;
        assert!(
            !snap
                .entities
                .keys()
                .any(|id| id.contains("gone.rs") && id.contains("symbol")),
            "a tombstoned file must leave the graph"
        );
    }

    #[test]
    fn observe_roots_namespaces_two_roots_without_collision() {
        let a = tempdir::TempDir::new("physis-row8-a").unwrap();
        let b = tempdir::TempDir::new("physis-row8-b").unwrap();
        std::fs::create_dir_all(a.path().join("src")).unwrap();
        std::fs::create_dir_all(b.path().join("src")).unwrap();
        std::fs::write(a.path().join("src/lib.rs"), "pub const A: u32 = 1;").unwrap();
        std::fs::write(b.path().join("src/lib.rs"), "pub const B: u32 = 2;").unwrap();
        let cfg = physis_discover::DiscoverConfig::default();
        let roots = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        let snap = super::observe_roots(&roots, &cfg).unwrap();

        let mut n0 = 0usize;
        let mut n1 = 0usize;
        for id in snap.entities.keys() {
            assert!(
                id.contains("r0:") || id.contains("r1:"),
                "entity not namespaced: {id}"
            );
            if id.contains("r0:") {
                n0 += 1;
            }
            if id.contains("r1:") {
                n1 += 1;
            }
        }
        assert!(n0 > 0, "root 0 must be represented in the merged snapshot");
        assert!(n1 > 0, "root 1 must be represented in the merged snapshot");
        for e in &snap.edges {
            assert!(
                e.source.0.contains("r0:") || e.source.0.contains("r1:"),
                "edge source unscoped: {}",
                e.source.0
            );
            assert!(
                e.target.0.contains("r0:") || e.target.0.contains("r1:"),
                "edge target unscoped: {}",
                e.target.0
            );
        }
        let a_file = snap
            .entities
            .keys()
            .any(|k| k.contains("r0:") && k.ends_with("src/lib.rs"));
        let b_file = snap
            .entities
            .keys()
            .any(|k| k.contains("r1:") && k.ends_with("src/lib.rs"));
        assert!(
            a_file && b_file,
            "same file on two roots must both survive namespaced"
        );
    }

    /// A multi-root scan owes one refusal list, tagged with the root it came
    /// from: two roots with a `.env` are two distinct omissions.
    #[test]
    fn multi_root_scan_tags_refusals_with_the_root_id() {
        let a = tempdir::TempDir::new("physis-roots-a").unwrap();
        let b = tempdir::TempDir::new("physis-roots-b").unwrap();
        for dir in [a.path(), b.path()] {
            std::fs::write(dir.join("notes.txt"), "readable\n").unwrap();
            std::fs::write(dir.join(".env"), "TOKEN=secret\n").unwrap();
        }
        let roots = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        let (snap, report) = super::observe_roots_reported(&roots, &Default::default()).unwrap();
        assert_eq!(report.files, 2, "one readable file per root");
        assert_eq!(
            report.refused,
            vec!["r0:.env".to_string(), "r1:.env".to_string()]
        );
        assert!(
            snap.observations
                .iter()
                .all(|o| !o.subject.contains(".env")),
            "a refused name is not in the merged world"
        );
    }

    /// A preview is a scan, not a publish: it reports what is there, names the
    /// files it refuses, and creates no store.
    #[test]
    fn intake_preview_reports_refusals_without_writing() {
        let d = tempdir::TempDir::new("physis-intake-preview").unwrap();
        std::fs::write(d.path().join("notes.txt"), "supplier list\n").unwrap();
        std::fs::write(d.path().join(".env"), "API_KEY=secret\n").unwrap();
        std::fs::write(d.path().join("server.pem"), "-----BEGIN-----\n").unwrap();

        let report = super::intake_preview(&[d.path().to_path_buf()], &Default::default());
        assert_eq!(report.files, 1, "refused names are not counted as files");
        let mut refused = report.refused.clone();
        refused.sort();
        assert_eq!(refused, vec![".env", "server.pem"]);
        assert!(!report.truncated);
        assert!(
            !d.path().join(".physis").exists(),
            "a preview must not create or touch a store"
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join(".env")).unwrap(),
            "API_KEY=secret\n",
            "the refused file is left exactly as it was"
        );
    }

    /// The facade traits shadow inherent methods of the same name. If Rust ever
    /// resolved `self.search(...)` inside `impl WorldView for Runtime` to the
    /// trait method instead of the inherent one, this would recurse until the
    /// stack overflowed. Calling both paths and asserting they agree pins the
    /// delegation down.
    #[test]
    fn facade_trait_methods_delegate_to_the_inherent_implementation() {
        use crate::facade::{Computer, ContextCompiler, WorldView};

        let d = tempdir::TempDir::new("physis-facade").unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(
            d.path().join("src/lib.rs"),
            "pub fn alpha() -> u32 { 1 }\npub fn beta() -> u32 { 2 }\n",
        )
        .unwrap();
        let cfg = physis_discover::DiscoverConfig::default();
        let (rt, _) = super::Runtime::observe(d.path(), &cfg).unwrap();

        // Read side: trait and inherent agree.
        let view: &dyn WorldView = &rt;
        assert_eq!(view.snapshot().entities.len(), rt.snap.entities.len());
        assert_eq!(view.embedder_status(), rt.embedder_status());

        let via_trait = view.search("alpha", 5);
        let via_inherent = rt.search("alpha", 5);
        assert_eq!(
            via_trait.len(),
            via_inherent.len(),
            "trait search must reach the same implementation as the inherent one"
        );
        assert!(!via_inherent.is_empty(), "fixture must be searchable");

        let ctx_trait = view.context("src/lib.rs", 400);
        let ctx_inherent = rt.context("src/lib.rs", 400);
        assert_eq!(ctx_trait.object, ctx_inherent.object);

        // Compile side.
        let cc: &dyn ContextCompiler = &rt;
        let c1 = cc.compile_context("alpha", 800, None);
        let c2 = rt.compile_context("alpha", 800, None);
        assert!(
            c1.assembled_tokens <= 800,
            "hard budget must hold through the trait"
        );
        assert_eq!(c1.assembled_tokens, c2.assembled_tokens);

        // The blanket trait applies to the concrete Runtime.
        let c: &dyn Computer = &rt;
        assert_eq!(c.snapshot().entities.len(), rt.snap.entities.len());
    }

    /// A DEV: pipeline observation appended directly to the store, the way
    /// scripts/dev-card.py and scripts/integrate.py write them.
    fn append_dev_note(paths: &physis_store::StorePaths, body: &str) {
        physis_store::append_observation(
            paths,
            Observation::new("mcp", "note:dev-pipeline:inconclusive")
                .with_body(body)
                .by("dev-pipeline"),
        )
        .unwrap();
    }

    #[test]
    fn why_cites_the_pipeline_records_for_a_card_it_names() {
        let dir = tempdir::TempDir::new("physis-why-pipeline").unwrap();
        let paths = physis_store::StorePaths::for_tree(dir.path());
        paths.ensure().unwrap();
        append_dev_note(
            &paths,
            "DEV: card dev-remember-ack gate python3 scripts/test-integrate.py exit 0 worker opencode pr https://github.com/ilPez00/physis-next/pull/150",
        );
        append_dev_note(
            &paths,
            "DEV: merged card dev-remember-ack pr https://github.com/ilPez00/physis-next/pull/150 commit 75cd205d5",
        );
        append_dev_note(&paths, "DEV: card dev-other gate x exit 1 pr https://x/1");
        // A pipeline row without a pr token still records the fact — with an
        // empty cause, because absence stays absence.
        append_dev_note(&paths, "DEV: card dev-foreign gate x exit 0");
        // Another producer's note is not the pipeline's record.
        physis_store::append_observation(
            &paths,
            Observation::new("mcp", "note:other-actor:inconclusive")
                .with_body("DEV: card dev-foreign gate x exit 0")
                .by("someone-else"),
        )
        .unwrap();
        for object in ["dev-remember-ack", "card:dev-remember-ack"] {
            let chain = causal_chain(dir.path(), object).unwrap();
            assert_eq!(
                chain.steps.len(),
                3,
                "both DEV rows for this card are steps for {object}, plus the produces hop"
            );
            assert!(chain.steps.iter().all(|s| s.actor == "dev-pipeline"));
            assert!(
                chain.steps.iter().all(|s| s.status == "OBSERVED"),
                "recorded, never certified"
            );
            assert!(
                chain.steps[..2].iter().all(|s| s
                    .cause
                    .starts_with("https://github.com/ilPez00/physis-next/pull/150")),
                "the pr url is the cause reference for the row steps"
            );
        }
        // Multi-hop (autodev P1 remainder): the merge row's commit token
        // becomes a `produces` hop on the card's chain — the card's record
        // names what it produced — and the commit entity itself answers
        // `why` via the merge row that produced it.
        let chain = causal_chain(dir.path(), "dev-remember-ack").unwrap();
        assert_eq!(
            chain.steps.len(),
            3,
            "dispatch + merge + the produces hop the merge row carries"
        );
        let hop = &chain.steps[2];
        assert_eq!(hop.mechanism, "produces");
        assert_eq!(hop.cause, "commit:75cd205d5");
        assert_eq!(hop.status, "OBSERVED");
        assert_eq!(hop.actor, "dev-pipeline");
        // The commit entity is now answerable: the merge row is its record.
        let chain = causal_chain(dir.path(), "commit:75cd205d5").unwrap();
        assert_eq!(chain.steps.len(), 1, "only the merge row names this commit");
        assert_eq!(chain.steps[0].mechanism, "remember");
        assert_eq!(
            chain.steps[0].cause,
            "https://github.com/ilPez00/physis-next/pull/150"
        );
        // A dispatch row carries no commit token, so it answers for no commit.
        let chain = causal_chain(dir.path(), "commit:deadbeef").unwrap();
        assert_eq!(chain.steps.len(), 1);
        assert_eq!(chain.steps[0].status, "UNKNOWN");

        // A card no DEV row names gets only the event log's explicit UNKNOWN
        // marker — absence stays absence, and the marker is not a pipeline
        // step.
        let chain = causal_chain(dir.path(), "dev-unrecorded").unwrap();
        assert_eq!(chain.steps.len(), 1);
        assert_eq!(chain.steps[0].status, "UNKNOWN");
        assert_eq!(chain.steps[0].actor, "unknown");
        // A pipeline row without a pr still counts, with an empty cause.
        let chain = causal_chain(dir.path(), "dev-foreign").unwrap();
        assert_eq!(chain.steps.len(), 1);
        assert_eq!(chain.steps[0].cause, "");
    }
}

#[cfg(test)]
mod tokenizer_discovery_tests {
    use super::*;
    use physis_config::env::from_pairs;

    #[test]
    fn tokenizer_dirs_prefer_the_explicit_root() {
        let e = from_pairs([("PHYSIS_TOKENIZER_DIR", "/a:/b"), ("HOME", "/h")]);
        let dirs = tokenizer_dirs(&e);
        assert_eq!(dirs, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    }

    #[test]
    fn tokenizer_dirs_fall_back_to_home_when_unset() {
        let e = from_pairs([("HOME", "/h")]);
        let dirs = tokenizer_dirs(&e);
        assert_eq!(dirs[0], PathBuf::from("/h/.local/share/physis/tokenizers"));
        assert_eq!(dirs.len(), 3);
    }

    #[test]
    fn blank_env_values_read_as_unset() {
        let e = from_pairs([("PHYSIS_TOKENIZER_DIR", ""), ("HOME", "   ")]);
        // blank per Env::get means unset → no explicit roots, no home
        assert!(tokenizer_dirs(&e).is_empty());
    }

    #[test]
    fn resolve_tokenizer_reports_a_honest_not_found() {
        let e = from_pairs([("HOME", "/nonexistent-physis-home")]);
        let err = resolve_tokenizer(&e, "no-such-weights-xyz");
        match err {
            Err(physis_query::TokenizerError::NotFound { name, tried }) => {
                assert_eq!(name, "no-such-weights-xyz");
                assert!(tried.iter().any(|t| t.contains("no candidate matched")));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod model_roles_tests {
    use super::*;
    use physis_cognition::{ModelRole, ModelStatus};

    #[test]
    fn default_load_registers_every_role_with_an_honest_verdict() {
        let reg = model_roles("random-projection", false, false, None, false, None);
        assert_eq!(reg.descriptors().len(), 5);
        let by_role = |role: ModelRole| {
            reg.descriptors()
                .iter()
                .find(|d| d.role == role)
                .unwrap_or_else(|| panic!("role {role:?} missing"))
        };
        // offline baseline: absent with the reason, never a fake model
        let e = by_role(ModelRole::Embed);
        assert_eq!(e.status, ModelStatus::Absent);
        assert!(e.id.starts_with("embed:"));
        assert!(e
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("offline baseline"));
        // scorer absent because tiny is not selected
        let s = by_role(ModelRole::Score);
        assert_eq!(s.status, ModelStatus::Absent);
        // tokenizer/reranker are request-scoped / flag-off rows
        assert_eq!(by_role(ModelRole::Tokenize).status, ModelStatus::Absent);
        assert_eq!(by_role(ModelRole::Rerank).status, ModelStatus::Absent);
    }

    #[test]
    fn loaded_and_gate_failed_verdicts_are_distinct() {
        // embedder gate failure (semantic_self_test) vs a loaded semantic leg
        let failed = model_roles("some-embedder:768", false, false, None, false, None);
        let e = failed
            .descriptors()
            .iter()
            .find(|d| d.role == ModelRole::Embed)
            .unwrap();
        assert_eq!(e.status, ModelStatus::GateFailed);
        assert!(e.note.clone().unwrap().contains("semantic_self_test"));

        let loaded = model_roles(
            "nomic-embed-text",
            true,
            true,
            Some("/models/c"),
            true,
            Some("ollama:lfm2.5-2.6b"),
        );
        let embed = loaded
            .descriptors()
            .iter()
            .find(|d| d.role == ModelRole::Embed)
            .unwrap();
        assert_eq!(embed.status, ModelStatus::Loaded);
        assert_eq!(embed.note, None);
        let causal = loaded
            .descriptors()
            .iter()
            .find(|d| d.id == "causal:smollm2-135m")
            .unwrap();
        assert_eq!(causal.status, ModelStatus::Loaded);
        assert_eq!(causal.path, "/models/c");
        // the language scorer carries the provider label and its role limit
        let lang = loaded
            .descriptors()
            .iter()
            .find(|d| d.id == "lang:ollama:lfm2.5-2.6b")
            .unwrap();
        assert_eq!(lang.status, ModelStatus::Loaded);
        assert!(lang
            .note
            .clone()
            .unwrap()
            .contains("selects among provided candidates only"));
    }

    #[test]
    fn tiny_selected_but_unresolved_provider_reads_as_absent_with_reason() {
        let reg = model_roles("random-projection", false, false, None, true, None);
        let lang = reg
            .descriptors()
            .iter()
            .find(|d| d.id == "lang:tiny")
            .unwrap();
        assert_eq!(lang.status, ModelStatus::Absent);
        let note = lang.note.clone().unwrap();
        let expected = if cfg!(feature = "llm") {
            "provider unresolved"
        } else {
            "feature llm not compiled"
        };
        assert!(note.contains(expected), "note: {note}");
    }
}

#[cfg(test)]
mod recall_tests {
    use super::{RecallSpec, Runtime};

    /// A note's prose is checked against the world: a path the world still
    /// knows passes, a deleted one is flagged, and a URL is not a citation.
    #[test]
    fn recall_flags_lost_citations_and_ignores_urls() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let mut note = physis_kernel::Observation::new("mcp", "note:agent:success")
            .with_body("fixed src/lib.rs, lost src/gone.rs, see https://example.com/x.rs");
        note.seq = 9_999;
        std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .push(note);

        let rows = rt.recall("fixed", 10, true, None, false);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].actor, "agent");
        assert_eq!(rows[0].outcome, "success");
        assert!(
            rows[0].stale.contains(&"src/gone.rs".to_string()),
            "{rows:?}"
        );
        // Encoder-on-by-default contract: a semantic request on a non-semantic
        // embedder degrades to the same rows the lexical ranking returns —
        // never refuses, never invents a different order.
        let degraded = rt.recall("fixed", 10, true, None, true);
        assert_eq!(format!("{degraded:?}"), format!("{rows:?}"));
        assert!(
            !rows[0].stale.contains(&"src/lib.rs".to_string()),
            "a live citation must not be flagged: {rows:?}"
        );
        assert!(
            !rows[0].stale.iter().any(|p| p.contains("example.com")),
            "a URL is not a repo citation: {rows:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Term matches rank above recency: two terms beat one, and the later note
    /// wins only when the scores tie.
    #[test]
    fn recall_ranks_term_matches_above_recency() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-rank-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let mut weak =
            physis_kernel::Observation::new("mcp", "note:a:success").with_body("alpha only");
        weak.seq = 10;
        let mut strong = physis_kernel::Observation::new("mcp", "note:b:success")
            .with_body("alpha and beta together");
        strong.seq = 5; // older, but matches both query terms
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations.push(weak);
        snap.observations.push(strong);

        let rows = rt.recall("alpha beta", 10, false, None, false);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows[0].text.contains("beta"),
            "the note matching both terms ranks first: {rows:?}"
        );
        assert!(rows[0].age_days <= 1, "{rows:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Semantic mode ranks by embedder similarity and can return a note that
    /// shares no word with the query; lexical mode cannot. Uses an injected
    /// deterministic embedder, so the test proves the code path without a
    /// model server.
    #[test]
    fn semantic_recall_finds_a_note_with_no_lexical_overlap() {
        struct KeywordEmbed;
        impl physis_projection::Embed for KeywordEmbed {
            fn embed(&self, text: &str) -> Vec<f32> {
                let t = text.to_lowercase();
                if t.contains("release") || t.contains("deploy") {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                }
            }
            fn dimension(&self) -> usize {
                2
            }
        }

        let root = std::env::temp_dir().join(format!(
            "physis-recall-sem-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        rt.embedder = physis_projection::embed::Selected {
            embedder: Box::new(KeywordEmbed),
            label: "test-semantic",
            semantic: true,
        };
        let mut note = physis_kernel::Observation::new("mcp", "note:a:success")
            .with_body("release v1 shipped");
        note.seq = 1;
        let mut other =
            physis_kernel::Observation::new("mcp", "note:b:success").with_body("unrelated text");
        other.seq = 2;
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations.push(note);
        snap.observations.push(other);

        assert!(
            rt.recall("deploy", 10, false, None, false).is_empty(),
            "lexical mode cannot match `deploy` to `release`"
        );
        assert!(rt.semantic_recall_available());
        // Semantic mode ranks ALL notes (no lexical filter); the related one
        // must come first even though it shares no word with the query.
        let rows = rt.recall("deploy", 1, false, None, true);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].text.contains("release"), "{rows:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stated decay policy is enforced, not merely reported: an old note is
    /// filtered when `max_age_days` is given and kept when it is not.
    #[test]
    fn recall_enforces_a_stated_max_age() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-age-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let mut old =
            physis_kernel::Observation::new("mcp", "note:a:success").with_body("an old claim");
        old.seq = 1;
        old.at = chrono::Utc::now() - chrono::Duration::days(30);
        std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .push(old);

        let kept = rt.recall("old claim", 10, false, None, false);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].age_days >= 29, "{kept:?}");
        assert!(
            rt.recall("old claim", 10, false, Some(7), false).is_empty(),
            "a 30-day note must not pass a 7-day policy"
        );
        assert_eq!(rt.recall("old claim", 10, false, Some(60), false).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn note(seq: u64, body: &str, supersedes: Option<u64>) -> physis_kernel::Observation {
        let mut o = physis_kernel::Observation::new("mcp", "note:agent:success").with_body(body);
        o.seq = seq;
        match supersedes {
            Some(prev) => o.prop("supersedes", prev.to_string()),
            None => o,
        }
    }

    /// A revision is a fold, not a rewrite: the predecessor stays in the log
    /// but is not current, and two successors of one predecessor are both
    /// returned with the conflict visible rather than resolved by recency.
    #[test]
    fn competing_revisions_are_conflicts_not_last_writer_wins() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-rev-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations
            .push(note(100, "supplier lead time is 14 days", None));
        snap.observations
            .push(note(101, "supplier lead time revised to 9 days", Some(100)));
        snap.observations.push(note(
            102,
            "supplier lead time revised to 11 days",
            Some(100),
        ));

        let current = rt.recall_scoped("supplier", 10, false, None, false, false);
        assert_eq!(current.superseded_hidden, 1, "{current:?}");
        assert_eq!(current.rows.len(), 2, "{current:?}");
        assert!(
            current.rows.iter().all(|r| r.seq != 100),
            "a superseded note is not current: {current:?}"
        );
        assert_eq!(current.conflicted_rows, 2, "{current:?}");
        for row in &current.rows {
            assert_eq!(row.supersedes, Some(100), "{row:?}");
            let rival = if row.seq == 101 { 102 } else { 101 };
            assert_eq!(row.conflicts_with, vec![rival], "{row:?}");
        }

        let history = rt.recall_scoped("supplier", 10, false, None, false, true);
        assert_eq!(history.rows.len(), 3, "{history:?}");
        let old = history
            .rows
            .iter()
            .find(|r| r.seq == 100)
            .expect("old note");
        assert_eq!(old.superseded_by, vec![101, 102], "{old:?}");
        assert!(old.supersedes.is_none(), "{old:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A transaction-time cut hides everything written after it, including
    /// the successor pointer, so the predecessor is current again at that cut.
    #[test]
    fn as_of_reconstructs_the_state_at_a_cut() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-asof-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations
            .push(note(301, "retry limit is five", None));
        snap.observations
            .push(note(302, "retry limit revised to three", Some(301)));
        snap.observations
            .push(note(303, "retry limit revised to two", Some(302)));

        let at = |cut: u64| {
            rt.recall_page(&RecallSpec {
                as_of: Some(cut),
                ..RecallSpec::new("retry", 10)
            })
        };
        let before_any = at(300);
        assert!(before_any.rows.is_empty(), "{before_any:?}");
        let first = at(301);
        assert_eq!(first.rows.len(), 1, "{first:?}");
        assert_eq!(first.rows[0].seq, 301, "{first:?}");
        assert!(first.rows[0].superseded_by.is_empty(), "{first:?}");

        let second = at(302);
        assert_eq!(second.rows.len(), 1, "{second:?}");
        assert_eq!(second.rows[0].seq, 302, "{second:?}");
        assert_eq!(second.superseded_hidden, 1, "{second:?}");
        assert_eq!(second.conflicted_rows, 0, "{second:?}");
        assert_eq!(second.as_of, Some(302));
        // Determinism: the same cut replays to the same page.
        assert_eq!(second, at(302));

        // A cut past the head is echoed, not silently treated as the head.
        let future = at(99_999);
        assert_eq!(future.as_of, Some(99_999));
        assert!(future.head_seq < 99_999, "{future:?}");
        assert_eq!(future.rows.len(), 1, "{future:?}");
        assert_eq!(future.rows[0].seq, 303, "{future:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A chain hides every link but the head; history shows the whole lineage.
    #[test]
    fn a_revision_chain_keeps_only_the_head_current() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-chain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations
            .push(note(201, "retry limit is five", None));
        snap.observations
            .push(note(202, "retry limit revised to three", Some(201)));
        snap.observations
            .push(note(203, "retry limit revised to two", Some(202)));

        let current = rt.recall_scoped("retry", 10, false, None, false, false);
        assert_eq!(current.rows.len(), 1, "{current:?}");
        assert_eq!(current.rows[0].seq, 203, "{current:?}");
        assert_eq!(current.superseded_hidden, 2, "{current:?}");
        assert!(current.rows[0].conflicts_with.is_empty(), "{current:?}");

        let history = rt.recall_scoped("retry", 10, false, None, false, true);
        assert_eq!(history.rows.len(), 3, "{history:?}");
        assert_eq!(history.conflicted_rows, 0, "{history:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn control(seq: u64, prefix: &str, target: u64) -> physis_kernel::Observation {
        let mut o = physis_kernel::Observation::new("mcp", format!("{prefix}:{target}"))
            .with_body("control event");
        o.seq = seq;
        o
    }

    /// Retirement is a fold like supersession (history keeps it); purge hides
    /// the note from every recall read. Neither rewrites the target note, and
    /// `as_of` before the control event sees the note as current again.
    #[test]
    fn retirement_and_purge_are_control_events_not_rewrites() {
        let root = std::env::temp_dir().join(format!(
            "physis-recall-retire-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let (mut rt, _) = Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("fixture observe");
        let snap = std::sync::Arc::make_mut(&mut rt.snap);
        snap.observations
            .push(note(401, "supplier lead time is five", None));
        snap.observations
            .push(note(402, "supplier audit owner is ana", None));
        snap.observations.push(control(403, "memory-retire", 401));
        snap.observations.push(control(404, "memory-purge", 402));

        let current = rt.recall_scoped("supplier", 10, false, None, false, false);
        assert!(current.rows.is_empty(), "{current:?}");
        assert_eq!(current.retired_hidden, 1, "{current:?}");
        assert_eq!(current.purged_hidden, 1, "{current:?}");

        let history = rt.recall_scoped("supplier", 10, false, None, false, true);
        assert_eq!(history.rows.len(), 1, "{history:?}");
        assert_eq!(history.rows[0].seq, 401, "{history:?}");
        assert_eq!(history.purged_hidden, 1, "{history:?}");

        let at = |cut: u64| {
            rt.recall_page(&RecallSpec {
                as_of: Some(cut),
                ..RecallSpec::new("supplier", 10)
            })
        };
        let before = at(402);
        assert_eq!(before.rows.len(), 2, "{before:?}");
        assert_eq!(before.retired_hidden, 0, "{before:?}");
        assert_eq!(before.purged_hidden, 0, "{before:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod multi_root_tests {
    use super::observe_roots;

    fn tree(name: &str, package: &str, source: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "physis-multi-root-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nname=\"{package}\"\nversion=\"0.1.0\"\n"),
        )
        .unwrap();
        std::fs::write(root.join("src/lib.rs"), source).unwrap();
        root
    }

    /// A second refresh of unchanged roots must append nothing and tombstone
    /// nothing; and the stored world must still hold the same edges.
    #[test]
    fn roots_refresh_is_incremental_and_keeps_the_world() {
        let a = tree(
            "inc-a",
            "alpha-inc",
            "pub fn caller() { helper(); }\npub fn helper() {}\n",
        );
        let b = tree("inc-b", "beta-inc", "pub fn other() {}\n");
        let store = std::env::temp_dir().join(format!(
            "physis-roots-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let cfg = physis_discover::DiscoverConfig::default();
        let first = super::observe_roots_into(&store, &[a.clone(), b.clone()], &cfg)
            .expect("first refresh");
        assert!(first.written > 0);
        let edges = |snap: &physis_query::Snapshot| {
            snap.edges
                .iter()
                .filter(|e| e.predicate == physis_kernel::RelationType::Calls)
                .count()
        };
        assert_eq!(edges(&first.snapshot), 1, "same-root call must bind");

        let second = super::observe_roots_into(&store, &[a.clone(), b.clone()], &cfg)
            .expect("second refresh");
        assert_eq!(second.written, 0, "unchanged roots must append nothing");
        assert_eq!(second.removed, 0, "unchanged roots must tombstone nothing");
        assert_eq!(
            edges(&second.snapshot),
            1,
            "the second pass must keep the same world"
        );
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
        let _ = std::fs::remove_dir_all(&store);
    }

    /// Two independent roots in one world must not borrow each other's
    /// definitions: a call written in root 0 that exists only in root 1 is
    /// missing evidence, and a same-root call still binds. Both ids carry
    /// their root tag so a row says which world it came from.
    #[test]
    fn roots_do_not_bind_each_others_definitions() {
        let a = tree(
            "a",
            "alpha-one",
            "pub fn caller() { only_beta(); local_helper(); }\npub fn local_helper() {}\n",
        );
        let b = tree("b", "beta-two", "pub fn only_beta() {}\n");
        let snap = observe_roots(
            &[a.clone(), b.clone()],
            &physis_discover::DiscoverConfig::default(),
        )
        .expect("two roots observe");

        let edges: Vec<String> = snap
            .edges
            .iter()
            .filter(|e| e.predicate == physis_kernel::RelationType::Calls)
            .map(|e| format!("{} -> {}", e.source.0, e.target.0))
            .collect();

        assert!(
            !edges
                .iter()
                .any(|e| e.contains("only_beta") && e.contains("r0:")),
            "root 0 must not bind a definition that exists only in root 1: {edges:?}"
        );
        assert!(
            edges.iter().any(|e| {
                e.contains("r0:src/lib.rs::caller") && e.contains("r0:src/lib.rs::local_helper")
            }),
            "a same-root call must bind: {edges:?}"
        );
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
