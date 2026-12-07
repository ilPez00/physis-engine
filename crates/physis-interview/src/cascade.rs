//! Pure cascade mechanics: config parsing, entry suffixing, failure
//! classification, and the ordered run loop.
//!
//! No HTTP client and no model handle live here, so the contract that matters —
//! strict left-to-right order, "failure advances", "first non-empty reply
//! stops", and "never a 200 with empty content" — is testable in a default
//! build. `llm` resolves presets into chat handles and feeds them to
//! [`run_cascade`].

/// Environment variable naming the ordered chat provider cascade:
/// comma-separated preset names in priority order (`openrouter,openai,ollama`).
pub const PROVIDER_CASCADE_ENV: &str = "PHYSIS_LLM_PROVIDER_CASCADE";

/// The `_<PRESET>` fragment for an entry: the preset name uppercased with every
/// character outside `[A-Z0-9]` replaced by `_` (`moonshot-ai` → `MOONSHOT_AI`).
pub fn cascade_suffix(preset: &str) -> String {
    preset
        .chars()
        .map(|c| {
            let upper = c.to_ascii_uppercase();
            if upper.is_ascii_uppercase() || upper.is_ascii_digit() {
                upper
            } else {
                '_'
            }
        })
        .collect()
}

/// The configured cascade names, parsed once. Trimmed, lowercased, empties
/// dropped, order preserved. This is the single parse site for
/// [`PROVIDER_CASCADE_ENV`].
pub fn provider_cascade_names(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    get(PROVIDER_CASCADE_ENV)
        .map(|value| {
            value
                .split(',')
                .map(|name| name.trim().to_ascii_lowercase())
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Classify a failed chat attempt into a short machine string for the body.
///
/// The wire layer returns `http <code>: <body>` for non-2xx responses and a
/// transport-ish message otherwise; an empty assistant reply surfaces as
/// `model returned no content`.
pub fn classify_chat_failure(error: &str) -> &'static str {
    let error = error.trim();
    if let Some(rest) = error.strip_prefix("http ") {
        let code: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return match code.as_str() {
            "429" => "http_429",
            c if c.starts_with('5') => "http_5xx",
            c if c.starts_with('4') => "http_4xx",
            _ => "transport",
        };
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("would block")
        || lower.contains("resource temporarily unavailable")
    {
        return "timeout";
    }
    if lower.contains("no content") || lower.contains("no reply") {
        return "empty_reply";
    }
    "transport"
}

/// One attempt in the report, in configured order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CascadeStep {
    pub provider: String,
    /// `success` or `failure`.
    pub outcome: &'static str,
    /// Machine classification for a failure; absent on success.
    pub reason: Option<&'static str>,
}

/// The result of walking a cascade once.
#[derive(Debug, Clone)]
pub struct CascadeReport {
    /// Present only when an attempt returned non-empty assistant content.
    pub reply: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// 1-based position of the entry that answered, in the configured order
    /// (unresolved entries keep their position and were never attempted).
    pub attempt: Option<usize>,
    pub steps: Vec<CascadeStep>,
}

impl CascadeReport {
    pub fn succeeded(&self) -> bool {
        self.reply.is_some()
    }
}

/// One position of the plan handed to [`run_cascade`]. The provider label is
/// what the body reports; `model` is only used to attribute a success.
#[derive(Debug, Clone, Copy)]
pub enum PlanEntry<'a> {
    Attempt { provider: &'a str, model: &'a str },
    Unresolved { provider: &'a str },
}

/// Walk the plan left to right, stopping at the first non-empty reply.
///
/// `attempt` is called with the plan index and the prompt only for
/// [`PlanEntry::Attempt`] positions; every failure advances to the next entry.
/// Nothing is fabricated and an empty reply is a failure, never a 200 with
/// empty content.
pub fn run_cascade(
    plan: &[PlanEntry<'_>],
    prompt: &str,
    attempt: &mut dyn FnMut(usize, &str) -> Result<String, String>,
) -> CascadeReport {
    let mut steps = Vec::new();
    for (index, entry) in plan.iter().enumerate() {
        match entry {
            PlanEntry::Unresolved { provider } => steps.push(CascadeStep {
                provider: (*provider).to_string(),
                outcome: "failure",
                reason: Some("unresolved"),
            }),
            PlanEntry::Attempt { provider, model } => match attempt(index, prompt) {
                Ok(reply) if !reply.trim().is_empty() => {
                    steps.push(CascadeStep {
                        provider: (*provider).to_string(),
                        outcome: "success",
                        reason: None,
                    });
                    return CascadeReport {
                        reply: Some(reply),
                        provider: Some((*provider).to_string()),
                        model: Some((*model).to_string()),
                        attempt: Some(index + 1),
                        steps,
                    };
                }
                Ok(_empty) => steps.push(CascadeStep {
                    provider: (*provider).to_string(),
                    outcome: "failure",
                    reason: Some("empty_reply"),
                }),
                Err(error) => steps.push(CascadeStep {
                    provider: (*provider).to_string(),
                    outcome: "failure",
                    reason: Some(classify_chat_failure(&error)),
                }),
            },
        }
    }
    CascadeReport {
        reply: None,
        provider: None,
        model: None,
        attempt: None,
        steps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    fn plan() -> Vec<PlanEntry<'static>> {
        vec![
            PlanEntry::Attempt {
                provider: "openai:m",
                model: "m",
            },
            PlanEntry::Attempt {
                provider: "anthropic:m",
                model: "m",
            },
        ]
    }

    #[test]
    fn cascade_suffix_uppercases_and_replaces_punctuation() {
        assert_eq!(cascade_suffix("openai"), "OPENAI");
        assert_eq!(cascade_suffix("moonshot-ai"), "MOONSHOT_AI");
        assert_eq!(cascade_suffix("lm-studio"), "LM_STUDIO");
        assert_eq!(cascade_suffix("qwen3.5"), "QWEN3_5");
    }

    #[test]
    fn cascade_names_are_trimmed_lowercased_and_keep_priority_order() {
        let get = env(&[(
            "PHYSIS_LLM_PROVIDER_CASCADE",
            " OpenRouter , ,openai, ollama ",
        )]);
        assert_eq!(
            provider_cascade_names(&get),
            vec!["openrouter", "openai", "ollama"]
        );
        assert!(provider_cascade_names(&env(&[])).is_empty());
    }

    #[test]
    fn cascade_failure_classes_are_short_machine_strings() {
        assert_eq!(classify_chat_failure("http 500: boom"), "http_5xx");
        assert_eq!(classify_chat_failure("http 503: down"), "http_5xx");
        assert_eq!(classify_chat_failure("http 429: slow"), "http_429");
        assert_eq!(classify_chat_failure("http 401: no"), "http_4xx");
        assert_eq!(classify_chat_failure("http 404: gone"), "http_4xx");
        assert_eq!(
            classify_chat_failure("read: Connection timed out (os error 110)"),
            "timeout"
        );
        assert_eq!(
            classify_chat_failure("read: Resource temporarily unavailable (os error 11)"),
            "timeout"
        );
        assert_eq!(
            classify_chat_failure("connect 127.0.0.1:1: Connection refused (os error 111)"),
            "transport"
        );
        assert_eq!(
            classify_chat_failure("model returned no content"),
            "empty_reply"
        );
    }

    #[test]
    fn cascade_order_is_honoured_and_first_success_stops() {
        let plan = vec![
            PlanEntry::Attempt {
                provider: "openai:m",
                model: "m",
            },
            PlanEntry::Attempt {
                provider: "anthropic:m",
                model: "m",
            },
            PlanEntry::Attempt {
                provider: "qwen:m",
                model: "m",
            },
        ];
        let mut seen = Vec::new();
        let mut attempt = |index: usize, _prompt: &str| {
            seen.push(index);
            if index == 0 {
                Err("http 500: down".to_string())
            } else {
                Ok("answer".to_string())
            }
        };
        let report = run_cascade(&plan, "hi", &mut attempt);
        assert_eq!(seen, vec![0, 1], "the healthy entry stops the walk");
        assert_eq!(report.attempt, Some(2));
        assert_eq!(report.provider.as_deref(), Some("anthropic:m"));
        assert_eq!(report.model.as_deref(), Some("m"));
        assert_eq!(report.reply.as_deref(), Some("answer"));
        assert_eq!(report.steps.len(), 2);
        assert_eq!(report.steps[0].outcome, "failure");
        assert_eq!(report.steps[0].reason, Some("http_5xx"));
        assert_eq!(report.steps[1].outcome, "success");
    }

    #[test]
    fn cascade_every_failure_class_advances_to_the_next_provider() {
        let cases = [
            ("read: Connection timed out (os error 110)", "timeout"),
            (
                "connect 127.0.0.1:1: Connection refused (os error 111)",
                "transport",
            ),
            ("http 500: boom", "http_5xx"),
            ("http 429: slow down", "http_429"),
            ("http 401: bad key", "http_4xx"),
            ("model returned no content", "empty_reply"),
        ];
        for (error, expected) in cases {
            let plan = plan();
            let mut attempt = |index: usize, _prompt: &str| {
                if index == 0 {
                    Err(error.to_string())
                } else {
                    Ok("second".to_string())
                }
            };
            let report = run_cascade(&plan, "hi", &mut attempt);
            assert_eq!(report.steps[0].reason, Some(expected), "case {error}");
            assert_eq!(report.attempt, Some(2), "case {error}");
            assert_eq!(report.reply.as_deref(), Some("second"), "case {error}");
        }
    }

    #[test]
    fn cascade_empty_reply_is_a_failure_not_a_success() {
        let plan = plan();
        let mut attempt = |_index: usize, _prompt: &str| Ok("   ".to_string());
        let report = run_cascade(&plan, "hi", &mut attempt);
        assert!(!report.succeeded());
        assert_eq!(report.reply, None);
        assert_eq!(report.attempt, None);
        assert_eq!(report.steps.len(), 2);
        assert_eq!(report.steps[0].reason, Some("empty_reply"));
    }

    #[test]
    fn cascade_all_fail_reports_every_attempt_without_a_reply() {
        let plan = plan();
        let mut attempt = |_index: usize, _prompt: &str| Err("http 502: bad gateway".to_string());
        let report = run_cascade(&plan, "hi", &mut attempt);
        assert!(!report.succeeded());
        assert_eq!(report.steps.len(), 2);
        assert!(report.steps.iter().all(|s| s.outcome == "failure"));
        assert_eq!(report.steps[0].reason, Some("http_5xx"));
        assert_eq!(report.steps[1].reason, Some("http_5xx"));
    }

    #[test]
    fn cascade_unresolved_entry_keeps_its_position_and_is_not_attempted() {
        let plan = vec![
            PlanEntry::Unresolved { provider: "openai" },
            PlanEntry::Attempt {
                provider: "anthropic:m",
                model: "m",
            },
        ];
        let mut seen = Vec::new();
        let mut attempt = |index: usize, _prompt: &str| {
            seen.push(index);
            Ok("ok".to_string())
        };
        let report = run_cascade(&plan, "hi", &mut attempt);
        assert_eq!(seen, vec![1]);
        assert_eq!(report.attempt, Some(2));
        assert_eq!(report.steps[0].outcome, "failure");
        assert_eq!(report.steps[0].reason, Some("unresolved"));
    }
}
