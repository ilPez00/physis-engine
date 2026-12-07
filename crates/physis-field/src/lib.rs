//! # physis-field — sparse relational cognition
//!
//! A small, deterministic semantic field over a typed concept graph:
//!
//! * **activation** — several concepts at once, spreading through declared
//!   relations, with decay, degree damping, a hard step budget, and a separate
//!   inhibition map;
//! * **structural mapping** — relational correspondence between bounded
//!   subgraphs, systematicity, candidate inferences, mismatch reporting, and an
//!   explicit `AnalogyKind` (geometric / functional / causal / structural);
//! * **incremental updates** — `observe_delta` applies graph changes and
//!   re-runs the last seed set without retraining;
//! * **provenance and uncertainty** — every assertion carries an origin and a
//!   source; inferred candidates are never promoted to observed facts.
//!
//! The crate is a *projection* over a concept graph. It does not mutate
//! Physis's canonical observation log; an adapter can feed canonical entities
//! and relations in, but the field's activation and mapping state are derived.
//!
//! ## Research provenance / licences
//!
//! * **SME4** (Forbus et al., Northwestern University, BSD-2-Clause): the
//!   structural-mapping ideas. No SME4 code was copied; the implementation is
//!   original Rust over this crate's graph.
//! * **Nengo SPA** (Applied Brain Research, GPLv2): semantic superposition,
//!   associative memory, competition and contextual action-selection ideas.
//!   No GPLv2 code was copied; the field is an original sparse activation
//!   process, not a neural simulation.
//! * **Model2Vec** (MIT): evaluated as a candidate-generation option only. No
//!   model weights or code are bundled.
//! * **NextKB** (CC BY 4.0) and **ConceptNet** (data CC BY-SA 4.0): neither
//!   dataset is bundled. The demo data is hand-authored under CC0-1.0 and
//!   carries an explicit source id. Any future import must keep attribution and
//!   the share-alike obligation separate from this Apache-2.0 crate.
//! * **SQHN**: no licence file was found at the inspected source; study only,
//!   no code or data copied.
//! * **MobileCLIP** (code MIT; weights checked separately): not integrated.

pub mod bench;
pub mod demo;
pub mod field;
pub mod graph;
pub mod mapping;
pub mod rules;

pub use bench::{run as run_benchmark, BenchmarkReport};
pub use field::{
    predicate_weight, relation_class, ActivationReport, ActiveConcept, DeltaReport, Field,
    FieldConfig, FieldSnapshot, GraphDelta, Interpretation, RelationClass, SupportHop, SupportPath,
};
pub use graph::{Assertion, Concept, ConceptGraph, Origin, Source};
pub use mapping::{
    map_structure, AnalogyKind, Correspondence, EdgeMatch, Inference, Mapping, Mismatch,
};
