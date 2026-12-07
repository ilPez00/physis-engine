//! physis-interview — technical knowledge compiled into reusable primitives.
//!
//! Goal: an interview-prep corpus that Physis can **retrieve, rank, cache and
//! combine** — instead of a textbook nobody re-reads. The unit of knowledge is
//! an atomic *primitive*: invariant + usage rules + commands + minimal example
//! + failure modes + graph edges to other primitives. Above primitives sit
//!   *recipes* — compositions of primitives that answer architecture exercises.
//!
//! The pipeline (one direction, no second retrieval stack):
//!
//! ```text
//! question → normalize → retrieve primitives → expand related → expand recipes
//!          → rank (RRF) → compose (DIRECT ANSWER / PRIMITIVES / COMMANDS /
//!          FAILURE MODES / FOLLOW-UPS)
//! ```
//!
//! Token discipline is the whole point:
//! ```text
//! name · one-line invariant · 30s answer      ← default retrieval payload
//! 2m answer · example · sources · deep notes  ← loaded on demand only
//! ```
//! Small primitive + small primitive + small primitive = answer. Never one
//! huge retrieved document to summarize.
//!
//! Caching is dependency-aware, reusing `physis_search::SemanticCache`: a
//! normalized question maps to primitive ids, and every entry declares the
//! corpus fingerprint plus the content hash of each returned primitive as a
//! dependency. Edit one primitive → the fingerprint drifts → the entry is
//! invalidated and recomputed instead of served stale.
//!
//! Layer: world (a projection). The canonical artifacts are the `.prim` text
//! files under `corpus/`, which `physis observe` already records as ordinary
//! `file:` entities. Primitive ids (`prim:<id>`) are projection addresses used
//! for graph traversal inside the interview lens — they are deliberately
//! **never** written into the canonical world, because a second graph is
//! exactly what the architecture forbids. HUD navigation of the primitive
//! graph therefore lives in the interview module's own cursor, not in the
//! world focus.

mod cache;
mod cascade;
mod cheat;
mod compose;
mod corpus;
mod format;
#[cfg(feature = "llm")]
mod llm;
mod primitive;
mod quiz;
mod retrieve;

// The fold is the contract between indexed text and a query: exporting it lets
// a relevance harness measure tokenization through the same normalizer the
// index uses, instead of a second copy that can drift.
pub use cache::{cache_dir, memo_stale_ids, CacheOutcome, InterviewCache, RetrievalMemo};
pub use cascade::{
    cascade_suffix, classify_chat_failure, provider_cascade_names, run_cascade, CascadeReport,
    CascadeStep, PlanEntry, PROVIDER_CASCADE_ENV,
};
pub use cheat::{cheatsheet, kinds_of_track, DEFAULT_CHEAT_BUDGET};
#[cfg(feature = "llm")]
pub use compose::answer_q_with_llm;
pub use compose::{
    answer_arch, answer_q, answer_q_with_cache, compose_q, render_arch, render_q, ArchAnswer,
    CacheState, ComposeOptions, PrimitiveLine, QAnswer, DEFAULT_ARCH_BUDGET, DEFAULT_Q_BUDGET,
};
pub use corpus::{corpus_dir, Corpus, CorpusStats, GraphNode, CORPUS_DIR_ENV, DEFAULT_CORPUS_DIR};
pub use format::{parse_fields, render_fields, Field, ParseError};
#[cfg(feature = "llm")]
pub use llm::{
    build_grade_prompt, parse_grade, pick_chat_model, preset_ids, preset_info,
    resolve_chat_cascade, resolve_chat_provider, run_chat_cascade, CascadeEntry, CascadeSlot, Llm,
    LlmGrade, PresetInfo, ProviderKind, LANGUAGE_SURFACE_SYSTEM,
};
#[cfg(feature = "llm")]
pub use physis_projection::embed::http::{MediaKind, MediaPart};
pub use primitive::{one_line, Command, Depth, Primitive};
#[cfg(feature = "llm")]
pub use quiz::grade_with;
pub use quiz::{
    grade, quiz_ask, render_question, render_result, render_reveal, to_question, QuizQuestion,
    QuizResult, QuizState, TRACKS,
};
pub use retrieve::{fold, fold_text};
pub use retrieve::{normalize, recipe_matches, retrieve, Hit, InterviewIndex, STOPWORDS};

/// Default retrieval depth: name + invariant + 30-second answer.
pub const DEFAULT_DEPTH: Depth = Depth::Short;

/// Files in the corpus carry this extension.
pub const PRIM_EXT: &str = "prim";
