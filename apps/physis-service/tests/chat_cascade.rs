//! Route-level tests for the `/chat` provider cascade.
//!
//! The environment and the network attempt are both injected, so every case
//! here is hermetic: no process-environment mutation, no socket. The body
//! assertions are the acceptance gate for the plan's "no silent fallback"
//! contract.

use physis_interview::{resolve_chat_cascade, CascadeEntry, CascadeSlot};
use physis_service::llm::{chat_with, providers_with};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

fn body() -> String {
    json!({ "messages": [{ "role": "user", "content": "hello" }] }).to_string()
}

fn cascade_env() -> impl Fn(&str) -> Option<String> {
    env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "shared"),
    ])
}

#[test]
fn chat_cascade_tries_entries_in_order_and_stops_at_first_success() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic,qwen"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "shared"),
    ]);
    let seen = RefCell::new(Vec::new());
    let attempt = |entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        seen.borrow_mut().push(entry.preset.clone());
        if entry.preset == "openai" {
            Err("http 500: boom".to_string())
        } else {
            Ok("answer".to_string())
        }
    };

    let request = body();
    let response = chat_with(Some(request.as_str()), &get, &attempt);
    assert_eq!(response.status, 200, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();

    assert_eq!(value["content"], "answer");
    assert_eq!(value["provider"], "anthropic:shared");
    assert_eq!(response.headers["X-Physis-Provider"], "anthropic:shared");
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "2");
    assert_eq!(value["model"], "shared");
    assert_eq!(value["attempt"], 2);
    assert_eq!(value["source"], "physis-service:chat");
    let cascade = value["cascade"].as_array().unwrap();
    assert_eq!(cascade.len(), 2, "the third provider is never attempted");
    assert_eq!(cascade[0]["outcome"], "failure");
    assert_eq!(cascade[0]["reason"], "http_5xx");
    assert_eq!(cascade[1]["outcome"], "success");
    assert_eq!(seen.into_inner(), vec!["openai", "anthropic"]);
}

#[test]
fn chat_cascade_dedupes_identical_targets_keeping_first() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,openai"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "shared"),
    ]);
    let seen = RefCell::new(0usize);
    let attempt = |_entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        *seen.borrow_mut() += 1;
        Ok("once".to_string())
    };

    let request = body();
    let response = chat_with(Some(request.as_str()), &get, &attempt);
    assert_eq!(response.status, 200, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(value["attempt"], 1);
    assert_eq!(value["cascade"].as_array().unwrap().len(), 1);
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "1");
    assert_eq!(seen.into_inner(), 1);
}

#[test]
fn chat_cascade_each_failure_class_advances_to_the_next_provider() {
    let cases = [
        ("read: Connection timed out (os error 110)", "timeout"),
        (
            "connect 127.0.0.1:1: Connection refused (os error 111)",
            "transport",
        ),
        ("http 500: boom", "http_5xx"),
        ("http 503: down", "http_5xx"),
        ("http 429: slow down", "http_429"),
        ("http 401: bad key", "http_4xx"),
        ("http 404: gone", "http_4xx"),
        ("model returned no content", "empty_reply"),
    ];

    for (error, expected) in cases {
        let get = cascade_env();
        let attempt = |entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
            if entry.preset == "openai" {
                Err(error.to_string())
            } else {
                Ok("second".to_string())
            }
        };

        let request = body();
        let response = chat_with(Some(request.as_str()), &get, &attempt);
        assert_eq!(response.status, 200, "case {error}: {}", response.body);
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["attempt"], 2, "case {error}");
        assert_eq!(value["cascade"][0]["reason"], expected, "case {error}");
        assert_eq!(value["cascade"][1]["outcome"], "success", "case {error}");
    }
}

#[test]
fn chat_cascade_never_returns_200_with_empty_content() {
    let get = cascade_env();
    let attempt = |entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        if entry.preset == "openai" {
            Ok("   ".to_string())
        } else {
            Err("http 500: down".to_string())
        }
    };

    let request = body();
    let response = chat_with(Some(request.as_str()), &get, &attempt);
    assert_eq!(response.status, 503, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert!(value.get("content").is_none(), "{}", response.body);
    assert!(value.get("message").is_none(), "{}", response.body);
    assert_eq!(value["cascade"][0]["reason"], "empty_reply");
}

#[test]
fn chat_cascade_all_fail_returns_503_with_reason_and_cascade() {
    let get = cascade_env();
    let attempt = |_entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        Err("http 429: slow down".to_string())
    };

    let request = body();
    let response = chat_with(Some(request.as_str()), &get, &attempt);
    assert_eq!(response.status, 503);
    let value: Value = serde_json::from_str(&response.body).unwrap();

    let reason = value["reason"].as_str().expect("non-empty reason");
    assert!(!reason.is_empty());
    assert!(reason.contains("http_429"), "{reason}");
    let cascade = value["cascade"].as_array().unwrap();
    assert_eq!(cascade.len(), 2);
    assert!(cascade.iter().all(|step| step["outcome"] == "failure"));
    assert!(value.get("content").is_none());
}

#[test]
fn chat_cascade_unset_keeps_single_provider_behaviour() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER", "openai"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "solo"),
    ]);
    let attempt = |_entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        Ok("solo answer".to_string())
    };
    let request = body();
    let response = chat_with(Some(request.as_str()), &get, &attempt);
    assert_eq!(response.status, 200, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(value["provider"], "openai:solo");
    assert_eq!(value["attempt"], 1);
    assert_eq!(value["cascade"].as_array().unwrap().len(), 1);

    // Nothing configured at all: still 503 with the old reason, and no attempt.
    let disabled = env(&[("PHYSIS_LLM", "off")]);
    let called = RefCell::new(false);
    let refuse = |_entry: &CascadeEntry, _prompt: &str| -> Result<String, String> {
        *called.borrow_mut() = true;
        Ok("never".to_string())
    };
    let response = chat_with(Some(request.as_str()), &disabled, &refuse);
    assert_eq!(response.status, 503);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert!(
        value["reason"]
            .as_str()
            .unwrap()
            .contains("no LLM provider resolved"),
        "{}",
        response.body
    );
    assert!(!called.into_inner(), "an unwired attempt must never run");
}

#[test]
fn chat_cascade_per_entry_env_override_wins_over_global() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai"),
        ("PHYSIS_LLM_URL", "https://global.example/v1"),
        ("PHYSIS_LLM_URL_OPENAI", "https://entry.example/v1"),
        ("PHYSIS_LLM_KEY", "global-key"),
        ("PHYSIS_LLM_KEY_OPENAI", "entry-key"),
        ("PHYSIS_LLM_MODEL", "global-model"),
        ("PHYSIS_LLM_MODEL_OPENAI", "entry-model"),
    ]);
    let slots = resolve_chat_cascade(&get);
    let CascadeSlot::Ready(entry) = &slots[0] else {
        panic!("expected a resolved provider")
    };
    assert_eq!(entry.model, "entry-model");
    assert_eq!(
        entry.chat.endpoint,
        "https://entry.example/v1/chat/completions"
    );
    assert_eq!(entry.chat.auth.as_deref(), Some("entry-key"));
}

#[test]
fn chat_cascade_providers_reports_cascade_only_when_configured() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "shared"),
    ]);
    let response = providers_with(Path::new("."), &get);
    assert_eq!(response.status, 200, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(value["cascade"], true);
    assert_eq!(value["order"], json!(["openai", "anthropic"]));
    assert_eq!(value["providers"].as_array().unwrap().len(), 2);
    assert_eq!(value["enabled"], true);

    // Not configured: the single-provider shape the praxis client reads stays.
    let single = env(&[("PHYSIS_LLM_PROVIDER", "openai"), ("PHYSIS_LLM_KEY", "k")]);
    let response = providers_with(Path::new("."), &single);
    assert_eq!(response.status, 200, "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert!(value.get("cascade").is_none(), "{}", response.body);
    assert_eq!(value["providers"].as_array().unwrap().len(), 1);
}

#[test]
fn chat_cascade_headers_attribute_the_winner_and_count_calls() {
    let get = cascade_env();
    let attempt = |entry: &CascadeEntry, _prompt: &str| {
        if entry.preset == "openai" {
            Err("http 500: down".to_string())
        } else {
            Ok("answer".to_string())
        }
    };
    let response = chat_with(Some(&body()), &get, &attempt);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["X-Physis-Provider"], "anthropic:shared");
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "2");
    assert_eq!(value["provider"], response.headers["X-Physis-Provider"]);
    assert_eq!(value["attempt"], 2);
}

#[test]
fn chat_cascade_headers_exclude_unresolved_slots_from_call_count() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
        ("PHYSIS_LLM_KEY_ANTHROPIC", "k"),
        ("PHYSIS_LLM_MODEL", "shared"),
    ]);
    let calls = RefCell::new(0);
    let attempt = |_entry: &CascadeEntry, _prompt: &str| {
        *calls.borrow_mut() += 1;
        Ok("answer".to_string())
    };
    let response = chat_with(Some(&body()), &get, &attempt);
    let value: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(value["attempt"], 2);
    assert_eq!(value["cascade"][0]["reason"], "unresolved");
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "1");
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn chat_cascade_failure_headers_count_calls_without_naming_a_winner() {
    let get = cascade_env();
    let attempt = |_entry: &CascadeEntry, _prompt: &str| Ok(" ".to_string());
    let response = chat_with(Some(&body()), &get, &attempt);
    assert_eq!(response.status, 503);
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "2");
    assert!(!response.headers.contains_key("X-Physis-Provider"));
}

#[test]
fn chat_cascade_single_provider_headers_count_one_call() {
    let get = env(&[
        ("PHYSIS_LLM_PROVIDER", "openai"),
        ("PHYSIS_LLM_KEY", "k"),
        ("PHYSIS_LLM_MODEL", "solo"),
    ]);
    let attempt = |_entry: &CascadeEntry, _prompt: &str| Ok("answer".to_string());
    let response = chat_with(Some(&body()), &get, &attempt);
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["X-Physis-Provider"], "openai:solo");
    assert_eq!(response.headers["X-Physis-Cascade-Attempts"], "1");
}

#[test]
fn chat_cascade_without_calls_has_no_attribution_headers() {
    for get in [
        env(&[("PHYSIS_LLM", "off")]),
        env(&[("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic")]),
    ] {
        let attempt = |_entry: &CascadeEntry, _prompt: &str| {
            panic!("an unresolved provider must not be called")
        };
        let response = chat_with(Some(&body()), &get, &attempt);
        assert_eq!(response.status, 503);
        assert!(response.headers.is_empty());
    }
}

#[test]
fn chat_cascade_request_and_auth_refusals_have_no_attribution_headers() {
    let get = cascade_env();
    let attempt = |_entry: &CascadeEntry, _prompt: &str| {
        panic!("an invalid request must not call a provider")
    };
    for request in [None, Some("{"), Some("{\"messages\":[]}")] {
        let response = chat_with(request, &get, &attempt);
        assert_eq!(response.status, 400);
        assert!(response.headers.is_empty());
    }
    let cfg = physis_service::Config {
        token: "test-token".to_string(),
        scan_root: None,
        data_dir: None,
    };
    for auth in [None, Some("wrong-token")] {
        let response = physis_service::handle(&cfg, "POST", "/api/v1/chat", Some(&body()), auth);
        assert_eq!(response.status, 401);
        assert!(response.headers.is_empty());
    }
    assert!(providers_with(Path::new("."), &get).headers.is_empty());
}
