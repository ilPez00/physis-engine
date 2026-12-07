//! Editable primitive programs: deterministic textbox → program compiler.
//!
//! Steals: MeTTa programs-as-data (grounded atoms stay Rust fns), Soar
//! operator proposal (interpret ranks, selection stays in cascade).
//! No model, no IO. Every program step renders via [`crate::ir::render`]
//! so HUD/CLI/MCP print the same string.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ir::Primitive;

/// One interpreted utterance: goal text plus its compiled primitive program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimitiveProgram {
    pub goal: String,
    pub steps: Vec<Primitive>,
}

impl PrimitiveProgram {
    pub fn render(&self) -> String {
        let mut out = format!("goal:{}\n", self.goal);
        for (i, s) in self.steps.iter().enumerate() {
            out.push_str(&format!("{}: {}\n", i, crate::ir::render(s)));
        }
        out
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Central IR: every step references a real registered primitive id.
// ═══════════════════════════════════════════════════════════════════════════════

/// One executable step: a registered `CogPrimitive` id plus bound args.
///
/// `resolved=true` means `primitive_id` is in the registry (`builtin_ids`
/// or an edited overlay). `resolved=false` is never silent: `gap` names
/// what is missing (e.g. "no cause primitive registered") so the trace
/// shows an explicit hole instead of a faked mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimitiveInvocation {
    pub primitive_id: String,
    pub display: Primitive,
    pub args: BTreeMap<String, String>,
    pub budget_tokens: u32,
    pub resolved: bool,
    pub gap: Option<String>,
}

/// Canonical program: source text compiled to registry-bound invocations,
/// with confidence, assumptions, and alternative parses. This is the unit
/// the HUD edits, the notebook stores, and the trace executes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub id: String,
    pub source: String,
    pub steps: Vec<PrimitiveInvocation>,
    pub confidence: f32,
    pub confidence_source: String,
    pub assumptions: Vec<String>,
    pub alternatives: Vec<Program>,
}

impl Program {
    pub fn render(&self) -> String {
        let mut out = format!("program:{} source:{}\n", self.id, self.source);
        for (i, s) in self.steps.iter().enumerate() {
            out.push_str(&format!(
                "{}: {} {}\n",
                i,
                s.primitive_id,
                if s.resolved { "" } else { "(UNRESOLVED)" }
            ));
        }
        out.push_str(&format!(
            "confidence:{:.3} (source: {})\n",
            self.confidence, self.confidence_source
        ));
        out
    }

    /// Every resolved step names a registered primitive. Unresolved steps
    /// are allowed only with an explicit gap — never a faked id.
    pub fn validate(&self, known: &[String]) -> Result<(), String> {
        for s in &self.steps {
            if s.resolved && !known.contains(&s.primitive_id) {
                return Err(format!(
                    "step references unknown primitive `{}`",
                    s.primitive_id
                ));
            }
            if !s.resolved && s.gap.as_deref().unwrap_or("").is_empty() {
                return Err("unresolved step without an explicit gap".to_string());
            }
        }
        Ok(())
    }
}

/// Compile a line into a registry-bound [`Program`].
///
/// Mapping is 1:1 only (callers/callees/state/depends/tests/diff/
/// check/choose/run/remember/abstain/escalate/calc/convert/date_diff).
/// IR variants with no registered counterpart (Cause, Compare, …) become
/// explicit `resolved=false` gaps — a visible hole the cogprim owner can
/// close by adding the builtin, never a wrong mapping. Pure-compute verbs
/// ride the [`Primitive::Action`] variant (see [`interpret`]) and bind via
/// [`compute_binding`].
pub fn compile(line: &str, known: &[String]) -> Program {
    let base = interpret(line);
    let is_known = |id: &str| known.iter().any(|k| k == id);
    let mut steps = Vec::new();
    for display in &base.steps {
        // Pure-compute verbs (calc / convert / date_diff): interpret
        // carries them as Action payloads; bind them here.
        if let Primitive::Action(payload) = display {
            if let Some((id, args)) = compute_binding(payload) {
                let resolved = is_known(&id);
                steps.push(PrimitiveInvocation {
                    primitive_id: id.clone(),
                    display: display.clone(),
                    args,
                    budget_tokens: 200,
                    resolved,
                    gap: if resolved {
                        None
                    } else {
                        Some(format!("`{id}` not in registry"))
                    },
                });
                continue;
            }
        }
        let (primitive_id, args) = match display {
            Primitive::Callers(x) => ("callers", map1("symbol", x)),
            Primitive::Callees(x) => ("callees", map1("symbol", x)),
            Primitive::StateOf(x) => ("state", map1("entity", x)),
            Primitive::Depends(x) => ("depends", map1("entity", x)),
            Primitive::Tests(x) => ("tests", map1("symbol", x)),
            Primitive::Diff(x) => ("diff", map1("entity", x)),
            Primitive::Check(x) => ("check", map1("state", x)),
            Primitive::Choose(xs) => ("choose", map_list("options", xs)),
            Primitive::Run(x) => ("run", map1("command", x)),
            Primitive::Remember(x) => ("remember", map1("fact", x)),
            Primitive::Abstain(r) => ("abstain", map1("reason", r)),
            Primitive::Escalate(r) => ("escalate", map1("reason", r)),
            other => {
                let gap = format!("no registered primitive for `{}`", crate::ir::render(other));
                steps.push(PrimitiveInvocation {
                    primitive_id: format!("unresolved:{}", crate::ir::render(other)),
                    display: other.clone(),
                    args: BTreeMap::new(),
                    budget_tokens: 0,
                    resolved: false,
                    gap: Some(gap),
                });
                continue;
            }
        };
        let resolved = is_known(primitive_id);
        steps.push(PrimitiveInvocation {
            primitive_id: primitive_id.to_string(),
            display: display.clone(),
            args,
            budget_tokens: 200,
            resolved,
            gap: if resolved {
                None
            } else {
                Some(format!("`{primitive_id}` not in registry"))
            },
        });
    }
    let all_resolved = steps.iter().all(|s| s.resolved);
    let (confidence, assumptions) = if all_resolved && !steps.is_empty() {
        (
            0.9,
            vec!["verb-table parse; target taken literally".to_string()],
        )
    } else if steps.is_empty() {
        (0.0, vec!["no steps parsed".to_string()])
    } else {
        (
            0.5,
            vec!["partial parse: unresolved steps need registry additions".to_string()],
        )
    };
    Program {
        id: format!("prog:{:x}", line_hash(line)),
        source: line.to_string(),
        steps,
        confidence,
        confidence_source: "compile:verb-table+registry".to_string(),
        assumptions,
        alternatives: vec![],
    }
}

fn map1(k: &str, v: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(k.to_string(), v.to_string())])
}

/// Strip a natural-language connector (`of `, `on `, `related to `)
/// from a verb target so `callers of X` and `callers X` parse to the
/// same step. Case-insensitive on the connector; the target keeps its
/// original case.
fn strip_verb_prefix(target: &str, connector: &str) -> String {
    if target
        .get(..connector.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(connector))
    {
        target[connector.len()..].trim().to_string()
    } else {
        target.to_string()
    }
}

fn map_list(k: &str, vs: &[String]) -> BTreeMap<String, String> {
    BTreeMap::from([(k.to_string(), vs.join(","))])
}

/// Bind a pure-compute [`Primitive::Action`] payload to its registered
/// primitive and args: `calc <expr>` → calc(`expr`),
/// `convert <value> <from> <to>` → convert(`value`,`from`,`to`),
/// `date_diff <from> <to>` → date_diff(`from`,`to`).
///
/// Returns `None` for any other payload — those keep the explicit
/// unresolved-gap path in [`compile`], never a wrong mapping.
fn compute_binding(payload: &str) -> Option<(String, BTreeMap<String, String>)> {
    let verb = payload.split_whitespace().next()?;
    match verb {
        "calc" => {
            let expr = payload
                .split_whitespace()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" ");
            if expr.is_empty() {
                return None;
            }
            Some(("calc".to_string(), map1("expr", &expr)))
        }
        "convert" => {
            let parts: Vec<&str> = payload.split_whitespace().collect();
            if parts.len() != 4 {
                return None;
            }
            let mut args = BTreeMap::new();
            args.insert("value".to_string(), parts[1].to_string());
            args.insert("from".to_string(), parts[2].to_string());
            args.insert("to".to_string(), parts[3].to_string());
            Some(("convert".to_string(), args))
        }
        "date_diff" => {
            let parts: Vec<&str> = payload.split_whitespace().collect();
            if parts.len() != 3 {
                return None;
            }
            let mut args = BTreeMap::new();
            args.insert("from".to_string(), parts[1].to_string());
            args.insert("to".to_string(), parts[2].to_string());
            Some(("date_diff".to_string(), args))
        }
        _ => None,
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Editable interpretation: shown before execution when uncertain.
// ═══════════════════════════════════════════════════════════════════════════════

/// What the machine thinks the user wants, editable before anything runs.
/// The HUD renders this card; the user may change target, replace/reorder
/// steps, tweak params, then execute or rerun. High-confidence trivial
/// interpretations skip the card (it is still attached to the trace).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterpretationCard {
    pub intent: String,
    pub target: String,
    pub program: Program,
    pub confidence: f32,
    pub confidence_source: String,
    pub alternatives: Vec<Program>,
}

impl InterpretationCard {
    pub fn render(&self) -> String {
        let mut o = String::new();
        o.push_str(&format!("INTERPRETATION\n  intent:{}\n", self.intent));
        o.push_str(&format!("  target:{}\n", self.target));
        o.push_str(&self.program.render());
        o.push_str(&format!(
            "  confidence:{:.3} (source: {})\n",
            self.confidence, self.confidence_source
        ));
        o
    }
}

/// Build the card: compile the line, name the intent from the leading
/// verb, take the first step's first arg as target. Alternatives: the
/// bare-GoalFinding reparse is `interpret` itself — a second alternative
/// arrives with the Interpret language mode; until then the card carries
/// the one deterministic parse plus its gaps, never a silent guess.
pub fn interpretation_card(line: &str, known: &[String]) -> InterpretationCard {
    let program = compile(line, known);
    let lower = line.trim().to_ascii_lowercase();
    let verb = lower.split_whitespace().next().unwrap_or("").to_string();
    let intent = match verb.as_str() {
        "callers" | "callees" | "depends" => "change_impact",
        "state" => "state_lookup",
        "cause" | "why" => "causal_explain",
        "compare" => "compare",
        "calc" | "convert" | "days" => "compute",
        "check" => "verify",
        "choose" => "decide",
        "remember" => "memorize",
        "write" => "write_note",
        s if [
            "restart", "redeploy", "rollback", "stop", "start", "deploy", "scale", "upgrade",
            "apply", "delete", "create", "kill", "resume", "run",
        ]
        .contains(&s) =>
        {
            "act"
        }
        "" => "empty",
        _ => "search",
    }
    .to_string();
    let target = program
        .steps
        .first()
        .and_then(|s| s.args.values().next().cloned())
        .unwrap_or_default();
    InterpretationCard {
        intent,
        target,
        confidence: program.confidence,
        confidence_source: program.confidence_source.clone(),
        alternatives: vec![],
        program,
    }
}

/// One executed step: what ran, on what, what came out, what it cost.
/// Rows cover pipeline phases (interpret/evidence/decide) today; per-node
/// primitive execution rows arrive with the HUD trace-graph step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepTrace {
    pub primitive: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub duration_ms: u128,
    pub cost_class: u8,
    pub confidence_before: f32,
    pub confidence_after: f32,
    pub evidence_consumed: Vec<String>,
    pub evidence_produced: Vec<String>,
    pub backend: String,
    pub fallback: Option<String>,
}

fn line_hash(line: &str) -> u64 {
    // FNV-1a, deterministic across runs (no RandomState).
    let mut h: u64 = 0xcbf29ce484222325;
    for b in line.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Compile a magic-textbox line into a [`PrimitiveProgram`].
/// Total, deterministic, never panics. Table-driven over leading verbs:
///
/// - `callers [of] X` / `who calls X` / `what calls X` → CALLERS(X);
///   `callees [of] X` → CALLEES(X); `state [of] X` → STATE(X);
///   `depends [on] X` → DEPENDS(X); `tests [related to] X` → TESTS(X);
///   `diff X` → DIFF(X)
/// - `why/caused by A B` → CAUSE(A,B); `compare A B` → COMPARE([A,B])
/// - `check X` → CHECK(X); `choose A,B` → CHOOSE([...])
/// - `calc <expr>` → CALC(expr); `convert <v> <from> in|to <to>` → CONVERT(v,from,to)
/// - `days between <a> [and] <b>` → DATE_DIFF(a,b)
/// - imperative verbs (restart/…) → RUN(rest); `remember X` → REMEMBER(X)
/// - empty/unknown with no evidence → ABSTAIN(reason), never silence.
pub fn interpret(line: &str) -> PrimitiveProgram {
    let t = line.trim();
    let goal = t.to_string();
    if t.is_empty() {
        return PrimitiveProgram {
            goal,
            steps: vec![Primitive::Abstain("empty input".into())],
        };
    }
    let lower = t.to_ascii_lowercase();
    let rest = |n: usize| t.split_whitespace().skip(n).collect::<Vec<_>>().join(" ");
    let low_rest = |n: usize| {
        lower
            .split_whitespace()
            .skip(n)
            .collect::<Vec<_>>()
            .join(" ")
    };
    // callers [of] X / who calls X / what calls X
    if lower == "callers" || lower.starts_with("callers ") {
        let x = strip_verb_prefix(&rest(1), "of ");
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("callers: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Callers(x)]);
    }
    if lower.starts_with("who calls ") || lower.starts_with("what calls ") {
        let x = rest(2);
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("callers: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Callers(x)]);
    }
    // callees [of] X
    if lower == "callees" || lower.starts_with("callees ") {
        let x = strip_verb_prefix(&rest(1), "of ");
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("callees: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Callees(x)]);
    }
    // state [of] X
    if lower == "state" || lower.starts_with("state ") {
        let x = strip_verb_prefix(&rest(1), "of ");
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("state: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::StateOf(x)]);
    }
    // depends [on] X
    if lower == "depends" || lower.starts_with("depends ") {
        let x = strip_verb_prefix(&rest(1), "on ");
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("depends: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Depends(x)]);
    }
    // tests [related to] X
    if lower == "tests" || lower.starts_with("tests ") {
        let x = strip_verb_prefix(&rest(1), "related to ");
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("tests: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Tests(x)]);
    }
    // diff X
    if lower == "diff" || lower.starts_with("diff ") {
        let x = rest(1);
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("diff: missing target".into())],
            );
        }
        return prog(goal, vec![Primitive::Diff(x)]);
    }
    // cause A B / why ... (two refs)
    if lower.starts_with("cause ") {
        let parts: Vec<String> = rest(1).split_whitespace().map(str::to_string).collect();
        if parts.len() >= 2 {
            return prog(
                goal,
                vec![Primitive::Cause(parts[0].clone(), parts[1].clone())],
            );
        }
        return prog(
            goal,
            vec![Primitive::Abstain("cause: need two refs".into())],
        );
    }
    // compare A [and] B
    if lower.starts_with("compare ") {
        let r = low_rest(1).replace(" and ", " ");
        let parts: Vec<String> = r.split_whitespace().map(str::to_string).collect();
        if parts.len() >= 2 {
            // keep original-case surface for refs
            let orig: Vec<String> = rest(1)
                .replace(" and ", " ")
                .split_whitespace()
                .map(str::to_string)
                .collect();
            return prog(goal, vec![Primitive::Compare(orig)]);
        }
        return prog(
            goal,
            vec![Primitive::Abstain("compare: need two refs".into())],
        );
    }
    // check X
    if lower.starts_with("check ") {
        let x = rest(1);
        return prog(goal, vec![Primitive::Check(x)]);
    }
    // choose a,b,c
    if lower.starts_with("choose ") {
        let items: Vec<String> = rest(1)
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if items.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("choose: no candidates".into())],
            );
        }
        return prog(goal, vec![Primitive::Choose(items)]);
    }
    // calc <expr> — pure computation (compute::eval_expr)
    if lower == "calc" || lower.starts_with("calc ") {
        let x = rest(1);
        if x.is_empty() {
            return prog(
                goal,
                vec![Primitive::Abstain("calc: missing expression".into())],
            );
        }
        return prog(goal, vec![Primitive::Action(format!("calc {x}"))]);
    }
    // convert <value> <from> in|to <to> — pure computation
    // (compute::convert); the payload drops the in/to connector.
    if lower == "convert" || lower.starts_with("convert ") {
        let r = rest(1);
        let parts: Vec<&str> = r.split_whitespace().collect();
        if parts.len() == 4
            && (parts[2].eq_ignore_ascii_case("in") || parts[2].eq_ignore_ascii_case("to"))
        {
            return prog(
                goal,
                vec![Primitive::Action(format!(
                    "convert {} {} {}",
                    parts[0], parts[1], parts[3]
                ))],
            );
        }
        return prog(
            goal,
            vec![Primitive::Abstain(
                "convert: need '<value> <from> in|to <to>'".into(),
            )],
        );
    }
    // days between <a> [and] <b> — pure computation
    // (compute::date_diff)
    if lower == "days between" || lower.starts_with("days between ") {
        let r = rest(2).replace(" and ", " ");
        let parts: Vec<&str> = r.split_whitespace().collect();
        if parts.len() == 2 {
            return prog(
                goal,
                vec![Primitive::Action(format!(
                    "date_diff {} {}",
                    parts[0], parts[1]
                ))],
            );
        }
        return prog(
            goal,
            vec![Primitive::Abstain(
                "days between: need two YYYY-MM-DD dates".into(),
            )],
        );
    }
    // remember X
    if lower.starts_with("remember ") {
        return prog(goal, vec![Primitive::Remember(rest(1))]);
    }
    // imperative → RUN
    const IMPERATIVES: &[&str] = &[
        "restart", "redeploy", "rollback", "stop", "start", "deploy", "scale", "upgrade", "apply",
        "delete", "create", "kill", "resume", "run",
    ];
    if let Some(first) = lower.split_whitespace().next() {
        if IMPERATIVES.contains(&first) {
            return prog(
                goal,
                vec![
                    Primitive::StateOf(first.to_string()),
                    Primitive::Run(t.to_string()),
                ],
            );
        }
    }
    // why-questions → CHECK + CAUSE skeleton over goal text
    if lower.starts_with("why ") {
        return prog(goal.clone(), vec![Primitive::Check(goal)]);
    }
    // default: search-shaped goal → STATE probe, cascade decides
    prog(goal.clone(), vec![Primitive::StateOf(goal)])
}

fn prog(goal: String, steps: Vec<Primitive>) -> PrimitiveProgram {
    PrimitiveProgram { goal, steps }
}

/// Full execution trace — the cognition view model. Every field renders in
/// the HUD snapshot, so reasoning is never hidden.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CognitionTrace {
    pub goal: String,
    pub interpretation: String,
    pub program: PrimitiveProgram,
    pub evidence: Vec<String>,
    pub candidates: Vec<(String, f32)>,
    pub backend: String,
    pub escalations: Vec<String>,
    pub selected: Option<String>,
    pub execution: String,
    pub receipt: String,
    pub latency_ms: u128,
    pub cost_note: String,
    /// Per-phase execution rows (interpret → evidence → decide).
    pub steps: Vec<StepTrace>,
    /// Decision confidence (0.0 when no decision was reached).
    pub confidence: f32,
    /// Named source of `confidence` (e.g. `cascade:deterministic:transitions`,
    /// `none:no-decision`). Bare confidence without a source is theater —
    /// this field is what makes the number checkable.
    pub confidence_source: String,
}

/// Render a [`CognitionTrace`] in the §19 legible style.
pub fn render_trace(t: &CognitionTrace) -> String {
    let mut o = String::new();
    o.push_str(&format!("GOAL\n  {}\n", t.goal));
    o.push_str(&format!("INTERPRETATION\n  {}\n", t.interpretation));
    o.push_str("PRIMITIVE PROGRAM\n");
    for (i, s) in t.program.steps.iter().enumerate() {
        o.push_str(&format!("  {i}: {}\n", crate::ir::render(s)));
    }
    o.push_str("EVIDENCE\n");
    if t.evidence.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for e in &t.evidence {
            o.push_str(&format!("  {e}\n"));
        }
    }
    o.push_str("CANDIDATES\n");
    if t.candidates.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for (id, p) in &t.candidates {
            o.push_str(&format!("  {id} — p={p:.3}\n"));
        }
    }
    o.push_str(&format!("BACKEND\n  {}\n", t.backend));
    o.push_str("ESCALATIONS\n");
    if t.escalations.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for e in &t.escalations {
            o.push_str(&format!("  {e}\n"));
        }
    }
    o.push_str(&format!(
        "SELECTED\n  {}\n",
        t.selected.as_deref().unwrap_or("(none)")
    ));
    o.push_str(&format!("EXECUTION\n  {}\n", t.execution));
    o.push_str(&format!("RECEIPT\n  {}\n", t.receipt));
    o.push_str(&format!(
        "LATENCY/COST\n  {} ms · {}\n",
        t.latency_ms, t.cost_note
    ));
    o.push_str(&format!(
        "CONFIDENCE\n  {:.3} (source: {})\n",
        t.confidence, t.confidence_source
    ));
    o.push_str("STEPS\n");
    if t.steps.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for s in &t.steps {
            o.push_str(&format!(
                "  {} in=[{}] out=[{}] {}ms cost={} conf={:.2}->{:.2} backend={}{}\n",
                s.primitive,
                s.inputs.join(","),
                s.outputs.join(","),
                s.duration_ms,
                s.cost_class,
                s.confidence_before,
                s.confidence_after,
                s.backend,
                s.fallback
                    .as_deref()
                    .map(|f| format!(" fallback={f}"))
                    .unwrap_or_default(),
            ));
        }
    }
    o
}

/// One step suspected of causing a program failure: confidence dropped
/// during the step, or the step fell back to another backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultSuspect {
    pub step: usize,
    pub primitive: String,
    /// Confidence drop in milli-units (before - after, x1000). Zero for a
    /// pure fallback with no confidence change.
    pub drop_milli: i64,
    pub fell_back: bool,
}

/// Rank steps by fault suspicion (PSN-style REFLECT, bounded): steps whose
/// confidence fell, largest drop first, ties by execution order; fallback
/// steps are included even at zero drop. A clean trace localizes to empty
/// — absence of suspects is a finding, not an error.
pub fn localize_faults(steps: &[StepTrace]) -> Vec<FaultSuspect> {
    let mut suspects: Vec<FaultSuspect> = steps
        .iter()
        .enumerate()
        .filter_map(|(step, s)| {
            let drop_milli = ((s.confidence_before - s.confidence_after) * 1000.0) as i64;
            if drop_milli > 0 || s.fallback.is_some() {
                Some(FaultSuspect {
                    step,
                    primitive: s.primitive.clone(),
                    drop_milli,
                    fell_back: s.fallback.is_some(),
                })
            } else {
                None
            }
        })
        .collect();
    suspects.sort_by(|a, b| b.drop_milli.cmp(&a.drop_milli).then(a.step.cmp(&b.step)));
    suspects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpret_table() {
        assert_eq!(
            interpret("callers foo").steps,
            vec![Primitive::Callers("foo".into())]
        );
        assert_eq!(
            interpret("callers of foo").steps,
            vec![Primitive::Callers("foo".into())]
        );
        assert_eq!(
            interpret("who calls foo").steps,
            vec![Primitive::Callers("foo".into())]
        );
        assert_eq!(
            interpret("what calls foo").steps,
            vec![Primitive::Callers("foo".into())]
        );
        assert_eq!(
            interpret("callees of foo").steps,
            vec![Primitive::Callees("foo".into())]
        );
        assert_eq!(
            interpret("state of k3s").steps,
            vec![Primitive::StateOf("k3s".into())]
        );
        assert_eq!(
            interpret("depends on serde").steps,
            vec![Primitive::Depends("serde".into())]
        );
        assert_eq!(
            interpret("tests related to lib.rs").steps,
            vec![Primitive::Tests("lib.rs".into())]
        );
        assert_eq!(
            interpret("diff src/lib.rs").steps,
            vec![Primitive::Diff("src/lib.rs".into())]
        );
        assert_eq!(
            interpret("check svc=up").steps,
            vec![Primitive::Check("svc=up".into())]
        );
        assert_eq!(
            interpret("choose a,b").steps,
            vec![Primitive::Choose(vec!["a".into(), "b".into()])]
        );
        assert_eq!(
            interpret("remember obs:1").steps,
            vec![Primitive::Remember("obs:1".into())]
        );
        // compute verbs ride the Action variant; compile binds them
        // to the calc / convert / date_diff builtins.
        assert_eq!(
            interpret("calc 2+3*4").steps,
            vec![Primitive::Action("calc 2+3*4".into())]
        );
        assert_eq!(
            interpret("convert 5 km in mi").steps,
            vec![Primitive::Action("convert 5 km mi".into())]
        );
        assert_eq!(
            interpret("convert 5 km to mi").steps,
            vec![Primitive::Action("convert 5 km mi".into())]
        );
        assert_eq!(
            interpret("days between 2024-01-01 and 2026-10-08").steps,
            vec![Primitive::Action("date_diff 2024-01-01 2026-10-08".into())]
        );
        // malformed compute verbs abstain, never silence
        assert!(matches!(interpret("calc").steps[0], Primitive::Abstain(_)));
        assert!(matches!(
            interpret("convert 5 km").steps[0],
            Primitive::Abstain(_)
        ));
        assert!(matches!(
            interpret("days between 2024-01-01").steps[0],
            Primitive::Abstain(_)
        ));
        assert_eq!(
            interpret("cause a b").steps,
            vec![Primitive::Cause("a".into(), "b".into())]
        );
        assert_eq!(
            interpret("restart k3s").steps[1],
            Primitive::Run("restart k3s".into())
        );
        assert!(matches!(interpret("").steps[0], Primitive::Abstain(_)));
        // never panics on hostile input
        for h in [":::", "/", "$", "   ", "choose ", "cause only-one"] {
            let _ = interpret(h);
        }
    }

    #[test]
    fn render_trace_shows_all_sections() {
        let t = CognitionTrace {
            goal: "g".into(),
            interpretation: "i".into(),
            program: interpret("check x"),
            evidence: vec!["e1".into()],
            candidates: vec![("a".into(), 0.7)],
            backend: "deterministic:rules".into(),
            escalations: vec!["deterministic:rules".into()],
            selected: Some("a".into()),
            execution: "ran".into(),
            receipt: "r1".into(),
            latency_ms: 3,
            cost_note: "tier-0 free".into(),
            confidence: 0.7,
            confidence_source: "cascade:deterministic:rules".into(),
            steps: vec![],
        };
        let s = render_trace(&t);
        for section in [
            "GOAL",
            "INTERPRETATION",
            "PRIMITIVE PROGRAM",
            "EVIDENCE",
            "CANDIDATES",
            "BACKEND",
            "ESCALATIONS",
            "SELECTED",
            "EXECUTION",
            "RECEIPT",
            "LATENCY/COST",
            "CONFIDENCE",
            "STEPS",
        ] {
            assert!(s.contains(section), "missing {section}");
        }
    }

    #[test]
    fn compile_binds_registered_ids() {
        let known = crate::builtin_ids();
        let p = compile("callers foo", &known);
        assert_eq!(p.steps.len(), 1);
        assert!(p.steps[0].resolved);
        assert_eq!(p.steps[0].primitive_id, "callers");
        assert!(p.validate(&known).is_ok());
        assert!(p.id.starts_with("prog:"));
        // deterministic ids
        assert_eq!(compile("callers foo", &known).id, p.id);
    }

    #[test]
    fn verb_targets_preserve_unicode_and_connector_case() {
        for (line, expected) in [
            ("callers éé", Primitive::Callers("éé".into())),
            ("callees OF 日本語", Primitive::Callees("日本語".into())),
            ("state 日本語", Primitive::StateOf("日本語".into())),
            ("depends éé", Primitive::Depends("éé".into())),
            ("tests éééééé", Primitive::Tests("éééééé".into())),
        ] {
            assert_eq!(interpret(line).steps, vec![expected], "{line}");
        }
    }

    /// Every verb the table parses binds to the registered primitive
    /// id of the same name, with the target bound to the primitive's
    /// declared input port — the invariant the ask/primitive-run
    /// regression matrix pins end-to-end.
    #[test]
    fn compile_binds_verb_forms_to_declared_ports() {
        let known = crate::builtin_ids();
        let cases: &[(&str, &str, &str, &str)] = &[
            ("callers foo", "callers", "symbol", "foo"),
            ("callers of foo", "callers", "symbol", "foo"),
            ("who calls foo", "callers", "symbol", "foo"),
            ("callees foo", "callees", "symbol", "foo"),
            ("state k3s", "state", "entity", "k3s"),
            ("state of k3s", "state", "entity", "k3s"),
            ("depends on serde", "depends", "entity", "serde"),
            ("tests lib.rs", "tests", "symbol", "lib.rs"),
            ("diff src/lib.rs", "diff", "entity", "src/lib.rs"),
            ("check svc=up", "check", "state", "svc=up"),
            ("choose a,b", "choose", "options", "a,b"),
            ("remember obs:1", "remember", "fact", "obs:1"),
        ];
        for (line, id, port, value) in cases {
            let p = compile(line, &known);
            assert_eq!(p.steps.len(), 1, "{line}");
            assert!(p.steps[0].resolved, "{line} must resolve");
            assert_eq!(p.steps[0].primitive_id, *id, "{line}");
            assert_eq!(
                p.steps[0].args.get(*port).map(String::as_str),
                Some(*value),
                "{line}: port {port}"
            );
            assert!(p.validate(&known).is_ok(), "{line}");
        }
    }

    #[test]
    fn compile_marks_gaps_explicitly() {
        let known = crate::builtin_ids();
        let p = compile("cause a b", &known);
        assert!(!p.steps.iter().all(|s| s.resolved));
        assert!(p.validate(&known).is_ok(), "explicit gaps validate");
        assert!(p.confidence < 0.9);
    }

    #[test]
    fn compile_binds_compute_verbs() {
        let known = crate::builtin_ids();
        let p = compile("calc 2+3*4", &known);
        assert_eq!(p.steps.len(), 1);
        assert!(p.steps[0].resolved);
        assert_eq!(p.steps[0].primitive_id, "calc");
        assert_eq!(
            p.steps[0].args.get("expr").map(String::as_str),
            Some("2+3*4")
        );
        assert!(p.validate(&known).is_ok());
        assert!(p.confidence >= 0.9);

        let c = compile("convert 5 km in mi", &known);
        assert!(c.steps[0].resolved);
        assert_eq!(c.steps[0].primitive_id, "convert");
        assert_eq!(c.steps[0].args.get("value").map(String::as_str), Some("5"));
        assert_eq!(c.steps[0].args.get("from").map(String::as_str), Some("km"));
        assert_eq!(c.steps[0].args.get("to").map(String::as_str), Some("mi"));

        let d = compile("days between 2024-01-01 and 2026-10-08", &known);
        assert!(d.steps[0].resolved);
        assert_eq!(d.steps[0].primitive_id, "date_diff");
        assert_eq!(
            d.steps[0].args.get("from").map(String::as_str),
            Some("2024-01-01")
        );
        assert_eq!(
            d.steps[0].args.get("to").map(String::as_str),
            Some("2026-10-08")
        );

        // card names the compute intent
        let card = interpretation_card("calc 2+3*4", &known);
        assert_eq!(card.intent, "compute");
        assert_eq!(card.target, "2+3*4");
    }

    #[test]
    fn validate_rejects_faked_ids_and_gapless_holes() {
        let known = crate::builtin_ids();
        let mut p = compile("check x", &known);
        p.steps[0].primitive_id = "mindmeld".into();
        assert!(p.validate(&known).is_err());
        let mut q = compile("check x", &known);
        q.steps[0].resolved = false;
        q.steps[0].gap = None;
        assert!(q.validate(&known).is_err());
    }

    #[test]
    fn card_names_intent_target_and_confidence() {
        let known = crate::builtin_ids();
        let c = interpretation_card("callers foo", &known);
        assert_eq!(c.intent, "change_impact");
        assert_eq!(c.target, "foo");
        assert!(c.confidence >= 0.9);
        assert!(c.render().contains("INTERPRETATION"));
        let g = interpretation_card("cause a b", &known);
        assert!(g.confidence < 0.9, "gaps lower card confidence");
    }

    fn traced_step(primitive: &str, before: f32, after: f32, fallback: bool) -> StepTrace {
        StepTrace {
            primitive: primitive.into(),
            inputs: vec![],
            outputs: vec![],
            duration_ms: 0,
            cost_class: 0,
            confidence_before: before,
            confidence_after: after,
            evidence_consumed: vec![],
            evidence_produced: vec![],
            backend: "test".into(),
            fallback: fallback.then(|| "next".to_string()),
        }
    }

    #[test]
    fn localize_faults_ranks_confidence_drops_then_fallbacks() {
        let steps = vec![
            traced_step("observe", 0.9, 0.9, false),
            traced_step("depends", 0.8, 0.3, false),
            traced_step("calc", 0.5, 0.5, true),
            traced_step("tests", 0.9, 0.85, false),
        ];
        let suspects = localize_faults(&steps);
        let names: Vec<&str> = suspects.iter().map(|s| s.primitive.as_str()).collect();
        assert_eq!(names, vec!["depends", "tests", "calc"]);
        assert_eq!(suspects[0].step, 1);
        assert_eq!(suspects[0].drop_milli, 500);
        assert!(suspects[2].fell_back);
        assert_eq!(suspects[2].drop_milli, 0);
    }

    #[test]
    fn localize_faults_on_a_clean_trace_is_empty() {
        let steps = vec![traced_step("observe", 0.9, 0.95, false)];
        assert!(localize_faults(&steps).is_empty());
        assert!(localize_faults(&[]).is_empty());
    }
}
