//! Tier-1 local embedding backend (feature `embed-local`).
//!
//! `LocalEmbedder`: a candle BERT-class encoder for `bge-small-en-v1.5`
//! (~33M params, 384-d output per the model card). Weight/tokenizer files are
//! loaded from LOCAL disk only — no network at runtime or build time
//! (Law 19 / offline-first). Missing files degrade: the embedder object is
//! still constructed but abstains (`DecisionEngine::choose` returns `Ok(None)`,
//! `Embed::embed` returns an empty vector), so the cascade escalates cleanly to
//! the next Tier instead of erroring the build.
//!
//! `LocalEmbedder` implements **both** traits:
//! - `physis_projection::Embed` (so it can be wrapped in `MemoEmbedder` and run
//!   through `semantic_self_test` — Law 4: reuse, no parallel implementations),
//! - `physis_cognition::DecisionEngine` (so the cascade can pick it).
//!
//! ## Model storage convention
//! Place `model.safetensors`, `config.json`, and `tokenizer.json` in one of:
//! (a) an explicit directory passed to `LocalEmbedder::new`, or
//! (b) `~/.local/share/physis/models/bge-small-en-v1.5`, or
//! (c) the local Hugging Face cache
//!     `~/.cache/huggingface/hub/models--BAAI--bge-small-en-v1.5/snapshots/<rev>/`.
//!
//! Automatic fetching is OUT OF SCOPE (no `physis cognition fetch-model`
//! command); downloading the model is a manual, one-time step for the operator.
//!
//! ## Quantization
//! INT8 is **not** enabled for this architecture in this slice (candle does not
//! offer a clean INT8 path for BERT mean-pooling here). The embedder runs at
//! fp32 and reports `quantization = "fp32"` as an honest label; `sys1_quant` is
//! honored best-effort and recalibrated by WO-8.

#![cfg(feature = "embed-local")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config as BertConfig};
use tokenizers::Tokenizer;

use crate::{Capability, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State};
use physis_config::env::Env;
use physis_projection::{cosine, Embed};

// ———————————————————————————————————————————————————————————————————————
// constants
// ———————————————————————————————————————————————————————————————————————

/// Backend id for decisions taken by this embedder (matches DecisionEngine contract).
pub const BGE_SMALL_ID: &str = "embed:bge-small";

/// bge-small-en-v1.5 output dimension (model card: dim = 384).
pub const BGE_SMALL_DIM: usize = 384;

/// Softmax temperature for cosine-similarity scoring. Fixed at 0.07 — the
/// contrastive training temperature of bge-small-en-v1.5 — and sharpens the
/// per-candidate distribution. WO-8 (calibration) may revisit this.
pub const TEMPERATURE: f32 = 0.07;

/// Model sub-directory name under the XDG data dir.
const MODEL_NAME: &str = "bge-small-en-v1.5";

// ———————————————————————————————————————————————————————————————————————
// pure scoring (testable without weights)
// ———————————————————————————————————————————————————————————————————————

/// Numerically-stable softmax over `cos(state, option)/T` for each candidate.
///
/// Pure: takes pre-computed vectors so the candidate-ranking math is unit
/// tested with a stub embedder and no candle / no weights.
fn softmax_candidates(
    state_vec: &[f32],
    opts: &[(String, Vec<f32>)],
    temperature: f32,
) -> Vec<(String, f32)> {
    if opts.is_empty() {
        return Vec::new();
    }
    let t = temperature.max(1e-6);
    let sims: Vec<f32> = opts.iter().map(|(_, v)| cosine(state_vec, v) / t).collect();
    let max = sims.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = sims.iter().map(|s| (s - max).exp()).collect();
    let sum: f32 = exps.iter().sum::<f32>().max(f32::MIN_POSITIVE);
    opts.iter()
        .zip(exps.iter())
        .map(|((id, _), e)| (id.clone(), e / sum))
        .collect()
}

// ———————————————————————————————————————————————————————————————————————
// LocalEmbedder
// ———————————————————————————————————————————————————————————————————————

struct BertState {
    model: BertModel,
    /// `Mutex` guards the tokenizer so `LocalEmbedder` stays `Send + Sync`
    /// (the `DecisionEngine` trait requires both; `tokenizers::Tokenizer` is
    /// not guaranteed `Sync`). The lock is held only for the microseconds of
    /// a single encode.
    tokenizer: Mutex<Tokenizer>,
    dim: usize,
    device: Device,
    /// Resolved local model directory (for diagnostics).
    model_dir: PathBuf,
}

/// Local BERT embedding backend. Constructed infallibly: if model files are
/// absent or fail to load, `bert` stays `None` (degraded) and every
/// `DecisionEngine` method returns `Ok(None)` so the cascade escalates — no
/// network is ever attempted.
pub struct LocalEmbedder {
    /// Resolved model directory (for diagnostics). `None` if not found.
    pub model_dir: Option<PathBuf>,
    /// Quantization label, honored best-effort. `"fp32"` here (INT8 not enabled
    /// for this architecture in this slice).
    pub quantization: String,
    dim: usize,
    bert: Option<BertState>,
    /// Human-readable reason when `bert` is `None` (why the embedder degraded).
    pub degradation: Option<String>,
}

impl LocalEmbedder {
    /// Create a local embedder, probing `model_dir` then the XDG + HF-cache
    /// fallbacks. Never fails to construct; check [`is_loaded`] or inspect
    /// [`degradation`] to see whether weights are actually present.
    pub fn new(model_dir: Option<&Path>) -> Self {
        Self::with_quant(model_dir, "fp32")
    }

    pub fn with_quant(model_dir: Option<&Path>, quantization: &str) -> Self {
        match Self::load(model_dir) {
            Ok(state) => {
                let dim = state.dim;
                Self {
                    model_dir: Some(state.model_dir.clone()),
                    quantization: quantization.to_string(),
                    dim,
                    bert: Some(state),
                    degradation: None,
                }
            }
            Err(e) => {
                let dir_text = model_dir
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| default_model_dir().display().to_string());
                Self {
                    model_dir: Some(PathBuf::from(dir_text)),
                    quantization: "fp32".to_string(),
                    dim: BGE_SMALL_DIM,
                    bert: None,
                    degradation: Some(e.to_string()),
                }
            }
        }
    }

    /// `true` when weights + tokenizer loaded successfully.
    pub fn is_loaded(&self) -> bool {
        self.bert.is_some()
    }

    fn load(model_dir: Option<&Path>) -> Result<BertState> {
        let dir = resolve_model_dir(model_dir)?;
        let config_str = std::fs::read_to_string(dir.join("config.json"))
            .with_context(|| format!("read config.json in {}", dir.display()))?;
        let config: BertConfig =
            serde_json::from_str(&config_str).context("deserialize bge-small config.json")?;

        let device = Device::Cpu;
        let dtype = DType::F32;
        // candle 0.8 removed `VarBuilder::from_filesystem`; gather every
        // `*.safetensors` in the model dir and mmap them. This reads multiple
        // shards (matching the old per-dir semantics) without copying the full
        // file into memory. bge-small-en-v1.5 ships a single `model.safetensors`.
        let safetensors: Vec<PathBuf> = std::fs::read_dir(&dir)
            .with_context(|| format!("read model directory {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "safetensors"))
            .collect();
        if safetensors.is_empty() {
            anyhow::bail!("no *.safetensors found in {}", dir.display());
        }
        // SAFETY: mmaps trusted local model files only; no network is involved.
        let vb = unsafe { VarBuilder::from_mmaped_safetensors(&safetensors, dtype, &device) }
            .with_context(|| format!("mmap safetensors in {}", dir.display()))?;
        let model =
            BertModel::load(vb, &config).context("construct bert model from config + weights")?;

        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| anyhow!("load tokenizer.json in {}: {e}", dir.display()))?;

        let dim = config.hidden_size;
        Ok(BertState {
            model,
            tokenizer: Mutex::new(tokenizer),
            dim,
            device,
            model_dir: dir,
        })
    }

    /// Encode one text to a mean-pooled, L2-normalized vector. Errors if the
    /// embedder is degraded (no weights) or the forward pass fails — callers
    /// that need a vector degrade to empty; the `DecisionEngine` path
    /// propagates errors so the cascade skips the engine.
    fn encode(&self, text: &str) -> Result<Vec<f32>> {
        let st = self
            .bert
            .as_ref()
            .ok_or_else(|| anyhow!("bge-small model not loaded (degraded); no local weights"))?;

        let enc = st
            .tokenizer
            .lock()
            .map_err(|e| anyhow!("tokenizer mutex poisoned: {e}"))?
            .encode(text, true)
            .map_err(|e| anyhow!("tokenizer encode failed: {e}"))?;
        let ids: Vec<i64> = enc.get_ids().iter().map(|&u| u as i64).collect();
        if ids.is_empty() {
            return Err(anyhow!("tokenizer produced no tokens for input"));
        }
        let mask: Vec<i64> = enc.get_attention_mask().iter().map(|&u| u as i64).collect();
        let token_types: Vec<i64> = vec![0i64; ids.len()];

        let ids_t = Tensor::new(ids.as_slice(), &st.device)?.unsqueeze(0)?;
        let mask_t = Tensor::new(mask.as_slice(), &st.device)?.unsqueeze(0)?;
        let types_t = Tensor::new(token_types.as_slice(), &st.device)?.unsqueeze(0)?;

        // BertModel::forward signature is (input_ids, token_type_ids,
        // attention_mask) — order matters: passing the mask as token_type_ids
        // would corrupt the embeddings.
        let hidden = st.model.forward(&ids_t, &types_t, Some(&mask_t))?; // (1, seq, hidden)
        let pooled = mean_pool(&hidden, &mask_t, st.dim)?;
        Ok(pooled)
    }

    /// Convenience: embed a slice of texts serially (preserves input order).
    /// The `Embed::embed_batch` default delegates to `embed`, so this exists
    /// only for the `DecisionEngine::choose` path; it is not a perf batch.
    #[allow(dead_code)]
    fn encode_many(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        texts.iter().map(|t| self.encode(t)).collect()
    }
}

/// Mean-pool BERT `hidden` over `attention_mask`, then L2-normalize.
/// Done in Rust (via `to_vec3`) rather than candle tensor arithmetic to keep
/// the API surface small and version-stable. `hidden` is `(1, seq, hidden)`,
/// `mask` is `(1, seq)` with 1 for real tokens / 0 for padding.
fn mean_pool(hidden: &Tensor, mask: &Tensor, hidden_dim: usize) -> Result<Vec<f32>> {
    let seq: Vec<Vec<f32>> = hidden.to_vec3::<f32>()?[0].clone();
    let m: Vec<i64> = mask.to_vec2::<i64>()?[0].clone();
    let mut sum = vec![0.0f32; hidden_dim];
    let mut count = 0i64;
    for (tok, keep) in seq.into_iter().zip(m) {
        if keep != 0 {
            for (j, h) in tok.iter().enumerate().take(hidden_dim) {
                sum[j] += *h;
            }
            count += 1;
        }
    }
    if count == 0 {
        return Err(anyhow!("attention mask is all zero; no tokens to pool"));
    }
    let inv = count as f32;
    for s in &mut sum {
        *s /= inv;
    }
    l2_normalize(&mut sum);
    Ok(sum)
}

/// In-place L2 normalization (no-op for the zero vector).
fn l2_normalize(v: &mut Vec<f32>) {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v {
            *x /= norm;
        }
    }
}

// ———————————————————————————————————————————————————————————————————————
// Embed trait (projection contract)
// ———————————————————————————————————————————————————————————————————————

impl Embed for LocalEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        // Honest degradation: forward/load errors yield an empty vector,
        // which fails `semantic_self_test` (non-empty required) and so is
        // never trusted by the select cascade — same discipline as HttpEmbed.
        self.encode(text).unwrap_or_default()
    }

    fn dimension(&self) -> usize {
        self.dim
    }
}

// ———————————————————————————————————————————————————————————————————————
// DecisionEngine trait (cognition contract)
// ———————————————————————————————————————————————————————————————————————

impl DecisionEngine for LocalEmbedder {
    fn id(&self) -> &'static str {
        BGE_SMALL_ID
    }

    fn cost_class(&self) -> u8 {
        33
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::Embed, Capability::Choose, Capability::Score]
    }

    fn choose(&self, state: &State, options: &[OptionCandidate]) -> Result<Option<Decision>> {
        let start = Instant::now();
        // Degraded (no weights): abstain so the cascade escalates.
        if self.bert.is_none() || options.is_empty() {
            return Ok(None);
        }

        let state_vec = match self.encode(&state.description) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        let opt_pairs: Vec<(String, Vec<f32>)> = options
            .iter()
            .map(|o| {
                let v = self.encode(&o.semantic_description).unwrap_or_default();
                (o.id.clone(), v)
            })
            .collect();

        let probs = softmax_candidates(&state_vec, &opt_pairs, TEMPERATURE);
        let best = probs
            .iter()
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let confidence = best.map(|b| b.1).unwrap_or(0.0);
        let selected = best.map(|b| b.0.clone());

        Ok(Some(Decision {
            selected,
            probabilities: probs,
            confidence,
            backend: BGE_SMALL_ID.to_string(),
            latency_ms: start.elapsed().as_millis(),
        }))
    }

    fn score(&self, state: &State, criterion: &Criterion) -> Result<Option<f32>> {
        if self.bert.is_none() {
            return Ok(None);
        }
        // Encode failure (forward error, not just missing weights) -> abstain
        // rather than propagate, so a single bad tokenisation degrades the
        // engine instead of crashing the cascade.
        let (Some(s), Some(c)) = (
            self.encode(&state.description).ok(),
            self.encode(&criterion.description).ok(),
        ) else {
            return Ok(None);
        };
        let sim = cosine(&s, &c);
        // Map cosine [-1, 1] -> [0, 1] confidence.
        Ok(Some((sim + 1.0) / 2.0))
    }

    fn check(&self, state: &State, proposition: &Proposition) -> Result<Option<f32>> {
        if self.bert.is_none() {
            return Ok(None);
        }
        let (Some(s), Some(p)) = (
            self.encode(&state.description).ok(),
            self.encode(&proposition.text).ok(),
        ) else {
            return Ok(None);
        };
        let sim = cosine(&s, &p);
        Ok(Some((sim + 1.0) / 2.0))
    }
}

// ———————————————————————————————————————————————————————————————————————
// model resolution (local, offline only)
// ———————————————————————————————————————————————————————————————————————

/// Returns `true` if `dir` holds all three model files.
fn has_model_files(dir: &Path) -> bool {
    dir.join("model.safetensors").is_file()
        && dir.join("config.json").is_file()
        && dir.join("tokenizer.json").is_file()
}

/// `HOME`-like directory, used only to locate XDG/HF-cache fallbacks.
fn home_dir() -> PathBuf {
    physis_config::env::system()
        .get_raw("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Default XDG data directory for bge-small-en-v1.5.
fn default_model_dir() -> PathBuf {
    home_dir()
        .join(".local/share/physis/models")
        .join(MODEL_NAME)
}

/// Resolve a model directory in priority order:
/// (a) explicit path, (b) XDG `~/.local/share/physis/models/bge-small-en-v1.5`,
/// (c) local HuggingFace cache `models--BAAI--bge-small-en-v1.5/snapshots/<rev>/`.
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

    // (c) local HuggingFace cache (written by `huggingface-cli download --local-files-only`
    // or manual copy). We look under snapshots/*/ for a complete set.
    let hub = home_dir().join(".cache/huggingface/hub");
    if hub.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&hub) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == format!("models--BAAI--{MODEL_NAME}") {
                    let snapshots = entry.path().join("snapshots");
                    if snapshots.is_dir() {
                        if let Ok(revisions) = std::fs::read_dir(&snapshots) {
                            for rev in revisions.flatten() {
                                let cand = rev.path();
                                if has_model_files(&cand) {
                                    return Ok(cand);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Err(anyhow!(
        "bge-small-en-v1.5 model files not found (offline). Expected \
         `model.safetensors`, `config.json`, `tokenizer.json` in one of:\n  {}\n  \
         (or pass the dir to LocalEmbedder::new). No network is attempted.",
        xdg.display()
    ))
}

// ———————————————————————————————————————————————————————————————————————
// tests
// —————————————————————————————————————————…………………………………………
//
#[cfg(test)]
use physis_projection::semantic_self_test;
#[cfg(test)]
use std::collections::BTreeMap;

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic stub Embedder: returns a chosen vector per text so the
    /// softmax candidate-ranking math is testable with no weights / no candle.
    struct StubEmbed {
        /// text -> vector
        table: std::collections::HashMap<String, Vec<f32>>,
        dim: usize,
    }

    impl Embed for StubEmbed {
        fn embed(&self, text: &str) -> Vec<f32> {
            self.table
                .get(text)
                .cloned()
                .unwrap_or_else(|| vec![0.0f32; self.dim])
        }
        fn dimension(&self) -> usize {
            self.dim
        }
    }

    fn stub() -> StubEmbed {
        let mut table = std::collections::HashMap::new();
        table.insert("the service is down".to_string(), vec![1.0f32, 0.0]); // state
        table.insert("restart the service".to_string(), vec![0.9, 0.1]); // like state
        table.insert("redeploy the service".to_string(), vec![0.0, 1.0]); // orthogonal
        StubEmbed { table, dim: 2 }
    }

    fn stub_state() -> State {
        State {
            description: "the service is down".into(),
            refs: vec!["entity:svc".into()],
            metrics: BTreeMap::new(),
        }
    }

    #[test]
    fn softmax_candidates_sum_to_one_and_rank_by_similarity() {
        let stub = stub();
        let state_vec = stub.embed("the service is down");
        let opts = vec![
            (
                "restart the service".to_string(),
                stub.embed("restart the service"),
            ),
            (
                "redeploy the service".to_string(),
                stub.embed("redeploy the service"),
            ),
        ];
        let probs = softmax_candidates(&state_vec, &opts, TEMPERATURE);

        let sum: f32 = probs.iter().map(|(_, p)| *p).sum();
        assert!(
            (sum - 1.0).abs() < 1e-4,
            "probabilities must sum to 1.0, got {sum}"
        );
        // "restart" is near-identical to the state; "redeploy" is orthogonal.
        assert!(
            probs[0].1 > probs[1].1,
            "more-similar candidate must rank first: {probs:?}"
        );
        assert!(
            probs[0].1 > 0.99,
            "near-identical state should dominate: {probs:?}"
        );
    }

    #[test]
    fn temperature_sharpening_is_configurable() {
        // With a large T the distribution flattens; with a small T the best
        // candidate dominates more. Same inputs, different T.
        let stub = stub();
        let state_vec = stub.embed("the service is down");
        let opts = vec![
            (
                "restart the service".to_string(),
                stub.embed("restart the service"),
            ),
            (
                "redeploy the service".to_string(),
                stub.embed("redeploy the service"),
            ),
        ];
        let sharp = softmax_candidates(&state_vec, &opts, 0.01);
        let flat = softmax_candidates(&state_vec, &opts, 10.0);
        assert!(
            sharp[0].1 - flat[0].1 > 1e-3,
            "lower temperature must sharpen the distribution"
        );
    }

    #[test]
    fn softmax_candidates_empty_is_empty() {
        let state_vec = vec![1.0f32, 0.0];
        assert!(softmax_candidates(&state_vec, &[], TEMPERATURE).is_empty());
    }

    #[test]
    fn degraded_embedder_abstains_and_degrades_honestly() {
        // Point at a directory that does not exist -> degraded embedder.
        let e = LocalEmbedder::new(Some(&PathBuf::from(
            "/definitely/does/not/exist/physis-bge",
        )));
        assert!(!e.is_loaded());
        assert!(e.degradation.is_some());
        // DecisionEngine::choose abstains so the cascade escalates.
        let state = stub_state();
        let opts = vec![OptionCandidate {
            id: "restart".into(),
            semantic_description: "restart".into(),
            tags: vec![],
        }];
        let decision = e
            .choose(&state, &opts)
            .expect("degraded engine must not error, only abstain");
        assert!(decision.is_none(), "degraded engine must return Ok(None)");
        // Embed::embed degrades to an empty vector (fails semantic_self_test).
        assert!(e.embed("anything").is_empty());
        assert_eq!(e.dimension(), BGE_SMALL_DIM);
    }

    #[test]
    fn id_cost_class_and_capabilities_contract() {
        let e = LocalEmbedder::new(Some(&PathBuf::from("/nonexistent")));
        assert_eq!(e.id(), BGE_SMALL_ID);
        assert_eq!(e.cost_class(), 33);
        assert_eq!(
            e.capabilities(),
            &[Capability::Embed, Capability::Choose, Capability::Score]
        );
    }

    #[test]
    fn local_embedder_is_send_sync_for_the_cascade() {
        // `DecisionEngine: Send + Sync` is enforced at the impl site, and the
        // cascade stores engines behind `Arc<dyn DecisionEngine>` (WO-7).
        // Lock it down so a future tokenizer/borrow tweak can't silently break
        // multi-threaded `decide()`.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LocalEmbedder>();
    }

    #[test]
    fn candle_reads_npz_eager_and_lazy_with_zip9() {
        // Uncompressed NPZ containing embedding.npy, an f32 array [1.5, 2.5].
        const NPZ: &[u8] = &[
            80, 75, 3, 4, 20, 0, 0, 0, 0, 0, 214, 59, 94, 93, 177, 22, 63, 183, 88, 0, 0, 0, 88, 0,
            0, 0, 13, 0, 0, 0, 101, 109, 98, 101, 100, 100, 105, 110, 103, 46, 110, 112, 121, 147,
            78, 85, 77, 80, 89, 1, 0, 70, 0, 123, 39, 100, 101, 115, 99, 114, 39, 58, 32, 39, 60,
            102, 52, 39, 44, 32, 39, 102, 111, 114, 116, 114, 97, 110, 95, 111, 114, 100, 101, 114,
            39, 58, 32, 70, 97, 108, 115, 101, 44, 32, 39, 115, 104, 97, 112, 101, 39, 58, 32, 40,
            50, 44, 41, 44, 32, 125, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 10, 0, 0, 192,
            63, 0, 0, 32, 64, 80, 75, 1, 2, 20, 3, 20, 0, 0, 0, 0, 0, 214, 59, 94, 93, 177, 22, 63,
            183, 88, 0, 0, 0, 88, 0, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1, 0, 0, 0, 0,
            101, 109, 98, 101, 100, 100, 105, 110, 103, 46, 110, 112, 121, 80, 75, 5, 6, 0, 0, 0,
            0, 1, 0, 1, 0, 59, 0, 0, 0, 131, 0, 0, 0, 0, 0,
        ];
        let path = std::env::temp_dir().join(format!(
            "physis-candle-npz-{}-{}.npz",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, NPZ).unwrap();
        let tensors = Tensor::read_npz(&path).unwrap();
        assert_eq!(tensors[0].0, "embedding");
        assert_eq!(tensors[0].1.to_vec1::<f32>().unwrap(), vec![1.5, 2.5]);
        let lazy = candle_core::npy::NpzTensors::new(&path).unwrap();
        assert_eq!(
            lazy.get("embedding")
                .unwrap()
                .unwrap()
                .to_vec1::<f32>()
                .unwrap(),
            vec![1.5, 2.5]
        );
        assert!(
            candle_core::pickle::read_pth_tensor_info(&path, false, None)
                .unwrap()
                .is_empty()
        );
        std::fs::write(
            &path,
            include_bytes!("../../../vendor/candle-core-0.8.4/tests/test.pt"),
        )
        .unwrap();
        let pth = candle_core::pickle::PthTensors::new(&path, None).unwrap();
        assert!(pth.get("test").unwrap().is_some());
        std::fs::write(
            &path,
            include_bytes!("../../../vendor/candle-core-0.8.4/tests/test_with_key.pt"),
        )
        .unwrap();
        let pth = candle_core::pickle::PthTensors::new(&path, Some("model_state_dict")).unwrap();
        assert!(pth.get("test").unwrap().is_some());
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(Tensor::read_npz(&path).is_err());
        assert!(candle_core::npy::NpzTensors::new(&path).is_err());
        assert!(candle_core::pickle::read_pth_tensor_info(&path, false, None).is_err());
        std::fs::remove_file(path).unwrap();
    }
}

/// Live round-trip against on-disk `bge-small-en-v1.5` weights.
///
/// **MANUAL SETUP (offline — no fetch command, no network):**
///   mkdir -p ~/.local/share/physis/models/bge-small-en-v1.5
///   # obtain model.safetensors + config.json + tokenizer.json by hand, then:
///   cp model.safetensors config.json tokenizer.json \\
///       ~/.local/share/physis/models/bge-small-en-v1.5/
///
/// Run with: `cargo test -p physis-cognition --features embed-local --lib \
/// embed::tests::live_bge_small_self_test -- --ignored --nocapture`
#[test]
#[ignore]
fn live_bge_small_self_test() {
    let e = LocalEmbedder::new(None);
    assert!(
        e.is_loaded(),
        "bge-small model files not found; run with weights placed manually"
    );
    assert_eq!(
        e.dimension(),
        BGE_SMALL_DIM,
        "bge-small output must be 384-d"
    );
    assert!(
        semantic_self_test(&e),
        "bge-small must pass the lexically-disjoint semantic self-test"
    );
    // end-to-end smoke: state vs. option ranking produces a non-trivial decision.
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
    // `choose` returns `Result<Option<Decision>>` (a single decision, not a
    // full trace — see the DecisionEngine contract in lib.rs).
    let decision = LocalEmbedder::new(None)
        .choose(&state, &opts)
        .expect("loaded embedder must choose without error")
        .expect("a loaded embedder must return a decision");
    assert_eq!(decision.backend, BGE_SMALL_ID);
}
