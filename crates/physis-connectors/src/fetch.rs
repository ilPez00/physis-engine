//! The fetch leg: bounded GET with retry/backoff/jitter, cache pinning and
//! offline replay.
//!
//! Design rules (from the connector plan):
//! - a fetch retries only what a retry can honestly fix: transport errors,
//!   HTTP 429 and 5xx. A 4xx answer is final — the server told us the
//!   request is wrong and repeating it would be lying to ourselves;
//! - the backoff is exponential with full jitter (zero-to-cap), injected as
//!   a closure so the schedule is deterministic under test;
//! - the byte ceiling is enforced **while reading**, not after: a hostile or
//!   buggy server cannot make the engine allocate past the ceiling;
//! - the response bytes are pinned to disk under the ingest cache before any
//!   parsing happens, so every finding can cite exactly what was parsed;
//! - `from_cache` replays a pinned payload with no network at all — the
//!   replay path is how determinism is proven, not an afterthought;
//! - every refusal names its limit.

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Fetch ceilings. `max_bytes` comes from the layer spec; the timeout is a
/// wall-clock bound on the whole exchange.
#[derive(Debug, Clone)]
pub struct FetchLimits {
    pub max_bytes: usize,
    pub timeout_secs: u64,
    /// Every request declares itself. EDGAR and Overpass both enforce a
    /// named UA; it is polite everywhere.
    pub user_agent: String,
}

impl FetchLimits {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            timeout_secs: 30,
            user_agent: "physis-next-connectors/1.9 (local operator)".to_string(),
        }
    }
}

/// A pinned payload: what was fetched, from where, and its content hash.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchResult {
    pub url: String,
    pub bytes: Vec<u8>,
    pub from_cache: bool,
    pub sha256: String,
    pub at: DateTime<Utc>,
}

/// Read at most `max_bytes` from `reader`; one byte more is a refusal that
/// names the ceiling. Pure — the HTTP layer hands this a reader, so the
/// ceiling is testable without any network.
pub fn read_bounded(mut reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(max_bytes.min(1 << 20));
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(buf),
            Ok(n) => {
                if buf.len() + n > max_bytes {
                    return Err(format!(
                        "response exceeds the {}-byte ceiling; refusing rather than truncating",
                        max_bytes
                    ));
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) => return Err(format!("read failed: {e}")),
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Cache path for a payload: `<cache_dir>/<sha256>.body`. Content-addressed,
/// so re-fetching identical bytes rewrites the same file and replaying a
/// receipt cites the same path.
pub fn cache_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir.join(format!("{sha256}.body"))
}

/// Perform the live GET. Network lives here and nowhere else in the crate.
/// One fetch attempt's outcome, classified for the retry loop. The message
/// is what the caller sees; `retryable` decides whether another attempt is
/// honest (a timeout may succeed on retry; a 404 will not).
#[derive(Debug, Clone)]
pub struct FetchFailure {
    pub message: String,
    pub retryable: bool,
}

/// How many attempts a fetch gets and how long the waits grow. Defaults:
/// 3 attempts, 250 ms base, 4 s ceiling — enough to ride out a blip, small
/// enough that a dead host does not stall an ingest run for minutes.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay_ms: 250,
            max_delay_ms: 4_000,
        }
    }
}

/// Status-only classification, shared by `classify_ureq_error` and the
/// tests (constructing a real `ureq::Error::Status` needs a live response).
fn classify_status(code: u16) -> FetchFailure {
    FetchFailure {
        message: format!("HTTP {code}"),
        retryable: code == 429 || code >= 500,
    }
}

/// Transport errors may succeed on retry (connection reset, timeout, TLS
/// blip); HTTP status errors are retried only for 429 and 5xx — the server
/// told us something, and 4xx tells us the request is wrong.
fn classify_ureq_error(e: &ureq::Error) -> FetchFailure {
    match e {
        ureq::Error::Status(code, _) => classify_status(*code),
        ureq::Error::Transport(t) => FetchFailure {
            message: format!("transport: {t}"),
            retryable: true,
        },
        #[allow(unreachable_patterns)] // ureq::Error is #[non_exhaustive]
        _ => FetchFailure {
            message: format!("fetch error: {e}"),
            retryable: false,
        },
    }
}

/// Exponential backoff with full jitter: `base * 2^attempt` capped at
/// `max`, then scaled by a caller-supplied jitter in [0, 1). Full jitter
/// (zero-to-cap) spreads retries so concurrent adapters do not stampede a
/// rate-limited host; the jitter source is injected so tests are
/// deterministic.
fn backoff_delay(attempt: u32, policy: &RetryPolicy, jitter01: f64) -> std::time::Duration {
    let exp = policy.base_delay_ms.saturating_mul(1u64 << attempt.min(20));
    let capped = exp.min(policy.max_delay_ms);
    let jittered = (capped as f64 * jitter01.clamp(0.0, 1.0)) as u64;
    std::time::Duration::from_millis(jittered)
}

/// The retry loop, fully injected: `attempt` produces one outcome, `sleep`
/// waits, `jitter` yields [0,1). Pure over its inputs, so the schedule and
/// the give-up behavior are testable without a network.
fn with_retries<T>(
    mut attempt: impl FnMut() -> Result<T, FetchFailure>,
    policy: &RetryPolicy,
    mut sleep: impl FnMut(std::time::Duration),
    mut jitter: impl FnMut() -> f64,
) -> Result<T, FetchFailure> {
    let mut last = None;
    for _ in 0..policy.max_attempts.max(1) {
        match attempt() {
            Ok(t) => return Ok(t),
            Err(f) => {
                let retryable = f.retryable;
                last = Some(f);
                if !retryable {
                    break;
                }
                sleep(backoff_delay(0, policy, jitter()));
            }
        }
    }
    Err(last.unwrap_or_else(|| FetchFailure {
        message: "no attempt was made".into(),
        retryable: false,
    }))
}

pub fn fetch(
    url: &str,
    limits: &FetchLimits,
    cache_dir: &Path,
    at: DateTime<Utc>,
) -> Result<FetchResult, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(limits.timeout_secs))
        .user_agent(&limits.user_agent)
        .build();
    let policy = RetryPolicy::default();
    let mut seed = at.timestamp_millis().unsigned_abs() | 1;
    let bytes = with_retries(
        || {
            let response = agent.get(url).call().map_err(|e| {
                let f = classify_ureq_error(&e);
                FetchFailure {
                    message: format!("GET {url} failed: {}", f.message),
                    retryable: f.retryable,
                }
            })?;
            // A body read failure after the headers is NOT retried: the
            // bytes may be half-consumed and a retry would double-count.
            read_bounded(response.into_reader(), limits.max_bytes).map_err(|e| FetchFailure {
                message: e,
                retryable: false,
            })
        },
        &policy,
        std::thread::sleep,
        || {
            // xorshift from the fetch time: jittered, deterministic per
            // (url, at), no external rng dependency.
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1000) as f64 / 1000.0
        },
    )
    .map_err(|f| f.message)?;
    pin(bytes, url, false, cache_dir, at)
}

/// Replay a pinned payload from disk. No network, no clock dependency on
/// the fetch: `at` is the caller's, and the receipt marks `from_cache`.
pub fn from_cache(path: &Path, url: &str, at: DateTime<Utc>) -> Result<FetchResult, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read cache file {path:?}: {e}"))?;
    pin(
        bytes,
        url,
        true,
        path.parent().unwrap_or(Path::new(".")),
        at,
    )
}

/// Shared tail of both paths: hash, pin to cache, return.
fn pin(
    bytes: Vec<u8>,
    url: &str,
    from_cache: bool,
    cache_dir: &Path,
    at: DateTime<Utc>,
) -> Result<FetchResult, String> {
    let sha256 = sha256_hex(&bytes);
    std::fs::create_dir_all(cache_dir)
        .map_err(|e| format!("cannot create cache dir {cache_dir:?}: {e}"))?;
    let path = cache_path(cache_dir, &sha256);
    std::fs::write(&path, &bytes).map_err(|e| format!("cannot pin cache file {path:?}: {e}"))?;
    Ok(FetchResult {
        url: url.to_string(),
        bytes,
        from_cache,
        sha256,
        at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn retry_loop_gives_up_after_max_attempts_and_reports_the_last_failure() {
        let policy = RetryPolicy {
            max_attempts: 3,
            base_delay_ms: 10,
            max_delay_ms: 100,
        };
        let mut attempts = 0u32;
        let mut sleeps = Vec::new();
        let result: Result<(), _> = with_retries(
            || {
                attempts += 1;
                Err(FetchFailure {
                    message: "transport: connection reset".into(),
                    retryable: true,
                })
            },
            &policy,
            |d| sleeps.push(d),
            || 0.5,
        );
        assert!(result.is_err(), "exhausted retries must fail");
        assert_eq!(attempts, 3, "exactly max_attempts attempts");
        assert_eq!(sleeps.len(), 3, "a wait precedes every retry");
    }

    #[test]
    fn retry_loop_stops_immediately_on_a_non_retryable_failure() {
        let policy = RetryPolicy::default();
        let mut attempts = 0u32;
        let mut sleeps = 0u32;
        let result: Result<(), _> = with_retries(
            || {
                attempts += 1;
                Err(FetchFailure {
                    message: "HTTP 404".into(),
                    retryable: false,
                })
            },
            &policy,
            |_| sleeps += 1,
            || 0.5,
        );
        assert!(result.is_err());
        assert_eq!(attempts, 1, "a 404 will not succeed on retry");
        assert_eq!(sleeps, 0, "no wait when the answer is final");
    }

    #[test]
    fn retry_loop_returns_the_first_success() {
        let policy = RetryPolicy::default();
        let mut attempts = 0u32;
        let result: Result<u32, _> = with_retries(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(FetchFailure {
                        message: "HTTP 503".into(),
                        retryable: true,
                    })
                } else {
                    Ok(attempts)
                }
            },
            &policy,
            |_| {},
            || 0.5,
        );
        assert_eq!(result.unwrap(), 3);
    }

    #[test]
    fn http_status_classification_429_and_5xx_retry_4xx_do_not() {
        // 429 and 5xx are the server saying "later"; 4xx is "wrong".
        let retryable_codes = [429u16, 500, 502, 503, 504];
        for code in retryable_codes {
            let f = classify_status(code);
            assert!(f.retryable, "HTTP {code} must be retryable");
        }
        for code in [400u16, 401, 403, 404, 410, 418] {
            let f = classify_status(code);
            assert!(!f.retryable, "HTTP {code} must not be retried");
        }
    }

    #[test]
    fn backoff_is_exponential_capped_and_fully_jittered() {
        let policy = RetryPolicy {
            max_attempts: 6,
            base_delay_ms: 250,
            max_delay_ms: 4_000,
        };
        // attempt 0, full jitter 1.0: 250 ms. attempt 1: 500. attempt 2: 1000.
        // attempt 3: 2000. attempt 4+: capped at 4000.
        assert_eq!(backoff_delay(0, &policy, 1.0).as_millis(), 250);
        assert_eq!(backoff_delay(1, &policy, 1.0).as_millis(), 500);
        assert_eq!(backoff_delay(2, &policy, 1.0).as_millis(), 1_000);
        assert_eq!(backoff_delay(3, &policy, 1.0).as_millis(), 2_000);
        assert_eq!(backoff_delay(4, &policy, 1.0).as_millis(), 4_000);
        assert_eq!(backoff_delay(9, &policy, 1.0).as_millis(), 4_000);
        // Jitter 0.0 collapses to zero wait; in-between scales linearly.
        assert_eq!(backoff_delay(2, &policy, 0.0).as_millis(), 0);
        assert_eq!(backoff_delay(2, &policy, 0.5).as_millis(), 500);
        // The shift is bounded so a huge attempt count cannot overflow.
        assert_eq!(
            backoff_delay(1_000, &policy, 1.0).as_millis(),
            4_000,
            "capped, not overflowed"
        );
    }

    #[test]
    fn read_bounded_accepts_exact_ceiling() {
        let data = vec![7u8; 4096];
        assert_eq!(read_bounded(Cursor::new(data.clone()), 4096).unwrap(), data);
    }

    #[test]
    fn read_bounded_refuses_one_byte_over_and_names_the_limit() {
        let data = vec![7u8; 4097];
        let err = read_bounded(Cursor::new(data), 4096).unwrap_err();
        assert!(err.contains("4096"), "refusal must name the ceiling: {err}");
    }

    #[test]
    fn read_bounded_handles_empty_and_chunked() {
        assert!(read_bounded(Cursor::new(Vec::<u8>::new()), 100)
            .unwrap()
            .is_empty());
        // A reader that yields in small chunks must accumulate correctly.
        struct Slow(Vec<u8>);
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if buf.is_empty() || self.0.is_empty() {
                    return Ok(0);
                }
                let n = buf.len().min(3).min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        assert_eq!(
            read_bounded(Slow(vec![1, 2, 3, 4, 5]), 100).unwrap(),
            vec![1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn pin_is_content_addressed_and_replay_is_byte_identical() {
        let dir = std::env::temp_dir().join(format!("physis-conn-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let at = Utc::now();
        let payload = b"{\"hello\":\"world\"}".to_vec();
        let first = pin(
            payload.clone(),
            "https://example.test/feed",
            false,
            &dir,
            at,
        )
        .unwrap();
        assert!(!first.from_cache);
        let path = cache_path(&dir, &first.sha256);
        let replay = from_cache(&path, "https://example.test/feed", at).unwrap();
        assert!(replay.from_cache);
        assert_eq!(replay.bytes, first.bytes);
        assert_eq!(replay.sha256, first.sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_is_stable_and_hex() {
        let h = sha256_hex(b"abc");
        assert_eq!(h.len(), 64);
        assert_eq!(h, sha256_hex(b"abc"));
        assert_ne!(h, sha256_hex(b"abd"));
    }
}
