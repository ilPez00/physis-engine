//! An entity: the same object carrying what it is, what it can do, and what
//! must stay true while it does it.
//!
//! Everything this module executes already existed: [`Op`] is the typed
//! operation, [`Predicate`] is the declared post-state, [`ActEngine::preview`]
//! observes the preconditions, [`ActEngine::verified_execute`] runs the action
//! in a sandbox before touching the live root, and [`Transaction`] is the
//! receipt. What did not exist is the *binding*: a named entity that declares
//! which operations are its behaviors, so a caller asks for `"write"` instead
//! of constructing an [`Op`] at the call site, and the invariant is checked
//! because the entity says so rather than because the caller remembered.
//!
//! Three deliberate limits, stated where a caller will meet them:
//!
//! - **A behavior is an [`Op`].** That is the only operation family with a
//!   sandbox, a verifier and an undo. An entity whose behavior is "start a
//!   process" or "continue a session" has no [`Op`] to name, and is therefore
//!   *not* expressible here yet — see `docs/plans/2026-12-02-executable-entity.md`.
//! - **The model is a snapshot, not a graph.** [`Snapshot`] is a flat listing
//!   with content hashes. Relations between entities are not modelled here;
//!   inventing them before something needs to traverse them would be a second
//!   ontology next to the one the workspace already has.
//! - **Divergence is reported, never auto-healed.** [`Entity::reconcile`]
//!   returns what the world looks like and what differs. It does not rewrite
//!   the model, because a model that silently follows the world is not a model.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::verifier::{Predicate, PredicateOutcome, Sandbox, Verdict};
use crate::{ActEngine, Op, Transaction};

/// One thing an entity can do, declared as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behavior {
    /// The name a caller asks for (`write`, `move`, `validate`, …).
    pub name: String,
    /// The typed operation. Not a string, not a shell line.
    pub op: Op,
    /// Declared preconditions, evaluated against the live root *before* the
    /// action is planned. A non-PASS refuses the run.
    pub requires: Vec<Predicate>,
    /// Declared postconditions, evaluated in the sandbox and again on the live
    /// root afterwards. A behavior with none is refused by
    /// [`ActEngine::verified_execute`] — the same rule the verifier already
    /// applies, not a new one.
    pub ensures: Vec<Predicate>,
}

/// An entity: identity, kind, the root its behaviors act in, its declared
/// behaviors, and the invariants that must hold before and after any of them.
#[derive(Debug, Clone)]
pub struct Entity {
    /// Stable identity (`dir:work`, `dir:/tmp/x`). Callers choose it; nothing
    /// here derives identity from a path.
    pub id: String,
    /// What kind of thing this is. Free-form on purpose: a directory and a
    /// package differ in their behaviors, not in their record shape.
    pub kind: String,
    pub root: PathBuf,
    pub behaviors: Vec<Behavior>,
    /// Checked before the run (refuse if already broken) and added to the
    /// sandboxed post-state claim (so a behavior that would break one cannot
    /// commit).
    pub invariants: Vec<Predicate>,
}

/// One file or directory as observed. `sha256` is the file's content hash;
/// directories carry the hash of their entry names so an empty directory is
/// still distinguishable from an absent one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub path: String,
    pub kind: String,
    pub bytes: u64,
    pub sha256: String,
}

/// A flat, ordered observation of a root. The oracle: it reads the filesystem
/// directly and never consults an entity, a transaction or a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub root: String,
    pub entries: Vec<SnapshotEntry>,
}

impl Snapshot {
    /// Observe `root` directly. Symlinks are recorded, never followed: a
    /// snapshot that followed them would report a different tree than the one
    /// [`Op`] can act on (it refuses symlinks).
    pub fn of(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        let mut entries = Vec::new();
        walk(root, "", &mut entries)?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            root: root.display().to_string(),
            entries,
        })
    }

    pub fn get(&self, path: &str) -> Option<&SnapshotEntry> {
        self.entries.iter().find(|e| e.path == path)
    }

    /// Every path where the two observations disagree, in path order.
    pub fn diff(&self, other: &Snapshot) -> Vec<Divergence> {
        let mine: BTreeMap<&str, &SnapshotEntry> =
            self.entries.iter().map(|e| (e.path.as_str(), e)).collect();
        let theirs: BTreeMap<&str, &SnapshotEntry> =
            other.entries.iter().map(|e| (e.path.as_str(), e)).collect();
        let mut paths: Vec<&str> = mine.keys().copied().chain(theirs.keys().copied()).collect();
        paths.sort_unstable();
        paths.dedup();
        paths
            .into_iter()
            .filter_map(|path| {
                let modeled = mine.get(path).copied();
                let observed = theirs.get(path).copied();
                (modeled != observed).then(|| Divergence {
                    path: path.to_string(),
                    modeled: modeled.cloned(),
                    observed: observed.cloned(),
                })
            })
            .collect()
    }
}

/// One disagreement between a model and a fresh observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    pub path: String,
    /// What the model said. `None` means the model did not know the path.
    pub modeled: Option<SnapshotEntry>,
    /// What the world says. `None` means the path is gone.
    pub observed: Option<SnapshotEntry>,
}

impl Divergence {
    pub fn describe(&self) -> String {
        match (&self.modeled, &self.observed) {
            (Some(_), None) => format!("{}: model has it, the world does not", self.path),
            (None, Some(o)) => format!(
                "{}: the world has it, the model does not ({})",
                self.path, o.kind
            ),
            (Some(m), Some(o)) => format!(
                "{}: model {} {}B, world {} {}B",
                self.path, m.kind, m.bytes, o.kind, o.bytes
            ),
            (None, None) => format!("{}: both absent", self.path),
        }
    }
}

/// What [`Entity::reconcile`] found.
#[derive(Debug, Clone)]
pub struct Reconciliation {
    /// The fresh observation. The model is *not* replaced by it.
    pub observed: Snapshot,
    pub divergences: Vec<Divergence>,
}

impl Reconciliation {
    pub fn agrees(&self) -> bool {
        self.divergences.is_empty()
    }
}

/// The record of one behavior run.
#[derive(Debug, Clone)]
pub struct EntityRun {
    pub entity: String,
    pub behavior: String,
    /// Worst of the sandbox verdict and the live post-check.
    pub verdict: Verdict,
    pub detail: String,
    /// Present only when the live root was actually changed.
    pub transaction: Option<Transaction>,
    pub before: Snapshot,
    pub after: Snapshot,
    /// Every postcondition and invariant, evaluated on the live root *after*
    /// the run. On a refusal or a sandbox FAIL this is the sandbox's own
    /// outcomes, which is why `transaction` is `None`.
    pub post: Vec<PredicateOutcome>,
}

impl EntityRun {
    pub fn changed(&self) -> bool {
        self.before != self.after
    }
}

impl Entity {
    /// An entity over a directory, with no behaviors declared yet. A caller
    /// that has not declared a behavior cannot run one: that is the point.
    pub fn directory(id: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            id: id.into(),
            kind: "directory".to_string(),
            root: root.into(),
            behaviors: Vec::new(),
            invariants: Vec::new(),
        }
    }

    pub fn with_behavior(mut self, behavior: Behavior) -> Self {
        self.behaviors.push(behavior);
        self
    }

    pub fn with_invariant(mut self, invariant: Predicate) -> Self {
        self.invariants.push(invariant);
        self
    }

    pub fn behavior(&self, name: &str) -> Option<&Behavior> {
        self.behaviors.iter().find(|b| b.name == name)
    }

    /// Observe the root the entity claims. Independent of any run.
    pub fn observe(&self) -> Result<Snapshot> {
        Snapshot::of(&self.root)
    }

    /// Compare a model of this root with a fresh observation of it.
    ///
    /// Nothing is written. A conflicting observation is *kept*: the caller
    /// holds both snapshots, and the divergence says which side said what.
    pub fn reconcile(&self, modeled: &Snapshot) -> Result<Reconciliation> {
        let observed = Snapshot::of(&self.root)?;
        Ok(Reconciliation {
            divergences: modeled.diff(&observed),
            observed,
        })
    }

    /// Execute one declared behavior.
    ///
    /// Order, and why: declared preconditions and invariants are read from the
    /// live root *before* anything is planned (a broken invariant refuses the
    /// run rather than being reported after it); the action is then planned,
    /// sandboxed against `ensures + invariants`, and only on a sandbox PASS
    /// committed to the live root; finally the same claim is re-evaluated on
    /// the live root, so the receipt never rests on the sandbox's word alone.
    pub fn execute(
        &self,
        behavior: &str,
        authorized: bool,
        sandbox: &dyn Sandbox,
    ) -> Result<EntityRun> {
        let declared = self.behavior(behavior).ok_or_else(|| {
            anyhow::anyhow!(
                "entity `{}` declares no behavior `{behavior}`; declared: [{}]",
                self.id,
                self.behaviors
                    .iter()
                    .map(|b| b.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        let engine = ActEngine::new(&self.root);
        let before = Snapshot::of(&self.root)?;

        let requires: Vec<PredicateOutcome> = declared
            .requires
            .iter()
            .map(|p| engine.evaluate(p))
            .collect();
        let pre = ActEngine::verdict_for(&requires);
        if pre != Verdict::Pass {
            bail!(
                "refused before acting: `{}` requires {} — {}",
                behavior,
                describe_all(&declared.requires),
                describe_outcomes(&requires)
            );
        }
        let invariants_before: Vec<PredicateOutcome> =
            self.invariants.iter().map(|p| engine.evaluate(p)).collect();
        let inv = ActEngine::verdict_for(&invariants_before);
        if inv != Verdict::Pass {
            bail!(
                "refused before acting: entity `{}` already breaks {} — {}",
                self.id,
                describe_all(&self.invariants),
                describe_outcomes(&invariants_before)
            );
        }

        let preview = engine.preview(&declared.op)?;
        if !preview.ok() {
            bail!(
                "refused at plan time: `{}` has unmet preconditions — {}",
                behavior,
                preview.blockers.join("; ")
            );
        }

        // The claim the sandbox must confirm: what this behavior promises,
        // plus everything the entity says must always hold.
        let mut claim = declared.ensures.clone();
        claim.extend(self.invariants.iter().cloned());
        let outcome = engine.verified_execute(&preview, &claim, authorized, sandbox)?;

        let after = Snapshot::of(&self.root)?;
        let post: Vec<PredicateOutcome> = if outcome.transaction.is_some() {
            claim.iter().map(|p| engine.evaluate(p)).collect()
        } else {
            outcome.outcomes.clone()
        };
        // A refusal must say which claim stopped it. The sandbox reports what
        // it did; it does not know which of the predicates was an invariant the
        // entity declared rather than a promise the behavior made.
        let mut detail = outcome.detail.clone();
        if outcome.transaction.is_none() {
            let failed: Vec<String> = post
                .iter()
                .filter(|o| o.verdict != Verdict::Pass)
                .map(|o| format!("{} ({})", o.predicate.describe(), o.detail))
                .collect();
            if !failed.is_empty() {
                detail = format!("{detail}; refused because {}", failed.join("; "));
            }
        }
        let verdict = outcome.verdict.worse(ActEngine::verdict_for(&post));
        Ok(EntityRun {
            entity: self.id.clone(),
            behavior: behavior.to_string(),
            verdict,
            detail,
            transaction: outcome.transaction,
            before,
            after,
            post,
        })
    }
}

fn describe_all(predicates: &[Predicate]) -> String {
    predicates
        .iter()
        .map(|p| p.describe())
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_outcomes(outcomes: &[PredicateOutcome]) -> String {
    outcomes
        .iter()
        .map(|o| format!("{} ({})", o.predicate.describe(), o.detail))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Depth-first walk that never follows a symlink and never leaves `root`.
fn walk(root: &Path, rel: &str, out: &mut Vec<SnapshotEntry>) -> Result<()> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&dir)
        .with_context(|| format!("cannot read directory {}", dir.display()))?
    {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        // The act engine keeps its own transaction log inside the root. It is
        // the entity's provenance, not its content: counting it would make
        // every run diverge from the model it was compared against.
        if rel.is_empty() && name == ".physis-act" {
            continue;
        }
        names.push(name);
    }
    names.sort();
    // A directory's own hash covers its entry names, so an empty directory and
    // a missing one are not the same observation.
    let mut hasher = Sha256::new();
    for name in &names {
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
    }
    out.push(SnapshotEntry {
        path: if rel.is_empty() {
            ".".into()
        } else {
            rel.to_string()
        },
        kind: "dir".into(),
        bytes: 0,
        sha256: format!("{:x}", hasher.finalize()),
    });

    for name in names {
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let path = dir.join(&name);
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            out.push(SnapshotEntry {
                path: child_rel,
                kind: "symlink".into(),
                bytes: 0,
                sha256: String::new(),
            });
        } else if meta.is_dir() {
            walk(root, &child_rel, out)?;
        } else {
            let bytes =
                std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            out.push(SnapshotEntry {
                path: child_rel,
                kind: "file".into(),
                bytes: meta.len(),
                sha256: format!("{:x}", Sha256::digest(&bytes)),
            });
        }
    }
    Ok(())
}
