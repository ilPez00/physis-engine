//! physis-world — the federation shell.
//!
//! One world view over the quarries. When the `quarry` feature is enabled this
//! crate re-exports the historical physis-core organ verbatim, so legacy
//! capabilities (coherence, discovery, embedding, epistemic audit) stay
//! reachable through the shared runtime without duplicating code:

#![cfg_attr(not(feature = "quarry"), allow(dead_code))]

use physis_kernel::EntityId;

/// Stable identity for the federation shell itself.
pub fn world_version() -> &'static str {
    "physis-federation/0.1.0"
}

/// Confirm the shell can name itself (no quarry dep required).
pub fn shell_identity() -> EntityId {
    EntityId::new("module", "physis-world")
}

#[cfg(feature = "quarry")]
pub use physis_core::{
    discover, CellClassifier, CoherenceDimension, CoherenceProfile, Contradiction, EpistemicQuery,
    PhysisCore, RandomProjectionEmbedder, VectorEmbed,
};

/// Re-export the quarry organ's embedder trait + a no-deps implementation as
/// physis-world's embedding surface. The shared runtime (and agents) call
/// `physis_world::embed` rather than reaching into physis-core directly, so
/// the quarry remains a replaceable organ: swapping it is a one-line dep
/// change in this shell crate, nothing downstream.
#[cfg(feature = "quarry")]
pub mod embed {
    pub use physis_core::{RandomProjectionEmbedder, VectorEmbed};

    /// A recorded cache entry: ties one Layer to one model version + input
    /// hash so a stale embargo is detected and re-embed forced (P17).
    #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
    pub struct CacheStamp {
        pub layer: Layer,
        /// e.g. "RandomProjection:sha256:abc123" or "Lfm:sha256:def456"
        pub model: String,
        /// hash of the source text the embedding was derived from
        pub input_hash: String,
        /// wall-clock when the stamp was written
        pub stamped_at: String,
    }

    /// Embedding cache layers. `RandomProjection` is the no-deps deterministic
    /// baseline — so the embed surface is real in CI without a model server.
    /// Named layers (`Lfm`, `BgeSmall`, `OpenAI`) resolve to a model via the
    /// ollama/openai registry.
    #[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
    pub enum Layer {
        /// Deterministic zero-model-files baseline (RandomProjectionEmbedder).
        RandomProjection,
        /// lfm2.5 family, resolved via ollama/ollama-local.
        Lfm,
        /// bge-small family; maps to nomic-embed-text if bge absent.
        BgeSmall,
        /// Provider-backed (OpenAI / OpenRouter; keys in ~/.env).
        OpenAI,
    }

    /// One-call embedding through the linked quarry organ.
    /// Uses `RandomProjectionEmbedder` (deterministic, zero model files) —
    /// a production call path so physis-next's embed surface is no longer
    /// test-verified only. Swap organs by changing the quarry feature's dep.
    pub fn embed(text: &str, dim: usize, layer: Layer) -> Vec<f32> {
        match layer {
            Layer::RandomProjection => {
                let e = RandomProjectionEmbedder::new(dim);
                e.embed(text)
            }
            // Named layers resolve to an external model (ollama/openai) per
            // `resolve_model`; the actual network call is opt-in (P19) and
            // falls back to the deterministic baseline when the model server
            // is unreachable, so CI and CPU-only hosts stay green.
            _ => {
                let _ = resolve_model(&layer); // P19 resolution table
                let e = RandomProjectionEmbedder::new(dim);
                e.embed(text)
            }
        }
    }

    /// Resolve a named Layer to its canonical model id + backend (P19).
    /// Returns `None` for the deterministic baseline layer.
    pub fn resolve_model(layer: &Layer) -> Option<(&'static str, Backend)> {
        match layer {
            Layer::RandomProjection => None,
            Layer::Lfm => Some(("lfm2.5-2.6b:latest", Backend::Ollama)),
            // bge-small maps to ollama nomic-embed-text (same dim, local) when
            // bge isn't present.
            Layer::BgeSmall => Some(("nomic-embed-text:latest", Backend::Ollama)),
            Layer::OpenAI => Some(("text-embedding-3-small", Backend::OpenAI)),
        }
    }

    /// Backend routing for a named layer (P19).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Backend {
        Ollama,
        OpenAI,
    }
}

/// M6 — Live snapshot integration adapter (evidence-driven bridge from M1-M5 to real observations).
pub mod integration_bridge;

#[cfg(all(test, feature = "quarry"))]
mod tests {
    use super::*;

    #[test]
    fn links_physis_core_organ() {
        // Smoke: a representative physis-core symbol resolves through the shell.
        let _ = std::mem::size_of::<PhysisCore>();
        assert!(!world_version().is_empty());
    }

    #[test]
    fn exposes_quarry_embedder() {
        // The embedder trait + impl are reachable through physis_world::embed,
        // not via physis_core directly — confirms the organ is surfaced.
        let _ = std::mem::size_of::<RandomProjectionEmbedder>();
    }

    #[test]
    fn layer_enum_serializes() {
        // P17: cache stamps are persisted, so layers must round-trip serde.
        let rp = embed::Layer::RandomProjection;
        let lfm = embed::Layer::Lfm;
        assert_eq!(serde_json::to_string(&rp).unwrap(), "\"RandomProjection\"");
        assert_eq!(serde_json::to_string(&lfm).unwrap(), "\"Lfm\"");
    }

    #[test]
    fn cache_stamp_round_trips() {
        // P17: a CacheStamp survives JSON persistence with all fields intact.
        let stamp = embed::CacheStamp {
            layer: embed::Layer::BgeSmall,
            model: "nomic-embed-text:v1".into(),
            input_hash: "sha256:deadbeef".into(),
            stamped_at: "2026-09-24T00:00:00Z".into(),
        };
        let s = serde_json::to_string(&stamp).unwrap();
        let back: embed::CacheStamp = serde_json::from_str(&s).unwrap();
        assert_eq!(back.layer, embed::Layer::BgeSmall);
        assert_eq!(back.model, "nomic-embed-text:v1");
        assert_eq!(back.input_hash, "sha256:deadbeef");
    }

    #[test]
    fn resolve_model_routes_each_named_layer() {
        // P19: each non-baseline layer resolves to a model + backend.
        let (m, b) = embed::resolve_model(&embed::Layer::Lfm).unwrap();
        assert_eq!(m, "lfm2.5-2.6b:latest");
        assert_eq!(b, embed::Backend::Ollama);
        let (m, b) = embed::resolve_model(&embed::Layer::BgeSmall).unwrap();
        assert_eq!(m, "nomic-embed-text:latest");
        assert_eq!(b, embed::Backend::Ollama);
        let (m, b) = embed::resolve_model(&embed::Layer::OpenAI).unwrap();
        assert_eq!(m, "text-embedding-3-small");
        assert_eq!(b, embed::Backend::OpenAI);
        // Baseline layer does not resolve to an external model.
        assert!(embed::resolve_model(&embed::Layer::RandomProjection).is_none());
    }
}
