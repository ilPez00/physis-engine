//! physis-discover: deterministic repository discovery.
//!
//! Filesystem, Cargo metadata, code symbols, tests, git. Every finding is an
//! Observation; interpretation happens above.
//!
//! Rust is parsed with `syn` (see [`scan`]); TypeScript and Python are parsed
//! with tree-sitter (see [`lang`]). Both emit the same subject grammar, so the
//! graph, liveness and freshness machinery in `physis-query` is unchanged by
//! which grammar produced an observation — only the `source` differs, and it
//! always names the real language.

pub mod activity;
pub mod document;
pub mod email;
pub mod exclude;
pub mod host;
pub mod lang;
pub mod office;
pub mod scan;
pub mod semantic;
pub mod span;

pub use activity::{collect_activity, ActivityCensus, ACTIVITY_SOURCE};
pub use document::{is_pdf, passages as pdf_passages_of_text, pdf_passages};
pub use email::is_email;
pub use exclude::{glob_match, Exclude, Excludes};
pub use host::{collect_host, HostCensus, HOST_SOURCE};
pub use lang::{language_of, Lang};
pub use office::is_office;
pub use scan::{
    content_fingerprint, discover_tree, discover_tree_with_blobs, is_build_output_dir,
    is_credential_name, rust_function_end_line, BlobCaps, DiscoverConfig, Discovered, ScanState,
};
pub use span::{symbol_kind, symbol_span, symbol_span_of_kind, SymbolKind, SymbolSpan};
