//! physis-config — the five runtime knobs, single source of truth.
//!
//! Replaces the three-copy drift PH-024 (IMP) fixed for physis-pro. Only the
//! knobs physis-next actually tunes live here; providers/commands stay in the
//! federation registry (`physis-registry`) and are displayed read-only by the
//! HUD Settings surface. Env override: `PHYSIS_CFG_<KEY>` (upper snake).
//!
//! Also owns the [`env::Env`] provider, so the rest of the workspace takes the
//! environment as a dependency instead of reading process-global state.

pub mod domains;
pub mod env;

use serde::{Deserialize, Serialize};

use env::{system, Env};

/// Row kind for the typed settings edit pipeline (WO-1).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Num,
    Str,
    Float,
    Bool,
}

impl std::fmt::Display for RowKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowKind::Num => write!(f, "Num"),
            RowKind::Str => write!(f, "Str"),
            RowKind::Float => write!(f, "Float"),
            RowKind::Bool => write!(f, "Bool"),
        }
    }
}

// --- serde default functions (single source of truth; matches Default impl) ---

fn default_query_limit() -> usize {
    20
}
fn default_ctx_budget() -> usize {
    800
}
fn default_diff_depth() -> usize {
    1
}
fn default_history_limit() -> usize {
    10
}
fn default_embed_dim() -> usize {
    384
}
fn default_sys1_backend() -> String {
    "deterministic".into()
}
fn default_sys1_model() -> String {
    String::new()
}
fn default_sys1_device() -> String {
    "cpu".into()
}
fn default_sys1_quant() -> String {
    "int8".into()
}
fn default_sys1_accept() -> f32 {
    0.90
}
fn default_sys1_escalate() -> f32 {
    0.60
}
fn default_compiled_min_rate() -> f64 {
    0.8
}
fn default_compiled_min_replays() -> u64 {
    2
}
fn default_lang_backend() -> String {
    "deterministic".into()
}
fn default_escalation() -> bool {
    true
}
fn default_escalation_remote() -> bool {
    false
}
fn default_model_path() -> String {
    String::new()
}
fn default_ollama_url() -> String {
    "http://127.0.0.1:11434".into()
}
fn default_llm_model() -> String {
    String::new()
}
fn default_sys1_trace_log() -> bool {
    false
}

/// Allowed (enum-ish) values for string fields, enforced by `set()`/`apply_env()`.
/// Empty list => free-form string (accepted verbatim).
pub fn allowed_values(key: &str) -> &'static [&'static str] {
    match key {
        "sys1_backend" => &["deterministic", "embedding", "causal"],
        "sys1_device" => &["cpu", "cuda", "auto"],
        "sys1_quant" => &["int8", "q4", "f32"],
        "lang_backend" => &["deterministic", "tiny", "large", "remote"],
        _ => &[],
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct RuntimeConfig {
    pub query_limit: usize,
    pub ctx_budget: usize,
    pub diff_depth: usize,
    pub history_limit: usize,
    pub embed_dim: usize,
    #[serde(default = "default_sys1_backend")]
    pub sys1_backend: String,
    #[serde(default = "default_sys1_model")]
    pub sys1_model: String,
    #[serde(default = "default_sys1_device")]
    pub sys1_device: String,
    #[serde(default = "default_sys1_quant")]
    pub sys1_quant: String,
    #[serde(default = "default_sys1_accept")]
    pub sys1_accept: f32,
    #[serde(default = "default_sys1_escalate")]
    pub sys1_escalate: f32,
    /// Minimum success rate for a compiled rule to be eligible for replay.
    #[serde(default = "default_compiled_min_rate")]
    pub compiled_min_rate: f64,
    /// Minimum replays before a compiled rule can fire (avoids cold-start).
    #[serde(default = "default_compiled_min_replays")]
    pub compiled_min_replays: u64,
    #[serde(default = "default_lang_backend")]
    pub lang_backend: String,
    #[serde(default = "default_escalation")]
    pub escalation: bool,
    #[serde(default = "default_escalation_remote")]
    pub escalation_remote: bool,
    #[serde(default = "default_model_path")]
    pub model_path: String,
    /// Ollama/LLM server URL (default: http://127.0.0.1:11434).
    #[serde(default = "default_ollama_url")]
    pub ollama_url: String,
    /// LLM model name (e.g. lfm3-omni-2b).
    #[serde(default = "default_llm_model")]
    pub llm_model: String,
    #[serde(default = "default_sys1_trace_log")]
    pub sys1_trace_log: bool,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            query_limit: default_query_limit(),
            ctx_budget: default_ctx_budget(),
            diff_depth: default_diff_depth(),
            history_limit: default_history_limit(),
            embed_dim: default_embed_dim(),
            sys1_backend: default_sys1_backend(),
            sys1_model: default_sys1_model(),
            sys1_device: default_sys1_device(),
            sys1_quant: default_sys1_quant(),
            sys1_accept: default_sys1_accept(),
            sys1_escalate: default_sys1_escalate(),
            compiled_min_rate: default_compiled_min_rate(),
            compiled_min_replays: default_compiled_min_replays(),
            lang_backend: default_lang_backend(),
            escalation: default_escalation(),
            escalation_remote: default_escalation_remote(),
            model_path: default_model_path(),
            ollama_url: default_ollama_url(),
            llm_model: default_llm_model(),
            sys1_trace_log: default_sys1_trace_log(),
        }
    }
}

impl RuntimeConfig {
    /// Defaults merged with an on-disk JSON document, then env overrides.
    pub fn load(path: Option<&std::path::Path>) -> Self {
        let mut cfg = RuntimeConfig::default();
        if let Some(p) = path {
            if let Ok(s) = std::fs::read_to_string(p) {
                if let Ok(partial) = serde_json::from_str::<RuntimeConfig>(&s) {
                    cfg.merge(&partial);
                }
            }
        }
        cfg.apply_env();
        cfg
    }

    fn merge(&mut self, other: &RuntimeConfig) {
        if other.query_limit != 0 {
            self.query_limit = other.query_limit;
        }
        if other.ctx_budget != 0 {
            self.ctx_budget = other.ctx_budget;
        }
        if other.diff_depth != 0 {
            self.diff_depth = other.diff_depth;
        }
        if other.history_limit != 0 {
            self.history_limit = other.history_limit;
        }
        if other.embed_dim != 0 {
            self.embed_dim = other.embed_dim;
        }
        if !other.sys1_backend.is_empty() {
            self.sys1_backend = other.sys1_backend.clone();
        }
        if !other.sys1_model.is_empty() {
            self.sys1_model = other.sys1_model.clone();
        }
        if !other.sys1_device.is_empty() {
            self.sys1_device = other.sys1_device.clone();
        }
        if !other.sys1_quant.is_empty() {
            self.sys1_quant = other.sys1_quant.clone();
        }
        self.sys1_accept = other.sys1_accept;
        self.sys1_escalate = other.sys1_escalate;
        // Promotion gate: always apply. Serde fills absent keys in the partial
        // document with the defaults, so a JSON file that omits these keys
        // re-applies the defaults and a present 0.0 rate / 0 replays is kept
        // as a deliberate value rather than treated as "unset".
        self.compiled_min_rate = other.compiled_min_rate;
        self.compiled_min_replays = other.compiled_min_replays;
        if !other.lang_backend.is_empty() {
            self.lang_backend = other.lang_backend.clone();
        }
        self.escalation = other.escalation;
        self.escalation_remote = other.escalation_remote;
        self.sys1_trace_log = other.sys1_trace_log;
        if !other.model_path.is_empty() {
            self.model_path = other.model_path.clone();
        }
    }

    fn apply_env(&mut self) {
        if let Some(v) = env_val("PHYSIS_CFG_QUERY_LIMIT") {
            self.query_limit = v;
        }
        if let Some(v) = env_val("PHYSIS_CFG_CTX_BUDGET") {
            self.ctx_budget = v;
        }
        if let Some(v) = env_val("PHYSIS_CFG_DIFF_DEPTH") {
            self.diff_depth = v;
        }
        if let Some(v) = env_val("PHYSIS_CFG_HISTORY_LIMIT") {
            self.history_limit = v;
        }
        if let Some(v) = env_val("PHYSIS_CFG_EMBED_DIM") {
            self.embed_dim = v;
        }
        for key in INTELLIGENCE_ENV_KEYS {
            let env_var = format!("PHYSIS_CFG_{}", key.to_uppercase());
            if let Some(v) = system().get(&env_var) {
                let _ = self.set(key, &v);
            }
        }
    }

    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let s = serde_json::to_string_pretty(self)?;
        std::fs::write(path, s)?;
        Ok(())
    }

    /// Canonical config file for a workspace root: `<root>/.physis/config.json`.
    pub fn path_for(root: &std::path::Path) -> std::path::PathBuf {
        root.join(".physis").join("config.json")
    }

    /// Set one knob by key name; returns Err with a message for invalid values.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "query_limit" => self.query_limit = parse_num(value)?,
            "ctx_budget" => self.ctx_budget = parse_num(value)?,
            "diff_depth" => self.diff_depth = parse_num(value)?,
            "history_limit" => self.history_limit = parse_num(value)?,
            "embed_dim" => self.embed_dim = parse_num(value)?,
            "sys1_backend" => self.sys1_backend = validate_str(value, key)?,
            "sys1_model" => self.sys1_model = value.to_string(),
            "sys1_device" => self.sys1_device = validate_str(value, key)?,
            "sys1_quant" => self.sys1_quant = validate_str(value, key)?,
            "sys1_accept" => self.sys1_accept = parse_float(value)?,
            "sys1_escalate" => self.sys1_escalate = parse_float(value)?,
            "compiled_min_rate" => {
                let rate = value
                    .parse::<f64>()
                    .map_err(|_| format!("`{value}` is not a number"))?;
                if !rate.is_finite() {
                    return Err(format!("`{value}` is not a finite number"));
                }
                self.compiled_min_rate = rate.clamp(0.0, 1.0)
            }
            "compiled_min_replays" => {
                self.compiled_min_replays = value
                    .parse::<u64>()
                    .map_err(|_| format!("`{value}` is not a number"))?
            }
            "lang_backend" => self.lang_backend = validate_str(value, key)?,
            "escalation" => self.escalation = parse_bool(value)?,
            "escalation_remote" => self.escalation_remote = parse_bool(value)?,
            "model_path" => self.model_path = value.to_string(),
            "ollama_url" => self.ollama_url = value.to_string(),
            "llm_model" => self.llm_model = value.to_string(),
            "sys1_trace_log" => self.sys1_trace_log = parse_bool(value)?,
            _ => return Err(format!("unknown key: {key}")),
        }
        Ok(())
    }

    /// Save only keys that differ from `baseline`, merging into the existing
    /// document so a save cannot freeze today's defaults into the user's file.
    /// Returns the keys written (stable order); writes nothing when clean.
    pub fn save_dirty(
        &self,
        path: &std::path::Path,
        baseline: &RuntimeConfig,
    ) -> anyhow::Result<Vec<&'static str>> {
        let mut doc: serde_json::Map<String, serde_json::Value> =
            match std::fs::read_to_string(path) {
                Ok(s) => serde_json::from_str(&s)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
                Err(e) => return Err(e.into()),
            };
        let base = baseline.rows();
        let serialized = serde_json::to_value(self)?;
        let mut changed = Vec::new();
        for (i, (key, _kind, value, _env)) in self.rows().into_iter().enumerate() {
            if value != base[i].2 {
                let json_val = serialized
                    .get(key)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("missing serialized config key: {key}"))?;
                doc.insert(key.to_string(), json_val);
                changed.push(key);
            }
        }
        if changed.is_empty() {
            return Ok(changed);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&doc)?)?;
        Ok(changed)
    }

    /// One row per knob: (key, kind, value, env var name). Stable order.
    pub fn rows(&self) -> Vec<(&'static str, RowKind, String, &'static str)> {
        vec![
            (
                "query_limit",
                RowKind::Num,
                self.query_limit.to_string(),
                "PHYSIS_CFG_QUERY_LIMIT",
            ),
            (
                "ctx_budget",
                RowKind::Num,
                self.ctx_budget.to_string(),
                "PHYSIS_CFG_CTX_BUDGET",
            ),
            (
                "diff_depth",
                RowKind::Num,
                self.diff_depth.to_string(),
                "PHYSIS_CFG_DIFF_DEPTH",
            ),
            (
                "history_limit",
                RowKind::Num,
                self.history_limit.to_string(),
                "PHYSIS_CFG_HISTORY_LIMIT",
            ),
            (
                "embed_dim",
                RowKind::Num,
                self.embed_dim.to_string(),
                "PHYSIS_CFG_EMBED_DIM",
            ),
            (
                "sys1_backend",
                RowKind::Str,
                self.sys1_backend.clone(),
                "PHYSIS_CFG_SYS1_BACKEND",
            ),
            (
                "sys1_model",
                RowKind::Str,
                self.sys1_model.clone(),
                "PHYSIS_CFG_SYS1_MODEL",
            ),
            (
                "sys1_device",
                RowKind::Str,
                self.sys1_device.clone(),
                "PHYSIS_CFG_SYS1_DEVICE",
            ),
            (
                "sys1_quant",
                RowKind::Str,
                self.sys1_quant.clone(),
                "PHYSIS_CFG_SYS1_QUANT",
            ),
            (
                "sys1_accept",
                RowKind::Float,
                self.sys1_accept.to_string(),
                "PHYSIS_CFG_SYS1_ACCEPT",
            ),
            (
                "sys1_escalate",
                RowKind::Float,
                self.sys1_escalate.to_string(),
                "PHYSIS_CFG_SYS1_ESCALATE",
            ),
            (
                "compiled_min_rate",
                RowKind::Float,
                self.compiled_min_rate.to_string(),
                "PHYSIS_CFG_COMPILED_MIN_RATE",
            ),
            (
                "compiled_min_replays",
                RowKind::Num,
                self.compiled_min_replays.to_string(),
                "PHYSIS_CFG_COMPILED_MIN_REPLAYS",
            ),
            (
                "lang_backend",
                RowKind::Str,
                self.lang_backend.clone(),
                "PHYSIS_CFG_LANG_BACKEND",
            ),
            (
                "escalation",
                RowKind::Bool,
                self.escalation.to_string(),
                "PHYSIS_CFG_ESCALATION",
            ),
            (
                "escalation_remote",
                RowKind::Bool,
                self.escalation_remote.to_string(),
                "PHYSIS_CFG_ESCALATION_REMOTE",
            ),
            (
                "model_path",
                RowKind::Str,
                self.model_path.clone(),
                "PHYSIS_CFG_MODEL_PATH",
            ),
            (
                "ollama_url",
                RowKind::Str,
                self.ollama_url.clone(),
                "PHYSIS_CFG_OLLAMA_URL",
            ),
            (
                "llm_model",
                RowKind::Str,
                self.llm_model.clone(),
                "PHYSIS_CFG_LLM_MODEL",
            ),
            (
                "sys1_trace_log",
                RowKind::Bool,
                self.sys1_trace_log.to_string(),
                "PHYSIS_CFG_SYS1_TRACE_LOG",
            ),
        ]
    }
}

const INTELLIGENCE_ENV_KEYS: [&str; 15] = [
    "sys1_backend",
    "sys1_model",
    "sys1_device",
    "sys1_quant",
    "sys1_accept",
    "sys1_escalate",
    "compiled_min_rate",
    "compiled_min_replays",
    "lang_backend",
    "escalation",
    "escalation_remote",
    "model_path",
    "ollama_url",
    "llm_model",
    "sys1_trace_log",
];

fn env_val(name: &str) -> Option<usize> {
    system()
        .get(name)
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v != 0)
}

fn parse_num(s: &str) -> Result<usize, String> {
    s.parse::<usize>()
        .map_err(|_| format!("`{s}` is not a number"))
}

fn parse_float(s: &str) -> Result<f32, String> {
    let v: f32 = s.parse().map_err(|_| format!("`{s}` is not a number"))?;
    if !v.is_finite() {
        return Err(format!("`{s}` is not a finite number"));
    }
    Ok(v.clamp(0.0, 1.0))
}

fn parse_bool(s: &str) -> Result<bool, String> {
    match s {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("`{s}` is not a bool (expected true/false/0/1)")),
    }
}

fn validate_str(s: &str, key: &str) -> Result<String, String> {
    let allowed = allowed_values(key);
    if allowed.is_empty() || allowed.contains(&s) {
        Ok(s.to_string())
    } else {
        Err(format!(
            "`{s}` is not a valid {key} (allowed: {})",
            allowed.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    fn clear_env() {
        for k in [
            "PHYSIS_CFG_QUERY_LIMIT",
            "PHYSIS_CFG_CTX_BUDGET",
            "PHYSIS_CFG_DIFF_DEPTH",
            "PHYSIS_CFG_HISTORY_LIMIT",
            "PHYSIS_CFG_EMBED_DIM",
            "PHYSIS_CFG_SYS1_BACKEND",
            "PHYSIS_CFG_SYS1_MODEL",
            "PHYSIS_CFG_SYS1_DEVICE",
            "PHYSIS_CFG_SYS1_QUANT",
            "PHYSIS_CFG_SYS1_ACCEPT",
            "PHYSIS_CFG_SYS1_ESCALATE",
            "PHYSIS_CFG_LANG_BACKEND",
            "PHYSIS_CFG_ESCALATION",
            "PHYSIS_CFG_ESCALATION_REMOTE",
            "PHYSIS_CFG_MODEL_PATH",
            "PHYSIS_CFG_SYS1_TRACE_LOG",
            "PHYSIS_CFG_COMPILED_MIN_RATE",
            "PHYSIS_CFG_COMPILED_MIN_REPLAYS",
        ] {
            std::env::remove_var(k);
        }
    }

    /// Env vars are process-global: the tests below mutate them, so they
    /// share one lock. (Flaked in full-suite parallel runs before this.)
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // Single test fn so the env-var phases run sequentially in one thread —
    // env vars are process-global and the two checks mutate different knobs;
    // splitting into parallel `#[test]`s races (PHYSIS_CFG_QUERY_LIMIT set in
    // one leaks into the other's load(None)). clear_env at every phase boundary
    // bounds each assertion to a known env state.
    #[test]
    fn config_defaults_env_and_merge() {
        let _g = ENV_LOCK.lock().unwrap();
        // Phase 1: defaults + env override.
        clear_env();
        std::env::set_var("PHYSIS_CFG_QUERY_LIMIT", "5");
        let cfg = RuntimeConfig::load(None);
        assert_eq!(cfg.query_limit, 5);
        assert_eq!(cfg.embed_dim, 384); // untouched default
                                        // Deliberate: recognised-key count grew by 2 when compiled_min_rate /
                                        // compiled_min_replays became reachable via rows()/set()/env (L12),
                                        // and by 2 again when the GUI's settings tab exposed `ollama_url` and
                                        // `llm_model` (d6299f73e) — that commit added the rows but left this
                                        // pin at 18, which is why the suite was red.
        assert_eq!(cfg.rows().len(), 20);
        clear_env();

        // Phase 2: partial JSON merge + env override on a different knob.
        let f = NamedTempFile::new().unwrap();
        std::fs::write(f.path(), r#"{"query_limit":7}"#).unwrap();
        std::env::set_var("PHYSIS_CFG_DIFF_DEPTH", "3");
        let cfg = RuntimeConfig::load(Some(f.path()));
        assert_eq!(cfg.query_limit, 7); // JSON wins over default 5
        assert_eq!(cfg.diff_depth, 3); // env override
        assert_eq!(cfg.ctx_budget, 800); // untouched default
        clear_env();
    }

    #[test]
    fn old_config_with_only_usize_keys_loads_defaults() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let dir = tempfile::tempdir().unwrap();
        let path = RuntimeConfig::path_for(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"query_limit":7,"ctx_budget":100}"#).unwrap();
        let cfg = RuntimeConfig::load(Some(&path));
        assert_eq!(cfg.query_limit, 7);
        assert_eq!(cfg.ctx_budget, 100);
        assert_eq!(cfg.diff_depth, 1); // untouched default
        assert_eq!(cfg.sys1_backend, "deterministic");
        assert_eq!(cfg.sys1_model, "");
        assert_eq!(cfg.sys1_device, "cpu");
        assert_eq!(cfg.sys1_quant, "int8");
        assert!((cfg.sys1_accept - 0.90).abs() < 1e-6);
        assert!((cfg.sys1_escalate - 0.60).abs() < 1e-6);
        assert!((cfg.compiled_min_rate - 0.8).abs() < 1e-6);
        assert_eq!(cfg.compiled_min_replays, 2);
        assert_eq!(cfg.lang_backend, "deterministic");
        assert!(cfg.escalation);
        assert!(!cfg.escalation_remote);
        assert_eq!(cfg.model_path, "");
        assert!(!cfg.sys1_trace_log);
        // 5 existing keys first, all Num
        // Deliberate: +2 rows for the compiled promotion gate (L12), +2 for
        // the GUI settings tab's `ollama_url` / `llm_model` (d6299f73e).
        assert_eq!(cfg.rows().len(), 20);
        for i in 0..5 {
            assert_eq!(cfg.rows()[i].1, RowKind::Num);
        }
    }

    #[test]
    fn set_num_round_trip() {
        let mut cfg = RuntimeConfig::default();
        assert!(cfg.set("query_limit", "42").is_ok());
        assert_eq!(cfg.query_limit, 42);
        // invalid input rejected, no mutation
        assert!(cfg.set("query_limit", "not_a_number").is_err());
        assert_eq!(cfg.query_limit, 42);
    }

    #[test]
    fn set_float_round_trip_and_clamp() {
        let mut cfg = RuntimeConfig::default();
        assert!(cfg.set("sys1_accept", "0.5").is_ok());
        assert!((cfg.sys1_accept - 0.5).abs() < 1e-6);
        // out of range clamps to 1.0
        assert!(cfg.set("sys1_accept", "1.5").is_ok());
        assert!((cfg.sys1_accept - 1.0).abs() < 1e-6);
        // out of range clamps to 0.0
        assert!(cfg.set("sys1_escalate", "-0.5").is_ok());
        assert!((cfg.sys1_escalate - 0.0).abs() < 1e-6);
        // non-numeric rejected, no mutation
        assert!(cfg.set("sys1_accept", "abc").is_err());
        assert!((cfg.sys1_accept - 1.0).abs() < 1e-6);
    }

    #[test]
    fn set_bool_round_trip() {
        let mut cfg = RuntimeConfig::default();
        assert!(cfg.set("escalation", "false").is_ok());
        assert!(!cfg.escalation);
        assert!(cfg.set("escalation", "0").is_ok());
        assert!(!cfg.escalation);
        assert!(cfg.set("escalation", "1").is_ok());
        assert!(cfg.escalation);
        assert!(cfg.set("escalation", "true").is_ok());
        assert!(cfg.escalation);
        // invalid input rejected, no mutation
        assert!(cfg.set("escalation", "maybe").is_err());
        assert!(cfg.escalation);
    }

    #[test]
    fn set_str_round_trip() {
        let mut cfg = RuntimeConfig::default();
        // free-form string
        assert!(cfg.set("sys1_model", "gpt-4").is_ok());
        assert_eq!(cfg.sys1_model, "gpt-4");
        // enum-ish string accepted
        assert!(cfg.set("sys1_backend", "embedding").is_ok());
        assert_eq!(cfg.sys1_backend, "embedding");
        // invalid enum value rejected, no mutation
        assert!(cfg.set("sys1_backend", "typos").is_err());
        assert_eq!(cfg.sys1_backend, "embedding");
    }

    #[test]
    fn set_rejects_unknown_keys() {
        let mut cfg = RuntimeConfig::default();
        assert!(cfg.set("nonsense", "1").is_err());
    }

    #[test]
    fn save_dirty_writes_only_changed_keys() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let dir = tempfile::tempdir().unwrap();
        let path = RuntimeConfig::path_for(dir.path());
        assert_eq!(path, dir.path().join(".physis").join("config.json"));

        // Baseline from disk (absent -> defaults).
        let baseline = RuntimeConfig::load(Some(&path));
        let mut draft = baseline.clone();
        draft.set("ctx_budget", "1234").unwrap();
        let written = draft.save_dirty(&path, &baseline).unwrap();
        assert_eq!(written, vec!["ctx_budget"]);
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk["ctx_budget"], 1234);
        assert!(
            on_disk.get("query_limit").is_none(),
            "unchanged keys must not be frozen into the file: {on_disk}"
        );

        // Reload sees the change; a clean save writes nothing new.
        let reloaded = RuntimeConfig::load(Some(&path));
        assert_eq!(reloaded.ctx_budget, 1234);
        let again = reloaded.save_dirty(&path, &reloaded).unwrap();
        assert!(again.is_empty(), "clean config must write nothing");

        // Merge preserves unrelated keys already in the document.
        let mut edited = reloaded.clone();
        edited.set("query_limit", "9").unwrap();
        edited.save_dirty(&path, &reloaded).unwrap();
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk["query_limit"], 9);
        assert_eq!(
            on_disk["ctx_budget"], 1234,
            "existing key must survive the merge"
        );
    }

    #[test]
    fn save_dirty_refuses_invalid_existing_config_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let baseline = RuntimeConfig::default();
        let mut edited = baseline.clone();
        edited.set("ctx_budget", "1234").unwrap();
        for original in ["{invalid config", "[]"] {
            std::fs::write(&path, original).unwrap();
            assert!(edited.save_dirty(&path, &baseline).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[test]
    fn save_dirty_preserves_unknown_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"other_feature":{"enabled":true}}"#).unwrap();
        let baseline = RuntimeConfig::default();
        let mut edited = baseline.clone();
        edited.set("ctx_budget", "1234").unwrap();
        edited.save_dirty(&path, &baseline).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(doc["other_feature"]["enabled"], true);
        assert_eq!(doc["ctx_budget"], 1234);
    }

    #[test]
    fn save_dirty_preserves_f64_setting_precision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let baseline = RuntimeConfig::default();
        let mut edited = baseline.clone();
        edited.set("compiled_min_rate", "0.123456789123").unwrap();
        edited.save_dirty(&path, &baseline).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            doc["compiled_min_rate"].as_f64(),
            Some(edited.compiled_min_rate)
        );
    }

    #[test]
    fn zero_system_one_thresholds_survive_save_and_reload() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let dir = tempfile::tempdir().unwrap();
        let path = RuntimeConfig::path_for(dir.path());
        let baseline = RuntimeConfig::default();
        let mut edited = baseline.clone();
        edited.set("sys1_accept", "0").unwrap();
        edited.set("sys1_escalate", "0").unwrap();
        edited.save_dirty(&path, &baseline).unwrap();
        let loaded = RuntimeConfig::load(Some(&path));
        assert_eq!(loaded.sys1_accept, 0.0);
        assert_eq!(loaded.sys1_escalate, 0.0);
    }

    #[test]
    fn non_finite_thresholds_are_rejected_without_changing_config() {
        let mut cfg = RuntimeConfig::default();
        let original = cfg.clone();
        for key in ["sys1_accept", "sys1_escalate", "compiled_min_rate"] {
            for value in ["NaN", "inf", "-inf"] {
                assert!(cfg.set(key, value).is_err(), "{key} accepted {value}");
                assert_eq!(cfg, original);
            }
        }
    }

    /// Config-file path: a JSON document setting the promotion gate must
    /// change the effective value. Fails on baseline (merge omits the key).
    #[test]
    fn compiled_min_replays_from_config_file_applies() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let f = NamedTempFile::new().unwrap();
        std::fs::write(f.path(), r#"{"compiled_min_replays":9}"#).unwrap();
        let cfg = RuntimeConfig::load(Some(f.path()));
        assert_eq!(
            cfg.compiled_min_replays, 9,
            "config file path must apply compiled_min_replays"
        );
    }

    /// set() path: `RuntimeConfig::set("compiled_min_replays", …)` must
    /// change the effective value. Fails on baseline (`unknown key`).
    #[test]
    fn compiled_min_replays_from_set_applies() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let mut cfg = RuntimeConfig::default();
        assert_eq!(
            cfg.set("compiled_min_replays", "9"),
            Ok(()),
            "set must accept compiled_min_replays"
        );
        assert_eq!(cfg.compiled_min_replays, 9);
    }

    /// Config-file + set path for the rate knob; 0.0 is a deliberate value
    /// (serde fills absent keys with the default, so always-apply in merge
    /// cannot clobber an omitted key).
    #[test]
    fn compiled_min_rate_from_file_set_and_zero() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let f = NamedTempFile::new().unwrap();
        std::fs::write(f.path(), r#"{"compiled_min_rate":0.5}"#).unwrap();
        let cfg = RuntimeConfig::load(Some(f.path()));
        assert!((cfg.compiled_min_rate - 0.5).abs() < 1e-9);

        let mut cfg2 = RuntimeConfig::default();
        assert_eq!(cfg2.set("compiled_min_rate", "0.5"), Ok(()));
        assert!((cfg2.compiled_min_rate - 0.5).abs() < 1e-9);

        let f0 = NamedTempFile::new().unwrap();
        std::fs::write(f0.path(), r#"{"compiled_min_rate":0.0}"#).unwrap();
        let cfg0 = RuntimeConfig::load(Some(f0.path()));
        assert_eq!(
            cfg0.compiled_min_rate, 0.0,
            "0.0 rate must be a deliberate value, not treated as unset"
        );
    }

    /// Absent keys keep defaults; rows expose the effective values.
    #[test]
    fn compiled_gate_defaults_and_rows_visibility() {
        let _g = ENV_LOCK.lock().unwrap();
        clear_env();
        let f = NamedTempFile::new().unwrap();
        std::fs::write(f.path(), r#"{"query_limit":7}"#).unwrap();
        let cfg = RuntimeConfig::load(Some(f.path()));
        assert_eq!(cfg.compiled_min_replays, 2);
        assert!((cfg.compiled_min_rate - 0.8).abs() < 1e-9);

        let mut cfg2 = RuntimeConfig::default();
        cfg2.set("compiled_min_replays", "9").unwrap();
        cfg2.set("compiled_min_rate", "0.5").unwrap();
        let rows = cfg2.rows();
        assert!(
            rows.iter()
                .any(|(k, _, v, _)| *k == "compiled_min_replays" && v == "9"),
            "rows must expose compiled_min_replays"
        );
        assert!(
            rows.iter()
                .any(|(k, _, v, _)| *k == "compiled_min_rate" && v == "0.5"),
            "rows must expose compiled_min_rate"
        );
        assert!(
            rows.iter()
                .any(|(k, _, _, env)| *k == "compiled_min_replays"
                    && *env == "PHYSIS_CFG_COMPILED_MIN_REPLAYS"),
            "rows must name the env override"
        );
    }
}
