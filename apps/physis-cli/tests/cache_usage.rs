use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn usage(root: &Path, body: &str, extra: &[&str]) -> std::process::Output {
    let file = root.join("response.json");
    std::fs::write(&file, body).unwrap();
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json", "cache-usage"])
        .arg(&file)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn cache_usage_accepts_deepseek_and_normalized_dialects() {
    let dir = tempfile::tempdir().unwrap();

    // DeepSeek's own fields.
    let deepseek = usage(
        dir.path(),
        r#"{"usage":{"prompt_tokens":1000,"prompt_cache_hit_tokens":900,"prompt_cache_miss_tokens":100,"completion_tokens":50}}"#,
        &[],
    );
    assert!(
        deepseek.status.success(),
        "{}",
        String::from_utf8_lossy(&deepseek.stderr)
    );
    let d: Value = serde_json::from_slice(&deepseek.stdout).unwrap();
    assert_eq!(d["hit_tokens"], 900);
    assert_eq!(d["miss_tokens"], 100);
    assert_eq!(d["usage_format"], "deepseek");
    assert!((d["hit_rate"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    assert!(d["cost"]["total_usd"].as_f64().unwrap() > 0.0);

    // The normalized gateway shape: miss is the definitional remainder.
    let normalized = usage(
        dir.path(),
        r#"{"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":900}}}"#,
        &[],
    );
    assert!(
        normalized.status.success(),
        "{}",
        String::from_utf8_lossy(&normalized.stderr)
    );
    let n: Value = serde_json::from_slice(&normalized.stdout).unwrap();
    assert_eq!(n["hit_tokens"], 900);
    assert_eq!(n["miss_tokens"], 100, "prompt - hit");
    assert_eq!(n["usage_format"], "openai_normalized");
}

#[test]
fn cache_usage_refuses_incomplete_telemetry() {
    let dir = tempfile::tempdir().unwrap();

    // hit + miss != prompt is inconsistent, not "close enough".
    let bad = usage(
        dir.path(),
        r#"{"usage":{"prompt_tokens":1000,"prompt_cache_hit_tokens":900,"prompt_cache_miss_tokens":200}}"#,
        &[],
    );
    assert!(!bad.status.success(), "inconsistent telemetry must fail");
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        err.contains("inconsistent usage"),
        "stderr must name the inconsistency, got: {err}"
    );

    // No cache fields at all: missing is not zero.
    let missing = usage(dir.path(), r#"{"usage":{"prompt_tokens":1000}}"#, &[]);
    assert!(!missing.status.success(), "missing cache fields must fail");
}
