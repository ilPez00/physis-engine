//! A session as an entity: the record is the model, the store is the world, and
//! reconciliation says where the two disagree.
//!
//! [`crate::session::SessionRecord`] is an append-only log, and it is easy to
//! read it as a claim about the present. It is not: it is a claim about the
//! moments its events were written. This module is the smallest thing that
//! makes the difference visible — it re-reads the store and the filesystem and
//! reports every place the record no longer describes the world.
//!
//! What it deliberately is **not**:
//!
//! - **Not a behavior executor.** `physis-act`'s `Entity` binds a behavior to
//!   an `Op`, which has a sandbox, a verifier and an undo. A session's
//!   operations are `start_session` / `append_event` / `finish_session`; they
//!   have none of those, so declaring them as `Op` behaviors would be a lie
//!   with a `Verdict::Pass` on it. The gap is named in
//!   `docs/plans/2026-12-02-executable-entity.md` §2 and not papered over here.
//! - **Not a repair.** Nothing is rewritten. A record that disagrees with the
//!   world is a record that disagrees with the world, and that is the finding.

use anyhow::Result;
use physis_store::{load_observations, StorePaths};

use crate::session::{SessionRecord, SESSION_SOURCE};

/// One session, ready to be reconciled against the store it was written into.
pub struct SessionEntity {
    pub record: SessionRecord,
}

/// One place the record and the world disagree. Named, never scored: a moved
/// root and a fabricated citation are both divergences, and only the caller
/// knows which one matters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Divergence {
    /// An action or the finish event cites an observation seq the store does
    /// not hold. The citation cannot be checked, so the action is unproven.
    CitedObservationMissing { seq: u64, by: String },
    /// A citation resolves to a session-bookkeeping event rather than a world
    /// observation: a session cannot be evidence for itself.
    CitedSessionBookkeeping { seq: u64, by: String },
    /// A worker's worktree is gone. The branch may be merged and the directory
    /// removed on purpose; the record still says the work happened there.
    WorktreeGone { worker: String, path: String },
    /// The root the session ran against no longer exists.
    RootGone { path: String },
    /// A finished session claims more cited observations than it has actions
    /// and citations for. The record contradicts itself.
    FinishCountExceedsCitations { claimed: u64, held: u64 },
}

impl Divergence {
    pub fn describe(&self) -> String {
        match self {
            Divergence::CitedObservationMissing { seq, by } => {
                format!("{by} cites observation {seq}, which the store does not hold")
            }
            Divergence::CitedSessionBookkeeping { seq, by } => {
                format!("{by} cites observation {seq}, which is session bookkeeping")
            }
            Divergence::WorktreeGone { worker, path } => {
                format!("worker `{worker}` recorded worktree {path}, which is gone")
            }
            Divergence::RootGone { path } => format!("the root the session ran against is gone: {path}"),
            Divergence::FinishCountExceedsCitations { claimed, held } => format!(
                "the finish event claims {claimed} attributed observations but the record holds {held}"
            ),
        }
    }
}

/// What reconciliation found. The record is *not* replaced by the observation,
/// exactly as `Snapshot` reconciliation does not replace a model.
pub struct SessionReconciliation {
    pub divergences: Vec<Divergence>,
}

impl SessionReconciliation {
    pub fn agrees(&self) -> bool {
        self.divergences.is_empty()
    }
}

impl SessionEntity {
    pub fn new(record: SessionRecord) -> Self {
        Self { record }
    }

    /// Re-read the store and the filesystem, and report every disagreement.
    ///
    /// Three independent questions, in this order: does the session's root
    /// still exist, does every citation resolve to a world observation, and do
    /// the workers' worktrees still exist.
    pub fn reconcile(&self, paths: &StorePaths) -> Result<SessionReconciliation> {
        let mut divergences = Vec::new();

        if !self.record.root.is_empty() && !std::path::Path::new(&self.record.root).exists() {
            divergences.push(Divergence::RootGone {
                path: self.record.root.clone(),
            });
        }

        let (observations, _truncated) = load_observations(&paths.observations());
        let held: std::collections::BTreeMap<u64, &physis_kernel::Observation> =
            observations.iter().map(|o| (o.seq, o)).collect();

        let mut cited: Vec<(u64, String)> = self
            .record
            .actions
            .iter()
            .filter_map(|a| {
                a.observation_seq
                    .map(|seq| (seq, format!("action `{}`", a.tool)))
            })
            .collect();
        if let Some(finished) = &self.record.finished {
            cited.extend(
                finished
                    .cited
                    .iter()
                    .map(|seq| (*seq, "the finish event".to_string())),
            );
        }
        for (seq, by) in &cited {
            match held.get(seq) {
                None => divergences.push(Divergence::CitedObservationMissing {
                    seq: *seq,
                    by: by.clone(),
                }),
                Some(o) if o.source.0 == SESSION_SOURCE => {
                    divergences.push(Divergence::CitedSessionBookkeeping {
                        seq: *seq,
                        by: by.clone(),
                    })
                }
                Some(_) => {}
            }
        }

        for worker in &self.record.workers {
            if !worker.worktree.is_empty() && !std::path::Path::new(&worker.worktree).exists() {
                divergences.push(Divergence::WorktreeGone {
                    worker: worker.id.clone(),
                    path: worker.worktree.clone(),
                });
            }
        }

        if let Some(finished) = &self.record.finished {
            let held_citations = cited.len() as u64;
            if finished.observations > held_citations {
                divergences.push(Divergence::FinishCountExceedsCitations {
                    claimed: finished.observations,
                    held: held_citations,
                });
            }
        }

        Ok(SessionReconciliation { divergences })
    }
}
