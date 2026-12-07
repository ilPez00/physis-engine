//! Cognitive primitives: first-class, data-driven, versioned, editable objects.
//!
//! A `CogPrimitive` is a named, structured capability over the world graph —
//! a query, a decision cascade, an action, or an escalation. Each carries its
//! own input/output ports, invariants, examples, and an `Implementation` that
//! determines how `execute` dispatches it.
//!
//! Law (§1 of `IMPOSSIBLE_COMPUTER.md`): this module is pure data + logic.
//! No IO, no models, no kernel mutation. `GraphView` is a trait over any
//! snapshot projection; `ActionHook` is a trait over any decider. The
//! runtime owns the wiring (see `physis_runtime::primitives`).
//!
//! Design (§7): builtins are fallback data; edits are append-only rows in
//! `.physis-next/primitives.jsonl`; current = last row per id; rollback appends
//! a copy (never rewrites history).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════════════════════
// § Ports, examples, implementation
// ═══════════════════════════════════════════════════════════════════════════════

/// Kinds of ports a primitive exchanges data through.
///
/// These are structural shapes, not kernel types — a `Symbol` port carries a
/// `symbol:<path>::<name>` id, an `Entity` carries a `kind:key` id, etc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PortKind {
    Symbol,
    Entity,
    Text,
    Options,
    Delta,
    Bool,
}

/// One named port: a slot in the primitive's input or output contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Port {
    pub name: String,
    pub kind: PortKind,
}

/// A self-contained example: inputs + the note a correct run should produce.
///
/// Used by `save_primitive_edit` to validate an edited primitive: the runtime
/// runs every example against the current snapshot and rejects the edit if any
/// outcome's `notes` don't contain the expected substring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    pub input: BTreeMap<String, String>,
    /// Substring that must appear in the outcome `notes` for this example to pass.
    pub expect_note: String,
}

/// How a primitive is executed. Adjacently tagged at the serde layer so the
/// JSON card is human-readable: `{"kind":"GraphReverse","config":{"predicate":"CALLS"}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "config")]
pub enum Implementation {
    /// Reverse edge lookup: edges whose *target* matches the input → return sources.
    GraphReverse { predicate: String },
    /// Forward edge lookup: edges whose *source* matches the input → return targets.
    GraphForward { predicate: String },
    /// GraphView verb dispatch (search / depends_on / used_by / related_tests /
    /// edges_with / predict).
    GraphQuery { verb: String },
    /// Decision cascade: delegates to an [`ActionHook`] (CHOOSE / CHECK / SCORE).
    Cascade,
    /// Action request: what WOULD happen — Phase G wires the real executor.
    Action,
    /// Terminal escalation: ABSTAIN / ESCALATE — no further processing.
    Terminal,
    /// Pure computation over `crate::compute` (`calc` / `convert` /
    /// `date_diff`): deterministic, total, no I/O, no graph access.
    Pure { func: String },
}

impl Implementation {
    /// Whether this implementation reads the graph (and thus needs a target id).
    pub fn is_graph(&self) -> bool {
        matches!(
            self,
            Implementation::GraphReverse { .. }
                | Implementation::GraphForward { .. }
                | Implementation::GraphQuery { .. }
        )
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// § The primitive object
// ═══════════════════════════════════════════════════════════════════════════════

/// A versioned, data-driven cognitive primitive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CogPrimitive {
    /// Stable identifier (snake_case, optionally dotted: `callers`, `graph.calls`).
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// One-line description of what it does.
    pub description: String,
    /// Input ports: name → kind.
    pub inputs: Vec<Port>,
    /// Output ports: name → kind.
    pub outputs: Vec<Port>,
    /// Structural guarantees the primitive honours.
    pub invariants: Vec<String>,
    /// Self-checking examples (run by `save_primitive_edit`).
    pub examples: Vec<Example>,
    /// How `execute` dispatches this primitive.
    pub implementation: Implementation,
    /// How confidence is aggregated: "any", "all", "max", "cascade", …
    pub confidence_policy: String,
    /// Parameter-class cost: 0 = cheap graph lookup, 1 = decision/cascade,
    /// 33 = embed, 135 = causal, … (mirrors `DecisionEngine::cost_class`).
    pub cost_class: u8,
    /// IDs of primitives this one depends on (must be in the known set).
    pub dependencies: Vec<String>,
    /// Free-form tags for filtering / display.
    pub tags: Vec<String>,
    /// Where this definition came from: `"builtin"` or an actor id.
    pub provenance: String,
    /// Whether a user may edit this primitive.
    pub editable: bool,
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Traits: GraphView + ActionHook
// ═══════════════════════════════════════════════════════════════════════════════

/// Read-only view over a world graph. The runtime implements this over
/// `physis_query::Snapshot`; tests use a `FakeGraphView`.
///
/// `edges_with` returns `(source, target, seq)` tuples for a kernel predicate
/// name (e.g. `"CALLS"`, `"DEPENDS_ON"`). `seq` is the observation seq that
/// produced the edge, if available.
pub trait GraphView: Send + Sync {
    fn edges_with(&self, predicate: &str) -> Vec<(String, String, u64)>;
    fn entity_exists(&self, id: &str) -> bool;
    fn search(&self, q: &str, limit: usize) -> Vec<String>;
    fn related_tests(&self, id: &str) -> Vec<String>;
    fn depends_on(&self, id: &str) -> Vec<String>;
    fn used_by(&self, id: &str) -> Vec<String>;
}

/// Hook for Cascade primitives (CHOOSE / CHECK / SCORE). The runtime implements
/// this by delegating to `Runtime::decide`; tests can plug in a stub.
pub trait ActionHook: Send + Sync {
    fn decide(
        &self,
        state: crate::State,
        options: Vec<crate::OptionCandidate>,
    ) -> crate::DecisionTrace;
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Outcome
// ═══════════════════════════════════════════════════════════════════════════════

/// Result of executing a primitive: values, notes, which backend ran, and its cost class.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimitiveOutcome {
    /// Resulting entity/symbol ids or computed values.
    pub values: Vec<String>,
    /// Human-readable notes explaining what happened (and what didn't).
    pub notes: Vec<String>,
    /// Which backend actually ran (honest labelling).
    pub backend: String,
    /// Cost class of the primitive that produced this.
    pub cost_class: u8,
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Execution
// ═══════════════════════════════════════════════════════════════════════════════

/// Resolve the target entity id from input ports: `symbol` falls back to `entity`.
fn target_id(input: &BTreeMap<String, String>) -> Option<&str> {
    input
        .get("symbol")
        .map(String::as_str)
        .or_else(|| input.get("entity").map(String::as_str))
}

/// Resolve a query string: `query` port, falling back to the target id.
fn query_str(input: &BTreeMap<String, String>) -> Option<&str> {
    input
        .get("query")
        .map(String::as_str)
        .or_else(|| target_id(input))
}

/// Run a primitive against a graph view and optional action hook.
///
/// Each implementation arm is honest about what it does: graph lookups return
/// real values; cascades need a hook; actions and terminals emit notes about
/// what WOULD happen or what the escalation means.
pub fn execute(
    p: &CogPrimitive,
    input: &BTreeMap<String, String>,
    view: &dyn GraphView,
    action: Option<&dyn ActionHook>,
) -> PrimitiveOutcome {
    let mut outcome = PrimitiveOutcome {
        values: Vec::new(),
        notes: Vec::new(),
        backend: format!("primitive:{}", p.id),
        cost_class: p.cost_class,
    };

    match &p.implementation {
        Implementation::GraphReverse { predicate } => {
            let Some(target) = target_id(input) else {
                outcome.notes.push(format!(
                    "GraphReverse needs `symbol` or `entity` in input, got: {:?}",
                    input.keys().collect::<Vec<_>>()
                ));
                outcome.backend = format!("graph:reverse:{}:missing-input", predicate);
                return outcome;
            };
            let edges = view.edges_with(predicate);
            let mut found: Vec<String> = edges
                .iter()
                .filter(|(_, t, _)| t == target)
                .map(|(s, _, _)| s.clone())
                .collect();
            found.sort();
            found.dedup();
            if found.is_empty() {
                outcome
                    .notes
                    .push(format!("no incoming `{}` edges to `{}`", predicate, target));
            } else {
                outcome.notes.push(format!(
                    "found {} reverse `{}` edge(s) to {}",
                    found.len(),
                    predicate,
                    target
                ));
            }
            outcome.values = found;
            outcome.backend = format!("graph:reverse:{}", predicate);
        }

        Implementation::GraphForward { predicate } => {
            let Some(target) = target_id(input) else {
                outcome.notes.push(format!(
                    "GraphForward needs `symbol` or `entity` in input, got: {:?}",
                    input.keys().collect::<Vec<_>>()
                ));
                outcome.backend = format!("graph:forward:{}:missing-input", predicate);
                return outcome;
            };
            let edges = view.edges_with(predicate);
            let mut found: Vec<String> = edges
                .iter()
                .filter(|(s, _, _)| s == target)
                .map(|(_, t, _)| t.clone())
                .collect();
            found.sort();
            found.dedup();
            if found.is_empty() {
                outcome.notes.push(format!(
                    "no outgoing `{}` edges from `{}`",
                    predicate, target
                ));
            } else {
                outcome.notes.push(format!(
                    "found {} forward `{}` edge(s) from {}",
                    found.len(),
                    predicate,
                    target
                ));
            }
            outcome.values = found;
            outcome.backend = format!("graph:forward:{}", predicate);
        }

        Implementation::GraphQuery { verb } => {
            match verb.as_str() {
                "related_tests" | "tests" => {
                    let Some(t) = query_str(input) else {
                        outcome.notes.push(format!(
                            "GraphQuery<{}> needs `query` or `symbol`/`entity` in input",
                            verb
                        ));
                        outcome.backend = format!("graph:query:{}:missing-input", verb);
                        return outcome;
                    };
                    let mut r = view.related_tests(t);
                    r.sort();
                    r.dedup();
                    outcome.values = r;
                    outcome.notes.push(format!("related_tests for `{}`", t));
                    outcome.backend = format!("graph:query:{}", verb);
                }
                "depends_on" | "depends" => {
                    let Some(t) = query_str(input) else {
                        outcome.notes.push(format!(
                            "GraphQuery<{}> needs `query` or `symbol`/`entity` in input",
                            verb
                        ));
                        outcome.backend = format!("graph:query:{}:missing-input", verb);
                        return outcome;
                    };
                    let mut r = view.depends_on(t);
                    r.sort();
                    r.dedup();
                    outcome.values = r;
                    outcome.notes.push(format!("depends_on `{}`", t));
                    outcome.backend = format!("graph:query:{}", verb);
                }
                "used_by" => {
                    let Some(t) = query_str(input) else {
                        outcome.notes.push(format!(
                            "GraphQuery<{}> needs `query` or `symbol`/`entity` in input",
                            verb
                        ));
                        outcome.backend = format!("graph:query:{}:missing-input", verb);
                        return outcome;
                    };
                    let mut r = view.used_by(t);
                    r.sort();
                    r.dedup();
                    outcome.values = r;
                    outcome.notes.push(format!("used_by `{}`", t));
                    outcome.backend = format!("graph:query:{}", verb);
                }
                "search" => {
                    let Some(q) = query_str(input) else {
                        outcome.notes.push(format!(
                            "GraphQuery<{}> needs `query` (or `symbol`/`entity`) in input",
                            verb
                        ));
                        outcome.backend = format!("graph:query:{}:missing-input", verb);
                        return outcome;
                    };
                    let limit = input
                        .get("limit")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(20);
                    let r = view.search(q, limit);
                    outcome.values = r;
                    outcome.notes.push(format!(
                        "search `{}` → {} result(s)",
                        q,
                        outcome.values.len()
                    ));
                    outcome.backend = format!("graph:query:{}", verb);
                }
                "edges_with" => {
                    let Some(pred) = input.get("predicate").map(String::as_str) else {
                        outcome
                            .notes
                            .push("GraphQuery<edges_with> needs `predicate` in input".into());
                        outcome.backend = "graph:query:edges_with:missing-predicate".into();
                        return outcome;
                    };
                    let Some(tid) = target_id(input) else {
                        outcome.notes.push(
                            "GraphQuery<edges_with> needs `symbol` or `entity` in input".into(),
                        );
                        outcome.backend = "graph:query:edges_with:missing-input".into();
                        return outcome;
                    };
                    let edges = view.edges_with(pred);
                    let mut found: Vec<String> = edges
                        .iter()
                        .filter_map(|(s, t, _)| {
                            if s == tid {
                                Some(t.clone())
                            } else if t == tid {
                                Some(s.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    found.sort();
                    found.dedup();
                    outcome.values = found;
                    outcome
                        .notes
                        .push(format!("incident `{}` edges on `{}`", pred, tid));
                    outcome.backend = format!("graph:query:{}", verb);
                }
                "predict" => {
                    // PREDICT: cogprim-level fallback is a `search`. The runtime
                    // extends this to count `run:<argv>` successes (see
                    // `physis_runtime::primitives::RuntimeActionHook`). This is
                    // documented, not hidden.
                    let Some(q) = query_str(input) else {
                        outcome.notes.push(
                            "GraphQuery<predict> needs `query` (or `symbol`/`entity`) in input"
                                .to_string(),
                        );
                        outcome.backend = "graph:query:predict:missing-input".into();
                        return outcome;
                    };
                    let limit = input
                        .get("limit")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(20);
                    let r = view.search(q, limit);
                    outcome.values = r;
                    outcome.notes.push(format!(
                        "PREDICT fallback (cogprim): search `{}` → {} result(s); runtime extends to run: observation counts",
                        q,
                        outcome.values.len()
                    ));
                    outcome.backend = "graph:query:predict:cogprim-fallback".into();
                }
                other => {
                    outcome.notes.push(format!(
                        "GraphQuery: unknown verb `{other}` (known: related_tests, depends_on, used_by, search, edges_with, predict)"
                    ));
                    outcome.backend = format!("graph:query:unknown-verb:{}", other);
                }
            }
        }

        Implementation::Cascade => {
            // CHOOSE / CHECK / SCORE: delegate to the action hook.
            if let Some(hook) = action {
                let state_desc = input
                    .get("state")
                    .cloned()
                    .unwrap_or_else(|| "(no state)".into());
                let opts_raw = input.get("options").cloned().unwrap_or_default();
                let options: Vec<crate::OptionCandidate> = opts_raw
                    .split(';')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| crate::OptionCandidate {
                        id: s.to_string(),
                        semantic_description: s.to_string(),
                        tags: Vec::new(),
                    })
                    .collect();
                let state = crate::State {
                    description: state_desc.clone(),
                    refs: Vec::new(),
                    metrics: BTreeMap::new(),
                };
                let trace = hook.decide(state, options);
                if let Some(sel) = &trace.decision.selected {
                    outcome.values.push(sel.clone());
                }
                outcome.notes.push(format!(
                    "backend={} confidence={:.2} escalated={}",
                    trace.decision.backend, trace.decision.confidence, trace.escalated
                ));
                if trace.escalated {
                    outcome
                        .notes
                        .push("decision escalated (no confident pick)".into());
                }
                outcome.backend = trace.decision.backend.clone();
            } else {
                outcome
                    .notes
                    .push("cascade not wired on this surface (no ActionHook provided)".into());
                outcome.backend = "cascade:unnwired".into();
            }
        }

        Implementation::Action => {
            // RUN / REMEMBER: Phase G wiring. Be honest: no execution here.
            let note = match p.id.as_str() {
                "run" => "RUN execution is Phase G wiring (physis-exec capability router); this surface does not spawn processes".to_string(),
                "remember" => "REMEMBER persists through Phase G write wiring (the canonical write path); this read-path executor never writes".to_string(),
                other => format!("Action `{}` is Phase G wiring; not executed from cogprim", other),
            };
            outcome.notes.push(note);
            outcome.backend = "phase-g:unwired".into();
        }

        Implementation::Terminal => {
            let note = match p.id.as_str() {
                "abstain" => "ABSTAIN: no confident decision available — escalation is the honest answer".to_string(),
                "escalate" => "ESCALATE: deferring to a higher tier of reasoning — this surface cannot resolve the question".to_string(),
                other => format!("Terminal `{}` escalates out of the Tier-0 surface", other),
            };
            outcome.notes.push(note);
            outcome.backend = format!("terminal:{}", p.id);
        }

        Implementation::Pure { func } => match func.as_str() {
            "calc" => {
                let Some(expr) = input.get("expr").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<calc> needs `expr` in input".into());
                    outcome.backend = "pure:calc:missing-input".into();
                    return outcome;
                };
                match crate::compute::eval_expr(expr) {
                    Ok(v) => {
                        outcome.values.push(format!("{v}"));
                        outcome.notes.push(format!("calc `{expr}` = {v}"));
                        outcome.backend = "pure:calc".into();
                    }
                    Err(e) => {
                        outcome.notes.push(format!("calc error: {e}"));
                        outcome.backend = "pure:calc:error".into();
                    }
                }
            }
            "convert" => {
                let Some(value) = input.get("value").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<convert> needs `value` in input".into());
                    outcome.backend = "pure:convert:missing-input".into();
                    return outcome;
                };
                let Some(from) = input.get("from").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<convert> needs `from` in input".into());
                    outcome.backend = "pure:convert:missing-input".into();
                    return outcome;
                };
                let Some(to) = input.get("to").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<convert> needs `to` in input".into());
                    outcome.backend = "pure:convert:missing-input".into();
                    return outcome;
                };
                let Ok(v) = value.parse::<f64>() else {
                    outcome
                        .notes
                        .push(format!("convert error: `{value}` is not a number"));
                    outcome.backend = "pure:convert:error".into();
                    return outcome;
                };
                match crate::compute::convert(v, from, to) {
                    Ok((r, unit)) => {
                        outcome.values.push(format!("{r} {unit}"));
                        outcome
                            .notes
                            .push(format!("convert `{v} {from}` = `{r} {unit}`"));
                        outcome.backend = "pure:convert".into();
                    }
                    Err(e) => {
                        outcome.notes.push(format!("convert error: {e}"));
                        outcome.backend = "pure:convert:error".into();
                    }
                }
            }
            "date_diff" => {
                let Some(from) = input.get("from").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<date_diff> needs `from` in input".into());
                    outcome.backend = "pure:date_diff:missing-input".into();
                    return outcome;
                };
                let Some(to) = input.get("to").map(String::as_str) else {
                    outcome
                        .notes
                        .push("Pure<date_diff> needs `to` in input".into());
                    outcome.backend = "pure:date_diff:missing-input".into();
                    return outcome;
                };
                match crate::compute::date_diff(from, to) {
                    Ok(days) => {
                        outcome.values.push(format!("{days}"));
                        outcome
                            .notes
                            .push(format!("days between `{from}` and `{to}` = {days}"));
                        outcome.backend = "pure:date_diff".into();
                    }
                    Err(e) => {
                        outcome.notes.push(format!("date_diff error: {e}"));
                        outcome.backend = "pure:date_diff:error".into();
                    }
                }
            }
            other => {
                outcome.notes.push(format!(
                    "Pure: unknown func `{other}` (known: calc, convert, date_diff)"
                ));
                outcome.backend = format!("pure:unknown-func:{other}");
            }
        },
    }

    outcome
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Builtin registry
// ═══════════════════════════════════════════════════════════════════════════════

/// The full set of Phase B builtin primitives. Each is `editable = true` so a
/// user can shadow it with a local edit; builtins are always the fallback when
/// no edit row exists.
pub fn builtin_primitives() -> Vec<CogPrimitive> {
    vec![
        CogPrimitive {
            id: "observe".into(),
            name: "OBSERVE".into(),
            description: "Substring search over world entities — the basic 'what is known' query"
                .into(),
            inputs: vec![Port {
                name: "query".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec![
                "append-only: search never mutates the graph".into(),
                "bounded: results are capped at 20".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("query".into(), "Observation".into())]),
                expect_note: "search".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "search".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "find".into(),
            name: "FIND".into(),
            description: "Find entities whose id or label contains the query substring".into(),
            inputs: vec![Port {
                name: "query".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec![
                "deterministic: same query → same results".into(),
                "bounded: results capped at 20".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("query".into(), "Runtime".into())]),
                expect_note: "search".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "search".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "relate".into(),
            name: "RELATE".into(),
            description:
                "Return entities connected to the input symbol/entity via the given predicate"
                    .into(),
            inputs: vec![
                Port {
                    name: "symbol".into(),
                    kind: PortKind::Symbol,
                },
                Port {
                    name: "predicate".into(),
                    kind: PortKind::Text,
                },
            ],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec![
                "undirected: traverses the predicate regardless of edge orientation".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("symbol".into(), "symbol:main.rs::caller".into()),
                    ("predicate".into(), "CALLS".into()),
                ]),
                expect_note: "incident".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "edges_with".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "callers".into(),
            name: "CALLERS".into(),
            description: "Who calls this symbol? Reverse CALLS edges → caller symbols".into(),
            inputs: vec![Port {
                name: "symbol".into(),
                kind: PortKind::Symbol,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Symbol,
            }],
            invariants: vec![
                "reverse: returns edges whose target is the input".into(),
                "honest: unambiguous callee binding only (no guessed CALLS edges)".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::helper".into())]),
                // Matches both outcomes honestly: the found-edges note names
                // the predicate, and so does the empty-store note.
                expect_note: "CALLS".into(),
            }],
            implementation: Implementation::GraphReverse {
                predicate: "CALLS".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec!["relate".into()],
            tags: vec!["query".into(), "graph".into(), "callgraph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "callees".into(),
            name: "CALLEES".into(),
            description: "What does this symbol call? Forward CALLS edges → callee symbols".into(),
            inputs: vec![Port {
                name: "symbol".into(),
                kind: PortKind::Symbol,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Symbol,
            }],
            invariants: vec!["forward: returns edges whose source is the input".into()],
            examples: vec![Example {
                input: BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::caller".into())]),
                expect_note: "forward".into(),
            }],
            implementation: Implementation::GraphForward {
                predicate: "CALLS".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec!["relate".into()],
            tags: vec!["query".into(), "graph".into(), "callgraph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "depends".into(),
            name: "DEPENDS".into(),
            description: "What entities does this depend on? Forward DEPENDS_ON edges".into(),
            inputs: vec![Port {
                name: "entity".into(),
                kind: PortKind::Entity,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec!["forward: returns edges whose source is the input".into()],
            examples: vec![Example {
                input: BTreeMap::from([("entity".into(), "package:physis-cognition".into())]),
                expect_note: "forward".into(),
            }],
            implementation: Implementation::GraphForward {
                predicate: "DEPENDS_ON".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into(), "deps".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "tests".into(),
            name: "TESTS".into(),
            description: "Tests related to a file/symbol entity (same file stem)".into(),
            inputs: vec![Port {
                name: "symbol".into(),
                kind: PortKind::Symbol,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Text,
            }],
            invariants: vec!["structural: groups tests by shared file stem".into()],
            examples: vec![Example {
                input: BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::foo".into())]),
                expect_note: "related_tests".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "related_tests".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into(), "tests".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "state".into(),
            name: "STATE".into(),
            description: "What uses / depends on this entity? Reverse edges → dependents".into(),
            inputs: vec![Port {
                name: "entity".into(),
                kind: PortKind::Entity,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec![
                "reverse: returns incoming DEPENDS_ON / CALLS / DEFINES / DERIVED_FROM edges"
                    .into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("entity".into(), "symbol:src/lib.rs::foo".into())]),
                expect_note: "used_by".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "used_by".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec!["depends".into()],
            tags: vec!["query".into(), "graph".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "diff".into(),
            name: "DIFF".into(),
            description:
                "Forward CHANGED_IN edges: what commits/files are downstream of this entity".into(),
            inputs: vec![Port {
                name: "entity".into(),
                kind: PortKind::Entity,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec!["forward: returns edges whose source is the input".into()],
            examples: vec![Example {
                input: BTreeMap::from([("entity".into(), "file:src/lib.rs".into())]),
                expect_note: "forward".into(),
            }],
            implementation: Implementation::GraphForward {
                predicate: "CHANGED_IN".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into(), "diff".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "choose".into(),
            name: "CHOOSE".into(),
            description:
                "Pick the best option from a semicolon-separated list given a state description"
                    .into(),
            inputs: vec![
                Port {
                    name: "state".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "options".into(),
                    kind: PortKind::Options,
                },
            ],
            outputs: vec![Port {
                name: "selected".into(),
                kind: PortKind::Symbol,
            }],
            invariants: vec![
                "requires an ActionHook (Runtime::decide)".into(),
                "honest: escalates when no option clears accept threshold".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("state".into(), "service down".into()),
                    ("options".into(), "restart;redeploy".into()),
                ]),
                expect_note: "backend=".into(),
            }],
            implementation: Implementation::Cascade,
            confidence_policy: "cascade".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["decision".into(), "cascade".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "check".into(),
            name: "CHECK".into(),
            description: "Verify a proposition against a state via the deterministic cascade"
                .into(),
            inputs: vec![
                Port {
                    name: "state".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "options".into(),
                    kind: PortKind::Options,
                },
            ],
            outputs: vec![Port {
                name: "verified".into(),
                kind: PortKind::Bool,
            }],
            invariants: vec!["requires an ActionHook".into()],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("state".into(), "svc=down".into()),
                    ("options".into(), "ok;down".into()),
                ]),
                expect_note: "backend=".into(),
            }],
            implementation: Implementation::Cascade,
            confidence_policy: "cascade".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["decision".into(), "cascade".into(), "check".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "score".into(),
            name: "SCORE".into(),
            description: "Score a state against options via the deterministic cascade".into(),
            inputs: vec![
                Port {
                    name: "state".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "options".into(),
                    kind: PortKind::Options,
                },
            ],
            outputs: vec![Port {
                name: "scores".into(),
                kind: PortKind::Text,
            }],
            invariants: vec!["requires an ActionHook".into()],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("state".into(), "svc=down".into()),
                    ("options".into(), "restart;redeploy".into()),
                ]),
                expect_note: "backend=".into(),
            }],
            implementation: Implementation::Cascade,
            confidence_policy: "cascade".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["decision".into(), "cascade".into(), "score".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "run".into(),
            name: "RUN".into(),
            description: "Execute a command via the Reality Router (Phase G: physis-exec)".into(),
            inputs: vec![Port {
                name: "command".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "exit".into(),
                kind: PortKind::Bool,
            }],
            invariants: vec!["not executed from cogprim — Phase G wiring required".into()],
            examples: vec![Example {
                input: BTreeMap::from([("command".into(), "echo hello".into())]),
                expect_note: "Phase G".into(),
            }],
            implementation: Implementation::Action,
            confidence_policy: "all".into(),
            cost_class: 1,
            dependencies: vec![],
            tags: vec!["action".into(), "exec".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "remember".into(),
            name: "REMEMBER".into(),
            description: "Persist a fact/observation into the append-only log".into(),
            inputs: vec![Port {
                name: "fact".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "recorded".into(),
                kind: PortKind::Bool,
            }],
            invariants: vec!["append-only: never mutates prior observations".into()],
            examples: vec![Example {
                input: BTreeMap::from([("fact".into(), "svc=restarted".into())]),
                expect_note: "Phase G".into(),
            }],
            implementation: Implementation::Action,
            confidence_policy: "all".into(),
            cost_class: 1,
            dependencies: vec![],
            tags: vec!["action".into(), "memory".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "predict".into(),
            name: "PREDICT".into(),
            description:
                "Rank prior run: outcomes by observed success counts (cogprim fallback: search)"
                    .into(),
            inputs: vec![Port {
                name: "query".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "results".into(),
                kind: PortKind::Entity,
            }],
            invariants: vec![
                "honest: cogprim-fallback search; runtime extends to run: counts".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("query".into(), "restart".into())]),
                expect_note: "PREDICT".into(),
            }],
            implementation: Implementation::GraphQuery {
                verb: "predict".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["query".into(), "graph".into(), "predict".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "abstain".into(),
            name: "ABSTAIN".into(),
            description: "Explicitly abstain: no confident decision available".into(),
            inputs: vec![Port {
                name: "reason".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "abstained".into(),
                kind: PortKind::Bool,
            }],
            invariants: vec!["terminal: produces no values, only an escalation note".into()],
            examples: vec![Example {
                input: BTreeMap::from([("reason".into(), "no prior experience".into())]),
                expect_note: "ABSTAIN".into(),
            }],
            implementation: Implementation::Terminal,
            confidence_policy: "all".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["terminal".into(), "escalate".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "escalate".into(),
            name: "ESCALATE".into(),
            description:
                "Escalate to a higher tier of reasoning; this surface cannot resolve the question"
                    .into(),
            inputs: vec![Port {
                name: "reason".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "escalated".into(),
                kind: PortKind::Bool,
            }],
            invariants: vec!["terminal: produces no values, only an escalation note".into()],
            examples: vec![Example {
                input: BTreeMap::from([("reason".into(), "threshold not met".into())]),
                expect_note: "ESCALATE".into(),
            }],
            implementation: Implementation::Terminal,
            confidence_policy: "all".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["terminal".into(), "escalate".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "calc".into(),
            name: "CALC".into(),
            description:
                "Evaluate an arithmetic expression: + - * / ^, parentheses, unary minus, floats"
                    .into(),
            inputs: vec![Port {
                name: "expr".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![Port {
                name: "value".into(),
                kind: PortKind::Text,
            }],
            invariants: vec![
                "deterministic: same expr → same value".into(),
                "total: every expr evaluates to a value or an error, never panics".into(),
                "no I/O: pure computation, no graph or network access".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([("expr".into(), "2+3*4".into())]),
                expect_note: "calc `2+3*4` = 14".into(),
            }],
            implementation: Implementation::Pure {
                func: "calc".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["compute".into(), "pure".into(), "math".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "convert".into(),
            name: "CONVERT".into(),
            description: "Convert a value between units: length, mass, time, data, temperature"
                .into(),
            inputs: vec![
                Port {
                    name: "value".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "from".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "to".into(),
                    kind: PortKind::Text,
                },
            ],
            outputs: vec![Port {
                name: "value".into(),
                kind: PortKind::Text,
            }],
            invariants: vec![
                "deterministic: same value and units → same result".into(),
                "total: every input converts to a value or an error, never panics".into(),
                "no I/O: pure computation, no graph or network access".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("value".into(), "5".into()),
                    ("from".into(), "km".into()),
                    ("to".into(), "mi".into()),
                ]),
                expect_note: "convert `5 km` =".into(),
            }],
            implementation: Implementation::Pure {
                func: "convert".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["compute".into(), "pure".into(), "units".into()],
            provenance: "builtin".into(),
            editable: true,
        },
        CogPrimitive {
            id: "date_diff".into(),
            name: "DATE_DIFF".into(),
            description: "Whole days between two YYYY-MM-DD dates".into(),
            inputs: vec![
                Port {
                    name: "from".into(),
                    kind: PortKind::Text,
                },
                Port {
                    name: "to".into(),
                    kind: PortKind::Text,
                },
            ],
            outputs: vec![Port {
                name: "days".into(),
                kind: PortKind::Text,
            }],
            invariants: vec![
                "deterministic: same dates → same day count".into(),
                "total: every date pair evaluates to a count or an error, never panics".into(),
                "no I/O: pure computation, no graph or network access".into(),
            ],
            examples: vec![Example {
                input: BTreeMap::from([
                    ("from".into(), "2024-01-01".into()),
                    ("to".into(), "2026-10-08".into()),
                ]),
                expect_note: "days between `2024-01-01` and `2026-10-08` = 1011".into(),
            }],
            implementation: Implementation::Pure {
                func: "date_diff".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec!["compute".into(), "pure".into(), "dates".into()],
            provenance: "builtin".into(),
            editable: true,
        },
    ]
}

/// All primitive ids recognised by the builtin registry.
pub fn builtin_ids() -> Vec<String> {
    builtin_primitives().iter().map(|p| p.id.clone()).collect()
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Validation
// ═══════════════════════════════════════════════════════════════════════════════

/// Validate a primitive definition against the known registry.
///
/// Checks:
/// - `id` is non-empty and matches `[a-z][a-z0-9_]*(.[a-z][a-z0-9_]*)*`;
/// - `name` and `description` are non-empty;
/// - graph implementations have at least one input port;
/// - every `dependencies` entry is in `known`.
pub fn validate(def: &CogPrimitive, known: &[String]) -> Result<(), String> {
    if def.id.is_empty() {
        return Err("primitive id is empty".into());
    }
    if !is_valid_id(&def.id) {
        return Err(format!(
            "primitive id `{}` is not a valid dotted-snake_case identifier",
            def.id
        ));
    }
    if def.name.is_empty() {
        return Err(format!("primitive `{}` has empty name", def.id));
    }
    if def.description.is_empty() {
        return Err(format!("primitive `{}` has empty description", def.id));
    }
    if def.implementation.is_graph() && def.inputs.is_empty() {
        return Err(format!(
            "primitive `{}` ({}-graph) requires at least one input port",
            def.id,
            match def.implementation {
                Implementation::GraphReverse { .. } => "GraphReverse",
                Implementation::GraphForward { .. } => "GraphForward",
                Implementation::GraphQuery { .. } => "GraphQuery",
                _ => unreachable!(),
            }
        ));
    }
    for dep in &def.dependencies {
        if !known.contains(dep) {
            return Err(format!(
                "primitive `{}` depends on unknown primitive `{}`",
                def.id, dep
            ));
        }
    }
    Ok(())
}

/// A valid primitive id: non-empty, lowercase, dotted snake_case.
fn is_valid_id(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    id.split('.').all(|seg| {
        !seg.is_empty()
            && seg
                .chars()
                .next()
                .map(|c| c.is_ascii_lowercase())
                .unwrap_or(false)
            && seg
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    })
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Unit tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal in-memory graph view for unit tests.
    struct FakeGraphView {
        /// (predicate, source, target, seq)
        edges: Vec<(String, String, String, u64)>,
        entities: std::collections::HashSet<String>,
        search_hits: Vec<String>,
        tests_hits: Vec<String>,
        depends_hits: Vec<String>,
        used_by_hits: Vec<String>,
    }

    impl FakeGraphView {
        fn new() -> Self {
            Self {
                edges: Vec::new(),
                entities: std::collections::HashSet::new(),
                search_hits: Vec::new(),
                tests_hits: Vec::new(),
                depends_hits: Vec::new(),
                used_by_hits: Vec::new(),
            }
        }
    }

    impl GraphView for FakeGraphView {
        fn edges_with(&self, predicate: &str) -> Vec<(String, String, u64)> {
            self.edges
                .iter()
                .filter(|(p, _, _, _)| p == predicate)
                .map(|(_, s, t, seq)| (s.clone(), t.clone(), *seq))
                .collect()
        }
        fn entity_exists(&self, id: &str) -> bool {
            self.entities.contains(id)
        }
        fn search(&self, _q: &str, _limit: usize) -> Vec<String> {
            self.search_hits.clone()
        }
        fn related_tests(&self, _id: &str) -> Vec<String> {
            self.tests_hits.clone()
        }
        fn depends_on(&self, _id: &str) -> Vec<String> {
            self.depends_hits.clone()
        }
        fn used_by(&self, _id: &str) -> Vec<String> {
            self.used_by_hits.clone()
        }
    }

    #[test]
    fn builtin_ids_are_unique() {
        let builtins = builtin_primitives();
        let mut ids: Vec<&str> = builtins.iter().map(|p| p.id.as_str()).collect();
        ids.sort();
        let dups: Vec<_> = ids.windows(2).filter(|w| w[0] == w[1]).collect();
        assert!(dups.is_empty(), "duplicate builtin ids: {:?}", dups);
    }

    #[test]
    fn all_builtins_validate() {
        let known = builtin_ids();
        for p in builtin_primitives() {
            validate(&p, &known)
                .unwrap_or_else(|e| panic!("builtin {} fails validate: {}", p.id, e));
        }
    }

    #[test]
    fn validate_rejects_empty_id() {
        let p = CogPrimitive {
            id: String::new(),
            name: "x".into(),
            description: "d".into(),
            inputs: vec![Port {
                name: "s".into(),
                kind: PortKind::Symbol,
            }],
            outputs: vec![],
            invariants: vec![],
            examples: vec![],
            implementation: Implementation::GraphQuery {
                verb: "search".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec![],
            provenance: "test".into(),
            editable: true,
        };
        assert!(validate(&p, &[]).is_err());
    }

    #[test]
    fn validate_rejects_bad_id_shape() {
        let mut p = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        p.id = "Bad-Id".into();
        let known = builtin_ids();
        assert!(validate(&p, &known).is_err());
    }

    #[test]
    fn validate_rejects_graph_impl_without_inputs() {
        let p = CogPrimitive {
            id: "custom".into(),
            name: "custom".into(),
            description: "d".into(),
            inputs: vec![],
            outputs: vec![],
            invariants: vec![],
            examples: vec![],
            implementation: Implementation::GraphReverse {
                predicate: "CALLS".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec![],
            provenance: "test".into(),
            editable: true,
        };
        assert!(validate(&p, &[]).is_err());
    }

    #[test]
    fn validate_rejects_unknown_dependency() {
        let mut p = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        p.dependencies = vec!["nonexistent".into()];
        let known = builtin_ids();
        assert!(validate(&p, &known).is_err());
    }

    #[test]
    fn execute_callers_reverse_edges() {
        let mut view = FakeGraphView::new();
        // edge: caller → helper via CALLS
        view.edges.push((
            "CALLS".into(),
            "symbol:src/lib.rs::caller".into(),
            "symbol:src/lib.rs::helper".into(),
            42,
        ));
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        let input = BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::helper".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(
            outcome.values,
            vec!["symbol:src/lib.rs::caller".to_string()]
        );
        assert_eq!(outcome.backend, "graph:reverse:CALLS");
    }

    #[test]
    fn execute_callees_forward_edges() {
        let mut view = FakeGraphView::new();
        view.edges.push((
            "CALLS".into(),
            "symbol:src/lib.rs::caller".into(),
            "symbol:src/lib.rs::helper".into(),
            42,
        ));
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callees")
            .unwrap();
        let input = BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::caller".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(
            outcome.values,
            vec!["symbol:src/lib.rs::helper".to_string()]
        );
        assert_eq!(outcome.backend, "graph:forward:CALLS");
    }

    #[test]
    fn execute_find_search() {
        let mut view = FakeGraphView::new();
        view.search_hits = vec!["entity:foo".into(), "entity:baz".into()];
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "find")
            .unwrap();
        let input = BTreeMap::from([("query".into(), "foo".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(outcome.values, view.search_hits);
        assert!(outcome.backend.starts_with("graph:query:search"));
    }

    #[test]
    fn execute_calc_eval_expr() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "calc")
            .unwrap();
        let input = BTreeMap::from([("expr".into(), "2+3*4".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(outcome.values, vec!["14".to_string()]);
        assert_eq!(outcome.backend, "pure:calc");
        assert!(outcome
            .notes
            .iter()
            .any(|n| n.contains("calc `2+3*4` = 14")));
    }

    #[test]
    fn execute_calc_division_by_zero_is_error() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "calc")
            .unwrap();
        let input = BTreeMap::from([("expr".into(), "1/0".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.values.is_empty());
        assert_eq!(outcome.backend, "pure:calc:error");
        assert!(outcome.notes.iter().any(|n| n.contains("division by zero")));
    }

    #[test]
    fn execute_convert_length() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "convert")
            .unwrap();
        let input = BTreeMap::from([
            ("value".into(), "5".into()),
            ("from".into(), "km".into()),
            ("to".into(), "mi".into()),
        ]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(outcome.backend, "pure:convert");
        let v: f64 = outcome.values[0]
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!((v - 3.10686).abs() < 1e-4);
    }

    #[test]
    fn execute_convert_cross_dimension_is_error() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "convert")
            .unwrap();
        let input = BTreeMap::from([
            ("value".into(), "1".into()),
            ("from".into(), "m".into()),
            ("to".into(), "kg".into()),
        ]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.values.is_empty());
        assert_eq!(outcome.backend, "pure:convert:error");
        assert!(outcome.notes.iter().any(|n| n.contains("cross-dimension")));
    }

    #[test]
    fn execute_date_diff_days_between() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "date_diff")
            .unwrap();
        let input = BTreeMap::from([
            ("from".into(), "2024-01-01".into()),
            ("to".into(), "2026-10-08".into()),
        ]);
        let outcome = execute(&prim, &input, &view, None);
        assert_eq!(outcome.values, vec!["1011".to_string()]);
        assert_eq!(outcome.backend, "pure:date_diff");
        assert!(outcome
            .notes
            .iter()
            .any(|n| n.contains("days between `2024-01-01` and `2026-10-08` = 1011")));
    }

    #[test]
    fn execute_date_diff_bad_date_is_error() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "date_diff")
            .unwrap();
        let input = BTreeMap::from([
            ("from".into(), "2024-02-30".into()),
            ("to".into(), "2024-01-02".into()),
        ]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.values.is_empty());
        assert_eq!(outcome.backend, "pure:date_diff:error");
        assert!(outcome.notes.iter().any(|n| n.contains("invalid date")));
    }

    #[test]
    fn execute_cascade_without_hook_is_honest() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "choose")
            .unwrap();
        let input = BTreeMap::from([
            ("state".into(), "svc=down".into()),
            ("options".into(), "restart;redeploy".into()),
        ]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.backend == "cascade:unnwired");
        assert!(outcome.notes.iter().any(|n| n.contains("not wired")));
        assert!(outcome.values.is_empty());
    }

    #[test]
    fn execute_cascade_with_hook_returns_decision() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "choose")
            .unwrap();
        let input = BTreeMap::from([
            ("state".into(), "svc=down".into()),
            ("options".into(), "restart;redeploy".into()),
        ]);
        // Stub action hook: always picks the first option with confidence 1.0.
        struct StubHook;
        impl ActionHook for StubHook {
            fn decide(
                &self,
                _state: crate::State,
                options: Vec<crate::OptionCandidate>,
            ) -> crate::DecisionTrace {
                let probs: Vec<(String, f32)> = options
                    .iter()
                    .map(|o| (o.id.clone(), if o.id == "restart" { 1.0 } else { 0.0 }))
                    .collect();
                crate::DecisionTrace {
                    state_digest: "stub".into(),
                    candidates: probs.clone(),
                    decision: crate::Decision {
                        selected: Some("restart".into()),
                        probabilities: probs,
                        confidence: 1.0,
                        backend: "test:stub".into(),
                        latency_ms: 0,
                    },
                    escalated: false,
                    escalations: vec!["test:stub".into()],
                    at: "0".into(),
                }
            }
        }
        let outcome = execute(&prim, &input, &view, Some(&StubHook));
        assert_eq!(outcome.values, vec!["restart".to_string()]);
        assert_eq!(outcome.backend, "test:stub");
        assert!(!outcome.notes.iter().any(|n| n.contains("not wired")));
    }

    #[test]
    fn execute_action_is_honest() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "run")
            .unwrap();
        let input = BTreeMap::from([("command".into(), "echo hello".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.backend == "phase-g:unwired");
        assert!(outcome.notes.iter().any(|n| n.contains("Phase G")));
        assert!(outcome.values.is_empty());
    }

    #[test]
    fn execute_terminal_is_honest() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "abstain")
            .unwrap();
        let input = BTreeMap::from([("reason".into(), "no data".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.backend.contains("terminal"));
        assert!(outcome.notes.iter().any(|n| n.contains("ABSTAIN")));
        assert!(outcome.values.is_empty());
    }

    #[test]
    fn execute_graph_reverse_missing_input() {
        let view = FakeGraphView::new();
        let prim = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        let outcome = execute(&prim, &BTreeMap::new(), &view, None);
        assert!(outcome.values.is_empty());
        assert!(outcome.backend.contains("missing-input"));
    }

    #[test]
    fn execute_graph_query_unknown_verb() {
        let view = FakeGraphView::new();
        let prim = CogPrimitive {
            id: "custom_query".into(),
            name: "CUSTOM".into(),
            description: "d".into(),
            inputs: vec![Port {
                name: "query".into(),
                kind: PortKind::Text,
            }],
            outputs: vec![],
            invariants: vec![],
            examples: vec![],
            implementation: Implementation::GraphQuery {
                verb: "bogus".into(),
            },
            confidence_policy: "any".into(),
            cost_class: 0,
            dependencies: vec![],
            tags: vec![],
            provenance: "test".into(),
            editable: true,
        };
        let input = BTreeMap::from([("query".into(), "x".into())]);
        let outcome = execute(&prim, &input, &view, None);
        assert!(outcome.backend.contains("unknown-verb"));
    }

    #[test]
    fn implementation_is_graph_flag() {
        assert!(Implementation::GraphReverse {
            predicate: "CALLS".into()
        }
        .is_graph());
        assert!(Implementation::GraphQuery {
            verb: "search".into()
        }
        .is_graph());
        assert!(!Implementation::Cascade.is_graph());
        assert!(!Implementation::Action.is_graph());
        assert!(!Implementation::Terminal.is_graph());
    }

    #[test]
    fn serde_roundtrip_implementation_tagged() {
        let json = serde_json::to_string(&Implementation::GraphReverse {
            predicate: "CALLS".into(),
        })
        .unwrap();
        assert!(json.contains("\"kind\":\"GraphReverse\""));
        assert!(json.contains("\"config\""));
        let back: Implementation = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back,
            Implementation::GraphReverse {
                predicate: "CALLS".into()
            }
        );

        // Unit variant: no config field.
        let json2 = serde_json::to_string(&Implementation::Cascade).unwrap();
        assert!(json2.contains("\"kind\":\"Cascade\""));
        assert!(!json2.contains("\"config\""));
        let back2: Implementation = serde_json::from_str(&json2).unwrap();
        assert_eq!(back2, Implementation::Cascade);
    }

    #[test]
    fn builtin_primitives_have_expected_ids() {
        let ids: Vec<String> = builtin_ids();
        for expected in [
            "observe",
            "find",
            "relate",
            "callers",
            "callees",
            "depends",
            "tests",
            "state",
            "diff",
            "choose",
            "check",
            "score",
            "run",
            "remember",
            "predict",
            "abstain",
            "escalate",
            "calc",
            "convert",
            "date_diff",
        ] {
            assert!(
                ids.contains(&expected.to_string()),
                "missing builtin: {expected}"
            );
        }
    }
}
