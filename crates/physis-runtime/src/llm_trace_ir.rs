//! Deterministic, evidence-preserving projection of captured LLM traces into a
//! typed operation IR.
//!
//! This is an analysis surface, not an execution path. It reads only the
//! prompt digest and redacted reply already stored by llm_trace; it never
//! reconstructs prompt content, consults a model, resolves a target against the
//! world, writes an observation, or authorizes an operator.
//!
//! A reply is promoted only to a candidate for one of the closed, read-only
//! dialogue queries. Everything else remains opaque with a diagnostic. In
//! particular, an incomplete IR must not be used as input to distillation.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::dialogue::parse_rewrite;
use crate::llm_trace::{digest, LlmTrace};
use physis_store::StorePaths;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryIntent {
    Callers,
    Callees,
    Depends,
    State,
    Tests,
    Why,
    Search,
}

impl QueryIntent {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "callers" => Some(Self::Callers),
            "callees" => Some(Self::Callees),
            "depends" => Some(Self::Depends),
            "state" => Some(Self::State),
            "tests" => Some(Self::Tests),
            "why" => Some(Self::Why),
            "search" => Some(Self::Search),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Depends => "depends",
            Self::State => "state",
            Self::Tests => "tests",
            Self::Why => "why",
            Self::Search => "search",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataPort {
    pub value_type: PortType,
    pub sha256: String,
    /// Prompt source size, or the stored redacted reply size (not the raw response size).
    pub bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    PromptDigest,
    StructuredReadQueryCandidate,
    ExplicitRefusal,
    OpaqueRedactedText,
    TruncatedRedactedText,
    NoOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceEvidencePointer {
    /// Hash of the canonical world root path. Path text is never serialized.
    /// None is reserved for in-memory/unit-test folds without a world root.
    pub store_scope: Option<String>,
    pub trace_seq: u64,
    pub trace_at: String,
    pub actor: String,
    pub backend: String,
    pub prompt_sha256: String,
    pub reply_sha256: String,
    /// This pointer proves that the model emitted a reply. It does not prove
    /// that the target exists or that the proposed query is true.
    pub scope: EvidenceScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceScope {
    ModelTraceOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetBinding {
    /// The caller must resolve this text against the current world and retain
    /// ambiguity rather than selecting a candidate implicitly.
    RequiresWorldResolution,
    /// search consumes text and does not claim that it names an entity.
    SearchText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    /// Trace IR never grants execution capability.
    CandidateOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateOperation {
    pub operation_id: String,
    pub kind: OperationKind,
    pub intent: QueryIntent,
    /// Untrusted target text copied from the model's structured reply.
    pub target_text: String,
    pub target_binding: TargetBinding,
    /// Confidence is stored as integer basis points to make serialization and
    /// comparisons stable (0..=10_000); it is not a truth probability.
    pub confidence_basis_points: u16,
    pub execution: ExecutionStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    ReadOnlyWorldQuery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceStep {
    pub step_id: String,
    pub ordinal: usize,
    pub evidence: TraceEvidencePointer,
    pub input: DataPort,
    pub output: DataPort,
    pub operation: Option<CandidateOperation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    EmptySource,
    DuplicateTraceSequence,
    TransportFailure,
    UnavailableReply,
    TruncatedReply,
    UnparsedReply,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrDiagnostic {
    pub code: DiagnosticCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_seq: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmTraceIr {
    pub schema_version: u32,
    /// Store identity is path-scoped and hashed so sequence references from
    /// separate local worlds cannot be confused or leak filesystem paths.
    pub store_scope: Option<String>,
    pub source_trace_count: usize,
    pub steps: Vec<TraceStep>,
    pub diagnostics: Vec<IrDiagnostic>,
    /// False whenever a source row could not be represented as a structured
    /// candidate, or when source identity is ambiguous. Consumers must refuse
    /// distillation while this is false.
    pub complete: bool,
}

impl LlmTraceIr {
    pub fn candidate_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.operation.is_some())
            .count()
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "LLM TRACE IR v{} · store_scope={} · {} source row(s) · {} step(s) · {} candidate(s) · complete={}\n",
            self.schema_version,
            self.store_scope.as_deref().unwrap_or("unscoped"),
            self.source_trace_count,
            self.steps.len(),
            self.candidate_count(),
            self.complete
        );
        for step in &self.steps {
            out.push_str(&format!(
                "  {:02} {} trace#{} input={:?} output={:?}\n",
                step.ordinal,
                step.step_id,
                step.evidence.trace_seq,
                step.input.value_type,
                step.output.value_type
            ));
            if let Some(operation) = &step.operation {
                out.push_str(&format!(
                    "      candidate: {} {} {:?} (confidence={}bp; candidate-only)\n",
                    operation.intent.as_str(),
                    operation.target_text.escape_default().collect::<String>(),
                    operation.target_binding,
                    operation.confidence_basis_points
                ));
            }
        }
        for diagnostic in &self.diagnostics {
            let at = diagnostic
                .trace_seq
                .map(|seq| format!(" trace#{seq}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  ! {:?}{at}: {}\n",
                diagnostic.code, diagnostic.detail
            ));
        }
        if self.steps.is_empty() && self.diagnostics.is_empty() {
            out.push_str("  (no traces)\n");
        }
        out
    }
}

/// Recognize the parser's explicit refusal sentinel. parse_rewrite returns
/// None for both this valid abstention and malformed replies, so the IR keeps
/// the distinction without broadening the accepted query grammar.
fn is_explicit_refusal(reply: &str) -> bool {
    let Some(line) = reply.lines().rev().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return false;
    };
    value
        .as_object()
        .and_then(|object| object.get("intent"))
        .and_then(serde_json::Value::as_str)
        .map(|intent| intent.trim().eq_ignore_ascii_case("refuse"))
        .unwrap_or(false)
}

/// Deterministic fold of raw trace rows. Sorting, identifiers, parsing and
/// diagnostics depend only on persisted fields; wall-clock order of the input
/// slice and any external model are irrelevant.
///
/// Duplicate sequence numbers are retained as separate steps and explicitly
/// diagnosed. No row is silently discarded.
pub fn compile(traces: &[LlmTrace]) -> LlmTraceIr {
    compile_scoped(None, traces)
}

/// Compile traces with a store-local evidence scope. Resolve the same
/// StorePaths as load_for_root (including PHYSIS_STORE_DIR / PHYSIS_BRANCH),
/// then hash that resolved store path before it enters the IR. The path itself
/// is not serialized. This fingerprint distinguishes stores; it is not a
/// cryptographic anonymization guarantee for low-entropy filesystem paths.
pub fn compile_for_root(root: &Path, traces: &[LlmTrace]) -> LlmTraceIr {
    let store_root = StorePaths::for_tree(root).root;
    let resolved = std::fs::canonicalize(&store_root).unwrap_or_else(|_| {
        if store_root.is_absolute() {
            store_root
        } else {
            std::env::current_dir().unwrap_or_default().join(store_root)
        }
    });
    let store_scope = digest(resolved.to_string_lossy().as_ref());
    compile_scoped(Some(store_scope), traces)
}

fn compile_scoped(store_scope: Option<String>, traces: &[LlmTrace]) -> LlmTraceIr {
    let mut ordered: Vec<&LlmTrace> = traces.iter().collect();
    ordered.sort_by(|a, b| {
        let a_reply_digest = a.reply_digest();
        let b_reply_digest = b.reply_digest();
        (
            a.seq,
            a.actor.as_str(),
            a.backend.as_str(),
            a.prompt_digest.as_str(),
            a_reply_digest.as_str(),
            a.at.as_str(),
            a.outcome.as_str(),
            a.truncated,
            a.prompt_bytes,
            a.reply_bytes,
            a.latency_ms,
        )
            .cmp(&(
                b.seq,
                b.actor.as_str(),
                b.backend.as_str(),
                b.prompt_digest.as_str(),
                b_reply_digest.as_str(),
                b.at.as_str(),
                b.outcome.as_str(),
                b.truncated,
                b.prompt_bytes,
                b.reply_bytes,
                b.latency_ms,
            ))
    });

    let mut diagnostics = Vec::new();
    if ordered.is_empty() {
        diagnostics.push(IrDiagnostic {
            code: DiagnosticCode::EmptySource,
            trace_seq: None,
            detail: "no source trace rows were supplied".into(),
        });
    }

    let mut sequence_counts = BTreeMap::<u64, usize>::new();
    for trace in &ordered {
        *sequence_counts.entry(trace.seq).or_default() += 1;
    }
    for (seq, count) in sequence_counts {
        if count > 1 {
            diagnostics.push(IrDiagnostic {
                code: DiagnosticCode::DuplicateTraceSequence,
                trace_seq: Some(seq),
                detail: format!(
                    "{count} rows share this store-local sequence; retain but do not conflate them"
                ),
            });
        }
    }

    let mut occurrences = BTreeMap::<(u64, String, String, String), usize>::new();
    let mut steps = Vec::with_capacity(ordered.len());

    for (ordinal, trace) in ordered.into_iter().enumerate() {
        let reply_sha256 = trace.reply_digest();
        let fingerprint = (
            trace.seq,
            trace.prompt_digest.clone(),
            reply_sha256.clone(),
            trace.backend.clone(),
        );
        let occurrence = occurrences.entry(fingerprint).or_default();
        let occurrence_index = *occurrence;
        *occurrence += 1;

        let step_id = digest(&format!(
            "llm-trace-ir:v{SCHEMA_VERSION}:{}:{}:{}:{}:{}:{}",
            store_scope.as_deref().unwrap_or("unscoped"),
            trace.seq,
            trace.prompt_digest,
            reply_sha256,
            trace.backend,
            occurrence_index
        ));
        let explicit_refusal =
            trace.outcome == "reply" && !trace.truncated && is_explicit_refusal(&trace.reply);
        let operation = if trace.outcome != "reply" {
            diagnostics.push(IrDiagnostic {
                code: if trace.outcome == "transport-error" {
                    DiagnosticCode::TransportFailure
                } else {
                    DiagnosticCode::UnavailableReply
                },
                trace_seq: Some(trace.seq),
                detail: "source trace outcome was not a reply; no operation can be derived".into(),
            });
            None
        } else if trace.truncated {
            diagnostics.push(IrDiagnostic {
                code: DiagnosticCode::TruncatedReply,
                trace_seq: Some(trace.seq),
                detail: "reply was truncated before parsing; no partial operation is emitted"
                    .into(),
            });
            None
        } else if explicit_refusal {
            None
        } else if let Some(rewrite) = parse_rewrite(&trace.reply) {
            match QueryIntent::parse(&rewrite.intent) {
                Some(intent) => {
                    let target_binding = if intent == QueryIntent::Search {
                        TargetBinding::SearchText
                    } else {
                        TargetBinding::RequiresWorldResolution
                    };
                    let operation_id = digest(&format!(
                        "llm-operation:v{SCHEMA_VERSION}:{}:{}:{}",
                        step_id,
                        intent.as_str(),
                        rewrite.target
                    ));
                    Some(CandidateOperation {
                        operation_id,
                        kind: OperationKind::ReadOnlyWorldQuery,
                        intent,
                        target_text: rewrite.target,
                        target_binding,
                        confidence_basis_points: (rewrite.confidence * 10_000.0)
                            .round()
                            .clamp(0.0, 10_000.0)
                            as u16,
                        execution: ExecutionStatus::CandidateOnly,
                    })
                }
                None => {
                    diagnostics.push(IrDiagnostic {
                        code: DiagnosticCode::UnparsedReply,
                        trace_seq: Some(trace.seq),
                        detail: "rewrite intent is outside the closed query vocabulary".into(),
                    });
                    None
                }
            }
        } else {
            diagnostics.push(IrDiagnostic {
                code: DiagnosticCode::UnparsedReply,
                trace_seq: Some(trace.seq),
                detail: "reply does not match the strict, single-object dialogue rewrite grammar"
                    .into(),
            });
            None
        };

        let output_type = match (&operation, trace.outcome.as_str(), trace.truncated) {
            (Some(_), _, _) => PortType::StructuredReadQueryCandidate,
            (None, "reply", _) if explicit_refusal => PortType::ExplicitRefusal,
            (None, "reply", true) => PortType::TruncatedRedactedText,
            (None, "reply", false) => PortType::OpaqueRedactedText,
            _ => PortType::NoOutput,
        };

        steps.push(TraceStep {
            step_id,
            ordinal,
            evidence: TraceEvidencePointer {
                store_scope: store_scope.clone(),
                trace_seq: trace.seq,
                trace_at: trace.at.clone(),
                actor: trace.actor.clone(),
                backend: trace.backend.clone(),
                prompt_sha256: trace.prompt_digest.clone(),
                reply_sha256: reply_sha256.clone(),
                scope: EvidenceScope::ModelTraceOnly,
            },
            input: DataPort {
                value_type: PortType::PromptDigest,
                sha256: trace.prompt_digest.clone(),
                bytes: trace.prompt_bytes,
            },
            output: DataPort {
                value_type: output_type,
                sha256: reply_sha256,
                bytes: trace.reply.len(),
            },
            operation,
        });
    }

    diagnostics.sort_by(|a, b| {
        (a.trace_seq, a.code, a.detail.as_str()).cmp(&(b.trace_seq, b.code, b.detail.as_str()))
    });

    let complete = diagnostics.is_empty() && steps.len() == traces.len();
    LlmTraceIr {
        schema_version: SCHEMA_VERSION,
        store_scope,
        source_trace_count: traces.len(),
        steps,
        diagnostics,
        complete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(seq: u64, reply: &str) -> LlmTrace {
        LlmTrace {
            seq,
            at: format!("2026-12-04T00:00:{seq:02}Z"),
            actor: "chat".into(),
            backend: "stub:model".into(),
            prompt_digest: format!("prompt-digest-{seq}"),
            prompt_bytes: 64,
            reply: reply.into(),
            reply_bytes: reply.len(),
            truncated: false,
            outcome: "reply".into(),
            latency_ms: 4,
        }
    }

    #[test]
    fn strict_rewrite_becomes_read_only_candidate_with_trace_evidence() {
        let source = trace(
            7,
            r#"{"intent":"callers","target":"src/lib.rs::main","confidence":91}"#,
        );
        let ir = compile(&[source]);
        assert!(ir.complete);
        assert_eq!(ir.candidate_count(), 1);
        let step = &ir.steps[0];
        let op = step.operation.as_ref().unwrap();
        assert_eq!(op.intent, QueryIntent::Callers);
        assert_eq!(op.target_text, "src/lib.rs::main");
        assert_eq!(op.confidence_basis_points, 9_100);
        assert_eq!(op.target_binding, TargetBinding::RequiresWorldResolution);
        assert_eq!(op.execution, ExecutionStatus::CandidateOnly);
        assert_eq!(step.evidence.trace_seq, 7);
        assert_eq!(step.evidence.scope, EvidenceScope::ModelTraceOnly);
        assert_eq!(step.input.value_type, PortType::PromptDigest);
        assert_eq!(
            step.output.value_type,
            PortType::StructuredReadQueryCandidate
        );
    }

    #[test]
    fn search_is_text_not_an_entity_binding() {
        let ir = compile(&[trace(
            1,
            r#"{"intent":"search","target":"serialization boundary","confidence":70}"#,
        )]);
        assert_eq!(
            ir.steps[0].operation.as_ref().unwrap().target_binding,
            TargetBinding::SearchText
        );
    }

    #[test]
    fn explicit_refusal_is_a_complete_non_operation() {
        let ir = compile(&[trace(11, r#"{"intent":"refuse"}"#)]);
        assert!(ir.complete);
        assert_eq!(ir.candidate_count(), 0);
        assert_eq!(ir.steps[0].operation, None);
        assert_eq!(ir.steps[0].output.value_type, PortType::ExplicitRefusal);
        assert!(ir.diagnostics.is_empty());
    }

    #[test]
    fn ordinary_prose_stays_opaque_and_blocks_completion() {
        let ir = compile(&[trace(2, "I think the caller is probably main.")]);
        assert!(!ir.complete);
        assert_eq!(ir.candidate_count(), 0);
        assert_eq!(ir.steps[0].output.value_type, PortType::OpaqueRedactedText);
        assert_eq!(ir.diagnostics[0].code, DiagnosticCode::UnparsedReply);
    }

    #[test]
    fn transport_failure_and_truncation_never_emit_partial_operations() {
        let mut failed = trace(3, "");
        failed.outcome = "transport-error".into();
        let mut truncated = trace(4, r#"{"intent":"callers","target":"main","confidence":99}"#);
        truncated.truncated = true;
        let ir = compile(&[failed, truncated]);
        assert!(!ir.complete);
        assert_eq!(ir.candidate_count(), 0);
        assert_eq!(ir.steps[0].output.value_type, PortType::NoOutput);
        assert_eq!(
            ir.steps[1].output.value_type,
            PortType::TruncatedRedactedText
        );
        assert_eq!(ir.diagnostics.len(), 2);
    }

    #[test]
    fn input_order_does_not_change_the_ir() {
        let rows = vec![
            trace(
                9,
                r#"{"intent":"tests","target":"crate:core","confidence":80}"#,
            ),
            trace(
                2,
                r#"{"intent":"depends","target":"crate:cli","confidence":75}"#,
            ),
        ];
        let forward = serde_json::to_vec(&compile(&rows)).unwrap();
        let reverse =
            serde_json::to_vec(&compile(&rows.into_iter().rev().collect::<Vec<_>>())).unwrap();
        assert_eq!(forward, reverse);
    }

    #[test]
    fn duplicate_sequence_is_preserved_and_reported() {
        let rows = vec![
            trace(5, r#"{"intent":"callers","target":"main","confidence":80}"#),
            trace(5, r#"{"intent":"tests","target":"main","confidence":70}"#),
        ];
        let ir = compile(&rows);
        assert_eq!(ir.steps.len(), 2);
        assert!(!ir.complete);
        assert!(ir
            .diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::DuplicateTraceSequence));
        assert_ne!(ir.steps[0].step_id, ir.steps[1].step_id);
    }

    #[test]
    fn empty_input_is_explicitly_incomplete() {
        let ir = compile(&[]);
        assert!(!ir.complete);
        assert_eq!(ir.source_trace_count, 0);
        assert_eq!(ir.diagnostics[0].code, DiagnosticCode::EmptySource);
    }

    #[test]
    fn identical_duplicate_rows_get_distinct_stable_step_ids() {
        let row = trace(
            8,
            r#"{"intent":"why","target":"crate:core","confidence":60}"#,
        );
        let ir = compile(&[row.clone(), row]);
        assert_eq!(ir.steps.len(), 2);
        assert_ne!(ir.steps[0].step_id, ir.steps[1].step_id);
        assert!(ir
            .diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::DuplicateTraceSequence));
    }

    #[test]
    fn world_scope_hash_disambiguates_identical_store_local_sequences() {
        let row = trace(
            1,
            r#"{"intent":"state","target":"crate:core","confidence":50}"#,
        );
        let left = compile_for_root(Path::new("/private/worktree-a"), std::slice::from_ref(&row));
        let right = compile_for_root(Path::new("/private/worktree-b"), &[row]);
        assert_ne!(left.store_scope, right.store_scope);
        assert_ne!(left.steps[0].step_id, right.steps[0].step_id);
        let serialized = serde_json::to_string(&left).unwrap();
        assert!(!serialized.contains("/private/worktree-a"));
    }

    #[test]
    fn human_render_escapes_terminal_control_characters_in_model_targets() {
        let ir = compile(&[trace(
            12,
            r#"{"intent":"state","target":"crate:core\u001b[2J","confidence":50}"#,
        )]);
        let rendered = ir.render();
        assert!(!rendered.contains('\u{1b}'));
        assert!(rendered.contains("\\u{1b}"));
    }

    #[test]
    fn prompt_body_is_not_part_of_the_ir() {
        let mut source = trace(
            6,
            r#"{"intent":"state","target":"crate:core","confidence":50}"#,
        );
        source.prompt_digest = "known-digest".into();
        let bytes = serde_json::to_vec(&compile(&[source])).unwrap();
        let rendered = String::from_utf8(bytes).unwrap();
        assert!(rendered.contains("known-digest"));
        assert!(!rendered.contains("SECRET_PROMPT_BODY"));
    }
}
