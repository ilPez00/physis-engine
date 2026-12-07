//! System-One cognitive orchestration wiring.
//!
//! Bridges `physis-runtime` → `physis-cognition`: [`ObservationOracle`]
//! implements [`ExperienceOracle`] by scanning the observation log (cloned from
//! the `Runtime` snapshot) for prior `run:<argv>` / `transition:<action>`
//! outcomes (mirroring `physis.predict`), and the `Runtime` methods here
//! assemble a fresh [`Cascade`] from the current config on every `decide()`
//! call (the no-restart guarantee).
//!
//! Tier-0 deterministic only in this slice — embed/causal engines are NOT
//! registered here (WO-3 / WO-4 wire them later).

use std::collections::BTreeMap;
use std::sync::Arc;

use physis_cognition::deterministic::ExperienceOracle;
pub use physis_cognition::{
    AbstainEngine, Cascade, CognitionTrace, Decision, DecisionEngine, DecisionTrace, FeedbackScore,
    OptionCandidate, PrimitiveProgram, RuleEngine, SpanKind, State, StepTrace,
    TransitionCacheEngine,
};

// ═══════════════════════════════════════════════════════════════════════════════
// §WO-6 interpretation: "magic textbox" deterministic intent classification
// ═══════════════════════════════════════════════════════════════════════════════

/// Intent class for a `Runtime::answer` utterance, derived by deterministic
/// pattern matching only — never an LLM or embedder call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InterpretKind {
    /// "what depends on X" / "where is X used" / "show tests related to X" /
    /// generic substring query — the existing `Runtime::answer` routes.
    GoalFinding,
    /// "why is/are X …" — causal explanation request.
    WhyQuestion,
    /// "what is the state of X" — structural state lookup.
    StateQuery,
    /// Imperative action phrase ("restart k3s", "rollback …") — reaches
    /// `Runtime::decide` with candidates drawn from prior run observations.
    ActionRequest,
    /// "compare A and B" — equivalence / contrast request.
    Compare,
    /// "write/note/remind a note about X" — routes to the notebook, never the LLM.
    WriteNote,
}

/// Trace of how a single utterance was interpreted, returned alongside the
/// answer text by [`Runtime::answer_traced`]. `decision` is `Some` only for
/// [`InterpretKind::ActionRequest`] when candidates were non-empty and reached
/// the deterministic cascade.
///
/// This is the handoff record the external MCP agent consumes (Prompt B): it
/// exposes `goal`, `observed_refs`, `query_used`, `candidates_considered` and
/// the optional `DecisionTrace` so the agent can render a §19-style report
/// without re-running anything.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct InterpretationTrace {
    pub goal: String,
    pub observed_refs: Vec<String>,
    pub query_used: String,
    pub candidates_considered: Vec<String>,
    pub decision: Option<DecisionTrace>,
}

/// One accepted outcome: a successful task outcome paired with the decision
/// trace that preceded it. The pairing is evidence, not a claim that the
/// decision caused the outcome — it is what makes a crystallization traceable
/// to a check that actually ran and passed.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcceptedOutcome {
    pub decision_seq: u64,
    pub outcome_seq: u64,
    /// `true` when the paired outcome's derived verdict is `Success`.
    pub accepted: bool,
    pub state_digest: String,
    pub task: String,
    pub revision: String,
    pub changed_subjects: Vec<String>,
}

/// Classify an utterance into a deterministic [`InterpretKind`]. Lowercases
/// internally; pure function, no IO, no model.
pub fn classify_intent(utterance: &str) -> InterpretKind {
    let t = utterance.trim().to_ascii_lowercase();

    // WhyQuestion: "why is …" / "why are …".
    if t.starts_with("why is ") || t == "why is" || t.starts_with("why are ") || t == "why are" {
        return InterpretKind::WhyQuestion;
    }
    // StateQuery: "what is the state of …" / "state of …".
    if t.starts_with("what is the state of ") || t.starts_with("state of ") {
        return InterpretKind::StateQuery;
    }
    // Compare: "compare …".
    if t.starts_with("compare ") {
        return InterpretKind::Compare;
    }
    // WriteNote: "write/note/remind a note about X".
    if t.starts_with("write a note about ")
        || t.starts_with("note about ")
        || t.starts_with("remind me about ")
    {
        return InterpretKind::WriteNote;
    }
    // ActionRequest: imperative verbs, table-driven.
    const IMPERATIVE_VERBS: &[&str] = &[
        "restart", "redeploy", "rollback", "stop", "start", "deploy", "scale", "upgrade", "apply",
        "delete", "create", "kill", "resume",
    ];
    for v in IMPERATIVE_VERBS {
        if t == *v || t.starts_with(&format!("{v} ")) || t.starts_with(&format!("{v}\u{00a0}")) {
            return InterpretKind::ActionRequest;
        }
    }
    // Everything else — including the existing GoalFinding routes — stays here.
    InterpretKind::GoalFinding
}

// ═══════════════════════════════════════════════════════════════════════════════
// Public telemetry (returned by `Runtime::cognition_snapshot`)
// ═══════════════════════════════════════════════════════════════════════════════

/// In-memory decision telemetry, read-only snapshot. Counters live behind an
/// `Arc<Mutex<CognitionState>>` on `Runtime` and are updated inside `decide()`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct CognitionTelemetry {
    /// Total decisions recorded.
    pub decisions: u64,
    /// Per-backend decision count.
    pub by_backend: BTreeMap<String, u64>,
    /// Decisions that escalated (did not clear `accept`).
    pub escalations: u64,
    /// Decisions routed through a deterministic Tier-0 backend.
    pub deterministic_ops: u64,
    /// Decisions routed through a generation backend (Tier3/4). Grows only when
    /// `escalation_remote=true` and a generational leg is registered.
    pub generated_ops: u64,
    /// Compiled-rule replay hits (Tier-0a).
    pub compiled_hits: u64,
    /// S18: rules promoted to active — an explicit activation, never automatic.
    #[serde(default)]
    pub compiled_promotions: u64,
    /// S18: rules that matched the state and were refused for want of
    /// activation.
    #[serde(default)]
    pub compiled_refusals: u64,
    /// Per-primitive invocation count (resolved program steps executed via
    /// `ask`/`run_textbox_program`). Usage telemetry for the "weights".
    #[serde(default)]
    pub primitive_uses: BTreeMap<String, u64>,
    /// Moving rate: decisions / elapsed minutes since first decision in this process.
    pub decisions_per_min: f64,
    /// Average wall-clock latency per `decide()` call, in milliseconds.
    pub avg_latency_ms: f64,
    /// True when the counters were seeded from a `cognition-summary:<n>`
    /// observation on `Runtime::load` (i.e. sourced from disk, not fresh in
    /// this process). Surfaces let callers mark totals as persisted — they are
    /// only ever present when `sys1_trace_log` was true at load time.
    pub seeded_from_disk: bool,
}

impl CognitionTelemetry {
    /// Compiled cognition ratio: the fraction of decisions that were resolved
    /// by a deterministic Tier-0 backend, as `deterministic_ops / max(decisions, 1)`.
    ///
    /// Returns `0.0` when there have been no decisions yet (guards division by
    /// zero rather than producing `NaN`). This is the single canonical
    /// computation — `Runtime::compile_cognition_ratio` delegates here so every
    /// surface (HUD, CLI, MCP) reads the same number. WO-9 §1 / vision §16 —
    /// "compile expensive reasoning down".
    pub fn ratio(&self) -> f64 {
        let denom = self.decisions.max(1);
        self.deterministic_ops as f64 / denom as f64
    }
}

/// Mutable backing for [`CognitionTelemetry`]. Private — surfaces only see
/// the computed snapshot via `cognition_snapshot()`.
#[derive(Default)]
pub(crate) struct CognitionState {
    pub decisions: u64,
    pub by_backend: BTreeMap<String, u64>,
    pub escalations: u64,
    pub deterministic_ops: u64,
    pub generated_ops: u64,
    pub compiled_hits: u64,
    /// S18: rules promoted to active (validated flipped on, explicitly).
    pub compiled_promotions: u64,
    /// S18: rules that matched the state but were refused (not validated, or
    /// below the replay/success gate).
    pub compiled_refusals: u64,
    pub primitive_uses: BTreeMap<String, u64>,
    pub total_latency_ms: u128,
    /// Wall-clock millis of the first `decide()` call in this process.
    pub first_decision_ms: Option<u128>,
    /// True once counters have been seeded from a `cognition-summary:<n>`
    /// observation on `Runtime::load` (WO-9 survival-across-restart).
    pub seeded_from_disk: bool,
}

// ═══════════════════════════════════════════════════════════════════════════════
// WO-9: periodic summary observations + restart seeding
// ═══════════════════════════════════════════════════════════════════════════════

/// Compact persisted summary of the cognition counters. Written as the body of
/// a `cognition-summary:<decisions>` observation (gated on `sys1_trace_log`)
/// every 50 decisions and on explicit `physis cognition --log`, so the trend
/// survives restart: `Runtime::load` reads the newest one back and seeds the
/// in-memory `CognitionState` from it.
///
/// Canonical handoff shape for the external MCP agent (WO-9 Prompt C) and
/// WO-8's bench: the body is `serde_json::to_string(&CognitionSummary)` —
/// compact JSON, no spaces, fields in declaration order:
/// `{"decisions":N,"by_backend":{...},"escalations":N,"deterministic_ops":N,"generated_ops":N}`
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default, PartialEq)]
pub(crate) struct CognitionSummary {
    pub decisions: u64,
    pub by_backend: BTreeMap<String, u64>,
    pub escalations: u64,
    pub deterministic_ops: u64,
    pub generated_ops: u64,
    pub compiled_hits: u64,
    /// S18: explicit promotions (a rule activated by a human or a measured
    /// gate). Backwards compatible: old summaries simply read zero.
    #[serde(default)]
    pub compiled_promotions: u64,
    /// S18: rules refused for want of activation.
    #[serde(default)]
    pub compiled_refusals: u64,
    #[serde(default)]
    pub primitive_uses: BTreeMap<String, u64>,
}

impl CognitionSummary {
    /// Snapshot a locked [`CognitionState`] into a summary body.
    fn from_state(c: &CognitionState) -> Self {
        Self {
            decisions: c.decisions,
            by_backend: c.by_backend.clone(),
            escalations: c.escalations,
            deterministic_ops: c.deterministic_ops,
            generated_ops: c.generated_ops,
            compiled_hits: c.compiled_hits,
            compiled_promotions: c.compiled_promotions,
            compiled_refusals: c.compiled_refusals,
            primitive_uses: c.primitive_uses.clone(),
        }
    }
}

/// Find the newest `cognition-summary:<n>` observation and parse its body.
/// Returns `None` when there are none or none parse. Freshness is resolved by
/// the observation seq (append-order, monotonic), so the last summary on disk
/// wins. Subject form: `cognition-summary:<decisions>`.
pub(crate) fn load_latest_summary(
    observations: &[physis_kernel::Observation],
) -> Option<CognitionSummary> {
    let mut best: Option<(u64, CognitionSummary)> = None;
    for o in observations {
        if !o.subject.starts_with("cognition-summary:") {
            continue;
        }
        let parsed = serde_json::from_str::<CognitionSummary>(&o.body).ok()?;
        match &best {
            None => best = Some((o.seq, parsed)),
            Some((seq, _)) if o.seq > *seq => best = Some((o.seq, parsed)),
            _ => {}
        }
    }
    best.map(|(_, s)| s)
}

// ═══════════════════════════════════════════════════════════════════════════════
// Observation-scanning helpers (shared by Runtime impl + ObservationOracle)
// ═══════════════════════════════════════════════════════════════════════════════

/// Wall-clock millis since `UNIX_EPOCH`.
fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Scan the observation log for `run:<argv>` subjects and count successes per
/// action key. A run is successful when its body contains `exit:0`
/// (mirrors `physis.predict` / `physis-agent::run_bounded`).
fn scan_previous_transitions(observations: &[physis_kernel::Observation]) -> Vec<(String, u32)> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for o in observations {
        if let Some(action) = o.subject.strip_prefix("run:") {
            // Success = body contains "exit:0" (the status string
            // `run_bounded` writes into the observation body).
            if o.body.contains("exit:0") {
                *counts.entry(action.to_string()).or_insert(0) += 1;
            }
        }
    }
    // Return descending by count so the highest-success action sorts first.
    let mut v: Vec<(String, u32)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// Exact-match cache: return a previously chosen candidate id when a prior
/// *successful* observation pinpoints the same state. Checks two observation
/// shapes:
///
/// - `decision:<seq>` — body is a serialized `DecisionTrace`; if its
///   `state_digest` matches the current state and `selected` is among the
///   candidates, return it.
/// - `transition:<action>` — body is JSON with `state_before` / `outcome`; if
///   `state_before` equals the current state description, outcome is success,
///   and `action` matches a candidate id, return it.
fn exact_cached_match(
    observations: &[physis_kernel::Observation],
    state: &State,
    candidates: &[OptionCandidate],
) -> Option<String> {
    let candidate_ids: std::collections::HashSet<&str> =
        candidates.iter().map(|c| c.id.as_str()).collect();

    for o in observations {
        // Decision-trace observation (sys1_trace_log path).
        if o.subject.starts_with("decision:") {
            if let Ok(tr) = serde_json::from_str::<DecisionTrace>(&o.body) {
                if tr.state_digest == physis_cognition::trace::state_digest(state) {
                    if let Some(sel) = &tr.decision.selected {
                        if candidate_ids.contains(sel.as_str()) && !tr.escalated {
                            return Some(sel.clone());
                        }
                    }
                }
            }
            continue;
        }

        // Transition observation (physis.remember structured payload).
        if let Some(action) = o.subject.strip_prefix("transition:") {
            if let Ok(body) = serde_json::from_str::<serde_json::Value>(&o.body) {
                let state_before = body.get("state_before").and_then(|v| v.as_str());
                let outcome = body.get("outcome").and_then(|v| v.as_str());
                let is_success = match outcome {
                    Some(outcome_str) => outcome_str == "success" || outcome_str.contains("exit:0"),
                    None => o.body.contains("exit:0"),
                };
                if is_success
                    && state_before == Some(state.description.as_str())
                    && candidate_ids.contains(action)
                {
                    return Some(action.to_string());
                }
            }
        }
    }
    None
}

/// Owned, `'static` oracle that holds a snapshot of the observation log.
/// `build_cascade()` needs an `Arc<dyn ExperienceOracle>` (which requires
/// `Send + Sync`) but cannot borrow `&self` for `'static`, so it clones the
/// observations into this wrapper. The scanning logic lives in free functions
/// shared with any future direct `Runtime` impl.
pub(crate) struct ObservationOracle {
    pub(crate) observations: Vec<physis_kernel::Observation>,
}

impl ExperienceOracle for ObservationOracle {
    fn previous_transitions(&self, _state: &State) -> Vec<(String, u32)> {
        scan_previous_transitions(&self.observations)
    }
    fn preferences(&self, _state: &State) -> Vec<(String, u32)> {
        Vec::new()
    }
    fn cached_result(&self, state: &State, candidates: &[OptionCandidate]) -> Option<String> {
        exact_cached_match(&self.observations, state, candidates)
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// ExperienceOracle wiring
// ═══════════════════════════════════════════════════════════════════════════════

// NOTE: `ExperienceOracle` requires `Send + Sync`, but [`crate::Runtime`] is not
// Send+Sync because its `embedder` field holds `Box<dyn physis_projection::Embed>`
// (the `Embed` trait has no Send/Sync bound, and physis-projection is out of
// scope to change). Therefore we implement the oracle on [`ObservationOracle`]
// — an owned, Send+Sync snapshot of the observation log — instead of directly
// on `Runtime`. The scanning logic lives in free functions
// (`scan_previous_transitions`, `exact_cached_match`) so it can be shared; if
// Runtime ever becomes Send+Sync (e.g. the embedder is made Send+Sync upstream),
// `impl ExperienceOracle for Runtime` delegates to the same helpers.

impl crate::Runtime {
    /// `true` if the Tier-1 embed engine (feature `embed-local`) loaded weights.
    pub fn embed_engine_is_loaded(&self) -> bool {
        self.embed_engine_loaded
    }

    /// `true` if the Tier-2 causal engine (feature `causal-local`) loaded weights.
    pub fn causal_engine_is_loaded(&self) -> bool {
        self.causal_engine_loaded
    }

    /// `true` if the Tier-3 language-surface scorer (impossibLLM L2,
    /// feature `llm`) resolved a provider and is registered under
    /// `lang_backend = "tiny"`. Feature-off builds report false.
    pub fn lang_engine_is_loaded(&self) -> bool {
        #[cfg(feature = "llm")]
        {
            self.lang_engine_loaded && self.config.lang_backend == "tiny"
        }
        #[cfg(not(feature = "llm"))]
        {
            false
        }
    }

    /// Human-readable tier summary for the HUD: `T0a✓ T1✓ T2✗ T3✓ T0`
    /// showing which cascade layers are active. Compiled rules always
    /// present; embed/causal show the loaded state; T3 shows the
    /// language-surface scorer (feature + `lang_backend = tiny` together —
    /// the feature alone does not enable the tier).
    pub fn cascade_tier_status(&self) -> String {
        let compiled = self.load_compiled_rules();
        let t0a = if compiled.is_empty() {
            "T0a–"
        } else {
            "T0a✓"
        };
        let t1 = if self.embed_engine_is_loaded() {
            "T1✓"
        } else {
            "T1–"
        };
        let t2 = if self.causal_engine_is_loaded() {
            "T2✓"
        } else {
            "T2–"
        };
        let t3 = if self.lang_engine_is_loaded() {
            "T3✓"
        } else {
            "T3–"
        };
        format!("{} {} {} {} T0", t0a, t1, t2, t3)
    }

    /// Assemble a fresh escalation [`Cascade`] from the **current** config.
    ///
    /// The `TransitionCacheEngine` is always registered (engine accept 0.0 so
    /// it proposes whenever prior data exists); the cascade-level `accept` and
    /// `escalate_floor` come from `config.sys1_accept` / `config.sys1_escalate`.
    /// Tier-0a (compiled), Tier-1 (embed) and Tier-2 (causal) are registered
    /// when present; the transition-cache engine is always last so prior
    /// experience is the final fallback before escalation.
    pub fn build_cascade(&self) -> physis_cognition::Cascade {
        let observations = self.snap.observations.clone();
        let oracle: Arc<dyn physis_cognition::deterministic::ExperienceOracle> =
            Arc::new(ObservationOracle { observations });
        let det = Arc::new(TransitionCacheEngine::new(oracle, 0.0));
        let compiled = self.load_compiled_rules();
        let compiled_eng = Arc::new(physis_cognition::CompiledRuleEngine::new(
            compiled,
            self.config.compiled_min_rate,
            self.config.compiled_min_replays,
        ));
        let mut engines: Vec<Arc<dyn physis_cognition::DecisionEngine>> = vec![compiled_eng];
        if let Some(eng) = &self.embed_engine {
            engines.push(Arc::clone(eng));
        }
        if let Some(eng) = &self.causal_engine {
            engines.push(Arc::clone(eng));
        }
        // Tier-3 language-surface scorer (impossibLLM L2): registered LAST — the
        // final escalation before the deterministic transition cache was the
        // previous floor; now the tiny scorer is last, because a selection the
        // deterministic layers refused may still be a pure choice among the
        // provided candidates. The gate is re-checked per call, so a config
        // flip (lang_backend without restart) takes effect immediately, and an
        // unresolved provider keeps the cascade unchanged (honest abstain).
        #[cfg(feature = "llm")]
        if self.config.lang_backend == "tiny" {
            if let Some(eng) = &self.lang_engine {
                engines.push(Arc::clone(eng) as Arc<dyn physis_cognition::DecisionEngine>);
            }
        }
        engines.push(Arc::clone(&det) as Arc<dyn physis_cognition::DecisionEngine>);
        Cascade::new(engines, self.config.sys1_accept, self.config.sys1_escalate)
    }

    /// Load persisted `compiled-rule:*` observations, merge by pattern+candidate
    /// (newest wins on conflict), return the active set.
    /// Public read of the quarantined/activated rule set (newest wins on
    /// conflict). Used by surfaces and the crystallization experiment.
    pub fn compiled_rules(&self) -> Vec<physis_cognition::CompiledRule> {
        self.load_compiled_rules()
    }

    fn load_compiled_rules(&self) -> Vec<physis_cognition::CompiledRule> {
        let mut by_key: std::collections::HashMap<
            (String, String),
            physis_cognition::CompiledRule,
        > = std::collections::HashMap::new();
        for o in &self.snap.observations {
            if o.subject.starts_with("compiled-rule:") {
                if let Ok(rule) =
                    serde_json::from_str::<physis_cognition::CompiledRule>(o.body.trim())
                {
                    by_key.insert(
                        (rule.rule.pattern.clone(), rule.rule.candidate_id.clone()),
                        rule,
                    );
                }
            }
        }
        by_key.into_values().collect()
    }

    /// Run the escalation cascade over `options` for `state`, record telemetry,
    /// and (when `sys1_trace_log` is on) persist the `DecisionTrace` as a
    /// `decision:<seq>` observation. The cascade is rebuilt fresh from the
    /// current config on every call — no restart needed.
    pub fn decide(&self, state: State, options: Vec<OptionCandidate>) -> DecisionTrace {
        let t0 = std::time::Instant::now();
        // The execution trace for this decision. Built even when the log is
        // off — the cost is a few hundred bytes and it keeps one code path —
        // but only persisted under `sys1_trace_log`.
        let mut tr = crate::trace_context::TraceContext::start("decide", state.description.clone());
        tr.begin(
            physis_cognition::SpanKind::Decide,
            "cascade",
            format!("{} candidates", options.len()),
        );
        let cascade = self.build_cascade();
        let trace = cascade.decide(&state, &options);
        let elapsed_ms = t0.elapsed().as_millis();
        tr.end(format!(
            "backend={} selected={} confidence={:.3} escalated={}",
            trace.decision.backend,
            trace.decision.selected.as_deref().unwrap_or("<none>"),
            trace.decision.confidence,
            trace.escalated
        ));
        tr.set_output(trace.decision.selected.clone().unwrap_or_default());

        // Capture a summary snapshot (if due) inside the lock; the observation
        // is appended *outside* the lock so the mutex is never held across store
        // I/O (Drop-locking is fragile in Rust — WO-9 forbids a Drop impl).
        let mut maybe_summary: Option<CognitionSummary> = None;

        // Update telemetry counters.
        if let Ok(mut c) = self.cognition.lock() {
            c.decisions += 1;
            *c.by_backend
                .entry(trace.decision.backend.clone())
                .or_insert(0) += 1;
            if trace.decision.backend.starts_with("deterministic:") {
                c.deterministic_ops += 1;
            } else {
                c.generated_ops += 1;
            }
            if trace.escalated {
                c.escalations += 1;
            }
            if trace.decision.backend.starts_with("compiled:") {
                c.compiled_hits += 1;
            }
            // S18: a quarantined rule that matches the state was *refused* —
            // it is in the world, it would have helped, and it is not allowed
            // to fire until someone activates it.
            for rule in self.load_compiled_rules() {
                if !rule.validated && state.description.contains(&rule.rule.pattern) {
                    c.compiled_refusals += 1;
                }
            }
            c.total_latency_ms += elapsed_ms;
            if c.first_decision_ms.is_none() {
                c.first_decision_ms = Some(now_ms());
            }
            // WO-9: periodic summary every 50 decisions, gated on sys1_trace_log
            // (the same flag that governs decision-trace persistence) so default
            // behaviour is byte-identical when the flag is off.
            if self.config.sys1_trace_log && c.decisions % 50 == 0 {
                maybe_summary = Some(CognitionSummary::from_state(&c));
            }
        }

        // Trace logging: persist the DecisionTrace as an observation.
        // Mirrors `physis.remember`'s usage of `append_observation`.
        if self.config.sys1_trace_log {
            let next_seq = self
                .snap
                .observations
                .last()
                .map(|o| o.seq + 1)
                .unwrap_or(0);
            let body = serde_json::to_string(&trace).unwrap_or_default();
            let obs = physis_kernel::Observation::new("runtime", format!("decision:{next_seq}"))
                .with_body(body)
                .by("physis-runtime:decide");
            // The seq the store actually assigned is what the trace cites; the
            // predicted one is only a label. On a concurrent append they differ,
            // and a trace that pointed at a guessed seq would be a broken link.
            if let Ok(recorded) = physis_store::append_observation(&self.paths, obs) {
                tr.set_decision_seq(recorded.seq);
            }
            if let Some(revision) = self.snap.revision.clone() {
                tr.set_revision(revision);
            }
            self.record_trace(&tr.finish());
        }

        // WO-9: flush the periodic cognition-summary (modulo-50), still gated on
        // sys1_trace_log (captured above). Best-effort: never blocks the decision.
        if let Some(summary) = maybe_summary {
            let body = serde_json::to_string(&summary).unwrap_or_default();
            let obs = physis_kernel::Observation::new(
                "runtime",
                format!("cognition-summary:{}", summary.decisions),
            )
            .with_body(body)
            .by("physis-runtime:decide");
            let _ = physis_store::append_observation(&self.paths, obs);
        }

        trace
    }

    /// Read-only snapshot of the in-memory decision counters.
    pub fn cognition_snapshot(&self) -> CognitionTelemetry {
        let c = match self.cognition.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = now_ms();
        let decisions_per_min = match (c.first_decision_ms, c.decisions) {
            (Some(first), n) if n > 0 && now > first => {
                let elapsed_min = (now - first) as f64 / 60_000.0;
                n as f64 / elapsed_min
            }
            _ => 0.0,
        };
        let avg_latency_ms = if c.decisions > 0 {
            c.total_latency_ms as f64 / c.decisions as f64
        } else {
            0.0
        };
        CognitionTelemetry {
            decisions: c.decisions,
            by_backend: c.by_backend.clone(),
            escalations: c.escalations,
            deterministic_ops: c.deterministic_ops,
            generated_ops: c.generated_ops,
            compiled_hits: c.compiled_hits,
            compiled_promotions: c.compiled_promotions,
            compiled_refusals: c.compiled_refusals,
            primitive_uses: c.primitive_uses.clone(),
            decisions_per_min,
            avg_latency_ms,
            seeded_from_disk: c.seeded_from_disk,
        }
    }

    // ═══════════════════════════════════════════════════════════════════════════════
    // WO-9: ratio metric + explicit summary flush
    // ═══════════════════════════════════════════════════════════════════════════════

    /// Compiled cognition ratio = `deterministic_ops / max(decisions, 1)`.
    ///
    /// Canonical API for surfaces (HUD, CLI, MCP). Delegates to
    /// [`CognitionTelemetry::ratio`] over a fresh snapshot so every consumer
    /// reads the same number. Returns `0.0` when there are no decisions yet
    /// (guards division by zero, yields `0.0` not `NaN`).
    pub fn compile_cognition_ratio(&self) -> f64 {
        self.cognition_snapshot().ratio()
    }

    /// Explicitly flush the current counters as a `cognition-summary:<n>`
    /// observation. This is the runtime counterpart of `physis cognition --log`.
    ///
    /// A no-op (returns `None`) when `sys1_trace_log` is false: summaries are
    /// only persisted alongside decision traces, so the default build never
    /// writes them and stays byte-identical to before. When flushed, the
    /// returned `u64` is the decision count at flush time.
    pub fn append_cognition_summary(&self) -> Option<u64> {
        if !self.config.sys1_trace_log {
            return None;
        }
        let summary = {
            let c = match self.cognition.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            CognitionSummary::from_state(&c)
        };
        let body = serde_json::to_string(&summary).unwrap_or_default();
        let obs = physis_kernel::Observation::new(
            "runtime",
            format!("cognition-summary:{}", summary.decisions),
        )
        .with_body(body)
        .by("physis-runtime:cognition-log");
        let _ = physis_store::append_observation(&self.paths, obs);
        Some(summary.decisions)
    }

    /// Re-read `.physis/config.json` from disk and swap the stored config in
    /// place. `decide()` always reads the live config via `build_cascade()`,
    /// so a config file edited while the process runs takes effect on the next
    /// `decide()` call without reloading the store.
    ///
    /// The embedder is *not* re-resolved here: selection happens at load time
    /// from a factory passed by value, so there is no shared factory hook left
    /// to sync. Call `Runtime::load` again to pick up a backend change.
    pub fn reload_config(&mut self) {
        let cfg_path = physis_config::RuntimeConfig::path_for(&self.tree);
        self.config = physis_config::RuntimeConfig::load(Some(&cfg_path));
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// §WO-6 interpretation helpers (pure, deterministic, no model)
// ═══════════════════════════════════════════════════════════════════════════════

/// Extract the target noun-phrase from a lowercased utterance, used both as the
/// trace `goal` and as the `observed_refs` needle. Deterministic; never panics.
/// Forecast verification rows from the observation log (appended by `physis
/// forecast --verify-against`). Deterministic: log order, only the latest
/// `limit` records. Bodies carry `verdict:X predicted:Y measured:Z …`.
fn forecast_log_rows(observations: &[physis_kernel::Observation], limit: usize) -> Vec<String> {
    fn token<'a>(body: &'a str, prefix: &str) -> &'a str {
        body.split_whitespace()
            .find_map(|t| t.strip_prefix(prefix))
            .unwrap_or("-")
    }
    let mut rows: Vec<String> = observations
        .iter()
        .filter(|o| o.subject.starts_with("forecast:"))
        .map(|o| {
            format!(
                "#{} verdict={} predicted={} measured={} ({})",
                o.seq,
                token(&o.body, "verdict:"),
                token(&o.body, "predicted:"),
                token(&o.body, "measured:"),
                o.subject
            )
        })
        .collect();
    if rows.len() > limit {
        rows.split_off(rows.len() - limit)
    } else {
        rows
    }
}

fn extract_goal(lower: &str, kind: InterpretKind) -> String {
    match kind {
        InterpretKind::WhyQuestion => {
            for p in ["why is ", "why are "] {
                if let Some(x) = crate::after(lower, p) {
                    return crate::clean(x).to_string();
                }
            }
            crate::clean(lower).to_string()
        }
        InterpretKind::StateQuery => {
            for p in ["what is the state of ", "state of "] {
                if let Some(x) = crate::after(lower, p) {
                    return crate::clean(x).to_string();
                }
            }
            crate::clean(lower).to_string()
        }
        InterpretKind::Compare => {
            if let Some(x) = crate::after(lower, "compare ") {
                crate::clean(x).to_string()
            } else {
                crate::clean(lower).to_string()
            }
        }
        InterpretKind::GoalFinding => {
            if let Some(x) = crate::after(lower, "what depends on") {
                return crate::clean(x).to_string();
            }
            if let Some(x) = crate::after(lower, "where is") {
                return crate::clean(x).to_string();
            }
            if let Some(x) = crate::after(lower, "show tests related to") {
                return crate::clean(x).to_string();
            }
            crate::clean(lower).to_string()
        }
        InterpretKind::ActionRequest => action_object(lower),
        InterpretKind::WriteNote => {
            for p in ["write a note about ", "note about ", "remind me about "] {
                if let Some(x) = crate::after(lower, p) {
                    return crate::clean(x).to_string();
                }
            }
            crate::clean(lower).to_string()
        }
    }
}

/// Drop a leading imperative verb from a lowercased utterance, returning the
/// object/target it acts on (e.g. "restart k3s" → "k3s"). Deterministic.
fn action_object(lower: &str) -> String {
    const IMPERATIVE_VERBS: &[&str] = &[
        "restart", "redeploy", "rollback", "stop", "start", "deploy", "scale", "upgrade", "apply",
        "delete", "create", "kill", "resume",
    ];
    for v in IMPERATIVE_VERBS {
        if lower == *v {
            return String::new();
        }
        if let Some(rest) = lower.strip_prefix(&format!("{v} ")) {
            return crate::clean(rest).to_string();
        }
        if let Some(rest) = lower.strip_prefix(&format!("{v}\u{00a0}")) {
            return crate::clean(rest).to_string();
        }
    }
    crate::clean(lower).to_string()
}

/// Snapshot entities whose id or label mentions `needle` (case-insensitive),
/// returned as sorted, de-duplicated entity ids. These are pointers into the
/// existing snapshot — never a second graph.
fn observed_refs(snap: &physis_query::Snapshot, needle: &str) -> Vec<String> {
    let n = needle.to_ascii_lowercase();
    if n.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = snap
        .entities
        .values()
        .filter(|e| {
            e.id.0.to_ascii_lowercase().contains(&n) || e.label.to_ascii_lowercase().contains(&n)
        })
        .map(|e| e.id.0.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Build choice candidates from prior `run:<argv>` successes whose action key
/// mentions `object`. Reuses the shared [`scan_previous_transitions`] so the
/// ActionRequest path consults exactly the same experience source as
/// `Runtime::decide`. Deterministic, no model.
fn action_candidates_from_experience(
    observations: &[physis_kernel::Observation],
    object: &str,
    limit: usize,
) -> Vec<OptionCandidate> {
    let transitions = scan_previous_transitions(observations);
    let needle = object.to_ascii_lowercase();
    let mut out: Vec<OptionCandidate> = Vec::new();
    for (action, succ) in transitions {
        if !needle.is_empty() && !action.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        out.push(OptionCandidate {
            id: action,
            semantic_description: format!("prior run success (n={succ})"),
            tags: Vec::new(),
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

impl crate::Runtime {
    /// Interpret a question *with a trace*.
    ///
    /// Deterministic only: intent is classified by [`classify_intent`], the
    /// existing GoalFinding routes are preserved verbatim, and ActionRequests
    /// reach [`Runtime::decide`] over candidates derived from prior `run:`
    /// observations. No LLM, no embedder, no IO on the answer path.
    ///
    /// Returns `(items, Maybe<InterpretationTrace>)`. The trace is `Some` for
    /// every classified intent (the interpretation always ran); `decision` is
    /// `Some` only when an ActionRequest had non-empty candidates and reached
    /// the deterministic cascade.
    pub fn answer_traced(
        &self,
        question: &str,
        limit: usize,
    ) -> (Vec<String>, Option<InterpretationTrace>) {
        let q = question.trim();
        let lower = q.to_ascii_lowercase();
        let kind = classify_intent(q);
        let eng = self.engine();
        let goal = extract_goal(&lower, kind);

        let mut trace = InterpretationTrace {
            goal: goal.clone(),
            observed_refs: observed_refs(&self.snap, &goal),
            query_used: "search".to_string(),
            candidates_considered: Vec::new(),
            decision: None,
        };

        match kind {
            InterpretKind::ActionRequest => {
                // Candidates from prior experience mentioning the relevant object.
                let object = action_object(&lower);
                let candidates =
                    action_candidates_from_experience(&self.snap.observations, &object, limit);
                trace.candidates_considered = candidates.iter().map(|c| c.id.clone()).collect();

                if candidates.is_empty() {
                    // No prior experience → deterministic substring search still
                    // returns evidence, but no decision trace is produced.
                    trace.query_used = "search".to_string();
                    (eng.search(q, limit), Some(trace))
                } else {
                    trace.query_used = "decide".to_string();
                    let state = State {
                        description: format!("action:{object}"),
                        refs: if object.is_empty() {
                            Vec::new()
                        } else {
                            vec![format!("entity:{object}")]
                        },
                        metrics: BTreeMap::new(),
                    };
                    let dt = self.decide(state, candidates);
                    let mut items: Vec<String> = vec![format!(
                        "decided: selected={} backend={} confidence={:.2}",
                        dt.decision
                            .selected
                            .clone()
                            .unwrap_or_else(|| "(none)".into()),
                        dt.decision.backend,
                        dt.decision.confidence
                    )];
                    items.extend(
                        dt.candidates
                            .iter()
                            .map(|(id, p)| format!("  {id} p={p:.2}")),
                    );
                    trace.decision = Some(dt);
                    (items, Some(trace))
                }
            }
            InterpretKind::GoalFinding => {
                // Forecast route first: a "forecast" question is about the
                // appended forecast records (see `physis forecast
                // --verify-against`), which text search cannot reach.
                if lower.contains("forecast") {
                    trace.query_used = "forecast_log".to_string();
                    let rows = forecast_log_rows(&self.snap.observations, limit);
                    return (
                        if rows.is_empty() && limit > 0 {
                            vec![eng.absence_note("FORECAST", q)]
                        } else {
                            rows
                        },
                        Some(trace),
                    );
                }
                // Preserve the EXACT existing "no model" routes from answer().
                if let Some(x) = crate::after(&lower, "what depends on") {
                    trace.query_used = "depends_on".to_string();
                    let direct = eng.depends_on(crate::clean(x));
                    if !direct.is_empty() {
                        return (direct, Some(trace));
                    }
                    // No declared DEPENDS_ON edges: fall back to structural usage so
                    // the question still returns evidence instead of silence. Usage
                    // rows carry their predicate, so dependency ≠ usage stays visible.
                    let rows = eng
                        .used_by(crate::clean(x))
                        .into_iter()
                        .take(limit)
                        .collect::<Vec<_>>();
                    return (
                        if rows.is_empty() && limit > 0 {
                            vec![eng.absence_note("DEPENDS_ON/USAGE", crate::clean(x))]
                        } else {
                            rows
                        },
                        Some(trace),
                    );
                }
                if let Some(x) = crate::after(&lower, "where is") {
                    trace.query_used = "used_by".to_string();
                    let x = crate::clean(x);
                    let x = x.strip_suffix(" used").unwrap_or(x);
                    let rows = eng.used_by(x).into_iter().take(limit).collect::<Vec<_>>();
                    return (
                        if rows.is_empty() && limit > 0 {
                            vec![eng.absence_note("USAGE", x)]
                        } else {
                            rows
                        },
                        Some(trace),
                    );
                }
                if let Some(x) = crate::after(&lower, "show tests related to") {
                    trace.query_used = "related_tests".to_string();
                    let rows = eng
                        .related_tests(crate::clean(x))
                        .into_iter()
                        .take(limit)
                        .collect::<Vec<_>>();
                    return (
                        if rows.is_empty() && limit > 0 {
                            vec![eng.absence_note("TEST", crate::clean(x))]
                        } else {
                            rows
                        },
                        Some(trace),
                    );
                }
                // Generic substring search fallback.
                (eng.search(q, limit), Some(trace))
            }
            InterpretKind::WriteNote => {
                trace.query_used = "notebook:propose_note".to_string();
                let note_text = crate::after(&lower, "write a note about ")
                    .or_else(|| crate::after(&lower, "note about "))
                    .or_else(|| crate::after(&lower, "remind me about "))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| crate::clean(question).to_string());
                // Proposal only: return a single evidence row naming the note
                // target. No notebook write happens; the CLI `ask` handler
                // surfaces this row as the answer.
                (
                    vec![format!("notebook:note-proposed about '{note_text}' (not saved; use :nb add {note_text} in HUD)")],
                    Some(trace),
                )
            }
            InterpretKind::WhyQuestion | InterpretKind::StateQuery | InterpretKind::Compare => {
                // Structural substring search; no model, no decision engine.
                (eng.search(q, limit), Some(trace))
            }
        }
    }
}

impl crate::Runtime {
    // NOTE: `answer()` is intentionally kept in `lib.rs` as a one-line
    // delegator over `answer_traced` (defined above) so the legacy
    // `answer(question, limit) -> Vec<String>` contract in `physis-agent`
    // explain and `physis-cli` query stays unchanged at its original call site.
}

// ═══════════════════════════════════════════════════════════════════════════════
// §19-style trace renderer (shared by CLI `decide --json=false`)
// ═══════════════════════════════════════════════════════════════════════════════

/// Render a full primitive execution trace (HUD cognition view).
/// Delegates to `physis-cognition` so surfaces share one renderer.
pub fn render_primitive_trace(t: &physis_cognition::CognitionTrace) -> String {
    physis_cognition::render_trace(t)
}

/// One `ask` answer: deterministic selection plus the full trace that
/// produced it. Serializable as-is for `--json`; the text form is
/// [`render_ask_report`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AskReport {
    pub answer: String,
    pub confidence: f32,
    pub confidence_source: String,
    /// `Some` when confidence missed accept (escalation recorded, not
    /// silently guessed) or `None` on accept/UNKNOWN. Model escalation
    /// tiers land here in the LanguageMode step; today this is honest
    /// `none-available` or absent.
    pub escalation: Option<String>,
    /// The editable interpretation behind this answer (`Some` always: the
    /// card is attached even when execution proceeded automatically).
    pub card: Option<physis_cognition::InterpretationCard>,
    pub trace: physis_cognition::CognitionTrace,
}

/// Human-readable ask report: ANSWER / TRACE / COGNITION / CONFIDENCE /
/// EVIDENCE. The trace section reuses the shared trace renderer so every
/// surface prints the same lines. A multi-line answer (evidence-only
/// goals answer with the evidence rows) renders one indented line
/// per row.
pub fn render_ask_report(r: &AskReport) -> String {
    let mut o = String::new();
    o.push_str("ANSWER\n");
    for line in r.answer.lines() {
        o.push_str(&format!("  {line}\n"));
    }
    if let Some(card) = &r.card {
        o.push_str("INTERPRETATION\n");
        for line in card.render().lines().skip(1) {
            o.push_str(&format!("  {line}\n"));
        }
    }
    o.push_str("TRACE\n");
    for line in render_primitive_trace(&r.trace).lines() {
        o.push_str(&format!("  {line}\n"));
    }
    o.push_str("COGNITION\n");
    o.push_str(&format!("  backend={}\n", r.trace.backend));
    o.push_str("  llm-calls=0 (model-free slice)\n");
    o.push_str(&format!(
        "  latency={} ms cost={}\n",
        r.trace.latency_ms, r.trace.cost_note
    ));
    o.push_str(&format!(
        "CONFIDENCE\n  {:.3} (source: {})\n",
        r.confidence, r.confidence_source
    ));
    match &r.escalation {
        Some(e) => o.push_str(&format!("ESCALATION\n  {e}\n")),
        None => o.push_str("ESCALATION\n  (none)\n"),
    }
    o.push_str("EVIDENCE\n");
    if r.trace.evidence.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for e in &r.trace.evidence {
            o.push_str(&format!("  {e}\n"));
        }
    }
    o
}

/// Human-readable decision trace (§19 style):
/// State digest / Candidates+probabilities / Selected / Backend / Confidence / Escalated.
pub fn render_decision_trace(trace: &DecisionTrace) -> String {
    let mut out = String::new();
    out.push_str(&format!("STATE\n  {}\n", trace.state_digest));
    out.push_str("CANDIDATES\n");
    if trace.candidates.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (id, p) in &trace.candidates {
            out.push_str(&format!("  {id} — p={p:.3}\n"));
        }
    }
    let selected = trace.decision.selected.as_deref().unwrap_or("(none)");
    out.push_str(&format!("SELECTED\n  {selected}\n"));
    out.push_str(&format!("BACKEND\n  {}\n", trace.decision.backend));
    out.push_str(&format!("CONFIDENCE\n  {:.3}\n", trace.decision.confidence));
    out.push_str(&format!(
        "ESCALATED\n  {}\n",
        if trace.escalated { "true" } else { "false" }
    ));
    if !trace.escalations.is_empty() {
        out.push_str("ESCALATION PATH\n");
        for e in &trace.escalations {
            out.push_str(&format!("  {e}\n"));
        }
    }
    out
}

/// Human-readable cognition telemetry (for `physis cognition`).
///
/// Adds the WO-9 `COMPILED_COGNITION_RATIO` line (deterministic / total ops)
/// and, when the counters were seeded from a `cognition-summary:<n>` observation
/// at load time, a `SEED · sourced-from-disk` marker so persisted totals are
/// never mistaken for live ones.
pub fn render_cognition_telemetry(t: &CognitionTelemetry) -> String {
    let mut out = String::new();
    out.push_str(&format!("DECISIONS\n  {}\n", t.decisions));
    out.push_str("BY_BACKEND\n");
    if t.by_backend.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (backend, n) in &t.by_backend {
            out.push_str(&format!("  {backend}: {n}\n"));
        }
    }
    out.push_str(&format!("ESCALATIONS\n  {}\n", t.escalations));
    out.push_str(&format!("DETERMINISTIC_OPS\n  {}\n", t.deterministic_ops));
    out.push_str(&format!("GENERATED_OPS\n  {}\n", t.generated_ops));
    out.push_str(&format!("COMPILED_HITS\n  {}\n", t.compiled_hits));
    out.push_str("PRIMITIVE_USES\n");
    if t.primitive_uses.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (id, n) in &t.primitive_uses {
            out.push_str(&format!("  {id}: {n}\n"));
        }
    }
    out.push_str(&format!("COMPILED_COGNITION_RATIO\n  {:.4}\n", t.ratio()));
    if t.seeded_from_disk {
        out.push_str("SEED\n  sourced-from-disk\n");
    }
    out.push_str(&format!(
        "DECISIONS_PER_MIN\n  {:.2}\n",
        t.decisions_per_min
    ));
    out.push_str(&format!("AVG_LATENCY_MS\n  {:.2}\n", t.avg_latency_ms));
    out
}

// ═══════════════════════════════════════════════════════════════════════════════
// Primitive program execution: textbox → program → cascade → CognitionTrace
// ═══════════════════════════════════════════════════════════════════════════════

/// Outcome of executing a compiled program through the
/// primitive registry: merged evidence, one
/// [`physis_cognition::StepTrace`] row per executed step,
/// and the ids of the steps that ran.
struct DispatchResult {
    evidence: Vec<String>,
    step_traces: Vec<physis_cognition::StepTrace>,
    executed: Vec<String>,
}

impl crate::Runtime {
    /// Run one magic-textbox line as an editable primitive program.
    ///
    /// Pipeline: `interpret` (deterministic) → `compile` → **execute
    /// the compiled steps through the primitive registry** → cascade
    /// `decide` over candidates (experience-derived, or the RUN target
    /// as a single candidate) → [`physis_cognition::CognitionTrace`].
    ///
    /// Execution (the S4 closure of
    /// `docs/plans/2026-10-08-symbolic-composition-plan.md`, bounded
    /// to 1:1 verb programs): a compiled program is dispatched when it
    /// has at least one resolved step and no step carries the whole
    /// line as an arg value. The default `StateOf(goal)` probe, the
    /// imperative `Run(whole line)` and the why-`Check(whole line)`
    /// are probes over the raw text, not parses — those lines are
    /// prose the legacy `answer_traced` routes understand ("what
    /// depends on X", imperatives, …), so they stay there. Each
    /// dispatched step runs via `run_primitive` and gets its own
    /// `StepTrace` row; evidence is the outcomes' values then notes,
    /// in step order, and is unbounded — the same rows `physis
    /// primitive run` prints (the fallback route still applies
    /// `limit`). Dataflow threading between steps stays the S1 slice.
    ///
    /// Pure read path: persists nothing; callers log via `remember`-style
    /// observations. `ABSTAIN`/`ESCALATE` surface explicitly, never silent.
    pub fn run_textbox_program(
        &self,
        line: &str,
        limit: usize,
    ) -> physis_cognition::CognitionTrace {
        use physis_cognition::{interpret, Primitive};
        let t0 = std::time::Instant::now();
        let t_phase = std::time::Instant::now();
        let program = interpret(line);
        let known = physis_cognition::builtin_ids();
        let compiled = physis_cognition::compile(line, &known);
        let interpret_ms = t_phase.elapsed().as_millis();
        let n_unresolved = compiled.steps.iter().filter(|s| !s.resolved).count();
        // Execute the compiled program — or fall back to the legacy
        // routes for whole-line probes and prose phrasings.
        let t_phase = std::time::Instant::now();
        let dispatch = self.dispatch_program(line, &compiled);
        let evidence_ms = t_phase.elapsed().as_millis();
        let (items, traced, evidence_rows, executed) = match dispatch {
            Some(d) => {
                let evidence = d.evidence.clone();
                let executed = d.executed.clone();
                (evidence, None, d.step_traces, executed)
            }
            None => {
                let (items, traced) = self.answer_traced(line, limit);
                let row = physis_cognition::StepTrace {
                    primitive: "evidence.answer_traced".to_string(),
                    inputs: vec![line.to_string()],
                    outputs: vec![format!("items={}", items.len())],
                    duration_ms: evidence_ms,
                    cost_class: 0,
                    confidence_before: compiled.confidence,
                    confidence_after: compiled.confidence,
                    evidence_consumed: vec![format!("program:{}", compiled.id)],
                    evidence_produced: items.clone(),
                    backend: "deterministic:query".to_string(),
                    fallback: None,
                };
                (items.clone(), traced, vec![row], Vec::new())
            }
        };
        let (evidence, candidates, backend, escalations, selected, confidence, confidence_source) =
            match &traced {
                Some(tr) => match &tr.decision {
                    Some(dt) => (
                        tr.observed_refs.clone(),
                        dt.candidates.clone(),
                        dt.decision.backend.clone(),
                        dt.escalations.clone(),
                        dt.decision.selected.clone(),
                        dt.decision.confidence,
                        format!("cascade:{}", dt.decision.backend),
                    ),
                    None => (
                        items.clone(),
                        tr.candidates_considered
                            .iter()
                            .map(|c| (c.clone(), 0.0))
                            .collect(),
                        match tr.query_used.as_str() {
                            "notebook:propose_note" => "notebook:note".to_string(),
                            _ => "deterministic:none".to_string(),
                        },
                        Vec::new(),
                        None,
                        0.0,
                        "none:no-decision".to_string(),
                    ),
                },
                None => (
                    items.clone(),
                    Vec::new(),
                    "deterministic:none".to_string(),
                    Vec::new(),
                    None,
                    0.0,
                    "none:no-decision".to_string(),
                ),
            };
        // Program-declared control ops surface in the trace explicitly.
        let mut interpretation = traced
            .as_ref()
            .map(|tr| format!("{:?} query={}", classify_intent(line), tr.query_used))
            .unwrap_or_else(|| {
                format!(
                    "{:?} primitives={}",
                    classify_intent(line),
                    executed.join(",")
                )
            });
        for step in &program.steps {
            match step {
                Primitive::Abstain(r) => interpretation.push_str(&format!(" abstain:{r}")),
                Primitive::Escalate(r) => interpretation.push_str(&format!(" escalate:{r}")),
                _ => {}
            }
        }
        let execution = selected
            .as_deref()
            .map(|s| format!("selected:{s}"))
            .unwrap_or_else(|| {
                if executed.is_empty() {
                    "no-action".to_string()
                } else {
                    format!("executed:{}", executed.join(","))
                }
            });
        let elapsed = t0.elapsed().as_millis();
        let decide_ms = match &traced {
            Some(tr) => tr
                .decision
                .as_ref()
                .map(|d| d.decision.latency_ms)
                .unwrap_or(0),
            None => 0,
        };
        let mut steps = vec![physis_cognition::StepTrace {
            primitive: "interpret.compile".to_string(),
            inputs: vec![line.to_string()],
            outputs: vec![format!(
                "steps={} unresolved={}",
                compiled.steps.len(),
                n_unresolved
            )],
            duration_ms: interpret_ms,
            cost_class: 0,
            confidence_before: 0.0,
            confidence_after: compiled.confidence,
            evidence_consumed: Vec::new(),
            evidence_produced: vec![format!("program:{}", compiled.id)],
            backend: "deterministic:interpret".to_string(),
            fallback: None,
        }];
        // Executed primitive steps (dispatch) or the single
        // answer_traced row (fallback), then the cascade phase.
        steps.extend(evidence_rows);
        steps.push(physis_cognition::StepTrace {
            primitive: "decide.cascade".to_string(),
            inputs: candidates.iter().map(|(id, _)| id.clone()).collect(),
            outputs: selected.clone().into_iter().collect(),
            duration_ms: decide_ms,
            cost_class: 1,
            confidence_before: 0.0,
            confidence_after: confidence,
            evidence_consumed: evidence.clone(),
            evidence_produced: Vec::new(),
            backend: backend.clone(),
            fallback: if backend == "deterministic:none" {
                Some("no-decision".to_string())
            } else {
                None
            },
        });
        physis_cognition::CognitionTrace {
            goal: program.goal.clone(),
            interpretation,
            program,
            evidence,
            candidates,
            backend,
            escalations,
            selected,
            execution,
            receipt: format!("run_textbox_program items={}", items.len()),
            latency_ms: elapsed,
            cost_note: "tier-0 free".to_string(),
            confidence,
            confidence_source,
            steps,
        }
    }

    /// Execute the compiled program's resolved steps via the
    /// primitive registry, merging each outcome as evidence.
    ///
    /// Returns `None` — the `answer_traced` fallback signal —
    /// when the program is not a parse: no resolved steps, or a
    /// step carrying the whole line as an arg value (the default
    /// `StateOf(goal)` probe, the imperative `Run(whole line)`,
    /// the why-`Check(whole line)`). Unresolved steps in a
    /// dispatched program contribute their gap text as evidence:
    /// a visible hole, never a silent skip.
    fn dispatch_program(
        &self,
        line: &str,
        compiled: &physis_cognition::Program,
    ) -> Option<DispatchResult> {
        let whole = line.trim();
        let is_whole_line_probe =
            |s: &physis_cognition::PrimitiveInvocation| s.args.values().any(|v| v == whole);
        if !compiled.steps.iter().any(|s| s.resolved)
            || compiled.steps.iter().any(is_whole_line_probe)
        {
            return None;
        }
        let mut evidence: Vec<String> = Vec::new();
        let mut step_traces: Vec<physis_cognition::StepTrace> = Vec::new();
        let mut executed: Vec<String> = Vec::new();
        for step in &compiled.steps {
            if !step.resolved {
                evidence.push(format!(
                    "gap:{}",
                    step.gap.clone().unwrap_or_else(|| "unresolved step".into())
                ));
                continue;
            }
            let t_step = std::time::Instant::now();
            let outcome = self.run_primitive(&step.primitive_id, step.args.clone());
            let duration_ms = t_step.elapsed().as_millis();
            executed.push(step.primitive_id.clone());
            evidence.extend(outcome.values.iter().cloned());
            evidence.extend(outcome.notes.iter().cloned());
            step_traces.push(physis_cognition::StepTrace {
                primitive: step.primitive_id.clone(),
                inputs: step.args.iter().map(|(k, v)| format!("{k}={v}")).collect(),
                outputs: outcome.values.clone(),
                duration_ms,
                cost_class: outcome.cost_class,
                confidence_before: compiled.confidence,
                confidence_after: compiled.confidence,
                evidence_consumed: vec![format!("program:{}", compiled.id)],
                evidence_produced: outcome.values.clone(),
                backend: outcome.backend.clone(),
                fallback: None,
            });
        }
        Some(DispatchResult {
            evidence,
            step_traces,
            executed,
        })
    }

    /// The Impossible AI entrypoint: interpret → program →
    /// evidence → confidence gate → answer or recorded escalation.
    ///
    /// Model-free in this slice: neural rendering/escalation lands
    /// in the `LanguageMode` step. When confidence clears
    /// `sys1_accept` the answer is the deterministic selection plus
    /// evidence; below it the report carries an explicit escalation
    /// record (`none-available` until tiers register). Evidence-only
    /// goals — the compiled program executed and produced evidence
    /// but no decision cascade ran — answer with the evidence itself
    /// (query-style rows), never UNKNOWN and never a guess: UNKNOWN
    /// is reserved for no-evidence-no-decision. The confidence gate
    /// governs *decisions*; exact evidence rows are not decisions
    /// and need no threshold. Nothing here writes canonical state.
    pub fn ask(&self, question: &str, limit: usize) -> AskReport {
        let known = physis_cognition::builtin_ids();
        let card = physis_cognition::interpretation_card(question, &known);
        let accept = self.config.sys1_accept;
        // Usage telemetry for the "weights": every resolved program step
        // counts, executed or paused — the card ran the registry either way.
        if let Ok(mut c) = self.cognition.lock() {
            for s in &card.program.steps {
                if s.resolved {
                    *c.primitive_uses.entry(s.primitive_id.clone()).or_insert(0) += 1;
                }
            }
        }
        // Uncertain interpretation pauses BEFORE execution: the card is the
        // answer until the user edits and reruns. No silent guesses.
        if card.confidence < accept {
            let empty = physis_cognition::CognitionTrace {
                goal: question.to_string(),
                interpretation: format!("card intent={} (paused)", card.intent),
                program: physis_cognition::interpret(question),
                evidence: Vec::new(),
                candidates: Vec::new(),
                backend: "deterministic:none".to_string(),
                escalations: Vec::new(),
                selected: None,
                execution: "paused:interpretation-required".to_string(),
                receipt: "ask:card".to_string(),
                latency_ms: 0,
                cost_note: "tier-0 free".to_string(),
                confidence: card.confidence,
                confidence_source: card.confidence_source.clone(),
                steps: Vec::new(),
            };
            return AskReport {
                answer: "INTERPRETATION-REQUIRED".to_string(),
                confidence: card.confidence,
                confidence_source: card.confidence_source.clone(),
                escalation: None,
                card: Some(card),
                trace: empty,
            };
        }
        let trace = self.run_textbox_program(question, limit);
        // WriteNote proposals produce a single evidence row naming the target;
        // surface it as the answer instead of UNKNOWN.
        let answer = if trace.interpretation.contains("notebook:propose_note") {
            trace
                .evidence
                .iter()
                .find(|e| e.starts_with("notebook:"))
                .cloned()
                .unwrap_or_else(|| "notebook:queued".to_string())
        } else {
            match &trace.selected {
                Some(sel) if trace.confidence >= accept => {
                    format!("selected:{sel} (backend={})", trace.backend)
                }
                Some(sel) => format!("uncertain:{sel} (confidence below accept={accept:.2})"),
                // Evidence-only goal: the deterministic evidence IS the
                // answer (query-style rows). UNKNOWN is reserved for
                // no-evidence-no-decision — never for evidence in hand.
                None if trace.evidence.is_empty() => "UNKNOWN".to_string(),
                None => trace.evidence.join("\n"),
            }
        };
        let escalation = if trace.confidence >= accept || trace.selected.is_none() {
            None
        } else {
            Some(format!(
                "escalation-required confidence={:.3} accept={:.2} tiers=none-available",
                trace.confidence, accept
            ))
        };
        AskReport {
            answer,
            confidence: trace.confidence,
            confidence_source: trace.confidence_source.clone(),
            escalation,
            card: Some(card),
            trace,
        }
    }

    /// Activate a quarantined compiled rule (S18).
    ///
    /// Explicit, never automatic: the caller names the pattern, the rule is
    /// rewritten with `validated: true`, and the promotion is counted. A rule
    /// that is not in the world is not invented here — the answer is `false`.
    pub fn activate_compiled_rule(&self, pattern: &str) -> anyhow::Result<bool> {
        let Some(mut rule) = self
            .load_compiled_rules()
            .into_iter()
            .find(|r| r.rule.pattern == pattern)
        else {
            return Ok(false);
        };
        if rule.validated {
            return Ok(true);
        }
        rule.validated = true;
        let body = serde_json::to_string(&rule)?;
        physis_store::append_observation(
            &self.paths,
            physis_kernel::Observation::new(
                "runtime",
                format!("compiled-rule:{}", rule.rule.pattern),
            )
            .with_body(body)
            .by("physis-runtime:activate"),
        )?;
        if let Ok(mut c) = self.cognition.lock() {
            c.compiled_promotions += 1;
        }
        Ok(true)
    }

    /// Compile a decision trace into a quarantined rule (never auto-validated).
    /// Persists as `compiled-rule:<pattern>` observation for provenance.
    ///
    /// Idempotent: an identical rule (same body) is not appended twice, so a
    /// repeated confirmation pass does not duplicate provenance rows.
    pub fn compile_trace(
        &self,
        trace: &physis_cognition::DecisionTrace,
        min_confidence: f32,
    ) -> Option<physis_cognition::CompiledRule> {
        let compiled = physis_cognition::compile_trace(trace, min_confidence)?;
        let body = serde_json::to_string(&compiled).unwrap_or_default();
        let subject = format!("compiled-rule:{}", compiled.rule.pattern);
        let obs = physis_kernel::Observation::new("runtime", &subject)
            .with_body(body.clone())
            .by("physis-runtime:compile");
        let _ = physis_store::append_observation_if(&self.paths, obs, |existing| {
            // Compare the rule itself, not the serialized body: `created_at`
            // moves on every call, so a body comparison would append a
            // duplicate row one second later and defeat idempotence.
            Ok(!existing.iter().any(|o| {
                o.subject == subject
                    && serde_json::from_str::<physis_cognition::CompiledRule>(&o.body)
                        .map(|r| r.rule == compiled.rule)
                        .unwrap_or(false)
            }))
        });
        Some(compiled)
    }

    /// Accepted outcomes in the observation log, with their paired decision.
    ///
    /// A crystallization is legal only when the triggering outcome was
    /// accepted. The evidence for acceptance is a `task-outcome:<id>`
    /// observation whose derived verdict is `Success` — the solve ladder /
    /// check gate reached `success`. Pairing is deterministic and auditable:
    /// the decision is the most recent `decision:<seq>` observation before the
    /// outcome, and only if it is newer than the previous task-outcome. Each
    /// decision pairs with at most one outcome. A trace with no accepted
    /// outcome is never compiled.
    pub fn accepted_outcomes(&self) -> Vec<AcceptedOutcome> {
        let mut out: Vec<AcceptedOutcome> = self
            .paired_outcomes()
            .into_iter()
            .filter(|o| o.accepted)
            .collect();
        out.shrink_to_fit();
        out
    }

    /// Every outcome that can be paired with a preceding decision, accepted or
    /// not. Failure evidence is what lets a compiled rule be demoted by
    /// measurement instead of staying promoted forever.
    fn paired_outcomes(&self) -> Vec<AcceptedOutcome> {
        let mut out = Vec::new();
        let mut last_decision: Option<(u64, physis_cognition::DecisionTrace)> = None;
        let mut last_outcome_seq: Option<u64> = None;
        for obs in &self.snap.observations {
            if obs.subject.starts_with("decision:") {
                if let Ok(trace) =
                    serde_json::from_str::<physis_cognition::DecisionTrace>(&obs.body)
                {
                    last_decision = Some((obs.seq, trace));
                }
                continue;
            }
            let Some(task) = obs.subject.strip_prefix("task-outcome:") else {
                continue;
            };
            let Ok(body) = serde_json::from_str::<serde_json::Value>(&obs.body) else {
                continue;
            };
            let accepted = body.get("verdict").and_then(|v| v.as_str()) == Some("Success");
            let Some((decision_seq, trace)) = last_decision.take() else {
                last_outcome_seq = Some(obs.seq);
                continue;
            };
            if last_outcome_seq.is_some_and(|prev| decision_seq <= prev) {
                last_outcome_seq = Some(obs.seq);
                continue;
            }
            let strings = |key: &str| -> Vec<String> {
                body.get(key)
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            out.push(AcceptedOutcome {
                decision_seq,
                outcome_seq: obs.seq,
                accepted,
                state_digest: trace.state_digest.clone(),
                task: task.to_string(),
                revision: body
                    .get("revision")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                changed_subjects: strings("changed_subjects"),
            });
            last_outcome_seq = Some(obs.seq);
        }
        out
    }

    /// Persist accepted outcomes as `accepted:decision:<seq>` observations.
    ///
    /// Idempotent per decision: the observation is appended only when no
    /// `accepted:decision:<seq>` row exists yet. Returns the newly written
    /// outcomes.
    pub fn record_accepted_outcomes(&self) -> anyhow::Result<Vec<AcceptedOutcome>> {
        let already: std::collections::HashSet<u64> = self
            .snap
            .observations
            .iter()
            .filter_map(|o| o.subject.strip_prefix("accepted:decision:"))
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        let mut written = Vec::new();
        for accepted in self.accepted_outcomes() {
            if already.contains(&accepted.decision_seq) {
                continue;
            }
            let subject = format!("accepted:decision:{}", accepted.decision_seq);
            let body = serde_json::to_string(&accepted).unwrap_or_default();
            let obs = physis_kernel::Observation::new("runtime", &subject)
                .with_body(body)
                .by("physis-runtime:accepted-outcome");
            if physis_store::append_observation_if(&self.paths, obs, |existing| {
                Ok(!existing.iter().any(|o| o.subject == subject))
            })?
            .is_some()
            {
                written.push(accepted);
            }
        }
        Ok(written)
    }

    /// Record replay evidence against compiled rules: every paired outcome
    /// whose decision was served by a `compiled:<pattern>` backend updates the
    /// rule's replay counters — a success adds a success, a failure adds only a
    /// replay, which lowers the measured rate. Idempotent per decision.
    ///
    /// This is what makes promotion measurable: a rule fires after explicit
    /// activation, then accumulates evidence; a rule whose measured rate falls
    /// below the configured floor stops firing.
    pub fn record_rule_evidence(&self) -> anyhow::Result<usize> {
        let already: std::collections::HashSet<u64> = self
            .snap
            .observations
            .iter()
            .filter_map(|o| o.subject.strip_prefix("rule-evidence:decision:"))
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        let mut by_decision: std::collections::HashMap<u64, physis_cognition::DecisionTrace> =
            std::collections::HashMap::new();
        for o in &self.snap.observations {
            if o.subject.starts_with("decision:") {
                if let Ok(t) = serde_json::from_str::<physis_cognition::DecisionTrace>(&o.body) {
                    by_decision.insert(o.seq, t);
                }
            }
        }
        let mut rules = self.load_compiled_rules();
        let mut updated = 0usize;
        for outcome in self.paired_outcomes() {
            if already.contains(&outcome.decision_seq) {
                continue;
            }
            let Some(trace) = by_decision.get(&outcome.decision_seq) else {
                continue;
            };
            let Some(pattern) = trace.decision.backend.strip_prefix("compiled:") else {
                continue;
            };
            let Some(rule) = rules.iter_mut().find(|r| r.rule.pattern == pattern) else {
                continue;
            };
            rule.replays += 1;
            if outcome.accepted {
                rule.successes += 1;
                rule.validated = true;
            }
            let body = serde_json::to_string(rule)?;
            let subject = format!("compiled-rule:{}", rule.rule.pattern);
            let marker = format!("rule-evidence:decision:{}", outcome.decision_seq);
            let obs = physis_kernel::Observation::new("runtime", &subject)
                .with_body(body)
                .by("physis-runtime:rule-evidence");
            let _ = physis_store::append_observation_if(&self.paths, obs, |existing| {
                Ok(!existing.iter().any(|o| o.subject == marker))
            });
            let mark = physis_kernel::Observation::new("runtime", &marker)
                .with_body(
                    serde_json::json!({
                        "decision_seq": outcome.decision_seq,
                        "outcome_seq": outcome.outcome_seq,
                        "accepted": outcome.accepted,
                        "pattern": pattern,
                        "replays": rule.replays,
                        "successes": rule.successes,
                    })
                    .to_string(),
                )
                .by("physis-runtime:rule-evidence");
            let _ = physis_store::append_observation_if(&self.paths, mark, |existing| {
                Ok(!existing.iter().any(|o| o.subject == marker))
            });
            updated += 1;
        }
        Ok(updated)
    }

    /// Compile every accepted decision whose trace clears `min_confidence`
    /// into quarantine. Never activates a rule. Returns the rules that were
    /// compiled (including ones already present, whose provenance the
    /// quarantine store merges on activation).
    pub fn confirm_compiled_rules(
        &self,
        min_confidence: f32,
    ) -> Vec<physis_cognition::CompiledRule> {
        let accepted: std::collections::HashSet<u64> = self
            .accepted_outcomes()
            .into_iter()
            .map(|a| a.decision_seq)
            .collect();
        let mut out = Vec::new();
        for obs in &self.snap.observations {
            if !obs.subject.starts_with("decision:") || !accepted.contains(&obs.seq) {
                continue;
            }
            let Ok(trace) = serde_json::from_str::<physis_cognition::DecisionTrace>(&obs.body)
            else {
                continue;
            };
            if let Some(rule) = self.compile_trace(&trace, min_confidence) {
                out.push(rule);
            }
        }
        out
    }
}

/// Discovery Lab wiring: certified patterns (reasoning) become
/// specimens (cognition) attributed to a mechanism. Field extraction
/// happens here; interpretation stays in cognition's plain-data
/// adapter, so neither crate gains a dependency on the other.
pub fn discovery_specimens_from_patterns(
    patterns: &[physis_reasoning::CertifiedPattern],
    mechanism_id: &str,
) -> Vec<physis_cognition::Specimen> {
    let evidences: Vec<physis_cognition::PatternEvidence> = patterns
        .iter()
        .map(|p| physis_cognition::PatternEvidence {
            entity: p.entity.clone(),
            predicate: p.predicate.clone(),
            body: p.body.clone(),
            backing_seqs: p.derived_from.clone(),
        })
        .collect();
    physis_cognition::specimens_from_patterns(&evidences, mechanism_id)
}

/// Structural transformations become specimens likewise.
pub fn discovery_specimens_from_transformations(
    transformations: &[physis_cognition::structural::StructuralTransformation],
    mechanism_id: &str,
) -> Vec<physis_cognition::Specimen> {
    let evidences: Vec<physis_cognition::TransformationEvidence> = transformations
        .iter()
        .map(|t| physis_cognition::TransformationEvidence {
            family: t.pattern.family().to_string(),
            sources: t.provenance.clone(),
            status: format!("{:?}", t.status),
        })
        .collect();
    physis_cognition::specimens_from_transformations(&evidences, mechanism_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_store::{append_observation, StorePaths};

    /// Minimal tempdir to avoid a dev-dependency on the tempfile crate.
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

    fn seed_run(path: &std::path::Path, subject: &str, body: &str) {
        let paths = StorePaths::for_tree(path);
        paths.ensure().unwrap();
        append_observation(
            &paths,
            physis_kernel::Observation::new("agent", subject)
                .with_body(body)
                .by("test"),
        )
        .unwrap();
    }

    #[test]
    fn experience_oracle_counts_run_successes() {
        let dir = tempdir::TempDir::new("physis-oracle-run").unwrap();
        let root = dir.path();
        // Two successes for "restart k3s", one failure, one success for "redeploy k3s".
        seed_run(root, "run:restart k3s", "exit:0");
        seed_run(root, "run:restart k3s", "exit:0");
        seed_run(root, "run:restart k3s", "exit:1");
        seed_run(root, "run:redeploy k3s", "exit:0");

        let rt = crate::Runtime::load(root).unwrap();
        let transitions = scan_previous_transitions(&rt.snap.observations);
        assert_eq!(
            transitions,
            vec![
                ("restart k3s".to_string(), 2),
                ("redeploy k3s".to_string(), 1),
            ]
        );
    }

    #[test]
    fn empty_store_abstains() {
        let dir = tempdir::TempDir::new("physis-oracle-empty").unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let state = State {
            description: "nothing here".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![
            OptionCandidate {
                id: "a".into(),
                semantic_description: "a".into(),
                tags: vec![],
            },
            OptionCandidate {
                id: "b".into(),
                semantic_description: "b".into(),
                tags: vec![],
            },
        ];
        // No prior experience → nothing to propose → cascade escalates.
        assert!(scan_previous_transitions(&rt.snap.observations).is_empty());
        assert!(exact_cached_match(&rt.snap.observations, &state, &opts).is_none());
    }

    #[test]
    fn build_cascade_reads_config_thresholds() {
        let dir = tempdir::TempDir::new("physis-cascade-cfg").unwrap();
        let cfg_path = physis_config::RuntimeConfig::path_for(dir.path());
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_accept":0.5,"sys1_escalate":0.3}"#).unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let cascade = rt.build_cascade();
        assert_eq!(cascade.accept, 0.5);
        assert_eq!(cascade.escalate_floor, 0.3);
    }

    #[test]
    fn decide_empty_store_abstains() {
        let dir = tempdir::TempDir::new("physis-decide-empty").unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let state = State {
            description: "service down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![
            OptionCandidate {
                id: "restart".into(),
                semantic_description: "restart".into(),
                tags: vec![],
            },
            OptionCandidate {
                id: "redeploy".into(),
                semantic_description: "redeploy".into(),
                tags: vec![],
            },
        ];
        let trace = rt.decide(state, opts);
        assert!(trace.escalated, "empty store must escalate");
        assert!(trace.decision.selected.is_none(), "must abstain");
    }

    #[test]
    fn decide_seeded_run_ranks_winner() {
        let dir = tempdir::TempDir::new("physis-decide-seeded").unwrap();
        let root = dir.path();
        seed_run(root, "run:restart k3s", "exit:0");
        seed_run(root, "run:restart k3s", "exit:0");

        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "service(k3s)=running, ssh_latency=4300ms".into(),
            refs: vec!["entity:k3s".into()],
            metrics: BTreeMap::new(),
        };
        let opts = vec![
            OptionCandidate {
                id: "restart k3s".into(),
                semantic_description: "restart k3s".into(),
                tags: vec![],
            },
            OptionCandidate {
                id: "redeploy k3s".into(),
                semantic_description: "redeploy k3s".into(),
                tags: vec![],
            },
        ];
        let trace = rt.decide(state, opts);
        assert!(!trace.escalated, "ranked path must not escalate");
        assert_eq!(trace.decision.selected.as_deref(), Some("restart k3s"));
        assert_eq!(trace.decision.backend, "deterministic:transitions");

        // Telemetry should reflect the decision.
        let snap = rt.cognition_snapshot();
        assert_eq!(snap.decisions, 1);
        assert_eq!(snap.by_backend.get("deterministic:transitions"), Some(&1));
        assert_eq!(snap.deterministic_ops, 1);
    }

    #[test]
    fn trace_log_appends_decision_observation() {
        let dir = tempdir::TempDir::new("physis-trace-log").unwrap();
        let root = dir.path();
        // Enable trace logging via config file.
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        let mut rt = crate::Runtime::load(root).unwrap();
        // Reload to pick up the trace_log flag.
        rt.reload_config();

        let state = State {
            description: "test".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "act".into(),
            semantic_description: "act".into(),
            tags: vec![],
        }];
        let _ = rt.decide(state, opts);

        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert!(
            obs.iter().any(|o| o.subject.starts_with("decision:")),
            "decide() with sys1_trace_log=true must append a decision observation: {:?}",
            obs.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
    }

    #[test]
    fn render_decision_trace_has_required_sections() {
        let trace = DecisionTrace {
            state_digest: "abc123".into(),
            candidates: vec![("restart k3s".into(), 0.0), ("redeploy k3s".into(), 1.0)],
            decision: Decision {
                selected: Some("redeploy k3s".into()),
                probabilities: vec![("redeploy k3s".into(), 1.0)],
                confidence: 1.0,
                backend: "deterministic:transitions".into(),
                latency_ms: 0,
            },
            escalated: false,
            escalations: vec!["deterministic:transitions".into()],
            at: "0".into(),
        };
        let text = render_decision_trace(&trace);
        assert!(text.contains("STATE"));
        assert!(text.contains("CANDIDATES"));
        assert!(text.contains("SELECTED"));
        assert!(text.contains("BACKEND"));
        assert!(text.contains("CONFIDENCE"));
        assert!(text.contains("ESCALATED"));
    }

    // ═══════════════════════════════════════════════════════════════════════════════
    // WO-9: ratio metric, summary observations, restart seeding
    // ═══════════════════════════════════════════════════════════════════════════════

    #[test]
    fn ratio_zero_division_returns_zero() {
        let t = CognitionTelemetry::default();
        assert_eq!(t.ratio(), 0.0, "no decisions → 0.0, not NaN");
        let all_gen = CognitionTelemetry {
            decisions: 10,
            deterministic_ops: 0,
            ..Default::default()
        };
        assert_eq!(all_gen.ratio(), 0.0);
    }

    #[test]
    fn ratio_math() {
        let half = CognitionTelemetry {
            decisions: 10,
            deterministic_ops: 5,
            ..Default::default()
        };
        assert!((half.ratio() - 0.5).abs() < 1e-9);

        let full = CognitionTelemetry {
            decisions: 3,
            deterministic_ops: 3,
            ..Default::default()
        };
        assert!((full.ratio() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn compile_cognition_ratio_delegates_to_snapshot() {
        let dir = tempdir::TempDir::new("physis-ratio").unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let snap = rt.cognition_snapshot();
        assert!((rt.compile_cognition_ratio() - snap.ratio()).abs() < 1e-9);
    }

    #[test]
    fn summary_seeds_counters_from_disk() {
        let dir = tempdir::TempDir::new("physis-seed").unwrap();
        let root = dir.path();
        // Enable trace logging so load() seeds from summaries.
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        // Persist a summary observation with known values.
        let summary = CognitionSummary {
            decisions: 100,
            by_backend: BTreeMap::from([("deterministic:transitions".into(), 80)]),
            escalations: 10,
            deterministic_ops: 80,
            generated_ops: 20,
            compiled_hits: 0,
            compiled_promotions: 0,
            compiled_refusals: 0,
            primitive_uses: BTreeMap::new(),
        };
        seed_run(
            root,
            &format!("cognition-summary:{}", summary.decisions),
            &serde_json::to_string(&summary).unwrap(),
        );

        let rt = crate::Runtime::load(root).unwrap();
        let snap = rt.cognition_snapshot();
        assert!(
            snap.seeded_from_disk,
            "counters must be marked sourced-from-disk"
        );
        assert_eq!(snap.decisions, 100);
        assert_eq!(snap.by_backend.get("deterministic:transitions"), Some(&80));
        assert_eq!(snap.escalations, 10);
        assert_eq!(snap.deterministic_ops, 80);
        assert_eq!(snap.generated_ops, 20);
        assert_eq!(snap.compiled_hits, 0);
        // Ratio survives the round-trip (deterministic 80 / total 100 = 0.8).
        assert!((rt.compile_cognition_ratio() - 0.8).abs() < 1e-9);
    }

    #[test]
    fn new_summary_overwrites_stale_on_load() {
        let dir = tempdir::TempDir::new("physis-summary-replay").unwrap();
        let root = dir.path();
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        // Two summaries: an old one (seq will be lower) and a newer one.
        let old = CognitionSummary {
            decisions: 50,
            by_backend: BTreeMap::from([("deterministic:none".into(), 50)]),
            escalations: 0,
            deterministic_ops: 50,
            generated_ops: 0,
            compiled_hits: 0,
            compiled_promotions: 0,
            compiled_refusals: 0,
            primitive_uses: BTreeMap::new(),
        };
        let new = CognitionSummary {
            decisions: 100,
            by_backend: BTreeMap::from([("deterministic:transitions".into(), 100)]),
            escalations: 5,
            deterministic_ops: 95,
            generated_ops: 5,
            compiled_hits: 3,
            compiled_promotions: 0,
            compiled_refusals: 0,
            primitive_uses: BTreeMap::new(),
        };
        seed_run(
            root,
            "cognition-summary:50",
            &serde_json::to_string(&old).unwrap(),
        );
        seed_run(
            root,
            "cognition-summary:100",
            &serde_json::to_string(&new).unwrap(),
        );

        let rt = crate::Runtime::load(root).unwrap();
        let snap = rt.cognition_snapshot();
        assert!(snap.seeded_from_disk);
        assert_eq!(snap.decisions, 100, "newest summary wins");
        assert_eq!(snap.deterministic_ops, 95);
        assert_eq!(snap.compiled_hits, 3, "compiled_hits survives replay");
    }

    #[test]
    fn modulo_50_appends_summary_when_trace_log_on() {
        let dir = tempdir::TempDir::new("physis-mod50").unwrap();
        let root = dir.path();
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "svc=down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];

        // 50 decisions → the 50th hits decisions % 50 == 0 and flushes a summary.
        for _ in 0..50 {
            let _ = rt.decide(state.clone(), opts.clone());
        }

        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        let summaries: Vec<_> = obs
            .iter()
            .filter(|o| o.subject.starts_with("cognition-summary:"))
            .collect();
        assert_eq!(
            summaries.len(),
            1,
            "exactly one summary at the 50-decision boundary: {:?}",
            obs.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
        assert_eq!(summaries[0].subject, "cognition-summary:50");
        let body: CognitionSummary =
            serde_json::from_str(&summaries[0].body).expect("summary body must parse");
        assert_eq!(body.decisions, 50);
        // Empty store → abstains → backend "deterministic:none" → deterministic.
        assert_eq!(body.deterministic_ops, 50);
    }

    #[test]
    fn flag_off_appends_no_summary() {
        let dir = tempdir::TempDir::new("physis-nolog").unwrap();
        let root = dir.path();
        // No config file → sys1_trace_log defaults to false.
        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "svc=down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];

        for _ in 0..50 {
            let _ = rt.decide(state.clone(), opts.clone());
        }

        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert!(
            !obs.iter()
                .any(|o| o.subject.starts_with("cognition-summary:")),
            "no summary when sys1_trace_log=false: {:?}",
            obs.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
        assert!(
            !obs.iter().any(|o| o.subject.starts_with("decision:")),
            "no decision traces when sys1_trace_log=false"
        );
        // In-memory counters still update; seeded_from_disk stays false.
        let snap = rt.cognition_snapshot();
        assert_eq!(snap.decisions, 50);
        assert!(!snap.seeded_from_disk);
    }

    #[test]
    fn append_cognition_summary_flushes_when_enabled() {
        let dir = tempdir::TempDir::new("physis-flush").unwrap();
        let root = dir.path();
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "svc=down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let _ = rt.decide(state, opts);

        let n = rt
            .append_cognition_summary()
            .expect("flush should succeed with trace_log=true");
        assert_eq!(n, 1);

        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert!(
            obs.iter().any(|o| o.subject == "cognition-summary:1"),
            "explicit flush appends a summary: {:?}",
            obs.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
    }

    #[test]
    fn append_cognition_summary_noop_when_disabled() {
        let dir = tempdir::TempDir::new("physis-noflush").unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let state = State {
            description: "svc=down".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let _ = rt.decide(state, opts);

        assert!(
            rt.append_cognition_summary().is_none(),
            "flush must be a no-op when sys1_trace_log=false"
        );

        let paths = StorePaths::for_tree(dir.path());
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert!(!obs
            .iter()
            .any(|o| o.subject.starts_with("cognition-summary:")));
    }

    #[test]
    fn compiled_rule_replay_hits_tier_0a() {
        let dir = tempdir::TempDir::new("physis-compiled-replay").unwrap();
        let root = dir.path();
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        // Seed a promotable compiled rule: validated, 3 replays, 100% success.
        let rule = physis_cognition::CompiledRule {
            rule: physis_cognition::Rule {
                pattern: "svc=down".into(),
                candidate_id: "restart".into(),
                confidence: 1.0,
            },
            sources: vec!["dig:1".into()],
            created_at: "2026-01-01T00:00:00Z".to_string(),
            validated: true,
            replays: 3,
            successes: 3,
            saved_ms: 12,
        };
        seed_run(
            root,
            "compiled-rule:svc=down",
            &serde_json::to_string(&rule).unwrap(),
        );

        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "svc=down".to_string(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let trace = rt.decide(state, opts);

        assert_eq!(trace.decision.backend, "compiled:svc=down");
        assert_eq!(trace.decision.selected.as_deref(), Some("restart"));
        assert!(!trace.escalated);
        let snap = rt.cognition_snapshot();
        assert_eq!(snap.compiled_hits, 1, "compiled replay increments counter");
    }

    #[test]
    fn write_note_intent_routes_to_notebook() {
        let dir = tempdir::TempDir::new("physis-write-note").unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let report = rt.ask("write a note about k3s", 20);
        assert_eq!(
            report.answer,
            "notebook:note-proposed about 'k3s' (not saved; use :nb add k3s in HUD)"
        );
        assert_eq!(
            report.card.as_ref().map(|c| c.intent.as_str()),
            Some("write_note")
        );
    }

    #[test]
    fn unvalidated_rule_does_not_replay() {
        let dir = tempdir::TempDir::new("physis-compiled-unvalidated").unwrap();
        let root = dir.path();
        let cfg_path = physis_config::RuntimeConfig::path_for(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, r#"{"sys1_trace_log":true}"#).unwrap();

        let rule = physis_cognition::CompiledRule {
            rule: physis_cognition::Rule {
                pattern: "svc=down".into(),
                candidate_id: "restart".into(),
                confidence: 1.0,
            },
            sources: vec!["dig:1".into()],
            created_at: "2026-01-01T00:00:00Z".to_string(),
            validated: false,
            replays: 3,
            successes: 3,
            saved_ms: 0,
        };
        seed_run(
            root,
            "compiled-rule:svc=down",
            &serde_json::to_string(&rule).unwrap(),
        );

        let rt = crate::Runtime::load(root).unwrap();
        let state = State {
            description: "svc=down".to_string(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let trace = rt.decide(state, opts);

        assert_ne!(trace.decision.backend, "compiled:svc=down");
        let snap = rt.cognition_snapshot();
        assert_eq!(snap.compiled_hits, 0);
    }

    #[test]
    fn render_cognition_telemetry_shows_ratio_and_seed_marker() {
        let seeded = CognitionTelemetry {
            decisions: 4,
            deterministic_ops: 3,
            seeded_from_disk: true,
            ..Default::default()
        };
        let text = render_cognition_telemetry(&seeded);
        assert!(text.contains("COMPILED_COGNITION_RATIO"));
        assert!(text.contains("0.7500"));
        assert!(text.contains("sourced-from-disk"));

        let fresh = CognitionTelemetry {
            decisions: 4,
            deterministic_ops: 3,
            seeded_from_disk: false,
            ..Default::default()
        };
        let text2 = render_cognition_telemetry(&fresh);
        assert!(text2.contains("COMPILED_COGNITION_RATIO"));
        assert!(!text2.contains("sourced-from-disk"));
    }
}

#[cfg(test)]
mod interpret_tests {
    use super::*;

    /// Seed an observation stamped with a code source. `rel|`
    /// relation triples and `#`-shaped symbol definitions ingest
    /// into the graph only from code sources
    /// (`physis_query::ingest::is_code_source`); an `agent`
    /// stamp is silently dropped by the snapshot builder.
    fn seed_code(path: &std::path::Path, subject: &str, body: &str) {
        let paths = physis_store::StorePaths::for_tree(path);
        paths.ensure().unwrap();
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("rust", subject)
                .with_body(body)
                .by("test"),
        )
        .unwrap();
    }

    /// Seed a prior `run:` outcome observation (experience for
    /// the action-request cascade; the source is not filtered).
    fn seed_run(path: &std::path::Path, subject: &str, body: &str) {
        let paths = physis_store::StorePaths::for_tree(path);
        paths.ensure().unwrap();
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("agent", subject)
                .with_body(body)
                .by("test"),
        )
        .unwrap();
    }

    /// Deterministic intent classification table (no model, no IO).
    #[test]
    fn classify_intent_table() {
        assert_eq!(
            classify_intent("why is praxis slow"),
            InterpretKind::WhyQuestion
        );
        assert_eq!(
            classify_intent("Why is the pod slow?"),
            InterpretKind::WhyQuestion
        );
        assert_eq!(
            classify_intent("why are the pods slow"),
            InterpretKind::WhyQuestion
        );
        assert_eq!(
            classify_intent("what is the state of k3s"),
            InterpretKind::StateQuery
        );
        assert_eq!(
            classify_intent("state of kubelet"),
            InterpretKind::StateQuery
        );
        assert_eq!(classify_intent("compare a and b"), InterpretKind::Compare);
        assert_eq!(classify_intent("Compare a, b, c"), InterpretKind::Compare);
        assert_eq!(classify_intent("restart k3s"), InterpretKind::ActionRequest);
        assert_eq!(
            classify_intent("redeploy app"),
            InterpretKind::ActionRequest
        );
        assert_eq!(
            classify_intent("stop kubelet"),
            InterpretKind::ActionRequest
        );
        assert_eq!(classify_intent("deploy prod"), InterpretKind::ActionRequest);
        assert_eq!(classify_intent("rollback"), InterpretKind::ActionRequest);
        assert_eq!(classify_intent("scale down"), InterpretKind::ActionRequest);
        // Existing GoalFinding routes stay GoalFinding.
        assert_eq!(
            classify_intent("what depends on serde"),
            InterpretKind::GoalFinding
        );
        assert_eq!(
            classify_intent("where is Observation used?"),
            InterpretKind::GoalFinding
        );
        assert_eq!(
            classify_intent("show tests related to foo"),
            InterpretKind::GoalFinding
        );
        assert_eq!(
            classify_intent("just a substring query"),
            InterpretKind::GoalFinding
        );
    }

    #[test]
    fn action_object_extraction() {
        assert_eq!(action_object("restart k3s"), "k3s");
        assert_eq!(action_object("redeploy app"), "app");
        assert_eq!(action_object("stop kubelet"), "kubelet");
        assert_eq!(action_object("rollback"), "");
    }

    #[test]
    fn extract_goal_targets() {
        assert_eq!(
            extract_goal("why is praxis slow", InterpretKind::WhyQuestion),
            "praxis slow"
        );
        assert_eq!(
            extract_goal("what depends on serde", InterpretKind::GoalFinding),
            "serde"
        );
        assert_eq!(
            extract_goal("what is the state of k3s", InterpretKind::StateQuery),
            "k3s"
        );
        assert_eq!(
            extract_goal("restart k3s", InterpretKind::ActionRequest),
            "k3s"
        );
        assert_eq!(
            extract_goal("compare a and b", InterpretKind::Compare),
            "a and b"
        );
    }

    /// WhyQuestion on an empty store returns a trace with empty candidates
    /// and no decision — purely deterministic, no model.
    #[test]
    fn answer_traced_why_question_is_deterministic() {
        let dir = TempDir::new("physis-interpret-why");
        let paths = physis_store::StorePaths::for_tree(dir.path());
        paths.ensure().unwrap();
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let (items, trace) = rt.answer_traced("why is praxis slow", 20);
        let trace = trace.expect("trace must be present");
        assert_eq!(
            classify_intent("why is praxis slow"),
            InterpretKind::WhyQuestion
        );
        assert!(trace.candidates_considered.is_empty());
        assert!(trace.decision.is_none());
        assert_eq!(trace.query_used, "search");
        // No model observation can ever appear on this path.
        assert!(!rt.snap.observations.iter().any(|o| o.source.0 == "model"));
        // answer() delegates and discards the trace but keeps the items.
        assert_eq!(rt.answer("why is praxis slow", 20), items);
    }

    /// The compiled program is executed: a verb goal runs its
    /// primitive through the registry and the outcome becomes
    /// evidence (the G3/S4 closure — the program is an executed
    /// object, not a rendering).
    #[test]
    fn textbox_program_executes_compiled_steps() {
        let dir = TempDir::new("physis-dispatch-callers");
        seed_code(dir.path(), "src/lib.rs#1:fn helper", "fn helper");
        seed_code(dir.path(), "src/lib.rs#9:fn caller", "fn caller");
        seed_code(dir.path(), "rel|CALLS|src/lib.rs::caller|helper", "call");
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let trace = rt.run_textbox_program("callers symbol:src/lib.rs::helper", 20);
        assert!(
            trace
                .evidence
                .iter()
                .any(|e| e == "symbol:src/lib.rs::caller"),
            "the executed `callers` primitive must contribute its caller as evidence: {:?}",
            trace.evidence
        );
        assert!(
            trace.evidence.iter().any(|e| e.contains("reverse `CALLS`")),
            "the primitive's receipt note must be evidence too: {:?}",
            trace.evidence
        );
        // Each executed step gets its own receipt row.
        assert!(
            trace
                .steps
                .iter()
                .any(|s| s.primitive == "callers" && s.backend == "graph:reverse:CALLS"),
            "executed step must have its own StepTrace row: {:?}",
            trace
                .steps
                .iter()
                .map(|s| s.primitive.clone())
                .collect::<Vec<_>>()
        );
        assert!(
            trace.execution.starts_with("executed:callers"),
            "execution receipt must name the primitive, got: {}",
            trace.execution
        );
        assert_eq!(trace.receipt, "run_textbox_program items=2");
    }

    /// Evidence-only goals answer with the evidence (query-style
    /// rows), never UNKNOWN — UNKNOWN is reserved for
    /// no-decision-AND-no-evidence.
    #[test]
    fn ask_answers_evidence_only_goal_with_evidence() {
        let dir = TempDir::new("physis-ask-evidence");
        seed_code(dir.path(), "src/lib.rs#1:fn helper", "fn helper");
        seed_code(dir.path(), "src/lib.rs#9:fn caller", "fn caller");
        seed_code(dir.path(), "rel|CALLS|src/lib.rs::caller|helper", "call");
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let report = rt.ask("callers symbol:src/lib.rs::helper", 20);
        assert_eq!(report.answer, report.trace.evidence.join("\n"));
        assert!(
            report.answer.contains("symbol:src/lib.rs::caller"),
            "evidence-only answer must carry the evidence, got: {}",
            report.answer
        );
    }

    /// UNKNOWN stays honest: it means neither a decision nor
    /// evidence exists.
    #[test]
    fn ask_unknown_when_no_evidence_and_no_decision() {
        let dir = TempDir::new("physis-ask-unknown");
        let rt = crate::Runtime::load(dir.path()).unwrap();
        let report = rt.ask("totally unobservable question", 20);
        assert_eq!(report.answer, "UNKNOWN");
    }

    /// Natural phrasings of a primitive goal execute the same
    /// primitive: `callers of X`, `who calls X`, `what calls X`
    /// produce the same evidence as `callers X`.
    #[test]
    fn ask_natural_phrasings_execute_the_same_primitive() {
        let dir = TempDir::new("physis-ask-phrasing");
        seed_code(dir.path(), "src/lib.rs#1:fn helper", "fn helper");
        seed_code(dir.path(), "src/lib.rs#9:fn caller", "fn caller");
        seed_code(dir.path(), "rel|CALLS|src/lib.rs::caller|helper", "call");
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let direct = rt.ask("callers symbol:src/lib.rs::helper", 20);
        for phrasing in [
            "callers of symbol:src/lib.rs::helper",
            "who calls symbol:src/lib.rs::helper",
            "what calls symbol:src/lib.rs::helper",
        ] {
            let report = rt.ask(phrasing, 20);
            assert_eq!(
                report.trace.evidence, direct.trace.evidence,
                "`{phrasing}` must execute the same primitive as the verb form"
            );
            assert_eq!(report.answer, direct.answer);
        }
    }

    /// Imperative action requests keep the experience-driven
    /// decide path: the whole-line probe stays on the legacy
    /// route, so `restart k3s` still decides from `run:` history.
    #[test]
    fn ask_imperative_action_request_still_decides() {
        let dir = TempDir::new("physis-ask-action");
        seed_run(dir.path(), "run:restart k3s", "exit:0");
        seed_run(dir.path(), "run:restart k3s", "exit:0");
        seed_run(dir.path(), "run:redeploy k3s", "exit:0");
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let report = rt.ask("restart k3s", 20);
        assert!(
            report.answer.contains("restart k3s"),
            "action request must still decide from experience, got: {}",
            report.answer
        );
        assert!(
            report.answer.contains("deterministic:transitions")
                || report.answer.contains("accept=0.90"),
            "the decision must come from the transitions cascade, got: {}",
            report.answer
        );
    }

    /// Prose goals keep their legacy routes: "what depends on X"
    /// still answers through `depends_on`, with the evidence as
    /// the answer.
    #[test]
    fn ask_prose_what_depends_keeps_legacy_route() {
        let dir = TempDir::new("physis-ask-legacy");
        seed_code(
            dir.path(),
            "src/lib.rs#1:struct ContextPacket",
            "struct ContextPacket",
        );
        let rt = crate::Runtime::load(dir.path()).unwrap();

        let (items, _) = rt.answer_traced("what depends on ContextPacket", 20);
        let report = rt.ask("what depends on ContextPacket", 20);
        assert_eq!(report.trace.evidence, items);
        assert_eq!(report.answer, items.join("\n"));
        assert!(!report.answer.is_empty());
        assert_ne!(report.answer, "UNKNOWN");
    }

    /// The regression matrix for the divergence this slice
    /// closes: for every builtin primitive with an
    /// implementation, `ask "<verb> <canonical-id>"` executes
    /// the compiled step through the primitive registry and
    /// answers with exactly the evidence `primitive run`
    /// (Runtime::run_primitive) produces — the two paths can
    /// never diverge unnoticed again.
    #[test]
    fn ask_primitive_matrix_matches_primitive_run() {
        let dir = TempDir::new("physis-ask-matrix");
        // A small world: a callee and its caller joined by a
        // CALLS edge, a DEPENDS_ON edge from the file's symbol
        // namespace, a test in the same file, and a commit the
        // file changed in.
        seed_code(dir.path(), "src/lib.rs#1:fn helper", "fn helper");
        seed_code(dir.path(), "src/lib.rs#9:fn caller", "fn caller");
        seed_code(dir.path(), "rel|CALLS|src/lib.rs::caller|helper", "call");
        seed_code(
            dir.path(),
            "rel|DEPENDS_ON|src/lib.rs|src/lib.rs::helper",
            "depends",
        );
        seed_code(
            dir.path(),
            "src/lib.rs#5:test helper_tests",
            "test helper_tests",
        );
        seed_code(
            dir.path(),
            "rel|CHANGED_IN|src/lib.rs|0123456789012345678901234567890123456789",
            "commit",
        );
        let rt = crate::Runtime::load(dir.path()).unwrap();

        // (ask phrasing, primitive id, the exact input ports
        // `physis primitive run <id>` would be invoked with).
        let cases: Vec<(&str, &str, BTreeMap<String, String>)> = vec![
            (
                "callers symbol:src/lib.rs::helper",
                "callers",
                BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::helper".into())]),
            ),
            (
                "callees symbol:src/lib.rs::caller",
                "callees",
                BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::caller".into())]),
            ),
            (
                "depends on symbol:src/lib.rs",
                "depends",
                BTreeMap::from([("entity".into(), "symbol:src/lib.rs".into())]),
            ),
            (
                "tests symbol:src/lib.rs::helper",
                "tests",
                BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::helper".into())]),
            ),
            (
                "state symbol:src/lib.rs::helper",
                "state",
                BTreeMap::from([("entity".into(), "symbol:src/lib.rs::helper".into())]),
            ),
            (
                "diff file:src/lib.rs",
                "diff",
                BTreeMap::from([("entity".into(), "file:src/lib.rs".into())]),
            ),
        ];
        for (question, id, input) in cases {
            let outcome = rt.run_primitive(id, input);
            let mut expected = outcome.values.clone();
            expected.extend(outcome.notes.clone());
            assert!(
                !expected.is_empty(),
                "the seeded world must make `{id}` produce evidence"
            );
            let report = rt.ask(question, 20);
            assert_eq!(
                report.trace.evidence, expected,
                "`ask {question}` must run the `{id}` primitive and answer with its evidence"
            );
            assert_ne!(report.answer, "UNKNOWN", "{question}");
            assert_eq!(report.answer, report.trace.evidence.join("\n"));
        }
    }

    /// Minimal stdlib-only tempdir (physis-runtime has no tempfile dev-dep).
    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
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
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ── crystallization 1a: accepted-outcome detection ───────────────────
    //
    // The rule under test: a trace is compilable only when a check that ran
    // and passed (a `task-outcome:` with verdict `Success`) follows it. An
    // unaccepted outcome never produces an accepted pair.

    fn trace_body(selected: &str, confidence: f32) -> String {
        serde_json::to_string(&DecisionTrace {
            state_digest: format!("state-{selected}"),
            candidates: vec![(selected.to_string(), confidence)],
            decision: Decision {
                selected: Some(selected.to_string()),
                probabilities: vec![(selected.to_string(), confidence)],
                confidence,
                backend: "deterministic:transitions".into(),
                latency_ms: 1,
            },
            escalated: false,
            escalations: vec!["deterministic:transitions".into()],
            at: "0".into(),
        })
        .unwrap()
    }

    fn outcome_body(task: &str, verdict: &str) -> String {
        serde_json::json!({
            "task": task,
            "verdict": verdict,
            "revision": "seq:7",
            "changed_subjects": ["file:a.rs"],
        })
        .to_string()
    }

    fn push(root: &std::path::Path, subject: &str, body: &str) {
        let paths = physis_store::StorePaths::for_tree(root);
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("runtime", subject).with_body(body),
        )
        .unwrap();
    }

    #[test]
    fn accepted_outcome_pairs_prior_decision_with_success() {
        let dir = TempDir::new("crystal-accepted");
        let root = dir.path();
        push(root, "decision:0", &trace_body("restart k3s", 1.0));
        push(
            root,
            "task-outcome:task-1",
            &outcome_body("task-1", "Success"),
        );
        let rt = crate::Runtime::load(root).unwrap();
        let accepted = rt.accepted_outcomes();
        assert_eq!(accepted.len(), 1, "one accepted pair");
        assert_eq!(accepted[0].task, "task-1");
        assert_eq!(accepted[0].revision, "seq:7");
        assert_eq!(accepted[0].changed_subjects, vec!["file:a.rs".to_string()]);
    }

    #[test]
    fn failed_outcome_is_not_an_acceptance() {
        let dir = TempDir::new("crystal-failed");
        let root = dir.path();
        push(root, "decision:0", &trace_body("restart k3s", 1.0));
        push(
            root,
            "task-outcome:task-1",
            &outcome_body("task-1", "Failed"),
        );
        let rt = crate::Runtime::load(root).unwrap();
        assert!(
            rt.accepted_outcomes().is_empty(),
            "a failed check is not an accepted outcome"
        );
        assert!(
            rt.confirm_compiled_rules(0.9).is_empty(),
            "an unaccepted trace must never be compiled"
        );
    }

    #[test]
    fn decision_older_than_a_previous_outcome_is_not_reused() {
        let dir = TempDir::new("crystal-stale");
        let root = dir.path();
        push(root, "decision:0", &trace_body("restart k3s", 1.0));
        push(
            root,
            "task-outcome:task-1",
            &outcome_body("task-1", "Success"),
        );
        // A second outcome with no decision between them must not re-pair the
        // first decision: one decision accepts at most one outcome.
        push(
            root,
            "task-outcome:task-2",
            &outcome_body("task-2", "Success"),
        );
        let rt = crate::Runtime::load(root).unwrap();
        let accepted = rt.accepted_outcomes();
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].task, "task-1");
    }

    #[test]
    fn recorded_acceptances_are_idempotent() {
        let dir = TempDir::new("crystal-idempotent");
        let root = dir.path();
        push(root, "decision:0", &trace_body("restart k3s", 1.0));
        push(
            root,
            "task-outcome:task-1",
            &outcome_body("task-1", "Success"),
        );
        let rt = crate::Runtime::load(root).unwrap();
        assert_eq!(rt.record_accepted_outcomes().unwrap().len(), 1);
        assert!(
            rt.record_accepted_outcomes().unwrap().is_empty(),
            "a second pass writes nothing"
        );
        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert_eq!(
            obs.iter()
                .filter(|o| o.subject.starts_with("accepted:decision:"))
                .count(),
            1
        );
    }

    #[test]
    fn confirm_compiles_only_accepted_traces() {
        let dir = TempDir::new("crystal-confirm");
        let root = dir.path();
        push(root, "decision:0", &trace_body("restart k3s", 1.0));
        push(
            root,
            "task-outcome:task-1",
            &outcome_body("task-1", "Success"),
        );
        // Unaccepted decision: no outcome follows it.
        push(root, "decision:1", &trace_body("rollback k3s", 1.0));
        let rt = crate::Runtime::load(root).unwrap();
        let rules = rt.confirm_compiled_rules(0.9);
        assert_eq!(rules.len(), 1, "only the accepted trace compiles");
        assert_eq!(rules[0].rule.candidate_id, "restart k3s");
        assert!(!rules[0].validated, "compilation never activates");
        // Idempotent: a second confirm writes no duplicate rule row.
        let _ = rt.confirm_compiled_rules(0.9);
        let paths = physis_store::StorePaths::for_tree(root);
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert_eq!(
            obs.iter()
                .filter(|o| o.subject.starts_with("compiled-rule:"))
                .count(),
            1
        );
    }

    #[test]
    fn forecast_log_rows_surfaces_verdict_records_only() {
        use physis_kernel::Observation;
        let mk = |seq: u64, subject: &str, body: &str| {
            let mut o = Observation::new("forecast", subject).with_body(body);
            o.seq = seq;
            o
        };
        let obs = [
            mk(1, "register:plc-1:power", "value:1200 unit:W"),
            mk(
                2,
                "forecast:w",
                "verdict:VERIFIED predicted:7.2 measured:7.2 tolerance:0.36",
            ),
            mk(
                3,
                "forecast:w",
                "verdict:REFUTED predicted:7.2 measured:14.4 tolerance:0.36",
            ),
        ];
        let rows = forecast_log_rows(&obs, 10);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].contains("verdict=VERIFIED predicted=7.2"));
        assert!(rows[1].contains("verdict=REFUTED"));
        // Limit keeps the latest records, never the oldest.
        assert!(forecast_log_rows(&obs, 1)[0].contains("REFUTED"));
        assert!(forecast_log_rows(&obs, 0).is_empty());
    }

    #[test]
    fn discovery_specimens_wire_patterns_into_the_census() {
        let pattern = physis_reasoning::CertifiedPattern {
            id: "pat-1".into(),
            key: "service:collibri|cpu".into(),
            entity: "service:collibri".into(),
            predicate: "cpu".into(),
            body: "service:collibri.cpu nominal range 10-15% (n=14)".into(),
            value_kind: physis_reasoning::ValueKind::Tag,
            numeric: None,
            derived_from: vec![7, 8],
            confidence: 0.8,
            certified_at: chrono::Utc::now(),
        };
        let specimens = discovery_specimens_from_patterns(&[pattern], "conserved_flow");
        assert_eq!(specimens.len(), 1);
        assert_eq!(specimens[0].id, "pattern:service:collibri|cpu@7");
        assert_eq!(
            physis_cognition::census(&specimens),
            vec![("conserved_flow".to_string(), 1)]
        );
    }
}
