//! External data ingestion: bounded fetch → pure parse → bridge-validated
//! emission, with honest receipts.
//!
//! The pipeline shape is fixed by `docs/plans/2026-11-15-connector-ingestion.md`:
//!
//! - **fetch** is bounded (byte ceiling + timeout, both naming their limit),
//!   cache-pinned (the parsed bytes are the evidence), and replayable
//!   offline via `--from-cache`.
//! - **parse** is pure: `json: &str` + a caller clock in, typed events out,
//!   fixture-tested against committed samples of the real feed. A record
//!   that fails validation is counted with its reason in the receipt, never
//!   silently dropped.
//! - **emit** writes observation rows through the store's append-only log.
//!   Geo sources go through `physis-geo::bridge` identity; plain sources
//!   carry typed `props`. Idempotence: re-ingesting an unchanged feed
//!   appends nothing (the `_if` append variants decide on existing rows).
//!
//! Nothing in this crate reads the network outside `fetch::fetch`, and no
//! test in the workspace performs a live network call: the HTTP boundary is
//! one function, everything else takes bytes.

pub mod celestrak;
pub mod comtrade;
pub mod crossref;
pub mod edgar;
pub mod eurostat;
pub mod fetch;
pub mod fx;
pub mod gdacs;
pub mod gleif;
pub mod ingest;
pub mod openfda;
pub mod pubmed;
pub mod receipt;
pub mod registry;
pub mod swpc;
pub mod usgs;
pub mod weather;
pub mod worldbank;

pub use receipt::IngestReceipt;
pub use registry::{EmitShape, LayerSpec, REGISTRY};
