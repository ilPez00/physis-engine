//! DeepSeek cache accounting: parse the API's own usage fields and price the
//! result honestly.
//!
//! Two rules, both taken from DeepSeek's documentation because ignoring either
//! makes a savings claim false:
//!
//! 1. `prompt_cache_hit_tokens + prompt_cache_miss_tokens` must equal
//!    `prompt_tokens`. Incomplete telemetry is rejected, never silently
//!    treated as a full miss or a full hit.
//! 2. Caching only changes *input* cost. Output tokens are billed the same
//!    either way, so `saved_usd` is an input-only figure and says so.
//!
//! Prices drift. The presets below carry the date they were verified and are
//! meant to be overridden by the caller when they go stale.

use serde_json::Value;

/// The cache-relevant part of one DeepSeek response's `usage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeepSeekUsage {
    pub prompt_tokens: Option<u64>,
    pub hit_tokens: u64,
    pub miss_tokens: u64,
    pub completion_tokens: Option<u64>,
}

/// Why a usage object was rejected. Empty telemetry is not a zero-cost call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageError {
    /// Neither `usage` nor the cache fields are present.
    MissingCacheFields,
    /// hit + miss != prompt_tokens.
    Inconsistent {
        prompt_tokens: u64,
        hit_tokens: u64,
        miss_tokens: u64,
    },
    /// A token field is not a non-negative integer.
    BadField(&'static str),
    /// The body is not JSON at all.
    NotJson,
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UsageError::MissingCacheFields => write!(
                f,
                "no prompt_cache_hit_tokens/prompt_cache_miss_tokens in usage"
            ),
            UsageError::Inconsistent {
                prompt_tokens,
                hit_tokens,
                miss_tokens,
            } => write!(
                f,
                "inconsistent usage: hit {hit_tokens} + miss {miss_tokens} != prompt {prompt_tokens}"
            ),
            UsageError::BadField(name) => write!(f, "field `{name}` is not a token count"),
            UsageError::NotJson => write!(f, "usage body is not JSON"),
        }
    }
}

impl std::error::Error for UsageError {}

/// Parse either a full chat-completion response or the bare `usage` object.
/// Returns only fields DeepSeek actually reports; nothing is inferred.
pub fn parse_deepseek_usage(body: &str) -> Result<DeepSeekUsage, UsageError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageError::NotJson)?;
    let usage = root.get("usage").unwrap_or(&root);
    let hit = token_field(usage, "prompt_cache_hit_tokens")?;
    let miss = token_field(usage, "prompt_cache_miss_tokens")?;
    let (hit, miss) = match (hit, miss) {
        (None, None) => return Err(UsageError::MissingCacheFields),
        (Some(h), Some(m)) => (h, m),
        // One field without the other is incomplete telemetry, not a partial
        // result: refuse rather than guess the missing half.
        _ => return Err(UsageError::MissingCacheFields),
    };
    let prompt_tokens = token_field(usage, "prompt_tokens")?;
    let completion_tokens = token_field(usage, "completion_tokens")?;
    if let Some(prompt) = prompt_tokens {
        if hit + miss != prompt {
            return Err(UsageError::Inconsistent {
                prompt_tokens: prompt,
                hit_tokens: hit,
                miss_tokens: miss,
            });
        }
    }
    Ok(DeepSeekUsage {
        prompt_tokens,
        hit_tokens: hit,
        miss_tokens: miss,
        completion_tokens,
    })
}

fn token_field(usage: &Value, name: &'static str) -> Result<Option<u64>, UsageError> {
    match usage.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or(UsageError::BadField(name)),
        Some(_) => Err(UsageError::BadField(name)),
    }
}

/// Parse the normalized OpenAI-style usage some gateways return instead of
/// DeepSeek's own fields: `prompt_tokens` plus
/// `prompt_tokens_details.cached_tokens` (or `cache_read_input_tokens`).
/// The miss count is the definitional remainder `prompt − hit`; a hit larger
/// than the prompt is rejected rather than clamped.
pub fn parse_openai_usage(body: &str) -> Result<DeepSeekUsage, UsageError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageError::NotJson)?;
    let usage = root.get("usage").unwrap_or(&root);
    let prompt = token_field(usage, "prompt_tokens")?.ok_or(UsageError::MissingCacheFields)?;
    let null = Value::Null;
    let details = usage.get("prompt_tokens_details").unwrap_or(&null);
    let hit = match token_field(details, "cached_tokens")? {
        Some(h) => Some(h),
        None => token_field(details, "cache_read_input_tokens")?,
    }
    .ok_or(UsageError::MissingCacheFields)?;
    if hit > prompt {
        return Err(UsageError::Inconsistent {
            prompt_tokens: prompt,
            hit_tokens: hit,
            miss_tokens: 0,
        });
    }
    Ok(DeepSeekUsage {
        prompt_tokens: Some(prompt),
        hit_tokens: hit,
        miss_tokens: prompt - hit,
        completion_tokens: token_field(usage, "completion_tokens")?,
    })
}

/// Parse the Anthropic Messages API `usage` shape: `input_tokens` (uncached
/// input billed at the base rate), `cache_creation_input_tokens` (tokens
/// written into the cache — billable at the write premium, never a free
/// miss) and `cache_read_input_tokens` (cache hits billed at the reduced
/// rate). The OpenAI-normalized shape nests `cache_read_input_tokens`
/// inside `prompt_tokens_details`; Anthropic reports both cache fields at
/// the top level, which is how the dialects are told apart.
///
/// The shared [`DeepSeekUsage`] shape is filled honestly:
/// `hit = cache_read_input_tokens`, `miss = input + cache_creation`,
/// `prompt = hit + miss`. The total prompt size Anthropic never reports is
/// *defined* as the sum of its parts, so [`UsageError::Inconsistent`] cannot
/// arise here — the check that matters is completeness: all three token
/// fields must be present, and a missing half is refused rather than read
/// as a zero.
///
/// Pricing note: `physis cache-usage` prices with the DeepSeek tables
/// passed by the caller; Anthropic bodies parse, but cost claims need a
/// model-specific rate table, so no bundled calibration exists yet.
pub fn parse_anthropic_usage(body: &str) -> Result<DeepSeekUsage, UsageError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageError::NotJson)?;
    let usage = root.get("usage").unwrap_or(&root);
    let read =
        token_field(usage, "cache_read_input_tokens")?.ok_or(UsageError::MissingCacheFields)?;
    let creation =
        token_field(usage, "cache_creation_input_tokens")?.ok_or(UsageError::MissingCacheFields)?;
    let uncached = token_field(usage, "input_tokens")?.ok_or(UsageError::MissingCacheFields)?;
    let prompt = uncached + creation + read;
    Ok(DeepSeekUsage {
        prompt_tokens: Some(prompt),
        hit_tokens: read,
        miss_tokens: uncached + creation,
        completion_tokens: token_field(usage, "output_tokens")?,
    })
}

/// Which usage dialect a body speaks, decided by the fields present — never
/// by guessing a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageFormat {
    DeepSeek,
    OpenAiNormalized,
    Anthropic,
}

/// Parse either DeepSeek's `prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`
/// fields, the Anthropic top-level cache fields, or the normalized
/// `prompt_tokens_details` shape. Bodies carrying neither are rejected, so
/// "no telemetry" can never be read as "no cache hits".
pub fn parse_usage_auto(body: &str) -> Result<(DeepSeekUsage, UsageFormat), UsageError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageError::NotJson)?;
    let usage = root.get("usage").unwrap_or(&root);
    if usage.get("prompt_cache_hit_tokens").is_some()
        || usage.get("prompt_cache_miss_tokens").is_some()
    {
        return parse_deepseek_usage(body).map(|u| (u, UsageFormat::DeepSeek));
    }
    if usage.get("cache_creation_input_tokens").is_some()
        || usage.get("cache_read_input_tokens").is_some()
    {
        return parse_anthropic_usage(body).map(|u| (u, UsageFormat::Anthropic));
    }
    parse_openai_usage(body).map(|u| (u, UsageFormat::OpenAiNormalized))
}

impl DeepSeekUsage {
    /// Fraction of prompt tokens served from cache, in 0..=1. Zero prompt
    /// tokens yields 0.0 rather than a division by zero.
    pub fn hit_rate(&self) -> f32 {
        let total = self.hit_tokens + self.miss_tokens;
        if total == 0 {
            0.0
        } else {
            self.hit_tokens as f32 / total as f32
        }
    }
}

/// USD per million tokens for one model and pricing window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeepSeekRates {
    pub hit_per_mtok: f64,
    pub miss_per_mtok: f64,
    pub output_per_mtok: f64,
}

/// Off-peak is exactly half the peak rate on DeepSeek.
pub fn off_peak(rates: DeepSeekRates) -> DeepSeekRates {
    DeepSeekRates {
        hit_per_mtok: rates.hit_per_mtok / 2.0,
        miss_per_mtok: rates.miss_per_mtok / 2.0,
        output_per_mtok: rates.output_per_mtok / 2.0,
    }
}

/// Peak rates verified 2026-09-11 on DeepSeek's published price table. The
/// provider changes prices; re-check before quoting a dollar figure.
pub fn rates_for(model: &str) -> Option<DeepSeekRates> {
    let m = model.to_ascii_lowercase();
    if m.contains("pro") {
        Some(DeepSeekRates {
            hit_per_mtok: 0.044,
            miss_per_mtok: 1.32,
            output_per_mtok: 3.96,
        })
    } else if m.contains("flash") || m.contains("chat") {
        Some(DeepSeekRates {
            hit_per_mtok: 0.006,
            miss_per_mtok: 0.30,
            output_per_mtok: 1.20,
        })
    } else {
        None
    }
}

/// Costed result. `saved_usd` is input-only and says so in its name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeepSeekCost {
    pub input_usd: f64,
    pub output_usd: f64,
    pub total_usd: f64,
    /// What the cache-hit tokens would have cost at the miss rate.
    pub saved_usd: f64,
}

pub fn cost(usage: &DeepSeekUsage, rates: DeepSeekRates) -> DeepSeekCost {
    let input_usd = (usage.hit_tokens as f64 * rates.hit_per_mtok
        + usage.miss_tokens as f64 * rates.miss_per_mtok)
        / 1_000_000.0;
    let output_usd =
        usage.completion_tokens.unwrap_or(0) as f64 * rates.output_per_mtok / 1_000_000.0;
    let saved_usd =
        usage.hit_tokens as f64 * (rates.miss_per_mtok - rates.hit_per_mtok) / 1_000_000.0;
    DeepSeekCost {
        input_usd,
        output_usd,
        total_usd: input_usd + output_usd,
        saved_usd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_response_and_the_bare_usage_object_identically() {
        let response = r#"{"choices":[],"usage":{"prompt_tokens":6906,"prompt_cache_hit_tokens":6784,"prompt_cache_miss_tokens":122,"completion_tokens":400}}"#;
        let bare = r#"{"prompt_tokens":6906,"prompt_cache_hit_tokens":6784,"prompt_cache_miss_tokens":122,"completion_tokens":400}"#;
        let a = parse_deepseek_usage(response).unwrap();
        let b = parse_deepseek_usage(bare).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.hit_tokens, 6784);
        assert_eq!(a.miss_tokens, 122);
        assert!((a.hit_rate() - 0.98233).abs() < 1e-4);
    }

    #[test]
    fn rejects_inconsistent_telemetry() {
        let body =
            r#"{"prompt_tokens":100,"prompt_cache_hit_tokens":90,"prompt_cache_miss_tokens":20}"#;
        assert!(matches!(
            parse_deepseek_usage(body),
            Err(UsageError::Inconsistent { .. })
        ));
    }

    #[test]
    fn rejects_missing_cache_fields_instead_of_assuming_a_miss() {
        let body = r#"{"prompt_tokens":100,"completion_tokens":10}"#;
        assert_eq!(
            parse_deepseek_usage(body).unwrap_err(),
            UsageError::MissingCacheFields
        );
    }

    #[test]
    fn one_sided_cache_field_is_incomplete() {
        let body = r#"{"prompt_tokens":100,"prompt_cache_hit_tokens":90}"#;
        assert_eq!(
            parse_deepseek_usage(body).unwrap_err(),
            UsageError::MissingCacheFields
        );
    }

    #[test]
    fn negative_and_float_token_counts_are_rejected() {
        assert!(matches!(
            parse_deepseek_usage(r#"{"prompt_cache_hit_tokens":-1,"prompt_cache_miss_tokens":2}"#),
            Err(UsageError::BadField(_))
        ));
        assert!(matches!(
            parse_deepseek_usage(r#"{"prompt_cache_hit_tokens":1.5,"prompt_cache_miss_tokens":2}"#),
            Err(UsageError::BadField(_))
        ));
    }

    #[test]
    fn cost_is_input_only_for_savings_and_output_is_still_billed() {
        let u = DeepSeekUsage {
            prompt_tokens: Some(1_000_000),
            hit_tokens: 900_000,
            miss_tokens: 100_000,
            completion_tokens: Some(100_000),
        };
        let rates = rates_for("deepseek-v4-flash").unwrap();
        let c = cost(&u, rates);
        // input = 0.9 * 0.006 + 0.1 * 0.30 = 0.0354
        assert!((c.input_usd - 0.0354).abs() < 1e-9);
        assert!((c.output_usd - 0.12).abs() < 1e-9);
        assert!((c.saved_usd - (0.9 * (0.30 - 0.006))).abs() < 1e-9);
    }

    #[test]
    fn off_peak_halves_every_rate() {
        let p = rates_for("deepseek-v4-pro").unwrap();
        let o = off_peak(p);
        assert!((o.miss_per_mtok - p.miss_per_mtok / 2.0).abs() < f64::EPSILON);
        assert!((o.hit_per_mtok - p.hit_per_mtok / 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn unknown_model_has_no_invented_price() {
        assert_eq!(rates_for("some-other-model"), None);
    }

    #[test]
    fn normalized_gateway_usage_is_accepted_and_miss_is_the_remainder() {
        let body = r#"{"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":900,"cache_read_input_tokens":900}}}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::OpenAiNormalized);
        assert_eq!(u.hit_tokens, 900);
        assert_eq!(u.miss_tokens, 100);
        assert!((u.hit_rate() - 0.9).abs() < 1e-6);
    }

    #[test]
    fn normalized_usage_with_a_hit_larger_than_the_prompt_is_rejected() {
        let body = r#"{"usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":11}}}"#;
        assert!(matches!(
            parse_openai_usage(body),
            Err(UsageError::Inconsistent { .. })
        ));
    }

    #[test]
    fn normalized_usage_without_any_cache_field_is_not_assumed_to_be_a_miss() {
        let body = r#"{"usage":{"prompt_tokens":10,"completion_tokens":2}}"#;
        assert_eq!(
            parse_usage_auto(body).unwrap_err(),
            UsageError::MissingCacheFields
        );
    }

    #[test]
    fn auto_detection_prefers_deepseek_fields_when_present() {
        let body = r#"{"usage":{"prompt_tokens":100,"prompt_cache_hit_tokens":80,"prompt_cache_miss_tokens":20}}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::DeepSeek);
        assert_eq!(u.hit_tokens, 80);
    }

    #[test]
    fn anthropic_response_parses_with_creation_tokens_billed_as_misses() {
        let body = r#"{"id":"msg_01","usage":{"input_tokens":125,"cache_creation_input_tokens":2091,"cache_read_input_tokens":1209,"output_tokens":503}}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::Anthropic);
        assert_eq!(u.prompt_tokens, Some(125 + 2091 + 1209));
        assert_eq!(u.hit_tokens, 1209);
        assert_eq!(u.miss_tokens, 125 + 2091);
        assert_eq!(u.completion_tokens, Some(503));
        assert!((u.hit_rate() - 1209.0 / 3425.0).abs() < 1e-6);
    }

    #[test]
    fn anthropic_bare_usage_object_is_accepted_identically() {
        let body = r#"{"input_tokens":100,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":7}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::Anthropic);
        assert_eq!(u.prompt_tokens, Some(100));
        assert_eq!(u.hit_tokens, 0);
        assert_eq!(u.miss_tokens, 100);
        assert_eq!(u.hit_rate(), 0.0);
    }

    #[test]
    fn anthropic_one_sided_cache_field_is_incomplete() {
        let read_only = r#"{"usage":{"input_tokens":10,"cache_read_input_tokens":5}}"#;
        assert_eq!(
            parse_anthropic_usage(read_only).unwrap_err(),
            UsageError::MissingCacheFields
        );
        let creation_only = r#"{"usage":{"input_tokens":10,"cache_creation_input_tokens":5}}"#;
        assert_eq!(
            parse_anthropic_usage(creation_only).unwrap_err(),
            UsageError::MissingCacheFields
        );
    }

    #[test]
    fn anthropic_without_uncached_input_tokens_is_incomplete() {
        let body =
            r#"{"usage":{"cache_creation_input_tokens":2091,"cache_read_input_tokens":1209}}"#;
        assert_eq!(
            parse_anthropic_usage(body).unwrap_err(),
            UsageError::MissingCacheFields
        );
    }

    #[test]
    fn auto_detection_recognizes_anthropic_before_the_openai_fallback() {
        // Top-level cache fields with no `prompt_tokens` anywhere: the OpenAI
        // normalized parser requires `prompt_tokens` + nested details, so
        // only the Anthropic branch can claim this body.
        let body = r#"{"usage":{"input_tokens":125,"cache_creation_input_tokens":0,"cache_read_input_tokens":40,"output_tokens":9}}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::Anthropic);
        assert_eq!(u.hit_tokens, 40);
    }

    #[test]
    fn openai_nested_cache_read_is_still_the_openai_dialect() {
        // The same field name nested inside prompt_tokens_details is the
        // normalized gateway shape, not Anthropic: dispatch must not be
        // fooled by field-name equality across levels.
        let body = r#"{"usage":{"prompt_tokens":10,"prompt_tokens_details":{"cache_read_input_tokens":5}}}"#;
        let (u, fmt) = parse_usage_auto(body).unwrap();
        assert_eq!(fmt, UsageFormat::OpenAiNormalized);
        assert_eq!(u.hit_tokens, 5);
    }
}
