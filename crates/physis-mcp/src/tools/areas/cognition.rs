//! System One: the decision cascade as structured data, plus its telemetry.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use std::path::Path;

use serde_json::json;
use serde_json::Value;

use super::super::{rel_of, s};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.decide" => {
            // WO-5. The runtime decision entry point (`Runtime::decide`) is the
            // runtime half of WO-5 and has not landed. Per the steering plan we
            // do NOT invent Runtime APIs: the argument contract is validated and
            // enforced here so a caller gets a precise, actionable error, and
            // the tool starts working the moment the runtime half lands.
            let state = s(args, "state");
            let question = s(args, "question");
            let raw: Vec<String> = args
                .get("options")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if state.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "state is required and must be a non-empty string",
                    Some("describe the situation in plain text, e.g. \"service(k3s)=running\""),
                );
            }
            if raw.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "options is required and must be a non-empty array of \"id|description\" strings",
                    Some("this tool selects among candidates you supply; it will not invent them"),
                );
            }
            // Validate the `id|description` contract up front so a malformed
            // option is a precise error rather than a silently dropped candidate.
            let mut parsed: Vec<Value> = Vec::with_capacity(raw.len());
            for o in &raw {
                match o.split_once('|') {
                    Some((id, desc)) if !id.trim().is_empty() => {
                        parsed.push(json!({"id": id.trim(), "description": desc.trim()}))
                    }
                    _ => {
                        return ToolOutcome::err_code(
                            ErrorCode::InvalidArgument,
                            format!("malformed option {o:?}: expected \"id|description\""),
                            Some("each option must be \"<id>|<description>\", e.g. \"restart|restart k3s\""),
                        )
                    }
                }
            }
            let ids: Vec<&str> = parsed.iter().filter_map(|p| p["id"].as_str()).collect();
            let mut seen: Vec<&str> = Vec::new();
            for id in &ids {
                if seen.contains(id) {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        format!("duplicate option id {id:?}"),
                        Some("option ids must be unique so per-candidate probabilities are unambiguous"),
                    );
                }
                seen.push(id);
            }
            // WO-5: the runtime decision entry point is live. The cascade is
            // rebuilt from the current config on every call, so no restart is
            // needed after a config change.
            let state = physis_cognition::State {
                description: state,
                refs: Vec::new(),
                metrics: std::collections::BTreeMap::new(),
            };
            let options: Vec<physis_cognition::OptionCandidate> = parsed
                .iter()
                .map(|p| physis_cognition::OptionCandidate {
                    id: p["id"].as_str().unwrap_or_default().to_string(),
                    semantic_description: p["description"].as_str().unwrap_or_default().to_string(),
                    tags: Vec::new(),
                })
                .collect();
            let trace = rt.decide(state, options);
            let mut structured = serde_json::to_value(&trace).unwrap_or(Value::Null);
            // The question is caller context, not an input to the deterministic
            // cascade — carried so the trace is self-describing, and labelled
            // so nobody mistakes it for something the model consumed.
            if !question.trim().is_empty() {
                structured["question"] = json!(question);
            }
            let sel = trace.decision.selected.clone();
            let text = format!(
                "selected {} · backend {} · confidence {} · escalated {}",
                sel.as_deref().unwrap_or("(abstain)"),
                trace.decision.backend,
                trace.decision.confidence,
                trace.escalated
            );
            // An abstain that hides the ranking it already computed reads as
            // "nothing was considered" — which is false: the cascade scored
            // every candidate and rejected them. The quarry measured the
            // shape (docs/quarry/physis-pro/docs/WHAT_PHYSIS_IS.md §4):
            // returning three candidates instead of one is the entire
            // difference between proposing and judging, and a report that
            // says only "(abstain)" is a judgment with the evidence removed.
            // The verdict is unchanged — still an abstain, still escalated —
            // only the report grows. The structured payload already carried
            // these scores; the text now says the same thing.
            let text = if sel.is_none() && !trace.candidates.is_empty() {
                let ranked = trace
                    .candidates
                    .iter()
                    .map(|(id, p)| format!("{id} p={p:.3}"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                format!("{text} · candidates scored: {ranked}")
            } else {
                text
            };
            ToolOutcome::ok(structured, text)
        }

        "physis.loop.decide" => {
            // Recorded evidence stays advisory until the controller binds it
            // to the current source, artifact and independently derived cards.
            let receipt_arg = s(args, "receipt");
            let decision = if !receipt_arg.trim().is_empty() {
                // Explicit receipt: absolute, or relative to the
                // workspace root.
                let p = Path::new(&receipt_arg);
                let p = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    root.join(p)
                };
                decide_over(&p, root)
            } else {
                // Default: the newest receipt in the loop's own
                // results dir — the same one `research-loop.sh
                // --stop` reads.
                let dir = root.join("research/loops/results");
                match physis_cognition::newest_receipt(&dir) {
                    Some(p) => decide_over(&p, root),
                    None => physis_cognition::LoopDecision::re_run(
                        "research/loops/results/",
                        "no receipt in research/loops/results/ — the census has never run",
                    ),
                }
            };
            let structured = json!({
                "action": decision.action.as_str(),
                "selected": decision.action.as_str(),
                "confidence": decision.confidence,
                "backend": "deterministic:loop-receipt",
                "escalated": false,
                "counts": {
                    "pass": decision.pass,
                    "fail": decision.fail,
                    "unverifiable": decision.unverifiable,
                    "cards_ran": decision.cards_ran,
                },
                "has_summary": decision.has_summary,
                "failing_cards": decision.failing_cards,
                "unverifiable_cards": decision.unverifiable_cards,
                "receipt": decision.receipt,
                "reason": decision.reason,
                "scope": decision.scope,
                "validation_error": decision.validation_error,
                "binding": "receipt-only; current identity requires loop controller validation",
            });
            let text = format!(
                "selected {} · confidence {:.3} · {} card(s) ({} pass / {} fail / {} unverifiable) · receipt {}",
                decision.action.as_str(),
                decision.confidence,
                decision.cards_ran,
                decision.pass,
                decision.fail,
                decision.unverifiable,
                decision.receipt
            );
            ToolOutcome::ok(structured, text)
        }

        "physis.cognition.confirm" => {
            // Crystallization: compile only accepted outcomes into quarantine.
            // Never activates — promotion stays an explicit human call.
            let min_confidence = args
                .get("min_confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.9) as f32;
            let accepted = match rt.record_accepted_outcomes() {
                Ok(a) => a,
                Err(e) => {
                    return ToolOutcome::err_code(
                        ErrorCode::Environment,
                        format!("could not persist accepted outcomes: {e}"),
                        Some("check the store directory is writable (PHYSIS_STORE_DIR)"),
                    )
                }
            };
            let evidence = match rt.record_rule_evidence() {
                Ok(n) => n,
                Err(e) => {
                    return ToolOutcome::err_code(
                        ErrorCode::Environment,
                        format!("could not record compiled-rule replay evidence: {e}"),
                        Some("check the store directory is writable (PHYSIS_STORE_DIR)"),
                    )
                }
            };
            let rules = rt.confirm_compiled_rules(min_confidence);
            let all_accepted = rt.accepted_outcomes();
            let compiled: Vec<Value> = rules
                .iter()
                .map(|r| {
                    json!({
                        "pattern": r.rule.pattern,
                        "candidate": r.rule.candidate_id,
                        "confidence": r.rule.confidence,
                        "validated": r.validated,
                        "sources": r.sources,
                    })
                })
                .collect();
            let structured = json!({
                "min_confidence": min_confidence,
                "accepted_total": all_accepted.len(),
                "accepted_new": accepted.len(),
                "rule_evidence": evidence,
                "compiled": compiled,
                "note": "compiled rules sit in quarantine; physis.cognition.confirm never activates them",
            });
            let text = format!(
                "accepted {} outcome(s) ({} new) · compiled {} rule(s) into quarantine · activation is explicit",
                all_accepted.len(),
                accepted.len(),
                rules.len()
            );
            ToolOutcome::ok(structured, text)
        }

        "physis.intelligence" => {
            let cfg_path = physis_config::RuntimeConfig::path_for(root);
            let conf = physis_config::RuntimeConfig::load(Some(&cfg_path));
            // Feature-gated backends report as not-built, never as absent: an
            // agent must be able to tell "off by default" from "not compiled".
            let mut tiers = serde_json::Map::new();
            tiers.insert(
                "tier0_deterministic".into(),
                json!({"built": true, "backend": conf.sys1_backend.clone()}),
            );
            tiers.insert(
                "tier1_embedding".into(),
                json!({"built": cfg!(feature = "cognition-embed-local"), "feature": "embed-local", "model": conf.sys1_model, "device": conf.sys1_device, "quant": conf.sys1_quant}),
            );
            tiers.insert(
                "tier2_causal".into(),
                json!({"built": cfg!(feature = "cognition-causal-local"), "feature": "causal-local", "device": conf.sys1_device, "quant": conf.sys1_quant}),
            );
            tiers.insert(
                "tier3_lang".into(),
                json!({"built": cfg!(feature = "cognition-llm"), "feature": "llm (runtime)", "lang_backend": conf.lang_backend, "note": "scorer over provided candidates only; off/prose/timeout = abstain"}),
            );
            let models: Vec<Value> = rt
                .model_registry()
                .descriptors()
                .iter()
                .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
                .collect();
            // `models` above is what *this process* resolved (L3 gate verdicts).
            // `local_stack` is the catalogue of ollama tags this host serves —
            // declared, not probed: nothing in physis-cognition opens a socket,
            // so every row is Absent and the note says why.
            let local_stack: Vec<Value> = physis_cognition::ModelRegistry::declared_local_stack()
                .descriptors()
                .iter()
                .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
                .collect();
            let local_count = local_stack.len();
            let structured = json!({
                "config": {
                    "sys1_backend": conf.sys1_backend,
                    "sys1_model": conf.sys1_model,
                    "sys1_device": conf.sys1_device,
                    "sys1_quant": conf.sys1_quant,
                    "sys1_accept": conf.sys1_accept,
                    "sys1_escalate": conf.sys1_escalate,
                    "sys1_trace_log": conf.sys1_trace_log,
                    "lang_backend": conf.lang_backend,
                    "escalation": conf.escalation,
                    "escalation_remote": conf.escalation_remote,
                    "model_path": conf.model_path,
                    "path": cfg_path.display().to_string(),
                    "on_disk": cfg_path.exists(),
                },
                "tiers": Value::Object(tiers),
                "telemetry": {
                    "available": true,
                    "counters": serde_json::to_value(rt.cognition_snapshot()).unwrap_or(Value::Null),
                    "note": "in-memory counters for this process; they reset when the server restarts",
                },
                "models": models,
                "local_stack": local_stack,
                "note": "model backends are default-off; a missing tier is a configuration state, not a failure; `models` holds this process's resolved role slots, `local_stack` is the declared ollama catalogue (recorded, not probed)",
            });
            let local_built =
                cfg!(feature = "cognition-embed-local") || cfg!(feature = "cognition-causal-local");
            let display = format!(
                "backend {} · accept {} · escalate {} · escalation {} (remote {}) · {} declared local model(s) · tiers: {}",
                conf.sys1_backend,
                conf.sys1_accept,
                conf.sys1_escalate,
                conf.escalation,
                conf.escalation_remote,
                local_count,
                if local_built {
                    "local backends compiled in"
                } else {
                    "local backends not compiled (default build)"
                },
            );
            ToolOutcome::ok(structured, display)
        }
        "physis.model.artifact" => {
            // Model-Plane provenance: the artifact a declared model id names.
            // Paths come from the registry only — never a caller-supplied
            // filesystem path, so this cannot be used to probe the host. A
            // remote tag reports `remote` without downloading or hashing.
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    Some("list ids with physis.intelligence"),
                );
            }
            let artifact = match rt.model_artifact(id.trim()) {
                Some(a) => a,
                None => {
                    return ToolOutcome::err_code(
                        ErrorCode::NotFound,
                        format!("unknown model id: {id}"),
                        Some("list ids with physis.intelligence"),
                    )
                }
            };
            let text = match artifact.kind.as_str() {
                "local_file" => format!(
                    "{} · {} bytes · sha256={}",
                    artifact.model_id,
                    artifact.bytes.unwrap_or(0),
                    artifact.sha256.as_deref().unwrap_or("-")
                ),
                other => format!(
                    "{} · {} · {}",
                    artifact.model_id,
                    other,
                    artifact.note.as_deref().unwrap_or("no detail")
                ),
            };
            ToolOutcome::ok(serde_json::to_value(&artifact).unwrap_or(Value::Null), text)
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Decide over the receipt at `p`, labelling it
/// workspace-relatively when it lives under the root so the
/// decision row names the receipt the way the loop's own
/// receipts do.
fn decide_over(p: &Path, root: &Path) -> physis_cognition::LoopDecision {
    let mut d = physis_cognition::decide_receipt(p);
    d.receipt = rel_of(root, p);
    d
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.decide"
            | "physis.intelligence"
            | "physis.loop.decide"
            | "physis.cognition.confirm"
            | "physis.model.artifact"
    )
}
