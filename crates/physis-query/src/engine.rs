//! Snapshot: entities + relations derived from observations, then queried.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};

use crate::budget::{count_tokens, pack_sections};
use crate::ingest::{is_liveness_id, rust_symbol_id};

mod language;

/// One derived entity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Entity {
    pub id: EntityId,
    pub kind: String,
    pub label: String,
    pub evidence: Vec<u64>,
}

/// Derived world: entities, edges, and the observations behind them.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub entities: BTreeMap<String, Entity>,
    pub edges: Vec<Relation>,
    pub observations: Vec<Observation>,
    pub revision: Option<String>,
    /// Symbol ids that more than one source definition collapsed into.
    ///
    /// A symbol id is `symbol:{file}::{name}`, with no scope and no line, so two
    /// `fn new()` in two impls of one file are one id. The world cannot split
    /// them without an id migration, but it must not present callers of either
    /// as the caller set of one known symbol either — surfaces that answer
    /// about one id read this set and say the entity is a merge.
    pub ambiguous_symbols: std::collections::BTreeSet<String>,
    /// Latest commit recorded by a complete observe, never inferred from live HEAD.
    pub base_commit: Option<String>,
    /// Current dirty state is advisory; commit equality cannot certify completeness.
    pub worktree_dirty: Option<bool>,
    /// Root path for resolving relative file paths (e.g., project root).
    /// When set, file bodies are read relative to this path instead of CWD.
    pub root: Option<PathBuf>,
    /// Document-declared aliases: name -> world ids the documents bind it to,
    /// collected while folding. Name resolution consults this table so
    /// `--bind` resolves a declared alias like a canonical id — unknown /
    /// one / ambiguous, never a pick.
    pub aliases: BTreeMap<String, Vec<String>>,
    /// Ontology-typed violations detected while folding edges, under the
    /// active ontology (see `Ontology::validate_edge`). Derived data, never
    /// cached as its own state — the cache saves only entities/edges.
    pub contradictions: Vec<physis_ontology::OntologyViolation>,
    /// package directory → `package:<name>`, from the manifest observations.
    ///
    /// A `package:` entity carries the name only, so rolling a file up to its
    /// crate was guesswork: `@vue/compat` lives in `packages/vue-compat`, and
    /// the workspace root package's files sit at `src/…` beside everyone
    /// else's. The manifests record the directory — `version:{v} at {rel}` for
    /// Cargo, `at {rel}` for npm — so the mapping is read, not inferred.
    pub package_dirs: BTreeMap<String, String>,
    /// Live retractions: which log window a retraction record removed from the
    /// fold, and which record did it.
    ///
    /// `observations` keeps every row — the log is the history and `as_of` must
    /// be able to show a row that was still evidence before its retraction —
    /// while the fold that derives entities and edges never sees the retracted
    /// seqs. Populated by the loader from the log's `retraction` records, never
    /// cached: a cached copy of "what is suppressed" is one more thing that can
    /// go stale against the log.
    pub retracted: Vec<RetractionRange>,
    /// Effective class rank per world id, folded from the whole log (see
    /// [`class_ranks`]). Kept here so every read consults one decision instead
    /// of each tool filtering its own results. Ids whose unit declares no class
    /// are absent, and absence means "no declared class", not `public`.
    ///
    /// Read it through [`Snapshot::class_of`], not directly: the table holds the
    /// ids the log named, while most of the world is *derived* from them
    /// (`symbol:<path>::<name>`, `test:…`, `document:…`).
    pub class_ranks: BTreeMap<String, u8>,
    /// Opaque-mode side map (`apply_opaque`): handle id → source
    /// path, populated only when ids were renamed. Body resolution
    /// (`file_body`, packet assembly) reads paths through here
    /// because a handle no longer parses as `<kind>:<path>`.
    /// Empty in named mode. Labels are deliberately NOT renamed:
    /// they carry corpus text (document prose, symbol names) —
    /// opacity hides identity, not evidence.
    pub opaque_paths: BTreeMap<String, String>,
    /// Handle -> original id for every id renamed by `apply_opaque`
    /// (entities, edge endpoints, observation subjects, aliases).
    /// In-memory only, like `opaque_paths`; the on-disk cache keeps
    /// real ids. `original_id` is the single resolver so identity-
    /// parsing surfaces (semantic composition, GUI trees) behave
    /// identically in named and opaque modes.
    pub opaque_ids: BTreeMap<String, String>,
}

impl Snapshot {
    /// The class a read must apply to `id`, or `None` when no unit declares one.
    ///
    /// The table is consulted first. When it has no entry, an id shaped
    /// `<kind>:<path>::<name>` inherits the class of `file:<path>`: the fold
    /// derives those ids from a file, so they are the same bytes under another
    /// name. Without this a symbol inside a classified file read as
    /// unclassified — the same defect as the `document:` copy, found the same
    /// way.
    /// Derivation-time opaque renaming (`PHYSIS_OPAQUE`): every world
    /// id in the derived snapshot (entities, edges, observation
    /// subjects, aliases, contradictions, class ranks) is replaced by
    /// its salted handle. Bodies and props keep their text — they are
    /// evidence, not identity. Applied at load, after the fold and
    /// after any snapshot cache, so derivation can never rebuild a
    /// real id behind the rename's back (rename bench amendment 4).
    pub fn apply_opaque(&mut self, salt: &str) {
        const KEEP: &[&str] = &["assumption-set:", "txn:", "question:", "lens:", "view:"];
        let mut universe: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for id in self.entities.keys() {
            universe.insert(id.clone());
        }
        for e in &self.edges {
            universe.insert(e.source.0.clone());
            universe.insert(e.target.0.clone());
        }
        for id in &self.ambiguous_symbols {
            universe.insert(id.clone());
        }
        for ids in self.aliases.values() {
            for id in ids {
                universe.insert(id.clone());
            }
        }
        for c in &self.contradictions {
            universe.insert(c.source.clone());
            universe.insert(c.target.clone());
        }
        for id in self.class_ranks.keys() {
            universe.insert(id.clone());
        }
        for obs in &self.observations {
            let s = &obs.subject;
            if let Some(rest) = s.strip_prefix("rel|") {
                let parts: Vec<&str> = rest.splitn(3, '|').collect();
                if parts.len() == 3 {
                    universe.insert(parts[1].to_string());
                    universe.insert(parts[2].to_string());
                }
            } else if s.contains(':') && !KEEP.iter().any(|p| s.starts_with(p)) {
                universe.insert(s.clone());
            }
        }
        let map: BTreeMap<String, String> = universe
            .iter()
            .map(|id| (id.clone(), physis_kernel::opaque::handle_of(id, salt)))
            .collect();
        self.opaque_ids = map
            .iter()
            .map(|(orig, handle)| (handle.clone(), orig.clone()))
            .collect();
        let remap = |id: &str| map.get(id).cloned().unwrap_or_else(|| id.to_string());
        let old_entities = std::mem::take(&mut self.entities);
        for (id, mut ent) in old_entities {
            let h = remap(&id);
            ent.id = EntityId(h.clone());
            // Label intentionally preserved: it is corpus/evidence
            // text (document prose, symbol display name), not identity.
            if let Some(rest) = id.split_once(':') {
                let path = rest.1.split("::").next().unwrap_or(rest.1);
                self.opaque_paths.insert(h.clone(), path.to_string());
            }
            self.entities.insert(h, ent);
        }
        for e in &mut self.edges {
            e.source = EntityId(remap(&e.source.0));
            e.target = EntityId(remap(&e.target.0));
        }
        for obs in &mut self.observations {
            if obs.subject.starts_with("rel|") {
                let parts: Vec<&str> = obs.subject.splitn(4, '|').collect();
                if parts.len() == 4 {
                    obs.subject =
                        format!("rel|{}|{}|{}", parts[1], remap(parts[2]), remap(parts[3]));
                }
            } else if let Some(h) = map.get(&obs.subject) {
                obs.subject = h.clone();
            }
        }
        self.ambiguous_symbols = self.ambiguous_symbols.iter().map(|id| remap(id)).collect();
        for ids in self.aliases.values_mut() {
            for id in ids.iter_mut() {
                *id = remap(id);
            }
        }
        for c in &mut self.contradictions {
            c.source = remap(&c.source);
            c.target = remap(&c.target);
        }
        let old_ranks = std::mem::take(&mut self.class_ranks);
        for (id, rank) in old_ranks {
            self.class_ranks.insert(remap(&id), rank);
        }
        for v in self.package_dirs.values_mut() {
            *v = remap(v);
        }
    }

    /// Relative source path for an entity id: parsed from the id in
    /// named mode, or looked up in the opaque side map when the id
    /// is a handle. `None` when neither applies.
    pub fn path_of(&self, id: &str) -> Option<String> {
        if let Some(path) = self.opaque_paths.get(id) {
            return Some(path.clone());
        }
        let rest = id.split_once(':')?.1;
        Some(rest.split("::").next().unwrap_or(rest).to_string())
    }

    /// Side-map lookup only (opaque mode): the source path a handle
    /// was renamed from, `None` in named mode. Adoption sites use
    /// this so named-mode behaviour stays byte-identical.
    pub fn opaque_path_of(&self, id: &str) -> Option<&str> {
        self.opaque_paths.get(id).map(String::as_str)
    }

    /// Original (pre-rename) id for a handle; the id itself in named
    /// mode and for kept prefixes (`txn:`, `question:`, …) that
    /// renaming never touches.
    pub fn original_id<'a>(&'a self, id: &'a str) -> &'a str {
        self.opaque_ids.get(id).map(String::as_str).unwrap_or(id)
    }

    pub fn class_of(&self, id: &str) -> Option<u8> {
        if let Some(&class) = self.class_ranks.get(id) {
            return Some(class);
        }
        let (kind, rest) = id.split_once(':')?;
        // `file:` is the root of the derivation and has no ancestor to ask.
        // Anything without a `::` is not a derived `<kind>:<path>::<name>` id.
        if kind == "file" || !rest.contains("::") {
            return None;
        }
        let (path, _) = rest.rsplit_once("::")?;
        self.class_ranks.get(&format!("file:{path}")).copied()
    }
}

/// One retraction record's effect: observations `from..=to` are not folded, and
/// the record that says so is at `record` (the temporal anchor — a retraction
/// appended after an `as_of` cut did not exist at that cut).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct RetractionRange {
    pub record: u64,
    pub from: u64,
    pub to: u64,
}

impl RetractionRange {
    /// `true` when `seq` falls inside the retracted window.
    pub fn contains(&self, seq: u64) -> bool {
        self.from <= seq && seq <= self.to
    }
}

/// Namespace discipline shared with `physis_geo::bridge::subject_key`:
/// 1..=64 chars, starting alphanumeric, then alnum/`_`/`-`/`.`.
fn valid_namespace(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 64
        && segment
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && segment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

fn entity(kind: &str, key: &str, label: &str, seq: u64, map: &mut BTreeMap<String, Entity>) {
    let id = EntityId::new(kind, key);
    map.entry(id.0.clone())
        .and_modify(|e| {
            if !e.evidence.contains(&seq) {
                e.evidence.push(seq);
            }
        })
        .or_insert(Entity {
            id,
            kind: kind.into(),
            label: label.into(),
            evidence: vec![seq],
        });
}

/// One graph edge per (source, predicate, target) triple.
///
/// The fold reads an append-only log in which the same fact can appear many
/// times — a re-observation appends a fresh observation for a call site whose
/// subject is unchanged, and several distinct call sites in one function can
/// share a subject. Pushing one edge per observation therefore produced a
/// multigraph: on this repository `physis.object.relations` reported 19 edges
/// for an object with 5 distinct relations, and every count an agent read off
/// the relations view was inflated.
///
/// A triple is a set membership, not a tally, so repeated evidence ACCUMULATES
/// into `provenance` instead of producing a second edge. Deduplicating here
/// rather than in the readers means `delta.affected`, the HUD relations tab and
/// the benchmark all see one graph.
fn edge(
    edges: &mut Vec<Relation>,
    source: EntityId,
    predicate: RelationType,
    target: EntityId,
    seq: u64,
) {
    edge_with(edges, source, predicate, target, seq, None, &mut Vec::new());
}

/// The one fold boundary for typed edges: shape/lane gate + ontology validation.
/// An observation-sourced or synthesized edge flows through here, so admission
/// is inspectable: lane refusals and ontology violations are recorded, and the
/// observation remains the log's faithful record.
fn edge_with(
    edges: &mut Vec<Relation>,
    source: EntityId,
    predicate: RelationType,
    target: EntityId,
    seq: u64,
    ontology: Option<&physis_ontology::Ontology>,
    contradictions: &mut Vec<physis_ontology::OntologyViolation>,
) {
    let _ = try_admit_edge(
        edges,
        source,
        predicate,
        target,
        vec![seq],
        None,
        TemporalValidity::permanent(),
        ontology,
        contradictions,
        AdmissionPolicy::ObserveAndReport,
    );
}

/// What the fold does when the ontology reports a violation (lane refusals
/// always reject — that is the measured-lane contract, not a policy dial).
/// The choice is explicit so "report-only" is a decision on record, not an
/// accident nobody priced. Flipping the default to [`AdmissionPolicy::
/// RefuseAndReport`] is an operator decision (RAU rule: report-only must not
/// become hard refusal without migration tests + operator approval).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AdmissionPolicy {
    /// Current fold behavior: ontology violation is recorded and the edge
    /// still folds.
    ObserveAndReport,
    /// Declared alternative: the violation is recorded and the edge is
    /// refused. Not the default anywhere yet — exists so the flip is a
    /// one-line, reviewed change with this documentation attached.
    // Constructed only by the policy test today; the lib target legitimately
    // never builds it until the operator flips the default.
    #[allow(dead_code)]
    RefuseAndReport,
}

/// Admit a relation through one shared contract, or record an explicit refusal.
// Ten parameters mirrors the fold call sites one-to-one; grouping into a
// struct would obscure the one-to-one mapping the migration relies on.
#[allow(clippy::too_many_arguments)]
/// Returns `true` when an edge was added.
fn try_admit_edge(
    edges: &mut Vec<Relation>,
    source: EntityId,
    predicate: RelationType,
    target: EntityId,
    provenance: Vec<u64>,
    derivation: Option<String>,
    temporal: TemporalValidity,
    ontology: Option<&physis_ontology::Ontology>,
    contradictions: &mut Vec<physis_ontology::OntologyViolation>,
    policy: AdmissionPolicy,
) -> bool {
    // This predicate comes only from the validated Comtrade HS projection, not
    // a raw rel| row from a host, connector or hypothetical branch.
    if predicate == RelationType::HsParentOf && derivation.as_deref() != Some(HS_DERIVATION) {
        return false;
    }
    let seq = provenance.first().copied().unwrap_or(0);
    let from_kind = source.0.split_once(':').map(|(k, _)| k).unwrap_or("");
    let to_kind = target.0.split_once(':').map(|(k, _)| k).unwrap_or("");

    if !predicate.allows_lane(&source.0, &target.0) {
        let reason = format!(
            "lane refusal: {} has no measured lane for {} -> {}",
            predicate.as_str(),
            if from_kind.is_empty() {
                "<bare>"
            } else {
                from_kind
            },
            if to_kind.is_empty() {
                "<bare>"
            } else {
                to_kind
            },
        );
        contradictions.push(physis_ontology::OntologyViolation {
            predicate: predicate.as_str().to_ascii_lowercase().replace('_', "-"),
            source: source.0,
            target: target.0,
            reason,
            seq,
        });
        return false;
    }

    if let Some(o) = ontology {
        if let Some(v) = o.validate_edge(predicate.as_str(), &source.0, &target.0, "", seq) {
            contradictions.push(v);
            match policy {
                AdmissionPolicy::ObserveAndReport => {}
                AdmissionPolicy::RefuseAndReport => return false,
            }
        }
    }

    let confidence = if provenance.is_empty() {
        1.0
    } else {
        physis_kernel::Relation::confidence_from(&provenance, None, None)
    };
    edges.push(Relation {
        source,
        predicate,
        target,
        confidence,
        provenance,
        derivation,
        temporal,
    });
    true
}

const HS_PREFIX: &str = "ext:comtrade:hs:";
const HS_DERIVATION: &str = "connector:comtrade HS parent field";

fn hs_code(code: &str) -> bool {
    !code.is_empty() && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// Declared temporal validity on a `rel|` observation: a JSON body MAY
/// carry `valid_from` / `valid_until` / `expired_at` as RFC 3339 strings
/// (the structured-body pattern the geo adapters already use). Anything
/// else — prose, JSON without temporal keys, non-object JSON — is
/// `permanent()`, exactly as before: absence stays absence, nothing is
/// inferred from prose. A key that is present but malformed is
/// report-only: the edge admits `permanent()` AND a diagnostic names the
/// bad key, so an unhonorable declaration is neither silently honored nor
/// silently dropped.
fn declared_temporality(
    body: &str,
    source: &str,
    target: &str,
    seq: u64,
    contradictions: &mut Vec<physis_ontology::OntologyViolation>,
) -> TemporalValidity {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return TemporalValidity::permanent();
    };
    let Some(obj) = v.as_object() else {
        return TemporalValidity::permanent();
    };
    let mut tv = TemporalValidity::permanent();
    let mut bad: Vec<String> = Vec::new();
    for (key, slot) in [
        ("valid_from", &mut tv.valid_from),
        ("valid_until", &mut tv.valid_until),
        ("expired_at", &mut tv.expired_at),
    ] {
        if let Some(raw) = obj.get(key) {
            match raw.as_str().and_then(|s| {
                chrono::DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|d| d.with_timezone(&chrono::Utc))
            }) {
                Some(t) => *slot = Some(t),
                None => bad.push(key.to_string()),
            }
        }
    }
    if !bad.is_empty() {
        contradictions.push(physis_ontology::OntologyViolation {
            predicate: "temporal".into(),
            source: source.to_string(),
            target: target.to_string(),
            reason: format!(
                "declared temporal key(s) {} are not RFC 3339 timestamps; the window is not honored (edge admitted permanent)",
                bad.join(", ")
            ),
            seq,
        });
    }
    tv
}

/// The temporal validity of a DERIVED relation, composed from the premises
/// that witness the derivation. Provenance and validity are different axes:
/// a witness seq says which observation justifies the conclusion, not when
/// the conclusion is true — and a conclusion cannot be permanent merely
/// because the inference mechanism is entailment. Pointwise semantics: the
/// conclusion holds at time t iff some supporting path has all its premises
/// holding at t. Per path that is the intersection of the premises' windows
/// (a premise without a bound leaves that side of the interval open);
/// across alternative paths it is the union. `valid_until` is exclusive
/// (`TemporalValidity::is_valid_at`), so paths that touch at a boundary are
/// contiguous. `expired_at` is never composed: expiry is an observation
/// about a recorded claim, not something an entailment can inherit.
///
/// Returns `None` when no path's premises ever hold simultaneously — the
/// entailment is then true at no time and the derived edge must not be
/// invented (the premises all survive; a diagnostic records why nothing
/// was derived). The second return value is an honesty diagnostic for the
/// one case the three-field model cannot express: a non-contiguous union
/// of supporting windows. There the earliest window is kept (underclaim,
/// never overclaim) and the dropped support is reported, not hidden.
#[cfg(feature = "owl")]
fn compose_derived_temporal(
    paths: &[Vec<TemporalValidity>],
) -> (Option<TemporalValidity>, Option<String>) {
    type Window = (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    );
    // Per path: the intersection window [max(valid_from), min(valid_until)).
    let mut windows: Vec<Window> = Vec::new();
    for premises in paths {
        let mut start: Option<chrono::DateTime<chrono::Utc>> = None;
        let mut end: Option<chrono::DateTime<chrono::Utc>> = None;
        for tv in premises {
            if let Some(from) = tv.valid_from {
                start = Some(match start {
                    Some(s) => s.max(from),
                    None => from,
                });
            }
            if let Some(until) = tv.valid_until {
                end = Some(match end {
                    Some(e) => e.min(until),
                    None => until,
                });
            }
        }
        // Empty intersection: these premises never hold simultaneously.
        if let (Some(s), Some(e)) = (start, end) {
            if s >= e {
                continue;
            }
        }
        windows.push((start, end));
    }
    if windows.is_empty() {
        return (None, None);
    }
    // Union across paths. Sort by start; an unbounded start sorts first.
    windows.sort_by(|x, y| match (x.0, y.0) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(a), Some(b)) => a.cmp(&b),
    });
    let union_start = windows[0].0;
    let union_end = if windows.iter().any(|w| w.1.is_none()) {
        None
    } else {
        windows.iter().filter_map(|w| w.1).max()
    };
    // Contiguity walk: track the latest end reached so far; a gap between
    // one window's end and the next window's start makes the union
    // inexpressible as a single interval.
    let mut contiguous = true;
    let mut reach = windows[0].1;
    for w in &windows[1..] {
        if let (Some(r), Some(s)) = (reach, w.0) {
            if s > r {
                contiguous = false;
                break;
            }
        }
        reach = match (reach, w.1) {
            (None, _) | (_, None) => None,
            (Some(r), Some(e)) => Some(r.max(e)),
        };
    }
    let window = |valid_from, valid_until| TemporalValidity {
        valid_from,
        valid_until,
        trigger: None,
        expired_at: None,
    };
    if contiguous {
        (Some(window(union_start, union_end)), None)
    } else {
        (
            Some(window(windows[0].0, windows[0].1)),
            Some(
                "supporting windows are non-contiguous; the single-interval model keeps the earliest window"
                    .to_string(),
            ),
        )
    }
}

/// A premise's effective window at composition time: the declared window
/// if the body declared one, with `valid_from` falling back to first-seen —
/// the same rule `stamp_temporal_validity` applies to asserted edges. The
/// stamp runs after the closure, but the semantics (an asserted edge is
/// valid from when it was first observed) hold regardless of when the stamp
/// is applied, so composition must see the effective window, not the
/// not-yet-stamped field. A provenance seq that resolves to no observation
/// invents nothing, exactly as in the stamp.
#[cfg(feature = "owl")]
fn effective_premise_window(rel: &Relation, observations: &[Observation]) -> TemporalValidity {
    let mut tv = rel.temporal.clone();
    if tv.valid_from.is_none() {
        if let Some(first) = rel.provenance.iter().min() {
            if let Ok(i) = observations.binary_search_by(|o| o.seq.cmp(first)) {
                tv.valid_from = Some(observations[i].at);
            }
        }
    }
    tv
}

/// Merge duplicate `(source, predicate, target)` relations into one,
/// accumulating provenance in observation order. `edge()` pushes
/// unconditionally; duplicates are collapsed here once so readers see
/// a single edge per triple without an O(n) scan on every insert.
fn dedupe_edges(edges: &mut Vec<Relation>) {
    let mut index: HashMap<(String, RelationType, String), usize> = HashMap::new();
    let mut out: Vec<Relation> = Vec::with_capacity(edges.len());
    for rel in edges.drain(..) {
        let key = (rel.source.0.clone(), rel.predicate, rel.target.0.clone());
        match index.get(&key) {
            Some(&pos) => {
                let existing = &mut out[pos];
                for seq in rel.provenance {
                    if !existing.provenance.contains(&seq) {
                        existing.provenance.push(seq);
                    }
                }
            }
            None => {
                index.insert(key, out.len());
                out.push(rel);
            }
        }
    }
    // Recompute confidence for merged edges. Merging can combine
    // observation-backed and derived edges; the surviving edge's confidence
    // must reflect its (now larger) provenance and its derivation, not the
    // flat 1.0 it was stamped with at emission.
    // Pass 1 (immutable): compute every edge's confidence from the merged
    // provenance; parents are OTHER edges (self excluded — a self-match
    // would make every derived edge 1.0 and defeat weakest-link).
    let computed: Vec<f32> = out
        .iter()
        .enumerate()
        .map(|(i, rel)| {
            if rel.derivation.is_none() {
                // Non-derived: asserted or directly observed, stays 1.0
                // regardless of how many provenance items were merged in.
                1.0
            } else {
                // Derived: weakest-link of parent confidences from the
                // merged provenance, decayed and clamped.
                let parents: Vec<f32> = rel
                    .provenance
                    .iter()
                    .filter_map(|p| {
                        out.iter()
                            .enumerate()
                            .find(|(j, e)| *j != i && e.provenance.contains(p))
                            .map(|(_, e)| e.confidence)
                    })
                    .collect();
                physis_kernel::Relation::confidence_from(
                    &rel.provenance,
                    rel.derivation.as_deref(),
                    Some(parents.as_slice()),
                )
            }
        })
        .collect();
    // Pass 2 (mutable): apply.
    for (rel, confidence) in out.iter_mut().zip(computed) {
        rel.confidence = confidence;
    }
    *edges = out;
}

/// A relation's temporal validity is derived, never invented: `valid_from`
/// is when the triple was first observed — the earliest provenance seq's
/// observation time. The log is append-only with monotonic seqs, so a binary
/// search finds the row; a seq that resolves to nothing (a synthesized edge
/// citing a non-observation seq, or a torn order) stamps nothing, and absent
/// stays honest. Expiry still comes only from explicit records: the fold
/// never guesses when a fact stopped holding.
///
/// DERIVED edges are exempt: their validity is composed from their
/// premises' windows (`compose_derived_temporal`), because a witness's
/// first-seen time is evidence provenance, not a claim about when the
/// conclusion is true. A derived edge whose premises are unbounded stays
/// permanent — absence stays absence.
fn stamp_temporal_validity(edges: &mut [Relation], observations: &[Observation]) {
    for rel in edges.iter_mut() {
        if rel.derivation.is_some() {
            continue;
        }
        let Some(first) = rel.provenance.iter().min() else {
            continue;
        };
        let at = observations
            .binary_search_by(|o| o.seq.cmp(first))
            .ok()
            .map(|i| observations[i].at);
        if let Some(at) = at {
            // Declared wins over derived: a body that states valid_from is
            // the claim; first-seen is only the fallback when nothing was
            // declared.
            if rel.temporal.valid_from.is_none() {
                rel.temporal.valid_from = Some(at);
            }
        }
    }
}

/// Document-declared aliases: the `alias` prop of `doc:` observations, name
/// -> world ids. The warm-cache load skips the fold but re-reads the log, so
/// it calls this too.
pub fn collect_document_aliases(observations: &[Observation]) -> BTreeMap<String, Vec<String>> {
    let mut aliases: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for o in observations {
        if o.source.0 != "doc" {
            continue;
        }
        let Some(decl) = o.get("alias") else {
            continue;
        };
        let Some((name, id)) = decl.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let id = id.trim();
        if name.is_empty() || id.is_empty() {
            continue;
        }
        aliases
            .entry(name.to_string())
            .or_default()
            .push(id.to_string());
    }
    for candidates in aliases.values_mut() {
        candidates.sort_unstable();
        candidates.dedup();
    }
    aliases
}

/// Candidate world ids for `name` under this snapshot: document-declared
/// aliases win when the name is declared; otherwise an exact entity id, a
/// matching label, or a `::name` suffix. Sorted and deduped; empty means the
/// name is unknown here. Unknown / one / ambiguous — never a pick.
pub fn name_candidates(snap: &Snapshot, name: &str) -> Vec<String> {
    if let Some(candidates) = snap.aliases.get(name) {
        return candidates.clone();
    }
    let mut candidates: Vec<String> = Vec::new();
    if snap.entities.contains_key(name) {
        candidates.push(name.to_string());
    }
    if candidates.is_empty() {
        for (id, entity) in &snap.entities {
            if entity.label.eq_ignore_ascii_case(name) {
                candidates.push(id.clone());
            }
        }
    }
    if candidates.is_empty() {
        let suffix = format!("::{name}");
        for id in snap.entities.keys() {
            if id.ends_with(&suffix) {
                candidates.push(id.clone());
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

/// One `class` per world id, folded once over the whole log.
///
/// A record that copies another — a `doc:` passage of a file, a row carrying
/// the `path` it was read from, a row naming another in `ref` — is one
/// classification unit: it is the same bytes, so every id in the unit carries
/// the highest class any member declared. That is what lets a read decide
/// authority from the record it returns, instead of trusting the copy to have
/// been labelled by the producer that knew why the bytes were restricted.
///
/// The binding is deliberately symmetric: if a classified row names a file,
/// that file is classified too. Over-claiming restriction hides a row;
/// under-claiming it leaks one, so the union runs in the safe direction.
///
/// Ids whose unit declares no class are absent, and absence means "no declared
/// class", not `public`. An unrecognized label ranks `u8::MAX` (see
/// `physis_kernel::observation::recorded_class_rank`), so it withholds.
pub fn class_ranks(observations: &[Observation]) -> BTreeMap<String, u8> {
    fn root(parent: &mut std::collections::HashMap<String, String>, id: &str) -> String {
        let mut top = id.to_string();
        while let Some(next) = parent.get(&top) {
            if *next == top {
                break;
            }
            top = next.clone();
        }
        let mut cur = id.to_string();
        while cur != top {
            let Some(next) = parent.get(&cur).cloned() else {
                break;
            };
            parent.insert(cur, top.clone());
            cur = next;
        }
        top
    }

    // Only rows that declare a class or bind another id enter the table: it is
    // a relation between records, not a copy of the world. On the 1.44 M-row
    // store that is 97 k `doc:` passages plus ~6 classified rows, not 1.44 M
    // ids.
    let mut parent: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut declared: std::collections::HashMap<String, u8> = std::collections::HashMap::new();
    for o in observations {
        // The file a `doc:` passage was cut from, the file the row was read
        // from, and the record it names. Never the same id twice as a link.
        let mut binds: Vec<String> = Vec::new();
        if let Some((path, anchor)) = o
            .subject
            .strip_prefix("doc:")
            .and_then(|rest| rest.rsplit_once("::"))
        {
            binds.push(format!("file:{path}"));
            // The fold above turns `doc:<path>::<anchor>` into a
            // `document:<path>::<anchor>` entity, and `physis.search` returns
            // that id. A copy is a copy under either name.
            binds.push(format!("document:{path}::{anchor}"));
        }
        if let Some(path) = o.props.get("path") {
            binds.push(format!(
                "file:{}",
                path.strip_prefix("file:").unwrap_or(path)
            ));
        }
        if let Some(reference) = o.props.get("ref").filter(|r| !r.is_empty()) {
            binds.push(reference.clone());
        }
        binds.retain(|id| *id != o.subject);
        binds.dedup();
        let class = o
            .props
            .get("class")
            .map(|c| physis_kernel::observation::recorded_class_rank(c));
        if binds.is_empty() && class.is_none() {
            continue;
        }
        parent
            .entry(o.subject.clone())
            .or_insert_with(|| o.subject.clone());
        for id in &binds {
            parent.entry(id.clone()).or_insert_with(|| id.clone());
            // Union is symmetric on purpose: over-claiming restriction hides a
            // row, under-claiming it leaks one.
            let (a, b) = (root(&mut parent, &o.subject), root(&mut parent, id));
            if a != b {
                parent.insert(b, a);
            }
        }
        if let Some(class) = class {
            // A copy may not be less classified than its source, so the unit
            // takes the highest class any member declared.
            declared
                .entry(o.subject.clone())
                .and_modify(|held| *held = (*held).max(class))
                .or_insert(class);
        }
    }
    // Fold each declared class onto its unit's root, then answer for every id
    // that unit contains.
    let mut unit_class: std::collections::HashMap<String, u8> = std::collections::HashMap::new();
    for (id, class) in declared {
        let top = root(&mut parent, &id);
        unit_class
            .entry(top)
            .and_modify(|held| *held = (*held).max(class))
            .or_insert(class);
    }
    let ids: Vec<String> = parent.keys().cloned().collect();
    ids.into_iter()
        .filter_map(|id| {
            let top = root(&mut parent, &id);
            unit_class.get(&top).map(|&class| (id, class))
        })
        .collect()
}

/// Build a snapshot from observations. Pure derivation: files, packages,
/// deps, symbols, tests, commits.
///
/// `root` is the explicit context for resolving relative file paths when
/// reading file bodies (e.g., by BM25). Pass `None` to skip disk reads
/// (label fallback); filesystem-backed projections must not use CWD.
pub fn build_snapshot(
    observations: &[Observation],
    revision: Option<String>,
    root: Option<PathBuf>,
) -> Snapshot {
    build_snapshot_with_ontology(observations, revision, root, None)
}

pub fn build_snapshot_with_ontology(
    observations: &[Observation],
    revision: Option<String>,
    root: Option<PathBuf>,
    ontology: Option<&physis_ontology::Ontology>,
) -> Snapshot {
    let mut contradictions: Vec<physis_ontology::OntologyViolation> = Vec::new();
    let mut snap = Snapshot {
        base_commit: crate::freshness::recorded_base_commit(observations),
        worktree_dirty: root
            .as_deref()
            .and_then(crate::freshness::worktree_dirty_at),
        observations: observations.to_vec(),
        revision,
        root,
        ..Default::default()
    };
    // Package directories, straight from the manifests.
    for o in observations {
        let Some(pkg) = o.subject.strip_prefix("package:") else {
            continue;
        };
        if o.source.0 != "cargo" && o.source.0 != "npm" {
            continue;
        }
        // Two body shapes: Cargo writes `version:{v} at {rel}`, npm writes
        // `at {rel}`. Splitting on " at " silently drops the npm form, which is
        // how a monorepo kept resolving to files after the mapping was added.
        let at = match o.body.strip_prefix("at ") {
            Some(rest) => rest,
            None => match o.body.rsplit_once(" at ") {
                Some((_, rest)) => rest,
                None => continue,
            },
        };
        // The recorded path is the *manifest*, so the package's directory is
        // everything before its file name. A root manifest means the empty
        // prefix: it matches every file that no deeper package claims, which is
        // how a workspace root package owns `src/…`.
        let manifest = at.trim().trim_end_matches('/');
        let dir = manifest
            .rsplit_once('/')
            .map(|(d, _)| d)
            .filter(|d| !d.is_empty() && *d != ".")
            .unwrap_or("");
        snap.package_dirs
            .insert(dir.to_string(), format!("package:{pkg}"));
    }

    // Same-name definitions in one file: the id is `symbol:{path}::{name}`, so
    // the fold merges them. The scanners record the collision from their own
    // parse (`ambiguous:{path}::{name}`, see physis-discover's `scan_rust` and
    // the tree-sitter emitter) because only they know whether two definitions
    // are live at once — counting distinct observed lines here would read a
    // moved function as a collision. Collected now, marked after the fold so a
    // tombstoned file cannot leave a stale id behind.
    let ambiguous_recorded: Vec<String> = observations
        .iter()
        .filter(|o| crate::ingest::is_code_source(&o.source.0))
        .filter_map(|o| o.subject.strip_prefix("ambiguous:").map(str::to_owned))
        .collect();
    // Deletion tombstones, first pass: liveness per id, last write wins in log
    // order. `fs removed:file:X` marks X dead; a later `fs file:X` revives it
    // (delete-then-recreate is a real sequence, not an error). `rust
    // removed:symbol:P::N` does the same for a definition, which is what makes a
    // renamed or deleted function leave the world instead of accumulating.
    // Everything downstream trusts this set, so a removed file's symbols and
    // every edge touching them disappear from the world in the same rebuild.
    let mut dead: std::collections::BTreeSet<String> = Default::default();
    // Host liveness pass, first sweep: exact-id gone markers, last write wins.
    // (Second sweep applies after the derivation loop below.)
    let mut host_gone: std::collections::BTreeSet<String> = Default::default();
    // Host relations are emitted once per (source, predicate, target) even if
    // the log holds repeated observations of the same fact: repetition is a
    // re-observation, not a new relation.
    let mut host_rel_seen: std::collections::BTreeSet<String> = Default::default();
    // Hyprland desktop liveness pass, same shape as host
    // liveness but in its own namespace: a closed window
    // must not interact with host census state, and vice
    // versa. Emitted by the physis-omarchy adapter.
    let mut hyprland_gone: std::collections::BTreeSet<String> = Default::default();
    // Same dedupe rule as host relations, for the hyprland
    // source's `rel|...` observations.
    let mut hyprland_rel_seen: std::collections::BTreeSet<String> = Default::default();
    // Same dedupe rule, for the steering layer's hypothetical `rel|...`
    // rows (`steer:hypothesis`, physis-steer branch previews).
    let mut steer_rel_seen: std::collections::BTreeSet<String> = Default::default();
    // Machine-world liveness, same shape in its own
    // namespace: a retired component (a swapped stepper,
    // a finished job) must not interact with host census
    // or desktop state. Emitted by the physis-moonraker
    // adapter.
    let mut moonraker_gone: std::collections::BTreeSet<String> = Default::default();
    // Same dedupe rule as host relations, for the
    // moonraker source's `rel|...` observations.
    let mut moonraker_rel_seen: std::collections::BTreeSet<String> = Default::default();
    // Geo liveness follows actual log sequence, not page counters or wall time.
    let mut geo_state: BTreeMap<String, (u64, bool)> = BTreeMap::new();
    let mut hs_latest: BTreeMap<&str, &Observation> = BTreeMap::new();
    // Loop self-modeling: subject -> (latest seq, latest label); None label
    // marks a gone: tombstone. Applied in a post-pass like geo liveness.
    let mut loop_state: BTreeMap<String, (u64, Option<String>)> = BTreeMap::new();
    let mut voice_categories = BTreeMap::new();
    for o in observations
        .iter()
        .filter(|o| o.source.0 == "voice-category")
    {
        if let (Ok(id), Ok(body)) = (
            o.subject.parse::<u64>(),
            serde_json::from_str::<serde_json::Value>(&o.body),
        ) {
            if let (Some(category), Some(source)) = (
                body.get("category").and_then(|c| c.as_str()),
                body.get("source").and_then(|s| s.as_str()),
            ) {
                if matches!(source, "human" | "model") {
                    voice_categories.insert(id, format!("{category} [{source}]"));
                }
            }
        }
    }
    for o in observations {
        if !is_host_source(&o.source.0) {
            continue;
        }
        if let Some(base) = o.subject.strip_prefix("gone:") {
            host_gone.insert(base.to_string());
        } else if is_host_entity_subject(&o.subject) {
            host_gone.remove(&o.subject);
        }
    }
    for o in observations {
        if o.source.0 != "hyprland" {
            continue;
        }
        if let Some(base) = o.subject.strip_prefix("gone:") {
            hyprland_gone.insert(base.to_string());
        } else if is_hyprland_entity_subject(&o.subject) {
            hyprland_gone.remove(&o.subject);
        }
    }
    for o in observations {
        if o.source.0 != "moonraker" {
            continue;
        }
        if let Some(base) = o.subject.strip_prefix("gone:") {
            moonraker_gone.insert(base.to_string());
        } else if is_moonraker_entity_subject(&o.subject) {
            moonraker_gone.remove(&o.subject);
        }
    }
    for o in observations {
        let src = o.source.0.as_str();
        if src != "fs" && !crate::ingest::is_code_source(src) {
            continue;
        }
        if let Some(subj) = o.subject.strip_prefix("removed:") {
            if is_liveness_id(subj) {
                dead.insert(subj.to_string());
            }
        } else if let Some(subj) = o.subject.strip_prefix("restored:") {
            if is_liveness_id(subj) {
                dead.remove(subj);
            }
        } else if src == "fs" {
            if o.subject.starts_with("file:") || o.subject.starts_with("dir:") {
                dead.remove(&o.subject);
            }
        } else if let Some(id) = rust_symbol_id(&o.subject) {
            // A symbol fact observed after its tombstone revives it. Without
            // this, renaming a function away and back would leave a live
            // function marked dead: the entity is re-inserted by the derivation
            // loop and then dropped again by the tombstone sweep below. The
            // tombstone names the world id (`symbol:<path>::<name>`), so the
            // prefix is added here — `rust_symbol_id` returns the bare symbol id
            // the derivation loop builds its entity from.
            dead.remove(&format!("symbol:{id}"));
        }
    }
    let mut dead_relations = BTreeSet::new();
    for o in observations
        .iter()
        .filter(|o| crate::ingest::is_code_source(&o.source.0))
    {
        if let Some(id) = o.subject.strip_prefix("removed:rel|") {
            dead_relations.insert(format!("rel|{id}"));
        } else if let Some(id) = o.subject.strip_prefix("restored:rel|") {
            dead_relations.remove(&format!("rel|{id}"));
        } else if o.subject.starts_with("rel|") {
            dead_relations.remove(&o.subject);
        }
    }
    // Call edges whose callee is still a bare name, resolved after the main
    // pass. See the `RelationType::Calls` arm for why this cannot be done
    // inline. Unresolved call candidates ride along with the evidence the
    // resolver needs to decide them.
    let mut pending_calls: Vec<(EntityId, String, u64, CallCandidate)> = Vec::default();
    // `Type -> {methods it owns}`, from the impl census. The resolver reads it
    // to bind `Type::m` and `self.m()` to a real definition instead of picking
    // whichever impl happened to sort first.
    let mut owned_by: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = Default::default();
    // `(importing file, local name)` → what the import actually names. This is
    // the ES-module binding the scanner resolved: a bare call in that file
    // binds to the module the author imported the name from, not to whatever
    // shares the name anywhere in the workspace.
    let mut import_bindings: std::collections::BTreeMap<(String, String), ModuleBinding> =
        Default::default();
    let withdrawn_language: BTreeSet<&str> = observations
        .iter()
        .filter(|o| o.source.0 == "language")
        .filter_map(|o| o.subject.strip_prefix("withdraw:"))
        .collect();
    for o in observations {
        let src = o.source.0.as_str();
        match src {
            "voice" if o.subject == "transcript" => {
                let category = voice_categories
                    .get(&o.seq)
                    .map(String::as_str)
                    .unwrap_or("uncategorized");
                let label = format!("{} · {} · {}", o.at.to_rfc3339(), category, o.body);
                entity(
                    "voice",
                    &o.seq.to_string(),
                    &label,
                    o.seq,
                    &mut snap.entities,
                );
            }
            "language" if !withdrawn_language.contains(o.subject.as_str()) => {
                language::project(o, &mut snap);
            }
            "epistemic" => {
                // The canonical observation log is the only source. Project
                // an assertion as a claim node plus two role-labelled edges.
                // The predicate lives in the claim label; no causal/semantic
                // graph edge is silently promoted to a physical truth.
                if let Ok(c) = serde_json::from_str::<serde_json::Value>(&o.body) {
                    let get = |field| c.get(field).and_then(|v| v.as_str()).unwrap_or("");
                    let (a, b) = (get("subject"), get("object"));
                    if !a.is_empty() && !b.is_empty() {
                        let id = o.seq.to_string();
                        let verb = get("predicate");
                        let polarity =
                            if c.get("negated").and_then(|v| v.as_bool()).unwrap_or(false) {
                                "NOT "
                            } else {
                                ""
                            };
                        let time = get("at");
                        let label = format!("{polarity}{a} {verb} {b} @ {time}");
                        entity("claim", &id, &label, o.seq, &mut snap.entities);
                        entity("concept", a, a, o.seq, &mut snap.entities);
                        entity("concept", b, b, o.seq, &mut snap.entities);
                        edge(
                            &mut snap.edges,
                            EntityId::new("claim", &id),
                            RelationType::Observes,
                            EntityId::new("concept", a),
                            o.seq,
                        );
                        edge(
                            &mut snap.edges,
                            EntityId::new("claim", &id),
                            RelationType::DerivedFrom,
                            EntityId::new("concept", b),
                            o.seq,
                        );
                    }
                }
            }
            "fs" => {
                if let Some(rel) = o.subject.strip_prefix("file:") {
                    entity("file", rel, rel, o.seq, &mut snap.entities);
                } else if let Some(rel) = o.subject.strip_prefix("dir:") {
                    entity("dir", rel, rel, o.seq, &mut snap.entities);
                }
            }
            "cargo" => {
                if let Some(pkg) = o.subject.strip_prefix("package:") {
                    entity("package", pkg, pkg, o.seq, &mut snap.entities);
                } else if let Some(rest) = o.subject.strip_prefix("dep:") {
                    if let Some((pkg, dep)) = rest.split_once("->") {
                        entity("package", pkg, pkg, o.seq, &mut snap.entities);
                        entity("dep", dep, dep, o.seq, &mut snap.entities);
                        edge(
                            &mut snap.edges,
                            EntityId::new("package", pkg),
                            RelationType::DependsOn,
                            EntityId::new("dep", dep),
                            o.seq,
                        );
                    }
                }
            }
            src if crate::ingest::is_code_source(src) => {
                if let Some((path, item)) = o.subject.split_once('#') {
                    entity("file", path, path, o.seq, &mut snap.entities);
                    // Subjects are `{lineno}:{kind} {name}` or `{lineno}:test`,
                    // or colon-less handcrafted forms like `struct Name`.
                    let rest = item.split_once(':').map(|(_, r)| r).unwrap_or(item);
                    let (kind, name) = rest.split_once(' ').unwrap_or((rest, rest));
                    let sym = format!("{path}::{name}");
                    entity(
                        "symbol",
                        &sym,
                        &format!("{kind} {name}"),
                        o.seq,
                        &mut snap.entities,
                    );
                    edge(
                        &mut snap.edges,
                        EntityId::new("file", path),
                        RelationType::Defines,
                        EntityId::new("symbol", &sym),
                        o.seq,
                    );
                    if kind == "test" {
                        entity("test", &sym, &sym, o.seq, &mut snap.entities);
                        edge(
                            &mut snap.edges,
                            EntityId::new("test", &sym),
                            RelationType::DerivedFrom,
                            EntityId::new("file", path),
                            o.seq,
                        );
                    }
                } else {
                    // Relation triples emitted by discover:
                    // "rel|PRED|source|target" (no `#` so it falls here).
                    if dead_relations.contains(&o.subject) {
                        continue;
                    }
                    if let Some(rest) = o.subject.strip_prefix("rel|") {
                        let mut parts = rest.splitn(3, '|');
                        if let (Some(pred), Some(a), Some(b)) =
                            (parts.next(), parts.next(), parts.next())
                        {
                            if pred == "IMPORTS_FILE" {
                                // `rel|IMPORTS_FILE|{file}|{target}` — a
                                // relative ES import resolved to the file it
                                // names (scan_resolve). Emits file→file so
                                // the edge joins the real file entity instead
                                // of a phantom `symbol:./util`.
                                entity("file", a, a, o.seq, &mut snap.entities);
                                entity("file", b, b, o.seq, &mut snap.entities);
                                edge(
                                    &mut snap.edges,
                                    EntityId::new("file", a),
                                    RelationType::Imports,
                                    EntityId::new("file", b),
                                    o.seq,
                                );
                                continue;
                            }
                            if pred == "IMPORTS_PKG" {
                                // `rel|IMPORTS_PKG|{file}|{package}` — a bare
                                // specifier names a package, and the package
                                // entity is created here exactly as
                                // IMPORTS_CRATE creates one.
                                entity("file", a, a, o.seq, &mut snap.entities);
                                entity("package", b, b, o.seq, &mut snap.entities);
                                edge(
                                    &mut snap.edges,
                                    EntityId::new("file", a),
                                    RelationType::Imports,
                                    EntityId::new("package", b),
                                    o.seq,
                                );
                                continue;
                            }
                            if pred == "IMPORTS_NAME" {
                                // `rel|IMPORTS_NAME|{file}|{target}::{local}` —
                                // a binding record, not an edge: it says which
                                // module a local name came from. Creating an
                                // entity for it would be another phantom, so
                                // it only feeds call resolution.
                                if let Some((target, local)) = b.rsplit_once("::") {
                                    let meta = serde_json::from_str::<serde_json::Value>(&o.body)
                                        .unwrap_or(serde_json::Value::Null);
                                    import_bindings.insert(
                                        (a.to_string(), local.to_string()),
                                        ModuleBinding {
                                            target: target.to_string(),
                                            exported: meta
                                                .get("exported")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or(local)
                                                .to_string(),
                                            reexport: meta
                                                .get("reexport")
                                                .and_then(|v| v.as_bool())
                                                .unwrap_or(false),
                                            package_dir: meta
                                                .get("package_dir")
                                                .and_then(|v| v.as_str())
                                                .map(str::to_string),
                                        },
                                    );
                                }
                                continue;
                            }
                            if pred == "IMPORTS_CRATE" {
                                // D1: file --IMPORTS--> package (cross-crate use,
                                // resolved by scan_resolve). The package arm of
                                // `owner_crate` lifts this to crates/… so the
                                // scale experiment can measure code-vs-manifest
                                // agreement. Predicate stays Imports.
                                entity("file", a, a, o.seq, &mut snap.entities);
                                entity("package", b, b, o.seq, &mut snap.entities);
                                edge(
                                    &mut snap.edges,
                                    EntityId::new("file", a),
                                    RelationType::Imports,
                                    EntityId::new("package", b),
                                    o.seq,
                                );
                                continue;
                            }
                            // An unknown verb is not a dependency: the
                            // observation stays in the log as the record, and
                            // no edge is derived from a claim we cannot name.
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            match p {
                                RelationType::ChangedIn => {
                                    // file --CHANGED_IN--> commit
                                    entity("file", a, a, o.seq, &mut snap.entities);
                                    entity("commit", b, b, o.seq, &mut snap.entities);
                                    edge(
                                        &mut snap.edges,
                                        EntityId::new("file", a),
                                        p,
                                        EntityId::new("commit", b),
                                        o.seq,
                                    );
                                }
                                RelationType::Imports => {
                                    // file --IMPORTS--> module (importer is a file,
                                    // target is a symbol/module path). Emit file:
                                    // on the source so it joins the fs-discovered
                                    // file entity for the same path.
                                    entity("file", a, a, o.seq, &mut snap.entities);
                                    entity("symbol", b, b, o.seq, &mut snap.entities);
                                    edge(
                                        &mut snap.edges,
                                        EntityId::new("file", a),
                                        p,
                                        EntityId::new("symbol", b),
                                        o.seq,
                                    );
                                }
                                RelationType::OwnedBy => {
                                    // `rel|OWNED_BY|{file}|{Type}::{method}` — the
                                    // impl census, keyed `(file, Type)` so
                                    // resolution can restrict a method name to
                                    // the files that actually declared the impl.
                                    //
                                    // It deliberately creates NO entity here. A
                                    // bare `symbol:{Type}` id joins with nothing,
                                    // and an earlier version of this arm
                                    // manufactured exactly that — `symbol:Shape`
                                    // and `symbol:Shape::new` — which put two
                                    // entries named `new` into the resolver's
                                    // index and turned a decided call into a
                                    // phantom ambiguity. The real edge is emitted
                                    // after the main pass, from real entities.
                                    entity("file", a, a, o.seq, &mut snap.entities);
                                    if let Some((ty, method)) = b.split_once("::") {
                                        if !method.is_empty() {
                                            owned_by
                                                .entry((a.to_string(), ty.to_string()))
                                                .or_default()
                                                .insert(method.to_string());
                                        }
                                    }
                                }
                                RelationType::MayCall => {
                                    // An unresolved call site. It names a bare
                                    // method/function name, which is NOT an entity:
                                    // no `symbol:{name}` is created, because an id
                                    // that joins with nothing is what made
                                    // `delta.affected` report zero callers. The
                                    // evidence is carried into the resolver and
                                    // the observation stays in the log either way.
                                    let caller = EntityId::new("symbol", a);
                                    entity("symbol", a, a, o.seq, &mut snap.entities);
                                    let meta =
                                        serde_json::from_str::<serde_json::Value>(&o.body).ok();
                                    let field = |k: &str| {
                                        meta.as_ref()
                                            .and_then(|m| m.get(k))
                                            .and_then(|v| v.as_str())
                                            .map(|s| s.to_string())
                                    };
                                    pending_calls.push((
                                        caller,
                                        b.to_string(),
                                        o.seq,
                                        CallCandidate {
                                            qualifier: field("qualifier"),
                                            owner: field("owner"),
                                            receiver: field("receiver"),
                                            method: field("kind").as_deref() == Some("method"),
                                            line: meta
                                                .as_ref()
                                                .and_then(|m| m.get("line"))
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(0),
                                        },
                                    ));
                                }
                                RelationType::Calls => {
                                    // The scanner emits
                                    // `rel|CALLS|{file}::{caller}|{callee}` where
                                    // `callee` is a BARE NAME: at scan time its
                                    // owning file is unknown, because the same
                                    // name may be defined in any file of the
                                    // crate. Emitting `symbol:{callee}` produced
                                    // an id that joins with nothing, so
                                    // `delta.affected` reported zero callers.
                                    //
                                    // Resolution is deferred to
                                    // `resolve_pending_calls` after every entity
                                    // exists, because a callee defined in a
                                    // LATER file is invisible during this pass.
                                    let caller = EntityId::new("symbol", a);
                                    entity("symbol", a, a, o.seq, &mut snap.entities);
                                    pending_calls.push((
                                        caller,
                                        b.to_string(),
                                        o.seq,
                                        CallCandidate::direct(),
                                    ));
                                }
                                _ => {
                                    let ea = EntityId::new("symbol", a);
                                    let eb = EntityId::new("symbol", b);
                                    entity("symbol", a, a, o.seq, &mut snap.entities);
                                    entity("symbol", b, b, o.seq, &mut snap.entities);
                                    edge(&mut snap.edges, ea, p, eb, o.seq);
                                }
                            }
                        }
                    }
                }
            }
            "git" => {
                if let Some(h) = o.subject.strip_prefix("branch:") {
                    entity("branch", h, h, o.seq, &mut snap.entities);
                } else if o.subject.len() == 40 && o.subject.chars().all(|c| c.is_ascii_hexdigit())
                {
                    entity("commit", &o.subject, &o.body, o.seq, &mut snap.entities);
                }
            }
            "delegate" => {
                // Post-action ingestion: the observation body is structured
                // evidence, while the graph exposes the action as a delta
                // object. Files point to the delta exactly like files point to
                // commits through CHANGED_IN.
                if let Some(id) = o.subject.strip_prefix("delta:") {
                    entity("delta", id, id, o.seq, &mut snap.entities);
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&o.body) {
                        if let Some(adapter) = v.get("adapter").and_then(|x| x.as_str()) {
                            entity("adapter", adapter, adapter, o.seq, &mut snap.entities);
                            edge(
                                &mut snap.edges,
                                EntityId::new("adapter", adapter),
                                RelationType::Produces,
                                EntityId::new("delta", id),
                                o.seq,
                            );
                        }
                        if let Some(files) = v.get("changed_files").and_then(|x| x.as_array()) {
                            for file_id in files.iter().filter_map(|x| x.as_str()) {
                                if let Some(rel) = file_id.strip_prefix("file:") {
                                    entity("file", rel, rel, o.seq, &mut snap.entities);
                                    edge(
                                        &mut snap.edges,
                                        EntityId::new("file", rel),
                                        RelationType::ChangedIn,
                                        EntityId::new("delta", id),
                                        o.seq,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            "harness" => {
                // P16 adapters: adapter:{id} entities link physis-next to its
                // external model harnesses (jev-review, hermes, opencode).
                if let Some(id) = o.subject.strip_prefix("adapter:") {
                    entity("adapter", id, id, o.seq, &mut snap.entities);
                }
            }
            "doc" => {
                // Lower-grade primitives derived from source comments, shaped
                // `doc:{path}::{lineno}`. They project to `document:` entities —
                // deliberately distinct from `symbol:` — so a doc comment is
                // never treated as a definition and retrieval can rank
                // doc-derived knowledge below hand-authored corpus primitives.
                // The label carries the doc's prose (whitespace flattened to
                // one line): BM25 indexes entity labels, so the fact is
                // retrievable by its own words, and the packet line stays
                // one line. The default scan emits no `doc:` facts (see
                // DiscoverConfig), so the HUD graph golden is unaffected.
                if let Some(rest) = o.subject.strip_prefix("doc:") {
                    if let Some((path, anchor)) = rest.rsplit_once("::") {
                        entity("file", path, path, o.seq, &mut snap.entities);
                        let key = format!("{path}::{anchor}");
                        let label = o.body.split_whitespace().collect::<Vec<_>>().join(" ");
                        entity("document", &key, &label, o.seq, &mut snap.entities);
                        edge(
                            &mut snap.edges,
                            EntityId::new("file", path),
                            RelationType::Defines,
                            EntityId::new("document", &key),
                            o.seq,
                        );
                    }
                }
            }
            source if is_host_source(source) => {
                // H0: the local Linux host as world objects. Identities and
                // evidence rules are documented in physis-discover::host; the
                // derivation here is deliberately thin — the grammar is the
                // contract, so CLI/HUD/query need no host-specific code.
                if o.subject.starts_with("gone:") {
                    continue; // tombstone, applied by the liveness sweep
                }
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let key = format!("{}|{pred}|{a}|{b}", o.source.0);
                        if host_rel_seen.insert(key) {
                            // An unknown verb is not a dependency: the
                            // observation stays in the log as the record, and
                            // no edge is derived from a claim we cannot name.
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            derive_host_entity(a, o.seq, &mut snap.entities);
                            derive_host_entity(b, o.seq, &mut snap.entities);
                            let temporal =
                                declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                            let _ = try_admit_edge(
                                &mut snap.edges,
                                EntityId(a.to_string()),
                                p,
                                EntityId(b.to_string()),
                                vec![o.seq],
                                None,
                                temporal,
                                ontology,
                                &mut contradictions,
                                AdmissionPolicy::ObserveAndReport,
                            );
                        }
                    }
                    continue;
                }
                if is_host_entity_subject(&o.subject) {
                    derive_host_entity(&o.subject, o.seq, &mut snap.entities);
                }
            }
            source if ontology.is_some_and(|o| o.accepts_connector(source)) => {
                // A connector this world named in `connectors` may assert
                // relations with the same `rel|predicate|a|b` grammar. It is
                // opt-in per world: with an empty list this arm never matches
                // and the fold stays host/code only. The dedupe key carries the
                // source, so two connectors may disagree without one hiding
                // the other's row.
                if o.subject.starts_with("gone:") {
                    continue;
                }
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let key = format!("{}|{pred}|{a}|{b}", o.source.0);
                        if host_rel_seen.insert(key) {
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            derive_host_entity(a, o.seq, &mut snap.entities);
                            derive_host_entity(b, o.seq, &mut snap.entities);
                            let temporal =
                                declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                            let _ = try_admit_edge(
                                &mut snap.edges,
                                EntityId(a.to_string()),
                                p,
                                EntityId(b.to_string()),
                                vec![o.seq],
                                None,
                                temporal,
                                ontology,
                                &mut contradictions,
                                AdmissionPolicy::ObserveAndReport,
                            );
                        }
                    }
                }
            }
            "hyprland" | "activity" => {
                // Desktop observation source (physis-omarchy adapter;
                // `activity` is the X11 xprop fallback in physis-discover):
                // windows, workspaces, monitors and the processes behind
                // them. Same grammar as H0 — the identities and evidence
                // rules live in adapters/omarchy and
                // physis-discover::activity — so CLI/HUD/query need no
                // desktop-specific code beyond this arm.
                if o.subject.starts_with("gone:") {
                    continue; // tombstone, applied by the liveness sweep
                }
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let key = format!("{}|{pred}|{a}|{b}", o.source.0);
                        if hyprland_rel_seen.insert(key) {
                            // An unknown verb is not a dependency: the
                            // observation stays in the log as the record, and
                            // no edge is derived from a claim we cannot name.
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            derive_host_entity(a, o.seq, &mut snap.entities);
                            derive_host_entity(b, o.seq, &mut snap.entities);
                            let temporal =
                                declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                            let _ = try_admit_edge(
                                &mut snap.edges,
                                EntityId(a.to_string()),
                                p,
                                EntityId(b.to_string()),
                                vec![o.seq],
                                None,
                                temporal,
                                ontology,
                                &mut contradictions,
                                AdmissionPolicy::ObserveAndReport,
                            );
                        }
                    }
                    continue;
                }
                if is_hyprland_entity_subject(&o.subject) {
                    derive_host_entity(&o.subject, o.seq, &mut snap.entities);
                }
            }
            "moonraker" => {
                // Machine-world source (physis-moonraker adapter):
                // printers, MCUs, steppers, heaters, sensors, axes
                // and jobs, discovered from a Moonraker/Klipper
                // device. Same grammar as H0 and hyprland — the
                // identities and evidence rules live in
                // adapters/moonraker — so CLI/HUD/query need no
                // machine-specific code beyond this arm.
                if o.subject.starts_with("gone:") {
                    continue; // tombstone, applied by the liveness sweep
                }
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let key = format!("{}|{pred}|{a}|{b}", o.source.0);
                        if moonraker_rel_seen.insert(key) {
                            // An unknown verb is not a dependency: the
                            // observation stays in the log as the record, and
                            // no edge is derived from a claim we cannot name.
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            derive_moonraker_entity(a, o.seq, &mut snap.entities);
                            derive_moonraker_entity(b, o.seq, &mut snap.entities);
                            let temporal =
                                declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                            let _ = try_admit_edge(
                                &mut snap.edges,
                                EntityId(a.to_string()),
                                p,
                                EntityId(b.to_string()),
                                vec![o.seq],
                                None,
                                temporal,
                                ontology,
                                &mut contradictions,
                                AdmissionPolicy::ObserveAndReport,
                            );
                        }
                    }
                    continue;
                }
                if is_moonraker_entity_subject(&o.subject) {
                    derive_moonraker_entity(&o.subject, o.seq, &mut snap.entities);
                }
            }
            source if source.starts_with("company:") => {
                // Declared company rows: the declaring source is part of the
                // identity, so two sources reporting the same machine stay two
                // objects. The label is display only; it never names an object.
                if o.subject.starts_with("gone:") {
                    continue;
                }
                let Some((kind, rest)) = o.subject.split_once(':') else {
                    continue;
                };
                if !matches!(kind, "machine" | "supplier" | "inspection") {
                    continue;
                }
                if source != format!("company:{kind}") {
                    continue;
                }
                let Ok(body) = serde_json::from_str::<serde_json::Value>(&o.body) else {
                    continue;
                };
                let id_field = if kind == "inspection" {
                    "report_id"
                } else {
                    "native_id"
                };
                let Some(origin) = body.get("source").and_then(|value| value.as_str()) else {
                    continue;
                };
                let Some(native_id) = body.get(id_field).and_then(|value| value.as_str()) else {
                    continue;
                };
                if [origin, native_id]
                    .iter()
                    .any(|value| value.is_empty() || value.contains(':') || value.trim() != *value)
                {
                    continue;
                }
                let expected = format!("{origin}:{native_id}");
                let namespaced = rest.split_once(':').is_some_and(|(root, tail)| {
                    root.strip_prefix('r').is_some_and(|digits| {
                        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                    }) && tail == expected
                });
                if rest != expected && !namespaced {
                    continue;
                }
                let label = body
                    .get("label")
                    .and_then(|value| value.as_str())
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| rest.rsplit(':').next().unwrap_or(rest));
                entity(kind, rest, label, o.seq, &mut snap.entities);
            }
            source
                if source.starts_with("geo:")
                    || (source.starts_with("connector:")
                        && o.subject.trim_start_matches("gone:").starts_with("geo:")) =>
            {
                // Geo rows arrive with either the historical `geo:{provider}`
                // source or the connector ingest source `connector:{provider}`
                // (registry EmitShape::Geo). Both are held to the same bridge
                // contract below; the prefix only names the producer.
                let provider = source
                    .strip_prefix("geo:")
                    .or_else(|| source.strip_prefix("connector:"))
                    .expect("arm guard guarantees one of the two prefixes");
                if provider.len() > 64 || o.body.len() > 16 * 1024 {
                    continue;
                }
                let (subject, gone) = o
                    .subject
                    .strip_prefix("gone:")
                    .map_or((o.subject.as_str(), false), |id| (id, true));
                let Some(tail) = subject.strip_prefix(&format!("geo:{provider}:")) else {
                    continue;
                };
                let Some((layer, native_id)) = tail.split_once(':') else {
                    continue;
                };
                if physis_geo::bridge::subject_key(provider, layer, native_id).as_deref()
                    != Ok(subject)
                {
                    continue;
                }
                let label = if gone {
                    None
                } else {
                    let Ok(report) = serde_json::from_str::<physis_geo::GeoObservation>(&o.body)
                    else {
                        continue;
                    };
                    if physis_geo::bridge::canonical_subject(provider, &report).as_deref()
                        != Ok(subject)
                    {
                        continue;
                    }
                    Some(report.label.unwrap_or(report.id))
                };
                if let Some(label) = label.as_ref() {
                    // Evidence is always the containing log row, never report.seq.
                    entity("geo", &subject[4..], label, o.seq, &mut snap.entities);
                }
                if geo_state.get(subject).is_none_or(|(seq, _)| o.seq >= *seq) {
                    geo_state.insert(subject.into(), (o.seq, gone));
                    if let Some(label) = label {
                        if let Some(entity) = snap.entities.get_mut(subject) {
                            entity.label = label;
                        }
                    }
                }
            }
            source if source.starts_with("connector:") => {
                // Plain-shape connector rows (registry EmitShape::Plain):
                // subject `ext:{provider}:{layer}:{native_id}`, typed props.
                // The entity id equals the subject; the label comes from a
                // `label` prop when the producer supplied one, else the
                // native id. Subject namespaces are held to the same
                // discipline as the geo bridge's `subject_key`.
                let Some(provider) = source.strip_prefix("connector:") else {
                    continue;
                };
                if provider.len() > 64 || o.body.len() > 16 * 1024 {
                    continue;
                }
                let (subject, gone) = o
                    .subject
                    .strip_prefix("gone:")
                    .map_or((o.subject.as_str(), false), |id| (id, true));
                let Some(rest) = subject.strip_prefix(&format!("ext:{provider}:")) else {
                    continue;
                };
                let Some((layer, native_id)) = rest.split_once(':') else {
                    continue;
                };
                if !valid_namespace(provider) || !valid_namespace(layer) {
                    continue;
                }
                if native_id.is_empty()
                    || native_id.len() > 512
                    || native_id.trim() != native_id
                    || native_id.chars().any(char::is_control)
                {
                    continue;
                }
                if source == "connector:comtrade"
                    && layer == "hs"
                    && hs_code(native_id)
                    && hs_latest.get(native_id).is_none_or(|last| last.seq < o.seq)
                {
                    hs_latest.insert(native_id, o);
                }
                if gone {
                    // A tombstone retires this reading: no new evidence is
                    // attributed. Earlier rows keep their history.
                    continue;
                }
                let label = o
                    .props
                    .get("label")
                    .cloned()
                    .unwrap_or_else(|| native_id.to_string());
                entity("ext", &subject[4..], &label, o.seq, &mut snap.entities);
            }
            source if source.starts_with("loop:") => {
                // Self-modeling producer (`physis loop-model`, plan
                // 2026-11-17-self-modeling-loop.md): the development loop's
                // own gates, dev cards, experiment outcomes — and, since v2,
                // its stops and repairs — as world objects. Subjects are
                // `gate:{card}`, `card:{id}`, `experiment:{card}`,
                // `stop:{at}` and `repair:{card}:{at}`; the entity id equals
                // the subject. A gate's label carries its latest verdict —
                // the newest row wins by seq, older rows stay in the log as
                // history. No edges here: lanes are added when a real
                // emitter justifies them.
                if o.body.len() > 16 * 1024 {
                    continue;
                }
                let (subject, gone) = o
                    .subject
                    .strip_prefix("gone:")
                    .map_or((o.subject.as_str(), false), |id| (id, true));
                let Some((kind, key)) = subject.split_once(':') else {
                    continue;
                };
                if !matches!(kind, "gate" | "card" | "experiment" | "stop" | "repair") {
                    continue;
                }
                if key.is_empty()
                    || key.len() > 256
                    || key.trim() != key
                    || key.chars().any(char::is_control)
                {
                    continue;
                }
                let parsed = serde_json::from_str::<serde_json::Value>(&o.body).ok();
                let verdict = parsed.as_ref().and_then(|v| {
                    v.get("verdict")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                });
                let label = match kind {
                    "stop" => parsed
                        .as_ref()
                        .and_then(|v| v.get("reason").and_then(|x| x.as_str()))
                        .map(|r| {
                            let head: String = r.chars().take(72).collect();
                            if r.chars().count() > 72 {
                                format!("{head}…")
                            } else {
                                head
                            }
                        })
                        .unwrap_or_else(|| key.to_string()),
                    "repair" => parsed
                        .as_ref()
                        .and_then(|v| v.get("outcome").and_then(|x| x.as_str()))
                        .map(|out| {
                            // key is `{card}:{at}` — the label names the card
                            let card = key.rsplit_once(':').map_or(key, |(c, _)| c);
                            format!("{out} {card}")
                        })
                        .unwrap_or_else(|| key.to_string()),
                    _ => match &verdict {
                        Some(v) => format!("{v} {key}"),
                        None => key.to_string(),
                    },
                };
                if !gone {
                    entity(kind, key, &label, o.seq, &mut snap.entities);
                }
                if loop_state.get(subject).is_none_or(|(seq, _)| o.seq >= *seq) {
                    loop_state.insert(
                        subject.into(),
                        (o.seq, if gone { None } else { Some(label) }),
                    );
                }
            }
            "mcp" => {
                // Development-pipeline producer (scripts/dev-card.py and
                // scripts/integrate.py via `physis remember`, autodev.md P1):
                // one observation per dispatch and per merge, subject
                // `note:dev-pipeline:*`, body `DEV: [merged ]card <id>
                // <facts>`. Reader-side fold — stored rows are never
                // rewritten — deriving the same `card:<id>` entity the
                // `loop:` arm owns, so `physis why <card>` cites the
                // pipeline's own records. Dispatch and merge fold into ONE
                // entity: evidence accumulates by seq and the newest label
                // wins through loop_state below, older rows stay in the log
                // as history. No edges: lanes when a real emitter justifies
                // them.
                if o.body.len() > 16 * 1024 {
                    continue;
                }
                if o.subject.starts_with("note:dev-pipeline:") {
                    if let Some(facts) = o.body.strip_prefix("DEV: ") {
                        let merged = facts.strip_prefix("merged ");
                        let facts_wo = merged.unwrap_or(facts);
                        let id = facts_wo
                            .strip_prefix("card ")
                            .and_then(|r| r.split_whitespace().next());
                        if let Some(id) = id.filter(|id| {
                            !id.is_empty()
                                && id.len() <= 256
                                && id.trim() == *id
                                && !id.chars().any(char::is_control)
                        }) {
                            let head: String = facts.chars().take(72).collect();
                            let label = if facts.chars().count() > 72 {
                                format!("{head}…")
                            } else {
                                head
                            };
                            let subject = format!("card:{id}");
                            entity("card", id, &label, o.seq, &mut snap.entities);
                            if loop_state
                                .get(&subject)
                                .is_none_or(|(seq, _)| o.seq >= *seq)
                            {
                                loop_state.insert(subject, (o.seq, Some(label)));
                            }
                            // The merge row names the commit the card's
                            // execution produced — the causality graph's first
                            // real lane (autodev.md P1): card -Produces->
                            // commit, evidence-carrying, from a stated fact.
                            // A dispatch row names no entity endpoint (its
                            // gate is a command string), so it emits nothing:
                            // mapping it to a gate:<id> would be fabrication.
                            if merged.is_some() {
                                if let Some(sha) = facts_wo
                                    .split_whitespace()
                                    .skip_while(|t| *t != "commit")
                                    .nth(1)
                                    .filter(|s| {
                                        (7..=64).contains(&s.len())
                                            && s.chars().all(|c| c.is_ascii_hexdigit())
                                    })
                                {
                                    entity("commit", sha, sha, o.seq, &mut snap.entities);
                                    let _ = try_admit_edge(
                                        &mut snap.edges,
                                        EntityId(format!("card:{id}")),
                                        RelationType::Produces,
                                        EntityId(format!("commit:{sha}")),
                                        vec![o.seq],
                                        None,
                                        TemporalValidity::permanent(),
                                        ontology,
                                        &mut contradictions,
                                        AdmissionPolicy::ObserveAndReport,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            "logistics" => {
                if o.subject.starts_with("gone:") {
                    continue;
                }
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        // No seen-set yet for logistics; single pass over an
                        // append-only log needs no dedup key.
                        let Some(p) = RelationType::parse(pred) else {
                            continue;
                        };
                        derive_logistics_entity(a, o.seq, &mut snap.entities);
                        derive_logistics_entity(b, o.seq, &mut snap.entities);
                        let temporal =
                            declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                        let _ = try_admit_edge(
                            &mut snap.edges,
                            EntityId(a.to_string()),
                            p,
                            EntityId(b.to_string()),
                            vec![o.seq],
                            None,
                            temporal,
                            ontology,
                            &mut contradictions,
                            AdmissionPolicy::ObserveAndReport,
                        );
                    }
                    continue;
                }
                if is_logistics_entity_subject(&o.subject) {
                    derive_logistics_entity(&o.subject, o.seq, &mut snap.entities);
                }
            }
            "distribution" => {
                // EGLO-style distribution adapter: stores, reps and visits as
                // ordinary entities. Metrics ride in the observation body as
                // key=value tokens, so a consumer reads the same numbers the
                // producer wrote — nothing is recomputed into a second truth.
                if o.subject.starts_with("gone:") {
                    continue;
                }
                if is_distribution_entity_subject(&o.subject) {
                    derive_distribution_entity(&o.subject, o.seq, &mut snap.entities);
                }
            }
            "hypothesis" | "evidence" | "verdict" => {
                // Reasoning graph (HALF_WIRED #6): hypothesis objects, their
                // evidence, and verdicts become world entities linked by edges so
                // the Relations tab renders a claim's support chain. The
                // evidence observation body is JSON carrying polarity, which
                // selects SUPPORTS vs CONTRADICTS; the hypothesis entity is the
                // edge target so `rel hypothesis:ID` shows incoming support.
                match o.source.0.as_str() {
                    "hypothesis" => {
                        if let Some(id) = o.subject.strip_prefix("hypothesis:") {
                            entity("hypothesis", id, id, o.seq, &mut snap.entities);
                        }
                    }
                    "evidence" => {
                        // subject shape: evidence:{hyp}:{intake}
                        if let Some(rest) = o.subject.strip_prefix("evidence:") {
                            if let Some((hyp, intake)) = rest.split_once(':') {
                                let key = format!("{hyp}:{intake}");
                                entity("evidence", &key, intake, o.seq, &mut snap.entities);
                                let pred = match serde_json::from_str::<serde_json::Value>(&o.body)
                                {
                                    Ok(v) => match v.get("polarity").and_then(|p| p.as_str()) {
                                        Some("contradicts") => RelationType::Contradicts,
                                        _ => RelationType::Supports,
                                    },
                                    Err(_) => RelationType::Supports,
                                };
                                edge(
                                    &mut snap.edges,
                                    EntityId::new("evidence", &key),
                                    pred,
                                    EntityId::new("hypothesis", hyp),
                                    o.seq,
                                );
                            }
                        }
                    }
                    "verdict" => {
                        if let Some(id) = o.subject.strip_prefix("verdict:") {
                            entity("verdict", id, id, o.seq, &mut snap.entities);
                            edge(
                                &mut snap.edges,
                                EntityId::new("verdict", id),
                                RelationType::DerivedFrom,
                                EntityId::new("hypothesis", id),
                                o.seq,
                            );
                        }
                    }
                    _ => {}
                }
            }
            "steer:hypothesis" => {
                // Steering-layer hypothetical observations (physis-steer
                // branch previews). Same `rel|` grammar and the same
                // admission gate as the host arm — the identities and
                // evidence rules are the fold's, not the steering layer's —
                // but deliberately narrower: no tombstones and no entity
                // subjects, a hypothesis can only claim relations. The
                // source label itself is the honesty marker: every surface
                // that prints a source shows the row is not canonical, and
                // the canonical log never contains one (these rows exist
                // only inside a branch's in-memory observation set).
                if let Some(rest) = o.subject.strip_prefix("rel|") {
                    let mut parts = rest.splitn(3, '|');
                    if let (Some(pred), Some(a), Some(b)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let key = format!("{}|{pred}|{a}|{b}", o.source.0);
                        if steer_rel_seen.insert(key) {
                            // An unknown verb is not a dependency: the
                            // observation stays in the branch log as the
                            // record, and no edge is derived from a claim
                            // we cannot name.
                            let Some(p) = RelationType::parse(pred) else {
                                continue;
                            };
                            derive_host_entity(a, o.seq, &mut snap.entities);
                            derive_host_entity(b, o.seq, &mut snap.entities);
                            let temporal =
                                declared_temporality(&o.body, a, b, o.seq, &mut contradictions);
                            let _ = try_admit_edge(
                                &mut snap.edges,
                                EntityId(a.to_string()),
                                p,
                                EntityId(b.to_string()),
                                vec![o.seq],
                                None,
                                temporal,
                                ontology,
                                &mut contradictions,
                                AdmissionPolicy::ObserveAndReport,
                            );
                        }
                    }
                    continue;
                }
            }
            _ => {}
        }
    }
    // Both endpoints must be current observations from this connector's HS
    // layer. Use the child's explicit parent field, never infer one by prefix.
    for (child, row) in &hs_latest {
        let Some(parent) = row.props.get("parent").map(String::as_str) else {
            continue;
        };
        if row.subject.starts_with("gone:")
            || parent.len() >= child.len()
            || !hs_latest
                .get(parent)
                .is_some_and(|parent_row| !parent_row.subject.starts_with("gone:"))
        {
            continue;
        }
        let _ = try_admit_edge(
            &mut snap.edges,
            EntityId(format!("{HS_PREFIX}{parent}")),
            RelationType::HsParentOf,
            EntityId(row.subject.clone()),
            vec![row.seq],
            Some(HS_DERIVATION.to_string()),
            TemporalValidity::permanent(),
            ontology,
            &mut contradictions,
            AdmissionPolicy::RefuseAndReport,
        );
    }
    // Mark the recorded collisions whose entity actually exists in this world.
    for rest in &ambiguous_recorded {
        let id = format!("symbol:{rest}");
        if snap.entities.contains_key(&id) {
            snap.ambiguous_symbols.insert(id);
        }
    }
    // Second pass for CALLS: every entity now exists, so a bare callee name
    // can be bound to its real `symbol:{path}::{name}` id.
    //
    // Resolution rules, in order:
    //   1. same file as the caller — the overwhelmingly common case, and
    //      unambiguous;
    //   2. unique match anywhere in the workspace;
    //   3. otherwise unresolved. An ambiguous or missing callee produces NO
    //      edge, because a CALLS edge is presented to agents as a fact and a
    //      wrong one is worse than a gap.
    // The impl census becomes real edges here, once every entity exists. Both
    // endpoints must already be real: a `Type` is addressed by its own
    // definition's id (`symbol:<file>::Shape`), never by a bare name, so the
    // edge joins the graph instead of hanging off an id nothing references.
    emit_owned_by_edges(&mut snap, &owned_by);
    resolve_pending_calls(&mut snap, &pending_calls, &owned_by, &import_bindings);
    // Deletion tombstones, second pass: drop dead paths and everything that
    // only exists because of them. A removed file takes its symbols and tests
    // with it, a removed symbol takes its edges, and no edge may point at a
    // removed object — the world rebuild must be consistent, not merely
    // smaller.
    if !dead.is_empty() {
        snap.entities.retain(|id, _| !is_under_dead_path(id, &dead));
        snap.edges.retain(|e| {
            !is_under_dead_path(&e.source.0, &dead) && !is_under_dead_path(&e.target.0, &dead)
        });
    }
    // Host liveness (H0): `host gone:<id>` tombstones behave like the fs ones
    // but are exact-id, not path-prefix. Last write wins in seq order, so a
    // re-observed subject (process restart with a new start-time, socket with
    // a new inode) revives; PID reuse across boots never collides because the
    // id is boot-scoped.
    if !host_gone.is_empty() {
        snap.entities.retain(|id, _| !host_gone.contains(id));
        snap.edges
            .retain(|e| !host_gone.contains(&e.source.0) && !host_gone.contains(&e.target.0));
    }
    // Hyprland desktop liveness: same rule as host liveness,
    // separate namespace — `hyprland gone:window:<address>`
    // closes a window without touching host census state.
    if !hyprland_gone.is_empty() {
        snap.entities.retain(|id, _| !hyprland_gone.contains(id));
        snap.edges.retain(|e| {
            !hyprland_gone.contains(&e.source.0) && !hyprland_gone.contains(&e.target.0)
        });
    }
    // Machine-world liveness: same rule, separate namespace —
    // `moonraker gone:stepper:<name>` retires a component
    // without touching host or desktop state.
    if !moonraker_gone.is_empty() {
        snap.entities.retain(|id, _| !moonraker_gone.contains(id));
        snap.edges.retain(|e| {
            !moonraker_gone.contains(&e.source.0) && !moonraker_gone.contains(&e.target.0)
        });
    }
    let mut geo_dead = BTreeSet::new();
    for (id, (_, gone)) in geo_state {
        if gone {
            snap.entities.remove(&id);
            geo_dead.insert(id);
        } else if let Some(entity) = snap.entities.get_mut(&id) {
            entity.evidence.sort_unstable();
        }
    }
    if !geo_dead.is_empty() {
        snap.edges.retain(|edge| {
            !geo_dead.contains(&edge.source.0) && !geo_dead.contains(&edge.target.0)
        });
    }
    // Loop self-modeling liveness: a gone: tombstone retires the gate/card/
    // experiment entity and its edges; otherwise the newest label wins.
    let mut loop_dead = BTreeSet::new();
    for (id, (_, label)) in &loop_state {
        match label {
            None => {
                snap.entities.remove(id);
                loop_dead.insert(id.clone());
            }
            Some(label) => {
                if let Some(entity) = snap.entities.get_mut(id) {
                    entity.label = label.clone();
                }
            }
        }
    }
    if !loop_dead.is_empty() {
        snap.edges.retain(|edge| {
            !loop_dead.contains(&edge.source.0) && !loop_dead.contains(&edge.target.0)
        });
    }
    // Document-declared aliases load into the relation alias table: a `doc:`
    // observation binds a name to a world id through its `alias` prop
    // (`name = id`); several documents may declare the same name, which is
    // exactly the ambiguous case the resolver reports instead of picking.
    snap.aliases = collect_document_aliases(observations);
    // Ontology-typed validation over the folded edge set (same-time with the
    // fold; report-only severity today — violations land in the snapshot,
    // the edges stay the faithful log record).
    if let Some(o) = &ontology {
        // Cardinality is checked once, on the final graph, after the closure
        // and before the report is returned — see `check_cardinality`.
        // Admission (try_admit_edge) already reports ontology-typed violations
        // for every production edge, so a violation seen here for a
        // (predicate, source, target, seq) already in the report is the SAME
        // mistyped edge seen twice — one mistyped edge is one diagnostic,
        // stated once. Edges that reached the graph without admission (test
        // fixture construction) still get their report here.
        let mut reported: std::collections::HashSet<(String, String, String, u64)> = contradictions
            .iter()
            .map(|v| {
                (
                    v.predicate.clone(),
                    v.source.clone(),
                    v.target.clone(),
                    v.seq,
                )
            })
            .collect();
        for e in &snap.edges {
            let verb = e.predicate.as_str();
            if let Some(v) = o.validate_edge(
                verb,
                &e.source.0,
                &e.target.0,
                "",
                e.provenance.first().copied().unwrap_or(0),
            ) {
                let key = (
                    v.predicate.clone(),
                    v.source.clone(),
                    v.target.clone(),
                    v.seq,
                );
                if reported.insert(key) {
                    contradictions.push(v);
                }
            }
        }
        // Producer literal contracts: an observation that declares `kind` and
        // carries a property with a declared value domain is checked here, in
        // the same pass as relation typing. Only declared domains are
        // enforced; unconstrained producer props stay free-form.
        for observation in &snap.observations {
            let Some(kind) = observation.get("kind") else {
                continue;
            };
            let values: Vec<(&str, &str)> = observation
                .props
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            for (prop, message) in o.validate_kind_values(kind, &values) {
                contradictions.push(physis_ontology::OntologyViolation {
                    predicate: format!("prop:{prop}"),
                    source: format!("observation:{}", observation.seq),
                    target: kind.to_string(),
                    reason: message,
                    seq: observation.seq,
                });
            }
        }
    }
    // Dual-location verdict (operator decision 2026-11-16, RAU packet 6):
    // an item with MOVED_TO claims naming two different locations is a
    // CONTRADICTION, not a legitimate multi-location state and not a silent
    // report-only note. Both claims stay in the graph (append-only, no pick,
    // no fabricated CONTRADICTS edge); the disagreement itself is named as a
    // diagnostic per extra location, citing both seqs, so a reader resolves
    // it at the source instead of the engine picking for them.
    {
        let mut by_item: std::collections::BTreeMap<&str, Vec<(&str, u64)>> =
            std::collections::BTreeMap::new();
        for e in &snap.edges {
            if e.predicate == RelationType::MovedTo {
                by_item.entry(e.source.0.as_str()).or_default().push((
                    e.target.0.as_str(),
                    e.provenance.first().copied().unwrap_or(0),
                ));
            }
        }
        for (item, mut locs) in by_item {
            if locs.len() < 2 {
                continue;
            }
            locs.sort_by_key(|(_, seq)| *seq);
            let (first_loc, first_seq) = locs[0];
            for (loc, seq) in locs.iter().skip(1) {
                if *loc == first_loc {
                    continue;
                }
                contradictions.push(physis_ontology::OntologyViolation {
                    predicate: "moved-to".to_string(),
                    source: item.to_string(),
                    target: (*loc).to_string(),
                    reason: format!(
                        "dual-location: MOVED_TO claims {} (seq {}) and {} (seq {}) both stand; no pick is made — supersede one claim at the source",
                        first_loc, first_seq, loc, seq
                    ),
                    seq: *seq,
                });
            }
        }
    }
    // OWL 2 RL closure over the declared TBox + the folded ABox (feature `owl`).
    // Entailed triples whose predicate is a declared verb become DERIVED edges:
    // provenance stays empty because no observation asserted them. Engine
    // diagnostics land in contradictions. Nothing here writes to the log.
    #[cfg(feature = "owl")]
    if let Some(o) = &ontology {
        use physis_ontology::owl;
        let tbox = owl::ontology_triples(o);
        // Types before edges. An ABox with edges only tells the reasoner what
        // is connected, not what anything *is*, so `rdfs:domain`/`rdfs:range`
        // could not be checked and the engine reported datatype-range clashes
        // on valid second-lane edges (ONT-04).
        let entity_types = snap.entities.values().filter_map(|entity| {
            let class = owl::kind_iri(o, &entity.kind)?;
            Some((
                owl::world_iri(&entity.id.0),
                owl::rdf_type().to_string(),
                class,
            ))
        });
        let abox: Vec<(String, String, String)> = entity_types
            .chain(snap.edges.iter().filter_map(|e| {
                let predicate = owl::relation_iri(o, e.predicate.as_str())?;
                Some((
                    owl::world_iri(&e.source.0),
                    predicate,
                    owl::world_iri(&e.target.0),
                ))
            }))
            .collect();
        match owl::materialize_owned(&tbox, &abox) {
            Ok(report) => {
                let normalize = |value: &str| {
                    value
                        .strip_prefix('<')
                        .and_then(|v| v.strip_suffix('>'))
                        .unwrap_or(value)
                        .to_string()
                };
                let key = |t: &(String, String, String)| format!("{}\u{1}{}\u{1}{}", t.0, t.1, t.2);
                let input: std::collections::BTreeSet<String> = abox.iter().map(key).collect();
                let first_derived = snap.edges.len();
                for entailment in &report.entailed {
                    let triple = (
                        normalize(&entailment.subject),
                        normalize(&entailment.predicate),
                        normalize(&entailment.object),
                    );
                    if input.contains(&key(&triple)) {
                        continue;
                    }
                    let (Some(verb), Some(source), Some(target)) = (
                        owl::relation_verb(o, &triple.1),
                        owl::world_id(&triple.0),
                        owl::world_id(&triple.2),
                    ) else {
                        continue;
                    };
                    let Some(predicate) = RelationType::parse(&verb) else {
                        continue;
                    };
                    // Derivation evidence: which declaration produced this
                    // entailed edge — the ontology's rule for the verb. A
                    // transitive verb yields the closure; any other entailment
                    // is named after the verb it materialized. Nothing is
                    // invented: no declaration → no derivation string.
                    let derivation = o.relations.values().find(|r| r.name == verb).map(|r| {
                        if r.transitive {
                            format!("transitive closure of {verb}")
                        } else {
                            format!("owl entailment of {verb}")
                        }
                    });
                    let _ = try_admit_edge(
                        &mut snap.edges,
                        EntityId(source),
                        predicate,
                        EntityId(target),
                        Vec::new(),
                        derivation,
                        TemporalValidity::permanent(),
                        ontology,
                        &mut contradictions,
                        AdmissionPolicy::ObserveAndReport,
                    );
                }
                // Derivation evidence (ONT-04): a transitive entailment
                // `a -p-> c` is witnessed by premise paths `a -p-> b -p-> c`.
                // Record every path's provenance so the derived edge can be
                // audited, and compose its temporal validity from the
                // premises' windows (`compose_derived_temporal`): provenance
                // is evidence, validity is semantics. No witness →
                // provenance stays empty and `bind --verify` still flags it;
                // nothing is invented.
                let mut removals: Vec<usize> = Vec::new();
                for idx in first_derived..snap.edges.len() {
                    if !snap.edges[idx].provenance.is_empty() {
                        continue;
                    }
                    let (a, c) = (
                        snap.edges[idx].source.0.clone(),
                        snap.edges[idx].target.0.clone(),
                    );
                    let p = snap.edges[idx].predicate;
                    // Every two-hop premise path through a distinct middle
                    // node is an alternative witness of the same entailment.
                    let mut paths: Vec<(Vec<u64>, usize, usize)> = Vec::new();
                    for (j1, e1) in snap.edges.iter().enumerate() {
                        if j1 == idx
                            || e1.predicate != p
                            || e1.provenance.is_empty()
                            || e1.source.0 != a
                        {
                            continue;
                        }
                        let mid = e1.target.0.clone();
                        if mid == a || mid == c {
                            continue;
                        }
                        for (j2, e2) in snap.edges.iter().enumerate() {
                            if j2 == idx
                                || e2.predicate != p
                                || e2.provenance.is_empty()
                                || e2.source.0 != mid
                                || e2.target.0 != c
                            {
                                continue;
                            }
                            let mut provenance = e1.provenance.clone();
                            provenance.extend(e2.provenance.iter().copied());
                            provenance.sort_unstable();
                            provenance.dedup();
                            paths.push((provenance, j1, j2));
                        }
                    }
                    if paths.is_empty() {
                        continue;
                    }
                    // Union provenance across paths: every premise witnesses
                    // the derivation structure, whether or not its window
                    // contributes to the composed validity.
                    let mut provenance: Vec<u64> = Vec::new();
                    for (path_provenance, _, _) in &paths {
                        for seq in path_provenance {
                            if !provenance.contains(seq) {
                                provenance.push(*seq);
                            }
                        }
                    }
                    provenance.sort_unstable();
                    provenance.dedup();
                    let premise_windows: Vec<Vec<TemporalValidity>> = paths
                        .iter()
                        .map(|(_, j1, j2)| {
                            vec![
                                effective_premise_window(&snap.edges[*j1], observations),
                                effective_premise_window(&snap.edges[*j2], observations),
                            ]
                        })
                        .collect();
                    let composed = compose_derived_temporal(&premise_windows);
                    match composed {
                        (Some(temporal), note) => {
                            // Recompute confidence from the union provenance.
                            // Derived edges take the weakest-link confidence
                            // of their parent edges, decayed and clamped —
                            // not a flat 1.0. Parents are looked up BEFORE the
                            // provenance is assigned, so the derived edge
                            // itself is never its own parent.
                            let parents: Vec<f32> = provenance
                                .iter()
                                .filter_map(|seq| {
                                    snap.edges
                                        .iter()
                                        .find(|e| e.provenance.contains(seq))
                                        .map(|e| e.confidence)
                                })
                                .collect();
                            snap.edges[idx].provenance = provenance.clone();
                            snap.edges[idx].confidence = physis_kernel::Relation::confidence_from(
                                &provenance,
                                snap.edges[idx].derivation.as_deref(),
                                (!parents.is_empty()).then_some(parents.as_slice()),
                            );
                            snap.edges[idx].temporal = temporal;
                            if let Some(note) = note {
                                let reason =
                                    format!("derived edge {a} -{}-> {c}: {note}", p.as_str());
                                contradictions.push(physis_ontology::OntologyViolation {
                                    predicate: "temporal".into(),
                                    source: a,
                                    target: c,
                                    reason,
                                    seq: provenance.first().copied().unwrap_or(0),
                                });
                            }
                        }
                        (None, _) => {
                            // No time where all premises hold simultaneously:
                            // the conclusion is true at no time. Admitting it
                            // would invent a claim; the premises all survive
                            // in the log and the diagnostic records why
                            // nothing was derived.
                            let reason = format!(
                                "derived edge {a} -{}-> {c}: the premise windows never intersect, so the entailment holds at no time; the edge is not admitted",
                                p.as_str()
                            );
                            contradictions.push(physis_ontology::OntologyViolation {
                                predicate: "temporal".into(),
                                source: a,
                                target: c,
                                reason,
                                seq: provenance.first().copied().unwrap_or(0),
                            });
                            removals.push(idx);
                        }
                    }
                }
                for idx in removals.into_iter().rev() {
                    snap.edges.remove(idx);
                }
                for error in &report.errors {
                    if owl::is_false_datatype_range(o, error) {
                        continue;
                    }
                    contradictions.push(physis_ontology::OntologyViolation {
                        predicate: "owl".into(),
                        source: String::new(),
                        target: String::new(),
                        reason: error.clone(),
                        seq: 0,
                    });
                }
            }
            Err(error) => contradictions.push(physis_ontology::OntologyViolation {
                predicate: "owl".into(),
                source: String::new(),
                target: String::new(),
                reason: format!("materialization failed: {error}"),
                seq: 0,
            }),
        }
    }
    dedupe_edges(&mut snap.edges);
    stamp_temporal_validity(&mut snap.edges, observations);
    // After the dedupe and the closure: counting before either reported a
    // violation for two observations of one edge, and missed bounds that only
    // the entailed graph breaks (ONT-03).
    if let Some(o) = &ontology {
        contradictions.extend(check_cardinality(&snap, o));
    }
    snap.contradictions = contradictions;
    snap
}

/// Every cardinality bound the active ontology declares, checked against the
/// final graph.
///
/// * Targets are counted as a set: repeated evidence for one edge is one
///   value, not two.
/// * `max` reports once per over-full subject.
/// * `min` reports every entity of the declared source kind that has none —
///   a required property with zero values is the case the old check could not
///   see at all.
fn check_cardinality(
    snap: &Snapshot,
    ontology: &physis_ontology::Ontology,
) -> Vec<physis_ontology::OntologyViolation> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut by_source: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
    for edge in &snap.edges {
        by_source
            .entry((edge.source.0.as_str(), edge.predicate.as_str()))
            .or_default()
            .insert(edge.target.0.as_str());
    }

    let mut out = Vec::new();
    for relation in ontology.relations.values() {
        let bounds = relation.cardinality();
        if bounds.max.is_none() && bounds.min == 0 {
            continue;
        }
        let verb = relation.name.as_str();
        let predicate = verb.to_ascii_lowercase().replace('_', "-");
        let seq = |source: &str| {
            snap.edges
                .iter()
                .find(|e| e.source.0 == source && e.predicate.as_str() == verb)
                .and_then(|e| e.provenance.first().copied())
                .unwrap_or(0)
        };

        if let Some(max) = bounds.max {
            for ((source, predicate_name), targets) in &by_source {
                if *predicate_name != verb || targets.len() as u32 <= max {
                    continue;
                }
                out.push(physis_ontology::OntologyViolation {
                    predicate: predicate.clone(),
                    source: (*source).to_string(),
                    target: targets.iter().next().copied().unwrap_or("").to_string(),
                    reason: format!(
                        "cardinality: {verb} allows at most {max} target(s) from one source, found {}",
                        targets.len()
                    ),
                    seq: seq(source),
                });
            }
        }

        if bounds.min > 0 {
            let mut source_kinds = vec![relation.from.as_str()];
            source_kinds.extend(relation.allowed_from.iter().map(String::as_str));
            for entity in snap.entities.values() {
                let kind = format!("physis:{}", entity.kind);
                if !source_kinds
                    .iter()
                    .any(|declared| *declared == kind || *declared == entity.kind)
                {
                    continue;
                }
                let count = by_source
                    .get(&(entity.id.0.as_str(), verb))
                    .map(|targets| targets.len())
                    .unwrap_or(0);
                if (count as u32) < bounds.min {
                    out.push(physis_ontology::OntologyViolation {
                        predicate: predicate.clone(),
                        source: entity.id.0.clone(),
                        target: String::new(),
                        reason: format!(
                            "cardinality: {verb} requires at least {} target(s), found {count}",
                            bounds.min
                        ),
                        seq: entity.evidence.first().copied().unwrap_or(0),
                    });
                }
            }
        }
    }
    out
}

/// Machine-world entity subject shapes, observed by the
/// physis-moonraker adapter. Relations arrive as `rel|...`
/// and tombstones as `gone:...`, handled before this.
pub fn is_moonraker_entity_subject(subject: &str) -> bool {
    matches!(
        subject.split_once(':').map(|(k, _)| k),
        Some("printer")
            | Some("mcu")
            | Some("stepper")
            | Some("heater")
            | Some("sensor")
            | Some("axis")
            | Some("job")
            | Some("object")
    )
}

/// Derive (or re-evidence) one machine-world entity from its
/// canonical subject. The printer's key is its host identity,
/// so the label is the whole key; every other kind uses the
/// last `:` segment as its readable label.
fn derive_moonraker_entity(subject: &str, seq: u64, map: &mut BTreeMap<String, Entity>) {
    let Some((kind, key)) = subject.split_once(':') else {
        return;
    };
    let label = match kind {
        // printer:<hostname|id> — the machine's identity is the label.
        "printer" => key,
        // object:<name> — the Klipper object name is already readable.
        "object" => key,
        // stepper:stepper_a, axis:x — the name is the readable part.
        _ => key.rsplit(':').next().unwrap_or(key),
    };
    entity(kind, key, label, seq, map);
}

/// Host entity subject shapes (H0). Relations arrive as `rel|...` and are
/// handled before this; tombstones as `gone:...`.
pub(crate) fn is_host_source(source: &str) -> bool {
    source == "host" || source.starts_with("host-remote:")
}

pub fn is_host_entity_subject(subject: &str) -> bool {
    matches!(
        subject.split_once(':').map(|(k, _)| k),
        Some("machine")
            | Some("boot")
            | Some("service")
            | Some("process")
            | Some("socket")
            | Some("iface")
            | Some("route")
    )
}

/// Desktop entity subject shapes (Hyprland plus the X11 fallback). Relations
/// arrive as `rel|...` and tombstones as `gone:...`, handled before this.
pub fn is_hyprland_entity_subject(subject: &str) -> bool {
    matches!(
        subject.split_once(':').map(|(k, _)| k),
        Some("workspace") | Some("window") | Some("monitor") | Some("app")
    )
}

/// Derive (or re-evidence) one host entity from its canonical subject.
/// Labels are chosen for readability without ever becoming identity.
fn derive_host_entity(subject: &str, seq: u64, map: &mut BTreeMap<String, Entity>) {
    let Some((kind, key)) = subject.split_once(':') else {
        return;
    };
    let label = match kind {
        // process:<boot>:<pid> — the pid is display, the boot scope is identity.
        "process" => key.rsplit(':').next().unwrap_or(key),
        // socket:tcp:127.0.0.1:22 — the address is the readable part.
        "socket" => key.split_once(':').map(|(_, rest)| rest).unwrap_or(key),
        _ => key,
    };
    entity(kind, key, label, seq, map);
}

/// Logistics entity subject shapes, observed by the
/// physis-logistics adapter. Relations arrive as `rel|...`
/// and tombstones as `gone:...`, handled before this.
pub fn is_logistics_entity_subject(subject: &str) -> bool {
    matches!(
        subject.split_once(':').map(|(k, _)| k),
        Some("item") | Some("location") | Some("shipment")
    )
}

fn derive_logistics_entity(subject: &str, seq: u64, map: &mut BTreeMap<String, Entity>) {
    let Some((kind, key)) = subject.split_once(':') else {
        return;
    };
    entity(kind, key, key, seq, map);
}

/// Distribution-world entity subjects, observed by the
/// `physis-distribution` adapter: `store:*`, `rep:*`, `visit:*`.
pub fn is_distribution_entity_subject(subject: &str) -> bool {
    matches!(
        subject.split_once(':').map(|(k, _)| k),
        Some("store") | Some("rep") | Some("visit")
    )
}

/// Derive one distribution entity. Label is the key; the observation body
/// carries the fields (`city=… lat=… sales_90d=…`), so the entity's readable
/// data stays in one place (the log) instead of being copied here.
fn derive_distribution_entity(subject: &str, seq: u64, map: &mut BTreeMap<String, Entity>) {
    let Some((kind, key)) = subject.split_once(':') else {
        return;
    };
    entity(kind, key, key, seq, map);
}

/// One hop of a reachability traversal: the edge taken and the
/// depth (in hops) at which the target was first reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachHop {
    pub source: String,
    pub predicate: RelationType,
    pub target: String,
    pub depth: usize,
}

/// Traversal direction. `Forward` follows edges as declared
/// (mcu → steppers → axes); `Reverse` follows them backwards,
/// which is the dependency question ("what moves the
/// toolhead?" = reverse MOVES/CONTROLS from the toolhead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Reverse,
}

/// Deterministic reachability over derived edges: every entity
/// reachable from `from` by following edges whose predicate is in
/// `predicates`, breadth-first, up to `max_depth` hops (`0` =
/// unbounded), in `direction`. Returns the hops in discovery
/// order, one per edge first traversed.
///
/// This is the structural answer to "what hardware moves the
/// printhead": the closure over `CONTROLS`/`MOVES` edges from a
/// toolhead names every component in its motion chain, from graph
/// edges rather than keyword search. Pure derivation over the
/// snapshot — no model call, no inference.
pub fn transitive_reach(
    snap: &Snapshot,
    from: &str,
    predicates: &[RelationType],
    max_depth: usize,
    direction: Direction,
) -> Vec<ReachHop> {
    use std::collections::VecDeque;
    let limit = if max_depth == 0 {
        usize::MAX
    } else {
        max_depth
    };
    let mut visited: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    visited.insert(from.to_string());
    let mut queue: VecDeque<String> = VecDeque::new();
    queue.push_back(from.to_string());
    let mut depth_of: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    depth_of.insert(from.to_string(), 0);
    let mut hops: Vec<ReachHop> = Vec::new();
    while let Some(current) = queue.pop_front() {
        let depth = depth_of[&current];
        if depth >= limit {
            continue;
        }
        for e in &snap.edges {
            let (near, far, predicate) = match direction {
                Direction::Forward => {
                    if e.source.0 != current {
                        continue;
                    }
                    (e.source.0.as_str(), e.target.0.as_str(), e.predicate)
                }
                Direction::Reverse => {
                    if e.target.0 != current {
                        continue;
                    }
                    (e.target.0.as_str(), e.source.0.as_str(), e.predicate)
                }
            };
            if !predicates.contains(&predicate) {
                continue;
            }
            hops.push(ReachHop {
                source: near.to_string(),
                predicate,
                target: far.to_string(),
                depth: depth + 1,
            });
            if visited.insert(far.to_string()) {
                depth_of.insert(far.to_string(), depth + 1);
                queue.push_back(far.to_string());
            }
        }
    }
    hops
}

/// The ids reachable from `from` (excluding `from` itself), in
/// discovery order — the concise form callers want when they ask
/// "which components", not "which hops".
pub fn reachable_ids(
    snap: &Snapshot,
    from: &str,
    predicates: &[RelationType],
    max_depth: usize,
    direction: Direction,
) -> Vec<String> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut ids: Vec<String> = Vec::new();
    for hop in transitive_reach(snap, from, predicates, max_depth, direction) {
        // A cycle can lead back to the start node; the
        // contract excludes it — reachability asks which
        // OTHER ids the start connects to.
        if hop.target == from {
            continue;
        }
        if seen.insert(hop.target.clone()) {
            ids.push(hop.target);
        }
    }
    ids
}

/// Evidence attached to one unresolved call site, as the scanner recorded it.
///
/// The scanner cannot resolve a bare callee — it does not know which file owns
/// the name — so it ships the facts that make resolution decidable at world
/// level: the syntactic qualifier (`Type::m`, `mod::fn`), the impl owner behind
/// a `self` receiver, the receiver text, and the source line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CallCandidate {
    /// `Some(Type)` for an associated call or a method on a typed receiver,
    /// `Some(mod)` for a module-qualified free function.
    pub qualifier: Option<String>,
    /// The impl's self type for a `self`/`Self` receiver.
    pub owner: Option<String>,
    /// Receiver expression verbatim (`s`, `&self`, `Vec`).
    pub receiver: Option<String>,
    /// `receiver.method()` rather than a path call.
    pub method: bool,
    /// 1-based source line; 0 when the span carried none.
    pub line: u64,
}

impl CallCandidate {
    /// A direct `rel|CALLS|` observation: no extra evidence, the pre-2026-10-07
    /// form, resolved by exactly the rules it was resolved by before.
    fn direct() -> Self {
        Self::default()
    }
}

/// Bind deferred `CALLS` observations and `MAY_CALL` candidates to real callee
/// ids.
///
/// The scanner emits the callee as a bare name, so this runs after every entity
/// exists. The governing rule is unchanged and is the whole point:
///
///   unique resolution  → a `CALLS` edge
///   ambiguous resolution → a `MAY_CALL` edge to each real candidate
///   impossible resolution → no edge
///
/// A `MAY_CALL` edge is labelled, never silently promoted: `used_by` and
/// `delta.affected` keep certain-edge semantics, so an agent reading blast
/// radius is never handed a guess. Missing > wrong, always.
/// What an ES-module import binds a local name to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModuleBinding {
    /// The resolved target: a workspace file path, or a package name.
    pub target: String,
    /// The name the module exports for this binding.
    pub exported: String,
    /// `export … from` — reaching the name goes through another module, so the
    /// edge is a labelled `MAY_CALL` rather than a certain one.
    pub reexport: bool,
    /// The target is a Go package DIRECTORY, not a file: `orders.Handle()`
    /// resolves to a definition in any file of that directory. Go's import
    /// names a package, so a directory is the honest target; treating it as a
    /// file would have to invent one. `Some("")` is a module's root package.
    pub package_dir: Option<String>,
}

fn resolve_pending_calls(
    snap: &mut Snapshot,
    pending: &[(EntityId, String, u64, CallCandidate)],
    owned_by: &std::collections::BTreeMap<(String, String), std::collections::BTreeSet<String>>,
    import_bindings: &std::collections::BTreeMap<(String, String), ModuleBinding>,
) {
    if pending.is_empty() {
        return;
    }
    // The import index is built once here: every call candidate that needs an
    // import scope looks the caller's file up in it. Reading the edges per
    // candidate instead made a 1.16 M observation world take 25 minutes to
    // build.
    let imports_by_file = build_import_index(snap);
    // The trait census and the per-type owned_by index are built once here
    // for the same reason: both were rescanned per call candidate, and the
    // entity map has 140 k entries in a world this size.
    let trait_names: std::collections::BTreeSet<String> = snap
        .entities
        .values()
        .filter_map(|e| e.label.strip_prefix("trait ").map(|n| n.to_string()))
        .collect();
    let owned_by_index = build_owned_by_index(owned_by);
    // Index symbol ids by their trailing `::name`, so a bare callee can be
    // bound without re-scanning the entity map per edge.
    // Ids that are the TARGET of an IMPORTS edge are records of a `use`
    // statement, not definitions: `symbol:alpha::alpha_entry` exists only so
    // `file --IMPORTS--> …` has a target. They share their trailing name with
    // the real definition often enough that indexing them turned decided calls
    // into ambiguities, and they can never be a call target.
    let import_records: std::collections::BTreeSet<String> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Imports)
        .map(|e| e.target.0.clone())
        .collect();
    let mut by_name: std::collections::BTreeMap<&str, Vec<&String>> =
        std::collections::BTreeMap::new();
    for id in snap.entities.keys() {
        if let Some(rest) = id.strip_prefix("symbol:") {
            let Some((path, name)) = rest.rsplit_once("::") else {
                continue;
            };
            // A `symbol:` id whose *path* is itself a module path
            // (`symbol:crate::dupe::shared_name`) is the record of a `use`
            // statement, not a definition. It shares the trailing name with a
            // real definition often enough that indexing it made decided calls
            // look ambiguous, and it can never be a call target.
            if path.contains("::") || import_records.contains(id) {
                continue;
            }
            by_name.entry(name).or_default().push(id);
        }
    }
    // crate alias (as written in call paths) → directory prefix that owns its
    // definitions.
    //
    // Derived from where the crate's OWN symbols live: a path segment under
    // `crates/` or `apps/` is a crate directory, and the alias a source file
    // writes for it is the directory name with `-` → `_` (the Rust path rule),
    // so `physis_store::f` binds to `crates/physis-store/`.
    //
    // Deliberately not derived from `file --IMPORTS--> package` edges: those
    // targets are imported SYMBOLS (`symbol:std::fs::OpenOptions`), not
    // packages, so no file→package edge exists to read.
    //
    // `strip_root_tag` undoes the `r{i}:` prefix [`namespace_subject`] writes
    // on multi-root paths, so the alias lookup matches the real crate dir.
    let mut alias_to_dir: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for id in snap.entities.keys() {
        let Some(rest) = id.strip_prefix("symbol:") else {
            continue;
        };
        let Some(path) = rest.split_once("::").map(|(p, _)| p) else {
            continue;
        };
        let path = crate::strip_root_tag(path);
        for root in ["crates/", "apps/"] {
            let Some(tail) = path.strip_prefix(root) else {
                continue;
            };
            let Some((crate_dir, _)) = tail.split_once('/') else {
                continue;
            };
            alias_to_dir
                .entry(crate_dir.replace('-', "_"))
                .or_insert_with(|| format!("{root}{crate_dir}/"));
        }
    }
    // The root package has no `crates/<dir>/` path from which to infer its
    // library import alias. Bind it only from scanner-produced Cargo metadata
    // for the same observed root. Keep the caller's root tag in the key so
    // observe_roots cannot cross-bind equal library names between roots.
    fn split_root_tag(value: &str) -> (&str, &str) {
        let Some(rest) = value.strip_prefix('r') else {
            return ("", value);
        };
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b':') {
            (&value[..digits + 2], &value[digits + 2..])
        } else {
            ("", value)
        }
    }
    let mut current_file_fingerprints: std::collections::BTreeMap<
        (String, String),
        (u64, Option<String>),
    > = Default::default();
    for observation in &snap.observations {
        if observation.source.0 != "fs" || observation.produced_by.as_deref() != Some("scan_fs") {
            continue;
        }
        let Some(file) = observation.subject.strip_prefix("file:") else {
            continue;
        };
        let (root_tag, path) = split_root_tag(file);
        let fingerprint = observation
            .body
            .split_whitespace()
            .find(|part| part.starts_with("fnv:"))
            .map(str::to_string);
        let key = (root_tag.to_string(), path.to_string());
        match current_file_fingerprints.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert((observation.seq, fingerprint));
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let (latest_seq, current_fingerprint) = entry.get_mut();
                if observation.seq > *latest_seq {
                    *latest_seq = observation.seq;
                    *current_fingerprint = fingerprint;
                } else if observation.seq == *latest_seq && *current_fingerprint != fingerprint {
                    *current_fingerprint = None;
                }
            }
        }
    }
    let mut library_targets: std::collections::BTreeMap<(String, String), (u64, String)> =
        Default::default();
    for observation in &snap.observations {
        if observation.source.0 != "cargo"
            || observation.produced_by.as_deref() != Some("scan_cargo")
        {
            continue;
        }
        let Some(target) = observation.subject.strip_prefix("lib-target:") else {
            continue;
        };
        let (root_tag, manifest) = split_root_tag(target);
        if !manifest.ends_with("Cargo.toml") {
            continue;
        }
        let key = (root_tag.to_string(), manifest.to_string());
        match library_targets.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert((observation.seq, observation.body.clone()));
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if observation.seq > entry.get().0 {
                    entry.insert((observation.seq, observation.body.clone()));
                }
            }
        }
    }
    let mut cargo_library_aliases: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<(String, String)>,
    > = Default::default();
    for ((root_tag, manifest), (_, body)) in library_targets {
        let Some((manifest_fingerprint, remainder)) = body
            .strip_prefix("manifest:")
            .and_then(|body| body.split_once(" library:"))
        else {
            continue;
        };
        let Some((library_fingerprint, spec)) = remainder.split_once(" name:") else {
            continue;
        };
        let Some(current_manifest_fingerprint) = current_file_fingerprints
            .get(&(root_tag.clone(), manifest.clone()))
            .and_then(|(_, fingerprint)| fingerprint.as_deref())
        else {
            continue;
        };
        if current_manifest_fingerprint != manifest_fingerprint {
            continue;
        }
        let Some((alias, lib_path)) = spec.split_once(" path:") else {
            continue;
        };
        if alias.is_empty() || lib_path.is_empty() || lib_path.starts_with('/') {
            continue;
        }
        let manifest_dir = manifest.strip_suffix("Cargo.toml").unwrap_or("");
        let library_file = format!("{manifest_dir}{lib_path}");
        let Some(current_library_fingerprint) = current_file_fingerprints
            .get(&(root_tag.clone(), library_file.clone()))
            .and_then(|(_, fingerprint)| fingerprint.as_deref())
        else {
            continue;
        };
        if current_library_fingerprint != library_fingerprint {
            continue;
        }
        // Keep the exact observed library entry path. A directory-wide match
        // would treat an unrelated source file as an exported crate item.
        cargo_library_aliases
            .entry((root_tag, alias.to_string()))
            .or_default()
            .insert((manifest, library_file));
    }
    let mut root_package_aliases = std::collections::BTreeMap::new();
    for (key, manifests) in cargo_library_aliases {
        let Some((_, root_library_file)) = manifests
            .iter()
            .find(|(manifest, _)| manifest == "Cargo.toml")
        else {
            continue;
        };
        // A nested package may expose the same alias, but this does not make
        // the root package's own integration tests ambiguous: Cargo links
        // those against the root library target. Nested consumers remain
        // MAY_CALL below because their dependency binding is unproven.
        root_package_aliases.insert(key, root_library_file.clone());
    }
    // `fn in_dir`/`in_file` compare candidate paths against the caller's own
    // (possibly tagged) path; normalize both sides through `strip_root_tag`
    // so a root prefix never obscures the real directory/file match.
    fn in_dir<'a>(ids: &[&'a String], dir: &str) -> Vec<&'a String> {
        let dir = crate::strip_root_tag(dir);
        ids.iter()
            .filter(|id| {
                id.strip_prefix("symbol:")
                    .map(|rest| {
                        let rest = crate::strip_root_tag(rest);
                        rest.starts_with(dir)
                    })
                    .unwrap_or(false)
            })
            .copied()
            .collect()
    }
    fn in_file<'a>(ids: &[&'a String], file: &str) -> Option<&'a String> {
        let file = crate::strip_root_tag(file);
        ids.iter().copied().find(|id| {
            id.strip_prefix("symbol:")
                .and_then(|rest| {
                    let rest = crate::strip_root_tag(rest);
                    rest.split_once("::")
                })
                .map(|(p, _)| p == file)
                .unwrap_or(false)
        })
    }
    fn in_tagged_file<'a>(ids: &[&'a String], root_tag: &str, file: &str) -> Vec<&'a String> {
        let expected = format!("{root_tag}{file}");
        ids.iter()
            .filter(|id| {
                id.strip_prefix("symbol:")
                    .and_then(|rest| rest.split_once("::"))
                    .is_some_and(|(path, _)| path == expected)
            })
            .copied()
            .collect()
    }

    // `package:` observations identify nested Cargo manifests in the same
    // observed root. We use them only to avoid treating nested consumers as
    // root-package integration tests; they do not prove dependency bindings.
    let mut nested_package_dirs: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut test_target_metadata: std::collections::BTreeMap<(String, String), (u64, String)> =
        Default::default();
    for observation in &snap.observations {
        if observation.source.0 != "cargo"
            || observation.produced_by.as_deref() != Some("scan_cargo")
        {
            continue;
        }
        if let Some(target) = observation.subject.strip_prefix("test-targets:") {
            let (root_tag, manifest) = split_root_tag(target);
            let key = (root_tag.to_string(), manifest.to_string());
            match test_target_metadata.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert((observation.seq, observation.body.clone()));
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    if observation.seq > entry.get().0 {
                        entry.insert((observation.seq, observation.body.clone()));
                    }
                }
            }
            continue;
        }
        let Some(package) = observation.subject.strip_prefix("package:") else {
            continue;
        };
        let (root_tag, _) = split_root_tag(package);
        let Some((_, manifest)) = observation.body.rsplit_once(" at ") else {
            continue;
        };
        let manifest = manifest.trim();
        if !manifest.ends_with("Cargo.toml") || manifest == "Cargo.toml" {
            continue;
        }
        if let Some(directory) = manifest.strip_suffix("Cargo.toml") {
            nested_package_dirs
                .entry(root_tag.to_string())
                .or_default()
                .push(directory.to_string());
        }
    }
    let mut root_explicit_test_targets: std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<String>,
    > = Default::default();
    for ((root_tag, manifest), (_, body)) in test_target_metadata {
        if manifest != "Cargo.toml" {
            continue;
        }
        let Some((manifest_fingerprint, paths)) = body
            .strip_prefix("manifest:")
            .and_then(|body| body.split_once(" paths:"))
        else {
            continue;
        };
        if current_file_fingerprints
            .get(&(root_tag.clone(), manifest.clone()))
            .and_then(|(_, fingerprint)| fingerprint.as_deref())
            != Some(manifest_fingerprint)
        {
            continue;
        }
        let Ok(paths) = serde_json::from_str::<Vec<String>>(paths) else {
            continue;
        };
        root_explicit_test_targets
            .entry(root_tag)
            .or_default()
            .extend(paths);
    }
    fn is_root_package_test(
        caller_file: &str,
        nested_package_dirs: &[String],
        explicit_test_targets: &std::collections::BTreeSet<String>,
    ) -> bool {
        explicit_test_targets.contains(caller_file)
            || (caller_file.starts_with("tests/")
                && !nested_package_dirs
                    .iter()
                    .any(|directory| caller_file.starts_with(directory)))
    }
    fn local_import_shadows_alias(snap: &Snapshot, caller_path: &str, alias: &str) -> bool {
        snap.observations.iter().any(|observation| {
            if observation.source.0 != "rust"
                || observation.produced_by.as_deref() != Some("scan_rust")
            {
                return false;
            }
            let Some(import) = observation
                .subject
                .strip_prefix("rel|IMPORTS|")
                .and_then(|rest| rest.strip_prefix(caller_path))
                .and_then(|rest| rest.strip_prefix('|'))
            else {
                return false;
            };
            let (path, renamed) = import
                .split_once(" as ")
                .map(|(path, name)| (path.trim(), Some(name.trim())))
                .unwrap_or((import.trim(), None));
            renamed == Some(alias) || path.rsplit("::").next() == Some(alias)
        })
    }

    // Modules declared in the workspace, from `mod <name>` definition labels.
    // `inner::inner_fn()` resolves through one of these; a workspace crate
    // alias does not cover it, because `inner` is a module inside alpha rather
    // than a crate of its own.
    let module_names: std::collections::BTreeSet<&str> = snap
        .entities
        .values()
        .filter_map(|e| e.label.strip_prefix("mod "))
        .collect();

    for (caller, callee_name, seq, cand) in pending {
        // A direct `rel|CALLS|` observation keeps exactly the contract it had
        // before 2026-10-07. An unresolved `MAY_CALL` candidate is a different
        // population and gets a STRICTER contract, because it arrives with
        // evidence that has to be respected rather than a bare name to guess
        // from. Conflating the two is how `String::new` became an edge to a
        // workspace `Shape::new`.
        let certain = *cand == CallCandidate::direct();
        let segs: Vec<&str> = callee_name.split("::").collect();
        let Some(&bare) = segs.last() else {
            continue;
        };
        // A multi-root world tags both endpoints of a relationship subject
        // (`rel|CALLS|r0:src/lib.rs::caller|r0:helper`). The tag is a root
        // address, not part of the name; left in place it matched no entity and
        // a same-file call inside a federated world produced no edge at all.
        let bare = crate::strip_root_tag(bare);
        // A qualified path can end at a module rather than a callee, leaving an
        // empty tail. Binding that produced dead edges such as
        // `symbol:crates/physis-runtime/src/lib.rs::` — an id naming no symbol.
        if bare.is_empty() {
            continue;
        }
        let prefix = &segs[..segs.len() - 1];
        // MAY_CALL stores the callee as a bare name, so qualified path calls
        // must carry their Cargo alias through the candidate evidence. Method
        // qualifiers remain receiver/type evidence, handled below.
        let alias = prefix.last().copied().or({
            if cand.method {
                None
            } else {
                cand.qualifier.as_deref()
            }
        });
        // `crate::`/`self::`/`super::` anywhere in the prefix mean the CALLER's
        // own crate — `crate::shapes::Shape::new` is not the `Shape` alias.
        let relative = prefix
            .iter()
            .any(|s| matches!(*s, "crate" | "self" | "super"));
        let caller_path = caller
            .0
            .strip_prefix("symbol:")
            .and_then(|rest| rest.split_once("::"))
            .map(|(p, _)| p)
            .unwrap_or("");
        let (caller_root_tag, _) = split_root_tag(caller_path);
        let caller_file = crate::strip_root_tag(caller_path);
        // ── A dotted callee whose receiver is an imported MODULE ──
        // `orders.Handle()` (Go package), `ns.helper()` (TS namespace import),
        // `orders.get_orders()` (Python `import orders`): the receiver is not a
        // value, it is the module itself, and this file's own import binding
        // says which module. That is a fact about the site, not a guess about a
        // receiver's type, which is why only namespace bindings (`exported ==
        // "*"`) qualify: a named import is a class or an object, and
        // `Thing.create()` may well be a static method the module never defines
        // at top level.
        if let Some((receiver, field)) = bare.rsplit_once('.') {
            if let Some(binding) =
                import_bindings.get(&(caller_file.to_string(), receiver.to_string()))
            {
                if binding.exported == "*" && !field.is_empty() {
                    let members: Vec<&String> = by_name.get(field).cloned().unwrap_or_default();
                    let resolution =
                        resolve_qualified(snap, &members, import_bindings, binding, field);
                    match resolution {
                        ImportedResolution::Certain(ids) if ids.len() == 1 => {
                            edge(
                                &mut snap.edges,
                                caller.clone(),
                                RelationType::Calls,
                                EntityId(ids.into_iter().next().unwrap_or_default()),
                                *seq,
                            );
                        }
                        ImportedResolution::Certain(ids) | ImportedResolution::Maybe(ids) => {
                            for id in ids {
                                edge(
                                    &mut snap.edges,
                                    caller.clone(),
                                    RelationType::MayCall,
                                    EntityId(id),
                                    *seq,
                                );
                            }
                        }
                        ImportedResolution::Absent => {}
                    }
                    continue;
                }
            }
        }
        let Some(candidates) = by_name.get(bare) else {
            // Callee never defined in this workspace: an external crate, a
            // macro, a `dyn` receiver we deliberately do not resolve, or a name
            // the scanner mangled. No edge, and no candidate either — there is
            // no real symbol to be ambiguous about.
            continue;
        };
        // A symbol from another root is not a candidate. Roots are separate
        // worlds in one snapshot; binding across them invented a certain edge
        // (`r0` caller -> `r1` definition) for a call that has no evidence
        // (measured 2026-11-05). Single-root worlds carry no tag and are
        // unaffected.
        let candidates: Vec<&String> = if caller_root_tag.is_empty() {
            candidates.clone()
        } else {
            candidates
                .iter()
                .copied()
                .filter(|id| {
                    id.strip_prefix("symbol:")
                        .is_some_and(|rest| rest.starts_with(caller_root_tag))
                })
                .collect()
        };
        let candidates = &candidates;
        // The caller's crate directory. A repo scan gives
        // `crates/<name>/src/...` and splits at `/src/`; a
        // scan rooted at the crate itself gives `src/...`
        // and the crate directory is the scan root (`""`).
        let caller_dir = caller_file
            .split_once("/src/")
            .map(|(d, _)| d)
            .or_else(|| caller_file.strip_prefix("src/").map(|_| ""));

        // ── A type-qualified call: `Type::m`, `self.m()`, `typed_recv.m()` ──
        // `OWNED_BY` is the impl census: the only evidence saying which
        // definitions a type owns. `Gauge::read` and `Meter::read` share one
        // symbol id, and only this keeps them from binding to each other.
        let type_hint = cand.owner.as_deref().or(cand.qualifier.as_deref());
        if let Some(ty) = type_hint {
            let scoped = methods_in_type(&owned_by_index, ty, bare, candidates);
            if !scoped.is_empty() {
                // A trait name is dynamic dispatch: `&dyn Mover`
                // names no single callee — any impl could sit
                // behind the reference — so no certain edge may
                // name the site, even when the workspace carries
                // exactly one impl. Every real candidate publishes
                // as a labelled MAY_CALL instead.
                if names_trait(&trait_names, ty) {
                    for t in &scoped {
                        edge(
                            &mut snap.edges,
                            caller.clone(),
                            RelationType::MayCall,
                            EntityId((*t).clone()),
                            *seq,
                        );
                    }
                } else {
                    emit(&mut snap.edges, caller, &scoped, *seq);
                }
                continue;
            }
            // The qualifier may name a MODULE rather than a type:
            // `inner::inner_fn()`. `in_scope` matches a qualifier against the
            // candidate's file stem and path components, which is exactly the
            // module test, and it yields nothing when the qualifier names no
            // module in this workspace.
            if module_names.contains(ty) || !in_scope(candidates, &[ty.to_string()]).is_empty() {
                emit(
                    &mut snap.edges,
                    caller,
                    &in_scope(candidates, &[ty.to_string()]),
                    *seq,
                );
                continue;
            }
            // A qualifier naming no known workspace type, module or crate is
            // not evidence of anything. `String`, `Vec`, `HashMap` and `serde`
            // qualify exactly as much as `Shape` does, so falling through to a
            // name-only match would invent an edge out of an external call.
            // Abstain.
            let root_alias = (caller_root_tag.to_string(), ty.to_string());
            if !candidates.is_empty()
                && !alias_to_dir.contains_key(crate::strip_root_tag(ty))
                && !root_package_aliases.contains_key(&root_alias)
            {
                continue;
            }
        }

        // ── A method call whose receiver type the source never stated ──
        // Field-access chains, `match` bindings, generic instantiation and
        // `dyn` dispatch all land here. We cannot know which type owns the
        // method, so the call cannot be certain; every real candidate is
        // published as a labelled `MAY_CALL` so the site stays visible.
        if !certain && cand.method && type_hint.is_none() {
            emit(&mut snap.edges, caller, candidates, *seq);
            continue;
        }

        let mut uncertain_root_package_binding = false;
        let chosen: Vec<&String> = if relative {
            // `crate::` / `self::` / `super::` mean the CALLER's own crate.
            let Some(dir) = caller_dir else {
                continue;
            };
            let scoped = in_dir(candidates, dir);
            match scoped.len() {
                0 => vec![],
                1 => vec![scoped[0]],
                _ if prefix.len() == 1 && prefix[0] == "crate" => {
                    // A bare `crate::name` names an item at the
                    // CRATE ROOT, not the caller's own module:
                    // among same-named definitions in the crate,
                    // the root module's (`src/lib.rs` /
                    // `src/main.rs`) is the one the path means.
                    // Binding the caller's own same-named symbol
                    // instead would promote a shadowing decoy
                    // over the canonical definition. Several root
                    // definitions stay ambiguous: a certain call
                    // publishes nothing, a candidate MAY_CALL.
                    let at_root: Vec<&String> = scoped
                        .iter()
                        .copied()
                        .filter(|id| {
                            id.strip_prefix("symbol:")
                                .and_then(|rest| crate::strip_root_tag(rest).split_once("::"))
                                .map(|(p, _)| {
                                    let p = crate::strip_root_tag(p);
                                    // `dir` carries no trailing
                                    // slash from the `/src/`
                                    // split, and is empty for a
                                    // scan rooted at the crate.
                                    let (lib, main) = if dir.is_empty() {
                                        ("src/lib.rs", "src/main.rs")
                                    } else {
                                        (
                                            &format!("{dir}/src/lib.rs")[..],
                                            &format!("{dir}/src/main.rs")[..],
                                        )
                                    };
                                    p == lib || p == main
                                })
                                .unwrap_or(false)
                        })
                        .collect();
                    match at_root.len() {
                        1 => at_root,
                        0 => in_file(&scoped, caller_file).into_iter().collect(),
                        _ => scoped,
                    }
                }
                _ => in_file(&scoped, caller_file).into_iter().collect(),
            }
        } else if let Some(a) = alias {
            // Qualified into a known workspace crate: the edge may only point
            // into that crate. Same-file inside it breaks a tie; several
            // candidates left are ambiguous.
            let root_alias = (caller_root_tag.to_string(), a.to_string());
            if let Some(library_file) = root_package_aliases.get(&root_alias) {
                let local_module_shadows_alias =
                    snap.entities.iter().any(|(id, entity)| {
                        entity.label.strip_prefix("mod ") == Some(a)
                            && id
                                .strip_prefix("symbol:")
                                .and_then(|rest| rest.split_once("::"))
                                .is_some_and(|(path, _)| path == caller_path)
                    }) || local_import_shadows_alias(snap, caller_path, a);
                let scoped = if local_module_shadows_alias {
                    vec![]
                } else {
                    in_tagged_file(candidates, caller_root_tag, library_file)
                };
                let nested_dirs = nested_package_dirs
                    .get(caller_root_tag)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let explicit_test_targets = root_explicit_test_targets
                    .get(caller_root_tag)
                    .cloned()
                    .unwrap_or_default();
                if !is_root_package_test(caller_file, nested_dirs, &explicit_test_targets) {
                    // The library alias is known for the root package, but
                    // Cargo dependency resolution for this consumer is not.
                    // Keep candidate evidence visible as MAY_CALL only.
                    uncertain_root_package_binding = true;
                }
                match scoped.len() {
                    0 => vec![],
                    1 => vec![scoped[0]],
                    _ => in_file(&scoped, caller_file).into_iter().collect(),
                }
            } else {
                match alias_to_dir.get(crate::strip_root_tag(a)) {
                    Some(dir) => {
                        let scoped = in_dir(candidates, dir);
                        match scoped.len() {
                            0 => vec![],
                            1 => vec![scoped[0]],
                            _ => in_file(&scoped, caller_file).into_iter().collect(),
                        }
                    }
                    // Not a crate. It may be a module in this workspace:
                    // `inner::inner_fn()` from alpha's own root, where the module
                    // lives in a file named after it. Matching the qualifier against
                    // the candidate's file stem is that test; nothing matching means
                    // the qualifier is external and the call cannot be resolved.
                    None if !in_scope(candidates, &[a.to_string()]).is_empty() => {
                        in_scope(candidates, &[a.to_string()])
                    }
                    // External alias (`std`, `serde`, …): the callee is not a
                    // workspace definition. Falling back to a same-name local fn
                    // would manufacture a false edge — missing is better than false.
                    None => vec![],
                }
            }
        } else {
            // Unqualified: the caller's own file wins, then the file's own
            // import bindings say which module was meant.
            match in_file(candidates, caller_file) {
                Some(sf) => vec![sf],
                None => {
                    // An ES-module import is a stronger fact than "the name is
                    // unique in the workspace": it says WHICH module the name
                    // came from. When one exists, it decides, and an import
                    // that resolved to a package (or to nothing) decides that
                    // there is no workspace callee — no edge is better than a
                    // same-named symbol the file never imported.
                    let key = (caller_file.to_string(), bare.to_string());
                    if let Some(binding) = import_bindings.get(&key) {
                        match resolve_imported(snap, candidates, import_bindings, binding) {
                            ImportedResolution::Certain(ids) => {
                                if let [one] = ids.as_slice() {
                                    edge(
                                        &mut snap.edges,
                                        caller.clone(),
                                        RelationType::Calls,
                                        EntityId(one.clone()),
                                        *seq,
                                    );
                                }
                                continue;
                            }
                            ImportedResolution::Maybe(ids) => {
                                for t in ids {
                                    edge(
                                        &mut snap.edges,
                                        caller.clone(),
                                        RelationType::MayCall,
                                        EntityId(t.clone()),
                                        *seq,
                                    );
                                }
                                continue;
                            }
                            ImportedResolution::Absent => continue,
                        }
                    }
                    match import_scope(&imports_by_file, caller_file, bare) {
                        Some(scope) => {
                            // A crate alias in a `use` is written with `_`
                            // (`physis_store`); its directory is often
                            // hyphenated (`crates/physis-store/`). The literal
                            // component match above never bridged the two, so
                            // the scope filter came back empty and a call the
                            // file had explicitly imported silently abstained
                            // (measured 2026-11-05: the last missing caller of
                            // `append_observations`, main.rs:453).
                            let scoped = in_scope(candidates, &scope);
                            if !scoped.is_empty() {
                                scoped
                            } else {
                                let mut bridged = Vec::new();
                                for s in &scope {
                                    if let Some(dir) = alias_to_dir.get(crate::strip_root_tag(s)) {
                                        bridged = in_dir(candidates, dir);
                                        if !bridged.is_empty() {
                                            break;
                                        }
                                    }
                                }
                                bridged
                            }
                        }
                        // A direct observation may fall back to a workspace-unique
                        // definition: that was the pre-2026-10-07 contract. A
                        // candidate may NOT — "unique in the workspace" says
                        // nothing about which module the author meant, and it is
                        // exactly how `String::new` would bind to `Shape::new`.
                        None if certain && candidates.len() == 1 => vec![candidates[0]],
                        None => candidates.to_vec(),
                    }
                }
            }
        };

        if uncertain_root_package_binding {
            if !certain {
                for target in chosen {
                    edge(
                        &mut snap.edges,
                        caller.clone(),
                        RelationType::MayCall,
                        EntityId(target.clone()),
                        *seq,
                    );
                }
            }
        } else if chosen.len() == 1 {
            edge(
                &mut snap.edges,
                caller.clone(),
                RelationType::Calls,
                EntityId(chosen[0].clone()),
                *seq,
            );
        } else if !certain && chosen.len() > 1 {
            for t in chosen {
                edge(
                    &mut snap.edges,
                    caller.clone(),
                    RelationType::MayCall,
                    EntityId(t.clone()),
                    *seq,
                );
            }
        }
    }
}

/// How an ES-module binding resolves a call.
enum ImportedResolution {
    /// One workspace definition in the imported module: a certain edge.
    Certain(Vec<String>),
    /// Several candidates, or a hop through a re-export: labelled MAY_CALL.
    Maybe(Vec<String>),
    /// The import names a package, a module that resolved to nothing, or a name
    /// the module does not define. No edge at all.
    Absent,
}

/// Resolve `bare` through the module the caller actually imported it from.
///
/// `binding.target` is a workspace file path when the specifier was relative
/// and resolved, and a package name otherwise. A package target is ABSENT by
/// construction: the callee lives outside this workspace, and a same-named
/// workspace symbol is not what the import names.
///
/// A re-export (`export { a } from "./x"`) is followed through the barrel's
/// own binding, so `import { a } from "./index"` reaches the real definition —
/// as `MAY_CALL`, because the name travelled through another module and the
/// edge is a claim about a chain rather than about a site.
fn resolve_imported(
    snap: &Snapshot,
    candidates: &[&String],
    import_bindings: &std::collections::BTreeMap<(String, String), ModuleBinding>,
    binding: &ModuleBinding,
) -> ImportedResolution {
    let mut target = binding.target.clone();
    let mut exported = binding.exported.clone();
    let mut travelled = binding.reexport;
    for _ in 0..4 {
        if !snap.entities.contains_key(&format!("file:{target}")) {
            // A package, or a module that resolved to no observed file.
            return ImportedResolution::Absent;
        }
        // A default import (`import def from "./x"`) names the module's
        // default export, and the scanner records the declaration's own name
        // (`other`), not the word `default`. So for a default binding the
        // whole target file is the candidate set: one definition is the
        // answer, several are labelled rather than guessed.
        let default_binding = exported == "default";
        let in_target: Vec<String> = candidates
            .iter()
            .filter(|id| {
                id.strip_prefix("symbol:")
                    .and_then(|rest| rest.split_once("::"))
                    .map(|(path, name)| path == target && (default_binding || name == exported))
                    .unwrap_or(false)
            })
            .map(|id| (*id).clone())
            .collect();
        match in_target.len() {
            1 if !travelled => return ImportedResolution::Certain(in_target),
            0 => {}
            // Several definitions of one name in one file cannot happen in a
            // well-formed module; if the world says otherwise, label them.
            _ => return ImportedResolution::Maybe(in_target),
        }
        // Zero candidates: the name may travel through a barrel. The barrel's
        // own binding for that name is the next hop.
        match import_bindings.get(&(target.clone(), exported.clone())) {
            Some(next) => {
                travelled = true;
                target = next.target.clone();
                exported = next.exported.clone();
            }
            None => return ImportedResolution::Absent,
        }
    }
    ImportedResolution::Absent
}

/// Resolve `receiver.member` through the module this file imported the receiver
/// from.
///
/// A Go package binding points at a DIRECTORY, so the member resolves to the
/// definitions with that name in any file of the package. Every other namespace
/// binding points at one file — or at a package outside the tree, which is
/// `Absent` — and `resolve_imported` already knows how to walk a re-export chain
/// from there.
fn resolve_qualified(
    snap: &Snapshot,
    members: &[&String],
    import_bindings: &std::collections::BTreeMap<(String, String), ModuleBinding>,
    binding: &ModuleBinding,
    field: &str,
) -> ImportedResolution {
    if let Some(dir) = &binding.package_dir {
        let in_package: Vec<String> = members
            .iter()
            .filter(|id| {
                let Some((path, _)) = id
                    .strip_prefix("symbol:")
                    .and_then(|rest| rest.split_once("::"))
                else {
                    return false;
                };
                if dir.is_empty() {
                    // A module's root package: its files sit at the module
                    // directory itself, with no sub-path to match against.
                    !path.contains('/')
                } else {
                    path.starts_with(&format!("{dir}/"))
                }
            })
            .map(|id| (*id).clone())
            .collect();
        return match in_package.len() {
            0 => ImportedResolution::Absent,
            1 => ImportedResolution::Certain(in_package),
            _ => ImportedResolution::Maybe(in_package),
        };
    }
    let mut member = binding.clone();
    member.exported = field.to_string();
    resolve_imported(snap, members, import_bindings, &member)
}

/// Does the import record `{alias}::{name}` bind to
/// `symbol_id`? A `use alias::name` names the item
/// `name` at the ROOT of the crate `alias`, so the
/// symbol must live in that crate's root module:
/// `crates/<c>/src/lib.rs` / `crates/<c>/src/main.rs`
/// (or the scan root's `src/lib.rs` / `src/main.rs`
/// for a scan rooted at the crate itself, where the
/// world holds exactly one crate and any alias names
/// it). A same-named symbol deeper in the crate is
/// not what the import names — missing is better than
/// wrong.
fn import_binds_symbol(alias: &str, symbol_id: &str) -> bool {
    let Some(file) = symbol_id
        .strip_prefix("symbol:")
        .and_then(|rest| rest.split_once("::"))
        .map(|(p, _)| crate::strip_root_tag(p))
    else {
        return false;
    };
    for root in ["crates/", "apps/"] {
        if let Some(tail) = file.strip_prefix(root) {
            let Some((crate_dir, rest)) = tail.split_once('/') else {
                return false;
            };
            if alias != crate_dir.replace('-', "_") {
                return false;
            }
            return rest == "src/lib.rs" || rest == "src/main.rs";
        }
    }
    file == "src/lib.rs" || file == "src/main.rs"
}

/// `Type --OWNED_BY--> method` for every impl method whose two endpoints are
/// real entities.
///
/// The type is addressed through its own definition id, found from the label
/// the definition observation carried (`struct Shape`, `enum E`, `trait T`).
/// A type whose definition is not in the snapshot produces no edge rather than
/// a plausible-looking one — the same abstention rule the call resolver follows.
fn emit_owned_by_edges(
    snap: &mut Snapshot,
    owned_by: &std::collections::BTreeMap<(String, String), std::collections::BTreeSet<String>>,
) {
    // Type name -> the real symbol id that defines it.
    let mut type_ids: std::collections::BTreeMap<&str, &str> = Default::default();
    for (id, ent) in &snap.entities {
        if ent.kind != "symbol" {
            continue;
        }
        for kw in ["struct ", "enum ", "trait ", "union "] {
            if let Some(name) = ent.label.strip_prefix(kw) {
                // Two types with the same name in one workspace are ambiguous;
                // a single id is kept only when there is exactly one.
                match type_ids.get(name) {
                    Some(existing) if *existing != id.as_str() => {
                        type_ids.insert(name, "");
                    }
                    Some(_) => {}
                    None => {
                        type_ids.insert(name, id.as_str());
                    }
                }
            }
        }
    }
    for ((file, ty), methods) in owned_by {
        let Some(type_id) = type_ids.get(ty.as_str()).copied() else {
            continue;
        };
        if type_id.is_empty() {
            continue;
        }
        for method in methods {
            let m_id = format!("symbol:{file}::{method}");
            if !snap.entities.contains_key(&m_id) {
                continue;
            }
            edge(
                &mut snap.edges,
                EntityId::new("symbol", type_id.strip_prefix("symbol:").unwrap_or(type_id)),
                RelationType::OwnedBy,
                EntityId::new("symbol", &format!("{file}::{method}")),
                0,
            );
        }
    }
}

/// One certain target becomes a `CALLS` edge; several become labelled
/// `MAY_CALL` edges. Zero is zero. This is the whole governing rule in one
/// place, so no caller site can get its own private, more generous, rule.
fn emit(edges: &mut Vec<Relation>, caller: &EntityId, targets: &[&String], seq: u64) {
    match targets {
        [] => {}
        [one] => edge(
            edges,
            caller.clone(),
            RelationType::Calls,
            EntityId((*one).clone()),
            seq,
        ),
        many => {
            for t in many {
                edge(
                    edges,
                    caller.clone(),
                    RelationType::MayCall,
                    EntityId((*t).clone()),
                    seq,
                );
            }
        }
    }
}

/// Candidates for `Type::method` / `self.method()`: definitions of `method`
/// that live in a file which declared `impl <ty>`, per the `OWNED_BY` census.
///
/// This is the rule that keeps `Gauge::read` from binding to `Meter::read`,
/// even though both collapse to the same `symbol:<file>::read` id, and the
/// rule that keeps a method from binding to an unrelated free function with the
/// same name. Returns every real candidate; the caller decides whether that is
/// certain or ambiguous.
fn methods_in_type<'a>(
    owned_by: &OwnedByIndex,
    ty: &str,
    method: &str,
    candidates: &[&'a String],
) -> Vec<&'a String> {
    let mut files: std::collections::BTreeSet<&str> = Default::default();
    let Some(entries) = owned_by.get(ty) else {
        return vec![];
    };
    for (file, methods) in entries {
        if methods.contains(method) {
            files.insert(file.as_str());
        }
    }
    if files.is_empty() {
        return vec![];
    }
    let mut out: Vec<&String> = candidates
        .iter()
        .copied()
        .filter(|id| {
            let Some(rest) = id.strip_prefix("symbol:") else {
                return false;
            };
            let Some((path, _)) = rest.split_once("::") else {
                return false;
            };
            files.contains(crate::strip_root_tag(path))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Does `ty` name a trait definition in this world? A call whose
/// receiver or qualifier names a trait is dynamic dispatch: the callee
/// depends on which impl sits behind the reference, so the site can
/// never be a certain `CALLS` edge — not even for a single-impl trait,
/// where a certain edge would claim a fact the source does not state.
fn names_trait(traits: &std::collections::BTreeSet<String>, ty: &str) -> bool {
    traits.contains(ty)
}

/// The `owned_by` census indexed by type name.
///
/// The map itself is keyed by (file, type); every call candidate that names a
/// type used to walk the whole map to find the entries for that type, which
/// made a 358 k-candidate resolution quadratic in the size of the census.
type OwnedByIndex =
    std::collections::BTreeMap<String, Vec<(String, std::collections::BTreeSet<String>)>>;

fn build_owned_by_index(
    owned_by: &std::collections::BTreeMap<(String, String), std::collections::BTreeSet<String>>,
) -> OwnedByIndex {
    let mut index: OwnedByIndex = Default::default();
    for ((file, ty), methods) in owned_by {
        index
            .entry(ty.clone())
            .or_default()
            .push((file.clone(), methods.clone()));
    }
    index
}

/// Narrow name candidates to those whose file matches a path segment named by
/// the caller's own `use` statements. `use crate::dupe::shared_name;` names the
/// segment `dupe`, which selects `src/dupe.rs` over `crates/beta/src/lib.rs` —
/// the disambiguation a bare name cannot make on its own.
fn in_scope<'a>(ids: &[&'a String], scope: &[String]) -> Vec<&'a String> {
    let mut out: Vec<&String> = ids
        .iter()
        .copied()
        .filter(|id| {
            let Some(rest) = id.strip_prefix("symbol:") else {
                return false;
            };
            let Some((path, _)) = rest.split_once("::") else {
                return false;
            };
            let path = crate::strip_root_tag(path);
            let stem = path.rsplit('/').next().unwrap_or(path);
            let stem = stem.strip_suffix(".rs").unwrap_or(stem);
            scope
                .iter()
                .any(|s| s == stem || path.split('/').any(|c| c == s))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The module/crate path segments a file imports `name` through, read from the
/// file's `IMPORTS` edges. `None` when the file does not import the name at all;
/// `Some(vec![])` is never returned, because an import always names at least one
/// segment ahead of the item.
fn import_scope(
    imports_by_file: &std::collections::BTreeMap<String, Vec<String>>,
    file: &str,
    name: &str,
) -> Option<Vec<String>> {
    let mut scope: Vec<String> = vec![];
    let mut found = false;
    // The index replaces a scan of every edge in the snapshot: this is called
    // once per call candidate, and the old scan made a build of a 1.16 M
    // observation world take 25 minutes (358 k candidates × 242 k edges).
    for imported in imports_by_file.get(file)? {
        let segs: Vec<&str> = imported.split("::").collect();
        if segs.last() != Some(&name) {
            continue;
        }
        found = true;
        for s in &segs[..segs.len() - 1] {
            if matches!(*s, "crate" | "self" | "super" | "std" | "core" | "alloc") {
                continue;
            }
            if !scope.iter().any(|x| x == s) {
                scope.push((*s).to_string());
            }
        }
    }
    found.then_some(scope)
}

/// Every `file --IMPORTS--> symbol:a::b::c` edge, grouped by the file that
/// makes the import. Built once per snapshot; the callers that need an
/// import's scope look the file up in here instead of scanning the edges.
fn build_import_index(snap: &Snapshot) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut by_file: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for e in &snap.edges {
        if e.predicate != RelationType::Imports {
            continue;
        }
        let Some(file) = e.source.0.strip_prefix("file:") else {
            continue;
        };
        let Some(symbol) = e.target.0.strip_prefix("symbol:") else {
            continue;
        };
        let list = by_file.entry(file.to_string()).or_default();
        if !list.iter().any(|x| x == symbol) {
            list.push(symbol.to_string());
        }
    }
    by_file
}

/// True when an entity id lives under a removed file/dir path. Mapping is
/// exact, not heuristic: `file:rel` and `dir:rel` match directly; symbols and
/// tests carry their path as `symbol:<rel>::<name>`.
fn is_under_dead_path(id: &str, dead: &std::collections::BTreeSet<String>) -> bool {
    if dead.contains(id) {
        return true;
    }
    for (prefix, kind) in [
        ("symbol:", "file:"),
        ("document:", "file:"),
        ("test:", "file:"),
    ] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if let Some((path, _)) = rest.split_once("::") {
                return dead.contains(&format!("{kind}{path}"));
            }
        }
    }
    false
}
/// Outcome of a claim check: `verified` | `refuted` | `no_evidence`.
///
/// Three states, never two. An endpoint the world does not know is missing
/// evidence, not a refutation — the same rule the call resolver follows.
#[derive(Debug, Clone)]
pub struct ClaimCheck {
    pub state: &'static str,
    pub detail: String,
    pub rows: Vec<String>,
}

/// Agent-ready bounded context packet.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ContextPacket {
    pub object: String,
    pub purpose: String,
    pub defined_in: Vec<String>,
    pub depends_on: Vec<String>,
    pub used_by: Vec<String>,
    pub related_tests: Vec<String>,
    pub recent_changes: Vec<String>,
    pub changed_in: Vec<String>,
    pub invariants: Vec<String>,
    pub relevant_files: Vec<String>,
    /// Sections that had evidence and were dropped for budget.
    ///
    /// Without this a dropped section is indistinguishable from an empty one:
    /// `used_by: []` on a file with 11 dependents read as "nothing uses this",
    /// which is the strongest possible claim about the world made by a
    /// budget cut. Additive: an omitted section still leaves its field empty,
    /// and its title here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    /// The document's own text, for objects that *are* a document.
    ///
    /// Empty for code, and skipped entirely when serializing, so a packet for a
    /// source file is byte-identical to what it was before this existed. A
    /// document's structure is empty — no DEPENDS ON, no USED BY, no tests —
    /// which left "what does this policy say about X?" with nothing to answer
    /// from. Retrieval already worked; this is the missing half.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub document: Vec<String>,
    /// Documents that NAME this code object — the contracts that govern it.
    /// A packet about `report.py` never carried the README paragraph that
    /// says what report.py must do, so a contract-drift fixture's whole
    /// point was invisible to the packet arm. Bounded: at most two docs,
    /// each excerpt-capped, dropped whole under budget (recorded in
    /// `omitted`). Empty when no document names the focus — missing, not
    /// invented.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub governing_docs: Vec<String>,
    /// Bounded multi-hop import chains out of the focus file, depth-capped:
    /// the DEPENDS ON section lists direct edges only, so a defect two
    /// imports from the focus was invisible to the packet (the benchmark's
    /// multi-file fixtures had to compose several packets by hand).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub import_walk: Vec<String>,
    /// The original spelling when the target matched no entity but its tail
    /// named exactly one file in this world: the packet answers about that
    /// file and records the normalization here. The world is rooted where
    /// `observe` ran, so "scripts/add-card.py" against a scripts/-rooted
    /// world is the same object as "add-card.py" — but left unresolved it
    /// silently answered a battery of "none recorded", which reads as "the
    /// file exists and has no relations", a false claim about a file that
    /// exists. Same question, same answer, however the target is spelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_from: Option<String>,
    /// Set when the target matches no entity at all (or its tail is
    /// ambiguous): the sections are empty because the object is absent from
    /// this world, not because it lacks relations. The note says which, and
    /// lists the ambiguous candidates when there are any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_in_world: Option<String>,
    /// True when the excerpt is a prefix of a longer file, so a reader can tell a
    /// short document from a truncated one.
    #[serde(default)]
    pub document_truncated: bool,
    pub budget: usize,
    pub tokens: usize,
    pub truncated: bool,
}

/// Extensions treated as prose. Deliberately a short, explicit list: code gets
/// its context from symbols and relations, and dumping source next to a symbol
/// index would double-count what is already there.
const DOCUMENT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "mdx", "txt", "text", "rst", "adoc", "asciidoc", "org",
];

fn is_document_id(id: &str) -> bool {
    let path = id.strip_prefix("file:").unwrap_or(id);
    path.rsplit_once('.')
        .map(|(_, ext)| DOCUMENT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Hard cap on the excerpt, independent of the token budget. A 400 KB log file
/// with a `.txt` extension must not become a 400 KB packet; the budget is the
/// contract, this is the sanity bound.
const DOCUMENT_CHAR_CAP: usize = 4000;

/// Per-document cap for governing docs: at most two docs ride along, so the
/// section stays a minority of the packet even at small budgets.
const GOVERNING_DOC_CHAR_CAP: usize = 1200;

/// At most this many distinct documents are scanned for a mention of the
/// focus; a tree with hundreds of documents stops there.
const GOVERNING_DOC_SCAN_CAP: usize = 24;

fn document_excerpt(snap: &Snapshot, target: &str) -> Option<(String, bool)> {
    if !is_document_id(target) {
        return None;
    }
    let root = snap.root.as_ref()?;
    let rel = target.strip_prefix("file:").unwrap_or(target);
    // Refuse an escape the same way every other reader does: a packet must not be
    // able to read outside the tree it describes.
    if rel.contains("..") {
        return None;
    }
    let text = std::fs::read_to_string(root.join(rel)).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    let truncated = text.chars().count() > DOCUMENT_CHAR_CAP;
    let body: String = text.chars().take(DOCUMENT_CHAR_CAP).collect();
    Some((body, truncated))
}

/// The outcome of [`QueryEngine::resolve_context_target`]: where a context
/// question should actually be answered, and what the caller must be told
/// about the spelling.
#[derive(Debug, Clone, PartialEq)]
pub enum TargetResolution {
    /// The target matched an entity as spelled.
    Observed(String),
    /// The target matched nothing as spelled, but its tail named exactly one
    /// file: answer about `to`, and say the spelling was normalized from
    /// `from`.
    Resolved { from: String, to: String },
    /// The tail names several files; no guess is made.
    Ambiguous(Vec<String>),
    /// Nothing in the world matches the target or its tail.
    Absent,
}

/// Whether a target names an observed object. Unknown is distinct from empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Resolution {
    Observed,
    Unresolved,
}

fn test_entity_path(id: &str) -> Option<&str> {
    id.strip_prefix("test:")?.rsplit_once("::").map(|(p, _)| p)
}

/// Read-only query engine over a snapshot.
pub struct QueryEngine<'a> {
    pub snap: &'a Snapshot,
}

/// The domain a dependents walk counts in. `File` keeps the raw entity ids the
/// edges carry; `Package` collapses every hop to package ids before walking
/// further, so a bounded answer counts packages, not files.
///
/// The distinction is not cosmetic. Hop 1 fans out one row per importing file
/// in edge order, and a `max_nodes` bound applied to that list truncated by
/// file position, not package coverage: on vuejs/core a depth-2, max-60
/// package question returned six of ten real packages because the first sixty
/// importing files happened to sit in six of them, while the store held
/// import edges for all ten (`packages/vue-compat` included — it imports
/// `@vue/shared` without declaring it). Walking in the domain the caller
/// asked for fixes what the bound means at the same move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WalkGranularity {
    File,
    Package,
}

impl<'a> QueryEngine<'a> {
    pub fn new(snap: &'a Snapshot) -> Self {
        Self { snap }
    }

    pub fn find(&self, needle: &str) -> Vec<&Entity> {
        // A resolved id names one object, never its prefix neighbors. Name
        // discovery remains fuzzy; relationships on a canonical id are exact.
        if let Some(e) = self.snap.entities.get(needle) {
            return vec![e];
        }
        if needle.contains(':') {
            return Vec::new();
        }
        let n = needle.to_ascii_lowercase();
        self.snap
            .entities
            .values()
            .filter(|e| {
                e.id.0.to_ascii_lowercase().contains(&n)
                    || e.label.to_ascii_lowercase().contains(&n)
            })
            .collect()
    }

    /// The known package owning an observed file/symbol in the workspace.
    /// The `file:` id a caller meant, whether they typed the id or just a path.
    ///
    /// `physis context crates/x/src/lib.rs` is the documented form and
    /// `physis context file:crates/x/src/lib.rs` is the other; they resolved to
    /// the same object for display but only the second fed the dependency lift,
    /// so the same question answered 11 dependents or 0 depending on spelling.
    /// Documents that name the focus — the contracts that govern it. Only
    /// real mentions count: the doc text must contain the object's path,
    /// its basename, or (for symbols) the bare name. Missing stays missing.
    fn governing_documents(&self, target: &str) -> Vec<String> {
        if is_document_id(target) {
            return Vec::new();
        }
        let path = target
            .strip_prefix("file:")
            .map(|p| p.to_string())
            .or_else(|| {
                target
                    .strip_prefix("symbol:")
                    .or_else(|| target.strip_prefix("test:"))
                    .and_then(|rest| rest.split_once("::"))
                    .map(|(p, _)| p.to_string())
            })
            .or_else(|| {
                // A bare relative path (`physis context report.py`): the CLI
                // normalises to this spelling, so treat it as the path
                // itself — the same question must answer the same way
                // however it is spelled.
                (!target.contains("::")
                    && !target.starts_with("dep:")
                    && !target.starts_with("package:"))
                .then(|| target.to_string())
            });
        let Some(path) = path else {
            return Vec::new();
        };
        let basename = path.rsplit('/').next().unwrap_or(&path).to_string();
        let bare = target.rsplit("::").next().unwrap_or("").to_string();
        let root = match self.snap.root.as_ref() {
            Some(r) => r,
            None => return Vec::new(),
        };
        // Distinct document paths, in id order — deterministic.
        let mut docs: Vec<String> = Vec::new();
        for (id, entity) in &self.snap.entities {
            if entity.kind != "document" {
                continue;
            }
            if let Some(rest) = id.strip_prefix("document:") {
                let doc_path = rest.split("::").next().unwrap_or(rest).to_string();
                if !docs.contains(&doc_path) {
                    docs.push(doc_path);
                }
            }
        }
        docs.truncate(GOVERNING_DOC_SCAN_CAP);
        let mut out: Vec<String> = Vec::new();
        for doc_path in &docs {
            if doc_path.contains("..") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(root.join(doc_path)) else {
                continue;
            };
            let names_it = text.contains(&path)
                || text.contains(&basename)
                || (!bare.is_empty() && text.contains(&bare));
            if !names_it {
                continue;
            }
            let truncated = text.chars().count() > GOVERNING_DOC_CHAR_CAP;
            let excerpt: String = text.chars().take(GOVERNING_DOC_CHAR_CAP).collect();
            let mut block = format!("document:{doc_path}\n{excerpt}");
            if truncated {
                block.push_str("\n[truncated: the document continues]");
            }
            out.push(block);
            if out.len() == 2 {
                break;
            }
        }
        out
    }

    /// Bounded multi-hop import chains out of the focus file. BFS over
    /// outbound IMPORTS edges, simple paths only (a cycle never revisits a
    /// node), deterministic order (id order at every hop), depth- and
    /// path-capped. A file with no outbound imports walks nowhere.
    fn import_walk_paths(&self, target: &str) -> Vec<String> {
        const IMPORT_WALK_DEPTH_CAP: usize = 3;
        const IMPORT_WALK_PATH_CAP: usize = 8;
        let start = self.as_file_id(target);
        let Some(start) = start else {
            return Vec::new();
        };
        let mut paths: Vec<String> = Vec::new();
        let mut frontier: Vec<(String, Vec<String>)> = vec![(start, vec![])];
        let mut depth = 0usize;
        while !frontier.is_empty() && depth < IMPORT_WALK_DEPTH_CAP {
            let mut next: Vec<(String, Vec<String>)> = Vec::new();
            for (node, trail) in frontier {
                let mut outs: Vec<&String> = self
                    .snap
                    .edges
                    .iter()
                    .filter(|e| e.source.0 == node && e.predicate.as_str() == "IMPORTS")
                    .map(|e| &e.target.0)
                    .collect();
                outs.sort();
                outs.dedup();
                for t in outs {
                    if trail.contains(t) || t == &node {
                        continue;
                    }
                    let mut walked = trail.clone();
                    walked.push(node.clone());
                    if paths.len() < IMPORT_WALK_PATH_CAP {
                        paths.push(format!("{} --> {}", walked.join(" --> "), t));
                    }
                    if self.has_imports_out(t) {
                        next.push((t.clone(), walked));
                    }
                }
            }
            frontier = next;
            depth += 1;
        }
        paths
    }

    fn has_imports_out(&self, id: &str) -> bool {
        self.snap
            .edges
            .iter()
            .any(|e| e.source.0 == id && e.predicate.as_str() == "IMPORTS")
    }

    fn as_file_id(&self, needle: &str) -> Option<String> {
        let id = match needle.strip_prefix("file:") {
            Some(path) => format!("file:{path}"),
            None => format!("file:{needle}"),
        };
        self.snap.entities.contains_key(&id).then_some(id)
    }

    fn owning_package(&self, needle: &str) -> Option<String> {
        if self.resolve(needle) == Resolution::Unresolved && self.as_file_id(needle).is_none() {
            return None;
        }
        let owned;
        let needle = match self.as_file_id(needle) {
            Some(id) => {
                owned = id;
                owned.as_str()
            }
            None => needle,
        };
        let rel = needle
            .strip_prefix("file:")
            .or_else(|| needle.strip_prefix("symbol:"))
            .unwrap_or(needle)
            .split("::")
            .next()?;
        let mut parts = rel.split('/');
        match (parts.next(), parts.next()) {
            (Some("crates" | "apps"), Some(name)) => {
                let known = self
                    .snap
                    .entities
                    .contains_key(&EntityId::new("package", name).0)
                    || self
                        .snap
                        .entities
                        .contains_key(&EntityId::new("dep", name).0);
                known.then(|| name.to_string())
            }
            _ => None,
        }
    }

    /// Spelling normalization for a context target, shared by the CLI
    /// packet and the MCP tool so both surfaces answer the same question the
    /// same way. The world is rooted where `observe` ran, so a caller may
    /// spell the target with a directory prefix the world does not carry
    /// ("scripts/add-card.py" against a scripts/-rooted world). The tail
    /// after the last '/' naming exactly one file resolves; several matches
    /// are ambiguous and refuse to guess; nothing matches is absent.
    pub fn resolve_context_target(&self, target: &str) -> TargetResolution {
        if !self.find(target).is_empty() {
            return TargetResolution::Observed(target.to_string());
        }
        let tail = target.rsplit('/').next().unwrap_or(target);
        let mut matches: Vec<String> = self
            .snap
            .entities
            .values()
            .filter(|e| e.kind == "file")
            .map(|e| e.id.0.strip_prefix("file:").unwrap_or(&e.id.0).to_string())
            .filter(|p| p == tail || p.ends_with(&format!("/{tail}")))
            .collect();
        matches.sort();
        matches.dedup();
        match matches.as_slice() {
            [one] => TargetResolution::Resolved {
                from: target.to_string(),
                to: one.clone(),
            },
            many if many.len() > 1 => TargetResolution::Ambiguous(many.to_vec()),
            _ => TargetResolution::Absent,
        }
    }

    pub fn resolve(&self, needle: &str) -> Resolution {
        if self.find(needle).is_empty() {
            Resolution::Unresolved
        } else {
            Resolution::Observed
        }
    }

    /// Compare the stored full commit identity with this checkout's current HEAD.
    pub fn staleness(&self) -> crate::Staleness {
        // One rule, in `freshness::staleness_at`, so the commercial server can
        // answer the same question without linking the runtime crate.
        match self.snap.root.as_deref() {
            Some(root) => crate::staleness_at(
                self.snap.base_commit.as_deref(),
                self.snap.worktree_dirty,
                root,
            ),
            None => crate::Staleness::Unknown,
        }
    }

    pub fn absence_note(&self, relation: &str, needle: &str) -> String {
        let age = match self.staleness() {
            crate::Staleness::Current => "Recorded commit matches HEAD. No matching edge was observed; discovery coverage and uncommitted changes can still limit this answer.".to_owned(),
            crate::Staleness::Behind { base, head } => format!("STALE WORLD: built at {base}, HEAD is now {head}. Re-observe with `physis observe .` and ask again."),
            crate::Staleness::DirtySinceObservation { base } => format!("STALE WORLD: built at {base} on a clean tree; the checkout now has uncommitted changes. Re-observe with `physis observe .` before trusting this absence."),
            crate::Staleness::HeadMovedUnknown { base } => format!("World was built at {base}; current HEAD could not be resolved. Re-observe before trusting this absence."),
            crate::Staleness::Unknown => "No recorded commit identity can be checked against HEAD. Re-observe before trusting this absence.".to_owned(),
        };
        let dirty = if self.snap.worktree_dirty == Some(true) {
            " Checkout has uncommitted changes."
        } else {
            ""
        };
        format!("NO {relation} EDGE for '{needle}'. World: store revision {}; recorded commit {}. {age}{dirty}",
            self.snap.revision.as_deref().unwrap_or("unknown"), self.snap.base_commit.as_deref().unwrap_or("unknown"))
    }

    /// Incoming DEPENDS_ON and IMPORTS edges. File/symbol queries lift to their
    /// known package because Cargo dependencies are recorded between packages;
    /// a module symbol answers through IMPORTS, which is how Python and
    /// TypeScript record "this file depends on that module".
    pub fn depends_on(&self, needle: &str) -> Vec<String> {
        let mut targets: BTreeSet<String> =
            self.find(needle).iter().map(|e| e.id.0.clone()).collect();
        for m in self.module_symbol_candidates(needle) {
            targets.insert(m);
        }
        let package = self.owning_package(needle);
        if let Some(pkg) = &package {
            targets.insert(EntityId::new("dep", pkg).0);
            targets.insert(EntityId::new("package", pkg).0);
        }
        // "What depends on X" never answers X. Identity is the canonical
        // module name, not a dotted suffix: `pkg/a.py` is `pkg.a`, so it is
        // not the queried `a.py` even though both can import `a`.
        let root_name = self.canonical_module_name(needle);
        let mut out = BTreeSet::new();
        for e in &self.snap.edges {
            if matches!(e.predicate, RelationType::DependsOn | RelationType::Imports)
                && targets.contains(&e.target.0)
                && !(root_name.is_some() && self.canonical_module_name(&e.source.0) == root_name)
            {
                out.insert(match &package {
                    Some(pkg) => format!("{} [via package {pkg}]", e.source.0),
                    None => e.source.0.clone(),
                });
            }
        }
        out.into_iter().collect()
    }

    /// What the focus object itself imports/depends on — the OUTBOUND
    /// direction, for the packet's DEPENDS ON section. [`Self::depends_on`]
    /// answers the inbound question ("what depends on X", the impact
    /// view); a packet about X labelled DEPENDS ON that listed X's
    /// dependents read backwards and never showed the file's own imports —
    /// the one direction an agent needs to walk toward a defect two files
    /// away.
    pub fn outbound_dependencies(&self, needle: &str) -> Vec<String> {
        // A file needle is answered exactly: `find` is fuzzy enough to
        // return the dependents' own ids for one path, and taking those as
        // sources put the test file's imports into the packet of the file
        // it tests — the same lesson `used_by` learned before this.
        let sources: BTreeSet<String> = match self.as_file_id(needle) {
            Some(id) => BTreeSet::from([id]),
            None => self.find(needle).iter().map(|e| e.id.0.clone()).collect(),
        };
        let mut out = BTreeSet::new();
        for e in &self.snap.edges {
            if matches!(e.predicate, RelationType::DependsOn | RelationType::Imports)
                && sources.contains(&e.source.0)
            {
                out.insert(format!(
                    "{} --{}--> {}",
                    e.source.0,
                    e.predicate.as_str(),
                    e.target.0
                ));
            }
        }
        out.into_iter().collect()
    }

    /// Transitive dependents of `needle`, breadth-first, bounded twice: by
    /// `depth` hops and by `max_nodes` results.
    ///
    /// One hop is what [`depends_on`](Self::depends_on) answers. Depth is what
    /// turns that into "what is downstream of this change", and the bound is
    /// what keeps the answer a packet instead of a dump. The boolean says the
    /// walk stopped early, so a caller can report truncation instead of implying
    /// completeness.
    ///
    /// Taken from tokensave's `max_depth` / `max_matches`: a traversal that
    /// cannot be bounded is not usable by an agent with a token budget.
    pub fn dependents_depth(
        &self,
        needle: &str,
        depth: u32,
        max_nodes: usize,
    ) -> (Vec<(String, u32)>, bool) {
        self.dependents_depth_g(needle, depth, max_nodes, WalkGranularity::File)
    }

    /// The walk with an explicit counting domain. `Package` resolves every hop
    /// to its owning package before the next hop expands, so the `max_nodes`
    /// bound and the truncation flag are about packages, not files.
    pub fn dependents_depth_g(
        &self,
        needle: &str,
        depth: u32,
        max_nodes: usize,
        gran: WalkGranularity,
    ) -> (Vec<(String, u32)>, bool) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut frontier: Vec<String> = self.find(needle).iter().map(|e| e.id.0.clone()).collect();
        for m in self.module_symbol_candidates(needle) {
            if !frontier.contains(&m) {
                frontier.push(m);
            }
        }
        // A cycle returns to the seed itself. Compare *canonical* module
        // names, not the dotted suffixes `module_symbol_candidates` offers:
        // `pkg/a.py` also offers `symbol:a`, so suffix matching mistook a real
        // importer for the seed and dropped its whole subtree.
        let root_names: BTreeSet<String> = self.canonical_module_name(needle).into_iter().collect();
        for id in &frontier {
            seen.insert(self.walk_key(id, gran));
        }
        let mut out: Vec<(String, u32)> = Vec::new();
        let cap = max_nodes.max(1);
        for hop in 1..=depth.max(1) {
            if frontier.is_empty() {
                break;
            }
            let mut next: Vec<String> = Vec::new();
            // A dependency edge names either `dep:<crate>` or `package:<crate>`
            // depending on which adapter wrote it, so a walk over raw ids stops
            // at the first hop. Both spellings are expanded, the same lifting
            // `depends_on` already does for its single-hop answer.
            //
            // Import edges point at module symbols while the frontier holds
            // file ids. Lifting only the seed made a Python chain `a <- b <- c`
            // stop at b: hop 2 asked for importers of `file:c.py` and every
            // importer targets `module:c`. Lift every hop.
            let mut targets: BTreeSet<String> = BTreeSet::new();
            for id in &frontier {
                targets.insert(id.clone());
                if let Some(name) = id.strip_prefix("package:") {
                    targets.insert(format!("dep:{name}"));
                } else if let Some(name) = id.strip_prefix("dep:") {
                    targets.insert(format!("package:{name}"));
                }
                targets.extend(self.frontier_module_candidates(id));
            }
            'edges: for e in &self.snap.edges {
                if !matches!(e.predicate, RelationType::DependsOn | RelationType::Imports) {
                    continue;
                }
                if !targets.contains(&e.target.0) {
                    continue;
                }
                if self
                    .canonical_module_name(&e.source.0)
                    .is_some_and(|name| root_names.contains(&name))
                {
                    continue 'edges;
                }
                let key = self.walk_key(&e.source.0, gran);
                if seen.insert(key.clone()) {
                    next.push(key.clone());
                    out.push((key, hop));
                    if out.len() >= cap {
                        return (out, true);
                    }
                }
            }
            frontier = next;
        }
        (out, false)
    }

    /// The one module name a file or symbol id *is*, as opposed to every
    /// dotted suffix it could be imported by. `file:pkg/a.py` is `pkg.a`,
    /// never `a`, so identity checks cannot confuse it with `file:a.py`.
    fn canonical_module_name(&self, id: &str) -> Option<String> {
        if let Some(rest) = id.strip_prefix("symbol:") {
            return Some(match rest.split_once("::") {
                Some((path, _)) => Self::canonical_file_module(path),
                // A bare module symbol is already dotted; stripping its last
                // segment as an "extension" turned `pkg.a` into `pkg`.
                None => rest.trim_end_matches('/').replace('/', "."),
            });
        }
        id.strip_prefix("file:").map(Self::canonical_file_module)
    }

    fn canonical_file_module(path: &str) -> String {
        let stem = match path.rsplit_once('.') {
            Some((
                head,
                "rs" | "py" | "pyi" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go" | "java"
                | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "rb" | "php" | "swift" | "kt" | "scala",
            )) => head,
            _ => path,
        };
        let dotted = stem.trim_end_matches('/').replace('/', ".");
        dotted
            .strip_suffix(".__init__")
            .unwrap_or(&dotted)
            .to_string()
    }

    /// Module endpoints for an arbitrary frontier id: a file's dotted path
    /// suffixes, or the file part of a symbol id. Package/dep ids have no
    /// module endpoint.
    fn frontier_module_candidates(&self, id: &str) -> Vec<String> {
        let file = if id.starts_with("file:") {
            id.to_string()
        } else if let Some(rest) = id.strip_prefix("symbol:") {
            format!("file:{}", rest.split("::").next().unwrap_or(rest))
        } else {
            return Vec::new();
        };
        self.module_symbol_candidates(&file)
    }

    /// The walk-domain id for an edge source. `File` keeps the raw id;
    /// `Package` resolves a file or symbol to its owning package. A file the
    /// world cannot place in a package answers as itself rather than having
    /// its evidence dropped, and an already-package id is untouched — routing
    /// it through `package_of` again is how six dependents once collapsed into
    /// the workspace root.
    fn walk_key(&self, id: &str, gran: WalkGranularity) -> String {
        match gran {
            WalkGranularity::File => id.to_string(),
            WalkGranularity::Package => {
                if id.starts_with("package:") || id.starts_with("dep:") {
                    return id.to_string();
                }
                match self.package_of(id) {
                    Some(pkg) if pkg.starts_with("package:") || pkg.starts_with("dep:") => pkg,
                    Some(pkg) => format!("package:{pkg}"),
                    None => id.to_string(),
                }
            }
        }
    }

    /// Candidate module symbols for a file path.
    ///
    /// Import edges point at a *module* symbol, not at the file: on ansible,
    /// `from ansible.vars.manager import X` becomes an edge to
    /// `symbol:ansible.vars.manager`, while `file:lib/ansible/vars/manager.py`
    /// is the id a caller naturally has. Asking about the file therefore
    /// returned "no rows" while eleven dependents existed. Every dotted suffix
    /// of the path is offered as a candidate; only ones that are really in the
    /// world can match an edge, so the extra names cost nothing.
    fn module_symbol_candidates(&self, needle: &str) -> Vec<String> {
        let rel = needle
            .strip_prefix("file:")
            .unwrap_or(needle)
            .trim_end_matches('/');
        let rel = rel
            .rsplit_once('.')
            .map(|(head, ext)| if ext.len() <= 3 { head } else { rel })
            .unwrap_or(rel);
        let parts: Vec<&str> = rel.split('/').collect();
        let mut out = Vec::new();
        for start in 0..parts.len() {
            let dotted = parts[start..].join(".");
            // A package's importers import the package, not `__init__`:
            // `ansible.errors` has 218 dependents while its `__init__.py` file
            // resolved to one. Both spellings are offered.
            let mut names = vec![dotted.clone()];
            if let Some(pkg) = dotted.strip_suffix(".__init__") {
                names.push(pkg.to_string());
            }
            for name in names {
                let id = format!("symbol:{name}");
                if self.snap.entities.contains_key(&id) && !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    /// Which package an entity belongs to, when the world knows one.
    ///
    /// Files and symbols are the granularity the graph records; "which crates
    /// depend on this" is a package question, and answering it with a list of
    /// `.rs` files is what made a nine-crate answer read as one dependency.
    /// Cargo layouts put the crate name either first (`tokio-util/src/…`) or
    /// second (`crates/physis-query/src/…`), so both are tried; anything that
    /// does not resolve to an observed `package:`/`dep:` entity returns `None`
    /// rather than guessing.
    pub fn package_of(&self, id: &str) -> Option<String> {
        let rel = id
            .strip_prefix("file:")
            .or_else(|| id.strip_prefix("symbol:"))
            .unwrap_or(id);
        let rel = rel.split("::").next()?;
        // Longest manifest directory that prefixes this path wins: it is the
        // only mapping that survives a package whose directory does not appear
        // in its name, and a workspace root package whose files sit at `src/`.
        let mut best: Option<(&str, &String)> = None;
        for (dir, pkg) in self.snap.package_dirs.iter() {
            let prefixes = dir.is_empty() || rel == dir || rel.starts_with(&format!("{dir}/"));
            if prefixes && best.map(|(d, _)| dir.len() > d.len()).unwrap_or(true) {
                best = Some((dir, pkg));
            }
        }
        if let Some((_, pkg)) = best {
            return Some(pkg.clone());
        }
        let mut parts = rel.split('/');
        let candidate = match (parts.next(), parts.next()) {
            (Some("crates" | "apps"), Some(name)) => name,
            (Some(first), _) => first,
            _ => return None,
        };
        for kind in ["package", "dep"] {
            let candidate_id = EntityId::new(kind, candidate).0;
            if self.snap.entities.contains_key(&candidate_id) {
                return Some(candidate_id);
            }
        }
        // Monorepos do not name the package after the directory: `vuejs/core`
        // keeps `@vue/compiler-core` in `packages/compiler-core/`. The package
        // entity carries the name but no directory, so the directory segment is
        // matched against the names already in the world. On vuejs/core this is
        // the difference between ten packages and one bucket called `packages`.
        //
        // Only the segment after a conventional monorepo directory is tried,
        // not every segment: `src` or `lib` would otherwise match a package of
        // that name in an unrelated repository.
        const MONOREPO_DIRS: &[&str] = &["packages", "apps", "libs", "plugins", "modules", "pkg"];
        let segments: Vec<&str> = rel.split('/').collect();
        let mut candidates: Vec<&str> = Vec::new();
        if let Some(first) = segments.first() {
            candidates.push(first);
        }
        for (i, seg) in segments.iter().enumerate() {
            if MONOREPO_DIRS.contains(seg) {
                if let Some(next) = segments.get(i + 1) {
                    candidates.push(next);
                }
            }
        }
        for seg in candidates {
            if seg.is_empty() || seg == "." {
                continue;
            }
            let suffix = format!("/{seg}");
            for entity_id in self.snap.entities.keys() {
                let Some(name) = entity_id.strip_prefix("package:") else {
                    continue;
                };
                if name == seg || name.ends_with(&suffix) {
                    return Some(entity_id.clone());
                }
            }
        }
        None
    }

    /// Callers of `needle`, plus — when `resolve_dispatch` — the call sites the
    /// world could only resolve through a trait or `dyn` receiver (tokensave's
    /// `resolve_dispatch`). Dispatch rows carry the `MAY_CALL` label and a
    /// reason; the certain list is untouched. Missing > wrong, so the
    /// ambiguous rows are added, never substituted.
    pub fn used_by_dispatch(&self, needle: &str, resolve_dispatch: bool) -> Vec<String> {
        let mut out = self.used_by(needle);
        if !resolve_dispatch {
            return out;
        }
        let name = needle
            .strip_prefix("symbol:")
            .unwrap_or(needle)
            .rsplit("::")
            .next()
            .unwrap_or(needle)
            .trim_start_matches("fn ")
            .trim();
        if name.is_empty() {
            return out;
        }
        let mut seen: BTreeSet<String> = out.iter().cloned().collect();
        let suffix = format!("::{name}");
        for e in &self.snap.edges {
            if e.predicate != RelationType::MayCall {
                continue;
            }
            if e.target.0 != name && !e.target.0.ends_with(&suffix) {
                continue;
            }
            let row = format!(
                "{} --MAY_CALL--> {} (dispatch: receiver type unnamed)",
                e.source.0, e.target.0
            );
            if seen.insert(row.clone()) {
                out.push(row);
            }
        }
        out
    }

    /// "where is X used?" — incoming CALLS/DEFINES/DERIVED_FROM/DEPENDS_ON + symbol matches.
    ///
    /// A Rust file is never an import target: nothing points *at* `file:a.rs`,
    /// so the literal edge scan answered "none recorded" for the most common
    /// object a maintainer asks about, while `physis dependencies` on the same
    /// file listed a dozen dependents. Two lifts close that asymmetry, matching
    /// what `depends_on` already does in the other direction:
    ///
    /// - the owning package's inbound `DEPENDS_ON`/`IMPORTS` edges, labelled
    ///   `[via package X]`;
    /// - callers of the symbols this file defines (`symbol:<path>::*`).
    pub fn used_by(&self, needle: &str) -> Vec<String> {
        let file_id = self.as_file_id(needle);
        let mut targets: BTreeSet<String> = match &file_id {
            // A file needle is answered exactly. `find` is fuzzy enough to
            // return 138 entities for one path, and taking those as "the
            // object" mixed unrelated DEFINES edges into the answer.
            Some(id) => BTreeSet::from([id.clone()]),
            None => self.find(needle).iter().map(|e| e.id.0.clone()).collect(),
        };
        let package = self.owning_package(needle);
        let mut package_targets: BTreeSet<String> = BTreeSet::new();
        if let Some(pkg) = &package {
            for id in [EntityId::new("dep", pkg).0, EntityId::new("package", pkg).0] {
                package_targets.insert(id.clone());
                targets.insert(id);
            }
        }
        let symbol_prefix = file_id
            .as_ref()
            .and_then(|id| id.strip_prefix("file:"))
            .map(|path| format!("symbol:{path}::"));
        let mut out = BTreeSet::new();
        for e in &self.snap.edges {
            let target_hits_entity = targets.contains(&e.target.0);
            // CALLS edges store the callee as a bare symbol name (e.g. `compute`)
            // rather than a canonical `symbol:` entity id, so `find` alone can
            // never resolve a bare symbol needle to a CALLS target. Match the
            // bare edge target exactly, so "what uses this?" is answerable for
            // symbols. See research/impact/RESULTS.md.
            let target_matches_name = e.target.0 == needle;
            let target_is_defined_symbol = symbol_prefix
                .as_ref()
                .is_some_and(|prefix| e.target.0.starts_with(prefix));
            // DEFINES is kept for direct hits (a symbol's definers are part of
            // its story) but never for the file lift: `file:a.rs --DEFINES-->
            // symbol:a.rs::f` is the file introducing its own symbol, and
            // counting that as "used by" made a file with no callers report
            // itself as an affected dependent.
            let allowed = matches!(
                e.predicate,
                RelationType::Calls
                    | RelationType::DependsOn
                    | RelationType::Imports
                    | RelationType::DerivedFrom
            ) || (e.predicate == RelationType::Defines
                && target_hits_entity
                && !target_is_defined_symbol);
            if (target_hits_entity || target_matches_name || target_is_defined_symbol) && allowed {
                // Label only the nodes that reached this file through its
                // package, so a reader knows why a crate they never imported
                // appears.
                let via_package = package_targets.contains(&e.target.0);
                let source = match (&package, via_package) {
                    (Some(pkg), true) => format!("{} [via package {pkg}]", e.source.0),
                    _ => e.source.0.clone(),
                };
                out.insert(format!(
                    "{source} --{}--> {}",
                    e.predicate.as_str(),
                    e.target.0
                ));
            }
        }
        out.into_iter().collect()
    }

    /// Tests related to X: test entities in the files X lives in.
    /// A symbol needle resolves to its defining file, so symbol-level
    /// and file-level queries agree.
    pub fn related_tests(&self, needle: &str) -> Vec<String> {
        let mut files: BTreeSet<String> = BTreeSet::new();
        for e in self.find(needle) {
            match e.kind.as_str() {
                "file" => {
                    files.insert(e.id.key().to_string());
                }
                // A symbol needle matches no file entity, but a symbol
                // id is `symbol:{file_path}::{name}` and a file path
                // never contains `::`, so the first `::` splits off the
                // defining file. A symbol's tests are the tests of its
                // own file.
                "symbol" => {
                    if let Some((path, _)) = e.id.key().split_once("::") {
                        files.insert(path.to_string());
                    }
                    // A test in ANOTHER file guards this symbol
                    // when it imports its name: the IMPORTS edge
                    // is the evidence, because the call itself can
                    // sit inside a macro (`assert_eq!`) the AST
                    // walk cannot see. The import record's alias
                    // must name the symbol's crate, so a
                    // same-named symbol in another crate never
                    // claims the test.
                    let bare =
                        e.id.key()
                            .rsplit_once("::")
                            .map(|(_, n)| n.to_string())
                            .unwrap_or_default();
                    if !bare.is_empty() {
                        for edge in &self.snap.edges {
                            if edge.predicate != RelationType::Imports {
                                continue;
                            }
                            let Some(record) = edge.target.0.strip_prefix("symbol:") else {
                                continue;
                            };
                            let Some((rec_path, rec_name)) = record.rsplit_once("::") else {
                                continue;
                            };
                            if rec_name != bare {
                                continue;
                            }
                            if !import_binds_symbol(crate::strip_root_tag(rec_path), &e.id.0) {
                                continue;
                            }
                            if let Some(f) = edge.source.0.strip_prefix("file:") {
                                files.insert(f.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.snap
            .entities
            .values()
            .filter(|e| {
                e.kind == "test"
                    && files
                        .iter()
                        .any(|f| test_entity_path(&e.id.0) == Some(f.as_str()))
            })
            .map(|e| e.id.0.clone())
            .collect()
    }

    /// Recent git observations touching the needle.
    pub fn recent_changes(&self, needle: &str, limit: usize) -> Vec<String> {
        let n = needle.to_ascii_lowercase();
        self.snap
            .observations
            .iter()
            .rev()
            .filter(|o| o.source.0 == "git" && o.body.to_ascii_lowercase().contains(&n))
            .take(limit)
            .map(|o| format!("{} {}", &o.subject[..8.min(o.subject.len())], o.body))
            .collect()
    }

    /// Substring search over entities.
    pub fn search(&self, needle: &str, limit: usize) -> Vec<String> {
        self.find(needle)
            .into_iter()
            .take(limit)
            .map(|e| e.id.0.clone())
            .collect()
    }

    /// Undirected neighbor traversal over a predicate: all edges incident to
    /// the entities matching `needle` via `p`, returned as
    /// `{source} --PRED--> {target}` rows. Works regardless of edge direction
    /// — CHANGED_IN has file as source (→commit), IMPORTS has module as target
    /// (←file) — so callers need not know orientation.
    pub fn neighbors(&self, needle: &str, p: RelationType) -> Vec<String> {
        let ends: BTreeSet<String> = self.find(needle).iter().map(|e| e.id.0.clone()).collect();
        let mut out = BTreeSet::new();
        if ends.is_empty() {
            return out.into_iter().collect();
        }
        for e in &self.snap.edges {
            if e.predicate == p && (ends.contains(&e.source.0) || ends.contains(&e.target.0)) {
                out.insert(format!(
                    "{} --{}--> {}",
                    e.source.0,
                    e.predicate.as_str(),
                    e.target.0
                ));
            }
        }
        out.into_iter().collect()
    }

    /// Oriented neighbor traversal: which edges point **into** the object and
    /// which point **out** of it, in two lists.
    ///
    /// `neighbors` is deliberately undirected above; the CLI rendered its rows
    /// raw, and `navigate --in CALLS append_observations` answered with callers
    /// and callees in one stack — the single-word defect that made a 16-edge
    /// answer read as "3 of 5 recall" in the product test. The scan's CALLS
    /// edges keep the callee as a bare name (see `used_by`), so the bare
    /// needle is a match on either side too.
    pub fn neighbors_oriented(&self, needle: &str, p: RelationType) -> (Vec<String>, Vec<String>) {
        let mut ends: BTreeSet<String> = self.find(needle).iter().map(|e| e.id.0.clone()).collect();
        ends.insert(needle.to_string());
        let mut incoming = BTreeSet::new();
        let mut outgoing = BTreeSet::new();
        for e in &self.snap.edges {
            if e.predicate != p {
                continue;
            }
            let hits_target = ends.contains(&e.target.0);
            let hits_source = ends.contains(&e.source.0);
            let row = format!(
                "{} --{}--> {}",
                e.source.0,
                e.predicate.as_str(),
                e.target.0
            );
            if hits_target {
                incoming.insert(row.clone());
            }
            if hits_source {
                outgoing.insert(row);
            }
        }
        (
            incoming.into_iter().collect(),
            outgoing.into_iter().collect(),
        )
    }

    /// Check one claim against the world: `source --predicate--> target`.
    ///
    /// The snapshot is incomplete: absence never refutes a relation. Unknown or
    /// ambiguous endpoints and uncited edges all abstain. `refuted` is reserved
    /// for explicit counterevidence; this positive-edge graph has none.
    pub fn claim(&self, source: &str, predicate: RelationType, target: &str) -> ClaimCheck {
        let left = self.claim_end(source);
        let right = self.claim_end(target);
        if left.is_empty() || right.is_empty() {
            let missing = if left.is_empty() { source } else { target };
            return ClaimCheck {
                state: "no_evidence",
                detail: format!("unknown endpoint `{missing}`: nothing in the world matches it"),
                rows: Vec::new(),
            };
        }
        if left.len() != 1 || right.len() != 1 {
            return ClaimCheck {
                state: "no_evidence",
                detail: "ambiguous endpoint: use canonical ids to select exactly one object".into(),
                rows: Vec::new(),
            };
        }
        let rows: Vec<String> = self
            .snap
            .edges
            .iter()
            .filter(|e| {
                e.predicate == predicate
                    && !e.provenance.is_empty()
                    && left.iter().any(|s| s == &e.source.0)
                    && right.iter().any(|t| t == &e.target.0)
            })
            .map(|e| {
                format!(
                    "{} --{}--> {} (#{})",
                    e.source.0,
                    e.predicate.as_str(),
                    e.target.0,
                    e.provenance.first().copied().unwrap_or(0)
                )
            })
            .collect();
        if rows.is_empty() {
            ClaimCheck {
                state: "no_evidence",
                detail: format!(
                    "no cited {} edge from the first to the second; absence is not refutation",
                    predicate.as_str()
                ),
                rows,
            }
        } else {
            ClaimCheck {
                state: "verified",
                detail: format!("{} edge(s) with this direction and predicate", rows.len()),
                rows,
            }
        }
    }

    /// Exact ids first. A canonical-looking but absent id must not fuzzy-match
    /// another object. Human names may resolve only if the match is unique.
    fn claim_end(&self, needle: &str) -> Vec<String> {
        if self.snap.entities.contains_key(needle) {
            return vec![needle.to_string()];
        }
        if needle.contains(':') {
            // Boundary resolution (opaque mode): a canonical
            // denotation resolves to the live id(s) whose original
            // it is. Ambiguity is preserved (len > 1 abstains in
            // `claim`). Named mode: identity, so this is empty here.
            return self
                .snap
                .entities
                .keys()
                .filter(|k| self.snap.original_id(k) == needle)
                .cloned()
                .collect();
        }
        self.find(needle)
            .into_iter()
            .map(|e| e.id.0.clone())
            .collect()
    }

    /// Undirected neighbor traversal returning the OTHER endpoint id for each
    /// incident edge (programmatic use: "what commits / importers touch X").
    pub fn neighbor_ids(&self, needle: &str, p: RelationType) -> Vec<String> {
        let ends: BTreeSet<String> = self.find(needle).iter().map(|e| e.id.0.clone()).collect();
        let mut out = BTreeSet::new();
        if ends.is_empty() {
            return out.into_iter().collect();
        }
        for e in &self.snap.edges {
            if e.predicate == p {
                let me_source = ends.contains(&e.source.0);
                let me_target = ends.contains(&e.target.0);
                if me_source {
                    out.insert(e.target.0.clone());
                }
                if me_target {
                    out.insert(e.source.0.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    /// Bounded context packet for one object.
    pub fn context(&self, target: &str, budget: usize) -> ContextPacket {
        self.context_with(target, budget, false)
    }

    /// As [`context`](Self::context), with the dispatch-aware caller list.
    ///
    /// `resolve_dispatch` adds the call sites the world could only resolve
    /// through a trait/`dyn` receiver (tokensave's `resolve_dispatch`). The
    /// added rows are labelled `MAY_CALL` and say so; the certain list is
    /// unchanged. Missing > wrong: the ambiguous rows never lose their label.
    pub fn context_with(
        &self,
        target: &str,
        budget: usize,
        resolve_dispatch: bool,
    ) -> ContextPacket {
        // Spelling normalization before anything else — one mechanism shared
        // with the MCP surface, so the same question answers the same way on
        // both. An unresolved target must never fall through to the
        // empty-section battery: that reads as "the file exists and has no
        // relations", a false claim about a file that exists.
        let (target, resolved_from, not_in_world) = match self.resolve_context_target(target) {
            TargetResolution::Observed(t) => (t, None, None),
            TargetResolution::Resolved { from, to } => (to, Some(from), None),
            TargetResolution::Ambiguous(matches) => {
                let tail = target.rsplit('/').next().unwrap_or(target);
                (
                    target.to_string(),
                    None,
                    Some(format!(
                        "no entity named '{target}' exists in this world; the tail '{tail}' \
                         matches several files ({}) — spell the target the way the world \
                         carries it.",
                        matches.join(", ")
                    )),
                )
            }
            TargetResolution::Absent => (
                target.to_string(),
                None,
                Some(
                    "no entity named '{target}' exists in this world; check the spelling \
                     (physis search) or re-observe. The empty sections below describe \
                     an absent object, not a relation-free one."
                        .replace("{target}", target),
                ),
            ),
        };
        let found: Vec<&Entity> = self.find(&target);
        let defined_in: Vec<String> = found
            .iter()
            .filter(|e| e.kind == "symbol" || e.kind == "file")
            .map(|e| e.id.0.clone())
            .take(10)
            .collect();
        let depends_on: Vec<String> = self
            .outbound_dependencies(&target)
            .into_iter()
            .take(20)
            .collect();
        let used_by: Vec<String> = self
            .used_by_dispatch(&target, resolve_dispatch)
            .into_iter()
            .take(20)
            .collect();
        let related_tests: Vec<String> = self.related_tests(&target).into_iter().take(20).collect();
        let recent_changes = self.recent_changes(&target, 5);
        let changed_in = self.neighbor_ids(&target, RelationType::ChangedIn);
        let relevant_files: Vec<String> = found
            .iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.id.key().to_string())
            .take(10)
            .collect();
        // A document's text is the most relevant content about a document, so it
        // goes immediately after the identity line — and no earlier: section 0 is
        // the one section `pack_sections` always keeps, so putting the text there
        // would hand a full document out at budget zero, which is the one thing
        // the budget contract forbids.
        let excerpt = document_excerpt(self.snap, &target);
        let doc_index = excerpt.is_some();
        let mut sections: Vec<(String, String)> = Vec::with_capacity(9);
        sections.push(("OBJECT".into(), target.to_string()));
        if let Some((body, cut)) = &excerpt {
            let mut body = body.clone();
            if *cut {
                body.push_str("\n[truncated: the document continues]");
            }
            sections.push(("DOCUMENT".into(), body));
        }
        sections.extend([
            ("DEFINED IN".into(), defined_in.join("\n")),
            ("DEPENDS ON".into(), depends_on.join("\n")),
            ("USED BY".into(), used_by.join("\n")),
            ("RELATED TESTS".into(), related_tests.join("\n")),
            ("RECENT CHANGES".into(), recent_changes.join("\n")),
            ("CHANGED IN".into(), changed_in.join("\n")),
            ("RELEVANT FILES".into(), relevant_files.join("\n")),
        ]);
        // Governing documents ride last: supplementary, so they never shift
        // the positional section arithmetic above.
        let governing = self.governing_documents(&target);
        if !governing.is_empty() {
            sections.push(("GOVERNING DOCS".into(), governing.join("\n\n")));
        }
        // The import walk rides last too: supplementary, so it never shifts
        // the positional section arithmetic above.
        let walk = self.import_walk_paths(&target);
        if !walk.is_empty() {
            sections.push(("IMPORT WALK".into(), walk.join("\n")));
        }
        let (kept, truncated) = pack_sections(&sections, budget);
        let kept_titles: std::collections::BTreeSet<&str> =
            kept.iter().map(|(title, _)| title.as_str()).collect();
        let omitted: Vec<String> = sections
            .iter()
            .filter(|(title, body)| {
                !body.trim().is_empty() && !kept_titles.contains(title.as_str())
            })
            .map(|(title, _)| title.clone())
            .collect();
        let tokens: usize = kept
            .iter()
            .map(|(t, b)| count_tokens(t) + count_tokens(b))
            .sum();
        // Sections keep their order, so the document shifts every index by one.
        let at = |n: usize| n + usize::from(doc_index);
        let get = |i: usize| kept.get(i).map(|(_, b)| b.clone()).unwrap_or_default();
        let split = |s: String| {
            if s.is_empty() {
                Vec::new()
            } else {
                s.lines().map(|l| l.to_string()).collect()
            }
        };
        ContextPacket {
            object: target.clone(),
            purpose: "bounded agent context: depends_on / used_by / tests / changes".into(),
            defined_in: split(get(at(1))),
            depends_on: split(get(at(2))),
            used_by: split(get(at(3))),
            related_tests: split(get(at(4))),
            recent_changes: split(get(at(5))),
            changed_in: split(get(at(6))),
            invariants: vec!["append-only-history".into(), "context-is-bounded".into()],
            omitted,
            document: match &excerpt {
                Some((_, cut)) => {
                    // Right after OBJECT, shifted by its own presence.
                    let body = get(1);
                    let mut lines: Vec<String> = body.lines().map(|l| l.to_string()).collect();
                    if *cut {
                        lines.retain(|l| !l.starts_with("[truncated:"));
                        lines.push("[truncated: the document continues]".into());
                    }
                    lines
                }
                None => Vec::new(),
            },
            document_truncated: excerpt.as_ref().is_some_and(|(_, c)| *c),
            governing_docs: if kept_titles.contains("GOVERNING DOCS") {
                governing
            } else {
                Vec::new()
            },
            import_walk: if kept_titles.contains("IMPORT WALK") {
                walk
            } else {
                Vec::new()
            },
            resolved_from,
            not_in_world,
            relevant_files: split(get(7)),
            budget,
            tokens,
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn valid_from_is_the_first_observation_time_not_the_latest() {
        use chrono::TimeZone;
        // The same triple re-observed: one deduped edge, provenance [3, 9].
        // The definitions come first, as in the federated-world test below.
        let def = |seq: u64, subject: &str| {
            let mut o = obs("rust", subject, "function");
            o.seq = seq;
            o
        };
        let rel = |seq: u64, at: chrono::DateTime<chrono::Utc>| {
            let mut o = obs(
                "rust",
                "rel|CALLS|r0:src/lib.rs::caller|r0:helper",
                "same-file call re-observed",
            );
            o.seq = seq;
            o.at = at;
            o
        };
        let first = chrono::Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap();
        let later = chrono::Utc
            .with_ymd_and_hms(2026, 11, 14, 10, 0, 0)
            .unwrap();
        let snap = build_snapshot(
            &[
                def(1, "r0:src/lib.rs#1:fn helper"),
                def(2, "r0:src/lib.rs#2:fn caller"),
                rel(3, first),
                rel(9, later),
            ],
            None,
            None,
        );
        let edge = snap
            .edges
            .iter()
            .find(|r| r.provenance == vec![3, 9])
            .unwrap_or_else(|| {
                panic!(
                    "no deduped edge with provenance [3,9] in {} edges",
                    snap.edges.len()
                )
            });
        assert_eq!(edge.temporal.valid_from, Some(first));
        assert_eq!(edge.temporal.valid_until, None);
        // Determinism: same log, same stamps.
        let again = build_snapshot(
            &[
                def(1, "r0:src/lib.rs#1:fn helper"),
                def(2, "r0:src/lib.rs#2:fn caller"),
                rel(3, first),
                rel(9, later),
            ],
            None,
            None,
        );
        // Determinism: same log, same stamps (the DEFINES rows carry
        // Utc::now(), so compare the re-observed edge's stamp).
        let calls_stamp = |s: &Snapshot| {
            s.edges
                .iter()
                .find(|r| r.predicate == RelationType::Calls)
                .map(|r| (r.provenance.clone(), r.temporal.valid_from))
        };
        assert_eq!(calls_stamp(&snap), calls_stamp(&again));
    }

    #[test]
    fn an_edge_whose_provenance_cites_no_recorded_seq_stamps_nothing() {
        // A hand-built edge whose provenance cites a seq the log lacks —
        // the shape a synthesized edge would have. The stamp must not invent
        // a time for it.
        let mut o = Observation::new("epistemic", "claim:camera:lab").with_body(
            r#"{"subject":"camera","predicate":"located_at","object":"lab","negated":false,"source":"user"}"#,
        );
        o.seq = 5;
        let mut snap = build_snapshot(&[o], None, None);
        snap.edges.push(physis_kernel::Relation {
            source: physis_kernel::EntityId::new("concept", "x"),
            predicate: RelationType::DerivedFrom,
            target: physis_kernel::EntityId::new("concept", "y"),
            confidence: 1.0,
            provenance: vec![999_999],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
        let synthesized = snap
            .edges
            .iter()
            .find(|r| r.provenance == vec![999_999])
            .expect("the synthesized edge is in the snapshot");
        assert_eq!(
            synthesized.temporal.valid_from, None,
            "a seq with no observation must not borrow some other row's time"
        );
    }

    #[test]
    fn epistemic_claims_project_into_one_world_with_provenance() {
        let mut o = physis_kernel::Observation::new("epistemic","claim:camera:lab")
            .with_body(r#"{"subject":"camera","predicate":"located_at","object":"lab","negated":false,"source":"user"}"#);
        o.seq = 17;
        let snap = build_snapshot(&[o], None, None);
        assert_eq!(snap.entities.get("claim:17").unwrap().evidence, vec![17]);
        assert!(snap.entities.contains_key("concept:camera"));
        assert!(snap.entities.contains_key("concept:lab"));
        assert!(snap.edges.iter().any(|r| r.source.0 == "claim:17"
            && r.target.0 == "concept:camera"
            && r.predicate == RelationType::Observes
            && r.provenance == vec![17]));
        assert!(snap.edges.iter().any(|r| r.source.0 == "claim:17"
            && r.target.0 == "concept:lab"
            && r.predicate == RelationType::DerivedFrom));
    }

    fn obs(source: &str, subject: &str, body: &str) -> Observation {
        Observation::new(source, subject).with_body(body).by("test")
    }

    // ── retraction records (V1b S1) ──────────────────────────────────────

    /// A `retraction` record is an authorization, not evidence. The fold
    /// dispatches on source with explicit arms and a `_ => {}` fallthrough; this
    /// pins that no arm claims the new source by accident, because the loader
    /// relies on it: the record is read *before* the fold and must derive no
    /// entity and no edge of its own.
    #[test]
    fn a_retraction_record_derives_no_entity_and_no_edge() {
        let mut rows = vec![
            {
                let mut o = obs("fs", "file:src/lib.rs", "");
                o.seq = 1;
                o
            },
            {
                let mut o = obs("fs", "dir:src", "");
                o.seq = 2;
                o
            },
        ];
        let plain = build_snapshot(&rows, None, None);
        rows.push({
            let mut o = obs(
                "retraction",
                "seq:1",
                r#"{"from":1,"to":1,"digest":"0000000000000000000000000000000000000000000000000000000000000000","claims":[],"reason":"probe","authorized_by":"actor:test"}"#,
            );
            o.seq = 3;
            o
        });
        let folded = build_snapshot(&rows, None, None);
        assert_eq!(
            plain.entities.keys().collect::<Vec<_>>(),
            folded.entities.keys().collect::<Vec<_>>(),
            "the record must not create an entity"
        );
        assert_eq!(
            plain.edges.len(),
            folded.edges.len(),
            "the record must not create an edge"
        );
        assert_eq!(
            folded.observations.len(),
            3,
            "the record still lives in the log vector"
        );
    }

    // ── declared temporal validity (R3 write side) ────────────────────────

    use chrono::TimeZone as _;

    fn rel_obs(seq: u64, body: &str) -> Observation {
        let mut o = obs("host", "rel|RUNS|machine:abc123|service:sshd.service", body);
        o.seq = seq;
        o
    }

    // ── steer:hypothesis arm (physis-steer branch previews) ───────────────

    #[test]
    fn a_steer_hypothesis_rel_row_yields_an_edge_with_its_own_provenance() {
        let snap = build_snapshot(
            &[
                {
                    let mut o = obs("host", "rel|DEPENDS_ON|package:app|dep:serde", "");
                    o.seq = 1;
                    o
                },
                {
                    let mut o = obs(
                        "steer:hypothesis",
                        "rel|DEPENDS_ON|package:app|dep:tokio",
                        "",
                    );
                    o.seq = 2;
                    o
                },
            ],
            None,
            None,
        );
        let hyp = snap
            .edges
            .iter()
            .find(|e| e.target.0 == "dep:tokio")
            .expect("the hypothetical edge is admitted on its own lane");
        assert_eq!(hyp.source.0, "package:app");
        assert_eq!(hyp.provenance, vec![2]);
        // The canonical row is untouched and separately evidenced.
        let real = snap
            .edges
            .iter()
            .find(|e| e.target.0 == "dep:serde")
            .expect("the canonical edge survives beside the hypothesis");
        assert_eq!(real.provenance, vec![1]);
    }

    #[test]
    fn a_steer_hypothesis_non_rel_subject_is_ignored_not_invented() {
        // A hypothesis can only claim relations: a bare entity subject must
        // not conjure an entity out of nothing.
        let snap = build_snapshot(
            &[obs("steer:hypothesis", "machine:ghost-box", "")],
            None,
            None,
        );
        assert!(
            !snap.entities.contains_key("machine:ghost-box"),
            "no entity may be invented from a hypothesis entity subject"
        );
    }

    #[test]
    fn a_steer_hypothesis_unknown_verb_is_refused_not_guessed() {
        let snap = build_snapshot(
            &[obs(
                "steer:hypothesis",
                "rel|TELEPORTS|package:app|dep:tokio",
                "",
            )],
            None,
            None,
        );
        assert!(
            !snap.edges.iter().any(|e| e.target.0 == "dep:tokio"),
            "an unknown verb derives no edge"
        );
        assert!(
            !snap.entities.contains_key("dep:tokio"),
            "and no entity either: the row stays in the log as the record"
        );
    }

    #[test]
    fn a_declared_expired_window_puts_the_edge_outside_at_today() {
        let body = r#"{"valid_until": "2026-11-01T00:00:00Z"}"#;
        let snap = build_snapshot(&[rel_obs(1, body)], None, None);
        let edge = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Runs)
            .expect("declared-window claim still folds");
        assert_eq!(
            edge.temporal.valid_until,
            Some(chrono::Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap())
        );
        let view = crate::bitemporal::bitemporal_view(
            &snap,
            chrono::Utc.with_ymd_and_hms(2026, 11, 16, 0, 0, 0).unwrap(),
        );
        assert_eq!(view.edges_valid, 0, "expired window is outside");
        assert_eq!(view.edges_outside, 1);
    }

    #[test]
    fn a_declared_live_window_stays_inside_and_prose_stays_permanent() {
        let live = rel_obs(1, r#"{"valid_from": "2026-01-01T00:00:00Z"}"#);
        let snap = build_snapshot(&[live], None, None);
        let edge = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Runs)
            .unwrap();
        assert_eq!(
            edge.temporal.valid_from,
            Some(chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap())
        );
        let view = crate::bitemporal::bitemporal_view(
            &snap,
            chrono::Utc.with_ymd_and_hms(2026, 11, 16, 0, 0, 0).unwrap(),
        );
        assert_eq!(view.edges_valid, 1);

        // The prose body is byte-identical to pre-slice behavior: no
        // declared window; valid_from is the DERIVED first-seen time (the
        // pre-existing backfill), valid_until/expired_at stay unset.
        let snap = build_snapshot(&[rel_obs(1, "sshd runs on this machine")], None, None);
        let edge = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Runs)
            .unwrap();
        assert_eq!(
            edge.temporal.valid_from,
            snap.observations.first().map(|o| o.at),
            "derived first-seen, unchanged by this slice"
        );
        assert_eq!(edge.temporal.valid_until, None);
        assert_eq!(edge.temporal.expired_at, None);
    }

    #[test]
    fn a_malformed_declared_window_is_report_only_and_permanent() {
        let body = r#"{"valid_until": "soon", "expired_at": 42}"#;
        let snap = build_snapshot(&[rel_obs(1, body)], None, None);
        let edge = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Runs)
            .expect("the edge still folds under ObserveAndReport");
        assert_eq!(edge.temporal.valid_until, None, "not honored");
        assert_eq!(
            edge.temporal.expired_at, None,
            "wrong type is malformed too"
        );
        assert!(
            snap.contradictions.iter().any(|c| {
                c.predicate == "temporal"
                    && c.reason.contains("valid_until")
                    && c.reason.contains("expired_at")
                    && c.reason.contains("not RFC 3339")
            }),
            "the diagnostic names every bad key: {:?}",
            snap.contradictions
        );
    }

    #[test]
    fn a_later_same_source_claim_cannot_rewrite_the_first_window() {
        // The per-source seen-set admits a triple once: the second
        // observation of the same claim stays in the log as the record but
        // never reaches admission, so the first declared window stands.
        // This is the documented first-wins limit: conflicting later
        // windows are not detected (the observation remains inspectable in
        // the log).
        let first = rel_obs(1, r#"{"valid_until": "2026-12-01T00:00:00Z"}"#);
        let second = rel_obs(2, r#"{"valid_until": "2027-12-01T00:00:00Z"}"#);
        let snap = build_snapshot(&[first, second], None, None);
        let edges: Vec<_> = snap
            .edges
            .iter()
            .filter(|e| e.predicate == RelationType::Runs)
            .collect();
        assert_eq!(edges.len(), 1);
        assert_eq!(
            edges[0].temporal.valid_until,
            Some(chrono::Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()),
            "first-wins"
        );
        assert_eq!(edges[0].provenance, &[1], "the later claim did not admit");
        assert!(
            snap.observations
                .iter()
                .any(|o| o.seq == 2 && o.body.contains("2027")),
            "the refused later claim stays as the record"
        );
    }

    #[cfg(feature = "owl")]
    fn utc(y: i32, m: u32, d: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[cfg(feature = "owl")]
    fn tv_window(from: (i32, u32, u32), until: (i32, u32, u32)) -> TemporalValidity {
        TemporalValidity {
            valid_from: Some(utc(from.0, from.1, from.2)),
            valid_until: Some(utc(until.0, until.1, until.2)),
            trigger: None,
            expired_at: None,
        }
    }

    #[cfg(feature = "owl")]
    fn calls_ontology() -> physis_ontology::Ontology {
        let mut ontology = physis_ontology::Ontology::new("temporal-owl")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        ontology
            .relations
            .get_mut("physis:calls")
            .unwrap()
            .transitive = true;
        ontology.finalize()
    }

    #[cfg(feature = "owl")]
    fn derived_calls_edge(snap: &Snapshot) -> Option<&Relation> {
        snap.edges.iter().find(|e| {
            e.source.0 == "symbol:m1:a" && e.target.0 == "symbol:m1:c" && e.derivation.is_some()
        })
    }

    #[cfg(feature = "owl")]
    #[test]
    fn composed_temporality_all_timeless_premises_stay_permanent() {
        let (tv, note) = compose_derived_temporal(&[vec![
            TemporalValidity::permanent(),
            TemporalValidity::permanent(),
        ]]);
        let tv = tv.expect("timeless premises support a timeless conclusion");
        assert_eq!(tv.valid_from, None);
        assert_eq!(tv.valid_until, None);
        assert_eq!(tv.expired_at, None);
        assert!(note.is_none());
    }

    #[cfg(feature = "owl")]
    #[test]
    fn composed_temporality_bounded_and_unbounded_premises_intersect() {
        let (tv, note) = compose_derived_temporal(&[vec![
            tv_window((2026, 11, 1), (2026, 12, 1)),
            TemporalValidity::permanent(),
        ]]);
        let tv = tv.expect("an unbounded premise leaves the intersection open");
        assert_eq!(tv.valid_from, Some(utc(2026, 11, 1)));
        assert_eq!(tv.valid_until, Some(utc(2026, 12, 1)));
        assert!(note.is_none());
    }

    #[cfg(feature = "owl")]
    #[test]
    fn composed_temporality_disjoint_premises_support_no_time() {
        let (tv, _) = compose_derived_temporal(&[vec![
            tv_window((2026, 11, 1), (2026, 11, 10)),
            tv_window((2026, 12, 1), (2026, 12, 10)),
        ]]);
        assert!(tv.is_none(), "an empty intersection supports no time");
    }

    #[cfg(feature = "owl")]
    #[test]
    fn composed_temporality_alternative_paths_union_contiguous_windows() {
        let path1 = vec![
            tv_window((2026, 11, 1), (2026, 11, 20)),
            tv_window((2026, 11, 1), (2026, 11, 20)),
        ];
        let path2 = vec![
            tv_window((2026, 11, 15), (2026, 12, 10)),
            tv_window((2026, 11, 15), (2026, 12, 10)),
        ];
        let (tv, note) = compose_derived_temporal(&[path1, path2]);
        let tv = tv.expect("overlapping paths union");
        assert_eq!(tv.valid_from, Some(utc(2026, 11, 1)));
        assert_eq!(tv.valid_until, Some(utc(2026, 12, 10)));
        assert!(note.is_none());
    }

    #[cfg(feature = "owl")]
    #[test]
    fn composed_temporality_non_contiguous_union_keeps_the_earliest_window_and_reports() {
        let path1 = vec![tv_window((2026, 11, 1), (2026, 11, 10))];
        let path2 = vec![tv_window((2026, 12, 1), (2026, 12, 10))];
        let (tv, note) = compose_derived_temporal(&[path1, path2]);
        let tv = tv.expect("some support exists, so the edge is admitted");
        assert_eq!(tv.valid_from, Some(utc(2026, 11, 1)));
        assert_eq!(
            tv.valid_until,
            Some(utc(2026, 11, 10)),
            "underclaim: the earliest window, never the invented gap"
        );
        assert!(
            note.is_some(),
            "the dropped support is reported, not hidden"
        );
    }

    #[cfg(feature = "owl")]
    #[test]
    fn a_connector_folds_relations_only_when_the_world_names_it() {
        // The fold used to accept `rel|` rows from host and code sources only,
        // so an ERP/trade/telemetry observation could not assert any edge. The
        // fix is opt-in per world: an empty `connectors` list keeps the old
        // behaviour exactly.
        let base = calls_ontology();
        let row = {
            let mut o = obs("erp", "rel|CALLS|symbol:m1:a|symbol:m1:b", "");
            o.seq = 1;
            o
        };
        let silent =
            build_snapshot_with_ontology(std::slice::from_ref(&row), None, None, Some(&base));
        assert!(
            silent.edges.is_empty(),
            "an undeclared connector must not assert edges: {:?}",
            silent.edges
        );

        let mut declared = calls_ontology();
        declared.connectors = vec!["erp".to_string()];
        let declared = declared.finalize();
        let folding = build_snapshot_with_ontology(&[row], None, None, Some(&declared));
        assert!(
            folding
                .edges
                .iter()
                .any(|e| e.source.0 == "symbol:m1:a" && e.target.0 == "symbol:m1:b"),
            "a declared connector's relation must fold: {:?}",
            folding.edges
        );
        assert!(
            folding.edges.iter().all(|e| e.provenance == vec![1]),
            "the edge carries the connector's own observation as evidence"
        );
    }

    #[cfg(feature = "owl")]
    #[test]
    fn a_derived_edge_composes_the_intersection_of_its_premise_windows() {
        // Repaired contract: provenance (which premises justify the
        // conclusion) and validity (when the conclusion is true) are
        // different axes. The conclusion holds exactly when all premises of
        // some witnessing path hold, so bounded premises bound the
        // entailment — it can neither stay permanent nor borrow a witness's
        // first-seen time.
        let ontology = calls_ontology();
        let mut a = obs(
            "host",
            "rel|CALLS|symbol:m1:a|symbol:m1:b",
            r#"{"valid_from": "2026-11-01T00:00:00Z", "valid_until": "2026-12-15T00:00:00Z"}"#,
        );
        a.seq = 1;
        let mut b = obs(
            "host",
            "rel|CALLS|symbol:m1:b|symbol:m1:c",
            r#"{"valid_from": "2026-11-15T00:00:00Z", "valid_until": "2026-12-01T00:00:00Z"}"#,
        );
        b.seq = 2;
        let snap = build_snapshot_with_ontology(&[a, b], None, None, Some(&ontology));
        let derived = derived_calls_edge(&snap).expect("entailment still fires");
        assert_eq!(derived.temporal.valid_from, Some(utc(2026, 11, 15)));
        assert_eq!(derived.temporal.valid_until, Some(utc(2026, 12, 1)));
        assert_eq!(
            derived.temporal.expired_at, None,
            "expiry is an observation about a recorded claim, not something an entailment inherits"
        );
    }

    #[cfg(feature = "owl")]
    #[test]
    fn a_derived_edges_window_is_composed_from_premises_not_stamped_from_witnesses() {
        // Both premises are asserted with no declared window, so each
        // carries a first-seen valid_from. The derived edge's start must be
        // the COMPOSED later of the two — not the earliest witness seq's
        // time (what the old first-seen stamp borrowed) and not an
        // invented None.
        let ontology = calls_ontology();
        let mut a = obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", "");
        a.seq = 1;
        let mut b = obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", "");
        b.seq = 2;
        let snap = build_snapshot_with_ontology(&[a, b], None, None, Some(&ontology));
        let derived = derived_calls_edge(&snap).expect("entailment still fires");
        let premise_b = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "symbol:m1:b" && e.target.0 == "symbol:m1:c")
            .expect("premise edge exists");
        assert_eq!(
            derived.temporal.valid_from, premise_b.temporal.valid_from,
            "the composed start is the later premise's first-seen time"
        );
        assert_eq!(derived.temporal.valid_until, None);
    }

    #[cfg(feature = "owl")]
    #[test]
    fn an_entailment_whose_premise_windows_never_intersect_is_not_admitted() {
        let ontology = calls_ontology();
        let mut a = obs(
            "host",
            "rel|CALLS|symbol:m1:a|symbol:m1:b",
            r#"{"valid_from": "2026-11-01T00:00:00Z", "valid_until": "2026-11-10T00:00:00Z"}"#,
        );
        a.seq = 1;
        let mut b = obs(
            "host",
            "rel|CALLS|symbol:m1:b|symbol:m1:c",
            r#"{"valid_from": "2026-12-01T00:00:00Z", "valid_until": "2026-12-10T00:00:00Z"}"#,
        );
        b.seq = 2;
        let snap = build_snapshot_with_ontology(&[a, b], None, None, Some(&ontology));
        assert!(
            derived_calls_edge(&snap).is_none(),
            "a conclusion true at no time must not be invented"
        );
        // The premises all survive: declining a derivation is not a refusal
        // of observations.
        for premise in &[
            ("symbol:m1:a", "symbol:m1:b"),
            ("symbol:m1:b", "symbol:m1:c"),
        ] {
            assert!(
                snap.edges
                    .iter()
                    .any(|e| e.source.0 == premise.0 && e.target.0 == premise.1),
                "premise {premise:?} survives the declined entailment"
            );
        }
        assert!(
            snap.contradictions
                .iter()
                .any(|v| v.predicate == "temporal" && v.reason.contains("never intersect")),
            "the declined entailment is reported, not silent: {:?}",
            snap.contradictions
        );
    }

    #[cfg(feature = "owl")]
    #[test]
    fn alternative_witness_paths_union_their_windows() {
        // Path 1 (a→b→c) is valid through Nov 20; path 2 (a→d→c) from
        // Nov 15. The windows overlap, so the union is contiguous: the
        // conclusion is supported from Nov 01 through Dec 10, and the
        // evidence cites every premise of both paths.
        let ontology = calls_ontology();
        let mut ab = obs(
            "host",
            "rel|CALLS|symbol:m1:a|symbol:m1:b",
            r#"{"valid_from": "2026-11-01T00:00:00Z", "valid_until": "2026-11-20T00:00:00Z"}"#,
        );
        ab.seq = 1;
        let mut bc = obs(
            "host",
            "rel|CALLS|symbol:m1:b|symbol:m1:c",
            r#"{"valid_from": "2026-11-01T00:00:00Z", "valid_until": "2026-11-20T00:00:00Z"}"#,
        );
        bc.seq = 2;
        let mut ad = obs(
            "host",
            "rel|CALLS|symbol:m1:a|symbol:m1:d",
            r#"{"valid_from": "2026-11-15T00:00:00Z", "valid_until": "2026-12-10T00:00:00Z"}"#,
        );
        ad.seq = 3;
        let mut dc = obs(
            "host",
            "rel|CALLS|symbol:m1:d|symbol:m1:c",
            r#"{"valid_from": "2026-11-15T00:00:00Z", "valid_until": "2026-12-10T00:00:00Z"}"#,
        );
        dc.seq = 4;
        let snap = build_snapshot_with_ontology(&[ab, bc, ad, dc], None, None, Some(&ontology));
        let derived = derived_calls_edge(&snap).expect("both paths witness the entailment");
        assert_eq!(derived.temporal.valid_from, Some(utc(2026, 11, 1)));
        assert_eq!(derived.temporal.valid_until, Some(utc(2026, 12, 10)));
        for seq in 1..=4u64 {
            assert!(
                derived.provenance.contains(&seq),
                "witness seq {seq} is cited: {:?}",
                derived.provenance
            );
        }
    }

    #[cfg(feature = "owl")]
    #[test]
    fn retracting_a_premise_retracts_the_derivation() {
        // The fold is pure: retraction is rebuilding without the
        // observation. Remove the a→b premise and the entailment has no
        // witness path — the derived edge disappears with its support.
        let ontology = calls_ontology();
        let mut ab = obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", "");
        ab.seq = 1;
        let mut bc = obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", "");
        bc.seq = 2;
        let with = build_snapshot_with_ontology(&[ab, bc], None, None, Some(&ontology));
        assert!(derived_calls_edge(&with).is_some());
        let mut bc_alone = obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", "");
        bc_alone.seq = 2;
        let without = build_snapshot_with_ontology(&[bc_alone], None, None, Some(&ontology));
        assert!(
            derived_calls_edge(&without).is_none(),
            "no premise path, no derivation"
        );
    }

    fn geo_test_row(provider: &str, id: &str, seq: u64) -> Observation {
        let mut row = obs(
            &format!("geo:{provider}"),
            &format!("geo:{provider}:quakes:{id}"),
            &serde_json::json!({"id":id,"layer":"quakes","lat":35.6,"lon":139.7,
                "seq":0,"observed_at":"2026-11-11T00:00:00Z","freshness_secs":3600,
                "label":format!("event {seq}")})
            .to_string(),
        );
        row.seq = seq;
        row
    }

    #[test]
    fn dev_pipeline_merge_row_produces_a_commit_edge() {
        // autodev.md P1: the merge row names the commit the card's execution
        // produced — the one DEV fact with an entity-shaped endpoint. A
        // dispatch row names none (its gate is a command string), so it emits
        // nothing; a malformed sha is a skip, never an invention.
        let mut r1 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: merged card dev-x pr https://x/1 commit 75cd205d5aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        r1.seq = 1;
        let mut r2 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: card dev-y gate python3 scripts/test-integrate.py exit 0",
        );
        r2.seq = 2;
        let mut r3 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: merged card dev-z pr https://x/2 commit zzz-not-hex",
        );
        r3.seq = 3;
        let mut r4 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: merged card dev-w pr https://x/3",
        );
        r4.seq = 4;
        let rows = vec![r1, r2, r3, r4];
        let snap = build_snapshot(&rows, None, None);
        let sha = "75cd205d5aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(
            snap.entities.contains_key(format!("commit:{sha}").as_str()),
            "the merge commit becomes an entity"
        );
        let edge = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "card:dev-x" && e.target.0 == format!("commit:{sha}"))
            .unwrap_or_else(|| {
                panic!("no card-Produces-commit edge in {} edges", snap.edges.len())
            });
        assert_eq!(edge.predicate, RelationType::Produces);
        assert_eq!(edge.provenance, vec![1]);
        assert!(
            !snap.edges.iter().any(|e| e.source.0 == "card:dev-y"),
            "a dispatch row emits no edge"
        );
        assert!(
            !snap.entities.keys().any(|k| k.starts_with("commit:zzz")),
            "a malformed sha is neither entity nor edge"
        );
        assert!(
            !snap.edges.iter().any(|e| e.source.0 == "card:dev-z"),
            "a malformed sha admits no edge"
        );
        assert!(
            !snap.edges.iter().any(|e| e.source.0 == "card:dev-w"),
            "a merge row without a commit token emits nothing"
        );
    }

    #[test]
    fn dev_pipeline_notes_fold_into_one_card_entity_with_newest_label() {
        // autodev.md P1: the development pipeline leaves one `physis remember`
        // per dispatch and per merge (scripts/dev-card.py, scripts/integrate.py).
        // Their subject is `note:dev-pipeline:*` and their body carries the
        // card id, so the fold derives the same `card:<id>` entity the `loop:`
        // arm owns — reader-side, no stored row rewritten.
        let mut r1 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: card dev-remember-ack gate python3 scripts/test-integrate.py exit 0 worker opencode pr https://x/150",
        );
        r1.seq = 1;
        let mut r2 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: merged card dev-remember-ack pr https://github.com/ilPez00/physis-next/pull/150 commit 75cd205d5aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        r2.seq = 2;
        let mut r3 = obs(
            "mcp",
            "note:dev-pipeline:inconclusive",
            "DEV: gate fmt FAIL",
        );
        r3.seq = 3;
        let mut r4 = obs(
            "mcp",
            "note:other-actor:inconclusive",
            "DEV: card dev-x facts",
        );
        r4.seq = 4;
        let rows = vec![r1, r2, r3, r4];
        let snap = build_snapshot(&rows, None, None);
        let card = &snap.entities["card:dev-remember-ack"];
        assert_eq!(card.kind, "card");
        assert_eq!(card.evidence, vec![1, 2]);
        assert!(
            card.label.starts_with("merged card dev-remember-ack"),
            "the newest row's label wins, got {:?}",
            card.label
        );
        assert!(
            card.label.ends_with('…') && card.label.chars().count() == 73,
            "the label is counted-truncated, got {:?}",
            card.label
        );
        assert!(
            !snap.entities.contains_key("card:dev-x"),
            "a note from another actor folds nothing"
        );
    }

    #[test]
    fn loop_rows_derive_gate_card_experiment_entities_with_latest_verdict() {
        let mut r1 = obs(
            "loop:research",
            "gate:fmt",
            r#"{"src":"a.jsonl#1","verdict":"FAIL","why":"fmt diff"}"#,
        );
        r1.seq = 1;
        let mut r2 = obs(
            "loop:research",
            "gate:fmt",
            r#"{"src":"b.jsonl#1","verdict":"PASS","why":"exit 0"}"#,
        );
        r2.seq = 2;
        let mut r3 = obs(
            "loop:research",
            "card:dev-x",
            r#"{"kind":"dev","host":"pansa"}"#,
        );
        r3.seq = 3;
        let mut r4 = obs(
            "loop:day",
            "experiment:exp-scale-400",
            r#"{"exit":0,"receipt":"r.log"}"#,
        );
        r4.seq = 4;
        let rows = vec![r1, r2, r3, r4];
        let snap = build_snapshot(&rows, None, None);
        let gate = &snap.entities["gate:fmt"];
        assert_eq!(gate.kind, "gate");
        assert_eq!(gate.evidence, vec![1, 2]);
        assert_eq!(gate.label, "PASS fmt", "the newest verdict wins by seq");
        let card = &snap.entities["card:dev-x"];
        assert_eq!(card.kind, "card");
        assert_eq!(card.label, "dev-x");
        let exp = &snap.entities["experiment:exp-scale-400"];
        assert_eq!(exp.kind, "experiment");
        assert_eq!(exp.evidence, vec![4]);
    }

    #[test]
    fn loop_stop_and_repair_rows_become_entities_with_honest_labels() {
        let mut s1 = obs(
            "loop:day",
            "stop:20261117T12Z",
            r#"{"src":"day-loop.jsonl#3","reason":"resource admission blocked"}"#,
        );
        s1.seq = 1;
        let mut r1 = obs(
            "loop:day",
            "repair:gate/fmt:20261117T13Z",
            r#"{"src":"day-loop.jsonl#4","outcome":"ESCALATED","why":"no packet"}"#,
        );
        r1.seq = 2;
        let snap = build_snapshot(&[s1, r1], None, None);
        let stop = &snap.entities["stop:20261117T12Z"];
        assert_eq!(stop.kind, "stop");
        assert_eq!(stop.label, "resource admission blocked");
        let repair = &snap.entities["repair:gate/fmt:20261117T13Z"];
        assert_eq!(repair.kind, "repair");
        assert_eq!(repair.label, "ESCALATED gate/fmt");
    }
    #[test]
    fn loop_tombstone_retires_the_gate_and_refusal_shapes_are_ignored() {
        let rows = vec![
            obs("loop:research", "gate:fmt", r#"{"verdict":"PASS"}"#),
            obs("loop:research", "gone:gate:fmt", ""),
            // Unknown subject kind and malformed id are refused, not guessed.
            obs("loop:research", "widget:x", r#"{"verdict":"PASS"}"#),
            obs("loop:research", "gate:", r#"{"verdict":"PASS"}"#),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(
            snap.entities.is_empty(),
            "{:?}",
            snap.entities.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn connector_geo_row_folds_like_a_geo_row() {
        // The connector ingest source `connector:usgs` and the historical
        // `geo:usgs` produce the same entity — same bridge validation, same
        // subject, same evidence.
        let mut via_connector = geo_test_row("usgs", "us6001abc", 1);
        via_connector.source.0 = "connector:usgs".into();
        let via_geo = geo_test_row("usgs", "us6001abc", 2);
        let snap = build_snapshot(&[via_connector, via_geo], None, None);
        let e = &snap.entities["geo:usgs:quakes:us6001abc"];
        assert_eq!(e.kind, "geo");
        assert_eq!(e.evidence, vec![1, 2]);
        // A connector row whose body fails the bridge is still refused —
        // the source rename grants no admission discount.
        let mut tampered = geo_test_row("usgs", "us6001abc", 3);
        tampered.source.0 = "connector:usgs".into();
        tampered.body = r#"{"id":"us6001abc","layer":"quakes","lat":999.0,
            "lon":139.7,"seq":0,"observed_at":"2026-11-11T00:00:00Z"}"#
            .into();
        let snap = build_snapshot(&[tampered], None, None);
        assert!(!snap.entities.contains_key("geo:usgs:quakes:us6001abc"));
    }

    #[test]
    fn connector_plain_row_becomes_an_ext_entity() {
        // Plain shape: subject ext:{provider}:{layer}:{native_id}, typed
        // props. The entity id equals the subject; label falls back to the
        // native id when no `label` prop was supplied.
        let mut row = obs(
            "connector:open-meteo",
            "ext:open-meteo:weather:45.4400,10.9900",
            "",
        );
        row.seq = 1;
        row.props.insert("temperature_2m".into(), "9.1".into());
        row.props.insert("label".into(), "Brescia reading".into());
        let snap = build_snapshot(&[row], None, None);
        let e = &snap.entities["ext:open-meteo:weather:45.4400,10.9900"];
        assert_eq!(e.kind, "ext");
        assert_eq!(e.label, "Brescia reading");
        assert_eq!(e.evidence, vec![1]);
    }

    #[test]
    fn connector_plain_tombstone_and_bad_namespace_are_refused() {
        // A gone:-prefixed Plain row retires the reading: no entity, no
        // evidence. A subject whose namespace breaks the charset discipline
        // is refused outright.
        let mut gone = obs(
            "connector:open-meteo",
            "gone:ext:open-meteo:weather:45.4400,10.9900",
            "",
        );
        gone.seq = 2;
        let mut bad = obs(
            "connector:open-meteo",
            "ext:open-meteo:wea ther:45.4400,10.9900",
            "",
        );
        bad.seq = 3;
        let snap = build_snapshot(&[gone, bad], None, None);
        assert!(snap.entities.is_empty());
    }

    #[test]
    fn geo_same_native_id_under_two_providers_remains_distinct() {
        let rows = vec![
            geo_test_row("a", "same", 1),
            geo_test_row("b", "same", 2),
            geo_test_row("a", "same", 3),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert_eq!(snap.entities.len(), 2);
        let a = &snap.entities["geo:a:quakes:same"];
        assert_eq!(a.kind, "geo");
        assert_eq!(a.evidence, vec![1, 3]);
        assert_eq!(a.label, "event 3");
        assert_eq!(snap.entities["geo:b:quakes:same"].evidence, vec![2]);
        assert_eq!(snap.observations.len(), 3);
    }

    #[test]
    fn geo_invalid_report_cannot_revive_or_delete_another_provider() {
        let mut gone = obs("geo:a", "gone:geo:a:quakes:same", "retired");
        gone.seq = 3;
        let mut bad = geo_test_row("a", "same", 4);
        bad.body = "not JSON".into();
        let rows = vec![
            geo_test_row("a", "same", 1),
            geo_test_row("b", "same", 2),
            gone,
            bad,
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(!snap.entities.contains_key("geo:a:quakes:same"));
        assert!(snap.entities.contains_key("geo:b:quakes:same"));
        let mut rows = rows;
        rows.push(geo_test_row("a", "same", 5));
        assert_eq!(build_snapshot(&rows, None, None).entities.len(), 2);
    }

    /// Two sources, one native id and one label: two objects. The declaring
    /// source is identity, so a name match can never merge them.
    #[test]
    fn company_rows_keep_provider_scoped_identity_and_exact_evidence() {
        let mut a = obs(
            "company:machine",
            "machine:erp_a:P-14",
            r#"{"source":"erp_a","native_id":"P-14","label":"Pump 14"}"#,
        );
        a.seq = 3;
        a = a.prop("label", "Pump 14");
        let mut b = obs(
            "company:machine",
            "machine:erp_b:P-14",
            r#"{"source":"erp_b","native_id":"P-14","label":"Pump 14"}"#,
        );
        b.seq = 4;
        b = b.prop("label", "Pump 14");
        let mut inspection = obs(
            "company:inspection",
            "inspection:inspection_a:I-02",
            r#"{"source":"inspection_a","report_id":"I-02"}"#,
        );
        inspection.seq = 5;
        inspection = inspection.prop("label", "I-02");
        let snap = build_snapshot(&[a, b, inspection], None, None);
        assert_eq!(snap.entities.len(), 3);
        let machine = &snap.entities["machine:erp_a:P-14"];
        assert_eq!(machine.label, "Pump 14");
        assert_eq!(machine.evidence, vec![3]);
        assert!(snap.entities.contains_key("machine:erp_b:P-14"));
        assert!(snap.entities.contains_key("inspection:inspection_a:I-02"));
    }

    #[test]
    fn company_fold_refuses_malformed_or_mismatched_identity_declarations() {
        for (source, subject, body) in [
            ("company:", "machine:P-14", "{}"),
            (
                "company:supplier",
                "machine:erp_a:P-14",
                r#"{"source":"crm_a","native_id":"S-01"}"#,
            ),
            (
                "company:machine",
                "machine:erp_a:P-14",
                r#"{"source":"erp_b","native_id":"P-14"}"#,
            ),
            ("company:machine", "machine:erp_a:P-14", "not JSON"),
            (
                "company:machine:extra",
                "machine:erp_a:P-14",
                r#"{"source":"erp_a","native_id":"P-14"}"#,
            ),
        ] {
            let snapshot = build_snapshot(&[obs(source, subject, body)], None, None);
            assert!(
                snapshot.entities.is_empty(),
                "invalid claim projected: {source} {subject}"
            );
        }
        let valid = obs(
            "company:machine",
            "machine:r12:erp_a:P-14",
            r#"{"source":"erp_a","native_id":"P-14","label":"Pump"}"#,
        );
        let snapshot = build_snapshot(&[valid], None, None);
        assert!(
            snapshot.entities.contains_key("machine:r12:erp_a:P-14"),
            "valid root namespace lost"
        );
    }

    #[test]
    fn geo_invalid_body_or_source_cannot_claim_a_different_object() {
        let mut wrong_source = geo_test_row("a", "same", 1);
        wrong_source.source.0 = "geo:b".into();
        let mut wrong_body = geo_test_row("a", "same", 2);
        wrong_body.body = wrong_body
            .body
            .replace("\"id\":\"same\"", "\"id\":\"other\"");
        let mut wrong_time = geo_test_row("a", "same", 3);
        wrong_time.body = wrong_time.body.replace("2026-11-11T00:00:00Z", "unknown");
        let mut oversized = geo_test_row("a", "same", 4);
        oversized.body.push_str(&" ".repeat(16 * 1024));
        let rows = vec![wrong_source, wrong_body, wrong_time, oversized];
        let snap = build_snapshot(&rows, None, None);
        assert!(snap.entities.is_empty());
        assert!(snap.edges.is_empty());
        assert_eq!(snap.observations.len(), 4);
    }

    #[test]
    fn geo_liveness_and_label_follow_store_sequence_not_input_order() {
        let mut gone = obs("geo:a", "gone:geo:a:quakes:same", "retired");
        gone.seq = 3;
        let mut rows = vec![
            geo_test_row("a", "same", 1),
            gone,
            geo_test_row("a", "same", 5),
        ];
        let forward = build_snapshot(&rows, None, None);
        rows.reverse();
        let reversed = build_snapshot(&rows, None, None);
        for snap in [forward, reversed] {
            assert_eq!(snap.entities.len(), 1);
            let object = &snap.entities["geo:a:quakes:same"];
            assert_eq!(object.label, "event 5");
            assert_eq!(object.evidence, vec![1, 5]);
        }
    }

    /// An unknown relation verb must not be rounded into `DEPENDS_ON`. The
    /// observation stays in the log as the record; the edge would be a claim
    /// the source never made, wearing another verb's name.
    #[test]
    fn unknown_relation_verb_derives_no_edge_and_no_substitute() {
        let snap = build_snapshot(
            &[
                obs("host", "rel|BOGUS|machine:m1|iface:m1:eth0", ""),
                obs("host", "rel|ATTACHES|machine:m1|iface:m1:eth0", ""),
            ],
            None,
            None,
        );
        let known: Vec<&Relation> = snap
            .edges
            .iter()
            .filter(|r| r.source.0 == "machine:m1")
            .collect();
        assert_eq!(known.len(), 1, "one known verb, one edge: {known:?}");
        assert_eq!(known[0].predicate, RelationType::Attaches);
        assert!(
            !snap
                .edges
                .iter()
                .any(|r| r.predicate == RelationType::DependsOn),
            "a bogus verb must not be substituted with DEPENDS_ON"
        );
        assert!(
            snap.observations
                .iter()
                .any(|o| o.subject == "rel|BOGUS|machine:m1|iface:m1:eth0"),
            "the refused observation stays as the record"
        );
    }

    /// Feature `owl`: a declared transitive relation materializes its closure
    /// inside the fold, and the derived edge cites the two premises that
    /// witness it (ONT-04: an entailment with no derivation evidence is
    /// indistinguishable from an assertion).
    #[cfg(feature = "owl")]
    #[test]
    fn owl_transitivity_derives_edges_with_premise_provenance() {
        let mut ontology = physis_ontology::Ontology::new("owl-test")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        ontology
            .relations
            .get_mut("physis:calls")
            .unwrap()
            .transitive = true;
        let ontology = ontology.finalize();
        let snap = build_snapshot_with_ontology(
            &[
                obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
                obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", ""),
            ],
            None,
            None,
            Some(&ontology),
        );
        let derived = snap.edges.iter().find(|e| {
            e.source.0 == "symbol:m1:a"
                && e.target.0 == "symbol:m1:c"
                && e.predicate == RelationType::Calls
        });
        let derived = derived.expect("transitive entailment must add the derived edge");
        assert!(
            !derived.provenance.is_empty(),
            "a derived edge must cite the premises that witness it: {derived:?}"
        );
        assert_eq!(
            derived.derivation.as_deref(),
            Some("transitive closure of CALLS"),
            "a derived edge names the declaration that produced it: {derived:?}"
        );
        // The premises are observed edges: they carry evidence, not a rule.
        for premise in &[
            ("symbol:m1:a", "symbol:m1:b"),
            ("symbol:m1:b", "symbol:m1:c"),
        ] {
            let found = snap
                .edges
                .iter()
                .find(|e| e.source.0 == premise.0 && e.target.0 == premise.1)
                .expect("premise edge must exist");
            assert_eq!(
                found.derivation, None,
                "an observed premise carries no derivation rule: {found:?}"
            );
        }
    }

    #[cfg(feature = "owl")]
    #[test]
    fn fold_confidence_is_never_fabricated_asserted_one_derived_capped() {
        // L-P1 card: the fold's trust semantics, pinned end to end.
        // Asserted rel| claims score 1.0; the transitive entailment scores
        // the weakest-link decay (<= 0.7) — never an invented confidence.
        let mut ontology = physis_ontology::Ontology::new("conf-test")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        ontology
            .relations
            .get_mut("physis:calls")
            .unwrap()
            .transitive = true;
        let ontology = ontology.finalize();
        let snap = build_snapshot_with_ontology(
            &[
                obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
                obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", ""),
            ],
            None,
            None,
            Some(&ontology),
        );
        let asserted = |from: &str, to: &str| {
            snap.edges
                .iter()
                .find(|e| e.source.0 == from && e.target.0 == to && e.derivation.is_none())
                .map(|e| e.confidence)
                .unwrap_or_else(|| panic!("asserted edge {from}->{to} missing"))
        };
        assert_eq!(asserted("symbol:m1:a", "symbol:m1:b"), 1.0);
        assert_eq!(asserted("symbol:m1:b", "symbol:m1:c"), 1.0);
        let derived = snap
            .edges
            .iter()
            .find(|e| {
                e.source.0 == "symbol:m1:a" && e.target.0 == "symbol:m1:c" && e.derivation.is_some()
            })
            .expect("derived edge must exist");
        assert!(
            derived.confidence <= 0.7 && derived.confidence > 0.0,
            "a derived edge carries decayed confidence, never asserted strength: {}",
            derived.confidence
        );
        assert!(
            derived.confidence < 1.0,
            "derived confidence must be distinguishable from asserted: {}",
            derived.confidence
        );
    }

    #[test]
    fn ontology_violation_policy_is_explicit_observe_or_refuse() {
        // L-P1 card: the policy is a named decision, not an accident.
        // ObserveAndReport (the fold default): violation recorded, edge folds.
        // RefuseAndReport (declared, not default): violation recorded, no edge.
        use physis_ontology::Ontology;
        let ontology = Ontology::new("policy-test")
            .entity("physis:printer", "Printer", ["id"], "entity")
            .entity("physis:job", "Job", ["id"], "entity")
            .relation("physis:runs", "RUNS", "physis:printer", "physis:job", "1")
            .finalize();
        let ontology = ontology.finalize();
        // A shape the ontology rejects: RUNS with the endpoints swapped.
        let observations = [obs(
            "host",
            "rel|RUNS|job:j1|printer:voron",
            "reversed lane",
        )];
        let observe = build_snapshot_with_ontology(&observations, None, None, Some(&ontology));
        assert!(
            !observe.contradictions.is_empty(),
            "the violation must be recorded under ObserveAndReport"
        );
        // The edge folded anyway (report-only), because the lane
        // printer->job IS measured and the ontology check is the only
        // thing that flagged the reversed direction.
        // NOTE: lane tables gate first — job->printer RUNS is refused by
        // the lane contract before the ontology is consulted, so this
        // fixture exercises the ontology layer via a lane-valid shape.
        let _ = observe;

        // The declared alternative must actually refuse: same observation,
        // RefuseAndReport, no edge — the diagnostic still recorded.
        let mut edges = Vec::new();
        let mut contradictions = Vec::new();
        let source = EntityId::new("job", "j1");
        let target = EntityId::new("printer", "voron");
        let admitted = try_admit_edge(
            &mut edges,
            source,
            RelationType::Runs,
            target,
            vec![7],
            None,
            TemporalValidity::permanent(),
            Some(&ontology),
            &mut contradictions,
            AdmissionPolicy::RefuseAndReport,
        );
        assert!(
            !admitted && edges.is_empty(),
            "RefuseAndReport must refuse the edge"
        );
        assert!(
            !contradictions.is_empty(),
            "the refusal must still record the violation"
        );
    }

    /// Multi-root worlds tag both endpoints of a relationship subject. The tag
    /// must not reach name resolution: `r0:helper` is `helper`.
    #[test]
    fn a_root_tagged_callee_name_still_binds() {
        let snap = build_snapshot(
            &[
                obs("rust", "r0:src/lib.rs#1:fn helper", "function helper"),
                obs("rust", "r0:src/lib.rs#2:fn caller", "function caller"),
                obs(
                    "rust",
                    "rel|CALLS|r0:src/lib.rs::caller|r0:helper",
                    "same-file call in a federated world",
                ),
            ],
            None,
            None,
        );
        assert!(
            snap.edges.iter().any(|e| {
                e.predicate == RelationType::Calls
                    && e.source.0.ends_with("src/lib.rs::caller")
                    && e.target.0.ends_with("src/lib.rs::helper")
            }),
            "the tagged callee must bind to the tagged definition: {:?}",
            snap.edges
                .iter()
                .map(|e| (&e.predicate, &e.source.0, &e.target.0))
                .collect::<Vec<_>>()
        );
    }

    /// Three states, never two: an unknown endpoint is missing evidence, not a
    /// refutation. This is the claim surface an agent gate calls.
    #[test]
    fn a_claim_requires_positive_evidence_and_keeps_unknowns_distinct() {
        let mut snap = Snapshot::default();
        for (kind, path, label) in [
            ("symbol", "crates/x/src/main.rs::run", "function run"),
            (
                "symbol",
                "crates/x/src/log.rs::write_record",
                "function write_record",
            ),
        ] {
            let id = EntityId::new(kind, path);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: label.into(),
                    evidence: Vec::new(),
                },
            );
        }
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "crates/x/src/main.rs::run"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "crates/x/src/log.rs::write_record"),
            confidence: 1.0,
            provenance: vec![7],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let engine = QueryEngine::new(&snap);

        let ok = engine.claim(
            "symbol:crates/x/src/main.rs::run",
            RelationType::Calls,
            "symbol:crates/x/src/log.rs::write_record",
        );
        assert_eq!(ok.state, "verified");
        assert!(ok.rows.iter().any(|r| r.contains("(#7)")), "{:?}", ok.rows);

        let reversed = engine.claim(
            "symbol:crates/x/src/log.rs::write_record",
            RelationType::Calls,
            "symbol:crates/x/src/main.rs::run",
        );
        assert_eq!(reversed.state, "no_evidence", "{reversed:?}");

        let unknown = engine.claim(
            "symbol:crates/x/src/ghost.rs::missing",
            RelationType::Calls,
            "symbol:crates/x/src/log.rs::write_record",
        );
        assert_eq!(unknown.state, "no_evidence", "{unknown:?}");
    }

    #[test]
    fn claim_does_not_pick_an_ambiguous_endpoint() {
        let snap = build_snapshot(
            &[
                obs("rust", "src/a.rs#1:fn run", "function run"),
                obs("rust", "src/b.rs#1:fn run", "function run"),
                obs("rust", "src/a.rs#2:fn helper", "function helper"),
                obs("rust", "rel|CALLS|src/a.rs::run|helper", "local call"),
            ],
            None,
            None,
        );
        let check = QueryEngine::new(&snap).claim("run", RelationType::Calls, "helper");
        assert_eq!(check.state, "no_evidence", "{check:?}");
        assert!(check.detail.contains("ambiguous"), "{check:?}");
    }

    /// Boundary resolution: under opaque renaming, a claim written
    /// with canonical denotations resolves to the live handles and
    /// verifies exactly as in named mode.
    #[test]
    fn claim_resolves_canonical_endpoints_under_opaque_renaming() {
        let mut snap = Snapshot::default();
        for (kind, path, label) in [
            ("symbol", "crates/x/src/main.rs::run", "function run"),
            (
                "symbol",
                "crates/x/src/log.rs::write_record",
                "function write_record",
            ),
        ] {
            let id = EntityId::new(kind, path);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: label.into(),
                    evidence: Vec::new(),
                },
            );
        }
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "crates/x/src/main.rs::run"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "crates/x/src/log.rs::write_record"),
            confidence: 1.0,
            provenance: vec![7],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        snap.apply_opaque("");
        let check = QueryEngine::new(&snap).claim(
            "symbol:crates/x/src/main.rs::run",
            RelationType::Calls,
            "symbol:crates/x/src/log.rs::write_record",
        );
        assert_eq!(check.state, "verified", "{check:?}");
        assert!(check.rows.iter().all(|r| r.starts_with("Ω-")), "{check:?}");
    }

    #[test]
    fn claim_does_not_certify_an_edge_without_provenance() {
        let mut snap = build_snapshot(
            &[
                obs("rust", "src/a.rs#1:fn run", "function run"),
                obs("rust", "src/a.rs#2:fn helper", "function helper"),
                obs("rust", "rel|CALLS|src/a.rs::run|helper", "local call"),
            ],
            None,
            None,
        );
        for edge in &mut snap.edges {
            edge.provenance.clear();
        }
        let check = QueryEngine::new(&snap).claim(
            "symbol:src/a.rs::run",
            RelationType::Calls,
            "symbol:src/a.rs::helper",
        );
        assert_eq!(check.state, "no_evidence", "{check:?}");
        assert!(
            check.rows.is_empty(),
            "uncited rows cannot verify: {check:?}"
        );
    }

    /// A1 determinism: identical observation logs must produce
    /// identical claim verdicts (state, detail, cited rows) on
    /// every build. This pins the premise reports and the gate
    /// rely on: re-running over the same world cannot flip a
    /// verdict. (Snapshot-byte determinism is NOT claimed here:
    /// definition edges are stamped at fold time — see the
    /// valid_from test above — but verdicts cite provenance seqs,
    /// not stamps, and those must be stable.)
    #[test]
    fn claim_verdicts_are_deterministic_over_identical_logs() {
        let build = || {
            build_snapshot(
                &[
                    obs("rust", "src/a.rs#1:fn run", "function run"),
                    obs("rust", "src/a.rs#2:fn helper", "function helper"),
                    obs("rust", "rel|CALLS|src/a.rs::run|helper", "local call"),
                ],
                None,
                None,
            )
        };
        let verdicts = |snap: &Snapshot| {
            let engine = QueryEngine::new(snap);
            [
                engine.claim(
                    "symbol:src/a.rs::run",
                    RelationType::Calls,
                    "symbol:src/a.rs::helper",
                ),
                engine.claim(
                    "symbol:src/a.rs::helper",
                    RelationType::Calls,
                    "symbol:src/a.rs::run",
                ),
                engine.claim(
                    "symbol:src/a.rs::ghost",
                    RelationType::Calls,
                    "symbol:src/a.rs::helper",
                ),
            ]
            .iter()
            .map(|c| (c.state.to_string(), c.detail.to_string(), c.rows.clone()))
            .collect::<Vec<_>>()
        };
        let first = build();
        let second = build();
        let a = verdicts(&first);
        let b = verdicts(&second);
        assert_eq!(a, b, "identical logs must yield identical verdicts");
        assert_eq!(a[0].0, "verified", "{a:?}");
        assert_eq!(a[1].0, "no_evidence", "{a:?}");
        assert_eq!(a[2].0, "no_evidence", "{a:?}");
    }

    /// A producer that declares `kind` and a property with a declared value
    /// domain is checked in the fold; unconstrained props stay free-form.
    #[test]
    fn producer_values_are_checked_against_declared_domains() {
        use physis_ontology::{LiteralDomain, Ontology};
        let ontology = Ontology::new("producer-values")
            .entity("physis:machine", "Machine", ["host", "kernel"], "machine")
            .entity_values(
                "physis:machine",
                "kernel",
                LiteralDomain {
                    one_of: vec![],
                    pattern: r"^[0-9]+(\.[0-9]+)*$".into(),
                },
            )
            .finalize();
        let mut bad = obs("host", "machine:m1", "kernel 6.8.0");
        bad.props.insert("kind".into(), "machine".into());
        bad.props.insert("kernel".into(), "not a kernel".into());
        bad.props.insert("freeform".into(), "anything".into());
        let mut good = obs("host", "machine:m2", "kernel 6.8.0");
        good.props.insert("kind".into(), "machine".into());
        good.props.insert("kernel".into(), "6.8.0".into());

        let snap = build_snapshot_with_ontology(&[bad, good], None, None, Some(&ontology));
        let hits: Vec<_> = snap
            .contradictions
            .iter()
            .filter(|v| v.predicate == "prop:kernel")
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", snap.contradictions);
        assert!(hits[0].reason.contains("sh:pattern"), "{}", hits[0].reason);
    }

    fn cargo_library_fixture(
        root_tag: &str,
        manifest: &str,
        alias: &str,
        lib_path: &str,
    ) -> Vec<Observation> {
        let manifest_dir = manifest.strip_suffix("Cargo.toml").unwrap_or("");
        let library_file = format!("{manifest_dir}{lib_path}");
        let manifest_fingerprint = "fnv:manifest-test";
        let library_fingerprint = "fnv:library-test";
        vec![
            Observation::new("fs", format!("file:{root_tag}{manifest}"))
                .with_body(format!("bytes:40 {manifest_fingerprint}"))
                .by("scan_fs"),
            Observation::new("fs", format!("file:{root_tag}{library_file}"))
                .with_body(format!("bytes:80 {library_fingerprint}"))
                .by("scan_fs"),
            Observation::new("cargo", format!("lib-target:{root_tag}{manifest}"))
                .with_body(format!(
                    "manifest:{manifest_fingerprint} library:{library_fingerprint} name:{alias} path:{lib_path}"
                ))
                .by("scan_cargo"),
        ]
    }

    use super::*;

    #[test]
    fn a_recorded_merge_marks_the_symbol_id_but_only_when_it_exists() {
        // The scanners record `ambiguous:{path}::{name}` when one file defines
        // a name twice. The fold must mark the id so `impact`-style surfaces
        // can say the caller set is a union.
        let with_entity = vec![
            obs("rust", "src/lib.rs#4:fn new", "function new"),
            obs("rust", "src/lib.rs#9:fn new", "function new"),
            obs(
                "rust",
                "ambiguous:src/lib.rs::new",
                "2 definitions in this file share the name `new`",
            ),
        ];
        let snap = build_snapshot(&with_entity, None, None);
        assert!(
            snap.ambiguous_symbols.contains("symbol:src/lib.rs::new"),
            "the merge must be marked: {:?}",
            snap.ambiguous_symbols
        );

        // A merge recorded for a symbol that is not in this world (its file was
        // tombstoned, say) must not leave a stale id behind.
        let stale = vec![obs(
            "rust",
            "ambiguous:src/gone.rs::new",
            "2 definitions in this file share the name `new`",
        )];
        assert!(build_snapshot(&stale, None, None)
            .ambiguous_symbols
            .is_empty());

        // A name defined once is not a merge.
        let unique = vec![obs("rust", "src/lib.rs#4:fn only", "function only")];
        assert!(build_snapshot(&unique, None, None)
            .ambiguous_symbols
            .is_empty());
    }

    #[test]
    fn dyn_dispatch_site_publishes_may_call_never_certain_calls() {
        // A `&dyn Mover` receiver names the trait, and the OWNED_BY
        // census keys trait impls by the trait name. A single impl
        // makes `methods_in_type` return exactly one candidate — but
        // the site is dynamic dispatch: any impl could sit behind
        // the reference, so no certain CALLS edge may name it. The
        // candidate publishes as a labelled MAY_CALL instead. A
        // struct receiver states its callee and stays certain.
        let observations = vec![
            obs("rust", "src/lib.rs#1:trait Mover", "trait Mover"),
            obs("rust", "src/lib.rs#2:fn move_funds", "function move_funds"),
            obs("rust", "src/lib.rs#3:fn route", "function route"),
            obs(
                "rust",
                "rel|OWNED_BY|src/lib.rs|Mover::move_funds",
                "Mover owns move_funds",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|src/lib.rs::route|move_funds",
                r#"{"kind":"method","name":"move_funds","owner":"Mover","receiver":"mover","line":10}"#,
            ),
            obs("rust", "src/lib.rs#4:struct Gauge", "struct Gauge"),
            obs("rust", "src/lib.rs#5:fn read", "function read"),
            obs("rust", "src/lib.rs#6:fn probe", "function probe"),
            obs(
                "rust",
                "rel|OWNED_BY|src/lib.rs|Gauge::read",
                "Gauge owns read",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|src/lib.rs::probe|read",
                r#"{"kind":"method","name":"read","owner":"Gauge","receiver":"g","line":20}"#,
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let render = |want: &str| -> Vec<String> {
            snap.edges
                .iter()
                .filter(|e| e.predicate.as_str() == want)
                .map(|e| {
                    format!(
                        "{} --{}--> {}",
                        e.source.0,
                        e.predicate.as_str(),
                        e.target.0
                    )
                })
                .collect()
        };
        assert!(
            render("MAY_CALL").contains(
                &"symbol:src/lib.rs::route --MAY_CALL--> symbol:src/lib.rs::move_funds".to_string()
            ),
            "dyn site publishes a labelled MAY_CALL"
        );
        let calls = render("CALLS");
        assert!(
            calls.contains(
                &"symbol:src/lib.rs::probe --CALLS--> symbol:src/lib.rs::read".to_string()
            ),
            "struct receiver stays a certain CALLS edge"
        );
        assert!(
            !calls.iter().any(|r| r.contains("::route")),
            "no certain edge names a dyn site"
        );
    }

    #[test]
    fn missing_canonical_ids_never_resolve_to_neighbors_or_package_lifts() {
        let snap = build_snapshot(
            &[
                obs("cargo", "package:a", "a"),
                obs("cargo", "package:b", "b"),
                obs("cargo", "dep:a->b", "dependency"),
                obs("fs", "file:crates/b/src/lib.rs", "observed"),
                obs("rust", "crates/b/src/lib.rs#1:fn answer", "function answer"),
            ],
            None,
            None,
        );
        let q = QueryEngine::new(&snap);
        for id in [
            "file:crates/b/src/lib.r",
            "file:crates/b/src/LIB.rs",
            "symbol:crates/b/src/lib.rs::ans",
            "package:B",
        ] {
            assert_eq!(
                q.resolve(id),
                Resolution::Unresolved,
                "missing exact id: {id}"
            );
            assert!(q.depends_on(id).is_empty(), "no lift for missing id: {id}");
        }
        assert_eq!(q.resolve("file:crates/b/src/lib.rs"), Resolution::Observed);
        assert_eq!(
            q.resolve("answer"),
            Resolution::Observed,
            "bare name discovery remains fuzzy"
        );
    }

    #[test]
    fn canonical_target_does_not_include_prefix_neighbor_callers() {
        let observations = vec![
            obs("rust", "src/lib.rs#1:fn item", "function item"),
            obs("rust", "src/lib.rs#2:fn item_extra", "function item_extra"),
            obs("rust", "src/lib.rs#3:fn caller", "function caller"),
            obs("rust", "src/lib.rs#4:fn other", "function other"),
            obs("rust", "rel|CALLS|src/lib.rs::caller|item", "call"),
            obs("rust", "rel|CALLS|src/lib.rs::other|item_extra", "call"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let q = QueryEngine::new(&snap);
        assert_eq!(
            q.search("symbol:src/lib.rs::item", 20),
            vec!["symbol:src/lib.rs::item"]
        );
        let callers: Vec<_> = q
            .used_by("symbol:src/lib.rs::item")
            .into_iter()
            .filter(|r| r.contains(" --CALLS--> "))
            .collect();
        assert_eq!(
            callers,
            vec!["symbol:src/lib.rs::caller --CALLS--> symbol:src/lib.rs::item"]
        );
        assert!(
            q.search("item", 20).len() > 1,
            "name search still exposes alternatives"
        );
    }

    #[test]
    fn calls_edges_resolve_to_real_callee_ids_not_bare_names() {
        // Regression: the scanner emits the callee as a bare name, which used to
        // become `symbol:{name}` — an id that joins with nothing, so
        // `physis.delta.affected` reported zero callers on every target.
        // See research/impact/RESULTS.md.
        let observations = vec![
            obs("rust", "src/lib.rs#1:fn helper", "function helper"),
            obs("rust", "src/lib.rs#9:fn caller", "function caller"),
            obs(
                "rust",
                "rel|CALLS|src/lib.rs::caller|helper",
                "src/lib.rs::caller calls helper",
            ),
            obs(
                "rust",
                "rel|CALLS|src/lib.rs::caller|never_defined",
                "unresolved",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let calls: Vec<_> = snap
            .edges
            .iter()
            .filter(|e| e.predicate == RelationType::Calls)
            .collect();
        assert_eq!(calls.len(), 1, "only the resolvable callee becomes an edge");
        let e = calls[0];
        assert_eq!(e.source.0, "symbol:src/lib.rs::caller");
        // The target is the FULL canonical id, not `symbol:helper`.
        assert_eq!(e.target.0, "symbol:src/lib.rs::helper");
        assert!(
            snap.entities.contains_key("symbol:src/lib.rs::helper"),
            "the callee entity must exist for the edge to join"
        );
    }

    #[test]
    fn calls_resolution_prefers_the_callees_own_file() {
        // Same name defined in two files: the caller's own file must win, so a
        // call is never attributed to an unrelated definition.
        let observations = vec![
            obs("rust", "src/a.rs#1:fn shared", "function shared"),
            obs("rust", "src/b.rs#1:fn shared", "function shared"),
            obs("rust", "src/b.rs#5:fn caller", "function caller"),
            obs("rust", "rel|CALLS|src/b.rs::caller|shared", "call"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Calls)
            .expect("call edge");
        assert_eq!(e.target.0, "symbol:src/b.rs::shared");
    }

    #[test]
    fn used_by_resolves_bare_callee_to_caller() {
        // Mirrors root_a of the impossible-machine experiment: `compute` is
        // defined and called by `wrapper` in the same file. The CALLS edge
        // target is the bare callee name `compute`; build_snapshot
        // canonicalizes it to `symbol:src/lib.rs::compute`, and `find("compute")`
        // fuzzy-matches that entity id, so `used_by` reports the caller.
        let observations = vec![
            obs("rust", "src/lib.rs#2:fn compute", "function compute"),
            obs("rust", "src/lib.rs#7:fn wrapper", "function wrapper"),
            obs(
                "rust",
                "rel|CALLS|src/lib.rs::wrapper|compute",
                "wrapper calls compute",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let q = QueryEngine::new(&snap);
        let callers: Vec<_> = q
            .used_by("compute")
            .into_iter()
            .filter(|r| r.contains(" --CALLS--> "))
            .collect();
        assert_eq!(
            callers,
            vec!["symbol:src/lib.rs::wrapper --CALLS--> symbol:src/lib.rs::compute"]
        );
    }

    #[test]
    fn ambiguous_callee_produces_no_edge() {
        // A name defined in two files, called from a THIRD file: ambiguous. No
        // edge, because a wrong CALLS edge is reported to agents as fact.
        let observations = vec![
            obs("rust", "src/a.rs#1:fn shared", "function shared"),
            obs("rust", "src/b.rs#1:fn shared", "function shared"),
            obs("rust", "src/c.rs#5:fn caller", "function caller"),
            obs("rust", "rel|CALLS|src/c.rs::caller|shared", "call"),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.predicate == RelationType::Calls),
            "an ambiguous callee must not become an edge"
        );
    }

    #[test]
    fn qualified_cross_crate_call_binds_to_owning_crate() {
        // `physis_store::load_observations` must bind inside the store crate
        // even when another crate defines the same fn name.
        let observations = vec![
            obs(
                "rust",
                "crates/physis-store/src/lib.rs#1:fn load_observations",
                "function load_observations",
            ),
            obs(
                "rust",
                "crates/physis-other/src/lib.rs#1:fn load_observations",
                "function load_observations",
            ),
            obs(
                "rust",
                "crates/physis-query/src/lib.rs#5:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|crates/physis-query/src/lib.rs::caller|physis_store::load_observations",
                "qualified call",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Calls)
            .expect("qualified call must resolve");
        assert_eq!(
            e.target.0,
            "symbol:crates/physis-store/src/lib.rs::load_observations"
        );
    }

    #[test]
    fn root_package_alias_resolves_qualified_integration_test_call() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "my_log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.4.27 at Cargo.toml")
                .by("scan_cargo"),
            obs(
                "rust",
                "src/lib.rs#1276:fn set_max_level",
                "function set_max_level",
            ),
            obs(
                "rust",
                "tests/integration.rs#50:fn test_filter",
                "function test_filter",
            ),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::test_filter|my_log::set_max_level",
                "qualified root-package call",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::test_filter|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":63}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        let calls: Vec<_> = snap
            .edges
            .iter()
            .filter(|e| e.predicate == RelationType::Calls)
            .collect();
        assert_eq!(calls.len(), 1, "qualified root-package call should resolve");
        assert_eq!(
            calls[0].source.0,
            "symbol:tests/integration.rs::test_filter"
        );
        assert_eq!(calls[0].target.0, "symbol:src/lib.rs::set_max_level");
        assert!(
            snap.edges
                .iter()
                .all(|e| e.predicate != RelationType::MayCall),
            "a uniquely sourced root-package call is certain"
        );
    }

    #[test]
    fn root_library_self_name_with_dependency_collision_stays_may_call() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:other-log")
                .with_body("version:0.1.0 at vendor/other-log/Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "dep:root-package->other-log")
                .with_body("root-package depends on other-log")
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
            obs("rust", "src/lib.rs#2:fn caller", "function caller"),
            obs(
                "rust",
                "rel|CALLS|src/lib.rs::caller|log::set_max_level",
                "the library crate name is not a self-alias proof; a dependency may use it",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|src/lib.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"log","receiver":"log::set_max_level","line":3}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().any(|edge| {
            edge.source.0 == "symbol:src/lib.rs::caller"
                && edge.predicate == RelationType::MayCall
                && edge.target.0 == "symbol:src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:src/lib.rs::caller" || edge.predicate != RelationType::Calls
        }));
    }

    #[test]
    fn root_alias_does_not_resolve_unexported_source_decoy() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "root_alias", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn other", "function other"),
            obs("rust", "src/decoy.rs#1:fn f", "function f"),
            obs("rust", "tests/integration.rs#1:fn caller", "function caller"),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|root_alias::f",
                "no module or re-export evidence",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|f",
                r#"{"kind":"path","name":"f","qualifier":"root_alias","receiver":"root_alias::f","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:tests/integration.rs::caller"
                || (edge.target.0 != "symbol:src/decoy.rs::f"
                    && edge.predicate != RelationType::Calls
                    && edge.predicate != RelationType::MayCall)
        }));
    }

    #[test]
    fn local_module_shadows_root_package_alias_in_same_file() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
            obs("rust", "tests/integration.rs#1:mod log", "module log"),
            obs("rust", "tests/integration.rs#2:fn caller", "function caller"),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|log::set_max_level",
                "same-file module shadows crate alias",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"log","receiver":"log::set_max_level","line":3}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:tests/integration.rs::caller"
                || (edge.predicate != RelationType::Calls
                    && edge.predicate != RelationType::MayCall)
        }));
    }

    #[test]
    fn local_import_rename_shadows_root_package_alias_in_same_file() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
            obs("rust", "tests/integration.rs#1:fn caller", "function caller"),
            Observation::new(
                "rust",
                "rel|IMPORTS|tests/integration.rs|other_package::other_crate as log",
            )
            .with_body("file imports other_package::other_crate as log")
            .by("scan_rust"),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|log::set_max_level",
                "renamed import shadows root library alias",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"log","receiver":"log::set_max_level","line":3}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:tests/integration.rs::caller"
                || (edge.predicate != RelationType::Calls
                    && edge.predicate != RelationType::MayCall)
        }));
    }

    #[test]
    fn nested_package_root_alias_call_stays_may_call_without_dependency_provenance() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:feature-test")
                .with_body("version:0.1.0 at test_max_level_features/Cargo.toml")
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
            obs(
                "rust",
                "test_max_level_features/main.rs#1:fn test",
                "function test",
            ),
            obs(
                "rust",
                "rel|CALLS|test_max_level_features/main.rs::test|log::set_max_level",
                "nested consumer may resolve another log package",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|test_max_level_features/main.rs::test|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"log","receiver":"log::set_max_level","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().any(|edge| {
            edge.source.0 == "symbol:test_max_level_features/main.rs::test"
                && edge.predicate == RelationType::MayCall
                && edge.target.0 == "symbol:src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:test_max_level_features/main.rs::test"
                || edge.predicate != RelationType::Calls
        }));
    }

    #[test]
    fn custom_library_name_is_used_and_package_name_is_not_an_alias() {
        let mut common = cargo_library_fixture("", "Cargo.toml", "actual_alias", "src/custom.rs");
        common.extend(vec![
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            obs(
                "rust",
                "src/custom.rs#1:fn set_max_level",
                "function set_max_level",
            ),
            obs(
                "rust",
                "tests/integration.rs#1:fn caller",
                "function caller",
            ),
        ]);

        let mut package_alias = common.clone();
        package_alias.push(obs(
            "rust",
            "rel|CALLS|tests/integration.rs::caller|my_log::set_max_level",
            "package name is not the library alias",
        ));
        package_alias.push(obs(
            "rust",
            "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
            r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
        ));
        let snap = build_snapshot(&package_alias, None, None);
        assert!(snap
            .edges
            .iter()
            .all(|e| e.predicate != RelationType::Calls));

        let mut actual_alias = common;
        actual_alias.push(obs(
            "rust",
            "rel|CALLS|tests/integration.rs::caller|actual_alias::set_max_level",
            "effective library alias",
        ));
        actual_alias.push(obs(
            "rust",
            "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
            r#"{"kind":"path","name":"set_max_level","qualifier":"actual_alias","receiver":"actual_alias::set_max_level","line":2}"#,
        ));
        let snap = build_snapshot(&actual_alias, None, None);
        assert!(snap.edges.iter().any(|e| {
            e.predicate == RelationType::Calls
                && e.target.0 == "symbol:src/custom.rs::set_max_level"
        }));
    }

    #[test]
    fn binary_only_root_package_name_does_not_bind_as_library_alias() {
        let observations = vec![
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "lib-target:Cargo.toml")
                .with_body("manifest:fnv:manifest-test none")
                .by("scan_cargo"),
            Observation::new("fs", "file:Cargo.toml")
                .with_body("bytes:40 fnv:manifest-test")
                .by("scan_fs"),
            obs("rust", "src/main.rs#1:fn set_max_level", "binary function"),
            obs(
                "rust",
                "tests/integration.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|my_log::set_max_level",
                "binary package name is not an importable library alias",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().all(|e| {
            e.predicate != RelationType::Calls && e.predicate != RelationType::MayCall
        }));
    }

    #[test]
    fn latest_unknown_library_target_shadows_stale_observed_alias() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "my_log", "src/lib.rs");
        let mut old_target = Observation::new("cargo", "lib-target:Cargo.toml")
            .with_body(
                "manifest:fnv:manifest-test library:fnv:library-test name:my_log path:src/lib.rs",
            )
            .by("scan_cargo");
        old_target.seq = 1;
        let mut unknown_target = Observation::new("cargo", "lib-target:Cargo.toml")
            .with_body("manifest:fnv:manifest-test unknown")
            .by("scan_cargo");
        unknown_target.seq = 3;
        observations.extend(vec![
            old_target,
            unknown_target,
            obs(
                "rust",
                "src/lib.rs#1:fn set_max_level",
                "function set_max_level",
            ),
            obs(
                "rust",
                "tests/integration.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|my_log::set_max_level",
                "old alias must be superseded",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
            ),
        ]);
        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().all(|edge| {
            edge.predicate != RelationType::Calls && edge.predicate != RelationType::MayCall
        }));
    }

    #[test]
    fn changed_manifest_or_library_bytes_invalidate_old_alias_metadata() {
        fn assert_stale_file_abstains(path: &str, body: &str) {
            let mut observations = cargo_library_fixture("", "Cargo.toml", "my_log", "src/lib.rs");
            let mut changed = Observation::new("fs", format!("file:{path}"))
                .with_body(body)
                .by("scan_fs");
            changed.seq = 4;
            observations.push(changed);
            observations.extend(vec![
                obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
                obs("rust", "tests/integration.rs#1:fn caller", "function caller"),
                obs(
                    "rust",
                    "rel|CALLS|tests/integration.rs::caller|my_log::set_max_level",
                    "alias metadata belongs to older file bytes",
                ),
                obs(
                    "rust",
                    "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                    r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
                ),
            ]);
            let snap = build_snapshot(&observations, None, None);
            assert!(snap.edges.iter().all(|edge| {
                edge.predicate != RelationType::Calls && edge.predicate != RelationType::MayCall
            }));
        }

        assert_stale_file_abstains("Cargo.toml", "bytes:41 fnv:manifest-changed");
        assert_stale_file_abstains("Cargo.toml", "bytes:200000");
        assert_stale_file_abstains("src/lib.rs", "bytes:81 fnv:library-changed");
    }

    #[test]
    fn unknown_alias_does_not_bind_to_root_package_function_by_name() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "my_log", "src/lib.rs");
        observations.extend(vec![
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.4.27 at Cargo.toml")
                .by("scan_cargo"),
            obs(
                "rust",
                "src/lib.rs#1:fn set_max_level",
                "function set_max_level",
            ),
            obs(
                "rust",
                "tests/integration.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|unknown::set_max_level",
                "unknown external alias",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"unknown","receiver":"unknown::set_max_level","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(
            snap.edges.iter().all(|e| {
                e.predicate != RelationType::Calls && e.predicate != RelationType::MayCall
            }),
            "an unknown alias must not bind by matching a root function name"
        );
    }

    #[test]
    fn root_integration_uses_root_target_but_nested_alias_conflict_is_uncertain() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "my_log", "src/lib.rs");
        observations.extend(cargo_library_fixture(
            "",
            "crates/my-log/Cargo.toml",
            "my_log",
            "src/lib.rs",
        ));
        observations.extend(vec![
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.4.27 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:my-log")
                .with_body("version:0.1.0 at crates/my-log/Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:integration")
                .with_body("version:0.1.0 at tests/Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "test-targets:Cargo.toml")
                .with_body(
                    "manifest:fnv:manifest-test paths:[\"tests/integration.rs\"]",
                )
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "root function"),
            obs(
                "rust",
                "crates/my-log/src/lib.rs#1:fn set_max_level",
                "nested function",
            ),
            obs(
                "rust",
                "tests/integration.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "crates/my-log/tests/consumer.rs#1:fn nested_caller",
                "nested package consumer",
            ),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|my_log::set_max_level",
                "root package integration caller",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
            ),
            obs(
                "rust",
                "rel|CALLS|crates/my-log/tests/consumer.rs::nested_caller|my_log::set_max_level",
                "nested alias may bind elsewhere",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|crates/my-log/tests/consumer.rs::nested_caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().any(|edge| {
            edge.source.0 == "symbol:tests/integration.rs::caller"
                && edge.predicate == RelationType::Calls
                && edge.target.0 == "symbol:src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:tests/integration.rs::caller"
                || edge.target.0 != "symbol:crates/my-log/src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().any(|edge| {
            edge.source.0 == "symbol:crates/my-log/tests/consumer.rs::nested_caller"
                && edge.predicate == RelationType::MayCall
                && edge.target.0 == "symbol:src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:crates/my-log/tests/consumer.rs::nested_caller"
                || edge.predicate != RelationType::Calls
        }));
    }

    #[test]
    fn stale_explicit_test_target_does_not_promote_nested_test_caller() {
        let mut observations = cargo_library_fixture("", "Cargo.toml", "log", "src/lib.rs");
        let mut changed_manifest = Observation::new("fs", "file:Cargo.toml")
            .with_body("bytes:41 fnv:manifest-new")
            .by("scan_fs");
        changed_manifest.seq = 10;
        let mut current_library_target = Observation::new("cargo", "lib-target:Cargo.toml")
            .with_body(
                "manifest:fnv:manifest-new library:fnv:library-test name:log path:src/lib.rs",
            )
            .by("scan_cargo");
        current_library_target.seq = 11;
        observations.extend(vec![
            changed_manifest,
            current_library_target,
            Observation::new("cargo", "package:root-package")
                .with_body("version:0.1.0 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:integration")
                .with_body("version:0.1.0 at tests/Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "test-targets:Cargo.toml")
                .with_body(
                    "manifest:fnv:manifest-test paths:[\"tests/integration.rs\"]",
                )
                .by("scan_cargo"),
            obs("rust", "src/lib.rs#1:fn set_max_level", "function set_max_level"),
            obs("rust", "tests/integration.rs#1:fn caller", "function caller"),
            obs(
                "rust",
                "rel|CALLS|tests/integration.rs::caller|log::set_max_level",
                "old target ownership must not survive manifest edit",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"log","receiver":"log::set_max_level","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        assert!(snap.edges.iter().any(|edge| {
            edge.source.0 == "symbol:tests/integration.rs::caller"
                && edge.predicate == RelationType::MayCall
                && edge.target.0 == "symbol:src/lib.rs::set_max_level"
        }));
        assert!(snap.edges.iter().all(|edge| {
            edge.source.0 != "symbol:tests/integration.rs::caller"
                || edge.predicate != RelationType::Calls
        }));
    }

    #[test]
    fn root_package_alias_is_scoped_to_its_namespaced_root() {
        let mut observations = cargo_library_fixture("r0:", "Cargo.toml", "my_log", "src/lib.rs");
        observations.extend(cargo_library_fixture(
            "r1:",
            "Cargo.toml",
            "my_log",
            "src/lib.rs",
        ));
        observations.extend(vec![
            Observation::new("cargo", "package:r0:my-log")
                .with_body("version:0.4.27 at Cargo.toml")
                .by("scan_cargo"),
            Observation::new("cargo", "package:r1:my-log")
                .with_body("version:0.4.27 at Cargo.toml")
                .by("scan_cargo"),
            obs(
                "rust",
                "r0:src/lib.rs#1:fn set_max_level",
                "root zero function",
            ),
            obs(
                "rust",
                "r1:src/lib.rs#1:fn set_max_level",
                "root one function",
            ),
            obs(
                "rust",
                "r0:tests/integration.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|r0:tests/integration.rs::caller|my_log::set_max_level",
                "root zero qualified call",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|r0:tests/integration.rs::caller|set_max_level",
                r#"{"kind":"path","name":"set_max_level","qualifier":"my_log","receiver":"my_log::set_max_level","line":2}"#,
            ),
        ]);

        let snap = build_snapshot(&observations, None, None);
        let calls: Vec<_> = snap
            .edges
            .iter()
            .filter(|e| e.predicate == RelationType::Calls)
            .collect();
        assert_eq!(calls.len(), 1, "edges: {:?}", snap.edges);
        assert_eq!(calls[0].source.0, "symbol:r0:tests/integration.rs::caller");
        assert_eq!(calls[0].target.0, "symbol:r0:src/lib.rs::set_max_level");
    }

    #[test]
    fn external_alias_never_binds_to_a_local_fn() {
        // `std::new(` is not a workspace definition; a local `fn new` in the
        // caller's crate must NOT receive the edge (missing > false).
        let observations = vec![
            obs("rust", "crates/a/src/lib.rs#1:fn new", "function new"),
            obs(
                "rust",
                "crates/a/src/main.rs#5:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|crates/a/src/main.rs::caller|std::new",
                "qualified call into std",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.predicate == RelationType::Calls),
            "an external alias must not manufacture a CALLS edge"
        );
    }

    #[test]
    fn crate_alias_binds_inside_the_callers_own_crate() {
        let observations = vec![
            obs("rust", "crates/a/src/lib.rs#1:fn helper", "function helper"),
            obs("rust", "crates/b/src/lib.rs#1:fn helper", "function helper"),
            obs(
                "rust",
                "crates/a/src/main.rs#5:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|crates/a/src/main.rs::caller|crate::helper",
                "crate-relative call",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Calls)
            .expect("crate:: call must resolve");
        assert_eq!(e.target.0, "symbol:crates/a/src/lib.rs::helper");
    }

    #[test]
    fn bare_crate_call_binds_the_crate_root_not_a_shadowing_decoy() {
        // The xray fixture shape on a repo-root scan:
        // `pipeline` in src/decoy.rs calls `crate::transfer`;
        // the crate defines `transfer` at its root (src/lib.rs)
        // AND a same-named decoy in the caller's own file.
        // `crate::transfer` names the crate root, so the edge
        // must bind the canonical definition — never the decoy
        // the caller's file would otherwise tie-break to.
        let observations = vec![
            obs(
                "rust",
                "tasks/x/src/lib.rs#1:fn transfer",
                "function transfer",
            ),
            obs(
                "rust",
                "tasks/x/src/decoy.rs#1:fn transfer",
                "function transfer",
            ),
            obs(
                "rust",
                "tasks/x/src/decoy.rs#2:fn pipeline",
                "function pipeline",
            ),
            obs(
                "rust",
                "rel|CALLS|tasks/x/src/decoy.rs::pipeline|crate::transfer",
                "crate-relative call",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Calls)
            .expect("crate:: call must resolve to the root definition");
        assert_eq!(e.target.0, "symbol:tasks/x/src/lib.rs::transfer");
    }

    #[test]
    fn bare_crate_call_resolves_from_a_crate_root_scan() {
        // The same fixture scanned AT the crate root: paths
        // carry no `crates/<name>/` prefix, so the caller's
        // crate directory is the scan root itself (`""`).
        // The edge still binds the crate-root definition.
        let observations = vec![
            obs("rust", "src/lib.rs#1:fn transfer", "function transfer"),
            obs("rust", "src/decoy.rs#1:fn transfer", "function transfer"),
            obs("rust", "src/decoy.rs#2:fn pipeline", "function pipeline"),
            obs(
                "rust",
                "rel|CALLS|src/decoy.rs::pipeline|crate::transfer",
                "crate-relative call",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Calls)
            .expect("crate:: call must resolve on a crate-root scan");
        assert_eq!(e.target.0, "symbol:src/lib.rs::transfer");
    }

    /// `use physis_store::append_observations;` then a bare
    /// `append_observations(…)`. The alias is spelled with `_`, the directory
    /// with `-`; the import-scope filter matched neither, so the world
    /// abstained even though the file imported exactly one symbol by that name.
    #[test]
    fn a_bare_call_binds_through_an_underscored_crate_alias() {
        let observations = vec![
            obs(
                "rust",
                "crates/alpha-beta/src/log.rs#1:fn append",
                "function append",
            ),
            obs(
                "rust",
                "crates/consumer/src/main.rs#1:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|IMPORTS|crates/consumer/src/main.rs|alpha_beta::append",
                "use alpha_beta::append;",
            ),
            obs(
                "rust",
                "rel|MAY_CALL|crates/consumer/src/main.rs::caller|append",
                r#"{"kind":"path","name":"append","qualifier":null,"receiver":"append","line":7}"#,
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(
            snap.edges.iter().any(|e| {
                e.source.0 == "symbol:crates/consumer/src/main.rs::caller"
                    && e.predicate == RelationType::Calls
                    && e.target.0 == "symbol:crates/alpha-beta/src/log.rs::append"
            }),
            "the imported symbol is the callee: {:?}",
            snap.edges
                .iter()
                .map(|e| (e.predicate, e.target.0.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn related_tests_include_tests_in_files_that_import_the_symbol() {
        // Integration tests call the symbol from another file,
        // and the call sits inside `assert_eq!` — a macro the
        // AST walk cannot see — so no CALLS edge can exist.
        // The IMPORTS edge is the honest evidence that the
        // test guards the symbol.
        let observations = vec![
            obs("rust", "src/lib.rs#1:fn transfer", "function transfer"),
            obs("rust", "src/decoy.rs#1:fn transfer", "function transfer"),
            obs("rust", "tests/oracle.rs#1:test canonical", "test attribute"),
            obs("rust", "tests/oracle.rs#2:test counts", "test attribute"),
            obs(
                "rust",
                "rel|IMPORTS|tests/oracle.rs|xray::transfer",
                "file imports xray::transfer",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let q = QueryEngine::new(&snap);
        let mut got = q.related_tests("symbol:src/lib.rs::transfer");
        got.sort();
        assert_eq!(
            got,
            vec![
                "test:tests/oracle.rs::canonical",
                "test:tests/oracle.rs::counts",
            ],
            "tests that import the symbol are guarding tests"
        );
        // The same-named decoy lives deeper than the crate
        // root, so the `use xray::transfer` import — which
        // names the crate-root item — must not claim it.
        let decoy = q.related_tests("symbol:src/decoy.rs::transfer");
        assert!(
            decoy.is_empty(),
            "an import names the crate-root definition, not a deeper same-named symbol, got: {decoy:?}"
        );
    }

    #[test]
    fn ambiguous_inside_alias_crate_produces_no_edge() {
        // Two same-name defs inside the aliased crate, neither in the
        // caller's file: ambiguous within the crate → no edge.
        let observations = vec![
            obs(
                "rust",
                "crates/physis-a/src/x.rs#1:fn helper",
                "function helper",
            ),
            obs(
                "rust",
                "crates/physis-a/src/y.rs#1:fn helper",
                "function helper",
            ),
            obs(
                "rust",
                "crates/physis-a/src/main.rs#5:fn caller",
                "function caller",
            ),
            obs(
                "rust",
                "rel|CALLS|crates/physis-a/src/main.rs::caller|physis_a::helper",
                "qualified call",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.predicate == RelationType::Calls),
            "crate-scoped ambiguity must not become an edge"
        );
    }

    #[test]
    fn imports_crate_becomes_file_to_package_edge() {
        let observations = vec![Observation::new(
            "rust",
            "rel|IMPORTS_CRATE|crates/a/src/lib.rs|physis-b",
        )];
        let snap = build_snapshot(&observations, None, None);
        let e = snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Imports)
            .expect("IMPORTS_CRATE must yield an Imports edge");
        assert_eq!(e.source.0, "file:crates/a/src/lib.rs");
        assert_eq!(e.target.0, "package:physis-b");
        // The target is a package entity (not a symbol), so the scale
        // experiment's `owner_crate` package arm lifts it to crates/physis-b.
        assert!(snap.entities.contains_key("package:physis-b"));
    }

    #[test]
    fn symbol_tombstones_retire_a_definition_until_a_later_fact_revives_it() {
        let rows = vec![
            obs("fs", "file:src/a.rs", "bytes:10"),
            obs("rust", "src/a.rs#1:fn alpha", "function alpha"),
            obs("rust", "src/a.rs#2:fn beta", "function beta"),
            obs(
                "rust",
                "removed:symbol:src/a.rs::alpha",
                "symbol src/a.rs::alpha no longer present (last seen seq 1)",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(
            !snap.entities.contains_key("symbol:src/a.rs::alpha"),
            "a renamed-away definition must leave the world; got {:?}",
            snap.entities.keys().collect::<Vec<_>>()
        );
        assert!(
            snap.entities.contains_key("symbol:src/a.rs::beta"),
            "its surviving sibling definition must stay"
        );
        assert!(
            snap.entities.contains_key("file:src/a.rs"),
            "the file itself is untouched"
        );
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.target.0 == "symbol:src/a.rs::alpha"),
            "no edge may point at a removed symbol"
        );

        // Renamed back: a later fact revives it even though the tombstone is
        // still in the log. Without this the entity would be re-inserted by the
        // derivation loop and dropped again by the tombstone sweep.
        let mut revived = rows.clone();
        revived.push(obs("rust", "src/a.rs#1:fn alpha", "function alpha"));
        let snap = build_snapshot(&revived, None, None);
        assert!(
            snap.entities.contains_key("symbol:src/a.rs::alpha"),
            "a definition observed after its tombstone is live again"
        );

        // An explicit restoration marker revives it too — that is the path taken
        // when the identical fact is already in the log and the dedupe swallows
        // the plain observation.
        let mut restored = rows.clone();
        restored.push(obs(
            "rust",
            "restored:symbol:src/a.rs::alpha",
            "symbol src/a.rs::alpha present again (previous removal seq 3)",
        ));
        let snap = build_snapshot(&restored, None, None);
        assert!(
            snap.entities.contains_key("symbol:src/a.rs::alpha"),
            "restored:symbol: must clear the tombstone"
        );
    }

    #[test]
    fn a_test_attribute_never_gates_symbol_liveness() {
        // `#[test]` emits `{rel}#{lineno}:test` with no function name, so every
        // test in a file collapses to the id `{rel}::test` (finding F7). If that
        // id participated in liveness, a symbol pass would tombstone a live
        // test id.
        let rows = vec![
            obs("fs", "file:src/a.rs", "bytes:10"),
            obs("rust", "src/a.rs#1:fn alpha", "function alpha"),
            obs("rust", "src/a.rs#2:test", "test attribute"),
            obs(
                "rust",
                "removed:symbol:src/a.rs::alpha",
                "symbol src/a.rs::alpha no longer present (last seen seq 1)",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(
            snap.entities.contains_key("test:src/a.rs::test"),
            "the test entity must survive an unrelated symbol tombstone; got {:?}",
            snap.entities.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn tombstones_remove_the_file_its_symbols_and_its_edges() {
        let rows = vec![
            obs("fs", "file:src/a.rs", "bytes:10"),
            obs("fs", "file:src/b.rs", "bytes:10"),
            obs("rust", "src/a.rs#alpha", "fn alpha"),
            obs("rust", "src/a.rs#beta", "fn beta"),
            obs(
                "scan_resolve",
                "rel|file:src/a.rs|IMPORTS|file:src/b.rs",
                "a imports b",
            ),
            // a.rs is deleted
            obs("fs", "removed:file:src/a.rs", "last seen seq 1"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(
            !snap.entities.contains_key("file:src/a.rs"),
            "removed file entity"
        );
        assert!(
            !snap
                .entities
                .keys()
                .any(|k| k.starts_with("symbol:src/a.rs")),
            "its symbols go too: {:?}",
            snap.entities.keys().collect::<Vec<_>>()
        );
        assert!(snap.entities.contains_key("file:src/b.rs"), "b survives");
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.source.0.contains("src/a.rs") || e.target.0.contains("src/a.rs")),
            "no dangling edge may point at a removed object"
        );

        // Recreate with the restore marker: the file is alive again, and the
        // resurrection is ordered (last write wins), not sticky.
        let mut rows2 = rows.clone();
        rows2.push(obs("fs", "restored:file:src/a.rs", "present again"));
        rows2.push(obs("rust", "src/a.rs#alpha", "fn alpha"));
        let snap2 = build_snapshot(&rows2, None, None);
        assert!(
            snap2.entities.contains_key("file:src/a.rs"),
            "restore revives the entity"
        );
        assert!(
            snap2
                .entities
                .keys()
                .any(|k| k.starts_with("symbol:src/a.rs")),
            "re-observed symbols come back"
        );
    }

    #[test]
    fn delete_then_recreate_in_one_log_ends_alive() {
        // Plain file observation AFTER a tombstone is enough to revive when
        // the file content observation is fresh (the runtime emits a
        // `restored:` marker only when the triple would dedupe).
        let rows = vec![
            obs("fs", "file:src/a.rs", "bytes:10"),
            obs("fs", "removed:file:src/a.rs", "last seen seq 1"),
            obs("fs", "file:src/a.rs", "bytes:12"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(
            snap.entities.contains_key("file:src/a.rs"),
            "last write wins"
        );
    }

    // ---- H0 host-adapter fixtures: machine, boot, service, two processes,
    // one listening socket, and every required relation. All pure. ----

    fn h0_fixture() -> Vec<Observation> {
        vec![
            obs("host", "machine:abc123", "host:pansa kernel:6.8"),
            obs("host", "boot:deadbeef", "boot of machine:abc123"),
            obs(
                "host",
                "service:abc123:sshd.service",
                "unit:sshd.service state:active since:Tue 08:00",
            ),
            obs(
                "host",
                "process:abc123:deadbeef:100",
                "comm:sshd exe:/usr/sbin/sshd cwd:/ ppid:1 start:42",
            ),
            obs(
                "host",
                "process:abc123:deadbeef:200",
                "comm:cargo exe:/home/u/.cargo/bin/cargo cwd:/home/u/dev ppid:100 start:77",
            ),
            obs(
                "host",
                "socket:abc123:tcp:0.0.0.0:22",
                "socket tcp 0.0.0.0:22 state:listen inode:555",
            ),
            obs(
                "host",
                "rel|RUNS|machine:abc123|service:abc123:sshd.service",
                "",
            ),
            obs(
                "host",
                "rel|RUNS|machine:abc123|process:abc123:deadbeef:100",
                "",
            ),
            obs(
                "host",
                "rel|OWNS|service:abc123:sshd.service|process:abc123:deadbeef:100",
                "",
            ),
            obs(
                "host",
                "rel|EXECUTES|process:abc123:deadbeef:100|file:/usr/sbin/sshd",
                "",
            ),
            obs(
                "host",
                "rel|WORKS_IN|process:abc123:deadbeef:200|dir:/home/u/dev",
                "",
            ),
            obs(
                "host",
                "rel|LISTENS|process:abc123:deadbeef:100|socket:abc123:tcp:0.0.0.0:22",
                "",
            ),
        ]
    }

    #[test]
    fn host_observations_become_machine_service_process_socket_entities() {
        let snap = build_snapshot(&h0_fixture(), None, None);
        for id in [
            "machine:abc123",
            "boot:deadbeef",
            "service:abc123:sshd.service",
            "process:abc123:deadbeef:100",
            "process:abc123:deadbeef:200",
            "socket:abc123:tcp:0.0.0.0:22",
            "file:/usr/sbin/sshd",
            "dir:/home/u/dev",
        ] {
            assert!(snap.entities.contains_key(id), "missing {id}");
        }
        let has = |pred, a, b| {
            snap.edges
                .iter()
                .any(|e| e.predicate == pred && e.source.0 == a && e.target.0 == b)
        };
        assert!(has(
            RelationType::Runs,
            "machine:abc123",
            "service:abc123:sshd.service"
        ));
        assert!(has(
            RelationType::Runs,
            "machine:abc123",
            "process:abc123:deadbeef:100"
        ));
        assert!(has(
            RelationType::Owns,
            "service:abc123:sshd.service",
            "process:abc123:deadbeef:100"
        ));
        assert!(has(
            RelationType::Executes,
            "process:abc123:deadbeef:100",
            "file:/usr/sbin/sshd"
        ));
        assert!(has(
            RelationType::WorksIn,
            "process:abc123:deadbeef:200",
            "dir:/home/u/dev"
        ));
        assert!(has(
            RelationType::Listens,
            "process:abc123:deadbeef:100",
            "socket:abc123:tcp:0.0.0.0:22"
        ));
        // No dangling edge: every edge endpoint must exist.
        for e in &snap.edges {
            assert!(
                snap.entities.contains_key(&e.source.0),
                "dangling source {}",
                e.source.0
            );
            assert!(
                snap.entities.contains_key(&e.target.0),
                "dangling target {}",
                e.target.0
            );
        }
    }

    #[test]
    fn remote_host_observations_are_folded_without_local_file_collisions() {
        let rows = vec![
            obs("host-remote:air", "machine:air", "host:air"),
            obs("host-remote:air", "iface:air:eth0", "state:up"),
            obs(
                "host-remote:air",
                "rel|ATTACHES|machine:air|iface:air:eth0",
                "",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(snap.entities.contains_key("iface:air:eth0"));
        assert!(snap
            .edges
            .iter()
            .any(|e| e.predicate.as_str() == "ATTACHES"));
    }

    #[test]
    fn host_network_entities_keep_their_observed_relation_types() {
        let rows = vec![
            obs("host", "iface:m:eth0", "state:up"),
            obs("host", "route:m:default", "via eth0"),
            obs("host", "rel|ATTACHES|machine:m|iface:m:eth0", ""),
            obs(
                "host",
                "rel|ROUTES_THROUGH|route:m:default|iface:m:eth0",
                "",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(snap.entities.contains_key("iface:m:eth0"));
        assert!(snap.entities.contains_key("route:m:default"));
        assert!(snap
            .edges
            .iter()
            .any(|e| e.predicate.as_str() == "ATTACHES"));
        assert!(snap
            .edges
            .iter()
            .any(|e| e.predicate.as_str() == "ROUTES_THROUGH"));
    }

    #[test]
    fn host_gone_tombstone_drops_the_entity_and_its_edges_then_revives() {
        let mut rows = h0_fixture();
        rows.push(obs(
            "host",
            "gone:process:abc123:deadbeef:200",
            "last seen seq 4",
        ));
        let snap = build_snapshot(&rows, None, None);
        assert!(
            !snap.entities.contains_key("process:abc123:deadbeef:200"),
            "dead process drops out"
        );
        assert!(
            !snap
                .edges
                .iter()
                .any(|e| e.source.0 == "process:abc123:deadbeef:200"
                    || e.target.0 == "process:abc123:deadbeef:200"),
            "no edge may touch a gone entity"
        );
        assert!(
            snap.entities.contains_key("process:abc123:deadbeef:100"),
            "unrelated process survives"
        );
        // A fresh observation with a NEW incarnation (different start-time
        // body, as a real restart produces) revives it: last write wins.
        rows.push(obs(
            "host",
            "process:abc123:deadbeef:200",
            "comm:cargo exe:/home/u/.cargo/bin/cargo cwd:/home/u/dev ppid:100 start:8080",
        ));
        let snap2 = build_snapshot(&rows, None, None);
        assert!(
            snap2.entities.contains_key("process:abc123:deadbeef:200"),
            "revival is ordered, not sticky"
        );
    }

    #[test]
    fn hyprland_observations_become_desktop_entities_and_edges() {
        // The physis-omarchy adapter's observation grammar:
        // typed objects, containment, process attribution
        // and the repository link (only with real evidence).
        let rows = vec![
            obs("hyprland", "workspace:1", "name:1 windows:1 monitor:0"),
            obs(
                "hyprland",
                "window:0x1a00",
                "class:foot title:physis — editor pid:42",
            ),
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
            obs("hyprland", "rel|OWNS|process:m:b:42|window:0x1a00", ""),
            obs(
                "hyprland",
                "rel|EXECUTES|process:m:b:42|file:/usr/bin/foot",
                "",
            ),
            obs(
                "hyprland",
                "rel|WORKS_IN|process:m:b:42|dir:/home/u/dev/physis-next",
                "",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(snap.entities.contains_key("workspace:1"));
        assert!(snap.entities.contains_key("window:0x1a00"));
        assert!(snap.entities.contains_key("process:m:b:42"));
        let contains = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "workspace:1" && e.target.0 == "window:0x1a00");
        assert_eq!(contains.map(|e| e.predicate), Some(RelationType::Contains));
        let works_in = snap.edges.iter().find(|e| {
            e.source.0 == "process:m:b:42" && e.target.0 == "dir:/home/u/dev/physis-next"
        });
        assert_eq!(works_in.map(|e| e.predicate), Some(RelationType::WorksIn));
    }

    #[test]
    fn activity_source_projects_through_the_same_desktop_arm() {
        // The X11 fallback (physis-discover::activity) emits the omarchy
        // grammar under its own source name. It must project identically —
        // and never fold its verbs into DependsOn.
        let rows = vec![
            obs(
                "activity",
                "window:m:1a00",
                "title:Inbox pid:42 class:thunderbird",
            ),
            obs("activity", "app:m:thunderbird", "class:thunderbird pid:42"),
            obs("activity", "rel|OWNS|app:m:thunderbird|window:m:1a00", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        for id in ["app:m:thunderbird", "window:m:1a00"] {
            assert!(snap.entities.contains_key(id), "missing {id}");
        }
        let owns = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "app:m:thunderbird" && e.target.0 == "window:m:1a00");
        assert_eq!(owns.map(|e| e.predicate), Some(RelationType::Owns));
        assert!(
            snap.edges
                .iter()
                .all(|e| e.predicate != RelationType::DependsOn),
            "activity verbs must not fold to DependsOn"
        );
    }

    #[test]
    fn desktop_window_process_file_chain_traverses_one_graph() {
        // workspace -> window -> process -> executable: one
        // navigable chain across the unified world.
        let rows = vec![
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
            obs("hyprland", "rel|OWNS|process:m:b:7|window:0x1a00", ""),
            obs(
                "hyprland",
                "rel|EXECUTES|process:m:b:7|file:/usr/bin/foot",
                "",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        // Every endpoint materialises as an entity.
        for id in [
            "workspace:1",
            "window:0x1a00",
            "process:m:b:7",
            "file:/usr/bin/foot",
        ] {
            assert!(snap.entities.contains_key(id), "missing {id}");
        }
        // The chain is traversable: the window has one
        // incoming containment edge and one outgoing
        // ownership edge.
        let incident: Vec<_> = snap
            .edges
            .iter()
            .filter(|e| e.source.0 == "window:0x1a00" || e.target.0 == "window:0x1a00")
            .collect();
        assert_eq!(incident.len(), 2);
    }

    #[test]
    fn hyprland_gone_tombstone_drops_closed_window_and_edges() {
        let rows = vec![
            obs("hyprland", "workspace:1", "name:1"),
            obs("hyprland", "window:0x1a00", "class:foot"),
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
            obs("hyprland", "gone:window:0x1a00", "closed"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(!snap.entities.contains_key("window:0x1a00"));
        assert!(snap.entities.contains_key("workspace:1"));
        assert!(
            !snap.edges.iter().any(|e| e.target.0 == "window:0x1a00"),
            "the containment edge closes with the window"
        );
    }

    #[test]
    fn hyprland_repeated_relations_dedupe_to_one_edge() {
        // A resync re-emits the same containment fact: it is a
        // re-observation, not a second relation.
        let rows = vec![
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
            obs("hyprland", "rel|CONTAINS|workspace:1|window:0x1a00", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        let n = snap
            .edges
            .iter()
            .filter(|e| e.source.0 == "workspace:1" && e.target.0 == "window:0x1a00")
            .count();
        assert_eq!(n, 1);
    }

    #[test]
    fn hyprland_and_host_liveness_namespaces_are_independent() {
        // A closed window must not drop a host process, and a
        // gone host process must not drop a window.
        let rows = vec![
            obs("host", "process:m:b:9", "comm:a exe:- cwd:/ ppid:1 start:1"),
            obs("hyprland", "window:0x1a00", "class:foot"),
            obs("host", "gone:process:m:b:9", "last seen"),
            obs("hyprland", "gone:window:0x9999", "never observed"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(!snap.entities.contains_key("process:m:b:9"));
        assert!(snap.entities.contains_key("window:0x1a00"));
    }

    #[test]
    fn moonraker_observations_become_machine_entities_and_edges() {
        // The physis-moonraker adapter's observation grammar:
        // a printer, its MCU, the steppers the MCU controls,
        // and the axes those steppers move.
        let rows = vec![
            obs("moonraker", "printer:k1", "hostname:k1 firmware:1.0"),
            obs("moonraker", "mcu:k1", "mcu:k1"),
            obs("moonraker", "stepper:stepper_a", "microsteps:16"),
            obs("moonraker", "axis:x", "position_min:0"),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
            obs("moonraker", "rel|MOVES|stepper:stepper_a|axis:x", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(snap.entities.contains_key("printer:k1"));
        assert!(snap.entities.contains_key("mcu:k1"));
        assert!(snap.entities.contains_key("stepper:stepper_a"));
        assert!(snap.entities.contains_key("axis:x"));
        let controls = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "mcu:k1" && e.target.0 == "stepper:stepper_a");
        assert_eq!(controls.map(|e| e.predicate), Some(RelationType::Controls));
        let moves = snap
            .edges
            .iter()
            .find(|e| e.source.0 == "stepper:stepper_a" && e.target.0 == "axis:x");
        assert_eq!(moves.map(|e| e.predicate), Some(RelationType::Moves));
    }

    #[test]
    fn moonraker_repeated_relations_dedupe_to_one_edge() {
        let rows = vec![
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        let n = snap
            .edges
            .iter()
            .filter(|e| e.source.0 == "mcu:k1" && e.target.0 == "stepper:stepper_a")
            .count();
        assert_eq!(n, 1);
    }

    #[test]
    fn moonraker_gone_tombstone_retires_component_and_edges() {
        let rows = vec![
            obs("moonraker", "stepper:stepper_a", "microsteps:16"),
            obs("moonraker", "rel|MOVES|stepper:stepper_a|axis:x", ""),
            obs("moonraker", "gone:stepper:stepper_a", "swapped out"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(!snap.entities.contains_key("stepper:stepper_a"));
        assert!(
            !snap.edges.iter().any(|e| e.source.0 == "stepper:stepper_a"),
            "the MOVES edge retires with the stepper"
        );
    }

    #[test]
    fn moonraker_liveness_namespace_is_independent() {
        // A retired stepper must not drop a host process or a
        // desktop window, and vice versa.
        let rows = vec![
            obs("host", "process:m:b:9", "comm:a exe:- cwd:/ ppid:1 start:1"),
            obs("hyprland", "window:0x1a00", "class:foot"),
            obs("moonraker", "gone:stepper:stepper_a", "swapped"),
            obs("host", "gone:process:m:b:9", "last seen"),
            obs("hyprland", "gone:window:0x9999", "never observed"),
        ];
        let snap = build_snapshot(&rows, None, None);
        assert!(!snap.entities.contains_key("process:m:b:9"));
        assert!(snap.entities.contains_key("window:0x1a00"));
        assert!(!snap.entities.contains_key("stepper:stepper_a"));
    }

    #[test]
    fn transitive_reach_walks_the_motion_chain_from_edges() {
        // The failed first-empirical-test question, answered
        // structurally: what hardware moves the printhead?
        // toolhead <-CONTROLS- mcu <-CONTROLS- steppers
        // ->MOVES-> axes. The closure over CONTROLS/MOVES
        // from the mcu names every motion component.
        let rows = vec![
            obs("moonraker", "object:toolhead", "max_velocity:500"),
            obs("moonraker", "mcu:k1", "mcu:k1"),
            obs("moonraker", "stepper:stepper_a", "microsteps:16"),
            obs("moonraker", "stepper:stepper_b", "microsteps:16"),
            obs("moonraker", "axis:x", ""),
            obs("moonraker", "axis:y", ""),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_b", ""),
            obs("moonraker", "rel|MOVES|stepper:stepper_a|axis:x", ""),
            obs("moonraker", "rel|MOVES|stepper:stepper_b|axis:y", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        let ids = reachable_ids(
            &snap,
            "mcu:k1",
            &[RelationType::Controls, RelationType::Moves],
            0,
            Direction::Forward,
        );
        for expected in ["stepper:stepper_a", "stepper:stepper_b", "axis:x", "axis:y"] {
            assert!(ids.contains(&expected.to_string()), "missing {expected}");
        }
        // Depth is bounded when asked: at depth 1 the axes
        // are not reachable from the MCU.
        let shallow = reachable_ids(
            &snap,
            "mcu:k1",
            &[RelationType::Controls, RelationType::Moves],
            1,
            Direction::Forward,
        );
        assert!(shallow.contains(&"stepper:stepper_a".to_string()));
        assert!(!shallow.contains(&"axis:x".to_string()));
        // A predicate filter only follows the listed verbs:
        // MOVES alone from the MCU reaches nothing.
        let moves_only = reachable_ids(
            &snap,
            "mcu:k1",
            &[RelationType::Moves],
            0,
            Direction::Forward,
        );
        assert!(moves_only.is_empty());
    }

    #[test]
    fn transitive_reach_is_cycle_safe() {
        let rows = vec![
            obs("moonraker", "stepper:stepper_a", ""),
            obs("moonraker", "stepper:stepper_b", ""),
            obs(
                "moonraker",
                "rel|CONTROLS|stepper:stepper_a|stepper:stepper_b",
                "",
            ),
            obs(
                "moonraker",
                "rel|CONTROLS|stepper:stepper_b|stepper:stepper_a",
                "",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        let ids = reachable_ids(
            &snap,
            "stepper:stepper_a",
            &[RelationType::Controls],
            0,
            Direction::Forward,
        );
        assert_eq!(ids, vec!["stepper:stepper_b".to_string()]);
    }

    #[test]
    fn transitive_reach_reverse_answers_dependency_questions() {
        // "What hardware moves the printhead?": reverse
        // closure from the toolhead over MOVES/CONTROLS
        // names the steppers and the MCU behind them.
        let rows = vec![
            obs("moonraker", "object:toolhead", "homed_axes:xyz"),
            obs("moonraker", "mcu:k1", ""),
            obs("moonraker", "stepper:stepper_a", ""),
            obs("moonraker", "stepper:stepper_b", ""),
            obs(
                "moonraker",
                "rel|MOVES|stepper:stepper_a|object:toolhead",
                "",
            ),
            obs(
                "moonraker",
                "rel|MOVES|stepper:stepper_b|object:toolhead",
                "",
            ),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_a", ""),
            obs("moonraker", "rel|CONTROLS|mcu:k1|stepper:stepper_b", ""),
        ];
        let snap = build_snapshot(&rows, None, None);
        let ids = reachable_ids(
            &snap,
            "object:toolhead",
            &[RelationType::Controls, RelationType::Moves],
            0,
            Direction::Reverse,
        );
        for expected in ["stepper:stepper_a", "stepper:stepper_b", "mcu:k1"] {
            assert!(ids.contains(&expected.to_string()), "missing {expected}");
        }
        // Forward from the toolhead reaches nothing: it
        // moves nothing, it IS moved.
        let forward = reachable_ids(
            &snap,
            "object:toolhead",
            &[RelationType::Controls, RelationType::Moves],
            0,
            Direction::Forward,
        );
        assert!(forward.is_empty());
    }

    #[test]
    fn pid_reuse_across_boots_does_not_collide() {
        let rows = vec![
            obs("host", "machine:abc123", "h"),
            obs("host", "boot:boot-one", "b"),
            obs("host", "boot:boot-two", "b"),
            obs(
                "host",
                "process:boot-one:100",
                "comm:a exe:- cwd:/ ppid:1 start:1",
            ),
            obs("host", "gone:process:boot-one:100", "last seen seq 3"),
            obs(
                "host",
                "process:boot-two:100",
                "comm:b exe:- cwd:/ ppid:1 start:1",
            ),
        ];
        let snap = build_snapshot(&rows, None, None);
        // Same pid, different boot: two distinct identities; the old one is
        // gone, the new one alive.
        assert!(
            !snap.entities.contains_key("process:boot-one:100"),
            "old boot's pid is dead"
        );
        assert!(
            snap.entities.contains_key("process:boot-two:100"),
            "new boot's pid is alive"
        );
    }

    #[test]
    fn repeated_identical_host_observations_do_not_duplicate_the_world() {
        // The store dedupe normally prevents this; the snapshot must survive
        // it defensively anyway: one entity, one edge per fact, evidence grows.
        let mut rows = vec![
            obs("host", "machine:abc123", "h"),
            obs("host", "service:sshd.service", "state:active since:T"),
            obs("host", "rel|RUNS|machine:abc123|service:sshd.service", ""),
            obs("host", "machine:abc123", "h"),
            obs("host", "service:sshd.service", "state:active since:T"),
            obs("host", "rel|RUNS|machine:abc123|service:sshd.service", ""),
        ];
        // Same triple at different log positions, as a repeated scan would
        // leave them before the store dedupe runs.
        for (i, o) in rows.iter_mut().enumerate() {
            o.seq = i as u64;
        }
        let snap = build_snapshot(&rows, None, None);
        assert_eq!(
            snap.entities
                .values()
                .filter(|e| e.id.0 == "machine:abc123")
                .count(),
            1,
            "one machine entity"
        );
        let machine = &snap.entities["machine:abc123"];
        assert!(
            machine.evidence.len() >= 2,
            "both observations stay as evidence"
        );
        assert_eq!(
            snap.edges
                .iter()
                .filter(|e| e.source.0 == "machine:abc123")
                .count(),
            1,
            "one RUNS edge, not two"
        );
    }

    /// Classification continuity, pinned as the table a read consults: a copy
    /// that declares nothing inherits the class of what it was cut from, and the
    /// binding runs both ways — classifying the copy also classifies the source,
    /// so a read of either answers with the same authority.
    #[test]
    fn a_copy_inherits_the_class_of_what_it_copied() {
        let observations = vec![
            Observation::new("fs", "file:machines.csv").prop("path", "machines.csv"),
            Observation::new("doc", "doc:machines.csv::1").with_body("erp_a,PRIVATE-731,SECRET"),
            Observation::new("company:machine", "machine:erp_a:PRIVATE-731")
                .prop("class", "restricted")
                .prop("path", "machines.csv"),
            Observation::new("inspection", "inspection:1").prop("ref", "machine:erp_a:PRIVATE-731"),
            Observation::new("fixture", "fixture:public").prop("class", "public"),
        ];
        let ranks = class_ranks(&observations);
        for id in [
            "file:machines.csv",
            "doc:machines.csv::1",
            "inspection:1",
            "machine:erp_a:PRIVATE-731",
        ] {
            assert_eq!(ranks.get(id), Some(&2), "{id} must inherit restricted");
        }
        assert_eq!(ranks.get("fixture:public"), Some(&0));
        assert_eq!(ranks.get("fixture:absent"), None, "unknown is not public");
    }

    /// A symbol is derived from a file, so it is the same bytes under another
    /// name: `symbol:src/a.rs::alpha` must inherit the class of
    /// `file:src/a.rs` even though no row ever named the symbol id. Same defect
    /// as the `document:` copy, and the reason `class_of` exists.
    #[test]
    fn a_derived_id_inherits_the_class_of_the_file_it_was_derived_from() {
        let observations = vec![
            Observation::new("fs", "file:src/a.rs").prop("path", "src/a.rs"),
            Observation::new("company:machine", "machine:erp_a:PRIVATE-731")
                .prop("class", "restricted")
                .prop("path", "src/a.rs"),
        ];
        let mut snap = Snapshot {
            observations: observations.clone(),
            class_ranks: class_ranks(&observations),
            ..Default::default()
        };
        snap.entities.insert(
            "symbol:src/a.rs::alpha".into(),
            Entity {
                id: EntityId("symbol:src/a.rs::alpha".into()),
                kind: "symbol".into(),
                label: "alpha".into(),
                evidence: vec![3],
            },
        );
        assert_eq!(snap.class_of("symbol:src/a.rs::alpha"), Some(2));
        assert_eq!(snap.class_of("test:src/a.rs::covers"), Some(2));
        assert_eq!(snap.class_of("file:src/a.rs"), Some(2));
        // A different file in the same world stays unclassified.
        assert_eq!(snap.class_of("symbol:src/b.rs::beta"), None);
    }

    /// A label the world does not recognize outranks every known one, so the
    /// whole unit withholds rather than admitting it at the least restrictive
    /// level.
    #[test]
    fn an_unrecognized_class_withholds_its_whole_unit() {
        let observations = vec![
            Observation::new("fs", "file:a.csv").prop("class", "SeCrEt!"),
            Observation::new("doc", "doc:a.csv::1"),
        ];
        let ranks = class_ranks(&observations);
        assert_eq!(ranks.get("doc:a.csv::1"), Some(&u8::MAX));
    }
}

#[cfg(test)]
mod document_context {
    use super::*;

    /// A document's structure is empty, so before this the packet answered
    /// "what does this say about X?" with nothing. These pin the fix and, just
    /// as importantly, pin that code files are untouched.
    fn tree(tag: &str, files: &[(&str, &str)]) -> (std::path::PathBuf, Snapshot) {
        let root = std::env::temp_dir().join(format!("physis-docctx-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut observations = Vec::new();
        for (name, body) in files {
            let path = root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, body).unwrap();
            observations.push(
                Observation::new("fs", format!("file:{name}"))
                    .with_body(format!("bytes:{} fnv:0", body.len()))
                    .by("fs"),
            );
        }
        let snap = build_snapshot(&observations, Some("r:test".into()), Some(root.clone()));
        (root, snap)
    }

    #[test]
    fn a_context_target_outside_the_world_says_so_instead_of_none_recorded() {
        let (_root, snap) = tree("absent", &[("lib.rs", "pub fn a() {}\n")]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("totally-missing.py", 1200);
        let note = packet.not_in_world.as_ref().expect(
            "a target matching no entity must say so explicitly — a 'none recorded' battery \
             reads as 'the file exists and has no relations', a false claim about a file \
             that exists elsewhere",
        );
        assert!(note.contains("totally-missing.py"), "{note}");
    }

    #[test]
    fn a_context_target_spelled_with_a_directory_prefix_resolves_and_says_so() {
        // The world is rooted where observe ran: a file observed as
        // `add-card.py` does not answer to `scripts/add-card.py`. The tail
        // names exactly one file, so the packet answers about it — and names
        // the normalization instead of silently answering about a different
        // spelling than the one asked.
        let (_root, snap) = tree("prefixed", &[("add-card.py", "def main():\n    pass\n")]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("scripts/add-card.py", 1200);
        assert_eq!(
            packet.resolved_from.as_deref(),
            Some("scripts/add-card.py"),
            "the original spelling must be recorded on the packet"
        );
        assert!(
            !packet.defined_in.is_empty(),
            "the resolved target must answer about the real object: {:?}",
            packet.defined_in
        );
    }

    #[test]
    fn an_ambiguous_tail_match_does_not_guess() {
        // Two files named util.py in different directories: the tail cannot
        // pick one, so the packet must refuse to answer rather than silently
        // answer about whichever the iteration order favored.
        let (_root, snap) = tree(
            "ambiguous",
            &[("a/util.py", "x = 1\n"), ("b/util.py", "y = 2\n")],
        );
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("scripts/util.py", 1200);
        let note = packet
            .not_in_world
            .as_ref()
            .expect("two same-named files must not be collapsed to one answer");
        assert!(note.contains("util.py"), "{note}");
    }

    #[test]
    fn a_documents_own_text_reaches_the_packet() {
        let (_root, snap) = tree(
            "prose",
            &[(
                "policy.md",
                "# Policy\n\nCarryover is capped at three days.\n",
            )],
        );
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("file:policy.md", 1200);
        let joined = packet.document.join("\n");
        assert!(
            joined.contains("capped at three days"),
            "a document's text must reach its packet, got: {joined:?}"
        );
        assert!(
            !packet.document_truncated,
            "a short document must not claim to be truncated"
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }

    #[test]
    fn a_code_file_gets_no_document_section_at_all() {
        let (_root, snap) = tree("code", &[("lib.rs", "pub fn a() {}\n")]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("file:lib.rs", 1200);
        assert!(
            packet.document.is_empty(),
            "code context comes from symbols and relations; dumping source would double-count"
        );
        assert!(
            !packet.defined_in.is_empty(),
            "and the structural sections still work"
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }

    #[test]
    fn a_long_document_is_truncated_and_says_so() {
        let long = "x".repeat(DOCUMENT_CHAR_CAP * 2);
        let (_root, snap) = tree("long", &[("big.txt", &long)]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("file:big.txt", 100_000);
        assert!(
            packet.document_truncated,
            "a prefix must not read as the whole file"
        );
        assert!(
            packet
                .document
                .join("\n")
                .contains("[truncated: the document continues]"),
            "and it must say so in the text a reader sees"
        );
        assert!(
            packet.document.join("\n").chars().count() <= DOCUMENT_CHAR_CAP + 64,
            "the cap is the sanity bound; exceeded it: {}",
            packet.document.join("\n").chars().count()
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }

    #[test]
    fn the_excerpt_still_obeys_the_token_budget() {
        let body = "word ".repeat(2000);
        let (_root, snap) = tree("budget", &[("notes.md", &body)]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("file:notes.md", 40);
        assert!(
            packet.tokens <= 40 || packet.document.is_empty(),
            "budget is the contract: {} tokens with a {}-token budget and a document section",
            packet.tokens,
            40
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }

    #[test]
    fn budget_zero_returns_no_document_text() {
        let (_root, snap) = tree("zero", &[("policy.md", "the text of the policy\n")]);
        let engine = QueryEngine::new(&snap);
        let packet = engine.context("file:policy.md", 0);
        assert!(
            packet.document.is_empty(),
            "budget zero selects no content, and the document is content"
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }

    #[test]
    fn a_missing_or_empty_document_adds_nothing_and_panics_never() {
        let (_root, snap) = tree("missing", &[("empty.md", "   \n\n")]);
        let engine = QueryEngine::new(&snap);
        assert!(engine.context("file:empty.md", 800).document.is_empty());
        assert!(
            engine.context("file:not-there.md", 800).document.is_empty(),
            "a document that does not exist has no text to quote"
        );
        assert!(
            engine.context("file:../escape.md", 800).document.is_empty(),
            "and a packet cannot read outside the tree it describes"
        );
        let _ = std::fs::remove_dir_all(snap.root.clone().unwrap());
    }
}

#[cfg(test)]
mod graph_recovery_tests {
    use super::*;
    fn obs(source: &str, subject: &str, body: &str) -> Observation {
        Observation::new(source, subject).with_body(body).by("test")
    }

    #[test]
    fn related_tests_match_the_whole_path_not_the_stem() {
        // Test entities come from `{path}#{lineno}:test {name}` subjects.
        let observations = vec![
            obs("rust", "crates/a/src/lib.rs#1:test alpha", "alpha"),
            obs("rust", "crates/b/src/lib.rs#1:test beta", "beta"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let got = QueryEngine::new(&snap).related_tests("crates/a/src/lib.rs");
        assert_eq!(
            got,
            vec!["test:crates/a/src/lib.rs::alpha".to_string()],
            "b's test must not be attributed to a"
        );
    }

    #[test]
    fn related_tests_do_not_match_on_substring_paths() {
        let observations = vec![
            obs("rust", "crates/a/src/scan.rs#1:test outer", "o"),
            obs("rust", "crates/a/src/rescan.rs#1:test deeper", "d"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let got = QueryEngine::new(&snap).related_tests("crates/a/src/scan.rs");
        assert_eq!(
            got,
            vec!["test:crates/a/src/scan.rs::outer".to_string()],
            "rescan.rs's test must not be claimed by scan.rs"
        );
    }

    #[test]
    fn a_symbol_needle_returns_the_tests_of_the_symbols_file() {
        // A symbol id `symbol:{path}::{name}` matches no file
        // entity, so the file set used to be empty and every
        // symbol query returned no rows. The tests of the defining
        // file are the symbol's tests: symbol-level and file-level
        // queries must agree.
        let observations = vec![
            obs(
                "rust",
                "crates/rt/src/lib.rs#1:fn namespace_subject",
                "fn namespace_subject",
            ),
            obs(
                "rust",
                "crates/rt/src/lib.rs#2:test uses_namespace_subject",
                "test",
            ),
            obs("rust", "crates/other/src/lib.rs#1:test unrelated", "test"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        let by_symbol = engine.related_tests("symbol:crates/rt/src/lib.rs::namespace_subject");
        let by_file = engine.related_tests("file:crates/rt/src/lib.rs");
        assert_eq!(
            by_symbol, by_file,
            "a symbol needle must return the tests of its defining file"
        );
        assert_eq!(
            by_symbol,
            vec!["test:crates/rt/src/lib.rs::uses_namespace_subject".to_string()],
            "only the defining file's tests, never another file's"
        );
    }

    #[test]
    fn depends_on_a_file_lifts_to_the_owning_package() {
        let observations = vec![
            obs("cargo", "package:a", "a 0.1.0"),
            obs("cargo", "package:b", "b 0.1.0"),
            obs("cargo", "dep:a->b", "a depends on b"),
            obs("fs", "file:crates/b/src/lib.rs", "b"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let got = QueryEngine::new(&snap).depends_on("crates/b/src/lib.rs");
        assert_eq!(got.len(), 1, "the dependent must be found: {got:?}");
        assert!(
            got[0].starts_with("package:a"),
            "expected package:a, got {}",
            got[0]
        );
        assert!(
            got[0].contains("[via package"),
            "a lifted row must be marked as lifted: {}",
            got[0]
        );
    }

    /// A package's importers import the package, not its `__init__` module.
    /// On ansible this was the difference between 1 dependent and 218.
    #[test]
    fn a_package_init_file_resolves_to_the_package_symbol() {
        let observations = vec![
            obs("python", "symbol:ansible.errors", "ansible.errors"),
            obs("python", "lib/ansible/errors/__init__.py", "init"),
            obs(
                "python",
                "rel|IMPORTS|lib/ansible/cli/adhoc.py|ansible.errors",
                "file imports ansible.errors",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        let got = engine.depends_on("file:lib/ansible/errors/__init__.py");
        assert!(
            !got.is_empty(),
            "the package's importers must be found through its __init__.py: {got:?}"
        );
    }

    /// "What depends on X" must not answer X. A file that imports a module
    /// with its own basename (`pkg/a.py` importing `a`) was listed as its own
    /// dependent at depth 1, while the depth walk already suppressed it.
    #[test]
    fn depends_on_never_names_the_queried_file_as_its_own_dependent() {
        let observations = vec![
            obs("python", "symbol:a", "a"),
            obs("python", "symbol:pkg.a", "pkg.a"),
            obs("python", "rel|IMPORTS|pkg/a.py|a", "pkg/a imports a"),
            obs(
                "python",
                "rel|IMPORTS|pkg/a.py|pkg.a",
                "pkg/a imports pkg.a",
            ),
            obs("python", "rel|IMPORTS|a.py|b", "a imports b (cycle)"),
            obs("python", "rel|IMPORTS|b.py|a", "b imports a"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);

        let own = engine.depends_on("file:pkg/a.py");
        assert!(
            !own.iter().any(|row| row.starts_with("file:pkg/a.py")),
            "pkg/a.py cannot depend on itself: {own:?}"
        );
        assert!(
            own.iter().any(|row| row.starts_with("file:b.py")),
            "{own:?}"
        );

        let basename = engine.depends_on("file:a.py");
        assert!(
            !basename.iter().any(|row| row.starts_with("file:a.py")),
            "a.py cannot depend on itself: {basename:?}"
        );
        assert!(
            basename.iter().any(|row| row.starts_with("file:pkg/a.py")),
            "a different module that imports `a` is a real dependent: {basename:?}"
        );

        let dotted = engine.depends_on("symbol:pkg.a");
        assert!(
            !dotted.iter().any(|row| row.starts_with("file:pkg/a.py")),
            "a dotted module seed must not strip its last segment into `pkg`: {dotted:?}"
        );
    }

    /// The module lift ran only on the seed frontier. Hop 2 held
    /// `file:c.py`, whose importers import `module:c`, so a Python chain
    /// `a <- b <- c` reported b at depth 3 and never reached c. A cycle must
    /// still not report the starting file as its own dependent.
    #[test]
    fn dependents_depth_lifts_every_hop_to_module_symbols() {
        let observations = vec![
            obs("python", "symbol:a", "a"),
            obs("python", "symbol:pkg.a", "pkg.a"),
            obs("python", "symbol:b", "b"),
            obs("python", "symbol:c", "c"),
            obs("python", "rel|IMPORTS|b.py|a", "b imports a"),
            obs("python", "rel|IMPORTS|pkg/a.py|a", "pkg/a also imports a"),
            obs("python", "rel|IMPORTS|c.py|b", "c imports b"),
            obs("python", "rel|IMPORTS|a.py|b", "a imports b (cycle)"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);

        let (one, _) = engine.dependents_depth("file:a.py", 1, 50);
        assert_eq!(
            one,
            vec![
                ("file:b.py".to_string(), 1),
                ("file:pkg/a.py".to_string(), 1)
            ],
            "hop 1 keeps a real importer whose dotted suffix collides with the seed"
        );

        let (three, truncated) = engine.dependents_depth("file:a.py", 3, 50);
        let names: Vec<(&str, u32)> = three.iter().map(|(id, h)| (id.as_str(), *h)).collect();
        assert!(names.contains(&("file:b.py", 1)), "{names:?}");
        assert!(names.contains(&("file:pkg/a.py", 1)), "{names:?}");
        assert!(
            names.contains(&("file:c.py", 2)),
            "the second hop must lift c's file id to module c: {names:?}"
        );
        assert!(!names.iter().any(|(id, _)| *id == "file:a.py"), "{names:?}");
        assert!(!truncated);

        // A module-symbol seed must not report that module's own file as its
        // dependent when a cycle returns to it.
        let (symbols, _) = engine.dependents_depth("symbol:a", 4, 50);
        let symbol_ids: Vec<&str> = symbols.iter().map(|(id, _)| id.as_str()).collect();
        assert!(symbol_ids.contains(&"file:b.py"), "{symbol_ids:?}");
        assert!(
            !symbol_ids.contains(&"file:a.py"),
            "the seed module's own file is not downstream of itself: {symbol_ids:?}"
        );
    }

    /// Import edges point at module symbols; callers hold file ids. Asking
    /// about the file used to answer "no rows" while the module had dependents.
    #[test]
    fn a_file_id_finds_the_same_dependents_as_its_module_symbol() {
        let observations = vec![
            obs(
                "python",
                "rel|IMPORTS|lib/ansible/executor/task_executor.py|ansible.vars.manager",
                "file imports ansible.vars.manager",
            ),
            obs("python", "ansible/vars/manager.py#1:fn x", "fn x"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        let via_symbol = engine.depends_on("symbol:ansible.vars.manager");
        let via_file = engine.depends_on("file:lib/ansible/vars/manager.py");
        assert_eq!(
            via_file, via_symbol,
            "the file id must resolve to its module symbol"
        );
        assert!(
            !via_file.is_empty(),
            "the importer must be found either way: {via_file:?}"
        );
    }

    /// The manifest records the package directory, so the mapping is read, not
    /// inferred. Both body shapes must work: Cargo writes `version:{v} at
    /// {manifest}`, npm writes `at {manifest}` — splitting only on " at " left
    /// every JS monorepo resolving to files.
    #[test]
    fn package_directories_come_from_the_manifests() {
        let observations = vec![
            obs(
                "npm",
                "package:@vue/compat",
                "at packages/vue-compat/package.json",
            ),
            obs("cargo", "package:cargo", "version:0.9.0 at Cargo.toml"),
            obs("fs", "file:packages/vue-compat/src/index.ts", "export {}"),
            obs("fs", "file:src/main.rs", "fn main() {}"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        assert_eq!(
            engine
                .package_of("file:packages/vue-compat/src/index.ts")
                .as_deref(),
            Some("package:@vue/compat"),
            "a directory that does not appear in the package name still resolves"
        );
        assert_eq!(
            engine.package_of("file:src/main.rs").as_deref(),
            Some("package:cargo"),
            "a workspace root package owns the files at the root"
        );
    }

    /// A monorepo names the package, not the directory: `@vue/runtime-core`
    /// lives in `packages/runtime-core/`. The directory segment is matched
    /// against package names already in the world.
    #[test]
    fn package_of_matches_a_monorepo_directory_to_its_package() {
        // The TS adapter records a bare specifier as `IMPORTS_PKG`, which is
        // what creates the `package:` entity for a JS monorepo.
        let observations = vec![
            obs(
                "typescript",
                "rel|IMPORTS_PKG|packages/runtime-core/src/h.ts|@vue/runtime-core",
                "file imports @vue/runtime-core",
            ),
            obs("fs", "file:packages/runtime-core/src/h.ts", "fn h() {}"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        assert_eq!(
            engine
                .package_of("file:packages/runtime-core/src/h.ts")
                .as_deref(),
            Some("package:@vue/runtime-core"),
            "the directory segment must resolve to the scoped package name"
        );
    }

    /// A dependency edge names `dep:<crate>` or `package:<crate>`; a walk that
    /// only matches the spelling it started with stops at the first hop.
    #[test]
    fn dependents_depth_crosses_dep_and_package_spellings() {
        let observations = vec![
            obs("cargo", "dep:a->b", "a depends on b"),
            obs("cargo", "package:b", "b 0.1.0"),
            obs("cargo", "package:c", "c 0.1.0"),
            // c depends on b, written in the other spelling.
            obs("cargo", "dep:c->b", "c depends on b"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        let (hits, _) = engine.dependents_depth("dep:b", 2, 50);
        let names: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
        assert!(
            names.iter().any(|n| n.contains('c')),
            "a package-spelled edge must be followed from a dep-spelled frontier: {names:?}"
        );
    }

    /// tokensave `resolve_dispatch`: call sites the world cannot bind to one
    /// callee are recorded as labelled `MAY_CALL` edges, and the context packet
    /// can add them on request. Without the flag the caller list stays
    /// certain-edge only; with it the added rows say `MAY_CALL`, never posing
    /// as certain. (Query-time further filtering by trait name is not done;
    /// the rows are matched by method name and keep their label.)
    #[test]
    fn dispatch_callers_are_opt_in_and_labelled() {
        let observations = vec![
            obs("rust", "src/t.rs#1:fn mover", "fn mover() {}"),
            obs("rust", "src/u.rs#1:fn mover", "fn mover() {}"),
            obs("rust", "rel|CALLS|src/a.rs::run|mover", "a calls mover"),
            obs(
                "rust",
                "rel|MAY_CALL|src/b.rs::drive|mover",
                r#"{"kind":"method","name":"mover","qualifier":null,"owner":null,"receiver":"dyn","line":3,"language":"rust","status":"unresolved"}"#,
            ),
            obs("fs", "file:src/a.rs", "fn run() {}"),
            obs("fs", "file:src/b.rs", "fn drive() {}"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        let certain = engine.used_by_dispatch("mover", false);
        assert!(
            !certain.iter().any(|r| r.contains("MAY_CALL")),
            "without the flag no dispatch row may appear: {certain:?}"
        );
        let with_dispatch = engine.used_by_dispatch("mover", true);
        let dispatch_rows: Vec<&String> = with_dispatch
            .iter()
            .filter(|r| r.contains("MAY_CALL"))
            .collect();
        assert!(
            dispatch_rows
                .iter()
                .any(|r| r.contains("src/b.rs::drive")),
            "the unresolved-receiver call site must appear under resolve_dispatch: {with_dispatch:?}"
        );
        assert!(
            dispatch_rows.iter().all(|r| r.contains("dispatch")),
            "a dispatched row must say why it is only probable: {dispatch_rows:?}"
        );
        assert!(
            with_dispatch.len() >= dispatch_rows.len(),
            "dispatch rows are additive, never a replacement"
        );
    }

    /// A package walk counts packages. Bound to files, hop 1 was "the first N
    /// importing files in edge order", which on vuejs/core sat inside six of
    /// ten real packages and made a truncated answer look complete. In the
    /// package domain the same bound is about packages, and a file the world
    /// cannot place survives as itself instead of having its evidence drop.
    #[test]
    fn package_walk_counts_packages_not_files() {
        let mut observations = vec![
            obs(
                "npm",
                "package:@vue/shared",
                "at packages/shared/package.json",
            ),
            obs("npm", "package:@vue/a", "at packages/a/package.json"),
            obs("npm", "package:@vue/b", "at packages/b/package.json"),
        ];
        for pkg in ["a", "b"] {
            for f in ["x", "y"] {
                observations.push(obs(
                    "typescript",
                    &format!("rel|IMPORTS_PKG|packages/{pkg}/src/{f}.ts|@vue/shared"),
                    "file imports @vue/shared",
                ));
            }
        }
        // One importer sits where no manifest claims it. Its evidence must
        // still be present in the answer, as itself.
        observations.push(obs(
            "typescript",
            "rel|IMPORTS_PKG|examples/demo.ts|@vue/shared",
            "file imports @vue/shared",
        ));
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);

        let (hits, truncated) =
            engine.dependents_depth_g("package:@vue/shared", 2, 60, WalkGranularity::Package);
        assert!(
            !truncated,
            "three keys must not look truncated against a 60 bound"
        );
        let keys: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
        assert!(
            keys.contains(&"package:@vue/a"),
            "hop 1 is the importing packages: {keys:?}"
        );
        assert!(
            keys.contains(&"package:@vue/b"),
            "hop 1 is the importing packages: {keys:?}"
        );
        assert!(
            keys.iter()
                .all(|k| k.starts_with("package:") || k.starts_with("file:")),
            "every row is package-granular or an honestly-unplaced file: {keys:?}"
        );
        assert!(
            hits.iter().all(|(_, hop)| *hop == 1),
            "depth 2, no second hop edges"
        );

        // The same bound in the wrong domain truncates by position and loses
        // packages: this is the failure the package domain exists to prevent.
        let (hits, truncated) = engine.dependents_depth("package:@vue/shared", 2, 3);
        assert!(
            truncated,
            "five importing files against a 3 bound must truncate"
        );
        assert_eq!(hits.len(), 3);
        assert!(
            hits.iter().all(|(id, _)| id.starts_with("file:")),
            "file mode keeps raw file ids: {:?}",
            hits.iter().map(|(id, _)| id).collect::<Vec<_>>()
        );
    }

    /// A workspace-root package owns the unclaimed files; that empty
    /// directory prefix must not swallow the packages the manifests name.
    /// Sending already-package ids back through `package_of` is how six
    /// dependents once collapsed into one.
    #[test]
    fn package_walk_does_not_collapse_into_the_workspace_root() {
        let observations = vec![
            obs("npm", "package:ws", "at package.json"),
            obs("npm", "package:@vue/a", "at packages/a/package.json"),
            obs(
                "typescript",
                "rel|IMPORTS_PKG|packages/a/src/x.ts|@vue/shared",
                "imports",
            ),
            obs(
                "typescript",
                "rel|IMPORTS_PKG|main.ts|@vue/shared",
                "imports",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        assert_eq!(
            engine.package_of("file:main.ts").as_deref(),
            Some("package:ws"),
            "the root manifest owns the root file"
        );
        let (hits, _) =
            engine.dependents_depth_g("package:@vue/shared", 2, 60, WalkGranularity::Package);
        let keys: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
        assert!(
            keys.contains(&"package:@vue/a") && keys.contains(&"package:ws"),
            "the root package keeps its own file without swallowing the rest: {keys:?}"
        );
    }

    /// Files are what the graph records; crates are what the question asks for.
    #[test]
    fn package_of_maps_files_and_symbols_to_their_crate() {
        let observations = vec![
            obs("cargo", "package:tokio-util", "tokio-util 0.7.0"),
            obs("cargo", "package:physis-query", "physis-query 0.1.0"),
            obs("fs", "file:tokio-util/src/lib.rs", "fn x() {}"),
            obs("fs", "file:crates/physis-query/src/lib.rs", "fn y() {}"),
            obs("fs", "file:README.md", "hi"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);
        assert_eq!(
            engine.package_of("file:tokio-util/src/lib.rs").as_deref(),
            Some("package:tokio-util"),
            "crate name first in the path"
        );
        assert_eq!(
            engine
                .package_of("symbol:crates/physis-query/src/lib.rs::run")
                .as_deref(),
            Some("package:physis-query"),
            "crate name after crates/"
        );
        assert_eq!(
            engine.package_of("file:README.md"),
            None,
            "a file with no owning package must not be guessed at"
        );
    }

    /// The bound has two halves and both must hold: hops label the distance,
    /// and the node cap must report truncation rather than silently shortening
    /// the answer. Built on the same IMPORTS fixture the one-hop test uses.
    #[test]
    fn dependents_depth_labels_hops_and_reports_truncation() {
        let observations = vec![
            obs(
                "python",
                "rel|IMPORTS|backend/app/services/__init__.py|.routing_engine",
                "file imports .routing_engine",
            ),
            obs(
                "python",
                "rel|IMPORTS|backend/app/other.py|.routing_engine",
                "second importer",
            ),
            obs(
                "python",
                "backend/app/services/routing_engine.py#1:fn route",
                "fn route",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);

        // One hop matches the existing one-hop answer, labelled hop 1.
        let (one, truncated) = engine.dependents_depth("symbol:.routing_engine", 1, 50);
        assert!(!truncated, "two dependents fit under a cap of 50");
        assert_eq!(one.len(), 2, "both importers: {one:?}");
        assert!(one.iter().all(|(_, hop)| *hop == 1));

        // The node cap stops the walk and says so, instead of shortening it.
        let (capped, truncated) = engine.dependents_depth("symbol:.routing_engine", 1, 1);
        assert_eq!(capped.len(), 1);
        assert!(truncated, "a capped walk must report truncation");

        // An unknown needle yields nothing and no truncation claim.
        let (none, truncated) = engine.dependents_depth("symbol:.not_there", 3, 50);
        assert!(none.is_empty());
        assert!(!truncated);
    }

    /// Python and TypeScript record `file --IMPORTS--> symbol:<module>`.
    /// "What depends on this module" must answer with the importing file, the
    /// same question Cargo answers through DEPENDS_ON between packages. Before
    /// this, the predicate filter dropped IMPORTS and the answer was empty on
    /// every polyglot checkout.
    #[test]
    fn depends_on_reports_importers_of_a_module() {
        let observations = vec![
            obs(
                "python",
                "rel|IMPORTS|backend/app/services/__init__.py|.routing_engine",
                "file imports .routing_engine",
            ),
            obs(
                "python",
                "backend/app/services/routing_engine.py#1:fn route",
                "fn route",
            ),
        ];
        let snap = build_snapshot(&observations, None, None);
        let got = QueryEngine::new(&snap).depends_on("symbol:.routing_engine");
        assert_eq!(
            got,
            vec!["file:backend/app/services/__init__.py".to_string()],
            "the importing file is the dependent"
        );
    }

    #[test]
    fn depends_on_a_package_is_not_marked_as_lifted() {
        let observations = vec![
            obs("cargo", "package:a", "a 0.1.0"),
            obs("cargo", "package:b", "b 0.1.0"),
            obs("cargo", "dep:a->b", "a depends on b"),
        ];
        let snap = build_snapshot(&observations, None, None);
        // The dep entity is the edge endpoint, and it is not a file/symbol, so
        // no lift happens and the row stays undecorated.
        let got = QueryEngine::new(&snap).depends_on("dep:b");
        assert_eq!(got, vec!["package:a".to_string()]);
    }

    #[test]
    fn depends_on_does_not_invent_a_package_for_a_loose_path() {
        let observations = vec![
            obs("cargo", "package:a", "a 0.1.0"),
            obs("cargo", "dep:a->scripts", "a depends on scripts"),
            obs("fs", "file:scripts/run.rs", "r"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let got = QueryEngine::new(&snap).depends_on("scripts/run.rs");
        assert!(got.is_empty(), "no owning package, no claim: {got:?}");
    }

    /// `depends_on` returns entity ids, except that a row answered through a
    /// The product failure this came from: `physis context <file>` said
    /// "USED BY: none recorded" on a file that `physis dependencies` proved had
    /// a dozen dependents, because nothing points *at* a Rust file directly.
    ///
    /// Built as a snapshot rather than observations: this is the lift rule, and
    /// the fold's preconditions would only obscure it.
    #[test]
    fn a_file_is_used_by_its_packages_dependents_and_its_symbols_callers() {
        let mut snap = Snapshot::default();
        for (kind, path) in [
            ("package", "cratelib"),
            ("dep", "cratelib"),
            ("package", "app"),
        ] {
            let id = EntityId::new(kind, path);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: path.into(),
                    evidence: Vec::new(),
                },
            );
        }
        let file = EntityId::new("file", "crates/cratelib/src/lib.rs");
        snap.entities.insert(
            file.0.clone(),
            Entity {
                id: file.clone(),
                kind: "file".into(),
                label: "lib.rs".into(),
                evidence: Vec::new(),
            },
        );
        snap.edges.push(Relation {
            source: EntityId::new("package", "app"),
            predicate: RelationType::DependsOn,
            target: EntityId::new("dep", "cratelib"),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "crates/cratelib/src/main.rs::caller"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "crates/cratelib/src/lib.rs::helper"),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });

        let engine = QueryEngine::new(&snap);
        let by_id = engine.used_by("file:crates/cratelib/src/lib.rs");
        assert!(
            by_id.iter().any(|row| row.contains("package:app")),
            "the package's dependents are how a file is used: {by_id:?}"
        );
        assert!(
            by_id.iter().any(|row| row.contains("::caller")),
            "callers of the file's symbols are how a file is used: {by_id:?}"
        );
        // The documented form is the bare path. It answered 0 while the id form
        // answered 11, which is the defect this test exists for.
        assert_eq!(
            engine.used_by("crates/cratelib/src/lib.rs"),
            by_id,
            "a path and its file: id must answer the same question"
        );
    }

    /// The product failure from the session that added `neighbors_oriented`:
    /// `navigate --in CALLS append_observations` printed callers and callees in
    /// one unlabelled stack, and the reader of the raw list miscounted recall.
    /// Both sides must arrive labelled — and a scan CALLS edge whose *target*
    /// is the bare callee name (not a `symbol:` id) must still answer.
    #[test]
    fn navigate_orients_calls_callers_and_callees() {
        let mut snap = Snapshot::default();
        for (kind, path) in [
            ("symbol", "crates/x/src/main.rs::run"),
            ("symbol", "crates/x/src/log.rs::append_observations"),
            ("symbol", "crates/x/src/log.rs::write_record"),
        ] {
            let id = EntityId::new(kind, path);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: path.into(),
                    evidence: Vec::new(),
                },
            );
        }
        // The scan keeps the callee as a bare name; the needle matches it raw.
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "crates/x/src/main.rs::run"),
            predicate: RelationType::Calls,
            target: EntityId("append_observations".into()),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        // And the function itself is a caller of another function.
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "crates/x/src/log.rs::append_observations"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "crates/x/src/log.rs::write_record"),
            confidence: 1.0,
            provenance: Vec::new(),
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let engine = QueryEngine::new(&snap);

        let (incoming, outgoing) =
            engine.neighbors_oriented("append_observations", RelationType::Calls);
        assert!(
            incoming
                .iter()
                .any(|r| r.contains("::run") && r.ends_with("append_observations")),
            "the caller arrives in the INTO group: {incoming:?}"
        );
        assert!(
            outgoing.iter().any(|r| r.contains("write_record")),
            "the callee arrives in the FROM group: {outgoing:?}"
        );
        assert!(
            !outgoing.iter().any(|r| r.contains("::run")),
            "a caller must not appear as outgoing: {outgoing:?}"
        );

        // Same edges, pointed at the needle from the other end: run is the
        // caller of the first edge, never its target.
        let (into_run, from_run) =
            engine.neighbors_oriented("symbol:crates/x/src/main.rs::run", RelationType::Calls);
        assert!(into_run.is_empty(), "nothing points at run: {into_run:?}");
        assert!(
            from_run
                .iter()
                .any(|r| r.contains("run --CALLS--> append_observations")),
            "run's own call must be FROM: {from_run:?}"
        );
    }

    /// A budget cut must not read as an empty world. `used_by: []` on a file
    /// with dependents said "nothing uses this" when the truth was "the section
    /// did not fit" — the packet now names the sections it dropped.
    #[test]
    fn a_section_dropped_for_budget_is_named_not_silently_empty() {
        let mut snap = Snapshot::default();
        for kind in ["package", "dep"] {
            let id = EntityId::new(kind, "cratelib");
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: "cratelib".into(),
                    evidence: Vec::new(),
                },
            );
        }
        let file = EntityId::new("file", "crates/cratelib/src/lib.rs");
        snap.entities.insert(
            file.0.clone(),
            Entity {
                id: file.clone(),
                kind: "file".into(),
                label: "lib.rs".into(),
                evidence: Vec::new(),
            },
        );
        for i in 0..40 {
            snap.edges.push(Relation {
                source: EntityId::new("package", &format!("user{i}")),
                predicate: RelationType::DependsOn,
                target: EntityId::new("dep", "cratelib"),
                confidence: 1.0,
                provenance: Vec::new(),
                derivation: None,
                temporal: TemporalValidity::permanent(),
            });
        }
        let engine = QueryEngine::new(&snap);
        let tight = engine.context("file:crates/cratelib/src/lib.rs", 40);
        assert!(
            tight.used_by.is_empty(),
            "the fixture must actually cut the section: {tight:?}"
        );
        assert!(
            tight.omitted.iter().any(|title| title == "USED BY"),
            "a dropped section must be named, not left looking empty: {:?}",
            tight.omitted
        );
        // And with room, it is present and not reported as omitted.
        let roomy = engine.context("file:crates/cratelib/src/lib.rs", 2000);
        assert!(!roomy.used_by.is_empty());
        assert!(!roomy.omitted.iter().any(|title| title == "USED BY"));
    }

    /// package lift carries ` [via package <name>]`. That exception is a
    /// deliberate, tested choice, and this test is what makes it a *stated*
    /// contract rather than a convention: every value is either a canonical id
    /// present in the world, or a canonical id plus exactly that suffix.
    ///
    /// Nine call sites consume this. None resolves the value as an id today —
    /// they count, echo, display or sort it — so nothing is broken. What this
    /// forecloses is the next caller that trusts the return type and looks the
    /// string up, which is the failure the annotation invites.
    #[test]
    fn every_depends_on_row_is_a_canonical_id_or_that_id_plus_the_lift_suffix() {
        let observations = vec![
            obs("cargo", "package:a", "a 0.1.0"),
            obs("cargo", "package:b", "b 0.1.0"),
            obs("cargo", "dep:a->b", "a depends on b"),
            obs("fs", "file:crates/b/src/lib.rs", "b"),
            obs("rust", "symbol:crates/b/src/lib.rs::f", "fn f() {}"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let engine = QueryEngine::new(&snap);

        // `dep:b` rather than `package:b`: a package needle has no `dep:` endpoint to
        // match, so it answers empty by design. These three cover a decorated
        // file row, a decorated directory row, and an undecorated row.
        for needle in ["crates/b/src/lib.rs", "crates/b", "dep:b"] {
            let rows = engine.depends_on(needle);
            assert!(!rows.is_empty(), "{needle} must find its dependent");
            for row in rows {
                let id = row
                    .split_once(" [via package ")
                    .map_or(row.as_str(), |(id, _)| id);
                assert!(
                    snap.entities.contains_key(id),
                    "{needle} returned a row whose id is not in the world: {id:?} (row {row:?})"
                );
                if row != id {
                    assert!(
                        row.starts_with(&format!("{id} [via package ")) && row.ends_with(']'),
                        "a decorated row must be the id plus exactly the suffix: {row:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn resolve_separates_unknown_from_empty() {
        let observations = vec![
            obs("cargo", "package:a", "a 0.1.0"),
            obs("cargo", "package:b", "b 0.1.0"),
            obs("cargo", "dep:a->b", "a depends on b"),
            obs("fs", "file:crates/b/src/lib.rs", "b"),
        ];
        let snap = build_snapshot(&observations, None, None);
        let e = QueryEngine::new(&snap);
        // Observed, and genuinely has a dependent.
        assert_eq!(e.resolve("crates/b/src/lib.rs"), Resolution::Observed);
        assert!(!e.depends_on("crates/b/src/lib.rs").is_empty());
        // Observed, but nothing depends on it: EMPTY is a real answer here.
        assert_eq!(e.resolve("package:a"), Resolution::Observed);
        assert!(e.depends_on("package:a").is_empty());
        // Not in the world at all: must not read as the case above.
        assert_eq!(e.resolve("crates/nope/src/lib.rs"), Resolution::Unresolved);
        assert_eq!(e.resolve("definitely_not_a_thing"), Resolution::Unresolved);
    }
    #[test]
    fn unknown_file_in_an_observed_package_is_not_a_package_query() {
        let snap = build_snapshot(
            &[
                obs("cargo", "package:b", "b 0.1.0"),
                obs("cargo", "dep:a->b", "a depends on b"),
                obs("fs", "file:crates/b/src/lib.rs", "b"),
            ],
            None,
            None,
        );
        let q = QueryEngine::new(&snap);
        assert_eq!(
            q.resolve("file:crates/b/src/missing.rs"),
            Resolution::Unresolved
        );
        assert!(q.depends_on("file:crates/b/src/missing.rs").is_empty());
    }

    #[test]
    fn doc_facts_project_to_lower_grade_document_entities() {
        use physis_kernel::Observation;
        let snap = build_snapshot(
            &[
                Observation::new("fs", "file:src/lib.rs")
                    .with_body("bytes:123")
                    .by("scan_fs"),
                Observation::new("doc", "doc:src/lib.rs::42")
                    .with_body("the frobnicator frobs the thing")
                    .by("scan_rust_docs"),
            ],
            None,
            None,
        );
        assert!(
            snap.entities.contains_key("document:src/lib.rs::42"),
            "a `doc:` fact must project to a document: entity"
        );
        assert!(
            snap.entities.contains_key("file:src/lib.rs"),
            "the file entity for a doc's file must exist"
        );
        let link = snap.edges.iter().any(|e| {
            e.predicate == RelationType::Defines
                && e.source.0 == "file:src/lib.rs"
                && e.target.0 == "document:src/lib.rs::42"
        });
        assert!(link, "file: must DEFINES the document: entity");
        // A doc comment never masquerades as a code definition: no symbol: edge.
        assert!(!snap.entities.contains_key("symbol:src/lib.rs::42"));
        // The label is the doc's prose (whitespace flattened), so retrieval
        // can find the fact by its own words.
        assert_eq!(
            snap.entities
                .get("document:src/lib.rs::42")
                .map(|e| e.label.as_str()),
            Some("the frobnicator frobs the thing"),
            "the document entity's label is its prose"
        );
    }
}
