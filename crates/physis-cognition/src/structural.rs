//! S1c — structural state memory: turn recurring structural diffs into
//! reusable, proof-carrying operations.
//!
//! `physis-query::diff` reports *what* changed between two snapshots; it does
//! not generalize a change into something a later state can reuse. This module
//! is the bounded prototype for that gap. A [`Delta`] is the caller's scoped
//! projection of a `ChangeReport`: the crate keeps a kernel-only default
//! dependency surface, so no dependency is added and the caller maps ids
//! verbatim (`file:<rel>`, `symbol:<rel>::<name>`). [`generalize`] folds two or
//! more deltas that share a pattern into a [`StructuralTransformation`].
//!
//! A delta is expected to be *scoped* to one pattern. Ops outside the pattern
//! make it unclassifiable ([`Refusal::NotAPattern`]) instead of being silently
//! ignored — a generalization over a filtered view would claim more than it
//! observed.
//!
//! Two laws hold throughout, and both are executable rather than comments:
//!
//! - **Observed ≠ supported ≠ accepted.** [`StructuralStatus`] distinguishes
//!   them, and no status authorizes action:
//!   [`StructuralStatus::authorizes_action`] is always `false`. A structural
//!   match *proposes* a transition; verification authorizes it.
//! - **A refusal names its cause.** [`Refusal`] carries why a delta was not
//!   generalized or did not apply — an unrelated diff, a look-alike with a
//!   different target, an invalidated dependency — never a bare `None`.
//!
//! Pure: no IO, no store, no canonical writes, no model handle. Retrieval is
//! deterministic matching over typed fields, so the evaluation's model-call
//! count is zero because no model path exists here, not because it was skipped.

use std::fmt;

use serde::{Deserialize, Serialize};

// ——————————————————————————————————————
// Input: a scoped structural delta
// ——————————————————————————————————————

/// One typed component of a structural delta, phrased the way the world
/// addresses it.
///
/// `Change` is carried so a caller can be honest about a mixed diff; the
/// prototype refuses to classify a delta containing one rather than dropping
/// it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DeltaOp {
    /// An object appeared.
    Add { id: String, kind: String },
    /// An object disappeared.
    Remove { id: String, kind: String },
    /// Same identity, changed `field` (kind or label).
    Change {
        id: String,
        kind: String,
        field: String,
    },
    /// A relation appeared (`added`) or disappeared.
    Edge {
        source: String,
        predicate: String,
        target: String,
        added: bool,
    },
}

impl DeltaOp {
    fn canonical(&self) -> String {
        match self {
            DeltaOp::Add { id, kind } => format!("add\t{kind}\t{id}"),
            DeltaOp::Remove { id, kind } => format!("remove\t{kind}\t{id}"),
            DeltaOp::Change { id, kind, field } => format!("change\t{kind}\t{id}\t{field}"),
            DeltaOp::Edge {
                source,
                predicate,
                target,
                added,
            } => format!(
                "edge\t{}\t{predicate}\t{source}\t{target}",
                if *added { "add" } else { "remove" }
            ),
        }
    }
}

/// Stable, dependency-free digest of a canonical rendering (FNV-1a 64).
///
/// A fingerprint names a diff; it is not a proof of one. Two different deltas
/// colliding would make the exact-match baseline optimistic, which is why the
/// evaluation also reports the structural arm and both refusal causes.
fn digest(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// One observed change set, in the shape the world addresses it.
///
/// `ops` is sorted and deduplicated on construction so the fingerprint does not
/// depend on observation order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub fingerprint: String,
    pub ops: Vec<DeltaOp>,
}

impl Delta {
    pub fn new(mut ops: Vec<DeltaOp>) -> Self {
        ops.sort();
        ops.dedup();
        let canonical = ops
            .iter()
            .map(DeltaOp::canonical)
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            fingerprint: digest(&canonical),
            ops,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

impl From<Vec<DeltaOp>> for Delta {
    fn from(ops: Vec<DeltaOp>) -> Self {
        Delta::new(ops)
    }
}

// ——————————————————————————————————————
// Status and refusals
// ——————————————————————————————————————

/// What the evidence behind a transformation actually supports.
///
/// `Observed` = one delta seen. `Supported` = at least two independent
/// fingerprints agree on a pattern. `Retracted` = the TMS invalidated a read
/// dependency after support. None of these is `Accepted`: acceptance is a
/// derived judgement for a later layer and is deliberately not expressible
/// here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StructuralStatus {
    Observed,
    Supported,
    Retracted,
}

impl StructuralStatus {
    /// A structural match proposes a transition; verification authorizes it.
    /// This returns `false` for every status, which is the promise made
    /// executable.
    pub fn authorizes_action(self) -> bool {
        false
    }
}

impl fmt::Display for StructuralStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            StructuralStatus::Observed => "observed",
            StructuralStatus::Supported => "supported",
            StructuralStatus::Retracted => "retracted",
        };
        f.write_str(name)
    }
}

/// Why a delta was not generalized, or did not apply. Every variant is a
/// distinct, named cause: an empty answer would hide which check refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// Fewer than two independent source fingerprints.
    TooFewSources { have: usize, need: usize },
    /// The delta's operation shape does not belong to any pattern family.
    NotAPattern { reason: String },
    /// The delta's family agrees but the target fields do not.
    TargetMismatch { expected: String, found: String },
    /// Two source deltas (or pattern and candidate) disagree structurally.
    ShapeMismatch { reason: String },
    /// A precondition would not hold when the transformation is applied.
    PreconditionMiss { which: String },
    /// The TMS invalidated a read dependency; the transformation is disabled.
    InvalidatedDependency { dependency: String },
    /// The transformation is not in a state that may propose a transition.
    StatusNotSupported { status: StructuralStatus },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::TooFewSources { have, need } => {
                write!(f, "too few independent sources: {have} < {need}")
            }
            Refusal::NotAPattern { reason } => write!(f, "not a pattern: {reason}"),
            Refusal::TargetMismatch { expected, found } => {
                write!(f, "target mismatch: expected {expected}, found {found}")
            }
            Refusal::ShapeMismatch { reason } => write!(f, "shape mismatch: {reason}"),
            Refusal::PreconditionMiss { which } => write!(f, "precondition misses: {which}"),
            Refusal::InvalidatedDependency { dependency } => {
                write!(f, "invalidated dependency: {dependency}")
            }
            Refusal::StatusNotSupported { status } => {
                write!(f, "status {status} does not propose a transition")
            }
        }
    }
}

// ——————————————————————————————————————
// Pattern, preconditions, effects, obligations
// ——————————————————————————————————————

/// The structural families this prototype can learn. Each family is a
/// different typed claim about what is reusable; a delta belongs to at most
/// one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    /// One file removed and one added in the same directory and extension,
    /// with the same non-empty prefix/suffix around a rewritten middle
    /// (`old_tokens.rs` → `new_tokens.rs`).
    PathRewrite {
        dir: String,
        ext: String,
        kind: String,
        from: String,
        to: String,
    },
    /// One file added and edges of a single predicate added that touch it.
    AddWithEdge {
        dir: String,
        ext: String,
        kind: String,
        predicate: String,
    },
    /// One file removed and edges of a single predicate removed that touch it.
    RemoveWithEdge {
        dir: String,
        ext: String,
        kind: String,
        predicate: String,
    },
}

impl Pattern {
    /// Stable family name, used in receipts and refusals.
    pub fn family(&self) -> &'static str {
        match self {
            Pattern::PathRewrite { .. } => "path_rewrite",
            Pattern::AddWithEdge { .. } => "add_with_edge",
            Pattern::RemoveWithEdge { .. } => "remove_with_edge",
        }
    }

    pub fn dir(&self) -> &str {
        match self {
            Pattern::PathRewrite { dir, .. }
            | Pattern::AddWithEdge { dir, .. }
            | Pattern::RemoveWithEdge { dir, .. } => dir,
        }
    }
}

/// A typed condition a later state must satisfy before the effects apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Precondition {
    /// The directory scope must carry at least one path with this extension.
    DirectoryHasExtension { dir: String, ext: String },
    /// The anchor object must carry this kind.
    KindIs { kind: String },
    /// The rewritten names must differ only by `from` → `to`.
    NameShape { from: String, to: String },
    /// Edges of this predicate must exist.
    EdgePredicate { predicate: String },
}

/// What applying the transformation would change. Templates, not concrete
/// paths: a reusable operation writes whatever the binding names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Rename {
        dir: String,
        ext: String,
        kind: String,
        from: String,
        to: String,
    },
    AddPath {
        dir: String,
        ext: String,
        kind: String,
    },
    RemovePath {
        dir: String,
        ext: String,
        kind: String,
    },
    AddEdge {
        predicate: String,
    },
    RemoveEdge {
        predicate: String,
    },
}

impl Effect {
    /// One-line description for a receipt or a GUI lens.
    pub fn describe(&self) -> String {
        match self {
            Effect::Rename {
                dir,
                ext,
                kind,
                from,
                to,
            } => format!("rename {kind} in {dir}/*.{ext}: `{from}` → `{to}`"),
            Effect::AddPath { dir, ext, kind } => format!("add {kind} {dir}/<name>.{ext}"),
            Effect::RemovePath { dir, ext, kind } => format!("remove {kind} {dir}/<name>.{ext}"),
            Effect::AddEdge { predicate } => format!("add edge {predicate}"),
            Effect::RemoveEdge { predicate } => format!("remove edge {predicate}"),
        }
    }
}

/// What a caller must still do before treating the proposal as real.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Obligation {
    /// Re-check that a read dependency still exists.
    RecheckReadDependency { path: String },
    /// Re-check the write target is still the intended one.
    RecheckWriteTarget { path: String },
    /// The support floor the transformation claims.
    ConfirmIndependentCases { minimum: usize },
    /// The transition is a proposal; verification authorizes it.
    VerifyTransition { description: String },
}

/// A reusable, proof-carrying operation generalized from observed deltas.
///
/// Fields are the full evidence the transformation carries: what it was
/// learned from, what must hold, what it would change, what it read and would
/// write, what remains unverified, and why it may be retracted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuralTransformation {
    pub pattern: Pattern,
    pub source_fingerprints: Vec<String>,
    pub preconditions: Vec<Precondition>,
    pub effects: Vec<Effect>,
    pub read_dependencies: Vec<String>,
    pub write_targets: Vec<String>,
    pub obligations: Vec<Obligation>,
    pub provenance: Vec<String>,
    pub status: StructuralStatus,
    pub retracted: Vec<String>,
}

/// The concrete values a candidate matched, so a caller can act on the binding
/// rather than on the pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub family: String,
    pub dir: String,
    pub ext: String,
    pub kind: String,
    pub matched: Vec<String>,
}

impl Binding {
    pub fn describe(&self) -> String {
        format!(
            "{} binding in {}/{}/{}: {}",
            self.family,
            self.dir,
            self.ext,
            self.kind,
            self.matched.join(", ")
        )
    }
}

// ——————————————————————————————————————
// Generalization
// ——————————————————————————————————————

#[derive(Debug, Clone, PartialEq, Eq)]
enum Classified {
    PathRewrite {
        dir: String,
        ext: String,
        kind: String,
        from: String,
        to: String,
    },
    AddWithEdge {
        dir: String,
        ext: String,
        kind: String,
        predicate: String,
    },
    RemoveWithEdge {
        dir: String,
        ext: String,
        kind: String,
        predicate: String,
    },
}

/// Path component of a world id, ignoring a symbol suffix:
/// `symbol:src/a.rs::f` → `src/a.rs`.
fn path_of(id: &str) -> Option<&str> {
    let rest = id
        .strip_prefix("file:")
        .or_else(|| id.strip_prefix("symbol:"))
        .or_else(|| id.strip_prefix("dir:"))?;
    Some(rest.split("::").next().unwrap_or(rest))
}

fn split_path(id: &str) -> Option<(&str, &str)> {
    let path = path_of(id)?;
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    if name.is_empty() {
        return None;
    }
    Some((dir, name))
}

/// `file:src/a/b_old.rs` → `("src/a", "b_old", "rs")`; only file ids count.
fn file_parts(id: &str) -> Option<(&str, &str, &str)> {
    if !id.starts_with("file:") {
        return None;
    }
    let (dir, name) = split_path(id)?;
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    };
    if stem.is_empty() {
        return None;
    }
    Some((dir, stem, ext))
}

/// Split two stems into `(prefix, from, to, suffix)` where the middles are the
/// only difference. `None` when the stems are equal or nothing differs.
fn split_stem(a: &str, b: &str) -> Option<(String, String, String, String)> {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac == bc {
        return None;
    }
    let mut prefix = 0;
    while prefix < ac.len() && prefix < bc.len() && ac[prefix] == bc[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < ac.len() - prefix
        && suffix < bc.len() - prefix
        && ac[ac.len() - 1 - suffix] == bc[bc.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let from: String = ac[prefix..ac.len() - suffix].iter().collect();
    let to: String = bc[prefix..bc.len() - suffix].iter().collect();
    if from.is_empty() && to.is_empty() {
        return None;
    }
    let prefix: String = ac[..prefix].iter().collect();
    let suffix: String = ac[ac.len() - suffix..].iter().collect();
    Some((prefix, from, to, suffix))
}

fn edge_touches(endpoint: &str, file_id: &str) -> bool {
    path_of(endpoint) == path_of(file_id)
}

fn classify(delta: &Delta) -> Result<Classified, Refusal> {
    if delta.ops.is_empty() {
        return Err(Refusal::NotAPattern {
            reason: "empty delta".into(),
        });
    }
    let mut file_adds: Vec<(&str, &str)> = Vec::new();
    let mut file_removes: Vec<(&str, &str)> = Vec::new();
    let mut edges_added: Vec<(&str, &str, &str)> = Vec::new();
    let mut edges_removed: Vec<(&str, &str, &str)> = Vec::new();
    let mut changes = 0usize;

    for op in &delta.ops {
        match op {
            DeltaOp::Add { id, kind } => match file_parts(id) {
                Some(_) => file_adds.push((id, kind)),
                None => {
                    return Err(Refusal::NotAPattern {
                        reason: format!("scoped delta carries a non-file add `{id}`"),
                    })
                }
            },
            DeltaOp::Remove { id, kind } => match file_parts(id) {
                Some(_) => file_removes.push((id, kind)),
                None => {
                    return Err(Refusal::NotAPattern {
                        reason: format!("scoped delta carries a non-file remove `{id}`"),
                    })
                }
            },
            DeltaOp::Change { .. } => changes += 1,
            DeltaOp::Edge {
                source,
                predicate,
                target,
                added,
            } => {
                if *added {
                    edges_added.push((source, predicate, target));
                } else {
                    edges_removed.push((source, predicate, target));
                }
            }
        }
    }

    if changes > 0 {
        return Err(Refusal::NotAPattern {
            reason: "delta carries same-identity changes; scoped deltas narrow to one pattern"
                .into(),
        });
    }

    if file_adds.len() == 1
        && file_removes.len() == 1
        && edges_added.is_empty()
        && edges_removed.is_empty()
    {
        let (removed_id, removed_kind) = file_removes[0];
        let (added_id, added_kind) = file_adds[0];
        if removed_kind != added_kind {
            return Err(Refusal::NotAPattern {
                reason: format!("rename changes kind: {removed_kind} → {added_kind}"),
            });
        }
        let (from_dir, from_stem, from_ext) =
            file_parts(removed_id).ok_or_else(|| Refusal::NotAPattern {
                reason: format!("unparsable removed path `{removed_id}`"),
            })?;
        let (to_dir, to_stem, to_ext) =
            file_parts(added_id).ok_or_else(|| Refusal::NotAPattern {
                reason: format!("unparsable added path `{added_id}`"),
            })?;
        if from_dir != to_dir || from_ext != to_ext {
            return Err(Refusal::NotAPattern {
                reason: format!(
                    "rename moves across directory or extension: `{removed_id}` → `{added_id}`"
                ),
            });
        }
        let (_prefix, from, to, _suffix) =
            split_stem(from_stem, to_stem).ok_or_else(|| Refusal::NotAPattern {
                reason: format!("rename keeps the same stem: `{removed_id}` → `{added_id}`"),
            })?;
        return Ok(Classified::PathRewrite {
            dir: from_dir.into(),
            ext: from_ext.into(),
            kind: removed_kind.into(),
            from,
            to,
        });
    }

    if file_adds.len() == 1
        && file_removes.is_empty()
        && edges_removed.is_empty()
        && !edges_added.is_empty()
    {
        let (added_id, added_kind) = file_adds[0];
        let (dir, _stem, ext) = file_parts(added_id).ok_or_else(|| Refusal::NotAPattern {
            reason: format!("unparsable added path `{added_id}`"),
        })?;
        let mut predicate: Option<&str> = None;
        for (source, pred, target) in &edges_added {
            if !edge_touches(target, added_id) && !edge_touches(source, added_id) {
                return Err(Refusal::NotAPattern {
                    reason: format!("edge `{pred}` does not touch the added path `{added_id}`"),
                });
            }
            match predicate {
                Some(previous) if previous != *pred => {
                    return Err(Refusal::NotAPattern {
                        reason: format!("added edges disagree on predicate: {previous} vs {pred}"),
                    })
                }
                _ => predicate = Some(pred),
            }
        }
        return Ok(Classified::AddWithEdge {
            dir: dir.into(),
            ext: ext.into(),
            kind: added_kind.into(),
            predicate: predicate.unwrap_or_default().into(),
        });
    }

    if file_removes.len() == 1
        && file_adds.is_empty()
        && edges_added.is_empty()
        && !edges_removed.is_empty()
    {
        let (removed_id, removed_kind) = file_removes[0];
        let (dir, _stem, ext) = file_parts(removed_id).ok_or_else(|| Refusal::NotAPattern {
            reason: format!("unparsable removed path `{removed_id}`"),
        })?;
        let mut predicate: Option<&str> = None;
        for (source, pred, target) in &edges_removed {
            if !edge_touches(target, removed_id) && !edge_touches(source, removed_id) {
                return Err(Refusal::NotAPattern {
                    reason: format!("edge `{pred}` does not touch the removed path `{removed_id}`"),
                });
            }
            match predicate {
                Some(previous) if previous != *pred => {
                    return Err(Refusal::NotAPattern {
                        reason: format!(
                            "removed edges disagree on predicate: {previous} vs {pred}"
                        ),
                    })
                }
                _ => predicate = Some(pred),
            }
        }
        return Ok(Classified::RemoveWithEdge {
            dir: dir.into(),
            ext: ext.into(),
            kind: removed_kind.into(),
            predicate: predicate.unwrap_or_default().into(),
        });
    }

    Err(Refusal::NotAPattern {
        reason: format!(
            "{} file add(s), {} file remove(s), {} edge add(s), {} edge remove(s): no family fits",
            file_adds.len(),
            file_removes.len(),
            edges_added.len(),
            edges_removed.len()
        ),
    })
}

/// Name the first field two classified shapes disagree on, if any.
fn disagreement(a: &Classified, b: &Classified) -> Option<String> {
    match (a, b) {
        (
            Classified::PathRewrite {
                dir: ad,
                ext: ae,
                kind: ak,
                from: af,
                to: at,
            },
            Classified::PathRewrite {
                dir: bd,
                ext: be,
                kind: bk,
                from: bf,
                to: bt,
            },
        ) => {
            if ad != bd {
                Some(format!("directory `{ad}` vs `{bd}`"))
            } else if ae != be {
                Some(format!("extension `{ae}` vs `{be}`"))
            } else if ak != bk {
                Some(format!("kind `{ak}` vs `{bk}`"))
            } else if af != bf {
                Some(format!("rewritten text `{af}` vs `{bf}`"))
            } else if at != bt {
                Some(format!("replacement `{at}` vs `{bt}`"))
            } else {
                None
            }
        }
        (
            Classified::AddWithEdge {
                dir: ad,
                ext: ae,
                kind: ak,
                predicate: ap,
            },
            Classified::AddWithEdge {
                dir: bd,
                ext: be,
                kind: bk,
                predicate: bp,
            },
        ) => {
            if ad != bd {
                Some(format!("directory `{ad}` vs `{bd}`"))
            } else if ae != be {
                Some(format!("extension `{ae}` vs `{be}`"))
            } else if ak != bk {
                Some(format!("kind `{ak}` vs `{bk}`"))
            } else if ap != bp {
                Some(format!("predicate `{ap}` vs `{bp}`"))
            } else {
                None
            }
        }
        (
            Classified::RemoveWithEdge {
                dir: ad,
                ext: ae,
                kind: ak,
                predicate: ap,
            },
            Classified::RemoveWithEdge {
                dir: bd,
                ext: be,
                kind: bk,
                predicate: bp,
            },
        ) => {
            if ad != bd {
                Some(format!("directory `{ad}` vs `{bd}`"))
            } else if ae != be {
                Some(format!("extension `{ae}` vs `{be}`"))
            } else if ak != bk {
                Some(format!("kind `{ak}` vs `{bk}`"))
            } else if ap != bp {
                Some(format!("predicate `{ap}` vs `{bp}`"))
            } else {
                None
            }
        }
        (left, right) => Some(format!(
            "pattern family {} vs {}",
            family_of(left),
            family_of(right)
        )),
    }
}

fn family_of(class: &Classified) -> &'static str {
    match class {
        Classified::PathRewrite { .. } => "path_rewrite",
        Classified::AddWithEdge { .. } => "add_with_edge",
        Classified::RemoveWithEdge { .. } => "remove_with_edge",
    }
}

fn pattern_of(class: &Classified) -> Pattern {
    match class {
        Classified::PathRewrite {
            dir,
            ext,
            kind,
            from,
            to,
        } => Pattern::PathRewrite {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            from: from.clone(),
            to: to.clone(),
        },
        Classified::AddWithEdge {
            dir,
            ext,
            kind,
            predicate,
        } => Pattern::AddWithEdge {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            predicate: predicate.clone(),
        },
        Classified::RemoveWithEdge {
            dir,
            ext,
            kind,
            predicate,
        } => Pattern::RemoveWithEdge {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            predicate: predicate.clone(),
        },
    }
}

fn classified_of(pattern: &Pattern) -> Classified {
    match pattern {
        Pattern::PathRewrite {
            dir,
            ext,
            kind,
            from,
            to,
        } => Classified::PathRewrite {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            from: from.clone(),
            to: to.clone(),
        },
        Pattern::AddWithEdge {
            dir,
            ext,
            kind,
            predicate,
        } => Classified::AddWithEdge {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            predicate: predicate.clone(),
        },
        Pattern::RemoveWithEdge {
            dir,
            ext,
            kind,
            predicate,
        } => Classified::RemoveWithEdge {
            dir: dir.clone(),
            ext: ext.clone(),
            kind: kind.clone(),
            predicate: predicate.clone(),
        },
    }
}

/// Generalize two or more deltas into one reusable operation.
///
/// `None` when the deltas do not support one: fewer than two independent
/// fingerprints, an unclassifiable delta, or a disagreement between sources.
/// Use [`StructuralTransformation::generalize_with_cause`] for the named cause.
pub fn generalize(deltas: &[Delta]) -> Option<StructuralTransformation> {
    StructuralTransformation::generalize_with_cause(deltas).ok()
}

impl StructuralTransformation {
    /// `generalize`, with the refusal named.
    pub fn generalize_with_cause(deltas: &[Delta]) -> Result<Self, Refusal> {
        let mut fingerprints: Vec<String> = deltas.iter().map(|d| d.fingerprint.clone()).collect();
        fingerprints.sort();
        fingerprints.dedup();
        if fingerprints.len() < 2 {
            return Err(Refusal::TooFewSources {
                have: fingerprints.len(),
                need: 2,
            });
        }

        let mut classified = Vec::with_capacity(deltas.len());
        for delta in deltas {
            classified.push(classify(delta)?);
        }
        for (index, other) in classified.iter().enumerate().skip(1) {
            if let Some(reason) = disagreement(&classified[0], other) {
                return Err(Refusal::ShapeMismatch {
                    reason: format!("delta {index} disagrees with delta 0 on {reason}"),
                });
            }
        }

        let pattern = pattern_of(&classified[0]);
        let mut read_dependencies = vec![pattern.dir().to_string()];
        let mut write_targets = Vec::new();
        let mut effects = Vec::new();
        let mut preconditions = Vec::new();

        match &pattern {
            Pattern::PathRewrite {
                dir,
                ext,
                kind,
                from,
                to,
            } => {
                preconditions.push(Precondition::DirectoryHasExtension {
                    dir: dir.clone(),
                    ext: ext.clone(),
                });
                preconditions.push(Precondition::KindIs { kind: kind.clone() });
                preconditions.push(Precondition::NameShape {
                    from: from.clone(),
                    to: to.clone(),
                });
                effects.push(Effect::Rename {
                    dir: dir.clone(),
                    ext: ext.clone(),
                    kind: kind.clone(),
                    from: from.clone(),
                    to: to.clone(),
                });
                write_targets.push(format!("{dir}/<{from} → {to}>.{ext}"));
                for delta in deltas {
                    for op in &delta.ops {
                        match op {
                            DeltaOp::Remove { id, .. } => read_dependencies.push(id.clone()),
                            DeltaOp::Add { id, .. } => write_targets.push(id.clone()),
                            _ => {}
                        }
                    }
                }
            }
            Pattern::AddWithEdge {
                dir,
                ext,
                kind,
                predicate,
            } => {
                preconditions.push(Precondition::DirectoryHasExtension {
                    dir: dir.clone(),
                    ext: ext.clone(),
                });
                preconditions.push(Precondition::KindIs { kind: kind.clone() });
                preconditions.push(Precondition::EdgePredicate {
                    predicate: predicate.clone(),
                });
                effects.push(Effect::AddPath {
                    dir: dir.clone(),
                    ext: ext.clone(),
                    kind: kind.clone(),
                });
                effects.push(Effect::AddEdge {
                    predicate: predicate.clone(),
                });
                write_targets.push(format!("{dir}/<new>.{ext}"));
            }
            Pattern::RemoveWithEdge {
                dir,
                ext,
                kind,
                predicate,
            } => {
                preconditions.push(Precondition::DirectoryHasExtension {
                    dir: dir.clone(),
                    ext: ext.clone(),
                });
                preconditions.push(Precondition::KindIs { kind: kind.clone() });
                preconditions.push(Precondition::EdgePredicate {
                    predicate: predicate.clone(),
                });
                effects.push(Effect::RemovePath {
                    dir: dir.clone(),
                    ext: ext.clone(),
                    kind: kind.clone(),
                });
                effects.push(Effect::RemoveEdge {
                    predicate: predicate.clone(),
                });
                for delta in deltas {
                    for op in &delta.ops {
                        if let DeltaOp::Remove { id, .. } = op {
                            read_dependencies.push(id.clone());
                        }
                    }
                }
                write_targets.push(format!("{dir}/<removed>.{ext}"));
            }
        }

        read_dependencies.sort();
        read_dependencies.dedup();
        write_targets.sort();
        write_targets.dedup();

        let obligations = vec![
            Obligation::ConfirmIndependentCases { minimum: 2 },
            Obligation::VerifyTransition {
                description: format!(
                    "structural match {} in {} is a proposal; re-observe the world and run the owning gate before acting",
                    pattern.family(),
                    pattern.dir()
                ),
            },
        ];
        let mut obligations = obligations;
        for path in &read_dependencies {
            obligations.push(Obligation::RecheckReadDependency { path: path.clone() });
        }
        for path in &write_targets {
            obligations.push(Obligation::RecheckWriteTarget { path: path.clone() });
        }

        Ok(Self {
            pattern,
            provenance: fingerprints.clone(),
            source_fingerprints: fingerprints,
            preconditions,
            effects,
            read_dependencies,
            write_targets,
            obligations,
            status: StructuralStatus::Supported,
            retracted: Vec::new(),
        })
    }

    /// Does this candidate delta instantiate the learned pattern?
    ///
    /// Refusals are named: an invalidated dependency, a different family
    /// (shape), or a look-alike whose target fields disagree.
    pub fn applicable(&self, delta: &Delta) -> Result<Binding, Refusal> {
        if let Some(dependency) = self.retracted.first() {
            return Err(Refusal::InvalidatedDependency {
                dependency: dependency.clone(),
            });
        }
        if self.status != StructuralStatus::Supported {
            return Err(Refusal::StatusNotSupported {
                status: self.status,
            });
        }
        let got = classify(delta)?;
        let expected = classified_of(&self.pattern);
        if family_of(&expected) != family_of(&got) {
            return Err(Refusal::ShapeMismatch {
                reason: format!(
                    "expected family {} but the delta is {}",
                    family_of(&expected),
                    family_of(&got)
                ),
            });
        }
        if let Some(reason) = disagreement(&expected, &got) {
            return Err(Refusal::TargetMismatch {
                expected: describe_classified(&expected),
                found: format!("{} ({reason})", describe_classified(&got)),
            });
        }
        Ok(binding_of(&self.pattern, delta))
    }

    /// TMS retraction: a read dependency was invalidated, so the transformation
    /// may no longer propose a transition. Returns whether it matched one.
    pub fn invalidate(&mut self, dependency: &str) -> bool {
        let hit = self.read_dependencies.iter().any(|dep| {
            dep == dependency || dep.starts_with(dependency) || dependency.starts_with(dep.as_str())
        });
        if hit {
            if !self.retracted.iter().any(|r| r == dependency) {
                self.retracted.push(dependency.to_string());
            }
            self.status = StructuralStatus::Retracted;
        }
        hit
    }

    pub fn is_retracted(&self) -> bool {
        self.status == StructuralStatus::Retracted
    }

    /// One-line description for a receipt or a GUI lens.
    pub fn describe(&self) -> String {
        let effects = self
            .effects
            .iter()
            .map(Effect::describe)
            .collect::<Vec<_>>()
            .join("; ");
        format!(
            "{} [{}] from {} deltas: {effects}",
            self.pattern.family(),
            self.status,
            self.source_fingerprints.len()
        )
    }
}

fn describe_classified(class: &Classified) -> String {
    match class {
        Classified::PathRewrite { dir, ext, kind, .. } => {
            format!("path_rewrite {kind} {dir}/*.{ext}")
        }
        Classified::AddWithEdge {
            dir,
            ext,
            predicate,
            ..
        } => format!("add_with_edge {predicate} in {dir}/*.{ext}"),
        Classified::RemoveWithEdge {
            dir,
            ext,
            predicate,
            ..
        } => format!("remove_with_edge {predicate} in {dir}/*.{ext}"),
    }
}

fn binding_of(pattern: &Pattern, delta: &Delta) -> Binding {
    let dir = pattern.dir().to_string();
    let (ext, kind) = match pattern {
        Pattern::PathRewrite { ext, kind, .. }
        | Pattern::AddWithEdge { ext, kind, .. }
        | Pattern::RemoveWithEdge { ext, kind, .. } => (ext.clone(), kind.clone()),
    };
    let matched = delta
        .ops
        .iter()
        .filter_map(|op| match op {
            DeltaOp::Add { id, .. } | DeltaOp::Remove { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    Binding {
        family: pattern.family().to_string(),
        dir,
        ext,
        kind,
        matched,
    }
}

// ——————————————————————————————————————
// Measurement: exact-match baseline vs structural match
// ——————————————————————————————————————

/// A held-out delta with its frozen label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabeledDelta {
    pub delta: Delta,
    pub same_pattern: bool,
}

/// Confusion counts and the two rates derived from them. A rate is `None` when
/// its denominator is empty — "not measurable" is not "zero".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    pub true_positives: usize,
    pub false_positives: usize,
    pub false_negatives: usize,
    pub precision: Option<f64>,
    pub recall: Option<f64>,
}

impl Rate {
    fn new(true_positives: usize, false_positives: usize, false_negatives: usize) -> Self {
        let precision = if true_positives + false_positives == 0 {
            None
        } else {
            Some(true_positives as f64 / (true_positives + false_positives) as f64)
        };
        let recall = if true_positives + false_negatives == 0 {
            None
        } else {
            Some(true_positives as f64 / (true_positives + false_negatives) as f64)
        };
        Self {
            true_positives,
            false_positives,
            false_negatives,
            precision,
            recall,
        }
    }
}

/// Outcome of one evaluation run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub training_deltas: usize,
    pub held_out_deltas: usize,
    pub exact_match: Rate,
    pub structural_match: Rate,
    /// There is no model path in this module: retrieval is deterministic
    /// matching over typed fields.
    pub model_calls: usize,
}

/// Compare the exact-match baseline (fingerprint reuse) with structural
/// matching, on held-out deltas whose labels were fixed before the run.
pub fn evaluate(
    transformations: &[StructuralTransformation],
    held_out: &[LabeledDelta],
) -> Evaluation {
    let mut known: Vec<&String> = transformations
        .iter()
        .flat_map(|t| t.source_fingerprints.iter())
        .collect();
    known.sort();
    known.dedup();

    let (mut exact_tp, mut exact_fp, mut exact_fn) = (0usize, 0usize, 0usize);
    let (mut structural_tp, mut structural_fp, mut structural_fn) = (0usize, 0usize, 0usize);

    for labeled in held_out {
        let exact_hit = known.contains(&&labeled.delta.fingerprint);
        let structural_hit = transformations
            .iter()
            .any(|t| t.applicable(&labeled.delta).is_ok());
        if labeled.same_pattern {
            if exact_hit {
                exact_tp += 1;
            } else {
                exact_fn += 1;
            }
            if structural_hit {
                structural_tp += 1;
            } else {
                structural_fn += 1;
            }
        } else {
            if exact_hit {
                exact_fp += 1;
            }
            if structural_hit {
                structural_fp += 1;
            }
        }
    }

    Evaluation {
        training_deltas: transformations
            .iter()
            .map(|t| t.source_fingerprints.len())
            .sum(),
        held_out_deltas: held_out.len(),
        exact_match: Rate::new(exact_tp, exact_fp, exact_fn),
        structural_match: Rate::new(structural_tp, structural_fp, structural_fn),
        model_calls: 0,
    }
}

// ——————————————————————————————————————
// Tests
// ——————————————————————————————————————

#[cfg(test)]
mod tests {
    use super::*;

    fn op_add(id: &str) -> DeltaOp {
        DeltaOp::Add {
            id: id.into(),
            kind: "file".into(),
        }
    }

    fn op_remove(id: &str) -> DeltaOp {
        DeltaOp::Remove {
            id: id.into(),
            kind: "file".into(),
        }
    }

    fn edge(source: &str, predicate: &str, target: &str, added: bool) -> DeltaOp {
        DeltaOp::Edge {
            source: source.into(),
            predicate: predicate.into(),
            target: target.into(),
            added,
        }
    }

    fn rename(from: &str, to: &str) -> Delta {
        Delta::new(vec![op_remove(from), op_add(to)])
    }

    #[test]
    fn rename_deltas_generalize_into_one_path_rewrite() {
        let first = rename(
            "file:src/parser/old_tokens.rs",
            "file:src/parser/new_tokens.rs",
        );
        let second = rename(
            "file:src/parser/old_lexer.rs",
            "file:src/parser/new_lexer.rs",
        );
        let transformation = generalize(&[first, second]).expect("two agreeing renames generalize");

        assert_eq!(transformation.pattern.family(), "path_rewrite");
        assert_eq!(transformation.source_fingerprints.len(), 2);
        assert_eq!(transformation.status, StructuralStatus::Supported);
        assert!(
            transformation.preconditions.iter().any(|p| matches!(
                p,
                Precondition::NameShape { from, to } if from.as_str() == "old" && to.as_str() == "new"
            )),
            "the rewritten middle is a typed precondition: {:?}",
            transformation.preconditions
        );
        assert!(!transformation.status.authorizes_action());
    }

    #[test]
    fn one_delta_is_observed_not_generalized() {
        let only = rename(
            "file:src/parser/old_tokens.rs",
            "file:src/parser/new_tokens.rs",
        );
        let cause = StructuralTransformation::generalize_with_cause(std::slice::from_ref(&only))
            .expect_err("one delta cannot support a generalization");
        assert_eq!(cause, Refusal::TooFewSources { have: 1, need: 2 });
        assert!(generalize(&[only]).is_none());
    }

    #[test]
    fn repeated_identical_delta_is_one_independent_case() {
        let one = rename(
            "file:src/parser/old_tokens.rs",
            "file:src/parser/new_tokens.rs",
        );
        let cause = StructuralTransformation::generalize_with_cause(&[one.clone(), one])
            .expect_err("the same fingerprint twice is one case");
        assert_eq!(cause, Refusal::TooFewSources { have: 1, need: 2 });
    }

    #[test]
    fn an_unrelated_diff_is_refused_with_a_named_shape_cause() {
        let rewrite = rename(
            "file:src/parser/old_tokens.rs",
            "file:src/parser/new_tokens.rs",
        );
        let added = Delta::new(vec![
            op_add("file:src/parser/notes.md"),
            edge(
                "file:src/parser/parser.rs",
                "CONTAINS",
                "file:src/parser/notes.md",
                true,
            ),
        ]);
        let cause = StructuralTransformation::generalize_with_cause(&[rewrite, added])
            .expect_err("two different families do not generalize");
        match cause {
            Refusal::ShapeMismatch { reason } => {
                assert!(reason.contains("pattern family"), "named cause: {reason}")
            }
            other => panic!("expected a shape refusal, got {other}"),
        }
    }

    #[test]
    fn a_look_alike_with_a_different_target_is_refused() {
        let train = [
            rename(
                "file:src/parser/old_tokens.rs",
                "file:src/parser/new_tokens.rs",
            ),
            rename(
                "file:src/parser/old_lexer.rs",
                "file:src/parser/new_lexer.rs",
            ),
        ];
        let transformation = generalize(&train).expect("pattern generalizes");
        let elsewhere = rename(
            "file:src/other/old_tokens.rs",
            "file:src/other/new_tokens.rs",
        );
        let cause = transformation
            .applicable(&elsewhere)
            .expect_err("a different directory is a different target");
        assert!(matches!(cause, Refusal::TargetMismatch { .. }), "{cause}");
        assert!(cause.to_string().contains("src/other"), "{cause}");

        let other_replacement = rename(
            "file:src/parser/old_tokens.rs",
            "file:src/parser/fresh_tokens.rs",
        );
        let cause = transformation
            .applicable(&other_replacement)
            .expect_err("a different replacement is a different target");
        assert!(matches!(cause, Refusal::TargetMismatch { .. }), "{cause}");
    }

    #[test]
    fn a_valid_binding_reports_what_it_matched() {
        let transformation = generalize(&[
            rename(
                "file:src/parser/old_tokens.rs",
                "file:src/parser/new_tokens.rs",
            ),
            rename(
                "file:src/parser/old_lexer.rs",
                "file:src/parser/new_lexer.rs",
            ),
        ])
        .expect("pattern generalizes");
        let binding = transformation
            .applicable(&rename(
                "file:src/parser/old_cache.rs",
                "file:src/parser/new_cache.rs",
            ))
            .expect("same pattern, new name applies");
        assert_eq!(binding.family, "path_rewrite");
        assert_eq!(binding.dir, "src/parser");
        assert_eq!(binding.matched.len(), 2);
    }

    #[test]
    fn add_and_remove_patterns_generalize_too() {
        let add = |name: &str, target: &str| {
            Delta::new(vec![
                op_add(&format!("file:src/parser/{name}")),
                edge("file:src/parser/parser.rs", "CONTAINS", target, true),
            ])
        };
        let added = generalize(&[
            add("notes.md", "file:src/parser/notes.md"),
            add("grammar.md", "file:src/parser/grammar.md"),
        ])
        .expect("two add-with-edge deltas generalize");
        assert_eq!(added.pattern.family(), "add_with_edge");
        assert!(added.effects.iter().any(
            |e| matches!(e, Effect::AddEdge { predicate } if predicate.as_str() == "CONTAINS")
        ));

        let remove = |name: &str| {
            Delta::new(vec![
                op_remove(&format!("file:src/legacy/{name}")),
                edge(
                    "file:src/legacy/mod.rs",
                    "IMPORTS",
                    &format!("file:src/legacy/{name}"),
                    false,
                ),
            ])
        };
        let removed = generalize(&[remove("bridge.rs"), remove("shim.rs")])
            .expect("two remove-with-edge deltas generalize");
        assert_eq!(removed.pattern.family(), "remove_with_edge");
        assert!(removed
            .obligations
            .iter()
            .any(|o| matches!(o, Obligation::ConfirmIndependentCases { minimum: 2 })));
    }

    #[test]
    fn scoped_deltas_refuse_extra_ops_instead_of_ignoring_them() {
        let mixed = Delta::new(vec![
            op_remove("file:src/parser/old_tokens.rs"),
            op_add("file:src/parser/new_tokens.rs"),
            DeltaOp::Change {
                id: "file:src/parser/mod.rs".into(),
                kind: "file".into(),
                field: "label".into(),
            },
        ]);
        let cause = classify(&mixed).expect_err("mixed deltas are not a pattern");
        match cause {
            Refusal::NotAPattern { reason } => {
                assert!(reason.contains("same-identity"), "{reason}")
            }
            other => panic!("expected NotAPattern, got {other}"),
        }
    }

    #[test]
    fn invalidating_a_dependency_disables_the_transformation() {
        let train = [
            rename(
                "file:src/parser/old_tokens.rs",
                "file:src/parser/new_tokens.rs",
            ),
            rename(
                "file:src/parser/old_lexer.rs",
                "file:src/parser/new_lexer.rs",
            ),
        ];
        let mut transformation = generalize(&train).expect("pattern generalizes");
        let candidate = rename(
            "file:src/parser/old_cache.rs",
            "file:src/parser/new_cache.rs",
        );
        assert!(transformation.applicable(&candidate).is_ok());

        assert!(!transformation.invalidate("file:src/unrelated.rs"));
        assert!(transformation.invalidate("file:src/parser/old_tokens.rs"));
        assert!(transformation.is_retracted());
        let cause = transformation
            .applicable(&candidate)
            .expect_err("a retracted transformation proposes nothing");
        assert!(
            matches!(cause, Refusal::InvalidatedDependency { .. }),
            "{cause}"
        );
    }

    #[test]
    fn no_status_authorizes_action() {
        for status in [
            StructuralStatus::Observed,
            StructuralStatus::Supported,
            StructuralStatus::Retracted,
        ] {
            assert!(!status.authorizes_action(), "{status} must not authorize");
        }
    }

    #[test]
    fn rates_are_unmeasured_not_zero_when_the_denominator_is_empty() {
        let rate = Rate::new(0, 0, 0);
        assert_eq!(rate.precision, None);
        assert_eq!(rate.recall, None);
    }
}
