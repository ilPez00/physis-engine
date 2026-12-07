//! Tier-2 local causal logit scorer (feature `causal-local`).
//!
//! `CausalEngine`: a candle LLAMA-class encoder-decoder-free scorer for
//! **SmolLM2-135M**. Weight/tokenizer files are loaded from LOCAL disk only —
//! no network at runtime or build time (Law 19 / offline-first). Missing files
//! degrade: the engine is still constructed but abstains
//! (`DecisionEngine::choose`/`score`/`check` return `Ok(None)`), so the
//! escalation cascade moves to the next Tier instead of erroring the build.
//!
//! ## No generation (Law 21)
//! The public API exposes **only** `choose` / `score` / `check`. There is NO
//! sampling, NO argmax token-continuation, NO text generation. Every candidate
//! is scored by **teacher-forced log-likelihood**: the prompt is forwarded once
//! through the model, then each candidate's tokens are fed back one at a time
//! and the log-softmax of the *true* next token is accumulated. The summed
//! log-probability is average-normalized by token count and soft-maxed across
//! candidates into a ranked distribution. Decisions are selections over
//! provided candidates, never free text.
//!
//! ## Prompt template (Simple-Jev)
//! ```text
//! state: {state.description}
//! question: {criterion}
//! option: {option.semantic_description}
//! ```
//! The candidate's text is the scored continuation (the tokens after
//! `option: `). In `choose`, the `DecisionEngine` contract supplies no
//! `Criterion`, so the `question:` field is filled with a generic task frame
//! ([`CHOOSE_QUESTION`]); `score`/`check` use the criterion/proposition text
//! directly as the scored continuation of the state.
//!
//! ## Model storage convention
//! Place model weights + tokenizer in one of:
//! (a) an explicit directory passed to `CausalEngine::new`, or
//! (b) `~/.local/share/physis/models/smollm2-135m/{config.json,
//!     model.safetensors, tokenizer.json}` (fp32) or `*.gguf` (q4), or
//! (c) the local HuggingFace cache
//!     `~/.cache/huggingface/hub/models--HuggingFaceTB--smollm2-135m/snapshots/<rev>/`.
//!
//! Automatic fetching is OUT OF SCOPE; downloading is a manual, one-time step.
//!
//! ## Quantization (honest labels)
//! `sys1_quant="q4"`   → GGUF Q4_K weights via `quantized_llama` (`quantization="q4"`).
//! `sys1_quant="fp32"` → `.safetensors` mmap'd as fp32 (`quantization="fp32"`).
//! `sys1_quant="int8"` → loaded as fp32 with the honest label `fp32` (candle does
//! not expose a clean INT8 path for this architecture here; recalibrated by WO-8).
//! If the requested format's files are absent the engine degrades (abstains).

#![cfg(feature = "causal-local")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use candle_core::quantized::gguf_file;
use candle_core::{DType, Device, Tensor, D};
use candle_nn::VarBuilder;
use candle_transformers::models::llama::{Cache, Config, Llama, LlamaConfig};
use candle_transformers::models::quantized_llama::ModelWeights;
use tokenizers::Tokenizer;

use crate::causal_math::{avg_logprob, softmax_scores};
use crate::{Capability, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State};

// —————————————————…………………………
// test-only imports (module-level so the live round-trip test can see them,
// mirroring embed.rs)
// —————————…………………………………
#[cfg(test)]
use std::collections::BTreeMap;

// ———————————————————————————————————————————————————————————————————————
// constants
// ———————————————————————————————————————————————————————————————————————

/// Backend id for decisions taken by this scorer (matches DecisionEngine contract).
pub const SMOLLM_ID: &str = "causal:smollm2-135m";
/// SmolLM2-135M parameter count (model card), used as the cost class.
pub const SMOLLM_PARAMS: u64 = 135_000_000;
/// Model sub-directory name under the XDG data dir.
const MODEL_NAME: &str = "smollm2-135m";
/// HF cache repo name (HuggingFaceTB/smollm2-135m).
const HF_REPO: &str = "models--HuggingFaceTB--smollm2-135m";
/// Default softmax temperature (neutral; calibration may lower it).
const DEFAULT_TEMPERATURE: f32 = 1.0;

/// Question substituted for the `question:` field in `choose`, where the
/// `DecisionEngine` contract provides no [`Criterion`.
const CHOOSE_QUESTION: &str = "choose the most relevant option for this state";

/// `CalibrationHead` persisted as `<model dir>/physis-calibration.json`.
const CALIBRATION_FILE: &str = "physis-calibration.json";

// ———————————————————————————————————————————————————————————————————————
// calibration
// ———————————————————————————————————————————————————————————————————————

/// Lightweight calibration head for the causal scorer.
///
/// `temperature` scales the cross-candidate softmax (`1.0` = neutral). `w` is a
/// reserved calibration vector (e.g. future per-criterion offsets) — loaded and
/// saved opaquely, currently unused (empty) by this WO. No training loop lives
/// here; WO-8 writes a file it can tweak.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct CalibrationHead {
    pub temperature: f32,
    pub w: Vec<f32>,
}

impl Default for CalibrationHead {
    fn default() -> Self {
        Self {
            temperature: DEFAULT_TEMPERATURE,
            w: Vec::new(),
        }
    }
}

impl CalibrationHead {
    /// Load from `<dir>/phsys-calibration.json` if present and valid; otherwise
    /// fall back to [`Default`]. Parse failure never fails engine construction.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(CALIBRATION_FILE);
        if path.is_file() {
            if let Ok(text) = fs::read_to_string(&path) {
                if let Ok(head) = serde_json::from_str::<Self>(&text) {
                    return head;
                }
            }
        }
        Self::default()
    }

    /// Persist to `<dir>/phsys-calibration.json` (pretty-printed).
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(CALIBRATION_FILE);
        let text = serde_json::to_string_pretty(self).context("serialize calibration head")?;
        fs::write(path, text).context("write calibration head")
    }
}

// ———————————————————————————————————————————————————————————————————————
// backend state
// ———————————————————————————————————————————————————————————————————————

/// Fp32 `.safetensors` backend: `Llama` + the internal `Config` needed to build a
/// per-candidate [`Cache`] (the model is `&self`; the cache is thread-local to a
/// single `choose` call and recreated per candidate).
struct Fp32State {
    model: Llama,
    config: Config,
    device: Device,
    tokenizer: Tokenizer,
}

/// GGUF Q4_K quantized backend. `ModelWeights` owns its internal kv-cache, so it
/// is driven with `&mut self` under the engine's `Mutex`.
struct QuantState {
    model: ModelWeights,
    device: Device,
    tokenizer: Tokenizer,
}

enum SmolBackend {
    Fp32(Fp32State),
    Quant(QuantState),
}

// ———————————————————————————————————————————————————————————————————————
// CausalEngine
// ———————————————————————————————————————————————————————————————————————

/// Local SmolLM2-135M causal logit scorer. Constructed infallibly: if model files
/// are absent or fail to load, no backend is held and every `DecisionEngine`
/// method returns `Ok(None)` so the cascade escalates — no network is ever
/// attempted.
pub struct CausalEngine {
    /// Resolved model directory (for diagnostics). `None` if never found.
    pub model_dir: Option<PathBuf>,
    /// Honest label of the loaded weights format: `"fp32"` or `"q4"`.
    pub quantization: String,
    /// Loaded calibration head (temperature + reserved `w`).
    pub calibration: CalibrationHead,
    /// `Mutex` gives `DecisionEngine: &self` interior mutability for the
    /// quantized `&mut ModelWeights` forward path (and the fp32 kv-cache).
    backend: Option<Mutex<SmolBackend>>,
    /// Human-readable reason when `backend` is `None`.
    pub degradation: Option<String>,
}

impl CausalEngine {
    /// Create a causal scorer with default (fp32) quantization.
    pub fn new(model_dir: Option<&Path>) -> Self {
        Self::with_quant(model_dir, "fp32")
    }

    pub fn with_quant(model_dir: Option<&Path>, quantization: &str) -> Self {
        Self::load(model_dir, quantization)
    }

    /// `true` when weights + tokenizer loaded successfully.
    pub fn is_loaded(&self) -> bool {
        self.backend.is_some()
    }

    fn load(model_dir: Option<&Path>, quantization: &str) -> Self {
        match Self::load_backend(model_dir, quantization) {
            Ok((backend, dir, q_label)) => Self {
                model_dir: Some(dir.clone()),
                quantization: q_label,
                calibration: CalibrationHead::load(&dir),
                backend: Some(Mutex::new(backend)),
                degradation: None,
            },
            Err(e) => {
                let dir_text = model_dir
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| default_model_dir().display().to_string());
                Self {
                    model_dir: Some(PathBuf::from(dir_text)),
                    quantization: "fp32".to_string(),
                    calibration: CalibrationHead::default(),
                    backend: None,
                    degradation: Some(e.to_string()),
                }
            }
        }
    }

    /// Resolve dir + load tokenizer, then dispatch to the gguf (q4) or
    /// safetensors (fp32) weight loader.
    fn load_backend(
        model_dir: Option<&Path>,
        quantization: &str,
    ) -> Result<(SmolBackend, PathBuf, String)> {
        let dir = resolve_model_dir(model_dir)?;
        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| anyhow!("load tokenizer.json in {}: {e}", dir.display()))?;
        let device = Device::Cpu;

        if quantization == "q4" {
            // GGUF Q4_K path.
            let gguf = find_gguf(&dir)?;
            let mut file =
                fs::File::open(&gguf).with_context(|| format!("open gguf {}", gguf.display()))?;
            let ct = gguf_file::Content::read(&mut file)
                .with_context(|| format!("read gguf header {}", gguf.display()))?;
            let model = ModelWeights::from_gguf(ct, &mut file, &device)
                .context("construct quantized llama model from gguf")?;
            Ok((
                SmolBackend::Quant(QuantState {
                    model,
                    device,
                    tokenizer,
                }),
                dir,
                "q4".to_string(),
            ))
        } else {
            // fp32 / safetensors path (int8 also lands here: honest label "fp32").
            let cfg_str = fs::read_to_string(dir.join("config.json"))
                .with_context(|| format!("read config.json in {}", dir.display()))?;
            let mut cfg_val: serde_json::Value =
                serde_json::from_str(&cfg_str).context("parse config.json as JSON")?;
            // Tolerate rope_scaling variants SmolLM2 emits that don't match
            // candle's Llama3RopeConfig exactly; default RoPE handling is fine
            // for scoring.
            if let Some(v) = cfg_val.get_mut("rope_scaling") {
                *v = serde_json::Value::Null;
            }
            let llama_cfg: LlamaConfig =
                serde_json::from_value(cfg_val).context("deserialize LlamaConfig")?;
            let config = llama_cfg.into_config(false);

            let safets: Vec<PathBuf> = fs::read_dir(&dir)
                .with_context(|| format!("read model directory {}", dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|ext| ext == "safetensors"))
                .collect();
            if safets.is_empty() {
                anyhow::bail!("no *.safetensors found in {}", dir.display());
            }
            // SAFETY: mmaps trusted local model files only; no network.
            let vb = unsafe { VarBuilder::from_mmaped_safetensors(&safets, DType::F32, &device) }
                .with_context(|| format!("mmap safetensors in {}", dir.display()))?;
            let model = Llama::load(vb, &config).context("load smollm2 llama weights")?;
            Ok((
                SmolBackend::Fp32(Fp32State {
                    model,
                    config,
                    device,
                    tokenizer,
                }),
                dir,
                "fp32".to_string(),
            ))
        }
    }

    /// Score one candidate's text as a continuation of `prompt_prefix` via
    /// teacher-forced log-likelihood, returning the per-token-average log-prob.
    ///
    /// Returns `Ok(-inf)` when the candidate tokenizes to nothing; forward
    /// errors propagate as `Err` (the caller downgrades them to `-inf`).
    fn score_option(&self, prompt_prefix: &str, option: &str) -> f32 {
        let Some(backend) = &self.backend else {
            return f32::NEG_INFINITY;
        };
        let Ok(mut guard) = backend.lock() else {
            return f32::NEG_INFINITY;
        };
        let result = match &mut *guard {
            SmolBackend::Fp32(s) => score_fp32(s, prompt_prefix, option),
            SmolBackend::Quant(q) => score_quant(q, prompt_prefix, option),
        };
        result.unwrap_or(f32::NEG_INFINITY)
    }
}

// ———————————————————————————————————————————————————————————————————————
// scoring primitives
// —————————————————————————————————————————………………………………

/// Teacher-forced log-likelihood of `option` given `prompt_prefix`.
///
/// One forward of the prompt populates the kv-cache (it yields the logits that
/// predict the *first* candidate token); each subsequent candidate token is fed
/// back in at the advancing position to predict the next. The per-token
/// log-softmax of the true token is summed and average-normalized by token count.
fn score_fp32(s: &Fp32State, prompt_prefix: &str, option: &str) -> Result<f32> {
    let ctx = tokenize(&s.tokenizer, prompt_prefix)?;
    let cand = tokenize(&s.tokenizer, option)?;
    if cand.is_empty() {
        return Ok(f32::NEG_INFINITY);
    }
    let mut cache =
        Cache::new(true, DType::F32, &s.config, &s.device).context("allocate smollm2 kv cache")?;
    let mut sum = 0.0f32;
    // Context forward (predicts cand[0]); populates cache with ctx length.
    let ctx_tensor = ids_tensor(&ctx, &s.device)?;
    sum += logp_at(
        &s.model.forward(&ctx_tensor, 0, &mut cache)?,
        cand[0] as usize,
    )?;

    // Teacher-force each remaining candidate token (kv-cache carries the context).
    for (index_pos, j) in (ctx.len()..).zip(1..cand.len()) {
        let one = [cand[j - 1]];
        let tok = Tensor::new(&one[..], &s.device)?.unsqueeze(0)?;
        let logits = s.model.forward(&tok, index_pos, &mut cache)?;
        sum += logp_at(&logits, cand[j] as usize)?;
    }
    Ok(avg_logprob(sum, cand.len()))
}

/// Same as [`score_fp32`] but for the GGUF quantized backend (`&mut model`,
/// cache is internal to `ModelWeights` and resets on `index_pos == 0`).
fn score_quant(q: &mut QuantState, prompt_prefix: &str, option: &str) -> Result<f32> {
    let ctx = tokenize(&q.tokenizer, prompt_prefix)?;
    let cand = tokenize(&q.tokenizer, option)?;
    if cand.is_empty() {
        return Ok(f32::NEG_INFINITY);
    }
    let mut sum = 0.0f32;
    let ctx_tensor = ids_tensor(&ctx, &q.device)?;
    sum += logp_at(&q.model.forward(&ctx_tensor, 0)?, cand[0] as usize)?;

    for (index_pos, j) in (ctx.len()..).zip(1..cand.len()) {
        let one = [cand[j - 1]];
        let tok = Tensor::new(&one[..], &q.device)?.unsqueeze(0)?;
        let logits = q.model.forward(&tok, index_pos)?;
        sum += logp_at(&logits, cand[j] as usize)?;
    }
    Ok(avg_logprob(sum, cand.len()))
}

/// `log_softmax` over the vocab dim of `logits` (shape `(1, 1, vocab)`), then
/// extract the scalar log-probability assigned to `token_id`.
fn logp_at(logits: &Tensor, token_id: usize) -> Result<f32> {
    let logits = logits.to_dtype(DType::F32)?;
    // (1, 1, vocab) → log-softmax over the last axis.
    let lp = candle_nn::ops::log_softmax(&logits, D::Minus1)?;
    // (1,1,vocab) → (1,vocab) → (vocab,) → scalar at token_id.
    let scalar = lp.get(0)?.get(0)?.get(token_id)?;
    Ok(scalar.to_scalar::<f32>()?)
}

/// Tokenize `text` to `i64` ids. `add_special` controls special tokens; for
/// scoring continuations we pass `false` so the option text is raw token ids.
fn tokenize(tokenizer: &Tokenizer, text: &str) -> Result<Vec<i64>> {
    let enc = tokenizer
        .encode(text.to_string(), false)
        .map_err(|e| anyhow!("tokenize failed: {e}"))?;
    Ok(enc.get_ids().iter().map(|&u| u as i64).collect())
}

/// Build a `(1, len)` token-id tensor on `device`.
fn ids_tensor(ids: &[i64], device: &Device) -> Result<Tensor> {
    let t = Tensor::new(ids, device)?;
    Ok(t.unsqueeze(0)?)
}

// —————————————————————————————————————————………………………………
// model resolution (local, offline only)
// —————————————————————————————————…………………………………………

/// True if `dir` holds a usable tokenizer + weights (safetensors OR gguf).
fn has_model_files(dir: &Path) -> bool {
    if !dir.join("tokenizer.json").is_file() {
        return false;
    }
    if dir.join("config.json").is_file() && dir.join("model.safetensors").is_file() {
        return true;
    }
    // any *.gguf?
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|ext| ext == "gguf") {
                return true;
            }
        }
    }
    false
}

/// `HOME`-like directory, used only for XDG/HF-cache fallbacks.
fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Default XDG data directory for smollm2-135m.
fn default_model_dir() -> PathBuf {
    home_dir()
        .join(".local/share/physis/models")
        .join(MODEL_NAME)
}

/// Resolve a model directory in priority order:
/// (a) explicit path, (b) XDG `~/.local/share/physis/models/smollm2-135m`,
/// (c) local HuggingFace cache `models--HuggingFaceTB--smollm2-135m/snapshots/<rev>/`.
/// All lookups are local only — no network.
fn resolve_model_dir(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if has_model_files(p) {
            return Ok(p.to_path_buf());
        }
    }

    let xdg = default_model_dir();
    if has_model_files(&xdg) {
        return Ok(xdg);
    }

    // (c) local HuggingFace cache.
    let hub = home_dir().join(".cache/huggingface/hub");
    if let Some(dir) = discover_hf_cache(&hub) {
        return Ok(dir);
    }

    Err(anyhow!(
        "smollm2-135m model files not found (offline). Expected `tokenizer.json` plus \
         `config.json` + `model.safetensors` (fp32) or a `*.gguf` (q4) in one of:\n  \
         {xdg}\n  (or pass the dir to CausalEngine::new). No network is attempted.",
        xdg = xdg.display()
    ))
}

/// Scan the local HF hub for a complete smollm2 snapshot dir.
fn discover_hf_cache(hub: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(hub).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == HF_REPO || name.ends_with(&format!("--{MODEL_NAME}")) {
            let snapshots = entry.path().join("snapshots");
            if snapshots.is_dir() {
                if let Ok(revisions) = fs::read_dir(&snapshots) {
                    for rev in revisions.flatten() {
                        if has_model_files(&rev.path()) {
                            return Some(rev.path());
                        }
                    }
                }
            }
        }
    }
    None
}

/// Find the single `*.gguf` weight file in `dir` (Q4_K variant).
fn find_gguf(dir: &Path) -> Result<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("read model dir {}", dir.display()))? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "gguf") {
            found.push(entry.path());
        }
    }
    found.sort();
    found
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no *.gguf (q4) file found in {}", dir.display()))
}

// —————————————————————————————————…………………………………………————
// DecisionEngine trait
// —————————————————…………………………………………————

impl DecisionEngine for CausalEngine {
    fn id(&self) -> &'static str {
        SMOLLM_ID
    }

    fn cost_class(&self) -> u8 {
        // 8-bit cost-class sentinel for ~135M params (see §1 contract).
        135
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::Choose, Capability::Score, Capability::Check]
    }

    fn choose(&self, state: &State, options: &[OptionCandidate]) -> Result<Option<Decision>> {
        let start = Instant::now();
        if self.backend.is_none() || options.is_empty() {
            return Ok(None);
        }

        let prompt = format!(
            "state: {}\nquestion: {}\noption: ",
            state.description, CHOOSE_QUESTION
        );

        let scores: Vec<f32> = options
            .iter()
            .map(|o| self.score_option(&prompt, &o.semantic_description))
            .collect();

        // Every candidate failed / had no tokens → abstain so the cascade escalates.
        if scores.iter().all(|s| !s.is_finite()) {
            return Ok(None);
        }

        let probs = softmax_scores(&scores, self.calibration.temperature);
        let (best_idx, &best_p) = probs
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .expect("non-empty options");
        let probabilities = options
            .iter()
            .zip(probs.iter())
            .map(|(o, p)| (o.id.clone(), *p))
            .collect();

        Ok(Some(Decision {
            selected: Some(options[best_idx].id.clone()),
            probabilities,
            confidence: best_p,
            backend: SMOLLM_ID.to_string(),
            latency_ms: start.elapsed().as_millis(),
        }))
    }

    fn score(&self, state: &State, criterion: &Criterion) -> Result<Option<f32>> {
        if self.backend.is_none() {
            return Ok(None);
        }
        let prompt = format!("state: {}\n", state.description);
        let logit = self.score_option(&prompt, &criterion.description);
        // Per-token avg log-prob → likelihood confidence in (0, 1]; -inf → abstain.
        Ok(if logit.is_finite() {
            Some(logit.exp())
        } else {
            None
        })
    }

    fn check(&self, state: &State, proposition: &Proposition) -> Result<Option<f32>> {
        if self.backend.is_none() {
            return Ok(None);
        }
        let prompt = format!("state: {}\n", state.description);
        let logit = self.score_option(&prompt, &proposition.text);
        Ok(if logit.is_finite() {
            Some(logit.exp())
        } else {
            None
        })
    }
}

// —————————————————…………………………………………———— tests
// —————————————————…………………………………………————

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded_causal_engine_abstains() {
        // Point at a directory that does not exist → degraded engine.
        let e = CausalEngine::new(Some(&PathBuf::from("/definitely/does/not/exist/smollm2")));
        assert!(!e.is_loaded());
        assert!(e.degradation.is_some());

        let state = State {
            description: "svc=down".into(),
            refs: vec!["entity:svc".into()],
            metrics: BTreeMap::new(),
        };
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        // DecisionEngine::choose must abstain so the cascade escalates.
        let decision = e
            .choose(&state, &opts)
            .expect("degraded engine must not error, only abstain");
        assert!(decision.is_none(), "degraded engine must return Ok(None)");
        // score/check also abstain.
        assert_eq!(
            e.score(
                &state,
                &Criterion {
                    description: "c".into()
                }
            )
            .unwrap(),
            None
        );
        assert_eq!(
            e.check(&state, &Proposition { text: "p".into() }).unwrap(),
            None
        );
    }

    #[test]
    fn id_cost_class_and_capabilities_contract() {
        let e = CausalEngine::new(Some(&PathBuf::from("/nonexistent")));
        assert_eq!(e.id(), SMOLLM_ID);
        assert_eq!(e.cost_class(), 135);
        assert_eq!(
            e.capabilities(),
            &[Capability::Choose, Capability::Score, Capability::Check]
        );
    }

    #[test]
    fn causal_engine_is_send_sync_for_the_cascade() {
        // `DecisionEngine: Send + Sync` is enforced at the impl site, and the
        // cascade stores engines behind `Arc<dyn DecisionEngine>` (WO-7).
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<CausalEngine>();
    }

    #[test]
    fn score_option_degrades_to_neg_inf_when_unloaded() {
        let e = CausalEngine::new(Some(&PathBuf::from("/nonexistent")));
        // Unloaded backend → every option scores to -inf (abstain path).
        let s = e.score_option("state: x\nquestion: y\noption: ", "restart");
        assert!(
            !s.is_finite(),
            "unloaded engine must score options as non-finite"
        );
    }
}

/// Live round-trip against on-disk `smollm2-135M` weights.
///
/// **MANUAL SETUP (offline — no fetch command, no network):**
///   mkdir -p ~/.local/share/physis/models/smollm2-135m
///   # obtain weights by hand (fp32 OR q4 gguf), then:
///   cp config.json model.safetensors tokenizer.json \
///       ~/.local/share/physis/models/smollm2-135m/
///   # — or, for q4:
///   cp *.gguf tokenizer.json ~/.local/share/physis/models/smollm2-135m/
///
/// Run with: `cargo test -p physis-cognition --features causal-local --lib \
/// causal::live_smollm2_scoring -- --ignored --nocapture`
///
/// Asserts: backend id, NO generation (ranked distribution over provided
/// candidates, never free text), a normalised probability distribution.
#[test]
#[ignore]
fn live_smollm2_scoring() {
    let e = CausalEngine::new(None);
    assert!(
        e.is_loaded(),
        "smollm2-135m model files not found; place them per the doc comment"
    );

    assert_eq!(e.id(), SMOLLM_ID);
    assert_eq!(e.cost_class(), 135);

    let state = State {
        description: "service(k3s)=down".into(),
        refs: vec!["entity:k3s".into()],
        metrics: BTreeMap::new(),
    };
    let opts = vec![
        OptionCandidate {
            id: "restart k3s".into(),
            semantic_description: "restart the k3s service".into(),
            tags: vec![],
        },
        OptionCandidate {
            id: "redeploy k3s".into(),
            semantic_description: "redeploy the k3s control plane".into(),
            tags: vec![],
        },
    ];
    let decision = e
        .choose(&state, &opts)
        .expect("loaded engine must choose without error")
        .expect("a loaded engine must return a decision");

    assert_eq!(decision.backend, SMOLLM_ID);
    assert_eq!(decision.probabilities.len(), opts.len());
    // No generation: probabilities form a ranked distribution, not free text.
    let sum: f32 = decision.probabilities.iter().map(|(_, p)| *p).sum();
    assert!(
        (sum - 1.0).abs() < 1e-4,
        "probabilities must sum to 1.0, got {sum}"
    );
    assert!(decision.confidence > 0.0 && decision.confidence <= 1.0);
    assert!(decision.selected.is_some());
}
