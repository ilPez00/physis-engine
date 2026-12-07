//! Experience compilation: one expensive resolution becomes a cheap, verified,
//! model-free replay.
//!
//! Novel situation -> an expensive answer (the "resolution") -> a compiled
//! [`Procedure`] -> verification on held-out cases -> recorded in a [`ReflexTree`]
//! -> the same situation answered later with **zero** model calls.
//!
//! Contract:
//! - a procedure is *typed*: its trigger is a (kind, symbol) pair, never free
//!   text, and its action is one of the operations the compiler understands;
//! - replay is *pure*: no clock, no IO, no model — only the caller-provided
//!   [`WorldView`];
//! - a procedure is *pinned to the world its answer depends on*; when that
//!   subject revision changes it abstains with [`Abstain::RevisionChanged`]
//!   instead of answering a stale value. A world that cannot scope a revision
//!   falls back to the whole-world one — never to a narrower claim;
//! - promotion is *earned*: [`ReflexTree::promote`] only records a procedure
//!   whose held-out verification cases all pass.
//!
//! Safety rule: the reflex tree answers read-side queries only. It never
//! authorizes its own side effects — any future write action must pass the
//! external shield, which stays outside anything a learner can author.
//!
//! # Evidence: Replay Receipts
//!
//! Every replay produces a [`ReplayReceipt`] that records what happened for
//! audit. Receipts are stored in a bounded history (max 64 entries) on the
//! tree, accessible via [`ReflexTree::receipts`].
//!
//! ## API Split
//!
//! - [`ReflexTree::try_replay`]: pure replay, returns `ReplayOutcome` unchanged.
//! - [`ReflexTree::try_replay_recorded`]: calls `try_replay` through `&self`,
//!   then appends the receipt to history. Uses `&mut self` for recording.

use std::collections::{BTreeMap, VecDeque};

pub mod control;

/// The kind of question a query asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QueryKind {
    /// "which file defines this symbol?"
    ResolveSymbol,
    /// "who calls this symbol?"
    ListCallers,
}

/// A typed question. Free text is not accepted: a reflex only answers what its
/// trigger matches exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub kind: QueryKind,
    pub symbol: String,
}

impl Query {
    pub fn new(kind: QueryKind, symbol: impl Into<String>) -> Self {
        Self {
            kind,
            symbol: symbol.into(),
        }
    }
}

/// The deterministic operations the compiler supports. `Unsupported` exists so
/// compilation of a resolution whose action is outside the enum fails with a
/// typed error instead of silently widening the surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ResolveSymbolToFile { symbol: String },
    ListCallers { symbol: String },
    Unsupported { op: String },
}

/// The recorded expensive answer: what was asked, what it resolved to, at which
/// world revision, and the concrete action the resolver chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionRecord {
    pub query: Query,
    pub value: String,
    pub world_revision: Option<u64>,
    pub action: Action,
}

/// Why compilation was refused. Typed, never a bare string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    UnsupportedAction(String),
    MissingRevision,
    EmptySymbol,
}

/// What a held-out case demands of the procedure. A case is evidence only when
/// it can fail in both directions: `Value` proves the procedure still answers,
/// `Abstains` proves it refuses the look-alike whose cause differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expected {
    /// The procedure must solve the case with exactly this value.
    Value(String),
    /// The procedure must refuse with a precondition-class cause
    /// ([`Abstain::PreconditionFalse`], [`Abstain::Ambiguous`] or
    /// [`Abstain::ActionFailed`]). A pin result ([`Abstain::RevisionChanged`])
    /// is not a validation result, so it never satisfies this arm.
    Abstains,
}

/// A held-out case for promotion: the query and what a correct procedure must
/// do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub query: Query,
    pub expected: Expected,
}

/// The bindings a recorded procedure was compiled under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcedureProvenance {
    /// The whole-world revision the resolution was recorded against (audit:
    /// this is the world the expensive answer came from).
    pub world_revision: Option<u64>,
    /// What the answer actually depends on, read at promotion. Replay compares
    /// this instead of `world_revision`; `None` (a world that cannot scope its
    /// revision, or a generalized procedure) falls back to the whole-world
    /// pin, exactly as before.
    pub subject_revision: Option<u64>,
    pub source: String,
    /// The query the procedure was compiled from, when it came from a recorded
    /// resolution. [`generalize`] preserves it, so promotion can tell a case
    /// that was part of the derivation from one that is genuinely held out.
    /// `None` for a procedure no resolution produced.
    pub source_query: Option<Query>,
}

/// Why a replay refused to answer. Every refusal is typed so a receipt can say
/// exactly why the reflex declined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Abstain {
    RevisionChanged {
        recorded: u64,
        current: Option<u64>,
    },
    TriggerMiss,
    PreconditionFalse,
    /// The world holds the name more than once (two defining files, or two
    /// definitions merged into one id), so there is no single answer to give.
    /// Distinct from absence: `PreconditionFalse` says *nothing* answers the
    /// name, `Ambiguous` says *several* do.
    Ambiguous {
        files: Vec<String>,
    },
    ActionFailed {
        detail: String,
    },
}

/// The promotion lifecycle of a procedure (Harness P3). A procedure earns its
/// way up: compiled (Proposed), verified on held-out cases (SelfTested),
/// replayed successfully enough times (Replayed), independently validated
/// (Validated), admitted (Active). It can also be taken out of service:
/// Revoked (a reason), Expired (world moved), Demoted, Unverifiable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcedureState {
    Proposed,
    SelfTested,
    Replayed,
    Validated,
    Active,
    Revoked,
    Expired,
    Demoted,
    Unverifiable,
}

impl ProcedureState {
    /// Only these states may answer a query. Anything else abstains/escalates.
    pub fn answers(self) -> bool {
        matches!(
            self,
            Self::SelfTested | Self::Replayed | Self::Validated | Self::Active
        )
    }
}

/// Successful replays needed before SelfTested becomes Replayed.
pub const REPLAY_THRESHOLD: u32 = 3;

/// The trigger symbol that stands for "every symbol of this kind". A procedure
/// compiled for one symbol carries that symbol; a procedure derived by
/// [`generalize`] carries this instead, and answers any symbol its typed
/// precondition holds for.
pub const WILDCARD: &str = "*";

/// The POLICY half of a compiled procedure (`ubernature.md` POLICY block): the
/// objective it serves, what it claims about the world, the evidence it rests
/// on, and the authority it asks for.
///
/// Everything here is **carried metadata**: replay never consults it, and it
/// never widens what a procedure may do. The only reader is
/// [`Procedure::validate_policy_scope`], which classifies the artifact against
/// an externally supplied grant set. `Default` is empty/`None` everywhere, so a
/// compiled procedure starts with no objective, no evidence, no limits and —
/// importantly — no permissions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyFields {
    /// What the procedure is for. Prose, never a capability: an objective that
    /// names an operation grants nothing (see `validate_policy_scope`).
    pub objective: Option<String>,
    /// World conditions the policy claims to apply under (trigger-only when
    /// empty, which is the default).
    pub world_conditions: Vec<String>,
    /// Observation sequence numbers the compiled policy rests on.
    pub required_evidence: Vec<u64>,
    /// What the policy assumes without having verified. Empty means it claims
    /// no unverified assumptions.
    pub assumptions: Vec<String>,
    /// Outcomes the policy promises when it fires.
    pub expected_outcomes: Vec<String>,
    /// What must be checked for the policy to count as verified.
    pub verification_obligations: Vec<String>,
    /// Capabilities the policy may exercise. **Never self-granted**: the compile
    /// and promote paths construct this empty, and a permission is only usable
    /// when the caller passes it in the granted set.
    pub permissions: Vec<String>,
    /// Hard step ceiling, when the caller supplied one.
    pub execution_limits: Option<ExecutionLimits>,
    /// Measured resource budget, when one was measured. `None` means
    /// *unmeasured*, never zero-by-guess (a replay's measured budget is `0`).
    pub resource_budget: Option<ResourceBudget>,
    /// How an interruption is expected to be handled; `run_guarded`'s
    /// `Interrupt` remains the mechanism.
    pub interruption_semantics: Option<String>,
    /// What happens on failure; `retry_budget`/`cooldown_steps` remain the
    /// mechanism.
    pub failure_policy: Option<String>,
    /// Symbols/files whose change invalidates the policy; the subject pin
    /// (`provenance.subject_revision`) remains the mechanism.
    pub invalidation_dependencies: Vec<String>,
    /// Receipt/trace ids this policy was extracted from.
    pub source_experiences: Vec<String>,
    /// The receipt that independently validated the policy, when one exists.
    pub validation_evidence: Option<String>,
    /// The condition under which the policy stops applying.
    pub deactivation_condition: Option<String>,
}

/// A hard ceiling on how many steps a policy may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionLimits {
    pub max_steps: u32,
}

/// A measured resource budget. `model_calls: 0` is a measurement (every replay
/// makes none); a policy with no entry at all was never measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceBudget {
    pub model_calls: u32,
}

/// Why a policy's claimed scope exceeds its evidence or its authority. Typed,
/// never a bare string, so a receipt can say exactly which invariant refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyRefusal {
    /// The policy claims a capability the caller never granted.
    PermissionNotGranted { permission: String },
    /// An activatable policy with no evidence and something it could execute.
    MissingRequiredEvidence,
    /// `execution_limits.max_steps == 0`: a limit that permits nothing is not a
    /// limit, it is a malformed artifact.
    ZeroStepLimit,
}

/// A compiled procedure. `version` is assigned by the tree (per trigger).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Procedure {
    pub id: String,
    pub version: u32,
    pub trigger: (QueryKind, String),
    pub action: Action,
    pub abstain: Vec<Abstain>,
    pub provenance: ProcedureProvenance,
    /// Selection priority among competing procedures (higher wins).
    pub priority: i32,
    /// The parent situation this procedure was specialized from, if any.
    /// A parent procedure itself carries the wildcard trigger `kind:*`.
    pub parent: Option<String>,
    /// How many consecutive failures are tolerated before selection refuses.
    pub retry_budget: u32,
    /// Steps to wait after the budget is spent before selection resumes.
    pub cooldown_steps: u32,
    /// Where this procedure stands in the promotion lifecycle.
    pub state: ProcedureState,
    /// Successful replays counted since promotion.
    pub replays: u32,
    /// Why it was revoked, when it was.
    pub revoked_reason: Option<String>,
    /// The POLICY half of the artifact: objective, evidence, permissions and
    /// limits. Carried, never consulted by replay; classified by
    /// [`Procedure::validate_policy_scope`].
    pub policy: PolicyFields,
}

impl Procedure {
    /// Classify this artifact's claimed scope against the authority the caller
    /// actually holds. Pure: it executes nothing, reads no store and takes no
    /// world — the trusted execution boundary stays outside the compiler.
    ///
    /// Refuses when
    /// - a claimed [`PolicyFields::permissions`] entry is not in `granted`
    ///   (scope is never broader than authority);
    /// - an [`ProcedureState::Active`] policy carries no
    ///   [`PolicyFields::required_evidence`] and has an action it could
    ///   actually execute (scope is never broader than evidence). A policy that
    ///   can only abstain needs no evidence;
    /// - [`ExecutionLimits::max_steps`] is present and zero.
    ///
    /// It never mutates the artifact: `objective` is prose, so naming a
    /// capability in it is not a grant and never rewrites `permissions`.
    pub fn validate_policy_scope(&self, granted: &[String]) -> Result<(), PolicyRefusal> {
        for permission in &self.policy.permissions {
            if !granted.iter().any(|g| g == permission) {
                return Err(PolicyRefusal::PermissionNotGranted {
                    permission: permission.clone(),
                });
            }
        }
        if let Some(limits) = &self.policy.execution_limits {
            if limits.max_steps == 0 {
                return Err(PolicyRefusal::ZeroStepLimit);
            }
        }
        if self.state == ProcedureState::Active
            && self.policy.required_evidence.is_empty()
            && !self.abstain_only()
        {
            return Err(PolicyRefusal::MissingRequiredEvidence);
        }
        Ok(())
    }

    /// Whether this artifact's only possible outcome is an abstention: its
    /// action cannot execute, so it can never answer. Such a policy is
    /// explicitly harmless and does not need world evidence to be activated.
    pub fn abstain_only(&self) -> bool {
        matches!(self.action, Action::Unsupported { .. })
    }
}

/// A receipt for a replayed procedure, auditing what happened.
///
/// `model_calls` is always 0 for replays — that is the evidence that no
/// expensive decision was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReceipt {
    pub procedure_id: String,
    pub procedure_version: u32,
    pub world_revision: Option<u64>,
    pub matched_trigger: String,
    pub abstain: Option<Abstain>,
    pub model_calls: u32,
}

/// The outcome of a replay attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayOutcome {
    Solved {
        value: String,
        procedure_id: String,
        procedure_version: u32,
    },
    Abstained {
        procedure_id: String,
        procedure_version: u32,
        reason: Abstain,
    },
    Miss,
}

/// Verification of a procedure against held-out cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub passed: bool,
    pub failures: Vec<String>,
}

/// What the world can say about a name: exactly one answer, several, or none.
/// The distinction is the point — a seam that collapses `Ambiguous` into
/// `Unknown` cannot tell "no such name" from "two files define it".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolResolution {
    /// Exactly one file defines the name.
    Unique(String),
    /// More than one definition: the sorted files that hold it, never a pick.
    Ambiguous(Vec<String>),
    /// The world holds no definition of this name.
    Unknown,
}

/// What a replay may look at. Implemented by the caller (a fake in tests, the
/// world query layer in production); the reflex module itself does no IO.
pub trait WorldView {
    fn file_for_symbol(&self, symbol: &str) -> Option<String>;
    /// The caller set for `symbol`. `None` means the world cannot answer for
    /// that name at all; `Some(vec![])` means it knows the name and nothing
    /// calls it — "no callers" is an answer, "no evidence" is not.
    fn callers_of(&self, symbol: &str) -> Option<Vec<String>>;
    fn revision(&self) -> Option<u64>;
    /// How the world resolves `symbol`, with ambiguity named.
    ///
    /// The default derives `Unique`/`Unknown` from
    /// [`file_for_symbol`](Self::file_for_symbol), so a world that cannot tell
    /// its names apart is never *assumed* to: it simply has no ambiguity to
    /// report. A world that knows which files hold a name overrides this
    /// (`physis-runtime::reflex_world::SnapshotWorld` reports the two files of
    /// a twice-defined name).
    fn resolve(&self, symbol: &str) -> SymbolResolution {
        match self.file_for_symbol(symbol) {
            Some(file) => SymbolResolution::Unique(file),
            None => SymbolResolution::Unknown,
        }
    }
    /// The revision of what the answer to `symbol` actually depends on.
    ///
    /// The default is the whole-world [`revision`](Self::revision): a world
    /// that cannot scope its revision stays coarse and honest rather than
    /// claiming a narrower pin it cannot back. A world that can scope it
    /// returns a number that moves only when `symbol`'s own evidence moves
    /// (`physis-runtime::reflex_world::SnapshotWorld` derives it from the
    /// defining file's entity evidence and the inbound `CALLS` provenance).
    ///
    /// Whatever a world returns must be stable for an unchanged world: the
    /// value recorded at promotion is compared at every replay.
    fn revision_for(&self, symbol: &str) -> Option<u64> {
        let _ = symbol;
        self.revision()
    }
}

/// Compile a recorded resolution into a procedure. Refused (typed) when the
/// action is unsupported, the record carries no revision, or the trigger's
/// symbol is empty.
pub fn compile_from_resolution(
    resolution: &ResolutionRecord,
    source: &str,
) -> Result<Procedure, CompileError> {
    if resolution.query.symbol.trim().is_empty() {
        return Err(CompileError::EmptySymbol);
    }
    if resolution.world_revision.is_none() {
        return Err(CompileError::MissingRevision);
    }
    if let Action::Unsupported { op } = &resolution.action {
        return Err(CompileError::UnsupportedAction(op.clone()));
    }
    let id = format!(
        "{:?}:{}:v{}",
        resolution.query.kind,
        resolution.query.symbol,
        resolution.world_revision.unwrap_or_default()
    );
    Ok(Procedure {
        id,
        version: 1,
        trigger: (resolution.query.kind, resolution.query.symbol.clone()),
        action: resolution.action.clone(),
        abstain: vec![
            Abstain::TriggerMiss,
            Abstain::PreconditionFalse,
            Abstain::ActionFailed {
                detail: String::new(),
            },
        ],
        provenance: ProcedureProvenance {
            world_revision: resolution.world_revision,
            // Read from the world at promotion: a resolution record is only the
            // expensive answer, and only the live world knows what the answer
            // depended on when it was verified.
            subject_revision: None,
            source: source.to_string(),
            source_query: Some(resolution.query.clone()),
        },
        priority: 0,
        parent: None,
        retry_budget: 3,
        cooldown_steps: 0,
        state: ProcedureState::Proposed,
        replays: 0,
        revoked_reason: None,
        // The compile path never grants itself anything: empty objective,
        // empty evidence, empty permissions. Those are filled by the caller
        // that holds the evidence and the authority, not by the compiler.
        policy: PolicyFields::default(),
    })
}

/// Derive a generalized procedure from a compiled one: same typed action, same
/// provenance, with the trigger widened from one symbol to every symbol of the
/// same kind.
///
/// This is a candidate, not a promotion. The result starts in
/// [`ProcedureState::Proposed`], and `ReflexTree::promote` still refuses it
/// without held-out cases that it actually reproduces — so a generalization is
/// only as trustworthy as the independent cases it survived. Idempotent:
/// generalizing an already-generalized procedure returns it unchanged.
pub fn generalize(procedure: &Procedure) -> Procedure {
    let mut general = procedure.clone();
    if general.trigger.1 == WILDCARD {
        return general;
    }
    general.id = format!("{}:general", procedure.id);
    general.trigger = (procedure.trigger.0, WILDCARD.to_string());
    general.version = 1;
    general.replays = 0;
    general.state = ProcedureState::Proposed;
    general.revoked_reason = None;
    if !general.abstain.contains(&Abstain::PreconditionFalse) {
        general.abstain.push(Abstain::PreconditionFalse);
    }
    general
}

/// Execute a procedure's action against the world. Pure: no clock, no IO of its
/// own — the world is the only source.
/// The read-side executor. Public inside the crate so the guard in
/// `reflex::control` runs the SAME operations — it has no write path at all.
pub(crate) fn execute_read(
    action: &Action,
    symbol: &str,
    world: &dyn WorldView,
) -> Result<String, Abstain> {
    execute(action, symbol, world)
}

fn execute(action: &Action, symbol: &str, world: &dyn WorldView) -> Result<String, Abstain> {
    match action {
        Action::ResolveSymbolToFile { .. } => {
            world
                .file_for_symbol(symbol)
                .ok_or_else(|| Abstain::ActionFailed {
                    detail: format!("no file defines {symbol}"),
                })
        }
        // A world that cannot answer for the name must abstain: joining an
        // empty set would report "nobody calls it" for a name nobody knows.
        Action::ListCallers { .. } => world
            .callers_of(symbol)
            .map(|callers| callers.join(","))
            .ok_or_else(|| Abstain::ActionFailed {
                detail: format!("no callers known for {symbol}"),
            }),
        Action::Unsupported { op } => Err(Abstain::ActionFailed {
            detail: format!("unsupported action {op}"),
        }),
    }
}

/// The one evaluation path: the state gate (optional), the pin, the world's
/// resolution of the name, and the action. [`replay`], [`verify`] and the
/// must-abstain arm all run through it, so a verification case can never pass
/// by a route a replay would not take.
///
/// `enforce_state` is the only difference between them: replay refuses a
/// procedure that is not in an answering state, while verification judges a
/// candidate that is deliberately still `Proposed` or `SelfTested`.
fn evaluate(
    procedure: &Procedure,
    symbol: &str,
    world: &dyn WorldView,
    enforce_state: bool,
) -> Result<String, Abstain> {
    if enforce_state && !procedure.state.answers() {
        return Err(Abstain::PreconditionFalse);
    }
    // The pin: what the answer depends on. A subject-scoped pin survives the
    // appends that do not touch the subject; a procedure without one (a
    // generalized procedure, or a world that cannot scope its revision) is
    // pinned to the whole world exactly as before.
    if let Some(recorded) = procedure.provenance.subject_revision {
        let current = world.revision_for(symbol);
        if current != Some(recorded) {
            return Err(Abstain::RevisionChanged { recorded, current });
        }
    } else if let Some(recorded) = procedure.provenance.world_revision {
        if world.revision() != Some(recorded) {
            return Err(Abstain::RevisionChanged {
                recorded,
                current: world.revision(),
            });
        }
    }
    // The world's own resolution of the name. A name with more than one
    // definition is a cause the seam can name; it is never narrowed to a pick.
    match world.resolve(symbol) {
        SymbolResolution::Ambiguous(files) => return Err(Abstain::Ambiguous { files }),
        SymbolResolution::Unknown => {
            // The typed precondition of a generalized procedure: it claims only
            // that a symbol of this kind can be answered from the world, so the
            // world must actually resolve this one. An absent symbol is a
            // precondition that does not hold — never a guess, never a
            // fabricated path.
            if procedure.trigger.1 == WILDCARD
                && matches!(procedure.action, Action::ResolveSymbolToFile { .. })
            {
                return Err(Abstain::PreconditionFalse);
            }
        }
        SymbolResolution::Unique(_) => {}
    }
    execute(&procedure.action, symbol, world)
}

/// Replay a procedure for `symbol` — the symbol the *query* asked about, which
/// is the procedure's own trigger for an exact procedure and a different symbol
/// for a generalized one. Abstains (typed) instead of guessing.
fn replay(procedure: &Procedure, symbol: &str, world: &dyn WorldView) -> ReplayOutcome {
    match evaluate(procedure, symbol, world, true) {
        Ok(value) => ReplayOutcome::Solved {
            value,
            procedure_id: procedure.id.clone(),
            procedure_version: procedure.version,
        },
        Err(reason) => ReplayOutcome::Abstained {
            procedure_id: procedure.id.clone(),
            procedure_version: procedure.version,
            reason,
        },
    }
}

/// Verify a procedure on held-out cases: EVERY case must be satisfied — a
/// `Value` case reproduces the value, an `Abstains` case refuses with a
/// precondition-class cause. A failure names the case, so a receipt can say
/// which one broke it.
pub fn verify(procedure: &Procedure, cases: &[Case], world: &dyn WorldView) -> Verification {
    let mut failures = Vec::new();
    for case in cases {
        let symbol = &case.query.symbol;
        let outcome = evaluate(procedure, symbol, world, false);
        match (&case.expected, outcome) {
            (Expected::Value(expected), Ok(value)) if &value == expected => {}
            (Expected::Value(expected), Ok(value)) => failures.push(format!(
                "case {:?}: expected {:?}, replayed {:?}",
                symbol, expected, value
            )),
            (Expected::Value(_), Err(reason)) => {
                failures.push(format!("case {:?}: replay abstained: {:?}", symbol, reason))
            }
            (
                Expected::Abstains,
                Err(
                    Abstain::PreconditionFalse
                    | Abstain::Ambiguous { .. }
                    | Abstain::ActionFailed { .. },
                ),
            ) => {}
            (Expected::Abstains, Err(reason)) => failures.push(format!(
                "case {:?}: expected a precondition-class refusal, got a pin result: {:?}",
                symbol, reason
            )),
            (Expected::Abstains, Ok(value)) => failures.push(format!(
                "case {:?}: expected abstention, replayed {:?}",
                symbol, value
            )),
        }
    }
    Verification {
        passed: failures.is_empty(),
        failures,
    }
}

/// How many replay receipts are kept before the oldest is dropped.
pub const RECEIPT_HISTORY: usize = 64;

/// The versioned store of learned procedures, with a bounded audit history of
/// replay receipts.
#[derive(Debug, Default, Clone)]
pub struct ReflexTree {
    procedures: BTreeMap<(QueryKind, String), Vec<Procedure>>,
    receipts: VecDeque<ReplayReceipt>,
}

impl ReflexTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every recorded procedure, in trigger order.
    pub(crate) fn procedures(&self) -> impl Iterator<Item = &Procedure> {
        self.procedures.values().flatten()
    }

    /// Number of procedures across all triggers (each version counts).
    pub fn len(&self) -> usize {
        self.procedures.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.procedures.is_empty()
    }

    /// Promotion rule: verify first, record only on success. The returned
    /// version is the one assigned inside the tree (1-based per trigger).
    pub fn promote(
        &mut self,
        mut procedure: Procedure,
        cases: &[Case],
        world: &dyn WorldView,
    ) -> Result<u32, Verification> {
        if cases.is_empty() {
            return Err(Verification {
                passed: false,
                failures: vec![
                    "no held-out cases: promotion without evidence is refused".to_string()
                ],
            });
        }
        let verification = verify(&procedure, cases, world);
        if !verification.passed {
            return Err(verification);
        }
        // A generalized procedure speaks for every symbol of its kind, so its
        // evidence must hold in both directions: it must reproduce a value on
        // one held-out symbol AND refuse a look-alike whose cause differs. An
        // exact procedure keeps the weaker rule — its value is memoizing its own
        // query, which is what `reflex_engine` promotes.
        if procedure.trigger.1 == WILDCARD {
            if let Some(source) = &procedure.provenance.source_query {
                if let Some(case) = cases.iter().find(|case| &case.query == source) {
                    return Err(Verification {
                        passed: false,
                        failures: vec![format!(
                            "wildcard case {:?} is the query the procedure was derived from: \
                             a case the derivation already answered is not held out",
                            case.query
                        )],
                    });
                }
            }
            let has_value = cases
                .iter()
                .any(|case| matches!(case.expected, Expected::Value(_)));
            let has_abstains = cases
                .iter()
                .any(|case| matches!(case.expected, Expected::Abstains));
            if !has_value || !has_abstains {
                return Err(Verification {
                    passed: false,
                    failures: vec![
                        "a wildcard promotion needs at least one Value case and one Abstains \
                         case: one polarity alone cannot show the procedure refuses"
                            .to_string(),
                    ],
                });
            }
        }
        // Pin the procedure to what its answer depends on, not to the whole
        // log: a verified procedure must survive an append that never touched
        // its subject, and must abstain when the subject's own evidence moves.
        // A generalized procedure (`kind:*`) answers any symbol, so it has no
        // single subject and keeps the whole-world pin (`None` here).
        if procedure.trigger.1 != WILDCARD {
            procedure.provenance.subject_revision = world.revision_for(&procedure.trigger.1);
        }
        let slot = self
            .procedures
            .entry(procedure.trigger.clone())
            .or_default();
        procedure.version = (slot.len() as u32) + 1;
        procedure.state = ProcedureState::SelfTested;
        let version = procedure.version;
        slot.push(procedure);
        Ok(version)
    }

    /// Replay a query with the newest verified procedure for its trigger.
    /// - an exact trigger (a child) answers first; it was verified on this symbol;
    /// - otherwise a generalized trigger `kind:*` (a parent) answers any symbol of
    ///   the same kind, replaying with the *query's* symbol so the answer is the
    ///   world's, not a remembered one;
    /// - `Miss` when no procedure knows this kind at all;
    /// - `Abstained { TriggerMiss }` when the kind is known but neither an exact
    ///   nor an answering generalized procedure covers this symbol.
    pub fn try_replay(&self, query: &Query, world: &dyn WorldView) -> ReplayOutcome {
        if let Some(slot) = self.procedures.get(&(query.kind, query.symbol.clone())) {
            if let Some(procedure) = slot.last() {
                return replay(procedure, &query.symbol, world);
            }
        }
        // The generalized slot. Only a procedure in an answering state may speak
        // for the whole kind; a revoked/expired one falls through to a refusal.
        if let Some(procedure) = self
            .procedures
            .get(&(query.kind, WILDCARD.to_string()))
            .and_then(|slot| slot.iter().rev().find(|p| p.state.answers()))
        {
            return replay(procedure, &query.symbol, world);
        }
        // Same kind, different symbol: a typed refusal, not a guess.
        let same_kind = self
            .procedures
            .iter()
            .find(|((kind, _), _)| *kind == query.kind)
            .and_then(|(_, slot)| slot.last());
        match same_kind {
            Some(procedure) => ReplayOutcome::Abstained {
                procedure_id: procedure.id.clone(),
                procedure_version: procedure.version,
                reason: Abstain::TriggerMiss,
            },
            None => ReplayOutcome::Miss,
        }
    }

    /// Replay and record the receipt. Every outcome leaves evidence — a solved
    /// answer, a typed abstention, and a miss alike — so the history can never
    /// show a replay that happened but left no trace.
    pub fn try_replay_recorded(&mut self, query: &Query, world: &dyn WorldView) -> ReplayOutcome {
        let outcome = self.try_replay(query, world);
        if let ReplayOutcome::Solved { procedure_id, .. } = &outcome {
            let id = procedure_id.clone();
            self.count_replay(&id);
        }
        let trigger = format!("{:?}:{}", query.kind, query.symbol);
        let revision = world.revision();
        let receipt = match &outcome {
            ReplayOutcome::Solved {
                procedure_id,
                procedure_version,
                ..
            } => ReplayReceipt {
                procedure_id: procedure_id.clone(),
                procedure_version: *procedure_version,
                world_revision: revision,
                matched_trigger: trigger,
                abstain: None,
                model_calls: 0,
            },
            ReplayOutcome::Abstained {
                procedure_id,
                procedure_version,
                reason,
            } => ReplayReceipt {
                procedure_id: procedure_id.clone(),
                procedure_version: *procedure_version,
                world_revision: revision,
                matched_trigger: trigger,
                abstain: Some(reason.clone()),
                model_calls: 0,
            },
            ReplayOutcome::Miss => ReplayReceipt {
                procedure_id: String::new(),
                procedure_version: 0,
                world_revision: revision,
                matched_trigger: String::new(),
                abstain: None,
                model_calls: 0,
            },
        };
        self.receipts.push_back(receipt);
        while self.receipts.len() > RECEIPT_HISTORY {
            self.receipts.pop_front();
        }
        outcome
    }

    /// Count a successful replay and advance SelfTested -> Replayed at the
    /// threshold. Called by the recorded replay path; a Miss/abstention never
    /// advances anything.
    fn count_replay(&mut self, procedure_id: &str) {
        for slot in self.procedures.values_mut() {
            for procedure in slot.iter_mut() {
                if procedure.id == procedure_id {
                    procedure.replays += 1;
                    if procedure.state == ProcedureState::SelfTested
                        && procedure.replays >= REPLAY_THRESHOLD
                    {
                        procedure.state = ProcedureState::Replayed;
                    }
                }
            }
        }
    }

    /// Independent validation: a second, caller-supplied case set the procedure
    /// must reproduce. Passing moves Replayed (or SelfTested) to Validated.
    pub fn validate(
        &mut self,
        procedure_id: &str,
        cases: &[Case],
        world: &dyn WorldView,
    ) -> Result<(), Verification> {
        let procedure = self
            .find(procedure_id)
            .cloned()
            .ok_or_else(|| Verification {
                passed: false,
                failures: vec![format!("no procedure {procedure_id}")],
            })?;
        let verification = verify(&procedure, cases, world);
        if !verification.passed {
            return Err(verification);
        }
        self.set_state(procedure_id, ProcedureState::Validated);
        Ok(())
    }

    /// Explicit admission: Validated -> Active. Refused for anything else.
    pub fn admit(&mut self, procedure_id: &str) -> Result<(), String> {
        let state = self.find(procedure_id).map(|p| p.state);
        match state {
            Some(ProcedureState::Validated) => {
                self.set_state(procedure_id, ProcedureState::Active);
                Ok(())
            }
            Some(other) => Err(format!(
                "cannot admit from {other:?}: validation comes first"
            )),
            None => Err(format!("no procedure {procedure_id}")),
        }
    }

    pub fn revoke(&mut self, procedure_id: &str, reason: impl Into<String>) {
        let reason = reason.into();
        for slot in self.procedures.values_mut() {
            for procedure in slot.iter_mut() {
                if procedure.id == procedure_id {
                    procedure.state = ProcedureState::Revoked;
                    procedure.revoked_reason = Some(reason.clone());
                }
            }
        }
    }

    pub fn expire(&mut self, procedure_id: &str) {
        self.set_state(procedure_id, ProcedureState::Expired);
    }

    pub fn demote(&mut self, procedure_id: &str) {
        self.set_state(procedure_id, ProcedureState::Demoted);
    }

    pub fn mark_unverifiable(&mut self, procedure_id: &str) {
        self.set_state(procedure_id, ProcedureState::Unverifiable);
    }

    /// The current state of a procedure, if it exists.
    pub fn state_of(&self, procedure_id: &str) -> Option<ProcedureState> {
        self.find(procedure_id).map(|p| p.state)
    }

    fn find(&self, procedure_id: &str) -> Option<&Procedure> {
        self.procedures
            .values()
            .flatten()
            .find(|p| p.id == procedure_id)
    }

    fn set_state(&mut self, procedure_id: &str, state: ProcedureState) {
        for slot in self.procedures.values_mut() {
            for procedure in slot.iter_mut() {
                if procedure.id == procedure_id {
                    procedure.state = state;
                }
            }
        }
    }

    /// The bounded receipt history, oldest first.
    pub fn receipts(&self) -> &VecDeque<ReplayReceipt> {
        &self.receipts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct FakeWorld {
        files: BTreeMap<String, String>,
        callers: BTreeMap<String, Vec<String>>,
        revision: Option<u64>,
    }

    impl FakeWorld {
        fn new(revision: u64) -> Self {
            let mut files = BTreeMap::new();
            files.insert("alpha".to_string(), "src/alpha.rs".to_string());
            let mut callers = BTreeMap::new();
            callers.insert("alpha".to_string(), vec!["src/beta.rs".to_string()]);
            Self {
                files,
                callers,
                revision: Some(revision),
            }
        }
    }

    impl WorldView for FakeWorld {
        fn file_for_symbol(&self, symbol: &str) -> Option<String> {
            self.files.get(symbol).cloned()
        }
        fn callers_of(&self, symbol: &str) -> Option<Vec<String>> {
            self.callers.get(symbol).cloned()
        }
        fn revision(&self) -> Option<u64> {
            self.revision
        }
    }

    fn resolution(world: &FakeWorld, model_calls: &Cell<u32>, query: Query) -> ResolutionRecord {
        // The "expensive" resolver: exactly one model call, then the answer.
        model_calls.set(model_calls.get() + 1);
        let value = world.file_for_symbol(&query.symbol).unwrap_or_default();
        ResolutionRecord {
            query: query.clone(),
            value,
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: query.symbol,
            },
        }
    }

    #[test]
    fn first_occurrence_costs_a_model_call_and_replay_costs_none() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");

        let record = resolution(&world, &calls, query.clone());
        assert_eq!(
            calls.get(),
            1,
            "the first occurrence must call the model once"
        );

        let mut tree = ReflexTree::new();
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        let cases = vec![Case {
            query: query.clone(),
            expected: Expected::Value("src/alpha.rs".to_string()),
        }];
        assert_eq!(
            tree.promote(procedure, &cases, &world).expect("verifies"),
            1
        );

        match tree.try_replay(&query, &world) {
            ReplayOutcome::Solved {
                value,
                procedure_version,
                ..
            } => {
                assert_eq!(value, "src/alpha.rs");
                assert_eq!(procedure_version, 1);
            }
            other => panic!("expected Solved, got {other:?}"),
        }
        assert_eq!(calls.get(), 1, "replay must not call the model");
    }

    #[test]
    fn unmatched_symbol_of_a_known_kind_abstains_with_trigger_miss() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let mut tree = ReflexTree::new();
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = resolution(&world, &calls, query.clone());
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        tree.promote(
            procedure,
            &[Case {
                query: query.clone(),
                expected: Expected::Value("src/alpha.rs".into()),
            }],
            &world,
        )
        .expect("verifies");

        let other = Query::new(QueryKind::ResolveSymbol, "gamma");
        match tree.try_replay(&other, &world) {
            ReplayOutcome::Abstained {
                reason: Abstain::TriggerMiss,
                ..
            } => {}
            outcome => panic!("expected TriggerMiss abstention, got {outcome:?}"),
        }
        assert_eq!(calls.get(), 1, "an abstention must not call the model");
    }

    #[test]
    fn a_world_revision_bump_abstains_instead_of_answering_stale() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let mut tree = ReflexTree::new();
        let record = resolution(&world, &calls, query.clone());
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        tree.promote(
            procedure,
            &[Case {
                query: query.clone(),
                expected: Expected::Value("src/alpha.rs".into()),
            }],
            &world,
        )
        .expect("verifies");

        let bumped = FakeWorld::new(8);
        match tree.try_replay(&query, &bumped) {
            ReplayOutcome::Abstained {
                reason: Abstain::RevisionChanged { recorded, current },
                ..
            } => {
                assert_eq!(recorded, 7);
                assert_eq!(current, Some(8));
            }
            outcome => panic!("expected RevisionChanged, got {outcome:?}"),
        }
    }

    #[test]
    fn a_failing_verification_case_is_never_recorded_and_is_named() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = resolution(&world, &calls, query.clone());
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        let mut tree = ReflexTree::new();
        let cases = vec![Case {
            query: query.clone(),
            expected: Expected::Value("src/OTHER.rs".to_string()),
        }];
        let err = tree
            .promote(procedure, &cases, &world)
            .expect_err("must refuse");
        assert!(!err.passed);
        assert!(
            err.failures.iter().any(|f| f.contains("alpha")),
            "the failure must name the case: {err:?}"
        );
        assert_eq!(
            tree.len(),
            0,
            "an unverified procedure must never be recorded"
        );
    }

    #[test]
    fn recompiling_the_same_trigger_stores_version_two_and_replay_reports_it() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let mut tree = ReflexTree::new();
        let cases = vec![Case {
            query: query.clone(),
            expected: Expected::Value("src/alpha.rs".to_string()),
        }];

        let first = compile_from_resolution(&resolution(&world, &calls, query.clone()), "trace:1")
            .expect("compiles");
        assert_eq!(tree.promote(first, &cases, &world).expect("verifies"), 1);
        let second = compile_from_resolution(&resolution(&world, &calls, query.clone()), "trace:2")
            .expect("compiles");
        assert_eq!(tree.promote(second, &cases, &world).expect("verifies"), 2);

        match tree.try_replay(&query, &world) {
            ReplayOutcome::Solved {
                procedure_version, ..
            } => assert_eq!(procedure_version, 2),
            outcome => panic!("expected Solved at version 2, got {outcome:?}"),
        }
    }

    #[test]
    fn compilation_refuses_missing_revision_and_unsupported_actions() {
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let no_revision = ResolutionRecord {
            query: query.clone(),
            value: "src/alpha.rs".into(),
            world_revision: None,
            action: Action::ResolveSymbolToFile {
                symbol: "alpha".into(),
            },
        };
        assert_eq!(
            compile_from_resolution(&no_revision, "t"),
            Err(CompileError::MissingRevision)
        );

        let unsupported = ResolutionRecord {
            query,
            value: String::new(),
            world_revision: Some(7),
            action: Action::Unsupported {
                op: "write_file".into(),
            },
        };
        assert_eq!(
            compile_from_resolution(&unsupported, "t"),
            Err(CompileError::UnsupportedAction("write_file".into()))
        );
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeMap;

    struct FakeWorld {
        files: BTreeMap<String, String>,
        revision: Option<u64>,
    }

    impl FakeWorld {
        fn new(revision: u64) -> Self {
            let mut files = BTreeMap::new();
            files.insert("alpha".to_string(), "src/alpha.rs".to_string());
            Self {
                files,
                revision: Some(revision),
            }
        }
    }

    impl WorldView for FakeWorld {
        fn file_for_symbol(&self, symbol: &str) -> Option<String> {
            self.files.get(symbol).cloned()
        }
        fn callers_of(&self, _symbol: &str) -> Option<Vec<String>> {
            None
        }
        fn revision(&self) -> Option<u64> {
            self.revision
        }
    }

    fn promoted_tree(world: &FakeWorld, calls: &Cell<u32>) -> (ReflexTree, Query) {
        calls.set(calls.get() + 1);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = ResolutionRecord {
            query: query.clone(),
            value: "src/alpha.rs".to_string(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: "alpha".to_string(),
            },
        };
        let mut tree = ReflexTree::new();
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        tree.promote(
            procedure,
            &[Case {
                query: query.clone(),
                expected: Expected::Value("src/alpha.rs".to_string()),
            }],
            world,
        )
        .expect("verifies");
        (tree, query)
    }

    #[test]
    fn a_solved_replay_receipt_names_the_version_and_reports_zero_model_calls() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let (mut tree, query) = promoted_tree(&world, &calls);

        let outcome = tree.try_replay_recorded(&query, &world);
        assert!(matches!(
            outcome,
            ReplayOutcome::Solved {
                procedure_version: 1,
                ..
            }
        ));
        assert_eq!(tree.receipts().len(), 1);
        let r = tree.receipts().back().unwrap();
        assert_eq!(r.procedure_version, 1);
        assert!(!r.procedure_id.is_empty());
        assert_eq!(
            r.model_calls, 0,
            "a replayed answer must cost zero model calls"
        );
        assert_eq!(r.world_revision, Some(7));
        assert_eq!(r.matched_trigger, "ResolveSymbol:alpha");
        assert!(r.abstain.is_none());
        assert_eq!(calls.get(), 1, "only the first occurrence called the model");
    }

    #[test]
    fn an_abstained_replay_receipt_carries_the_typed_reason_and_the_refused_version() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let (mut tree, query) = promoted_tree(&world, &calls);

        let bumped = FakeWorld::new(8);
        let outcome = tree.try_replay_recorded(&query, &bumped);
        assert!(matches!(
            outcome,
            ReplayOutcome::Abstained {
                reason: Abstain::RevisionChanged { .. },
                ..
            }
        ));
        let r = tree.receipts().back().unwrap();
        assert_eq!(
            r.procedure_version, 1,
            "the receipt names the version it refused"
        );
        assert!(matches!(
            r.abstain,
            Some(Abstain::RevisionChanged {
                recorded: 7,
                current: Some(8)
            })
        ));
        assert_eq!(r.model_calls, 0);
    }

    #[test]
    fn a_miss_leaves_a_receipt_with_no_procedure_and_zero_model_calls() {
        let world = FakeWorld::new(7);
        let tree = ReflexTree::new();
        let mut tree = tree;
        let unknown = Query::new(QueryKind::ListCallers, "alpha");
        let outcome = tree.try_replay_recorded(&unknown, &world);
        assert_eq!(outcome, ReplayOutcome::Miss);
        let r = tree
            .receipts()
            .back()
            .expect("a miss is evidence, it must be recorded");
        assert!(r.procedure_id.is_empty());
        assert_eq!(r.procedure_version, 0);
        assert_eq!(r.model_calls, 0);
        assert!(r.abstain.is_none());
        assert_eq!(r.matched_trigger, "", "a miss matches nothing");
    }

    #[test]
    fn receipt_history_is_bounded_and_ordered() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        let (mut tree, query) = promoted_tree(&world, &calls);

        for _ in 0..70 {
            tree.try_replay_recorded(&query, &world);
        }
        assert_eq!(
            tree.receipts().len(),
            RECEIPT_HISTORY,
            "history must cap at {RECEIPT_HISTORY}"
        );
        // Oldest six were dropped: the surviving deque is ordered oldest -> newest.
        assert_eq!(tree.receipts().front().unwrap().procedure_version, 1);
        assert_eq!(tree.receipts().back().unwrap().procedure_version, 1);
        assert_eq!(tree.receipts().len(), 64);
    }

    #[test]
    fn a_refused_procedure_produces_no_receipt_at_all() {
        let world = FakeWorld::new(7);
        let calls = Cell::new(0u32);
        calls.set(calls.get() + 1);
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = ResolutionRecord {
            query: query.clone(),
            value: "src/alpha.rs".to_string(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: "alpha".to_string(),
            },
        };
        let procedure = compile_from_resolution(&record, "trace:1").expect("compiles");
        let mut tree = ReflexTree::new();
        let err = tree
            .promote(
                procedure,
                &[Case {
                    query: query.clone(),
                    expected: Expected::Value("src/WRONG.rs".to_string()),
                }],
                &world,
            )
            .expect_err("verification must refuse");
        assert!(!err.passed);
        assert_eq!(tree.len(), 0, "nothing recorded");
        // Nothing to replay: a replay attempt is a Miss, and only the miss is
        // evidenced — never a receipt claiming a procedure answered.
        let outcome = tree.try_replay_recorded(&query, &world);
        assert_eq!(outcome, ReplayOutcome::Miss);
        assert_eq!(tree.receipts().len(), 1);
        assert!(tree.receipts().back().unwrap().procedure_id.is_empty());
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeWorld {
        files: BTreeMap<String, String>,
        revision: Option<u64>,
    }
    impl FakeWorld {
        fn new(revision: u64) -> Self {
            let mut files = BTreeMap::new();
            files.insert("alpha".into(), "src/alpha.rs".into());
            Self {
                files,
                revision: Some(revision),
            }
        }
    }
    impl WorldView for FakeWorld {
        fn file_for_symbol(&self, s: &str) -> Option<String> {
            self.files.get(s).cloned()
        }
        fn callers_of(&self, _s: &str) -> Option<Vec<String>> {
            None
        }
        fn revision(&self) -> Option<u64> {
            self.revision
        }
    }

    fn promoted(world: &FakeWorld) -> (ReflexTree, Query, String) {
        let query = Query::new(QueryKind::ResolveSymbol, "alpha");
        let record = ResolutionRecord {
            query: query.clone(),
            value: "src/alpha.rs".into(),
            world_revision: world.revision(),
            action: Action::ResolveSymbolToFile {
                symbol: "alpha".into(),
            },
        };
        let mut tree = ReflexTree::new();
        let p = compile_from_resolution(&record, "trace").expect("compiles");
        let id = p.id.clone();
        tree.promote(
            p,
            &[Case {
                query: query.clone(),
                expected: Expected::Value("src/alpha.rs".into()),
            }],
            world,
        )
        .expect("verifies");
        (tree, query, id)
    }

    #[test]
    fn promotion_lands_in_self_tested_and_replays_advance_to_replayed() {
        let world = FakeWorld::new(7);
        let (mut tree, query, id) = promoted(&world);
        assert_eq!(tree.state_of(&id), Some(ProcedureState::SelfTested));
        for _ in 0..REPLAY_THRESHOLD {
            let outcome = tree.try_replay_recorded(&query, &world);
            assert!(matches!(outcome, ReplayOutcome::Solved { .. }));
        }
        assert_eq!(tree.state_of(&id), Some(ProcedureState::Replayed));
    }

    #[test]
    fn independent_validation_then_admission_reaches_active() {
        let world = FakeWorld::new(7);
        let (mut tree, query, id) = promoted(&world);
        let cases = vec![Case {
            query: query.clone(),
            expected: Expected::Value("src/alpha.rs".into()),
        }];
        tree.validate(&id, &cases, &world).expect("validates");
        assert_eq!(tree.state_of(&id), Some(ProcedureState::Validated));
        tree.admit(&id).expect("admits");
        assert_eq!(tree.state_of(&id), Some(ProcedureState::Active));
    }

    #[test]
    fn admission_without_validation_is_refused() {
        let world = FakeWorld::new(7);
        let (mut tree, _query, id) = promoted(&world);
        let err = tree.admit(&id).expect_err("SelfTested cannot be admitted");
        assert!(err.contains("validation comes first"), "{err}");
        assert_eq!(tree.state_of(&id), Some(ProcedureState::SelfTested));
    }

    #[test]
    fn a_revoked_procedure_never_answers_and_carries_its_reason() {
        let world = FakeWorld::new(7);
        let (mut tree, query, id) = promoted(&world);
        tree.revoke(&id, "contradicted by observation 9");
        assert_eq!(tree.state_of(&id), Some(ProcedureState::Revoked));
        let outcome = tree.try_replay_recorded(&query, &world);
        match outcome {
            ReplayOutcome::Abstained {
                reason: Abstain::PreconditionFalse,
                ..
            } => {}
            other => panic!("a revoked procedure must abstain, got {other:?}"),
        }
        let p = tree
            .procedures()
            .find(|p| p.id == id)
            .expect("still recorded");
        assert_eq!(
            p.revoked_reason.as_deref(),
            Some("contradicted by observation 9")
        );
    }

    #[test]
    fn expired_and_demoted_and_unverifiable_states_do_not_answer() {
        let world = FakeWorld::new(7);
        for (apply, expected) in [
            (
                (|t: &mut ReflexTree, id: &str| t.expire(id)) as fn(&mut ReflexTree, &str),
                ProcedureState::Expired,
            ),
            (
                |t: &mut ReflexTree, id: &str| t.demote(id),
                ProcedureState::Demoted,
            ),
            (
                |t: &mut ReflexTree, id: &str| t.mark_unverifiable(id),
                ProcedureState::Unverifiable,
            ),
        ] {
            let (mut tree, query, id) = promoted(&world);
            apply(&mut tree, &id);
            assert_eq!(tree.state_of(&id), Some(expected));
            let outcome = tree.try_replay_recorded(&query, &world);
            assert!(
                matches!(
                    outcome,
                    ReplayOutcome::Abstained {
                        reason: Abstain::PreconditionFalse,
                        ..
                    }
                ),
                "{expected:?} must not answer: {outcome:?}"
            );
        }
    }
}
