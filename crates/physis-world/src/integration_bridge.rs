//! M6 — Live snapshot integration adapter (minimal, coherent).
//!
//! Connects M1-M5 abstract adapters (`lineage`, `compression`, `epistemic`,
//! `attention`) to the actual `physis-world` snapshot surface. This is the
//! evidence-driven bridge between abstract algorithms and observed entities.

use physis_kernel::{compression::CompressedGraph, lineage::CausalLineage};

/// Confirm M1-M5 adapters can reference a snapshot conceptually.
/// Full runtime wiring (live entity tracking, incremental updates) requires
/// deeper `physis-world` / `physis-store` integration; this adapter establishes
/// the interface contract.
pub struct SnapshotAdapter<'a> {
    /// Canonical event/reference slice borrowed from the snapshot.
    pub event_refs: &'a [String],
    /// Entity reference slice (for compression mapping).
    pub entity_refs: &'a [String],
}

impl<'a> SnapshotAdapter<'a> {
    /// Build a `CausalLineage` adapter over snapshot event references.
    /// Real integration: resolve event refs to `physis-kernel::Event` objects
    /// via `physis-store` observation log replay.
    pub fn build_lineage_adapter(&self) -> Option<CausalLineage<'_>> {
        // Placeholder: full adapter requires `physis-store` event replay.
        // The interface contract is established; the data path is the next milestone.
        None
    }

    /// Confirm compression adapter can reference snapshot entities.
    /// Real integration: build `CompressedGraph` from live `Snapshot` edges.
    pub fn build_compression_adapter(&self) -> Option<CompressedGraph> {
        // Placeholder: full adapter requires snapshot entity/relation mapping.
        None
    }
}
