//! Providers and chat, over the existing resolver.
//!
//! There is exactly one provider table in this tree
//! (`physis_interview::llm::resolve_chat_provider`) and this module does not
//! build a second one: the service asks the cascade resolver what it resolved
//! and reports that.
//!
//! The refusal is the interesting part. When nothing is resolved — no key, no
//! local ollama, or `PHYSIS_LLM=off` — `/chat` answers **503 with the reason**.
//! It does not answer with an empty message, and it does not answer with a
//! locally-invented reply dressed as a model's. A caller that gets 503 upstream
//! falls back to its own cascade; a caller that gets a plausible fabrication
//! cannot tell, which is the failure mode this whole surface exists to avoid.
//!
//! `PHYSIS_LLM_PROVIDER_CASCADE` (comma-separated preset names, priority order)
//! turns the single provider into an ordered fallback: entries are tried left to
//! right, a counted failure advances to the next one, and the first non-empty
//! reply stops the walk. Every attempt is named in the response body, so a
//! fallback that answered is never hidden.

use std::path::Path;

use physis_config::env::Env;
use physis_interview::{
    provider_cascade_names, resolve_chat_cascade, run_chat_cascade, CascadeEntry, CascadeReport,
    CascadeSlot, LANGUAGE_SURFACE_SYSTEM,
};
use serde_json::{json, Value};

use crate::{err, Response};

fn system_get(key: &str) -> Option<String> {
    physis_config::env::system().get(key)
}

fn attempt_chat(entry: &CascadeEntry, prompt: &str) -> Result<String, String> {
    entry.chat.chat(LANGUAGE_SURFACE_SYSTEM, prompt)
}

/// `GET /api/v1/providers` — what the resolver found, and why when it found
/// nothing. `providers` is the list the praxis client reads.
pub fn providers(root: &Path) -> Response {
    providers_with(root, &system_get)
}

/// As [`providers`], with an injected environment so the route is testable
/// without touching the process environment.
pub fn providers_with(root: &Path, get: &dyn Fn(&str) -> Option<String>) -> Response {
    let names = provider_cascade_names(get);

    // Not configured: keep the single-provider shape the praxis client reads.
    if names.is_empty() {
        let llm = physis_interview::Llm::from_env_map(root, get);
        let label = llm.label().to_string();
        let enabled = llm.enabled();
        let status = if enabled {
            // `probe` asks the provider about the model; it does not generate.
            // A resolved provider that cannot answer is resolved-but-down.
            match llm.probe() {
                Ok(model) => json!({ "state": "ok", "model": model }),
                Err(reason) => json!({ "state": "unreachable", "reason": reason }),
            }
        } else {
            json!({ "state": "off", "reason": "no provider resolved" })
        };

        return Response::json(
            200,
            json!({
                "resolved": label,
                "enabled": enabled,
                "providers": [{
                    "kind": label.split(':').next().unwrap_or("unknown"),
                    "label": label,
                    "enabled": enabled,
                    "status": status,
                }],
            }),
        );
    }

    let slots = resolve_chat_cascade(get);
    let resolved: Vec<&str> = slots
        .iter()
        .filter_map(|slot| match slot {
            CascadeSlot::Ready(entry) => Some(entry.label.as_str()),
            CascadeSlot::Unresolved { .. } => None,
        })
        .collect();
    let providers: Vec<Value> = slots
        .iter()
        .map(|slot| match slot {
            CascadeSlot::Ready(entry) => json!({
                "preset": entry.preset,
                "kind": entry.label.split(':').next().unwrap_or("unknown"),
                "label": entry.label,
                "model": entry.model,
                "enabled": true,
                "status": { "state": "resolved" },
            }),
            CascadeSlot::Unresolved { preset, reason } => json!({
                "preset": preset,
                "kind": preset,
                "label": preset,
                "enabled": false,
                "status": { "state": "unresolved", "reason": reason },
            }),
        })
        .collect();

    Response::json(
        200,
        json!({
            "resolved": resolved.join(","),
            "enabled": !resolved.is_empty(),
            "cascade": true,
            "order": names,
            "providers": providers,
        }),
    )
}

/// `POST /api/v1/chat` — `{messages: [{role, content}], task_type?, max_tokens?}`.
///
/// The model is a mouth here, not a brain: nothing it returns enters state. That
/// is why this route can exist at all in an engine whose claim is that it does
/// not invent facts.
pub fn chat(_root: &Path, body: Option<&str>) -> Response {
    chat_with(body, &system_get, &attempt_chat)
}

/// As [`chat`], with an injected environment and attempt hook so the whole
/// route — ordering, classification and body shape — is testable without a
/// socket or process mutation.
pub fn chat_with(
    body: Option<&str>,
    get: &dyn Fn(&str) -> Option<String>,
    attempt: &dyn Fn(&CascadeEntry, &str) -> Result<String, String>,
) -> Response {
    let prompt = match chat_prompt(body) {
        Ok(prompt) => prompt,
        Err(response) => return response,
    };

    let names = provider_cascade_names(get);
    let slots = resolve_chat_cascade(get);
    let report = run_chat_cascade(&slots, &prompt, attempt);
    let cascade = cascade_json(&report);
    let calls = report
        .steps
        .iter()
        .filter(|step| step.reason != Some("unresolved"))
        .count();

    let mut response = match report.reply {
        Some(reply) => Response::json(
            200,
            json!({
                // `content` is what the praxis caller reads; `message` is the
                // OpenAI-shaped spelling of the same thing, so a client that
                // expects either works.
                "content": reply,
                "message": { "role": "assistant", "content": reply },
                "model": report.model,
                "provider": report.provider,
                "attempt": report.attempt,
                "cascade": cascade,
                "source": "physis-service:chat",
            }),
        ),
        None => {
            let reason = if names.is_empty() {
                no_provider_reason(&slots)
            } else {
                aggregate_reason(&report, &slots)
            };
            Response::json(
                503,
                json!({
                    "error": "no chat provider produced a reply",
                    "reason": reason,
                    "cascade": cascade,
                }),
            )
        }
    };
    if let Some(provider) = report.provider {
        response
            .headers
            .insert("X-Physis-Provider".to_string(), provider);
    }
    if calls > 0 {
        response
            .headers
            .insert("X-Physis-Cascade-Attempts".to_string(), calls.to_string());
    }
    response
}

/// Flatten the conversation into the one-shot prompt `HttpChat::chat` takes.
/// Roles are kept in the text rather than dropped: a model that cannot see who
/// said what answers the wrong question.
fn chat_prompt(body: Option<&str>) -> Result<String, Response> {
    let body: Value = match body.map(serde_json::from_str) {
        Some(Ok(value)) => value,
        Some(Err(error)) => return Err(err(400, format!("invalid json body: {error}"))),
        None => json!({}),
    };

    let mut prompt = String::new();
    if let Some(messages) = body.get("messages").and_then(|m| m.as_array()) {
        for message in messages {
            let role = message
                .get("role")
                .and_then(|r| r.as_str())
                .unwrap_or("user");
            let content = message
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                continue;
            }
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(role);
            prompt.push_str(": ");
            prompt.push_str(content);
        }
    }
    if prompt.trim().is_empty() {
        return Err(err(400, "chat needs at least one non-empty message"));
    }
    Ok(prompt)
}

fn cascade_json(report: &CascadeReport) -> Vec<Value> {
    report
        .steps
        .iter()
        .map(|step| match step.reason {
            Some(reason) => json!({
                "provider": step.provider,
                "outcome": step.outcome,
                "reason": reason,
            }),
            None => json!({
                "provider": step.provider,
                "outcome": step.outcome,
            }),
        })
        .collect()
}

/// Aggregate reason for a 503: per-provider classification only, bounded, and
/// never a secret. For the unset-cascade case this keeps the operator-facing
/// "nothing resolved" message instead of an opaque count.
fn aggregate_reason(report: &CascadeReport, slots: &[CascadeSlot]) -> String {
    if report.steps.is_empty() {
        return "no chat provider configured".to_string();
    }
    let mut parts = Vec::new();
    for (step, slot) in report.steps.iter().zip(slots.iter()) {
        let detail = match slot {
            CascadeSlot::Unresolved { reason, .. } => {
                format!(
                    "{}={} ({reason})",
                    step.provider,
                    step.reason.unwrap_or("unresolved")
                )
            }
            CascadeSlot::Ready(_) => {
                format!("{}={}", step.provider, step.reason.unwrap_or("unknown"))
            }
        };
        parts.push(detail);
    }
    let joined = parts.join(", ");
    let bounded: String = joined.chars().take(400).collect();
    format!(
        "all {} configured chat provider(s) failed: {bounded}",
        report.steps.len()
    )
}

fn no_provider_reason(slots: &[CascadeSlot]) -> String {
    let label = slots
        .first()
        .map(|slot| match slot {
            CascadeSlot::Unresolved { reason, .. } => reason.as_str(),
            CascadeSlot::Ready(entry) => entry.label.as_str(),
        })
        .unwrap_or("off");
    format!(
        "no LLM provider resolved ({label}); set PHYSIS_LLM_PROVIDER + PHYSIS_LLM_KEY, \
         a legacy PHYSIS_OPENAI_URL/PHYSIS_OPENAI_KEY pair, or PHYSIS_OLLAMA_URL; \
         PHYSIS_LLM=off disables"
    )
}
