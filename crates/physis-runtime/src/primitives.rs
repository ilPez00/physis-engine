//! Versioned primitive store + Runtime methods for cognitive primitives.
//!
//! Append-only `<root>/.physis-next/primitives.jsonl`; current = last row
//! per `def.id`; builtins are the fallback when no row exists. Mirrors the
//! hypotheses.jsonl load pattern from `physis-mcp/src/memory.rs` (read all
//! rows, append on write, tolerate torn tail).
//!
//! `GraphView` is implemented over the live `Snapshot` (one world graph, no
//! second store). `ActionHook` is implemented by delegating to the same
//! deterministic cascade `Runtime::decide` uses.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use physis_cognition::cogprim::{ActionHook, CogPrimitive, GraphView, PrimitiveOutcome};
use physis_cognition::deterministic::ExperienceOracle;
use physis_cognition::{
    Cascade, DecisionEngine, DecisionTrace, OptionCandidate, State, TransitionCacheEngine,
};
#[cfg(test)]
use physis_store::StorePaths;

/// Re-export the cogprim types so callers (CLI, tests) reach them through the
/// runtime without a direct `physis-cognition` dependency.
pub use physis_cognition::cogprim::{
    builtin_ids, builtin_primitives, execute, validate, Example, Implementation, Port, PortKind,
};

// ═══════════════════════════════════════════════════════════════════════════════
// § JSONL row format
// ═══════════════════════════════════════════════════════════════════════════════

/// One append-only row in `primitives.jsonl`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PrimitiveRow {
    pub seq: u64,
    pub at: String,
    pub actor: String,
    pub note: String,
    pub def: CogPrimitive,
    /// Tombstone. The row still carries the definition so history stays
    /// readable; `retired` says this id is no longer current. Defaulted so
    /// rows written before tombstones existed still load.
    #[serde(default)]
    pub retired: bool,
}

impl PrimitiveRow {
    #[cfg(test)]
    fn path(root: &Path) -> PathBuf {
        StorePaths::for_tree(root).root.join("primitives.jsonl")
    }
}

/// Load all rows from the primitives log (tolerates a torn tail).
pub fn load_rows(path: &Path) -> Vec<PrimitiveRow> {
    let Ok(f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect()
}

/// Append one row to the primitives log.
fn append_row(path: &Path, row: &PrimitiveRow) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let line = serde_json::to_string(row)?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", line)?;
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// § GraphView over the live snapshot
// ═══════════════════════════════════════════════════════════════════════════════

/// Thin wrapper so `&Snapshot` satisfies `GraphView`. No second graph — this
/// is a borrow over the existing world model.
pub struct SnapshotGraphView<'a> {
    snap: &'a physis_query::Snapshot,
}

impl<'a> SnapshotGraphView<'a> {
    pub fn new(snap: &'a physis_query::Snapshot) -> Self {
        Self { snap }
    }
}

impl<'a> GraphView for SnapshotGraphView<'a> {
    fn edges_with(&self, predicate: &str) -> Vec<(String, String, u64)> {
        let pred = match physis_kernel::RelationType::parse(predicate) {
            Some(p) => p,
            None => return Vec::new(),
        };
        self.snap
            .edges
            .iter()
            .filter(|e| e.predicate == pred)
            .map(|e| {
                (
                    e.source.0.clone(),
                    e.target.0.clone(),
                    e.provenance.first().copied().unwrap_or(0),
                )
            })
            .collect()
    }

    fn entity_exists(&self, id: &str) -> bool {
        self.snap.entities.contains_key(id)
    }

    fn search(&self, q: &str, limit: usize) -> Vec<String> {
        physis_query::QueryEngine::new(self.snap).search(q, limit)
    }

    fn related_tests(&self, id: &str) -> Vec<String> {
        physis_query::QueryEngine::new(self.snap).related_tests(id)
    }

    fn depends_on(&self, id: &str) -> Vec<String> {
        physis_query::QueryEngine::new(self.snap).depends_on(id)
    }

    fn used_by(&self, id: &str) -> Vec<String> {
        physis_query::QueryEngine::new(self.snap).used_by(id)
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// § ActionHook: deterministic cascade delegated from Runtime::build_cascade
// ═══════════════════════════════════════════════════════════════════════════════

/// Owned, Send + Sync, self-contained re-creation of `Runtime::build_cascade`
/// for `run_primitive`. Holds only the deterministic tier (no embedder) so it
/// is `Send + Sync` even though `Runtime` is not.
pub(crate) struct RuntimeActionHook {
    observations: Vec<physis_kernel::Observation>,
    sys1_accept: f32,
    sys1_escalate: f32,
}

impl RuntimeActionHook {
    fn build_cascade(&self) -> Cascade {
        let oracle: Arc<dyn ExperienceOracle> = Arc::new(crate::cognition::ObservationOracle {
            observations: self.observations.clone(),
        });
        let det = Arc::new(TransitionCacheEngine::new(oracle, 0.0));
        let engines: Vec<Arc<dyn DecisionEngine>> = vec![det];
        Cascade::new(engines, self.sys1_accept, self.sys1_escalate)
    }
}

impl ActionHook for RuntimeActionHook {
    fn decide(&self, state: State, options: Vec<OptionCandidate>) -> DecisionTrace {
        let cascade = self.build_cascade();
        cascade.decide(&state, &options)
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Runtime methods
// ═══════════════════════════════════════════════════════════════════════════════

impl crate::Runtime {
    /// Path to the append-only primitives log.
    fn primitives_log(&self) -> PathBuf {
        self.paths.primitives()
    }

    /// Load all edit rows from disk.
    fn load_primitive_rows(&self) -> Vec<PrimitiveRow> {
        load_rows(&self.primitives_log())
    }

    /// All known primitive ids: builtins + anything custom added via edits,
    /// minus tombstones. A retired dependency is a broken dependency, so it is
    /// absent here on purpose.
    fn known_ids(&self) -> Vec<String> {
        self.list_primitives().into_iter().map(|p| p.id).collect()
    }

    /// Next monotonic seq for a new row (= last seq + 1, or 0).
    fn next_primitive_seq(&self) -> u64 {
        let rows = self.load_primitive_rows();
        rows.last().map(|r| r.seq + 1).unwrap_or(0)
    }

    /// All current primitive definitions: builtins with any edits overlaid,
    /// minus ids whose last row is a tombstone.
    pub fn list_primitives(&self) -> Vec<CogPrimitive> {
        let rows = self.load_primitive_rows();
        // Last row per id wins, including its tombstone flag.
        let mut current: std::collections::HashMap<&str, &PrimitiveRow> =
            std::collections::HashMap::new();
        for row in &rows {
            current.insert(&row.def.id[..], row);
        }
        let mut out: Vec<CogPrimitive> = physis_cognition::builtin_primitives()
            .into_iter()
            .filter(|p| !current.get(p.id.as_str()).is_some_and(|r| r.retired))
            .collect();
        for (id, row) in &current {
            if row.retired {
                continue;
            }
            if let Some(pos) = out.iter().position(|p| p.id == *id) {
                out[pos] = row.def.clone();
            } else {
                out.push(row.def.clone());
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Current definition of a primitive (edited override or builtin fallback).
    pub fn primitive(&self, id: &str) -> Option<CogPrimitive> {
        // Last row for this id wins; a tombstone means the id is gone.
        for row in self.load_primitive_rows().iter().rev() {
            if row.def.id == id {
                return if row.retired {
                    None
                } else {
                    Some(row.def.clone())
                };
            }
        }
        physis_cognition::builtin_primitives()
            .into_iter()
            .find(|p| p.id == id)
    }

    /// Full edit history for a primitive: (seq, at, actor, note, def) rows.
    pub fn primitive_history(&self, id: &str) -> Vec<(u64, String, String, String, CogPrimitive)> {
        self.load_primitive_rows()
            .iter()
            .filter(|r| r.def.id == id)
            .map(|r| {
                (
                    r.seq,
                    r.at.clone(),
                    r.actor.clone(),
                    r.note.clone(),
                    r.def.clone(),
                )
            })
            .collect()
    }

    /// Whether a primitive has at least one edit row.
    pub fn primitive_is_edited(&self, id: &str) -> bool {
        self.load_primitive_rows().iter().any(|r| r.def.id == id)
    }

    /// Other primitives that list `id` in their `dependencies` (used-by at the
    /// primitive layer, not the world-graph layer).
    pub fn primitive_used_by(&self, id: &str) -> Vec<String> {
        let all = self.list_primitives();
        let mut out: Vec<String> = all
            .iter()
            .filter(|p| p.dependencies.iter().any(|d| d == id))
            .map(|p| p.id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Validate + run examples for a new definition, then append it on success.
    ///
    /// - `id` must match `def.id`.
    /// - `validate` checks id shape, ports, and dependencies against `known_ids`.
    /// - Every `def.examples` entry is run via `execute`; the outcome `notes`
    ///   must contain `expect_note` (substring match).
    /// - On success: one JSONL row is appended, seq = last_seq + 1.
    /// - On failure: nothing is written (atomic by convention — validate before append).
    pub fn save_primitive_edit(
        &mut self,
        id: &str,
        def: CogPrimitive,
        note: &str,
        actor: &str,
    ) -> anyhow::Result<u64> {
        if def.id != id {
            anyhow::bail!("def.id ({}) does not match requested id ({})", def.id, id);
        }
        let known = self.known_ids();
        validate(&def, &known).map_err(|e| anyhow::anyhow!("{e}"))?;

        // Run executable examples against the NEW def on the current snapshot.
        let view = SnapshotGraphView { snap: &self.snap };
        let hook = RuntimeActionHook {
            observations: self.snap.observations.clone(),
            sys1_accept: self.config.sys1_accept,
            sys1_escalate: self.config.sys1_escalate,
        };
        for ex in &def.examples {
            let outcome = execute(&def, &ex.input, &view, Some(&hook));
            if !outcome.notes.iter().any(|n| n.contains(&ex.expect_note)) {
                anyhow::bail!(
                    "example for `{}` failed: expected note containing '{}', \
                     got backend={} notes={:?}",
                    id,
                    ex.expect_note,
                    outcome.backend,
                    outcome.notes
                );
            }
        }

        // All checks passed — append the edit row. The actor is stamped into
        // the definition's provenance: every version records who produced it.
        let mut def = def;
        def.provenance = actor.to_string();
        let seq = self.next_primitive_seq();
        let row = PrimitiveRow {
            seq,
            at: chrono::Utc::now().to_rfc3339(),
            actor: actor.to_string(),
            note: note.to_string(),
            def,
            retired: false,
        };
        append_row(&self.primitives_log(), &row)?;
        Ok(seq)
    }

    /// Rollback: append a copy of the row at `to_seq` so current = that def.
    /// Never rewrites history — only appends.
    pub fn rollback_primitive(&mut self, id: &str, to_seq: u64) -> anyhow::Result<u64> {
        let rows = self.load_primitive_rows();
        let target = rows
            .iter()
            .find(|r| r.seq == to_seq && r.def.id == id)
            .ok_or_else(|| anyhow::anyhow!("no primitive row seq={} for id `{}`", to_seq, id))?;
        let seq = self.next_primitive_seq();
        let row = PrimitiveRow {
            seq,
            at: chrono::Utc::now().to_rfc3339(),
            actor: "rollback".into(),
            note: format!("rollback to seq {}", to_seq),
            def: target.def.clone(),
            retired: false,
        };
        append_row(&self.primitives_log(), &row)?;
        Ok(seq)
    }

    /// Retire a primitive by appending a tombstone row.
    ///
    /// Append-only like everything else here: the definition stays in history,
    /// `primitive(id)` stops resolving, `list_primitives` omits it, and it is
    /// no longer a valid dependency. `rollback_primitive` to an earlier seq is
    /// the un-retire, because it appends a live copy of that version.
    pub fn retire_primitive(&mut self, id: &str, note: &str, actor: &str) -> anyhow::Result<u64> {
        let Some(def) = self.primitive(id) else {
            anyhow::bail!("unknown or already-retired primitive `{id}`");
        };
        let seq = self.next_primitive_seq();
        let row = PrimitiveRow {
            seq,
            at: chrono::Utc::now().to_rfc3339(),
            actor: actor.to_string(),
            note: note.to_string(),
            def,
            retired: true,
        };
        append_row(&self.primitives_log(), &row)?;
        Ok(seq)
    }

    /// True when the stored definition already equals `candidate` with
    /// provenance stamped to `actor` — i.e. what `save_primitive_edit` would
    /// write. A repeated discovery pass then appends nothing instead of
    /// duplicating rows in an append-only log.
    fn primitive_unchanged(&self, candidate: &CogPrimitive, actor: &str) -> bool {
        let mut want = candidate.clone();
        want.provenance = actor.to_string();
        self.primitive(&candidate.id).is_some_and(|cur| cur == want)
    }

    /// Run a primitive against the current snapshot.
    /// Returns a `PrimitiveOutcome` with values, notes, and backend label.
    pub fn run_primitive(&self, id: &str, input: BTreeMap<String, String>) -> PrimitiveOutcome {
        let def = match self.primitive(id) {
            Some(d) => d,
            None => {
                return PrimitiveOutcome {
                    values: Vec::new(),
                    notes: vec![format!("unknown primitive: {}", id)],
                    backend: "none".into(),
                    cost_class: 0,
                }
            }
        };
        let view = SnapshotGraphView { snap: &self.snap };
        let hook = RuntimeActionHook {
            observations: self.snap.observations.clone(),
            sys1_accept: self.config.sys1_accept,
            sys1_escalate: self.config.sys1_escalate,
        };
        execute(&def, &input, &view, Some(&hook))
    }

    /// Detect certified patterns from the event log and ingest each as a
    /// `CogPrimitive` through the single validation gate (`save_primitive_edit`).
    ///
    /// Append-only: each accepted candidate becomes one row in
    /// `.physis-next/primitives.jsonl`. Rejected candidates write nothing.
    /// Returns one `IngestCandidate` per certified pattern (accepted, rejected,
    /// or skipped) so callers can surface honest reasons.
    pub fn ingest_discovered_primitives(
        &mut self,
        support_threshold: usize,
        actor: &str,
    ) -> anyhow::Result<IngestReport> {
        let (events, _truncated) = physis_store::load_events(&self.paths.events());
        // Windowed, one value held out: a primitive minted from a series must
        // not be fitted on the value that validates it.
        let report =
            physis_reasoning::patterns::detect_windowed(&events, support_threshold.max(1), 1);
        let tested = report.tested;
        let mut results = Vec::new();
        for pattern in &report.certified {
            let Some(def) = primitive_from_certified_pattern(pattern) else {
                results.push(IngestCandidate {
                    pattern_id: pattern.id.clone(),
                    primitive_id: format!(
                        "discover.{}.{}",
                        sanitize_id_segment(&pattern.entity),
                        sanitize_id_segment(&pattern.predicate)
                    ),
                    status: "skipped".into(),
                    seq: None,
                    reason: Some("empty entity/predicate or unmappable pattern".into()),
                });
                continue;
            };
            let note = format!(
                "auto-ingest from certified pattern {} (confidence {:.2}, support {})",
                pattern.id,
                pattern.confidence,
                pattern.derived_from.len()
            );
            if self.primitive_unchanged(&def, actor) {
                results.push(IngestCandidate {
                    pattern_id: pattern.id.clone(),
                    primitive_id: def.id,
                    status: "unchanged".into(),
                    seq: None,
                    reason: None,
                });
                continue;
            }
            match self.save_primitive_edit(&def.id, def.clone(), &note, actor) {
                Ok(seq) => results.push(IngestCandidate {
                    pattern_id: pattern.id.clone(),
                    primitive_id: def.id,
                    status: "accepted".into(),
                    seq: Some(seq),
                    reason: None,
                }),
                Err(e) => results.push(IngestCandidate {
                    pattern_id: pattern.id.clone(),
                    primitive_id: def.id,
                    status: "rejected".into(),
                    seq: None,
                    reason: Some(e.to_string()),
                }),
            }
        }
        Ok(IngestReport {
            tested,
            candidates: results,
        })
    }

    /// Discover primitives from code-structure edges in the live snapshot.
    ///
    /// For each `RelationType` predicate with at least `min_edges` edges that is
    /// not already covered by a builtin `GraphForward`/`GraphReverse`
    /// implementation, emit a `discover.edge.<predicate>` primitive (forward)
    /// with an example drawn from a real edge. All candidates go through
    /// `save_primitive_edit` (validate + examples on live snapshot, append-only).
    pub fn ingest_primitives_from_code_structure(
        &mut self,
        min_edges: usize,
        actor: &str,
    ) -> anyhow::Result<IngestReport> {
        let mut by_pred: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for e in &self.snap.edges {
            by_pred
                .entry(e.predicate.as_str().to_string())
                .or_default()
                .push((e.source.0.clone(), e.target.0.clone()));
        }
        // Coverage is over *current* primitives (builtins plus edits, minus
        // tombstones), and over direction: this route only emits forward
        // primitives, so only a `GraphForward` covers a predicate. A retired
        // builtin is not coverage — if its data still supports the query,
        // discovery may re-propose it as `discover.edge.*`.
        let mut covered: std::collections::HashSet<String> = std::collections::HashSet::new();
        for p in self.list_primitives() {
            // A primitive this route already produced is not coverage: counting
            // it would make the first pass change what the second one reports.
            // Re-proposing it hits `primitive_unchanged` and says so.
            if p.tags.iter().any(|t| t == "discover") {
                continue;
            }
            if let Implementation::GraphForward { predicate } = &p.implementation {
                covered.insert(predicate.clone());
            }
        }
        let known = self.known_ids();
        // Every distinct predicate in the snapshot is a tested hypothesis,
        // including the ones that will fail the count or coverage filter.
        let tested = by_pred.len();
        let mut results = Vec::new();
        for (pred, pairs) in by_pred {
            if pairs.len() < min_edges.max(1) || covered.contains(&pred) {
                continue;
            }
            let Some((src, _tgt)) = pairs.first().cloned() else {
                continue;
            };
            let pred_seg = sanitize_id_segment(&pred);
            let id = format!("discover.edge.{pred_seg}");
            let def = CogPrimitive {
                id: id.clone(),
                name: format!("DISCOVER_EDGE_{}", pred.to_ascii_uppercase()),
                description: format!(
                    "Auto-discovered from code structure: {} `{pred}` edge(s) in snapshot. Forward edges from an entity.",
                    pairs.len()
                ),
                inputs: vec![Port {
                    name: "entity".into(),
                    kind: PortKind::Entity,
                }],
                outputs: vec![Port {
                    name: "results".into(),
                    kind: PortKind::Entity,
                }],
                invariants: vec![
                    "auto-discovered: derived from snapshot edge frequency, not hand-authored".into(),
                    "gated: admitted only after validate + examples pass on the live snapshot".into(),
                ],
                examples: vec![Example {
                    input: BTreeMap::from([("entity".into(), src)]),
                    expect_note: pred.clone(),
                }],
                implementation: Implementation::GraphForward {
                    predicate: pred.clone(),
                },
                confidence_policy: "any".into(),
                cost_class: 0,
                dependencies: vec![],
                tags: vec!["discover".into(), "auto".into(), "edge".into(), pred_seg],
                provenance: format!("code-structure:{pred}"),
                editable: true,
            };
            if let Err(e) = validate(&def, &known) {
                results.push(IngestCandidate {
                    pattern_id: format!("edge:{pred}"),
                    primitive_id: id,
                    status: "skipped".into(),
                    seq: None,
                    reason: Some(e),
                });
                continue;
            }
            let note = format!(
                "auto-ingest from code structure: {pred} ({} edges)",
                pairs.len()
            );
            if self.primitive_unchanged(&def, actor) {
                results.push(IngestCandidate {
                    pattern_id: format!("edge:{pred}"),
                    primitive_id: id,
                    status: "unchanged".into(),
                    seq: None,
                    reason: None,
                });
                continue;
            }
            match self.save_primitive_edit(&id, def, &note, actor) {
                Ok(seq) => results.push(IngestCandidate {
                    pattern_id: format!("edge:{pred}"),
                    primitive_id: id,
                    status: "accepted".into(),
                    seq: Some(seq),
                    reason: None,
                }),
                Err(e) => results.push(IngestCandidate {
                    pattern_id: format!("edge:{pred}"),
                    primitive_id: id,
                    status: "rejected".into(),
                    seq: None,
                    reason: Some(e.to_string()),
                }),
            }
        }
        Ok(IngestReport {
            tested,
            candidates: results,
        })
    }
}

/// Discovered primitives whose recorded use is below `min_uses`.
///
/// Usage telemetry is the only signal separating "the world needed this" from
/// "the extractor could emit it". This reports; `retire` acts. Nothing is
/// demoted automatically, because a measurement of zero and an absence of
/// measurement look identical in a counter — callers must check whether the
/// telemetry was seeded before calling a row "unused".
pub fn unused_discovered(
    primitives: &[CogPrimitive],
    uses: &BTreeMap<String, u64>,
    min_uses: u64,
) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = primitives
        .iter()
        .filter(|p| p.tags.iter().any(|t| t == "discover"))
        .filter_map(|p| {
            let n = uses.get(&p.id).copied().unwrap_or(0);
            (n < min_uses).then(|| (p.id.clone(), n))
        })
        .collect();
    out.sort();
    out
}

/// Sanitize a string into a valid primitive-id segment (dotted snake_case).
/// Replaces non `[a-z0-9_]` chars with `_`, collapses repeats, trims `_`,
/// and prefixes `x_` if it doesn't start with a lowercase letter.
fn sanitize_id_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_us = false;
    for c in s.chars() {
        let lc = c.to_ascii_lowercase();
        if lc.is_ascii_lowercase() || lc.is_ascii_digit() {
            out.push(lc);
            prev_us = false;
        } else if lc == '_' || !prev_us {
            out.push('_');
            prev_us = true;
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        return "x".into();
    }
    if out
        .chars()
        .next()
        .map(|c| c.is_ascii_lowercase())
        .unwrap_or(false)
    {
        out
    } else {
        format!("x_{out}")
    }
}

/// Result of one discovery pass: the denominator plus per-candidate decisions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IngestReport {
    /// Series (events route) or predicates (code route) examined before the
    /// threshold. Frequency is a fit like any other, so the count that was
    /// *not* selected is part of the claim.
    pub tested: usize,
    pub candidates: Vec<IngestCandidate>,
}

/// Result of attempting to ingest one certified pattern.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IngestCandidate {
    pub pattern_id: String,
    pub primitive_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Build a `CogPrimitive` candidate from a certified pattern.
///
/// Returns `None` when the pattern cannot be honestly mapped to an executable
/// primitive (e.g. empty entity/predicate). The candidate is *not* validated
/// or written — callers must route it through `Runtime::save_primitive_edit`,
/// which runs `validate` + examples on the live snapshot and appends only on
/// success.
pub fn primitive_from_certified_pattern(
    pattern: &physis_reasoning::patterns::CertifiedPattern,
) -> Option<CogPrimitive> {
    if pattern.entity.trim().is_empty() || pattern.predicate.trim().is_empty() {
        return None;
    }
    let ent_seg = sanitize_id_segment(&pattern.entity);
    let pred_seg = sanitize_id_segment(&pattern.predicate);
    let primitive_id = format!("discover.{ent_seg}.{pred_seg}");

    // Prefer a graph implementation when the predicate is a canonical
    // RelationType verb. Unknown/non-graph fact predicates (e.g. metric
    // `cpu`) fall back to a search primitive — honest: it finds the entity
    // and is tagged as pattern-derived; it does not invent a graph edge.
    let parsed_pred = physis_kernel::RelationType::parse(&pattern.predicate);
    let (implementation, inputs, outputs, example_input, expect_note, desc_extra) =
        if let Some(rt) = parsed_pred {
            let pred = rt.as_str().to_string();
            (
                Implementation::GraphForward {
                    predicate: pred.clone(),
                },
                vec![Port {
                    name: "entity".into(),
                    kind: PortKind::Entity,
                }],
                vec![Port {
                    name: "results".into(),
                    kind: PortKind::Entity,
                }],
                BTreeMap::from([("entity".into(), pattern.entity.clone())]),
                pred.clone(),
                format!("forward `{pred}` edges (graph relation)"),
            )
        } else {
            (
                Implementation::GraphQuery {
                    verb: "search".into(),
                },
                vec![Port {
                    name: "query".into(),
                    kind: PortKind::Text,
                }],
                vec![Port {
                    name: "results".into(),
                    kind: PortKind::Entity,
                }],
                BTreeMap::from([("query".into(), pattern.entity.clone())]),
                "search".into(),
                format!(
                "entity search for fact-pattern predicate `{}` (non-graph fact; no edge invented)",
                pattern.predicate
            ),
            )
        };

    Some(CogPrimitive {
        id: primitive_id.clone(),
        name: format!(
            "DISCOVER_{}_{}",
            ent_seg.to_ascii_uppercase(),
            pred_seg.to_ascii_uppercase()
        ),
        description: format!(
            "Auto-discovered from certified pattern `{}` (confidence {:.2}, {} samples): {}. {}",
            pattern.key,
            pattern.confidence,
            pattern.derived_from.len(),
            pattern.body,
            desc_extra
        ),
        inputs,
        outputs,
        invariants: vec![
            "auto-discovered: derived from CertifiedPattern, not hand-authored".into(),
            "append-only provenance: pattern.derived_from records source observation seqs".into(),
            "gated: admitted only after validate + examples pass on the live snapshot".into(),
        ],
        examples: vec![Example {
            input: example_input,
            expect_note,
        }],
        implementation,
        confidence_policy: "any".into(),
        cost_class: 0,
        dependencies: vec![],
        tags: vec!["discover".into(), "auto".into(), "pattern".into(), pred_seg],
        provenance: format!("pattern-detect:{}", pattern.id),
        editable: true,
    })
}

// ═══════════════════════════════════════════════════════════════════════════════
// § Unit tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use physis_store::append_observation;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p =
            std::env::temp_dir().join(format!("physis-prim-{}-{}-{}", tag, std::process::id(), id));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn seed_obs(path: &Path, source: &str, subject: &str, body: &str) {
        let paths = StorePaths::for_tree(path);
        paths.ensure().unwrap();
        let _ = append_observation(
            &paths,
            physis_kernel::Observation::new(source, subject)
                .with_body(body)
                .by("test"),
        );
    }

    #[test]
    fn store_append_load_round_trip() {
        let root = temp_root("store-rt");
        let log = PrimitiveRow::path(&root);

        let row1 = PrimitiveRow {
            seq: 0,
            at: "2026-10-01T00:00:00Z".into(),
            actor: "alice".into(),
            note: "initial edit".into(),
            def: builtin_primitives()
                .into_iter()
                .find(|p| p.id == "callers")
                .unwrap(),
            retired: false,
        };
        append_row(&log, &row1).unwrap();

        let row2 = PrimitiveRow {
            seq: 1,
            at: "2026-10-01T01:00:00Z".into(),
            actor: "bob".into(),
            note: "second edit".into(),
            def: builtin_primitives()
                .into_iter()
                .find(|p| p.id == "callers")
                .unwrap(),
            retired: false,
        };
        append_row(&log, &row2).unwrap();

        let loaded = load_rows(&log);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].seq, 1);
        assert_eq!(loaded[1].actor, "bob");
    }

    #[test]
    fn save_edit_appends_and_current_switches() {
        let root = temp_root("save-edit");
        seed_obs(&root, "rust", "src/lib.rs#1:fn helper", "fn helper");

        let mut rt = crate::Runtime::load(&root).unwrap();
        assert!(!rt.primitive_is_edited("callers"));

        let mut def = rt.primitive("callers").expect("builtin callers");
        def.description = "overridden description for testing".into();

        let seq = rt
            .save_primitive_edit("callers", def.clone(), "test override", "tester")
            .unwrap();

        assert_eq!(seq, 0, "first row → seq 0");
        assert!(rt.primitive_is_edited("callers"));

        // Current def now reflects the edit.
        let current = rt.primitive("callers").unwrap();
        assert_eq!(current.description, "overridden description for testing");
        assert_eq!(current.provenance, "tester");
    }

    #[test]
    fn invalid_edit_rejected_file_unchanged() {
        let root = temp_root("reject-edit");
        seed_obs(&root, "rust", "src/lib.rs#1:fn helper", "fn helper");

        let mut rt = crate::Runtime::load(&root).unwrap();
        let mut def = rt.primitive("callers").expect("builtin callers");
        def.id = "Bad-Id".into(); // invalid id shape

        let result = rt.save_primitive_edit("callers", def, "bad id", "tester");
        assert!(result.is_err());

        // File should not exist (nothing was written).
        let log = PrimitiveRow::path(&root);
        assert!(
            !log.exists() || load_rows(&log).is_empty(),
            "invalid edit must not write to disk"
        );
    }

    #[test]
    fn rollback_appends_copy_and_current_reverts() {
        let root = temp_root("rollback");
        seed_obs(&root, "rust", "src/lib.rs#1:fn helper", "fn helper");

        let mut rt = crate::Runtime::load(&root).unwrap();

        // First edit: change the description.
        let mut def1 = rt.primitive("callers").unwrap();
        def1.description = "edit one".into();
        let seq1 = rt
            .save_primitive_edit("callers", def1, "first", "tester")
            .unwrap();
        assert_eq!(seq1, 0);

        // Second edit: change again.
        let mut def2 = rt.primitive("callers").unwrap();
        def2.description = "edit two".into();
        let seq2 = rt
            .save_primitive_edit("callers", def2, "second", "tester")
            .unwrap();
        assert_eq!(seq2, 1);

        // Current should show "edit two".
        assert_eq!(rt.primitive("callers").unwrap().description, "edit two");

        // Rollback to seq 0 (should append a new row with seq 2).
        let seq3 = rt.rollback_primitive("callers", 0).unwrap();
        assert_eq!(seq3, 2);

        // Current now shows "edit one" (the def from seq 0).
        let rolled = rt.primitive("callers").unwrap();
        assert_eq!(rolled.description, "edit one");

        // History has 3 entries.
        let hist = rt.primitive_history("callers");
        assert_eq!(hist.len(), 3);
        assert_eq!(hist[2].3, "rollback to seq 0"); // note field
    }

    #[test]
    fn run_callers_returns_caller_from_seeded_callees() {
        let root = temp_root("run-callers");
        // Seed: caller calls helper
        seed_obs(&root, "rust", "src/lib.rs#1:fn helper", "fn helper");
        seed_obs(&root, "rust", "src/lib.rs#9:fn caller", "fn caller");
        seed_obs(&root, "rust", "rel|CALLS|src/lib.rs::caller|helper", "call");

        let rt = crate::Runtime::load(&root).unwrap();
        let input = BTreeMap::from([("symbol".into(), "symbol:src/lib.rs::helper".into())]);
        let outcome = rt.run_primitive("callers", input);
        assert_eq!(
            outcome.values,
            vec!["symbol:src/lib.rs::caller".to_string()],
            "CALLERS should find the reverse CALLS edge target"
        );
        assert_eq!(outcome.backend, "graph:reverse:CALLS");
    }

    #[test]
    fn run_unknown_primitive_is_honest() {
        let root = temp_root("run-unknown");
        let rt = crate::Runtime::load(&root).unwrap();
        let outcome = rt.run_primitive("nope", BTreeMap::new());
        assert!(outcome.notes.iter().any(|n| n.contains("unknown")));
    }

    #[test]
    fn unused_discovered_reports_only_discovered_rows_below_the_threshold() {
        let mut discovered = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        discovered.id = "discover.edge.imports".into();
        discovered.tags = vec!["discover".into(), "auto".into()];
        let untouched = builtin_primitives()
            .into_iter()
            .find(|p| p.id == "callers")
            .unwrap();
        let mut used = discovered.clone();
        used.id = "discover.edge.uses".into();
        let primitives = vec![discovered, used, untouched];
        let uses = BTreeMap::from([("discover.edge.uses".to_string(), 7u64)]);
        let rows = unused_discovered(&primitives, &uses, 1);
        // The zero-use discovered row is reported; the used one and the
        // builtin (not discovered) are not.
        assert_eq!(
            rows,
            vec![("discover.edge.imports".to_string(), 0)],
            "{rows:?}"
        );
        // An absent counter is not evidence of use, but it is also not proof
        // of disuse: raising the threshold surfaces the used row explicitly.
        assert_eq!(unused_discovered(&primitives, &uses, 8).len(), 2);
    }

    #[test]
    fn a_retired_primitive_disappears_and_rollback_restores_it() {
        let root = temp_root("retire");
        seed_obs(&root, "rust", "src/lib.rs#1:fn f", "function f");
        let mut rt = crate::Runtime::load(&root).unwrap();
        let before = rt.list_primitives().len();
        assert!(rt.primitive("callers").is_some());

        let seq = rt
            .retire_primitive("callers", "superseded", "test")
            .unwrap();
        assert!(rt.primitive("callers").is_none(), "tombstone must hide it");
        assert_eq!(rt.list_primitives().len(), before - 1);
        assert!(
            !rt.list_primitives().iter().any(|p| p.id == "callers"),
            "retired id must not be listed"
        );
        // History is intact: the tombstone row carries the definition.
        let rows = load_rows(&PrimitiveRow::path(&root));
        let tomb = rows.iter().find(|r| r.seq == seq).expect("tombstone row");
        assert!(tomb.retired);
        assert_eq!(tomb.def.id, "callers");

        // A second retire is an error, not a second row.
        assert!(rt.retire_primitive("callers", "again", "test").is_err());

        // Rollback to an earlier row (here the tombstone itself, which still
        // carries the definition) appends a live copy: un-retired.
        let live_seq = rt.rollback_primitive("callers", seq).unwrap();
        assert!(live_seq > seq);
        assert!(rt.primitive("callers").is_some(), "rollback must un-retire");
    }

    #[test]
    fn retiring_an_unknown_primitive_writes_nothing() {
        let root = temp_root("retire-unknown");
        let mut rt = crate::Runtime::load(&root).unwrap();
        let log = PrimitiveRow::path(&root);
        let before = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(rt
            .retire_primitive("no.such.primitive", "-", "test")
            .is_err());
        let after = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(before, after, "a failed retire must not append");
    }

    #[test]
    fn list_primitives_includes_all_builtins() {
        let root = temp_root("list");
        let rt = crate::Runtime::load(&root).unwrap();
        let list = rt.list_primitives();
        let ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
        for expected in [
            "callers", "callees", "depends", "tests", "state", "diff", "choose", "run", "abstain",
        ] {
            assert!(ids.contains(&expected), "missing builtin: {expected}");
        }
    }

    #[test]
    fn primitive_used_by_returns_dependents() {
        let root = temp_root("used-by");
        let rt = crate::Runtime::load(&root).unwrap();
        // CALLERS depends on RELATE.
        let used_by = rt.primitive_used_by("relate");
        assert!(
            used_by.contains(&"callers".to_string()),
            "CALLERS should be in RELATE's used-by: {:?}",
            used_by
        );
    }

    #[test]
    fn builtin_fallback_when_no_edit() {
        let root = temp_root("fallback");
        let rt = crate::Runtime::load(&root).unwrap();
        // No edits → primitive() returns the builtin.
        let def = rt.primitive("callers").unwrap();
        assert_eq!(def.provenance, "builtin");
        assert_eq!(
            def.implementation,
            Implementation::GraphReverse {
                predicate: "CALLS".into()
            }
        );
    }

    fn cpu_event(seq: u64, entity: &str, predicate: &str, v: f32) -> physis_kernel::Event {
        physis_kernel::Event {
            seq,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("test:t".into()),
            cause: "observe".into(),
            delta: physis_kernel::Delta {
                base_revision: None,
                mutations: vec![physis_kernel::Mutation::FactAdded {
                    fact: physis_kernel::Fact {
                        subject: physis_kernel::EntityId(entity.into()),
                        predicate: predicate.into(),
                        object: format!("{}%", v),
                        confidence: 0.9,
                        derived_from: vec![seq],
                        method: None,
                    },
                }],
            },
            evidence: vec![],
            provenance: None,
        }
    }

    #[test]
    fn primitive_from_certified_pattern_graph_relation_is_valid() {
        let pattern = physis_reasoning::patterns::CertifiedPattern {
            id: "p1".into(),
            key: "symbol:lib::f|CALLS".into(),
            entity: "symbol:lib::f".into(),
            predicate: "CALLS".into(),
            body: "symbol:lib::f.CALLS repeated".into(),
            value_kind: physis_reasoning::patterns::ValueKind::Tag,
            numeric: None,
            derived_from: vec![1, 2, 3],
            confidence: 0.75,
            certified_at: chrono::Utc::now(),
        };
        let def = primitive_from_certified_pattern(&pattern).expect("mappable");
        let known = builtin_ids();
        validate(&def, &known).expect("valid");
        assert_eq!(def.id, "discover.symbol_lib_f.calls");
        assert!(matches!(
            def.implementation,
            Implementation::GraphForward { ref predicate } if predicate == "CALLS"
        ));
        assert!(!def.inputs.is_empty());
        assert_eq!(def.examples.len(), 1);
    }

    #[test]
    fn primitive_from_certified_pattern_fact_falls_back_to_search() {
        let pattern = physis_reasoning::patterns::CertifiedPattern {
            id: "p2".into(),
            key: "service:collibri|cpu".into(),
            entity: "service:collibri".into(),
            predicate: "cpu".into(),
            body: "service:collibri.cpu nominal range 10.0–14.0".into(),
            value_kind: physis_reasoning::patterns::ValueKind::Numeric {
                min: 10.0,
                max: 14.0,
                mean: 12.0,
                std: 1.0,
            },
            numeric: None,
            derived_from: vec![1, 2, 3],
            confidence: 0.75,
            certified_at: chrono::Utc::now(),
        };
        let def = primitive_from_certified_pattern(&pattern).expect("mappable");
        let known = builtin_ids();
        validate(&def, &known).expect("valid");
        assert_eq!(
            def.implementation,
            Implementation::GraphQuery {
                verb: "search".into()
            }
        );
        assert_eq!(def.examples[0].expect_note, "search");
    }

    #[test]
    fn ingest_discovered_primitives_appends_rows_for_certified_patterns() {
        let root = temp_root("ingest");
        seed_obs(&root, "test", "seed", "seed");
        let paths = StorePaths::for_tree(&root);
        // Tight numeric series → 1 certified pattern (see patterns.rs tests).
        let events: Vec<physis_kernel::Event> = (0..14u64)
            .map(|i| cpu_event(i, "service:collibri", "cpu", 10.0 + (i % 5) as f32))
            .collect();
        physis_store::append_events(&paths, events).unwrap();

        let mut rt = crate::Runtime::load(&root).unwrap();
        let results = rt.ingest_discovered_primitives(3, "test-ingest").unwrap();
        let accepted: Vec<_> = results
            .candidates
            .iter()
            .filter(|r| r.status == "accepted")
            .collect();
        assert_eq!(
            accepted.len(),
            1,
            "one certified pattern should be ingested: {results:?}"
        );
        let id = &accepted[0].primitive_id;
        assert!(id.starts_with("discover."), "auto id: {id}");
        let p = rt.primitive(id).expect("ingested primitive exists");
        assert_eq!(p.provenance, "test-ingest");
        assert!(rt.primitive_is_edited(id));
        // Re-ingest is a no-op: same candidate, so nothing is appended.
        let results2 = rt.ingest_discovered_primitives(3, "test-ingest").unwrap();
        assert_eq!(results2.candidates.len(), 1, "{results2:?}");
        assert_eq!(results2.candidates[0].status, "unchanged", "{results2:?}");
        assert_eq!(
            rt.primitive_history(id).len(),
            1,
            "repeated discover must not duplicate append-only rows"
        );
    }

    #[test]
    fn ingest_code_structure_emits_non_builtin_edge_primitive() {
        let root = temp_root("edge");
        seed_obs(&root, "rust", "rel|IMPORTS|file:a.rs|symbol:x", "");
        seed_obs(&root, "rust", "rel|IMPORTS|file:b.rs|symbol:y", "");
        seed_obs(&root, "rust", "rel|IMPORTS|file:c.rs|symbol:z", "");
        let mut rt = crate::Runtime::load(&root).unwrap();
        let results = rt
            .ingest_primitives_from_code_structure(3, "test-code")
            .unwrap();
        assert_eq!(results.candidates.len(), 1, "{results:?}");
        assert_eq!(results.tested, 1, "one distinct predicate examined");
        assert_eq!(results.candidates[0].primitive_id, "discover.edge.imports");
        assert_eq!(results.candidates[0].status, "accepted");
        let p = rt.primitive("discover.edge.imports").unwrap();
        assert!(matches!(
            p.implementation,
            Implementation::GraphForward { ref predicate } if predicate == "IMPORTS"
        ));
        // Second pass appends nothing: the definition is unchanged.
        let again = rt
            .ingest_primitives_from_code_structure(3, "test-code")
            .unwrap();
        assert_eq!(again.candidates[0].status, "unchanged", "{again:?}");
        assert_eq!(rt.primitive_history("discover.edge.imports").len(), 1);
    }

    #[test]
    fn ingest_code_structure_skips_predicates_a_builtin_already_covers() {
        let root = temp_root("edge-covered");
        // CHANGED_IN (file -> commit) is a measured lane and is already covered
        // by the builtin `diff` primitive.
        seed_obs(&root, "rust", "rel|CHANGED_IN|file:a.rs|commit:1", "");
        seed_obs(&root, "rust", "rel|CHANGED_IN|file:b.rs|commit:2", "");
        seed_obs(&root, "rust", "rel|CHANGED_IN|file:c.rs|commit:3", "");
        let mut rt = crate::Runtime::load(&root).unwrap();
        assert!(
            rt.snap
                .edges
                .iter()
                .filter(|e| e.predicate == physis_kernel::RelationType::ChangedIn)
                .count()
                >= 3,
            "precondition: CHANGED_IN edges must exist, else the skip is untested"
        );
        let results = rt
            .ingest_primitives_from_code_structure(3, "test-code")
            .unwrap();
        assert!(
            results.candidates.is_empty(),
            "builtin-covered predicates must not be re-emitted: {results:?}"
        );
    }

    #[test]
    fn ingest_discovered_primitives_reports_empty_when_no_patterns() {
        let root = temp_root("ingest-empty");
        seed_obs(&root, "test", "seed", "seed");
        let mut rt = crate::Runtime::load(&root).unwrap();
        let results = rt.ingest_discovered_primitives(3, "test").unwrap();
        assert!(results.candidates.is_empty());
        assert_eq!(results.tested, 0, "no series in the event log");
    }
}
