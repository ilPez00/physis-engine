//! The declared layer registry: which external sources exist, what they may
//! emit, and the ceilings they operate under.
//!
//! This is the mechanism that makes hitting `physis_geo::Limits::max_layers`
//! (8) a named decision rather than an accident: a layer not declared here
//! cannot be ingested, and adding a declaration is a reviewable commit.

use serde::{Deserialize, Serialize};

/// How a source's records become observation rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmitShape {
    /// Rows with subject `geo:{provider}:{layer}:{native_id}` and a
    /// serialized [`physis_geo::GeoObservation`] body, validated through
    /// `physis_geo::bridge`.
    Geo,
    /// Rows with subject `ext:{provider}:{native_id}` and typed `props`.
    /// Not every source is geo; the props schema is the plain twin of the
    /// bridge's `canonical_subject` check.
    Plain,
}

/// One declared external source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerSpec {
    /// Provider namespace in the subject key, e.g. `usgs`, `open-meteo`.
    pub provider: &'static str,
    /// Layer name inside the provider, e.g. `quakes`, `weather`.
    pub layer: &'static str,
    pub emit: EmitShape,
    /// Minimum seconds between live re-fetches. ToS-respecting cadence: the
    /// ingest verb refuses to re-fetch sooner and says so; `--from-cache`
    /// replay is always available regardless.
    pub min_refetch_secs: u64,
    /// Byte ceiling for this source's responses. Over-limit is a refusal
    /// that names the limit, never a silent cut.
    pub max_bytes: usize,
}

/// The declared layers, in ingestion order. Six of the eight
/// `max_layers` slots are claimed; `flight` and `transit` are reserved for
/// the operator picks recorded in the real-data-layers plan (OpenSky
/// account, Overpass/OSRM self-host).
pub const REGISTRY: &[LayerSpec] = &[
    LayerSpec {
        provider: "usgs",
        layer: "quakes",
        emit: EmitShape::Geo,
        min_refetch_secs: 60,
        max_bytes: 4 * 1024 * 1024,
    },
    LayerSpec {
        provider: "open-meteo",
        layer: "weather",
        emit: EmitShape::Plain,
        min_refetch_secs: 900,
        max_bytes: 1024 * 1024,
    },
    LayerSpec {
        provider: "ecb-fx",
        layer: "fx",
        emit: EmitShape::Plain,
        min_refetch_secs: 3600,
        max_bytes: 64 * 1024,
    },
    LayerSpec {
        provider: "worldbank",
        layer: "macro",
        emit: EmitShape::Plain,
        min_refetch_secs: 86_400,
        max_bytes: 1024 * 1024,
    },
    LayerSpec {
        provider: "sec-edgar",
        layer: "company",
        emit: EmitShape::Plain,
        min_refetch_secs: 3600,
        max_bytes: 4 * 1024 * 1024,
    },
    LayerSpec {
        provider: "swpc",
        layer: "space",
        emit: EmitShape::Plain,
        min_refetch_secs: 1800,
        max_bytes: 256 * 1024,
    },
    LayerSpec {
        provider: "crossref",
        layer: "works",
        emit: EmitShape::Plain,
        min_refetch_secs: 5,
        max_bytes: 1024 * 1024,
    },
    LayerSpec {
        provider: "gdacs",
        layer: "events",
        emit: EmitShape::Geo,
        min_refetch_secs: 300,
        max_bytes: 2 * 1024 * 1024,
    },
    LayerSpec {
        provider: "celestrak",
        layer: "sats",
        emit: EmitShape::Plain,
        min_refetch_secs: 7200,
        max_bytes: 2 * 1024 * 1024,
    },
    LayerSpec {
        provider: "eurostat",
        layer: "stats",
        emit: EmitShape::Plain,
        min_refetch_secs: 86400,
        max_bytes: 2 * 1024 * 1024,
    },
    LayerSpec {
        provider: "openfda",
        layer: "drug",
        emit: EmitShape::Plain,
        min_refetch_secs: 3600,
        max_bytes: 2 * 1024 * 1024,
    },
    LayerSpec {
        provider: "comtrade",
        layer: "trade",
        emit: EmitShape::Plain,
        // UN Comtrade's free preview tier: 500 calls/day per IP, so one
        // query an hour is well inside it and still lets a screen be
        // rebuilt on the same day as a correction.
        min_refetch_secs: 3600,
        max_bytes: 4 * 1024 * 1024,
    },
    LayerSpec {
        provider: "comtrade",
        layer: "areas",
        emit: EmitShape::Plain,
        // A reference table: the M49 code list changes when the UN admits a
        // member, not when trade is revised.
        min_refetch_secs: 30 * 86_400,
        max_bytes: 1024 * 1024,
    },
    LayerSpec {
        provider: "comtrade",
        layer: "hs",
        emit: EmitShape::Plain,
        // The HS nomenclature: revised when the WCO amends it, not when trade
        // is revised. 1.9 MB, so the ceiling is raised rather than truncated.
        min_refetch_secs: 30 * 86_400,
        max_bytes: 4 * 1024 * 1024,
    },
    LayerSpec {
        provider: "gleif",
        layer: "entities",
        emit: EmitShape::Plain,
        min_refetch_secs: 3600,
        max_bytes: 4 * 1024 * 1024,
    },
    LayerSpec {
        provider: "pubmed",
        layer: "citations",
        emit: EmitShape::Plain,
        // E-utilities polite tier: 3 req/s; the cadence floor keeps a
        // loop well inside it.
        min_refetch_secs: 1,
        max_bytes: 256 * 1024,
    },
];

/// Look up a declared layer. Unknown provider/layer pairs are refused by
/// the caller with the full registry printed, so the refusal teaches the
/// operator what *is* available.
pub fn lookup(provider: &str, layer: &str) -> Option<&'static LayerSpec> {
    REGISTRY
        .iter()
        .find(|s| s.provider == provider && s.layer == layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_finds_declared_layers_only() {
        assert!(lookup("usgs", "quakes").is_some());
        assert!(lookup("usgs", "weather").is_none());
        assert!(lookup("open-meteo", "weather").is_some());
    }

    #[test]
    fn registry_respects_the_two_ceilings() {
        // The engine's max_layers=8 ceiling applies to GEO subjects only
        // (physis_geo::Limits gates the theatre's layers); plain ext:
        // subjects never consume those slots. The correction receipt in
        // CURRENT.md records the earlier conflation of the two.
        let geo_layers = REGISTRY.iter().filter(|s| s.emit == EmitShape::Geo).count();
        let plain_layers = REGISTRY.len() - geo_layers;
        assert!(
            geo_layers <= 8,
            "geo declarations exceed the engine's max_layers ceiling"
        );
        assert!(
            plain_layers <= 24,
            "plain declarations exceed the review cap"
        );
        // Every declared layer is unique in (provider, layer).
        let mut seen = std::collections::BTreeSet::new();
        for s in REGISTRY {
            assert!(seen.insert((s.provider, s.layer)), "duplicate declaration");
        }
        assert!(geo_layers >= 1);
    }

    #[test]
    fn every_declared_layer_has_a_nonzero_ceiling_and_cadence() {
        for s in REGISTRY {
            assert!(s.max_bytes > 0, "{} ceiling unset", s.provider);
            assert!(s.min_refetch_secs > 0, "{} cadence unset", s.provider);
        }
    }
}
