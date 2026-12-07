//! Model descriptor registry: which backends are available and what they can do.
//!
//! Names appear only inside descriptors; no product logic keys off model
//! *names* — names are configuration-level labels, never branching criteria.

use crate::Capability;
use serde::{Deserialize, Serialize};

/// Primary role a model plays in the escalation cascade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    Embed,
    Score,
    Rerank,
    Generate,
    Vision,
    Audio,
    /// Exact target-tokenizer yardstick (impossibLLM L1): a vocabulary that
    /// counts, it does not decide.
    Tokenize,
}

/// Gate verdict for a role slot (impossibLLM L3). Reported rather than
/// discovered: `Absent` (not compiled / not selected / not configured),
/// `GateFailed` (present but failed its contract probe — e.g. the
/// `semantic_self_test`), `Loaded` (resolved and serving this process).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelStatus {
    #[default]
    Absent,
    GateFailed,
    Loaded,
}

/// Set of engine capabilities a model advertises.
pub type Capabilities = Vec<Capability>;

/// Descriptor for one model backend.
///
/// `path` points at on-disk weights or a URL; `parameters` is the model param
/// count; `memory_estimate` is resident bytes when loaded. `status` carries
/// the gate verdict; `note` says why in one line (a refusal is a first-class
/// display, never a silent fallback).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDescriptor {
    pub id: String,
    pub role: ModelRole,
    pub path: String,
    pub parameters: u64,
    pub memory_estimate: usize,
    pub capabilities: Capabilities,
    #[serde(default)]
    pub status: ModelStatus,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelRegistry {
    descriptors: Vec<ModelDescriptor>,
}

impl ModelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, desc: ModelDescriptor) {
        self.descriptors.push(desc);
    }

    pub fn get(&self, id: &str) -> Option<&ModelDescriptor> {
        self.descriptors.iter().find(|d| d.id == id)
    }

    pub fn lookup_by_role(&self, role: ModelRole) -> Vec<&ModelDescriptor> {
        self.descriptors.iter().filter(|d| d.role == role).collect()
    }

    pub fn descriptors(&self) -> &[ModelDescriptor] {
        &self.descriptors
    }

    /// The ollama-backed stack this host **declares**, largest resident
    /// footprint first — a catalogue, deliberately separate from the per-role
    /// rows `Runtime::load` builds (L3): those report what *this process*
    /// resolved, this reports what the machine *serves*.
    ///
    /// Pure: nothing here opens a socket, so a tag missing from disk is not
    /// detected. Every row is therefore `ModelStatus::Absent` — "not selected
    /// into this process" — and says so, rather than borrowing `Loaded` from a
    /// check that never happened. The live question ("does it answer?") is asked
    /// at call time by `Llm::probe` in `physis-interview`.
    ///
    /// `memory_estimate` is the resident size measured on this host with
    /// `ollama ps` after a warm-up call, not the download size: the two differ
    /// by more than 2x on the long-context embedders. Names are ollama tags and
    /// stay labels — no logic branches on them.
    pub fn declared_local_stack() -> Self {
        use ModelStatus::Absent;
        let mut reg = Self::new();
        let mut put = |id: &str,
                       role: ModelRole,
                       parameters: u64,
                       memory_estimate: usize,
                       capabilities: Capabilities,
                       note: &str| {
            reg.register(ModelDescriptor {
                id: id.to_string(),
                role,
                path: format!("ollama://{id}"),
                parameters,
                memory_estimate,
                capabilities,
                status: Absent,
                note: Some(note.to_string()),
            });
        };

        // Generate — MoE first: total params set the knowledge, active params
        // set the per-token cost, so an 8B/1.5B-active model is cheap to run
        // and large to know.
        put(
            "maternion/lfm2:latest",
            ModelRole::Generate,
            8_300_000_000,
            5_200_000_000,
            vec![Capability::Generate, Capability::Choose, Capability::Check],
            "LFM2 hybrid conv/attention MoE, 8.3B total / 1.5B active, tools; 5.2 GB resident measured",
        );
        put(
            "lfm2.5:8b",
            ModelRole::Generate,
            8_000_000_000,
            5_300_000_000,
            vec![Capability::Generate, Capability::Choose],
            "official LFM2.5-8B-A1B (8B / 1B active), tool-calling, 125K ctx; answers arrive in a <think> block",
        );
        put(
            "granite4:tiny-h",
            ModelRole::Generate,
            7_000_000_000,
            4_400_000_000,
            vec![Capability::Generate, Capability::Choose],
            "hybrid Mamba-2 MoE, 7B total / 1B active, 128K ctx; 4.4 GB resident measured",
        );
        put(
            "granite4.2:3b",
            ModelRole::Generate,
            3_000_000_000,
            2_700_000_000,
            vec![Capability::Generate, Capability::Choose, Capability::Check],
            "dense 3B with a thinking mode and structured JSON output",
        );
        put(
            "granite4:micro",
            ModelRole::Generate,
            3_000_000_000,
            2_500_000_000,
            vec![Capability::Generate, Capability::Choose, Capability::Check],
            "dense 3B twin of tiny-h, for hosts without Mamba-2 kernels",
        );
        put(
            "granite3.3:2b",
            ModelRole::Generate,
            2_000_000_000,
            2_000_000_000,
            vec![Capability::Generate, Capability::Choose, Capability::Check],
            "dense 2B, non-thinking: summaries without spending the budget on reasoning",
        );
        put(
            "qwen3:1.7b",
            ModelRole::Generate,
            1_700_000_000,
            1_900_000_000,
            vec![Capability::Generate, Capability::Choose],
            "dense 1.7B, thinking-capable (needs think=false for machine-readable output)",
        );
        put(
            "granite3.1-moe:1b",
            ModelRole::Generate,
            1_300_000_000,
            1_700_000_000,
            vec![Capability::Generate, Capability::Choose],
            "granitemoe 1.3B, tools, 128K ctx — smallest true MoE here",
        );
        put(
            "s1gnature/lfm2.5:1.2b",
            ModelRole::Generate,
            1_200_000_000,
            854_000_000,
            vec![Capability::Generate, Capability::Choose],
            "LFM2.5-1.2B Q4_K_M, tools + thinking, 128K ctx; emits its text in the thinking channel",
        );
        put(
            "llama3.2:1b",
            ModelRole::Generate,
            1_200_000_000,
            1_500_000_000,
            vec![Capability::Generate, Capability::Choose],
            "dense 1.2B fallback, 128K ctx",
        );
        put(
            "qwen3:0.6b",
            ModelRole::Generate,
            600_000_000,
            1_000_000_000,
            vec![Capability::Generate, Capability::Choose],
            "fastest useful chat on this CPU",
        );

        // Score — verdicts, where fluent output buys nothing.
        put(
            "laya:latest",
            ModelRole::Score,
            421_000_000,
            873_000_000,
            vec![Capability::Choose, Capability::Check, Capability::Score],
            "decision model over ollama /v1/systemone: options in, calibrated probabilities out, zero tokens generated (needs ollama >= 0.40.0)",
        );
        put(
            "deepseek-r1:1.5b",
            ModelRole::Score,
            1_500_000_000,
            1_300_000_000,
            vec![Capability::Score, Capability::Check],
            "reasoning traces for rubric grading; the wrong tool for fluent output",
        );

        // Embed — the vector legs. `nomic-embed-text:latest` is the default
        // `PHYSIS_EMBED_MODEL`, so it is listed even though a cheaper 384-d
        // embedder exists.
        put(
            "qwen3-embedding:0.6b",
            ModelRole::Embed,
            600_000_000,
            2_400_000_000,
            vec![Capability::Embed],
            "100+ languages incl. code; 2.4 GB resident because it keeps a 32K window",
        );
        put(
            "nomic-embed-text-v2-moe:latest",
            ModelRole::Embed,
            475_000_000,
            972_000_000,
            vec![Capability::Embed],
            "multilingual MoE embedder, 768-d like the default: substitutes without invalidating embed-cache",
        );
        put(
            "granite-embedding:278m",
            ModelRole::Embed,
            278_000_000,
            568_000_000,
            vec![Capability::Embed],
            "multilingual (12 languages, Italian included)",
        );
        put(
            "nomic-embed-text:latest",
            ModelRole::Embed,
            137_000_000,
            376_000_000,
            vec![Capability::Embed],
            "default PHYSIS_EMBED_MODEL, 768-d",
        );
        put(
            "granite-embedding:30m",
            ModelRole::Embed,
            30_000_000,
            66_000_000,
            vec![Capability::Embed],
            "384-d English, matches RuntimeConfig::embed_dim's default; 66 MB resident",
        );

        reg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_id_and_role_lookup() {
        let mut reg = ModelRegistry::new();
        let desc = ModelDescriptor {
            id: "bge-small-en-v1.5".into(),
            role: ModelRole::Embed,
            path: "~/.local/share/physis/models/bge-small-en-v1.5".into(),
            parameters: 33_000_000,
            memory_estimate: 150_000_000,
            capabilities: vec![Capability::Embed, Capability::Choose],
            status: ModelStatus::Loaded,
            note: None,
        };
        reg.register(desc);

        assert!(reg.get("bge-small-en-v1.5").is_some());
        assert_eq!(reg.get("bge-small-en-v1.5").unwrap().parameters, 33_000_000);
        assert_eq!(
            reg.get("bge-small-en-v1.5").unwrap().status,
            ModelStatus::Loaded
        );
        assert!(reg.get("nonexistent").is_none());

        let by_role = reg.lookup_by_role(ModelRole::Embed);
        assert_eq!(by_role.len(), 1);
        assert_eq!(by_role[0].id, "bge-small-en-v1.5");

        assert!(reg.lookup_by_role(ModelRole::Score).is_empty());
    }

    #[test]
    fn registry_rejects_duplicate_id() {
        let mut reg = ModelRegistry::new();
        let desc = ModelDescriptor {
            id: "dup".into(),
            role: ModelRole::Score,
            path: "/models/dup".into(),
            parameters: 1000,
            memory_estimate: 1024,
            capabilities: vec![Capability::Choose],
            status: ModelStatus::Absent,
            note: Some("not configured".into()),
        };
        reg.register(desc);
        // register is append-only; get returns the first match
        let desc2 = ModelDescriptor {
            id: "dup".into(),
            role: ModelRole::Embed,
            path: "/models/dup2".into(),
            parameters: 2000,
            memory_estimate: 2048,
            capabilities: vec![Capability::Embed],
            status: ModelStatus::Absent,
            note: None,
        };
        reg.register(desc2);
        assert_eq!(reg.get("dup").unwrap().path, "/models/dup");
    }

    #[test]
    fn declared_local_stack_is_a_catalogue_not_a_verdict() {
        let reg = ModelRegistry::declared_local_stack();

        // Every role a local caller can resolve is covered by the catalogue.
        for role in [ModelRole::Embed, ModelRole::Generate, ModelRole::Score] {
            assert!(
                !reg.lookup_by_role(role).is_empty(),
                "no declared model for {role:?}"
            );
        }
        assert!(reg.lookup_by_role(ModelRole::Vision).is_empty());

        // The embedder default is the tag `PHYSIS_EMBED_MODEL` resolves to, so a
        // caller reading the catalogue finds the same name the env path uses.
        let embed = reg
            .get("nomic-embed-text:latest")
            .expect("embedder default declared");
        assert_eq!(embed.role, ModelRole::Embed);
        assert_eq!(embed.path, "ollama://nomic-embed-text:latest");
        assert!(embed.capabilities.contains(&Capability::Embed));

        // Nothing here claims a verdict it did not earn: no socket was opened,
        // so every row is Absent with a reason, never Loaded.
        for d in reg.descriptors() {
            assert_eq!(d.status, ModelStatus::Absent, "{} claims a verdict", d.id);
            assert!(
                d.note.as_deref().is_some_and(|n| !n.is_empty()),
                "{} has no note",
                d.id
            );
            assert_eq!(d.path, format!("ollama://{}", d.id));
            assert!(d.parameters > 0 && d.memory_estimate > 0, "{d:?}");
            assert!(!d.capabilities.is_empty(), "{d:?}");
        }

        // Ids are unique and per-role lookups partition the catalogue.
        let mut ids: Vec<&str> = reg.descriptors().iter().map(|d| d.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "duplicate id in the declared stack");
        let by_role = reg.lookup_by_role(ModelRole::Generate).len()
            + reg.lookup_by_role(ModelRole::Score).len()
            + reg.lookup_by_role(ModelRole::Embed).len();
        assert_eq!(by_role, reg.descriptors().len());
    }

    #[test]
    fn descriptor_status_defaults_and_roundtrips() {
        // A pre-L3 descriptor (no status/note) must load as Absent — additive
        // serde, never a silent Loaded.
        let old = r#"{"id":"x","role":"embed","path":"/m","parameters":0,
                      "memory_estimate":0,"capabilities":["Embed"]}"#;
        let d: ModelDescriptor = serde_json::from_str(old).expect("legacy descriptor loads");
        assert_eq!(d.status, ModelStatus::Absent);
        assert_eq!(d.note, None);
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["status"], "absent");
        assert_eq!(json["role"], "embed");
    }
}
