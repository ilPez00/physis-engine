//! LLM layer: semantic retrieval and semantic grading, honestly labelled.
//!
//! Two capabilities, and nothing else — this is deliberately not "ask an LLM
//! to write the answer":
//!
//! 1. **Semantic retrieval leg.** `physis_projection::embed::select_with_cache`
//!    (the workspace's existing embedder stack: ollama or OpenAI-compatible,
//!    disk-memoised) embeds the query and the primitive concept texts, and the
//!    cosine ranking is fused as a third RRF leg next to exact and BM25.
//! 2. **Semantic quiz grading.** The declared `expects` / `misuse` sets are the
//!    rubric; the model fills them in for one answer. The model's vocabulary is
//!    *validated*: anything it names that the item did not declare is reported
//!    as ignored, never merged into the verdict, and `missing`/`coverage` are
//!    computed locally rather than trusted from the reply.
//!
//! Degradation is explicit everywhere: [`Llm::probe`] returns why it cannot be
//! used, `graded_by` names the model or says `lexical`, and a failed call is
//! reported in the result rather than silently falling back.
//!
//! Providers, resolved in this order (see [`Llm::from_env_map`]):
//! - `PHYSIS_LLM=off|0|none` → disabled.
//! - `PHYSIS_OPENAI_URL` + `PHYSIS_OPENAI_KEY` (or `PHYSIS_LLM_URL` +
//!   `PHYSIS_LLM_KEY`) → OpenAI-compatible chat (`PHYSIS_LLM_MODEL`, default
//!   `gpt-4o-mini`).
//! - otherwise ollama at `PHYSIS_OLLAMA_URL` (default `http://127.0.0.1:11434`),
//!   model from `PHYSIS_LLM_MODEL` or the first chat model `/api/tags` offers.
//! - `PHYSIS_LLM_TIMEOUT_SECS` bounds every call (default 30s — a local model
//!   may need to load).
//! - `PHYSIS_LLM_THINK=0|false|off|no` disables the thinking trace on thinking
//!   models (ollama `think:false`): required for machine-readable callers
//!   (grade expects one JSON object), otherwise the budget goes to reasoning
//!   instead of the answer.
//! - `PHYSIS_LLM_NUM_CTX` raises the ollama context window (ollama
//!   defaults to 4096 on many models — a prompt carrying a whole
//!   source file exceeds it).
//! - `PHYSIS_LLM_MAX_TOKENS` raises the generated-token budget
//!   (default 512, sized for grading; a caller asking for an
//!   artifact like a diff needs more).
//!
//! Feature `llm` (forwarding to `physis-projection/{embed-http,llm-http}`):
//! compiled by default in the CLI since 2026-11-07. Compiling it opens no
//! socket; provider resolution does, only when an explicit model call is made.
//!
//! Provider resolution (`PHYSIS_LLM_PROVIDER` names one of the presets in
//! [`PRESETS`]; key from `PHYSIS_LLM_KEY` or the preset's conventional key env;
//! URL/model overridable by `PHYSIS_LLM_URL` / `PHYSIS_LLM_MODEL`):
//!
//! | provider | wire | default base |
//! |---|---|---|
//! | `openai`, `deepseek`, `openrouter`, `grok`/`xai`, `glm`/`zhipu`, `qwen`/`dashscope`, `nvidia`, `baseten`, `lambda`, `nebius`, `vllm`, `lmstudio`, `opencode` | OpenAI-compatible `/chat/completions` | provider-specific |
//! | `anthropic`/`claude` | native `/messages` (`x-api-key`, `anthropic-version`) | `api.anthropic.com` |
//! | `gemini`/`google` | native `:generateContent` (key in query) | `generativelanguage.googleapis.com` |
//! | `ollama` | native `/api/chat` | `127.0.0.1:11434` |
//! | `commandcode`, `openai-compatible`/`custom` | OpenAI-compatible; URL and model required | caller-supplied |
//!
//! Legacy resolution still works: `PHYSIS_OPENAI_URL` + `PHYSIS_OPENAI_KEY`
//! (or `PHYSIS_LLM_URL`/`PHYSIS_LLM_KEY`) selects an OpenAI-compatible
//! endpoint; with neither set, a local Ollama is tried. `PHYSIS_LLM=off`
//! disables the surface entirely.
//!
//! Not a preset, on purpose: **edited weights are files, not endpoints.** A
//! weight-space-programming artifact (e.g. the loop-fixed
//! `RikiyaT/Qwen3.5-0.8B-weight-space-programming` from Takehi et al.,
//! 2026-11-02 — 0.016% of Qwen3.5-0.8B's weights edited to stop reasoning
//! loops) is served by `ollama`, `vllm` or `lmstudio` once converted, then
//! selected with `PHYSIS_LLM_MODEL`. It gains nothing being named in this
//! table, and a preset that implied "weights included" would be a lie: the
//! reported gains are loop removal on one measured defect, not a general
//! capability upgrade, and they do not port to a model that does not loop.

use std::time::Duration;

use physis_projection::embed::http::{get_json, ChatFlavor, HttpChat};
use physis_projection::embed::{cosine, select_with_cache, Embed};

use crate::cascade::{cascade_suffix, provider_cascade_names};
use crate::corpus::Corpus;
use crate::primitive::Command;
use crate::quiz::QuizQuestion;
use crate::retrieve::{fold_text, Hit};

/// Default chat call budget. Generous because a local model may have to load.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// Embedding dimension requested from the embedder stack.
const EMBED_DIM: usize = 768;

/// Which backend answered, or that none did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Off,
    Ollama,
    OpenAi,
    Anthropic,
    Gemini,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Off => "off",
            ProviderKind::Ollama => "ollama",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
        }
    }
}

/// One provider preset. `base` is the API root (native root for
/// Anthropic/Gemini/Ollama); `""` means the endpoint is deployment-specific and
/// the caller must supply `PHYSIS_LLM_URL` (and usually `PHYSIS_LLM_MODEL`).
struct ChatPreset {
    names: &'static [&'static str],
    base: &'static str,
    model: &'static str,
    flavor: ChatFlavor,
    key_envs: &'static [&'static str],
    key_required: bool,
    /// Declared media acceptance (model-dependent where the preset serves many
    /// models). The wire can carry it; the model must too.
    vision: bool,
    audio: bool,
}

/// One provider preset as data: the same row the resolver reads, exposed so a
/// tool can list every provider and validate a name without duplicating either.
#[derive(Debug, Clone)]
pub struct PresetInfo {
    /// Canonical id (first alias).
    pub id: &'static str,
    pub aliases: &'static [&'static str],
    pub base: &'static str,
    pub model: &'static str,
    /// Wire protocol family: `openai` (chat/completions), `anthropic`
    /// (/messages), `gemini` (:generateContent), `ollama` (/api/chat).
    pub wire: &'static str,
    pub key_envs: &'static [&'static str],
    pub key_required: bool,
    /// Declared media acceptance; the caller must still let the attempt fail
    /// honestly if the chosen model cannot see or hear.
    pub vision: bool,
    pub audio: bool,
}

fn wire_name(flavor: ChatFlavor) -> &'static str {
    match flavor {
        ChatFlavor::OpenAI => "openai",
        ChatFlavor::Anthropic => "anthropic",
        ChatFlavor::Gemini => "gemini",
        ChatFlavor::Ollama => "ollama",
    }
}

/// Every preset as one row per canonical id (aliases stay in `aliases`).
pub fn preset_info() -> Vec<PresetInfo> {
    PRESETS
        .iter()
        .filter_map(|p| {
            let id = *p.names.first()?;
            Some(PresetInfo {
                id,
                aliases: &p.names[1..],
                base: p.base,
                model: p.model,
                wire: wire_name(p.flavor),
                key_envs: p.key_envs,
                key_required: p.key_required,
                vision: p.vision,
                audio: p.audio,
            })
        })
        .collect()
}

/// Every provider id the resolver understands, sorted and deduplicated. The
/// catalogue is derived from the same table [`Llm`] resolves against, so a
/// tool that validates a provider name cannot drift from the resolver.
pub fn preset_ids() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = PRESETS
        .iter()
        .flat_map(|p| p.names.iter().copied())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

const PRESETS: &[ChatPreset] = &[
    ChatPreset {
        names: &["openai"],
        base: "https://api.openai.com/v1",
        model: "gpt-4o-mini",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["OPENAI_API_KEY"],
        key_required: true,
        vision: true,
        audio: true,
    },
    ChatPreset {
        names: &["anthropic", "claude"],
        base: "https://api.anthropic.com/v1",
        model: "claude-sonnet-4-5",
        flavor: ChatFlavor::Anthropic,
        key_envs: &["ANTHROPIC_API_KEY"],
        key_required: true,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["gemini", "google"],
        base: "https://generativelanguage.googleapis.com/v1beta",
        model: "gemini-2.5-flash",
        flavor: ChatFlavor::Gemini,
        key_envs: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        key_required: true,
        vision: true,
        audio: true,
    },
    ChatPreset {
        names: &["deepseek"],
        base: "https://api.deepseek.com/v1",
        model: "deepseek-chat",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["DEEPSEEK_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["openrouter"],
        base: "https://openrouter.ai/api/v1",
        model: "openrouter/auto",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["OPENROUTER_API_KEY"],
        key_required: true,
        vision: true,
        audio: true,
    },
    ChatPreset {
        names: &["grok", "xai"],
        base: "https://api.x.ai/v1",
        model: "grok-3-mini",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["XAI_API_KEY"],
        key_required: true,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["glm", "zhipu"],
        base: "https://open.bigmodel.cn/api/paas/v4",
        model: "glm-4-flash",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["ZHIPU_API_KEY", "GLM_API_KEY"],
        key_required: true,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["qwen", "dashscope"],
        base: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        model: "qwen-plus",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["DASHSCOPE_API_KEY", "QWEN_API_KEY"],
        key_required: true,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["nvidia"],
        base: "https://integrate.api.nvidia.com/v1",
        model: "meta/llama-3.3-70b-instruct",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["NVIDIA_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["baseten"],
        base: "https://inference.baseten.co/v1",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["BASETEN_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["lambda", "lambdalabs"],
        // Lambda is winding down its hosted Inference API (2026); no stable
        // base can be promised, so the endpoint must be supplied explicitly.
        base: "",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["LAMBDA_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["nebius"],
        base: "https://api.studio.nebius.com/v1",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["NEBIUS_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["vllm"],
        base: "http://localhost:8000/v1",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &[],
        key_required: false,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["lmstudio", "lm-studio"],
        base: "http://localhost:1234/v1",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &[],
        key_required: false,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["ollama"],
        base: "http://localhost:11434",
        model: "",
        flavor: ChatFlavor::Ollama,
        key_envs: &[],
        key_required: false,
        vision: true,
        audio: false,
    },
    ChatPreset {
        names: &["opencode", "opencode-zen", "zen"],
        base: "https://opencode.ai/zen/v1",
        // Live model list checked 2026-11-07: previous default
        // `laguna-s-2.1-free` is no longer served; `mimo-v2.6-flash-free` is
        // present and fast for a language-surface call.
        model: "mimo-v2.6-flash-free",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["OPENCODE_API_KEY"],
        key_required: false,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["commandcode", "command-code"],
        base: "",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &["COMMANDCODE_API_KEY"],
        key_required: true,
        vision: false,
        audio: false,
    },
    ChatPreset {
        names: &["openai-compatible", "compatible", "custom"],
        base: "",
        model: "",
        flavor: ChatFlavor::OpenAI,
        key_envs: &[],
        key_required: true,
        vision: true,
        audio: true,
    },
];

fn preset(name: &str) -> Option<&'static ChatPreset> {
    PRESETS.iter().find(|p| p.names.contains(&name))
}

fn endpoint_for(flavor: ChatFlavor, base: &str, model: &str) -> String {
    let base = base.trim_end_matches('/');
    match flavor {
        ChatFlavor::Ollama => format!("{base}/api/chat"),
        ChatFlavor::OpenAI => format!("{base}/chat/completions"),
        ChatFlavor::Anthropic => format!("{base}/messages"),
        ChatFlavor::Gemini => format!("{base}/models/{model}:generateContent"),
    }
}

/// A resolved LLM provider. Construction never opens a socket; only
/// [`Llm::probe`], [`Llm::grade`] and [`Llm::semantic_rank`] do.
pub struct Llm {
    pub kind: ProviderKind,
    /// Honest label used in every output: `ollama:<model>` etc.
    pub label: String,
    chat: Option<HttpChat>,
    /// Same embedder stack `physis search` uses (feature `embed-http`).
    embedder: Option<Box<dyn Embed>>,
    embedder_label: String,
    embedder_semantic: bool,
    /// Disk memo dir for embeddings (`.physis-next/embed-cache`).
    pub embed_cache: Option<std::path::PathBuf>,
    /// Tree root, for the embedder self-test cache.
    pub root: std::path::PathBuf,
}

impl std::fmt::Debug for Llm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `Box<dyn Embed>` is not Debug; the honest summary is the resolved
        // provider, not a dump of the model handle.
        f.debug_struct("Llm")
            .field("kind", &self.kind)
            .field("label", &self.label)
            .field("embedder_label", &self.embedder_label)
            .field("embedder_semantic", &self.embedder_semantic)
            .finish()
    }
}

/// Provider resolution only, from an environment lookup: `(chat, provider
/// label)`. `PHYSIS_LLM=off|0|none|false` or an unresolvable provider ⇒
/// `(None, "off")`; the label is `openai:<model>` / `ollama:<model>` /
/// `"off"`.
///
/// Shared contract so the language surface (CLI `physis llm`, `Llm::ask`)
/// and the Tier-3 scorer (`physis-runtime/lang.rs`, which cannot carry the
/// embedder box) resolve one provider table — the near-duplicate never
/// drifts. Pure: no socket is opened here except the ollama model-list
/// probe (`/api/tags`) when `PHYSIS_LLM_MODEL` is unset and a local ollama
/// is the fallback backend, mirroring `Llm::from_env_map` exactly.
pub fn resolve_chat_provider(get: &dyn Fn(&str) -> Option<String>) -> (Option<HttpChat>, String) {
    let nonempty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
    let off = matches!(
        nonempty("PHYSIS_LLM")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "off" | "0" | "none" | "false"
    );
    if off {
        return (None, "off".to_string());
    }
    let timeout = nonempty("PHYSIS_LLM_TIMEOUT_SECS")
        .and_then(|v| v.trim().parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_TIMEOUT_SECS));
    // Generated-token budget for one chat call. The default keeps a chatty
    // grader cheap; a caller that asks for an artifact (a diff, a program)
    // raises it.
    let max_tokens = nonempty("PHYSIS_LLM_MAX_TOKENS")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(512);

    // An explicitly named provider preset wins over the legacy env pairs.
    if let Some(name) = nonempty("PHYSIS_LLM_PROVIDER").map(|v| v.trim().to_ascii_lowercase()) {
        let Some(p) = preset(&name) else {
            return (None, format!("off:unknown-provider:{name}"));
        };
        let url = nonempty("PHYSIS_LLM_URL")
            .or_else(|| nonempty("PHYSIS_OPENAI_URL"))
            .unwrap_or_else(|| p.base.to_string());
        if url.trim().is_empty() {
            return (None, format!("off:missing-url:{name}"));
        }
        let key = nonempty("PHYSIS_LLM_KEY")
            .or_else(|| nonempty("PHYSIS_OPENAI_KEY"))
            .or_else(|| p.key_envs.iter().find_map(|k| nonempty(k)));
        if p.key_required && key.is_none() {
            return (None, format!("off:missing-key:{name}"));
        }
        let model = nonempty("PHYSIS_LLM_MODEL")
            .or_else(|| nonempty("PHYSIS_OPENAI_MODEL"))
            .or_else(|| (!p.model.is_empty()).then(|| p.model.to_string()));
        let model = match model {
            Some(m) => m,
            None if p.flavor == ChatFlavor::Ollama => {
                match pick_chat_model(&list_ollama_models(&url, timeout)) {
                    Some(m) => m,
                    None => return (None, format!("off:missing-model:{name}")),
                }
            }
            None => return (None, format!("off:missing-model:{name}")),
        };
        return (
            Some(HttpChat {
                endpoint: endpoint_for(p.flavor, &url, &model),
                model: model.clone(),
                flavor: p.flavor,
                timeout,
                auth: key,
                max_tokens,
                temperature: 0.0,
            }),
            format!("{name}:{model}"),
        );
    }

    // Legacy: OpenAI-compatible first when a key is present (explicit choice).
    let openai = nonempty("PHYSIS_LLM_URL")
        .zip(nonempty("PHYSIS_LLM_KEY"))
        .or_else(|| nonempty("PHYSIS_OPENAI_URL").zip(nonempty("PHYSIS_OPENAI_KEY")));
    if let Some((url, key)) = openai {
        let model = nonempty("PHYSIS_LLM_MODEL")
            .or_else(|| nonempty("PHYSIS_OPENAI_MODEL"))
            .unwrap_or_else(|| "gpt-4o-mini".to_string());
        let label = format!("openai:{model}");
        return (
            Some(HttpChat {
                endpoint: format!("{}/chat/completions", url.trim_end_matches('/')),
                model,
                flavor: ChatFlavor::OpenAI,
                timeout,
                auth: Some(key),
                max_tokens,
                temperature: 0.0,
            }),
            label,
        );
    }

    // Otherwise the local ollama, if a chat model is named or discoverable.
    let url = nonempty("PHYSIS_OLLAMA_URL").unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    let model = match nonempty("PHYSIS_LLM_MODEL") {
        Some(m) => Some(m),
        None => pick_chat_model(&list_ollama_models(&url, timeout)),
    };
    match model {
        Some(model) => {
            let label = format!("ollama:{model}");
            (
                Some(HttpChat {
                    endpoint: format!("{}/api/chat", url.trim_end_matches('/')),
                    model,
                    flavor: ChatFlavor::Ollama,
                    timeout,
                    auth: None,
                    max_tokens,
                    temperature: 0.0,
                }),
                label,
            )
        }
        None => (None, "off".to_string()),
    }
}

/// Fields a cascade entry may override with its `_<PRESET>` suffix. The off
/// switch (`PHYSIS_LLM`) and the per-attempt budget
/// (`PHYSIS_LLM_TIMEOUT_SECS`) are deliberately not here: one switch and one
/// budget, not one of each per provider.
const SUFFIXED_FIELDS: &[&str] = &["PHYSIS_LLM_URL", "PHYSIS_LLM_KEY", "PHYSIS_LLM_MODEL"];

/// A resolved cascade entry: the preset it came from, the honest provider
/// label, the bare model, and the chat handle that will be attempted.
#[derive(Debug, Clone)]
pub struct CascadeEntry {
    pub preset: String,
    pub label: String,
    pub model: String,
    pub chat: HttpChat,
}

/// One position in the configured cascade, in priority order. An entry that
/// could not be resolved keeps its position so the operator can see *why* it
/// never ran, instead of it vanishing from the report.
#[derive(Debug, Clone)]
pub enum CascadeSlot {
    Ready(CascadeEntry),
    Unresolved { preset: String, reason: String },
}

impl CascadeSlot {
    /// The configured preset name (resolved or not).
    pub fn provider(&self) -> &str {
        match self {
            CascadeSlot::Ready(entry) => &entry.preset,
            CascadeSlot::Unresolved { preset, .. } => preset,
        }
    }
}

/// One `get` lookup for a single cascade entry: the resolver sees the entry's
/// preset as `PHYSIS_LLM_PROVIDER` (so the existing preset branch is used) and,
/// for url/key/model, the `_<PRESET>` override first, then the unsuffixed
/// global value.
///
/// Nothing here duplicates resolution logic: [`resolve_chat_provider`] runs
/// unchanged once per entry.
fn cascade_get<'a>(
    get: &'a dyn Fn(&str) -> Option<String>,
    preset: &'a str,
) -> impl Fn(&str) -> Option<String> + 'a {
    let suffix = cascade_suffix(preset);
    move |key: &str| {
        if key == "PHYSIS_LLM_PROVIDER" {
            return Some(preset.to_string());
        }
        if SUFFIXED_FIELDS.contains(&key) {
            let suffixed = format!("{key}_{suffix}");
            if let Some(value) = get(&suffixed).filter(|v| !v.trim().is_empty()) {
                return Some(value);
            }
        }
        get(key)
    }
}

fn flavor_code(flavor: ChatFlavor) -> u8 {
    match flavor {
        ChatFlavor::OpenAI => 0,
        ChatFlavor::Anthropic => 1,
        ChatFlavor::Gemini => 2,
        ChatFlavor::Ollama => 3,
    }
}

/// Resolve the ordered cascade, preserving configuration order.
///
/// Empty/unset [`PROVIDER_CASCADE_ENV`](crate::cascade::PROVIDER_CASCADE_ENV)
/// resolves exactly one provider through the existing (unsuffixed) resolver —
/// the backward-compatible path. Duplicate
/// resolved targets are dropped keeping the first position; an entry that
/// cannot be resolved stays in place as [`CascadeSlot::Unresolved`].
///
/// Pure: no socket is opened except the ollama `/api/tags` probe the existing
/// resolver already performs when an ollama model is discovered.
pub fn resolve_chat_cascade(get: &dyn Fn(&str) -> Option<String>) -> Vec<CascadeSlot> {
    let names = provider_cascade_names(get);
    if names.is_empty() {
        let (chat, label) = resolve_chat_provider(get);
        return match chat {
            Some(chat) => {
                let model = chat.model.clone();
                let preset = label.split(':').next().unwrap_or("default").to_string();
                vec![CascadeSlot::Ready(CascadeEntry {
                    preset,
                    label,
                    model,
                    chat,
                })]
            }
            None => vec![CascadeSlot::Unresolved {
                preset: "default".to_string(),
                reason: label,
            }],
        };
    }

    let mut slots = Vec::new();
    // `(endpoint, model, wire)` identifies a resolved target; keep the first.
    let mut seen: Vec<(String, String, u8)> = Vec::new();
    for name in names {
        let (chat, label) = {
            let shim = cascade_get(get, &name);
            resolve_chat_provider(&shim)
        };
        match chat {
            Some(chat) => {
                let target = (
                    chat.endpoint.clone(),
                    chat.model.clone(),
                    flavor_code(chat.flavor),
                );
                if seen.contains(&target) {
                    continue;
                }
                seen.push(target);
                let model = chat.model.clone();
                slots.push(CascadeSlot::Ready(CascadeEntry {
                    preset: name,
                    label,
                    model,
                    chat,
                }));
            }
            None => slots.push(CascadeSlot::Unresolved {
                preset: name,
                reason: label,
            }),
        }
    }
    slots
}

/// Walk the resolved cascade left to right, stopping at the first non-empty
/// reply. Every failure advances to the next entry; nothing is fabricated and
/// an empty reply is a failure, never a 200 with empty content.
///
/// The ordering/classification engine is [`crate::cascade::run_cascade`]; this
/// wrapper only maps resolved slots onto it and runs the injected network call
/// for positions that can actually be attempted.
pub fn run_chat_cascade(
    slots: &[CascadeSlot],
    prompt: &str,
    attempt: &dyn Fn(&CascadeEntry, &str) -> Result<String, String>,
) -> crate::cascade::CascadeReport {
    let plan: Vec<crate::cascade::PlanEntry<'_>> = slots
        .iter()
        .map(|slot| match slot {
            CascadeSlot::Ready(entry) => crate::cascade::PlanEntry::Attempt {
                provider: &entry.label,
                model: &entry.model,
            },
            CascadeSlot::Unresolved { preset, .. } => {
                crate::cascade::PlanEntry::Unresolved { provider: preset }
            }
        })
        .collect();
    let mut call = |index: usize, prompt: &str| match &slots[index] {
        CascadeSlot::Ready(entry) => attempt(entry, prompt),
        CascadeSlot::Unresolved { .. } => {
            unreachable!("run_cascade never attempts an unresolved slot")
        }
    };
    crate::cascade::run_cascade(&plan, prompt, &mut call)
}

impl Llm {
    /// Resolve from the process environment.
    pub fn from_env(root: &std::path::Path) -> Self {
        Self::from_env_provider(root, &physis_config::env::system())
    }

    /// Resolve from an injected [`physis_config::env::Env`].
    ///
    /// Two providers in one process can resolve two different backends; the
    /// process environment cannot express that.
    pub fn from_env_provider(root: &std::path::Path, env: &dyn physis_config::env::Env) -> Self {
        Self::from_env_map(root, &|k: &str| env.get(k))
    }

    /// Resolve from an injected environment (testable without mutating the
    /// process environment, and without touching a socket).
    pub fn from_env_map(root: &std::path::Path, get: &dyn Fn(&str) -> Option<String>) -> Self {
        let (chat, label) = resolve_chat_provider(get);
        let kind = match chat.as_ref().map(|c| c.flavor) {
            Some(ChatFlavor::Ollama) => ProviderKind::Ollama,
            Some(ChatFlavor::OpenAI) => ProviderKind::OpenAi,
            Some(ChatFlavor::Anthropic) => ProviderKind::Anthropic,
            Some(ChatFlavor::Gemini) => ProviderKind::Gemini,
            None => ProviderKind::Off,
        };
        Self {
            kind,
            label,
            chat,
            embedder: None,
            embedder_label: "off".to_string(),
            embedder_semantic: false,
            embed_cache: Some(physis_store::StorePaths::for_tree(root).embed_cache()),
            root: root.to_path_buf(),
        }
    }

    /// True when a chat backend was resolved (the embedder leg is resolved
    /// lazily, because picking it costs a self-test).
    pub fn enabled(&self) -> bool {
        self.chat.is_some()
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Chat availability, with the reason when it is unavailable. Cheap: it
    /// asks the provider about the model, it does not generate.
    pub fn probe(&self) -> Result<String, String> {
        let Some(chat) = &self.chat else {
            return Err(format!(
                "no LLM provider resolved ({}); set PHYSIS_LLM_PROVIDER + PHYSIS_LLM_KEY, \
                 a legacy PHYSIS_OPENAI_URL/PHYSIS_OPENAI_KEY pair, or PHYSIS_OLLAMA_URL; \
                 PHYSIS_LLM=off disables",
                if self.label == "off" {
                    "no override set".to_string()
                } else {
                    self.label.clone()
                }
            ));
        };
        match self.kind {
            ProviderKind::Ollama => {
                let base = chat.endpoint.trim_end_matches("/api/chat");
                let body = serde_json::json!({"name": chat.model}).to_string();
                physis_projection::embed::http::post_json(
                    &format!("{base}/api/show"),
                    &body,
                    Duration::from_secs(5),
                    None,
                )
                .map(|_| self.label.clone())
                .map_err(|e| format!("{} not usable: {e}", self.label))
            }
            // For a hosted API the presence of a key is the contract; a live
            // round-trip here would spend money on every probe.
            ProviderKind::OpenAi | ProviderKind::Anthropic | ProviderKind::Gemini => {
                Ok(self.label.clone())
            }
            ProviderKind::Off => Err("provider disabled".to_string()),
        }
    }

    /// Embedder for the semantic leg, resolved through the workspace stack
    /// (disk-memoised, so repeated runs pay for changed text only).
    ///
    /// The handle is taken out of `self` for the duration of a ranking call:
    /// embedding N documents while holding `&mut self` would otherwise be a
    /// borrow conflict, and an owned `Box<dyn Embed>` keeps the call sites free
    /// of interior-mutability tricks.
    fn take_embedder(&mut self) -> Result<(Box<dyn Embed>, String), String> {
        if self.embedder.is_none() {
            let selected = select_with_cache(EMBED_DIM, self.embed_cache.as_deref(), None);
            self.embedder_label = selected.label.to_string();
            self.embedder_semantic = selected.semantic;
            self.embedder = Some(selected.embedder);
        }
        if !self.embedder_semantic {
            return Err(format!(
                "no semantic embedder (resolved `{}`); set PHYSIS_OLLAMA_URL or PHYSIS_OPENAI_URL/KEY",
                self.embedder_label
            ));
        }
        let label = self.embedder_label.clone();
        let handle = self.embedder.take().expect("ensured above");
        Ok((handle, label))
    }

    fn put_embedder(&mut self, handle: Box<dyn Embed>) {
        self.embedder = Some(handle);
    }

    /// Cosine ranking of the corpus as one retrieval leg.
    ///
    /// The first call embeds every primitive's concept text (memoised on disk
    /// afterwards), which is why the leg is opt-in per call rather than on by
    /// default.
    pub fn semantic_rank(
        &mut self,
        corpus: &Corpus,
        query: &str,
        k: usize,
    ) -> Result<Vec<Hit>, String> {
        let (embedder, label) = self.take_embedder()?;
        let query_vector = embedder.embed(&fold_text(query));
        if query_vector.is_empty() {
            self.put_embedder(embedder);
            return Err("embedder returned no vector".to_string());
        }
        let mut hits: Vec<Hit> = Vec::new();
        for p in corpus.primitives() {
            let vector = embedder.embed(&p.search_text());
            if vector.is_empty() {
                continue; // honest: an unembeddable document is simply absent
            }
            hits.push(Hit {
                id: p.id.clone(),
                score: cosine(&query_vector, &vector),
                why: vec![format!("semantic:{label}")],
            });
        }
        self.put_embedder(embedder);
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        hits.truncate(k.max(1));
        // Rank-based scores: the RRF fusion in `retrieve` only needs an order.
        for (rank, h) in hits.iter_mut().enumerate() {
            h.score = 1.0 / (60.0 + (rank + 1) as f32);
        }
        Ok(hits)
    }

    /// Ask the model to fill in the declared rubric for one answer.
    pub fn grade(&mut self, q: &QuizQuestion, answer: &str) -> Result<LlmGrade, String> {
        let Some(chat) = self.chat.clone() else {
            return Err("no LLM provider resolved".to_string());
        };
        let reply = chat.chat(GRADE_SYSTEM, &build_grade_prompt(q, answer))?;
        // The provider label (not the bare model name) is what identifies who
        // answered: `ollama:gemma4:e2b` cannot be confused with a hosted model of
        // the same name.
        parse_grade(&reply, q, &self.label)
    }

    /// Whether the resolved provider can take this kind of attachment on the
    /// wire. The preset's declared flag is the other half of the gate; both
    /// must be true before a caller sends media.
    pub fn supports_media(&self, kind: physis_projection::embed::http::MediaKind) -> bool {
        self.chat
            .as_ref()
            .is_some_and(|chat| chat.flavor.wire_supports(kind))
    }

    /// One-shot call with attachments. Sending a picture to a text-only wire
    /// is refused here, not left to the provider to answer badly.
    pub fn ask_media(
        &mut self,
        user: &str,
        media: &[physis_projection::embed::http::MediaPart],
    ) -> Result<(String, String), String> {
        let Some(chat) = self.chat.clone() else {
            return Err(format!(
                "no LLM provider resolved ({}); set PHYSIS_LLM_PROVIDER + PHYSIS_LLM_KEY, \
                 a legacy OpenAI-compatible URL/key pair, or run a local Ollama",
                self.label
            ));
        };
        let reply = chat.chat_media(LANGUAGE_SURFACE_SYSTEM, user, media)?;
        Ok((self.label.clone(), reply))
    }

    /// One-shot language-surface invocation (`physis llm ask`): the caller
    /// supplies the whole prompt and gets plain text back with the provider
    /// label attached. The model is a mouth here, not a brain — nothing it
    /// says enters canonical state.
    pub fn ask(&mut self, user: &str) -> Result<(String, String), String> {
        let Some(chat) = self.chat.clone() else {
            return Err(format!(
                "no LLM provider resolved ({}; set PHYSIS_LLM_PROVIDER + PHYSIS_LLM_KEY, \
                 or a legacy OpenAI-compatible URL/key pair, or run a local Ollama)",
                self.label
            ));
        };
        let reply = chat.chat(LANGUAGE_SURFACE_SYSTEM, user)?;
        Ok((self.label.clone(), reply))
    }
}

/// System prompt for the generic language surface.
pub const LANGUAGE_SURFACE_SYSTEM: &str = "You are the optional language surface of Physis, a \
personal computer that keeps its own world model. Answer directly and concisely; you are a \
renderer, not the source of truth.";

/// System prompt: keep the model inside the declared vocabulary.
pub const GRADE_SYSTEM: &str = "You grade technical interview answers against a fixed rubric. \
Reply with a single JSON object and nothing else. Use only the concept and misuse labels given \
to you, verbatim: do not invent labels, and put any explanation in the `notes` field.";

/// One model verdict over the declared rubric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmGrade {
    /// Declared concepts the answer covered (validated against the rubric).
    pub strong: Vec<String>,
    /// Declared concepts the answer missed. Computed locally, not trusted.
    pub missing: Vec<String>,
    /// Declared misuses the answer walked into.
    pub misused: Vec<Command>,
    /// Model commentary, bounded to a sentence or two.
    pub notes: String,
    /// Labels the model produced that the item never declared.
    pub ignored: Vec<String>,
    /// Provider label that produced the verdict (`ollama:gemma4:e2b`,
    /// `openai:gpt-4o-mini`): who answered, not just which weights.
    pub model: String,
}

/// The grading prompt: question, declared concepts, declared misuses, answer.
/// Pure and bounded — no corpus text, so the prompt stays small and the rating
/// is about the answer rather than about retrieval quality.
pub fn build_grade_prompt(q: &QuizQuestion, answer: &str) -> String {
    let concepts = q.expects.join(" | ");
    let misuses: Vec<String> = q
        .misuse
        .iter()
        .map(|m| format!("{} => {}", m.cmd, m.intent))
        .collect();
    format!(
        "QUESTION:\n{}\n\nDECLARED CONCEPTS (the only labels allowed in `strong` and `missing`):\n{}\n\nDECLARED MISUSES (the only labels allowed in `misused`):\n{}\n\nCANDIDATE ANSWER:\n{}\n\nReply with exactly this JSON shape and nothing else:\n{{\"strong\":[<declared concepts the answer covers>],\"misused\":[<declared misuse labels the answer walks into>],\"notes\":\"<at most two sentences on what is wrong or missing, technical only>\"}}",
        q.question,
        if concepts.is_empty() { "(none)".to_string() } else { concepts },
        if misuses.is_empty() { "(none)".to_string() } else { misuses.join("\n") },
        if answer.trim().is_empty() { "(empty answer)".to_string() } else { answer.trim().to_string() },
    )
}

/// Parse a model reply into a validated [`LlmGrade`].
///
/// Defensive by design: models fence JSON, add prose, or invent labels. The
/// first balanced JSON object is extracted, every label is matched against the
/// declared rubric (case-insensitive, folded), unknown labels are reported in
/// `ignored`, and `missing` is recomputed locally. Nothing a model says can
/// introduce a concept the item never declared.
pub fn parse_grade(raw: &str, q: &QuizQuestion, model: &str) -> Result<LlmGrade, String> {
    let json = extract_json_object(raw)
        .ok_or_else(|| "model reply contained no JSON object".to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&json).map_err(|e| format!("model JSON did not parse: {e}"))?;

    let mut ignored: Vec<String> = Vec::new();
    let mut strong: Vec<String> = Vec::new();
    for label in string_list(&value, "strong") {
        match matched_concept(&q.expects, &label) {
            Some(canon) => {
                if !strong.contains(&canon) {
                    strong.push(canon);
                }
            }
            None => ignored.push(label),
        }
    }
    let mut misused: Vec<Command> = Vec::new();
    for label in string_list(&value, "misused") {
        match q.misuse.iter().find(|m| misuse_matches(m, &label)) {
            Some(c) => {
                if !misused.iter().any(|m| m.cmd == c.cmd) {
                    misused.push(c.clone());
                }
            }
            None => ignored.push(label),
        }
    }
    let mut missing: Vec<String> = q
        .expects
        .iter()
        .filter(|c| !strong.iter().any(|s| fold_eq(s, c)))
        .cloned()
        .collect();
    // The model may volunteer `missing` labels; only declared ones are kept, and
    // they can never remove a concept from the locally computed set.
    for label in string_list(&value, "missing") {
        match matched_concept(&q.expects, &label) {
            Some(canon) => {
                if !missing.contains(&canon) {
                    missing.push(canon);
                }
            }
            None => ignored.push(label),
        }
    }
    ignored.sort();
    ignored.dedup();
    let notes = value
        .get("notes")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(400)
        .collect::<String>();
    Ok(LlmGrade {
        strong,
        missing,
        misused,
        notes,
        ignored,
        model: model.to_string(),
    })
}

/// The first balanced `{...}` object in a reply, ignoring prose and code fences.
fn extract_json_object(raw: &str) -> Option<String> {
    let start = raw.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, b) in raw.as_bytes().iter().enumerate().skip(start) {
        let c = *b as char;
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(raw[start..=i].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn string_list(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Match a model label against a declared concept, tolerating case, whitespace
/// and plural folding but nothing more: a synonym is *not* a match, because
/// accepting one would let the model grade against its own vocabulary.
fn matched_concept(declared: &[String], label: &str) -> Option<String> {
    declared.iter().find(|d| fold_eq(d, label)).cloned()
}

/// Does a model label name this declared misuse?
///
/// Models routinely echo the whole rubric line (`pattern => why it is wrong`),
/// so the comparison accepts the pattern alone or with its reason attached. The
/// declared *pattern* is still what must match; the reason is annotation.
fn misuse_matches(declared: &Command, label: &str) -> bool {
    let pattern_only = |s: &str| s.split("=>").next().unwrap_or(s).to_string();
    fold_eq(&declared.cmd, &pattern_only(label)) || fold_eq(&declared.cmd, label)
}

fn fold_eq(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '.' | ',' | ';' | ':'))
            .to_ascii_lowercase()
    };
    let (x, y) = (norm(a), norm(b));
    x == y || fold_text(&x) == fold_text(&y)
}

/// Chat models ollama can serve, as advertised by `/api/tags`. A probe failure
/// is an empty list, never a panic: discovery is best-effort.
fn list_ollama_models(base_url: &str, timeout: Duration) -> Vec<String> {
    let Ok(body) = get_json(
        &format!("{}/api/tags", base_url.trim_end_matches('/')),
        timeout,
    ) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    value
        .get("models")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Choose a chat model from what the provider offers.
///
/// Embedding models are excluded (they cannot chat) and the preference order is
/// explicit, so the choice is reviewable rather than "whatever came first".
/// Small instruct families come first on purpose: filling a declared rubric is a
/// bounded JSON task, and a large model loads for minutes to do it. Set
/// `PHYSIS_LLM_MODEL` to override — that is the only way to pick a big model.
pub fn pick_chat_model(models: &[String]) -> Option<String> {
    const NOT_CHAT: [&str; 3] = ["embed", "nomic", "bge"];
    let is_chat = |m: &str| {
        !NOT_CHAT
            .iter()
            .any(|bad| m.to_ascii_lowercase().contains(bad))
    };
    const PREFERENCE: [&str; 6] = ["gemma", "llama", "phi", "mistral", "lfm", "qwen"];
    let candidates: Vec<&String> = models.iter().filter(|m| is_chat(m)).collect();
    for family in PREFERENCE {
        if let Some(m) = candidates
            .iter()
            .find(|m| m.to_ascii_lowercase().contains(family))
        {
            return Some((*m).clone());
        }
    }
    candidates.first().map(|m| (*m).clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cascade::classify_chat_failure;

    /// Live model tests are opt-in: a model server is not a build dependency,
    /// and a large model can stall a suite for minutes.
    fn live_enabled() -> bool {
        matches!(
            std::env::var("PHYSIS_LLM_LIVE").unwrap_or_default().trim(),
            "1" | "true" | "yes"
        )
    }
    use crate::corpus::test_support::temp_corpus;
    use crate::quiz::to_question;

    const ITEM: &str = "\
id: quiz.rust.shared-state\nkind: quiz\ntrack: rust\ntitle: Shared state\nquestion: How do you share mutable state between Tokio tasks?\nexpects:\n  - arc\n  - mutex\n  - channels\n  - ownership\nmisuse:\n  - arc mutex everywhere => serializes unrelated work\n";

    fn question() -> QuizQuestion {
        let dir = temp_corpus(&[("quiz/x.prim", ITEM)]);
        let corpus = Corpus::load(dir.path()).unwrap();
        to_question(corpus.by_id("quiz.rust.shared-state").unwrap())
    }

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn provider_resolution_prefers_explicit_keys_and_honours_off() {
        let root = std::path::Path::new("/tmp/tree");
        let off = Llm::from_env_map(
            root,
            &env(&[("PHYSIS_LLM", "off"), ("PHYSIS_OPENAI_KEY", "k")]),
        );
        assert_eq!(off.kind, ProviderKind::Off);
        assert!(!off.enabled());

        let openai = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_OPENAI_URL", "https://api.example.com/v1"),
                ("PHYSIS_OPENAI_KEY", "secret"),
                ("PHYSIS_OPENAI_MODEL", "gpt-4o-mini"),
            ]),
        );
        assert_eq!(openai.kind, ProviderKind::OpenAi);
        assert_eq!(openai.label(), "openai:gpt-4o-mini");
        assert_eq!(
            openai.embed_cache.as_deref(),
            Some(
                physis_store::StorePaths::new("/tmp/tree/.physis-next")
                    .embed_cache()
                    .as_path()
            )
        );

        let none = Llm::from_env_map(root, &env(&[("PHYSIS_OLLAMA_URL", "http://127.0.0.1:1")]));
        assert!(!none.enabled());
        assert!(none
            .probe()
            .unwrap_err()
            .contains("no LLM provider resolved"));
    }

    #[test]
    fn provider_presets_cover_the_declared_families() {
        let root = std::path::Path::new("/tmp/tree");

        let anthropic = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_LLM_PROVIDER", "anthropic"),
                ("PHYSIS_LLM_KEY", "k"),
            ]),
        );
        assert_eq!(anthropic.kind, ProviderKind::Anthropic);
        assert_eq!(anthropic.label(), "anthropic:claude-sonnet-4-5");

        let gemini = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_LLM_PROVIDER", "gemini"),
                ("GEMINI_API_KEY", "k"),
                ("PHYSIS_LLM_MODEL", "gemini-2.5-flash"),
            ]),
        );
        assert_eq!(gemini.kind, ProviderKind::Gemini);

        let openrouter = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_LLM_PROVIDER", "openrouter"),
                ("OPENROUTER_API_KEY", "k"),
                ("PHYSIS_LLM_MODEL", "deepseek/deepseek-chat"),
            ]),
        );
        assert_eq!(openrouter.kind, ProviderKind::OpenAi);
        assert_eq!(openrouter.label(), "openrouter:deepseek/deepseek-chat");

        let vllm = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_LLM_PROVIDER", "vllm"),
                ("PHYSIS_LLM_MODEL", "local-model"),
            ]),
        );
        assert_eq!(vllm.kind, ProviderKind::OpenAi);
        assert!(vllm.enabled());

        // Failures are named, never silent.
        let missing_key = Llm::from_env_map(root, &env(&[("PHYSIS_LLM_PROVIDER", "openai")]));
        assert_eq!(missing_key.kind, ProviderKind::Off);
        assert_eq!(missing_key.label(), "off:missing-key:openai");
        let unknown = Llm::from_env_map(root, &env(&[("PHYSIS_LLM_PROVIDER", "nope")]));
        assert_eq!(unknown.label(), "off:unknown-provider:nope");
    }

    #[test]
    fn prior_choice_still_wins_when_url_and_key_are_set() {
        let root = std::path::Path::new("/tmp/tree");
        let legacy = Llm::from_env_map(
            root,
            &env(&[
                ("PHYSIS_OPENAI_URL", "https://api.example.com/v1"),
                ("PHYSIS_OPENAI_KEY", "secret"),
                ("PHYSIS_OPENAI_MODEL", "gpt-4o-mini"),
            ]),
        );
        assert_eq!(legacy.kind, ProviderKind::OpenAi);
        assert_eq!(legacy.label(), "openai:gpt-4o-mini");
    }

    #[test]
    fn gemini_endpoint_keeps_the_key_out_of_the_url() {
        let env = |k: &str| match k {
            "PHYSIS_LLM_PROVIDER" => Some("gemini".to_string()),
            "GEMINI_API_KEY" => Some("secret".to_string()),
            "PHYSIS_LLM_MODEL" => Some("gemini-2.5-flash".to_string()),
            _ => None,
        };
        let (chat, label) = resolve_chat_provider(&env);
        let chat = chat.expect("gemini preset must resolve with a key");
        assert_eq!(label, "gemini:gemini-2.5-flash");
        assert!(
            chat.endpoint.ends_with(":generateContent"),
            "{}",
            chat.endpoint
        );
        assert!(
            !chat.endpoint.contains("key="),
            "the key must never be in the URL: {}",
            chat.endpoint
        );
        assert!(
            chat.auth_headers()
                .iter()
                .any(|(k, _)| k == "x-goog-api-key"),
            "auth must travel as a header"
        );
    }

    #[test]
    fn chat_model_pick_skips_embedding_models_and_prefers_a_known_family() {
        let models: Vec<String> = [
            "nomic-embed-text:latest",
            "qwen3.8-27b-q4:latest",
            "gemma4:e2b",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // Small instruct families win on purpose: this is a bounded JSON task.
        assert_eq!(pick_chat_model(&models).as_deref(), Some("gemma4:e2b"));
        assert_eq!(pick_chat_model(&["nomic-embed-text".to_string()]), None);
        assert_eq!(
            pick_chat_model(&["some-custom-model".to_string()]).as_deref(),
            Some("some-custom-model")
        );
    }

    #[test]
    fn the_prompt_carries_the_rubric_and_the_answer_only() {
        let q = question();
        let p = build_grade_prompt(&q, "I would wrap it in an Arc and a Mutex.");
        for declared in &q.expects {
            assert!(
                p.contains(declared.as_str()),
                "prompt lost concept {declared}"
            );
        }
        assert!(
            p.contains("arc mutex everywhere"),
            "prompt lost the misuse rubric"
        );
        assert!(p.contains("I would wrap it in an Arc and a Mutex."));
        assert!(p.len() < 2000, "prompt must stay small: {} chars", p.len());
        assert!(build_grade_prompt(&q, "  ").contains("(empty answer)"));
    }

    #[test]
    fn parsing_accepts_prose_and_fences_but_never_invents_concepts() {
        let q = question();
        let reply = concat!(
            "Sure, here you go:\n```json\n",
            r#"{"strong":["Arc","mutex","consensus algorithm"],"misused":["arc mutex everywhere"],"notes":"Channels and ownership are missing."}"#,
            "\n```"
        );
        let g = parse_grade(reply, &q, "test-model").expect("parses");
        assert_eq!(g.strong, vec!["arc".to_string(), "mutex".to_string()]);
        assert_eq!(
            g.missing,
            vec!["channels".to_string(), "ownership".to_string()]
        );
        assert_eq!(g.misused.len(), 1);
        assert_eq!(g.ignored, vec!["consensus algorithm".to_string()]);
        assert!(g.notes.contains("Channels and ownership"));
        assert_eq!(
            g.model, "test-model",
            "the caller-supplied provider label is reported"
        );
    }

    #[test]
    fn a_model_echoing_the_whole_rubric_line_still_counts_as_the_declared_misuse() {
        let q = question();
        let reply = r#"{"strong":["arc"],"misused":["arc mutex everywhere => serializes unrelated work"],"notes":""}"#;
        let g = parse_grade(reply, &q, "m").unwrap();
        assert_eq!(
            g.misused.len(),
            1,
            "echoed rubric line must match the declared misuse"
        );
        assert!(g.ignored.is_empty(), "{:?}", g.ignored);
        // A pattern that was never declared is still ignored, reason or not.
        let other = parse_grade(
            r#"{"strong":[],"misused":["global variables => shared state"],"notes":""}"#,
            &q,
            "m",
        )
        .unwrap();
        assert!(other.misused.is_empty());
        assert_eq!(other.ignored.len(), 1);
    }

    #[test]
    fn a_model_cannot_widen_or_shrink_the_declared_rubric() {
        let q = question();
        let reply = r#"{"strong":["raft","arc"],"missing":["raft","ownership"],"notes":""}"#;
        let g = parse_grade(reply, &q, "m").unwrap();
        assert_eq!(
            g.strong,
            vec!["arc".to_string()],
            "only declared concepts count"
        );
        assert!(g.ignored.contains(&"raft".to_string()));
        assert_eq!(
            g.missing,
            vec![
                "mutex".to_string(),
                "channels".to_string(),
                "ownership".to_string()
            ]
        );

        assert!(parse_grade("no json here", &q, "m").is_err());
        assert!(parse_grade("", &q, "m").is_err());
    }

    #[test]
    fn a_grading_call_without_a_provider_errors_instead_of_guessing() {
        let dir = temp_corpus(&[("quiz/x.prim", ITEM)]);
        let corpus = Corpus::load(dir.path()).unwrap();
        let q = to_question(corpus.by_id("quiz.rust.shared-state").unwrap());
        let mut llm = Llm::from_env_map(dir.path(), &env(&[("PHYSIS_LLM", "off")]));
        assert!(llm.grade(&q, "arc mutex").is_err());
        let r = crate::quiz::grade_with(&corpus, &q, "arc mutex", Some(&mut llm));
        assert_eq!(r.graded_by, "lexical");
        assert!(
            r.llm_error.is_some(),
            "the failed model call must be reported"
        );
    }

    /// Live provider test: skipped (with a reason) when nothing is reachable,
    /// never failed for the absence of a model. Run with
    /// `cargo test -p physis-interview --features llm live_ -- --nocapture`.
    ///
    /// Note: `Llm::from_env` may pick a chat model by asking `/api/tags`; set
    /// `PHYSIS_LLM_MODEL` to skip discovery.
    #[test]
    fn live_grading_uses_the_declared_rubric_when_a_provider_is_reachable() {
        if !live_enabled() {
            eprintln!("SKIP live_grading_uses_the_declared_rubric_when_a_provider_is_reachable: set PHYSIS_LLM_LIVE=1 to run live model tests");
            return;
        }
        let root = std::path::Path::new(".");
        let mut llm = Llm::from_env(root);
        let label = match llm.probe() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("SKIP live_grading: {e}");
                return;
            }
        };
        let dir = temp_corpus(&[("quiz/x.prim", ITEM)]);
        let corpus = Corpus::load(dir.path()).unwrap();
        let q = to_question(corpus.by_id("quiz.rust.shared-state").unwrap());

        let weak = "I would put it in an Arc and a Mutex and it just works.";
        let graded = crate::quiz::grade_with(&corpus, &q, weak, Some(&mut llm));
        assert_eq!(graded.graded_by, format!("llm:{label}"));
        assert!(
            graded.strong.iter().all(|s| q.expects.contains(s)),
            "invented concept"
        );
        assert!(
            graded.ignored.len() <= 3,
            "too many ignored labels: {:?}",
            graded.ignored
        );
        eprintln!(
            "LIVE grading {label}: strong={:?} missing={:?} misused={:?} ignored={:?} notes={:?}",
            graded.strong,
            graded.missing,
            graded
                .misused
                .iter()
                .map(|m| m.cmd.clone())
                .collect::<Vec<_>>(),
            graded.ignored,
            graded.notes
        );
    }

    /// Live semantic leg: a paraphrase with no shared keywords must still be
    /// ranked by the embedder, and the ids must come from the corpus.
    #[test]
    fn live_semantic_leg_ranks_a_paraphrase() {
        if !live_enabled() {
            eprintln!("SKIP live_semantic_leg_ranks_a_paraphrase: set PHYSIS_LLM_LIVE=1 to run live model tests");
            return;
        }
        let root = std::path::Path::new(".");
        let mut llm = Llm::from_env(root);
        // The corpus is only needed for its concept text, so a fixture stands in
        // for the real one here.
        let dir = temp_corpus(&[
            ("a.prim", "id: x.locks\nkind: rust\ntitle: Mutex\ninvariant: A mutex serializes access to the value it guards.\nanswer_30s: Guard the state.\n"),
            ("b.prim", "id: x.colors\nkind: design\ntitle: Colour palette\ninvariant: Colours are chosen from a palette.\nanswer_30s: Pick colours.\n"),
        ]);
        let corpus = Corpus::load(dir.path()).unwrap();
        match llm.semantic_rank(
            &corpus,
            "two tasks must not write the same value at once",
            2,
        ) {
            Ok(hits) => {
                assert!(!hits.is_empty());
                assert!(hits.iter().all(|h| corpus.by_id(&h.id).is_some()));
                assert!(hits[0].why[0].starts_with("semantic:"));
                eprintln!(
                    "LIVE semantic: {:?}",
                    hits.iter()
                        .map(|h| (h.id.clone(), h.why.clone()))
                        .collect::<Vec<_>>()
                );
            }
            Err(e) => eprintln!("SKIP live_semantic: {e}"),
        }
    }

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    fn cascade_slots(pairs: &[(&str, &str)]) -> Vec<CascadeSlot> {
        let get = map_env(pairs);
        resolve_chat_cascade(&get)
    }

    fn cascade_labels(slots: &[CascadeSlot]) -> Vec<&str> {
        slots.iter().map(CascadeSlot::provider).collect()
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
        let get = map_env(&[(
            "PHYSIS_LLM_PROVIDER_CASCADE",
            " OpenRouter , ,openai, ollama ",
        )]);
        assert_eq!(
            provider_cascade_names(&get),
            vec!["openrouter", "openai", "ollama"]
        );
        assert!(provider_cascade_names(&map_env(&[])).is_empty());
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
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
            ("PHYSIS_LLM_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "shared"),
        ]);
        assert_eq!(cascade_labels(&slots), vec!["openai", "anthropic"]);

        let seen = std::cell::RefCell::new(Vec::new());
        let report = run_chat_cascade(&slots, "hi", &|entry, _prompt| {
            seen.borrow_mut().push(entry.preset.clone());
            if entry.preset == "openai" {
                Err("http 500: down".to_string())
            } else {
                Ok("answer".to_string())
            }
        });
        assert_eq!(seen.into_inner(), vec!["openai", "anthropic"]);
        assert_eq!(report.attempt, Some(2));
        assert_eq!(report.provider.as_deref(), Some("anthropic:shared"));
        assert_eq!(report.reply.as_deref(), Some("answer"));
        assert_eq!(report.steps.len(), 2);
        assert_eq!(report.steps[0].outcome, "failure");
        assert_eq!(report.steps[0].reason, Some("http_5xx"));
        assert_eq!(report.steps[1].outcome, "success");
    }

    #[test]
    fn cascade_dedupes_identical_targets_keeping_first_position() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,openai"),
            ("PHYSIS_LLM_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "shared"),
        ]);
        assert_eq!(slots.len(), 1, "{:?}", cascade_labels(&slots));
        assert_eq!(slots[0].provider(), "openai");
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
            let slots = cascade_slots(&[
                ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
                ("PHYSIS_LLM_KEY", "k"),
                ("PHYSIS_LLM_MODEL", "shared"),
            ]);
            let report = run_chat_cascade(&slots, "hi", &|entry, _| {
                if entry.preset == "openai" {
                    Err(error.to_string())
                } else {
                    Ok("second".to_string())
                }
            });
            assert_eq!(report.steps[0].reason, Some(expected), "case {error}");
            assert_eq!(report.attempt, Some(2), "case {error}");
            assert_eq!(report.reply.as_deref(), Some("second"), "case {error}");
        }
    }

    #[test]
    fn cascade_empty_success_reply_is_a_failure_not_a_success() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
            ("PHYSIS_LLM_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "shared"),
        ]);
        let report = run_chat_cascade(&slots, "hi", &|_entry, _| Ok("   ".to_string()));
        assert!(!report.succeeded());
        assert_eq!(report.reply, None);
        assert_eq!(report.attempt, None);
        assert_eq!(report.steps.len(), 2);
        assert_eq!(report.steps[0].reason, Some("empty_reply"));
    }

    #[test]
    fn cascade_all_fail_reports_every_attempt_without_a_reply() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
            ("PHYSIS_LLM_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "shared"),
        ]);
        let report = run_chat_cascade(&slots, "hi", &|_entry, _| {
            Err("http 502: bad gateway".to_string())
        });
        assert!(!report.succeeded());
        assert_eq!(report.steps.len(), 2);
        assert!(report.steps.iter().all(|s| s.outcome == "failure"));
        assert_eq!(report.steps[0].reason, Some("http_5xx"));
        assert_eq!(report.steps[1].reason, Some("http_5xx"));
    }

    #[test]
    fn cascade_unresolved_entry_keeps_its_position_and_is_not_attempted() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai,anthropic"),
            ("ANTHROPIC_API_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "shared"),
        ]);
        assert!(
            matches!(slots[0], CascadeSlot::Unresolved { .. }),
            "{:?}",
            cascade_labels(&slots)
        );
        let seen = std::cell::RefCell::new(Vec::new());
        let report = run_chat_cascade(&slots, "hi", &|entry, _| {
            seen.borrow_mut().push(entry.preset.clone());
            Ok("ok".to_string())
        });
        assert_eq!(seen.into_inner(), vec!["anthropic"]);
        assert_eq!(report.attempt, Some(2));
        assert_eq!(report.steps[0].outcome, "failure");
        assert_eq!(report.steps[0].reason, Some("unresolved"));
    }

    #[test]
    fn cascade_unset_env_is_the_single_provider_path() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER", "openai"),
            ("PHYSIS_LLM_KEY", "k"),
            ("PHYSIS_LLM_MODEL", "solo"),
        ]);
        assert_eq!(slots.len(), 1);
        let CascadeSlot::Ready(entry) = &slots[0] else {
            panic!("expected a resolved provider")
        };
        assert_eq!(entry.label, "openai:solo");
        let report = run_chat_cascade(&slots, "hi", &|_entry, _| Ok("solo answer".to_string()));
        assert_eq!(report.attempt, Some(1));
        assert_eq!(report.steps.len(), 1);
    }

    #[test]
    fn cascade_per_entry_env_override_wins_over_the_global_value() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai"),
            ("PHYSIS_LLM_URL", "https://global.example/v1"),
            ("PHYSIS_LLM_URL_OPENAI", "https://entry.example/v1"),
            ("PHYSIS_LLM_KEY", "global-key"),
            ("PHYSIS_LLM_KEY_OPENAI", "entry-key"),
            ("PHYSIS_LLM_MODEL", "global-model"),
            ("PHYSIS_LLM_MODEL_OPENAI", "entry-model"),
        ]);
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
    fn cascade_reason_never_contains_the_secret() {
        let slots = cascade_slots(&[
            ("PHYSIS_LLM_PROVIDER_CASCADE", "openai"),
            ("PHYSIS_LLM_KEY", "super-secret-value"),
            ("PHYSIS_LLM_MODEL", "m"),
        ]);
        let report = run_chat_cascade(&slots, "hi", &|_entry, _| {
            Err("http 401: unauthorized".to_string())
        });
        let rendered = format!("{:?}", report.steps);
        assert!(!rendered.contains("super-secret-value"), "{rendered}");
    }
}
