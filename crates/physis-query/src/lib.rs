//! physis-query: deterministic answers over the observed world.
//!
//! Token rule (salvaged from `physis-core src/rag.rs count_tokens` +
//! token-fixed pack): context packets are greedily packed to a hard budget,
//! so agent prompts are deterministic and overflow-proof.
//! Receipt: `migrations/receipts/token_budget.yaml`.

pub mod aggregate;
pub mod biography;
pub mod bitemporal;
pub mod budget;
pub mod claims;
pub mod compose;
pub mod contradictions;
pub mod diff;
pub mod engine;
pub mod er;
pub mod expiry;
pub mod freshness;
pub mod ingest;
pub mod lfmtokens;
pub mod orphans;
pub mod tms;
pub mod whatif;

pub use budget::{count_tokens, pack_sections, RepresentationCost};
pub use compose::{compose, ComposeInput, ComposeOp, ComposeReport, EvidenceClass, LexicalOverlap};
/// Which ontology layer the fold ran. Part of the persisted snapshot cache
/// key: with `owl` the fold also materializes a closure and can report
/// entailed edges and diagnostics, so a cache written by one mode must not be
/// served in the other (ONT-02).
pub const REASONING_MODE: &str = if cfg!(feature = "owl") {
    "reasoning=owl"
} else {
    "reasoning=typed"
};

pub use engine::{
    build_snapshot, build_snapshot_with_ontology, class_ranks, is_host_entity_subject,
    ContextPacket, Entity, QueryEngine, Resolution, Snapshot, TargetResolution, WalkGranularity,
};
pub use ingest::pending_observations;
pub use lfmtokens::{GgufTokenizer, TokenizerError};

pub use freshness::{base_commit_at, staleness_at, world_base_observation, Staleness};

/// Strip a leading root tag (`r{i}:`)
/// written by `physis_runtime::namespace_subject`, so path/name comparisons in
/// the query layer read the real identifier. Lives here (not in `physis-runtime`)
/// because `physis-query` cannot depend on `physis-runtime` (cycle) yet both
/// write the stable tag form `r{digits}:`. (A shared helper would live in
/// `physis-kernel`, which both depend on; deferred until a util crate exists.)
/// No-tag input is returned unchanged.
pub(crate) fn strip_root_tag(body: &str) -> &str {
    let Some(rest) = body.strip_prefix('r') else {
        return body;
    };
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && rest.as_bytes().get(digits) == Some(&b':') {
        &rest[digits + 1..]
    } else {
        body
    }
}

#[cfg(test)]
mod strip_root_tag_tests {
    use super::*;

    #[test]
    fn strips_a_root_tag_from_a_path_or_name() {
        assert_eq!(
            strip_root_tag("r0:crates/physis-query/src/lib.rs"),
            "crates/physis-query/src/lib.rs"
        );
        assert_eq!(strip_root_tag("r10:symbol:x::y"), "symbol:x::y");
    }

    #[test]
    fn leaves_an_untagged_or_malformed_subject_alone() {
        assert_eq!(
            strip_root_tag("crates/physis-query/src/lib.rs"),
            "crates/physis-query/src/lib.rs"
        );
        // `r` followed by a non-digit is a real name, not a tag.
        assert_eq!(strip_root_tag("release/notes"), "release/notes");
        // Digits without a colon are not a tag.
        assert_eq!(strip_root_tag("r0foo"), "r0foo");
        // A colon without digits is not a tag.
        assert_eq!(strip_root_tag("r:foo"), "r:foo");
    }
}
