//! The surface-facing seam.
//!
//! `Runtime` is the composition root: it opens the world and wires every
//! subsystem together. It is also, at 20+ methods and 8 public fields, the
//! reason all three surfaces (CLI, MCP, HUD) reach past it into a dozen
//! crates each — anything a surface needed that `Runtime` did not expose, it
//! imported directly. That is how a change to the store or the search stack
//! turned into a change in every surface.
//!
//! These traits are the seam. Each names one capability a surface may use, so
//! a surface declares *what it needs* rather than inheriting everything.
//! `Runtime` implements all of them, so nothing about the loop changes — the
//! point is to make the coupling explicit and to give tests and future
//! surfaces a way to supply one capability without the whole machine.
//!
//! Precedent in-tree: `GraphView` and `ActionHook` invert the
//! runtime -> cognition dependency, and `RealityExecutor` inverts the
//! execution boundary. This extends the same pattern up to the surface edge.

use physis_query::{ComposeInput, ComposeReport, ContextPacket, QueryEngine, Snapshot};
use physis_search::CompiledContext;

use crate::cognition::{AskReport, CognitionTelemetry};
use crate::{DiffReport, Runtime, WriteReceipt};

/// Read access to the opened world.
///
/// The questions a surface can ask about the world without being able to
/// change it. Every method here is deterministic and offline by construction:
/// nothing in this trait may open a socket or spawn a process.
pub trait WorldView {
    /// The derived world graph. One graph, derived from the log — never a
    /// second store.
    fn snapshot(&self) -> &Snapshot;

    /// Traversal/provenance queries over the snapshot.
    fn engine(&self) -> QueryEngine<'_>;

    /// Unified retrieval: exact → substring → graph → BM25 (RRF fusion).
    fn search(&self, query: &str, limit: usize) -> Vec<physis_projection::SearchResult>;

    /// Simple context packet for one object, under a hard token budget.
    fn context(&self, target: &str, budget: usize) -> ContextPacket;

    /// Whether this embedder passed the lexically-disjoint semantic probes.
    /// Surfaces must report this honestly rather than claiming "semantic".
    fn embedder_status(&self) -> (&'static str, bool);

    /// The append-only observation log in seq order. A read path: no cache,
    /// no projection, so a demo or census never needs `physis_store` directly.
    fn observations(&self) -> Vec<physis_kernel::Observation>;

    /// Deterministic composition discovery for two inputs over the world:
    /// Object A × Object B × World → available operations, each carrying its
    /// evidence class. Pure, offline, no model.
    fn compose(&self, a: &ComposeInput, b: &ComposeInput) -> ComposeReport;
}

/// Budgeted context compilation with a receipt for every selection.
///
/// Separate from [`WorldView`] because compilation is a distinct capability:
/// it fuses retrieval strategies under a hard budget and reports *why* each
/// object was kept or dropped. A surface that only needs plain lookups should
/// not have to accept that contract.
pub trait ContextCompiler {
    /// Compile a context packet for `query` under `budget` tokens.
    fn compile_context(&self, query: &str, budget: usize, focus: Option<&str>) -> CompiledContext;
}

/// The canonical write path: the one way the world changes.
///
/// Law 4 — new evidence produces new revisions, never a destructive overwrite.
/// This trait is deliberately narrow (one method) because every mutating
/// surface funnels through it.
pub trait WorldWriter {
    /// Write a `file:<rel>` object, re-observe, and return the receipt.
    fn write_object(&self, id: &str, content: &str) -> anyhow::Result<WriteReceipt>;

    /// Append one provenance observation (the same primitive every surface
    /// uses); returns its sequence. Exists so fixtures and demos never need
    /// `physis_store` directly.
    fn append_observation(&self, obs: physis_kernel::Observation) -> anyhow::Result<u64>;

    /// Append a provenance observation for a notebook composition action
    /// (`merge`/`link`). The notebook file stays an address book; the action
    /// enters the canonical log here. Returns the observation sequence.
    fn record_notebook_action(&self, action: &str, a: &str, b: &str) -> anyhow::Result<u64>;
}

/// Structural change between two git refs, plus what it affects.
pub trait WorldDiffer {
    fn diff(&self, from: &str, to: &str) -> anyhow::Result<DiffReport>;
}

/// System One: decisions, their traces, and the telemetry that proves whether
/// cognition is earning its cost.
///
/// Kept apart from retrieval because it is the layer that may be allowed to
/// reach a model — and therefore the layer a surface must be able to hold at
/// a distance.
pub trait DecisionService {
    /// Decide, returning a typed, inspectable trace.
    fn decide(
        &self,
        state: physis_cognition::State,
        options: Vec<physis_cognition::OptionCandidate>,
    ) -> physis_cognition::DecisionTrace;

    /// Cumulative telemetry (decisions, escalations, backends, latency).
    fn telemetry(&self) -> CognitionTelemetry;

    /// Deterministic intent classification for a natural-language line.
    fn ask(&self, question: &str, limit: usize) -> AskReport;
}

/// Focused reading of one concept through its intended use, plus what the world
/// can actually check.
///
/// Separate from [`WorldView`] because a lens *classifies* rather than answers:
/// it reports what it excluded and why, which is a different contract from a
/// lookup that either finds an object or does not.
pub trait LensService {
    /// Focus `id` through `role` (`structure|dataflow|history|evidence|behaviour`),
    /// keeping at most `limit` shown rows (0 = no limit). An unknown role is
    /// reported by the returned lens naming the fallback, never silently.
    fn lens(&self, id: &str, role: &str, limit: usize) -> physis_projection::ConceptLens;

    /// Every passage in the world that uses `concept`, ordered, with the delta
    /// between consecutive uses.
    fn concept_history(&self, concept: &str) -> physis_delta::ConceptHistory;

    /// What is observed, tested, bounded, proved, refuted or unmodelled about
    /// one symbol, leg by leg.
    fn verify(&self, id: &str) -> physis_projection::SymbolVerification;

    /// Compile a ViewSpec server-side: the same compile_named the CLI runs,
    /// over this runtime snapshot and a caller-supplied retraction analysis
    /// (pass an empty analysis when the view classifies no retraction).
    /// Refusals come back as the full typed list, never truncated to the
    /// first; an unknown lens is its own error, because falling back would
    /// grade the spec by the wrong use.
    fn viewspec(
        &self,
        focus: &str,
        role: &str,
        components: &[String],
        actions: &[String],
        analysis: &physis_query::tms::RetractionAnalysis,
    ) -> Result<physis_projection::ViewSpec, ViewspecError>;
}

/// Why a ViewSpec did not compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewspecError {
    /// The lens string is not one of the five declared roles. A fallback here
    /// would grade the spec by the wrong use, which viewspec.rs refuses.
    BadLens(String),
    /// The registry refused the spec; every refusal, never just the first.
    Refusals(Vec<physis_projection::Refusal>),
}

/// Everything a full surface (CLI, MCP, HUD) needs.
///
/// Surfaces that need less should depend on the individual capability traits
/// instead — this blanket is for the surfaces that genuinely read, compile,
/// write and decide.
pub trait Computer:
    WorldView + ContextCompiler + WorldWriter + WorldDiffer + DecisionService + LensService
{
}

impl<T> Computer for T where
    T: WorldView + ContextCompiler + WorldWriter + WorldDiffer + DecisionService + LensService
{
}

// --- Runtime implements the seam -------------------------------------------------

impl WorldView for Runtime {
    fn snapshot(&self) -> &Snapshot {
        &self.snap
    }

    fn engine(&self) -> QueryEngine<'_> {
        QueryEngine::new(&self.snap)
    }

    fn search(&self, query: &str, limit: usize) -> Vec<physis_projection::SearchResult> {
        self.search(query, limit)
    }

    fn context(&self, target: &str, budget: usize) -> ContextPacket {
        self.context(target, budget)
    }

    fn embedder_status(&self) -> (&'static str, bool) {
        self.embedder_status()
    }

    fn observations(&self) -> Vec<physis_kernel::Observation> {
        physis_store::load_observations(&self.paths.observations()).0
    }

    fn compose(&self, a: &ComposeInput, b: &ComposeInput) -> ComposeReport {
        physis_query::compose(a, b, &self.snap)
    }
}

impl ContextCompiler for Runtime {
    fn compile_context(&self, query: &str, budget: usize, focus: Option<&str>) -> CompiledContext {
        self.compile_context(query, budget, focus)
    }
}

impl WorldWriter for Runtime {
    fn write_object(&self, id: &str, content: &str) -> anyhow::Result<WriteReceipt> {
        self.write_object(id, content)
    }

    fn append_observation(&self, obs: physis_kernel::Observation) -> anyhow::Result<u64> {
        Ok(physis_store::append_observation(&self.paths, obs)?.seq)
    }

    fn record_notebook_action(&self, action: &str, a: &str, b: &str) -> anyhow::Result<u64> {
        let obs = physis_kernel::Observation::new("notebook", format!("{action}|{a}|{b}"))
            .by("physis-runtime:notebook");
        let obs = physis_store::append_observation(&self.paths, obs)?;
        Ok(obs.seq)
    }
}

impl WorldDiffer for Runtime {
    fn diff(&self, from: &str, to: &str) -> anyhow::Result<DiffReport> {
        self.diff(from, to)
    }
}

impl DecisionService for Runtime {
    fn decide(
        &self,
        state: physis_cognition::State,
        options: Vec<physis_cognition::OptionCandidate>,
    ) -> physis_cognition::DecisionTrace {
        self.decide(state, options)
    }

    fn telemetry(&self) -> CognitionTelemetry {
        self.cognition_snapshot()
    }

    fn ask(&self, question: &str, limit: usize) -> AskReport {
        self.ask(question, limit)
    }
}

impl LensService for Runtime {
    fn lens(&self, id: &str, role: &str, limit: usize) -> physis_projection::ConceptLens {
        // An unknown role falls back to the narrowest reading (`structure`),
        // and the lens says which role it used, so a typo is visible.
        let role = physis_projection::UseRole::parse(role)
            .unwrap_or(physis_projection::UseRole::Structure);
        physis_projection::lens::focus_id(&self.snap, id, role, limit)
    }

    fn concept_history(&self, concept: &str) -> physis_delta::ConceptHistory {
        physis_delta::concept_history(&self.snap, concept)
    }

    fn verify(&self, id: &str) -> physis_projection::SymbolVerification {
        let submitted =
            physis_cognition::latest_lean_statement(&self.observations(), id).map(|s| {
                physis_projection::SubmittedLean {
                    path: s.path,
                    digest: s.digest,
                    source_digest: s.source_digest,
                }
            });
        physis_projection::verify_symbol(&self.snap, id, submitted.as_ref())
    }

    fn viewspec(
        &self,
        focus: &str,
        role: &str,
        components: &[String],
        actions: &[String],
        analysis: &physis_query::tms::RetractionAnalysis,
    ) -> Result<physis_projection::ViewSpec, ViewspecError> {
        let Some(role) = physis_projection::UseRole::parse(role) else {
            return Err(ViewspecError::BadLens(role.to_string()));
        };
        let comp: Vec<&str> = components.iter().map(String::as_str).collect();
        let act: Vec<&str> = actions.iter().map(String::as_str).collect();
        physis_projection::compile_named(&self.snap, analysis, focus, role, &comp, &act)
            .map_err(ViewspecError::Refusals)
    }
}
