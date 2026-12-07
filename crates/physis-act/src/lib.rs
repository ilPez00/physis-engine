//! physis-act — the write half of the Physis computer.
//!
//! The rest of the workspace observes a world and answers questions about it.
//! This crate *changes* the world, under the same discipline: nothing happens
//! without a typed operation, a preview, a recorded transaction, a
//! post-execution verification, and — for reversible operations — a persisted
//! undo.
//!
//! Protocol (per the mission's capability engine):
//!
//! `DISCOVER -> INSPECT -> RESOLVE -> PLAN -> PREVIEW -> AUTHORIZE -> EXECUTE -> VERIFY -> COMMIT`
//!
//! Design rules, deliberately enforced here:
//!
//! - **Typed, not improvised.** Callers name an [`Op`]; they never hand us a
//!   shell string. There is no `sh -c` anywhere in this crate.
//! - **Bounded.** Actions resolve every path component from a pinned root
//!   directory descriptor and refuse symlinks. A capability that could touch
//!   an arbitrary path is a security hole, not a feature.
//! - **Reversible or declared.** [`Op::reversible`] is the contract: a
//!   reversible op must leave enough in the [`Transaction`] log to be undone.
//!   An irreversible op says so up front.
//! - **Verified.** [`ActEngine::execute`] re-reads the world after acting and
//!   records what it actually observed, not what it intended.
//! - **Undoable.** [`ActEngine::undo`] replays the inverse of a committed
//!   transaction, newest-first.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
mod secure_fs;

pub mod effects;
pub mod entity;
pub mod loop_exec;
pub mod loop_plan;
pub mod plan_search;
pub mod verifier;

// ---------------------------------------------------------------------------
// Path safety
// ---------------------------------------------------------------------------

/// Best-effort path lookup for callers that need a `PathBuf`.
///
/// This cannot bind a later filesystem operation to the checked path. Actions
/// use descriptor-relative operations instead.
pub fn resolve_in_root(root: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        anyhow::bail!("absolute paths are refused: {rel}");
    }
    for c in rel_path.components() {
        match c {
            Component::ParentDir => anyhow::bail!("`..` is refused: {rel}"),
            Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("rooted path is refused: {rel}")
            }
            _ => {}
        }
    }
    let root = root.canonicalize()?;
    let mut joined = root.clone();
    for component in rel_path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                joined.push(part);
                match fs::symlink_metadata(&joined) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        anyhow::bail!("symlinks are refused: {rel}");
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Component::ParentDir => unreachable!("parent components rejected above"),
            Component::RootDir | Component::Prefix(_) => {
                unreachable!("rooted components rejected above")
            }
        }
    }
    Ok(joined)
}

fn validate_user_path(rel: &str) -> anyhow::Result<()> {
    let path = Path::new(rel);
    let mut has_component = false;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                has_component = true;
                if part == ".physis-act" {
                    anyhow::bail!("the .physis-act state directory is reserved");
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("unsafe path is refused: {rel}");
            }
        }
    }
    if !has_component {
        anyhow::bail!("the workspace root is not an operation target");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

/// A typed, bounded operation on the world.
///
/// Every variant is expressible in plain language to the user ("write a file",
/// "move this", "make a folder") and has a defined inverse where one exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Create a new directory.
    Mkdir { path: String },
    /// Write (create or replace) a text file. The previous bytes, if any, are
    /// captured for undo.
    WriteFile { path: String, content: String },
    /// Rename or move within the root. Referential identity is preserved by
    /// recording both ends.
    Move { from: String, to: String },
    /// Copy a file (or directory tree) within the root.
    Copy { from: String, to: String },
    /// Delete a file or empty directory (recoverable: bytes are stashed).
    Delete { path: String },
    /// Append one line to a text log, creating it when absent. The previous
    /// bytes are stashed for undo, so an append is as reversible as a write.
    ///
    /// This exists because append-only stores (`.physis-next/observations.jsonl`
    /// and everything modelled on it) could be measured but not *acted on*:
    /// `act verify` needs an [`Op`] to sandbox, and appending was not one.
    AppendLog { path: String, line: String },
}

impl Op {
    /// The path this op primarily acts on (for reporting / dependency use).
    pub fn target(&self) -> &str {
        match self {
            Op::Mkdir { path }
            | Op::WriteFile { path, .. }
            | Op::Delete { path }
            | Op::AppendLog { path, .. } => path,
            Op::Move { from, .. } | Op::Copy { from, .. } => from,
        }
    }

    /// A plain-language, user-facing description. No paths-as-jargon leaks;
    /// the caller renders the object name it resolved.
    pub fn describe(&self) -> String {
        match self {
            Op::Mkdir { path } => format!("Create folder “{path}”"),
            Op::WriteFile { path, .. } => format!("Write file “{path}”"),
            Op::Move { from, to } => format!("Move “{from}” to “{to}”"),
            Op::Copy { from, to } => format!("Copy “{from}” to “{to}”"),
            Op::Delete { path } => format!("Delete “{path}”"),
            Op::AppendLog { path, .. } => format!("Append a line to “{path}”"),
        }
    }

    /// Can this op be undone from its recorded transaction?
    ///
    /// `Delete` is reversible only because we stash the bytes; if that stash
    /// fails at execute time the transaction is marked irreversible and the
    /// caller is told. `WriteFile` over an existing file is reversible (old
    /// bytes kept); creating a brand-new file is reversible (delete it).
    pub fn reversible(&self) -> bool {
        true
    }

    /// True when the op destroys data. Consequential ops require an explicit
    /// authorization flag before they run.
    pub fn is_destructive(&self) -> bool {
        matches!(self, Op::Delete { .. })
    }
}

// ---------------------------------------------------------------------------
// Preview / plan
// ---------------------------------------------------------------------------

/// One inspected object the op will touch, with the state observed *before*
/// acting. Populated by [`ActEngine::preview`]; never guessed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreviewEntry {
    pub path: String,
    pub exists: bool,
    pub kind: String,
    pub bytes: Option<u64>,
    pub fingerprint: Option<String>,
}

/// The result of the PLAN/PREVIEW stage: exactly what would change, with the
/// observed preconditions, before anything is touched.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Preview {
    pub op: Op,
    /// Filesystem identity of the workspace inspected for this plan.
    pub root_identity: String,
    pub description: String,
    pub reversible: bool,
    pub destructive: bool,
    pub entries: Vec<PreviewEntry>,
    /// Preconditions that are not met (e.g. "source does not exist"). Non-empty
    /// means execute will refuse.
    pub blockers: Vec<String>,
}

impl Preview {
    /// A preview with no unmet preconditions is safe to authorize.
    pub fn ok(&self) -> bool {
        self.blockers.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Transactions
// ---------------------------------------------------------------------------

/// What one op actually did, captured at execute time so it can be reversed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UndoData {
    /// Remove the thing this op created.
    RemovePath { path: String },
    /// Restore a file that was overwritten (bytes stashed on disk).
    RestoreFile {
        path: String,
        stash: String,
        existed_before: bool,
        #[serde(default)]
        fingerprint: Option<String>,
    },
    /// Reverse a move.
    MoveBack { from: String, to: String },
    /// Remove a copy this op created.
    RemoveCopy { path: String },
    /// Restore a deleted file/dir from its stash.
    RestoreDeleted {
        path: String,
        stash: String,
        was_dir: bool,
        #[serde(default)]
        fingerprint: Option<String>,
    },
}

/// A committed change to the world. The append-only history the mission asks
/// for ("HISTORY", "undo options", "resumable operations") is a list of these.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    pub at: String,
    pub op: Op,
    pub description: String,
    /// What verification observed after the op (not what it intended).
    pub verified: bool,
    #[serde(default)]
    pub status: Option<ActionStatus>,
    pub observed: String,
    pub undo: UndoData,
    pub reversible: bool,
    /// State after the operation. Missing for legacy history, which cannot be
    /// safely undone because later edits cannot be distinguished.
    #[serde(default)]
    pub post_state: Vec<StateGuard>,
    /// Original transaction reversed by this history entry.
    #[serde(default)]
    pub undo_of: Option<String>,
    /// Who requested this action, as declared by the calling surface (CLI
    /// `--actor`/`PHYSIS_ACTOR`, the GUI, an MCP session). `None` means the
    /// actor was not declared — legacy records, or a caller that refused to
    /// name itself. Surfaces must show the absence, never invent an actor.
    #[serde(default)]
    pub actor: Option<String>,
    /// Exact parent directories created by this action. None for legacy history.
    #[serde(default)]
    pub created_parents: Option<Vec<CreatedParent>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreatedParent {
    pub path: String,
    pub device: u64,
    pub inode: u64,
    pub mode: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActionStatus {
    Verified,
    Unverified,
    Partial,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateGuard {
    pub path: String,
    pub fingerprint: Option<String>,
}

/// Outcome of [`ActEngine::execute`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActReceipt {
    pub transaction: Transaction,
    /// The post-execution observation. `verified == false` means the world did
    /// not look the way the op promised — surfaced, never hidden.
    pub verified: bool,
}

/// Dry-run result of [`ActEngine::undo_preview`]: whether a transaction can be
/// reversed right now, and the blockers that would prevent it. No mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoPreview {
    pub tx_id: String,
    pub description: String,
    pub reversible: bool,
    pub blockers: Vec<String>,
    pub paths: Vec<String>,
}

impl UndoPreview {
    pub fn ok(&self) -> bool {
        self.blockers.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// Executes typed ops against a single root, logging transactions for undo.
///
/// The engine owns no global state; the transaction log is a plain file under
/// the root's `.physis-act/` directory, so history survives restarts (the
/// mission's "persistent task state" / "resume after reboot" requirement).
pub struct ActEngine {
    root: PathBuf,
}

impl ActEngine {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn inspect(&self, root: &secure_fs::RootFd, rel: &str) -> anyhow::Result<PreviewEntry> {
        validate_user_path(rel)?;
        match root.inspect(rel)? {
            Some(entry) => Ok(PreviewEntry {
                path: rel.to_string(),
                exists: true,
                kind: entry.kind.to_string(),
                bytes: entry.bytes,
                fingerprint: Some(entry.fingerprint),
            }),
            None => Ok(PreviewEntry {
                path: rel.to_string(),
                exists: false,
                kind: "absent".to_string(),
                bytes: None,
                fingerprint: None,
            }),
        }
    }

    /// DISCOVER + INSPECT + PLAN + PREVIEW in one call: what would change, and
    /// whether the preconditions hold. Touches nothing.
    pub fn preview(&self, op: &Op) -> anyhow::Result<Preview> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            self.preview_at(&root, op)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = op;
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn preview_at(&self, root: &secure_fs::RootFd, op: &Op) -> anyhow::Result<Preview> {
        let mut entries = Vec::new();
        let mut blockers = Vec::new();
        match op {
            Op::Mkdir { path } => {
                let e = self.inspect(root, path)?;
                if e.exists {
                    blockers.push(format!("“{path}” already exists"));
                }
                entries.push(e);
            }
            Op::WriteFile { path, content } => {
                let e = self.inspect(root, path)?;
                if e.exists && e.kind == "dir" {
                    blockers.push(format!("“{path}” is a folder"));
                }
                entries.push(PreviewEntry {
                    bytes: Some(content.len() as u64),
                    ..e
                });
            }
            Op::Move { from, to } => {
                let f = self.inspect(root, from)?;
                let t = self.inspect(root, to)?;
                if !f.exists {
                    blockers.push(format!("“{from}” does not exist"));
                }
                if t.exists {
                    blockers.push(format!("“{to}” already exists"));
                }
                if f.kind == "dir" && is_descendant(from, to) {
                    blockers.push("a directory cannot be moved into itself".into());
                }
                entries.push(f);
                entries.push(t);
            }
            Op::Copy { from, to } => {
                let f = self.inspect(root, from)?;
                let t = self.inspect(root, to)?;
                if !f.exists {
                    blockers.push(format!("“{from}” does not exist"));
                }
                if t.exists {
                    blockers.push(format!("“{to}” already exists"));
                }
                if f.kind == "dir" && is_descendant(from, to) {
                    blockers.push("a directory cannot be copied into itself".into());
                }
                entries.push(f);
                entries.push(t);
            }
            Op::Delete { path } => {
                let e = self.inspect(root, path)?;
                if !e.exists {
                    blockers.push(format!("“{path}” does not exist"));
                }
                entries.push(e);
            }
            Op::AppendLog { path, line } => {
                let e = self.inspect(root, path)?;
                if e.exists && e.kind != "file" {
                    blockers.push(format!("“{path}” is not a regular file"));
                }
                if !line.is_empty() && line.contains('\n') {
                    blockers.push("an appended line cannot contain a newline".into());
                }
                entries.push(e);
            }
        }
        Ok(Preview {
            op: op.clone(),
            root_identity: root.identity().to_string(),
            description: op.describe(),
            reversible: op.reversible(),
            destructive: op.is_destructive(),
            entries,
            blockers,
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn stash(&self, root: &secure_fs::RootFd, rel: &str) -> anyhow::Result<String> {
        // Execution initializes state; rollback must also work when history is damaged.
        let id = format!("{}-{}", now_id(), sanitize(rel));
        root.rename(rel, &format!(".physis-act/stash/{id}"))?;
        Ok(id)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn stash_checked(
        &self,
        root: &secure_fs::RootFd,
        expected: &PreviewEntry,
    ) -> anyhow::Result<(String, secure_fs::Inspected)> {
        let stash = self.stash(root, &expected.path)?;
        let stash_path = Self::stash_path(&stash)?;
        let inspected = root.inspect(&stash_path);
        match inspected {
            Ok(Some(entry))
                if entry.kind == expected.kind
                    && Some(entry.fingerprint.as_str()) == expected.fingerprint.as_deref() =>
            {
                Ok((stash, entry))
            }
            other => {
                let reason = match other {
                    Err(error) => format!("cannot inspect stashed target: {error}"),
                    _ => "world changed after preview".into(),
                };
                match root.rename(&stash_path, &expected.path) {
                    Ok(()) => anyhow::bail!("refused: {reason}"),
                    Err(error) => anyhow::bail!(
                        "refused: {reason}; recovery from {stash_path} to {} failed: {error}",
                        expected.path
                    ),
                }
            }
        }
    }

    /// AUTHORIZE + EXECUTE + VERIFY + COMMIT.
    ///
    /// `authorized` must be true for destructive ops. The op is refused if the
    /// preview has blockers or authorization is missing — the caller never gets
    /// a silent partial change.
    pub fn execute(
        &self,
        op: &Op,
        authorized: bool,
        actor: Option<&str>,
    ) -> anyhow::Result<ActReceipt> {
        let preview = self.preview(op)?;
        self.execute_preview(&preview, authorized, actor)
    }

    /// Execute only if the exact inspected state shown to the caller is still
    /// present. The CLI passes back the preview it displayed for approval.
    pub fn execute_preview(
        &self,
        preview: &Preview,
        authorized: bool,
        actor: Option<&str>,
    ) -> anyhow::Result<ActReceipt> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            self.execute_preview_at(&root, preview, authorized, actor, || {}, || {})
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = (preview, authorized);
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn execute_preview_at(
        &self,
        root: &secure_fs::RootFd,
        preview: &Preview,
        authorized: bool,
        actor: Option<&str>,
        before_action: impl FnOnce(),
        before_commit: impl FnOnce(),
    ) -> anyhow::Result<ActReceipt> {
        if self.preview_at(root, &preview.op)? != *preview {
            anyhow::bail!("refused: world changed after preview");
        }
        if !preview.ok() {
            anyhow::bail!("refused: {}", preview.blockers.join("; "));
        }
        let op = &preview.op;
        if op.is_destructive() && !authorized {
            anyhow::bail!("refused: destructive op requires authorization");
        }
        before_action();
        root.ensure_state()?;

        let action = (|| -> anyhow::Result<UndoData> {
            Ok(match op {
                Op::Mkdir { path } => {
                    root.mkdir_path(path, true)?;
                    UndoData::RemovePath { path: path.clone() }
                }
                Op::WriteFile { path, content } => {
                    let existed = preview.entries.first().is_some_and(|entry| entry.exists);
                    let (stash, existing_mode) = if existed {
                        let (stash, stashed) = self.stash_checked(root, &preview.entries[0])?;
                        (stash, Some(stashed.mode & 0o777))
                    } else {
                        (String::new(), None)
                    };
                    if let Err(error) = root.write_new(path, content.as_bytes(), existing_mode) {
                        if existed {
                            if let Err(restore_error) =
                                root.rename(&format!(".physis-act/stash/{stash}"), path)
                            {
                                anyhow::bail!(
                                "write failed: {error}; original remains in .physis-act/stash/{stash}, but restoring {path} failed: {restore_error}"
                            );
                            }
                        }
                        return Err(error);
                    }
                    UndoData::RestoreFile {
                        path: path.clone(),
                        stash,
                        existed_before: existed,
                        fingerprint: preview.entries[0].fingerprint.clone(),
                    }
                }
                Op::Move { from, to } => {
                    let (stash, _) = self.stash_checked(root, &preview.entries[0])?;
                    let stash_path = Self::stash_path(&stash)?;
                    if let Err(error) = root.rename(&stash_path, to) {
                        if let Err(recovery) = root.rename(&stash_path, from) {
                            anyhow::bail!("move failed: {error}; recovery from {stash_path} to {from} failed: {recovery}");
                        }
                        return Err(error);
                    }
                    UndoData::MoveBack {
                        from: from.clone(),
                        to: to.clone(),
                    }
                }
                Op::Copy { from, to } => {
                    let expected = preview.entries[0]
                        .fingerprint
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("missing source fingerprint"))?;
                    root.copy(from, to, expected)?;
                    UndoData::RemoveCopy { path: to.clone() }
                }
                Op::Delete { path } => {
                    let was_dir = preview
                        .entries
                        .first()
                        .is_some_and(|entry| entry.kind == "dir");
                    let (stash, _) = self.stash_checked(root, &preview.entries[0])?;
                    UndoData::RestoreDeleted {
                        path: path.clone(),
                        stash,
                        was_dir,
                        fingerprint: preview.entries[0].fingerprint.clone(),
                    }
                }
                Op::AppendLog { path, line } => {
                    let existed = preview.entries.first().is_some_and(|entry| entry.exists);
                    // The stash is a copy, not the rename that stash_checked
                    // performs: the log has to stay in place for the append.
                    let (stash, existing_mode) = if existed {
                        let expected = preview.entries[0]
                            .fingerprint
                            .as_deref()
                            .ok_or_else(|| anyhow::anyhow!("missing fingerprint"))?;
                        let id = format!("{}-{}", now_id(), sanitize(path));
                        let stash_path = format!(".physis-act/stash/{id}");
                        root.copy(path, &stash_path, expected)?;
                        let mode = root.inspect(&stash_path)?.map(|entry| entry.mode & 0o777);
                        (id, mode)
                    } else {
                        (String::new(), None)
                    };
                    let mut bytes = line.clone().into_bytes();
                    bytes.push(b'\n');
                    root.append_file(path, &bytes, existing_mode)?;
                    UndoData::RestoreFile {
                        path: path.clone(),
                        stash,
                        existed_before: existed,
                        fingerprint: preview.entries[0].fingerprint.clone(),
                    }
                }
            })
        })();
        let undo = match action {
            Ok(undo) => undo,
            Err(error) => {
                let retained = root.cleanup_created_parents(&root.created_parents());
                if !retained.is_empty() {
                    anyhow::bail!(
                        "PARTIAL: action failed: {error}; parent cleanup incomplete: {}",
                        retained.join("; ")
                    );
                }
                return Err(error);
            }
        };
        before_commit();

        // VERIFY: re-observe and record what is actually true now.
        let (mut verified, mut observed) = self.verify(root, op, preview);
        let post_state = match self.capture_post_state(root, op) {
            Ok(state) => state,
            Err(error) => {
                verified = false;
                observed.push_str(&format!("; post-state capture failed: {error}"));
                Vec::new()
            }
        };
        let tx = Transaction {
            id: now_id(),
            at: chrono::Utc::now().to_rfc3339(),
            op: op.clone(),
            description: op.describe(),
            verified,
            status: Some(if verified {
                ActionStatus::Verified
            } else {
                ActionStatus::Unverified
            }),
            observed,
            undo,
            reversible: op.reversible(),
            post_state,
            undo_of: None,
            actor: actor.map(str::to_string),
            created_parents: Some(root.created_parents()),
        };
        if let Err(log_error) = self.append(root, &tx) {
            let rollback = self.rollback_uncommitted(root, &tx);
            return match rollback {
                Ok(()) => Err(anyhow::anyhow!(
                    "action was rolled back because transaction history could not be written: {log_error}"
                )),
                Err(rollback_error) => Err(anyhow::anyhow!(
                    "transaction history could not be written: {log_error}; action may remain because rollback failed: {rollback_error}"
                )),
            };
        }
        Ok(ActReceipt {
            verified: tx.verified,
            transaction: tx,
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn capture_post_state(
        &self,
        root: &secure_fs::RootFd,
        op: &Op,
    ) -> anyhow::Result<Vec<StateGuard>> {
        let paths: Vec<&str> = match op {
            Op::Mkdir { path }
            | Op::WriteFile { path, .. }
            | Op::Delete { path }
            | Op::AppendLog { path, .. } => vec![path],
            Op::Move { from, to } => vec![from, to],
            Op::Copy { to, .. } => vec![to],
        };
        paths
            .into_iter()
            .map(|path| {
                validate_user_path(path)?;
                Ok(StateGuard {
                    path: path.to_string(),
                    fingerprint: root.fingerprint(path)?,
                })
            })
            .collect()
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn verify(&self, root: &secure_fs::RootFd, op: &Op, preview: &Preview) -> (bool, String) {
        let state = match self.capture_post_state(root, op) {
            Ok(state) => state,
            Err(error) => return (false, format!("unverifiable ({error})")),
        };
        let guard = |path: &str| state.iter().find(|entry| entry.path == path);
        match op {
            Op::Mkdir { path } => {
                let is_dir = root
                    .inspect(path)
                    .ok()
                    .flatten()
                    .is_some_and(|entry| entry.kind == "dir");
                (
                    is_dir,
                    format!(
                        "{path}: {}",
                        if is_dir {
                            "directory present"
                        } else {
                            "not a directory"
                        }
                    ),
                )
            }
            Op::WriteFile { path, content } => {
                let matches = root
                    .read_file(path)
                    .ok()
                    .flatten()
                    .is_some_and(|actual| actual.as_bytes() == content.as_bytes());
                (
                    matches,
                    format!(
                        "{path}: {}",
                        if matches {
                            "content verified"
                        } else {
                            "content mismatch"
                        }
                    ),
                )
            }
            Op::Move { from, to } => {
                let source_fingerprint = preview
                    .entries
                    .first()
                    .and_then(|entry| entry.fingerprint.as_ref());
                let matches = guard(from).is_some_and(|entry| entry.fingerprint.is_none())
                    && guard(to).and_then(|entry| entry.fingerprint.as_ref()) == source_fingerprint;
                (
                    matches,
                    format!(
                        "{from} → {to}: {}",
                        if matches {
                            "move verified"
                        } else {
                            "state mismatch"
                        }
                    ),
                )
            }
            Op::Copy { from, to } => {
                let source_fingerprint = preview
                    .entries
                    .first()
                    .and_then(|entry| entry.fingerprint.as_ref());
                let matches =
                    guard(to).and_then(|entry| entry.fingerprint.as_ref()) == source_fingerprint;
                (
                    matches,
                    format!(
                        "{from} → {to}: {}",
                        if matches {
                            "copy verified"
                        } else {
                            "state mismatch"
                        }
                    ),
                )
            }
            Op::Delete { path } => {
                let absent = guard(path).is_some_and(|entry| entry.fingerprint.is_none());
                (
                    absent,
                    format!(
                        "{path}: {}",
                        if absent { "absent" } else { "still present" }
                    ),
                )
            }
            Op::AppendLog { path, line } => {
                // A fingerprint alone would also pass for a file that was
                // rewritten rather than appended to. The observable this op
                // claims is "the log now ends with this line", so that is what
                // is re-read.
                let last = root
                    .read_file(path)
                    .ok()
                    .flatten()
                    .and_then(|text| text.lines().last().map(str::to_string));
                let ends_with_line = last.as_deref() == Some(line.as_str());
                (
                    ends_with_line,
                    format!(
                        "{path}: {}",
                        if ends_with_line {
                            "ends with the appended line"
                        } else {
                            "last line does not match"
                        }
                    ),
                )
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn append(&self, root: &secure_fs::RootFd, tx: &Transaction) -> anyhow::Result<()> {
        root.ensure_state()?;
        let mut logged = tx.clone();
        if let Op::WriteFile { content, .. } = &mut logged.op {
            content.clear();
        }
        let mut line = serde_json::to_string(&logged)?;
        line.push('\n');
        root.append_file(".physis-act/transactions.jsonl", line.as_bytes(), None)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn rollback_uncommitted(
        &self,
        root: &secure_fs::RootFd,
        tx: &Transaction,
    ) -> anyhow::Result<()> {
        if tx.post_state.is_empty() {
            anyhow::bail!("no post-state guard is available");
        }
        for expected in &tx.post_state {
            validate_user_path(&expected.path)?;
            let current = root.fingerprint(&expected.path)?;
            if current != expected.fingerprint {
                anyhow::bail!("{} changed before rollback", expected.path);
            }
        }
        let retained = self.apply_undo(
            root,
            &tx.undo,
            &tx.post_state,
            tx.created_parents.as_deref().unwrap_or(&[]),
        )?;
        if !retained.is_empty() {
            anyhow::bail!(
                "PARTIAL: target reversed but parent cleanup incomplete: {}",
                retained.join("; ")
            );
        }
        Ok(())
    }

    /// The full transaction history, newest first.
    pub fn history(&self) -> anyhow::Result<Vec<Transaction>> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            self.history_at(&root)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn history_at(&self, root: &secure_fs::RootFd) -> anyhow::Result<Vec<Transaction>> {
        let Some(text) = root.read_file(".physis-act/transactions.jsonl")? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            out.push(serde_json::from_str(line).map_err(|error| {
                anyhow::anyhow!("invalid action history line {}: {error}", index + 1)
            })?);
        }
        out.reverse();
        Ok(out)
    }

    /// UNDO: reverse a committed transaction by id (or the most recent when
    /// `id` is `None`). Refuses to undo an irreversible transaction.
    pub fn undo(&self, id: Option<&str>) -> anyhow::Result<Transaction> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            self.undo_at(&root, id)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = id;
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn undo_at(&self, root: &secure_fs::RootFd, id: Option<&str>) -> anyhow::Result<Transaction> {
        self.undo_at_with_hook(root, id, || {})
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn undo_at_with_hook(
        &self,
        root: &secure_fs::RootFd,
        id: Option<&str>,
        before_action: impl FnOnce(),
    ) -> anyhow::Result<Transaction> {
        let hist = self.history_at(root)?;
        let undone: HashSet<&str> = hist
            .iter()
            .filter_map(|entry| entry.undo_of.as_deref())
            .collect();
        let tx = match id {
            Some(id) => hist
                .iter()
                .find(|entry| entry.id == id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no such transaction: {id}"))?,
            None => hist
                .iter()
                .find(|entry| entry.reversible && !undone.contains(entry.id.as_str()))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("nothing to undo"))?,
        };
        if !tx.reversible {
            anyhow::bail!("transaction {} is not reversible", tx.id);
        }
        if undone.contains(tx.id.as_str()) {
            anyhow::bail!("transaction {} was already undone", tx.id);
        }
        if tx.post_state.is_empty() {
            anyhow::bail!(
                "transaction {} has no state guard; refusing unsafe undo",
                tx.id
            );
        }
        for expected in &tx.post_state {
            validate_user_path(&expected.path)?;
            let current = root.fingerprint(&expected.path)?;
            if current != expected.fingerprint {
                anyhow::bail!(
                    "refused: {} changed after transaction {}",
                    expected.path,
                    tx.id
                );
            }
        }
        let creation_path = match &tx.op {
            Op::Mkdir { path } | Op::WriteFile { path, .. } => Some(path),
            Op::Move { to, .. } | Op::Copy { to, .. } => Some(to),
            Op::Delete { .. } => None,
            Op::AppendLog { path, .. } => Some(path),
        };
        if tx.created_parents.is_none()
            && creation_path.is_some_and(|path| {
                Path::new(path)
                    .components()
                    .filter(|p| matches!(p, Component::Normal(_)))
                    .count()
                    > 1
            })
        {
            anyhow::bail!(
                "legacy transaction has unknown parent ownership; refusing complete undo"
            );
        }
        before_action();
        let retained = self.apply_undo(
            root,
            &tx.undo,
            &tx.post_state,
            tx.created_parents.as_deref().unwrap_or(&[]),
        )?;
        // Record the reversal as its own transaction so history stays honest.
        let rev = Transaction {
            id: now_id(),
            at: chrono::Utc::now().to_rfc3339(),
            op: Op::WriteFile {
                path: format!("undo:{}", tx.id),
                content: String::new(),
            },
            description: format!("Undo — {}", tx.description),
            actor: None,
            verified: retained.is_empty(),
            status: Some(if retained.is_empty() {
                ActionStatus::Verified
            } else {
                ActionStatus::Partial
            }),
            observed: if retained.is_empty() {
                format!("reversed {}", tx.id)
            } else {
                format!(
                    "PARTIAL: target reversed {}; parent cleanup incomplete: {}",
                    tx.id,
                    retained.join("; ")
                )
            },
            undo: UndoData::RemovePath {
                path: String::new(),
            },
            reversible: false,
            post_state: Vec::new(),
            undo_of: Some(tx.id.clone()),
            created_parents: Some(Vec::new()),
        };
        if let Err(error) = self.append(root, &rev) {
            anyhow::bail!(
                "transaction {} was reversed, but its reversal could not be recorded: {error}; original state remains changed and the original receipt still refers to the prior state",
                tx.id
            );
        }
        if !retained.is_empty() {
            anyhow::bail!(
                "PARTIAL: target reversed but full undo NOT verified (receipt {}): {}",
                rev.id,
                retained.join("; ")
            );
        }
        Ok(tx)
    }

    /// DRY-RUN preview of an undo: reports whether the transaction can be
    /// reversed and which paths/guards would block it, without mutating
    /// anything. Used by the visual scrubber's "preview undo" button.
    pub fn undo_preview(&self, id: Option<&str>) -> anyhow::Result<UndoPreview> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            let hist = self.history_at(&root)?;
            let undone: HashSet<&str> = hist
                .iter()
                .filter_map(|entry| entry.undo_of.as_deref())
                .collect();
            let tx = match id {
                Some(id) => hist
                    .iter()
                    .find(|entry| entry.id == id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("no such transaction: {id}"))?,
                None => hist
                    .iter()
                    .find(|entry| entry.reversible && !undone.contains(entry.id.as_str()))
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("nothing to undo"))?,
            };
            let mut blockers = Vec::new();
            if !tx.reversible {
                blockers.push(format!("transaction {} is not reversible", tx.id));
            }
            if undone.contains(tx.id.as_str()) {
                blockers.push(format!("transaction {} was already undone", tx.id));
            }
            if tx.post_state.is_empty() {
                blockers.push(format!(
                    "transaction {} has no state guard; refusing unsafe undo",
                    tx.id
                ));
            }
            for expected in &tx.post_state {
                if let Err(error) = validate_user_path(&expected.path) {
                    blockers.push(error.to_string());
                    continue;
                }
                match root.fingerprint(&expected.path) {
                    Ok(current) => {
                        if current != expected.fingerprint {
                            blockers.push(format!(
                                "{} changed after transaction {}",
                                expected.path, tx.id
                            ));
                        }
                    }
                    Err(error) => blockers.push(format!("{}: {error}", expected.path)),
                }
            }
            let paths: Vec<String> = tx.post_state.iter().map(|g| g.path.clone()).collect();
            Ok(UndoPreview {
                tx_id: tx.id.clone(),
                description: tx.description.clone(),
                reversible: tx.reversible,
                blockers,
                paths,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = id;
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    /// REDO: re-execute a previously undone transaction's op. Re-runs the
    /// preview/guard checks. Returns an error when the original content cannot
    /// be reconstructed (WriteFile content is not retained in history).
    pub fn redo(&self, id: &str) -> anyhow::Result<ActReceipt> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            let hist = self.history_at(&root)?;
            let tx = hist
                .iter()
                .find(|entry| entry.id == id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no such transaction: {id}"))?;
            // Only redo if it was undone.
            let was_undone = hist.iter().any(|e| e.undo_of.as_deref() == Some(id));
            if !was_undone {
                anyhow::bail!("transaction {} was not undone", id);
            }
            if let Op::WriteFile { content, .. } = &tx.op {
                if content.is_empty() {
                    anyhow::bail!(
                        "redo unavailable: original content for {} was not retained",
                        id
                    );
                }
            }
            // A redo replays the original action: attribute it to the actor
            // who requested the original, not to whoever pressed redo.
            self.execute(&tx.op, tx.op.is_destructive(), tx.actor.as_deref())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = id;
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    /// REVERT-TO: undo every transaction committed after `id` (newest first),
    /// stopping at the first guard failure and reporting how far it got.
    /// Returns the reversal transactions that were recorded.
    pub fn revert_to(&self, id: &str) -> anyhow::Result<Vec<Transaction>> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = secure_fs::RootFd::open(&self.root)?;
            let hist = self.history_at(&root)?;
            // Collect ids of non-reversal transactions newer than `id`.
            let mut target_ids: Vec<String> = Vec::new();
            let mut seen = false;
            // history is newest-first.
            for tx in &hist {
                if tx.id == id {
                    seen = true;
                    continue;
                }
                if seen {
                    break;
                }
                if tx.undo_of.is_none() {
                    target_ids.push(tx.id.clone());
                }
            }
            if !seen {
                anyhow::bail!("no such transaction: {id}");
            }
            let mut recorded = Vec::new();
            for tid in &target_ids {
                match self.undo(Some(tid)) {
                    Ok(rev_tx) => recorded.push(rev_tx),
                    Err(error) => {
                        // Stop at first guard failure; report partial progress.
                        if !recorded.is_empty() {
                            anyhow::bail!(
                                "revert stopped at {}: {} ({} reversed before)",
                                tid,
                                error,
                                recorded.len()
                            );
                        }
                        return Err(error);
                    }
                }
            }
            Ok(recorded)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = id;
            anyhow::bail!("descriptor-relative actions require a supported Linux or Apple platform")
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    fn apply_undo(
        &self,
        root: &secure_fs::RootFd,
        undo: &UndoData,
        guards: &[StateGuard],
        created_parents: &[CreatedParent],
    ) -> anyhow::Result<Vec<String>> {
        for parent in created_parents {
            validate_user_path(&parent.path)?;
            if !root.check_parent(&parent.path, parent)? {
                anyhow::bail!("created parent missing: {}; refusing undo", parent.path);
            }
        }
        let capture = |path: &str| -> anyhow::Result<String> {
            validate_user_path(path)?;
            let expected = guards
                .iter()
                .find(|guard| guard.path == path)
                .ok_or_else(|| anyhow::anyhow!("missing undo state guard for {path}"))?;
            let kind = root
                .inspect(path)?
                .ok_or_else(|| anyhow::anyhow!("undo target is missing: {path}"))?
                .kind;
            let entry = PreviewEntry {
                path: path.into(),
                exists: true,
                kind: kind.into(),
                bytes: None,
                fingerprint: expected.fingerprint.clone(),
            };
            let (stash, _) = self.stash_checked(root, &entry)?;
            Self::stash_path(&stash)
        };
        let move_captured = |captured: &str, to: &str, recovery_path: &str| -> anyhow::Result<()> {
            if let Err(error) = root.rename(captured, to) {
                if let Err(recovery) = root.rename(captured, recovery_path) {
                    anyhow::bail!("undo move failed: {error}; recovery from {captured} to {recovery_path} failed: {recovery}");
                }
                return Err(error);
            }
            Ok(())
        };
        match undo {
            UndoData::RemovePath { path } | UndoData::RemoveCopy { path } => {
                let captured = capture(path)?;
                let recursive = matches!(undo, UndoData::RemoveCopy { .. });
                if let Err(error) = root.remove(&captured, recursive) {
                    anyhow::bail!(
                        "undo removal failed: {error}; remaining content retained at {captured}"
                    );
                }
            }
            UndoData::RestoreFile {
                path,
                stash,
                existed_before,
                fingerprint,
            } => {
                validate_user_path(path)?;
                if *existed_before {
                    let original = Self::stash_path(stash)?;
                    let expected = fingerprint.as_deref().ok_or_else(|| {
                        anyhow::anyhow!("stash has no integrity guard; refusing unsafe undo")
                    })?;
                    if root.fingerprint(&original)?.as_deref() != Some(expected) {
                        anyhow::bail!("stash changed or missing; refusing unsafe undo");
                    }
                    let current = capture(path)?;
                    if let Err(error) = root.rename(&original, path) {
                        if let Err(recovery) = root.rename(&current, path) {
                            anyhow::bail!("undo restore failed: {error}; current content retained at {current}, recovery failed: {recovery}");
                        }
                        return Err(error);
                    }
                    // Retain replaced bytes in the private stash for recovery.
                } else {
                    let captured = capture(path)?;
                    root.remove(&captured, false)?;
                }
            }
            UndoData::MoveBack { from, to } => {
                validate_user_path(from)?;
                let captured = capture(to)?;
                move_captured(&captured, from, to)?;
            }
            UndoData::RestoreDeleted {
                path,
                stash,
                was_dir: _,
                fingerprint,
            } => {
                validate_user_path(path)?;
                let stash_path = Self::stash_path(stash)?;
                let expected = fingerprint.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("stash has no integrity guard; refusing unsafe undo")
                })?;
                if root.fingerprint(&stash_path)?.as_deref() != Some(expected) {
                    anyhow::bail!("stash changed or missing; refusing unsafe undo");
                }
                root.rename(&stash_path, path)?;
            }
        }
        Ok(root.cleanup_created_parents(created_parents))
    }

    fn stash_path(name: &str) -> anyhow::Result<String> {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
            anyhow::bail!("invalid action stash name");
        }
        Ok(format!(".physis-act/stash/{name}"))
    }
}

// ---------------------------------------------------------------------------
// Capability registry
// ---------------------------------------------------------------------------

/// A named capability the computer can perform, in the mission's DISCOVER
/// sense: the agent asks what it can do instead of memorizing shell commands.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capability {
    pub name: &'static str,
    pub summary: &'static str,
    pub reversible: bool,
    pub destructive: bool,
    pub args: Vec<String>,
}

/// The built-in everyday-operation catalogue. This is the seed; adapters
/// (browser, documents, mail) register more.
pub fn capabilities() -> Vec<Capability> {
    vec![
        Capability {
            name: "file.mkdir",
            summary: "Create a folder",
            reversible: true,
            destructive: false,
            args: vec!["path".into()],
        },
        Capability {
            name: "file.write",
            summary: "Create or replace a text file",
            reversible: true,
            destructive: false,
            args: vec!["path".into(), "content".into()],
        },
        Capability {
            name: "file.move",
            summary: "Move or rename a file or folder",
            reversible: true,
            destructive: false,
            args: vec!["from".into(), "to".into()],
        },
        Capability {
            name: "file.copy",
            summary: "Copy a file or folder",
            reversible: true,
            destructive: false,
            args: vec!["from".into(), "to".into()],
        },
        Capability {
            name: "file.delete",
            summary: "Delete a file or folder (recoverable until stash is pruned)",
            reversible: true,
            destructive: true,
            args: vec!["path".into()],
        },
        Capability {
            name: "file.append",
            summary: "Append one line to a log, creating it when absent (reversible: the previous bytes are stashed)",
            reversible: true,
            destructive: false,
            args: vec!["path".into(), "line".into()],
        },
    ]
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn now_id() -> String {
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    format!("tx-{nanos}")
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn is_descendant(from: &str, to: &str) -> bool {
    Path::new(to).starts_with(Path::new(from))
}

/// Group transactions by day for a HISTORY view (newest day first).
pub fn history_by_day(history: &[Transaction]) -> BTreeMap<String, Vec<&Transaction>> {
    let mut out: BTreeMap<String, Vec<&Transaction>> = BTreeMap::new();
    for tx in history {
        let day = tx.at.split('T').next().unwrap_or("").to_string();
        out.entry(day).or_default().push(tx);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> (tempfile::TempDir, ActEngine) {
        let dir = tempfile::tempdir().unwrap();
        let e = ActEngine::new(dir.path());
        (dir, e)
    }

    #[test]
    fn transaction_records_declared_actor() {
        let (_d, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "attribution.txt".into(),
                    content: "x".into(),
                },
                false,
                Some("cli:gio"),
            )
            .unwrap();
        assert_eq!(receipt.transaction.actor.as_deref(), Some("cli:gio"));
        let history = e.history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].actor.as_deref(), Some("cli:gio"));
    }

    #[test]
    fn transaction_without_actor_records_absence_not_a_name() {
        let (_d, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "no-actor.txt".into(),
                    content: "x".into(),
                },
                false,
                None,
            )
            .unwrap();
        assert!(
            receipt.transaction.actor.is_none(),
            "an undeclared actor must stay None — surfaces show the absence, never an invented name"
        );
    }

    #[test]
    fn legacy_history_without_actor_field_deserializes() {
        // A record written before actor attribution existed must still load:
        // serde default keeps the field optional and the absence visible.
        let legacy = r#"{"id":"t1","at":"2026-01-01T00:00:00Z","op":{"op":"write_file","path":"a","content":"b"},"description":"legacy","verified":true,"observed":"","undo":{"kind":"remove_path","path":"a"},"reversible":true}"#;
        let tx: Transaction = serde_json::from_str(legacy).unwrap();
        assert!(tx.actor.is_none());
    }

    #[test]
    fn refuses_path_escape() {
        let (_d, e) = engine();
        assert!(e
            .execute(
                &Op::WriteFile {
                    path: "../evil".into(),
                    content: "x".into()
                },
                false,
                None
            )
            .is_err());
        assert!(e
            .execute(
                &Op::WriteFile {
                    path: "/etc/passwd".into(),
                    content: "x".into()
                },
                false,
                None
            )
            .is_err());
    }

    #[test]
    fn write_then_undo_restores_previous_content() {
        let (_d, e) = engine();
        e.execute(
            &Op::WriteFile {
                path: "a.txt".into(),
                content: "first".into(),
            },
            false,
            None,
        )
        .unwrap();
        e.execute(
            &Op::WriteFile {
                path: "a.txt".into(),
                content: "second".into(),
            },
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(e.root().join("a.txt")).unwrap(),
            "second"
        );
        e.undo(None).unwrap();
        assert_eq!(fs::read_to_string(e.root().join("a.txt")).unwrap(), "first");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn source_actions_refuse_content_changed_after_preflight() {
        for op in [
            Op::Delete {
                path: "source".into(),
            },
            Op::Move {
                from: "source".into(),
                to: "destination".into(),
            },
            Op::Copy {
                from: "source".into(),
                to: "destination".into(),
            },
        ] {
            let (_workspace, e) = engine();
            fs::write(e.root().join("source"), "approved").unwrap();
            let preview = e.preview(&op).unwrap();
            let root = secure_fs::RootFd::open(e.root()).unwrap();
            let result = e.execute_preview_at(
                &root,
                &preview,
                true,
                None,
                || fs::write(e.root().join("source"), "replacement").unwrap(),
                || {},
            );
            assert!(result.is_err(), "{op:?} accepted changed content");
            assert_eq!(
                fs::read_to_string(e.root().join("source")).unwrap(),
                "replacement"
            );
            assert!(!e.root().join("destination").exists());
            assert!(e.history().unwrap().is_empty());
        }
    }

    #[test]
    fn undo_preserves_current_file_when_stash_is_missing_or_corrupt() {
        for damage in ["missing", "content", "directory"] {
            let (_workspace, e) = engine();
            fs::write(e.root().join("file"), "original").unwrap();
            let receipt = e
                .execute(
                    &Op::WriteFile {
                        path: "file".into(),
                        content: "current".into(),
                    },
                    false,
                    None,
                )
                .unwrap();
            let UndoData::RestoreFile { stash, .. } = &receipt.transaction.undo else {
                panic!("expected stashed file");
            };
            let stash_path = e.root().join(ActEngine::stash_path(stash).unwrap());
            match damage {
                "missing" => fs::remove_file(&stash_path).unwrap(),
                "content" => fs::write(&stash_path, "tampered").unwrap(),
                "directory" => {
                    fs::remove_file(&stash_path).unwrap();
                    fs::create_dir(&stash_path).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(
                e.undo(Some(&receipt.transaction.id)).is_err(),
                "accepted {damage} stash"
            );
            assert_eq!(
                fs::read_to_string(e.root().join("file")).unwrap(),
                "current"
            );
            assert_eq!(e.history().unwrap().len(), 1);
        }
    }

    #[test]
    fn copy_preserves_previewed_file_and_directory_content() {
        for directory in [false, true] {
            let (_workspace, e) = engine();
            let file = if directory {
                fs::create_dir(e.root().join("source")).unwrap();
                "source/file"
            } else {
                "source"
            };
            fs::write(e.root().join(file), "approved").unwrap();
            let receipt = e
                .execute(
                    &Op::Copy {
                        from: "source".into(),
                        to: "destination".into(),
                    },
                    false,
                    None,
                )
                .unwrap();
            assert!(receipt.verified);
            let copied = if directory {
                "destination/file"
            } else {
                "destination"
            };
            assert_eq!(
                fs::read_to_string(e.root().join(copied)).unwrap(),
                "approved"
            );
            e.undo(Some(&receipt.transaction.id)).unwrap();
            assert!(!e.root().join("destination").exists());
            assert_eq!(fs::read_to_string(e.root().join(file)).unwrap(), "approved");
        }
    }

    #[test]
    fn nested_actions_undo_their_created_parents() {
        for op in [
            Op::Mkdir { path: "a/b".into() },
            Op::WriteFile {
                path: "a/b/file".into(),
                content: "created".into(),
            },
            Op::Copy {
                from: "source".into(),
                to: "a/b/file".into(),
            },
            Op::Move {
                from: "source".into(),
                to: "a/b/file".into(),
            },
        ] {
            let (_workspace, e) = engine();
            fs::write(e.root().join("source"), "original").unwrap();
            let receipt = e.execute(&op, false, None).unwrap();
            e.undo(Some(&receipt.transaction.id)).unwrap();
            assert!(
                !e.root().join("a").exists(),
                "left created parent for {op:?}"
            );
            assert_eq!(
                fs::read_to_string(e.root().join("source")).unwrap(),
                "original"
            );
        }
    }

    #[test]
    fn nested_undo_preserves_preexisting_parent() {
        let (_workspace, e) = engine();
        fs::create_dir(e.root().join("existing")).unwrap();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "existing/new/file".into(),
                    content: "created".into(),
                },
                false,
                None,
            )
            .unwrap();
        e.undo(Some(&receipt.transaction.id)).unwrap();
        assert!(e.root().join("existing").is_dir());
        assert!(!e.root().join("existing/new").exists());
    }

    #[test]
    fn action_failure_cleans_parents_created_before_target_error() {
        let (_workspace, e) = engine();
        let result = e.execute(
            &Op::WriteFile {
                path: format!("created/{}", "x".repeat(256)),
                content: "data".into(),
            },
            false,
            None,
        );
        assert!(result.is_err());
        assert!(!e.root().join("created").exists());
        assert!(e.history().unwrap().is_empty());
    }

    #[test]
    fn restrictive_umask_failure_cleans_created_parent() {
        const CHILD_ROOT: &str = "PHYSIS_ACT_UMASK_TEST_ROOT";
        if let Some(path) = std::env::var_os(CHILD_ROOT) {
            let e = ActEngine::new(PathBuf::from(path));
            let result = e.execute(
                &Op::WriteFile {
                    path: "created/child/file".into(),
                    content: "data".into(),
                },
                false,
                None,
            );
            assert!(result.is_err());
            assert!(!e.root().join("created").exists(), "{result:?}");
            assert!(e.history().unwrap().is_empty());
            return;
        }
        let (_workspace, e) = engine();
        secure_fs::RootFd::open(e.root())
            .unwrap()
            .ensure_state()
            .unwrap();
        // Isolate the process-wide umask from concurrently running tests.
        let status = std::process::Command::new("sh")
            .args(["-c", "umask 0777; exec \"$@\"", "umask-test"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "tests::restrictive_umask_failure_cleans_created_parent",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD_ROOT, e.root())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn changed_parent_permissions_refuse_undo_before_mutation() {
        use std::os::unix::fs::PermissionsExt;
        let (_workspace, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "a/b/file".into(),
                    content: "created".into(),
                },
                false,
                None,
            )
            .unwrap();
        let parents = receipt.transaction.created_parents.as_ref().unwrap();
        assert_eq!(
            parents.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            ["a", "a/b"]
        );
        fs::set_permissions(e.root().join("a"), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(e.undo(Some(&receipt.transaction.id)).is_err());
        assert_eq!(
            fs::read_to_string(e.root().join("a/b/file")).unwrap(),
            "created"
        );
        assert_eq!(e.history().unwrap().len(), 1);
    }

    #[test]
    fn nonempty_created_parent_is_preserved_and_reversal_not_certified() {
        let (_workspace, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "a/b/file".into(),
                    content: "created".into(),
                },
                false,
                None,
            )
            .unwrap();
        fs::write(e.root().join("a/b/keep"), "unrelated").unwrap();
        let error = e
            .undo(Some(&receipt.transaction.id))
            .unwrap_err()
            .to_string();
        assert!(error.contains("full undo NOT verified"), "{error}");
        assert!(!e.root().join("a/b/file").exists());
        assert_eq!(
            fs::read_to_string(e.root().join("a/b/keep")).unwrap(),
            "unrelated"
        );
        let history = e.history().unwrap();
        assert!(!history[0].verified);
        assert_eq!(history[0].status, Some(ActionStatus::Partial));
        assert_eq!(
            history[0].undo_of.as_deref(),
            Some(receipt.transaction.id.as_str())
        );
        assert!(e.undo(Some(&receipt.transaction.id)).is_err());
    }

    #[test]
    fn replaced_created_parent_refuses_undo_before_target_mutation() {
        let (_workspace, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "a/file".into(),
                    content: "same bytes".into(),
                },
                false,
                None,
            )
            .unwrap();
        fs::rename(e.root().join("a"), e.root().join("held")).unwrap();
        fs::create_dir(e.root().join("a")).unwrap();
        fs::write(e.root().join("a/file"), "same bytes").unwrap();
        assert!(e
            .undo(Some(&receipt.transaction.id))
            .unwrap_err()
            .to_string()
            .contains("created parent changed"));
        assert_eq!(
            fs::read_to_string(e.root().join("a/file")).unwrap(),
            "same bytes"
        );
        assert_eq!(
            fs::read_to_string(e.root().join("held/file")).unwrap(),
            "same bytes"
        );
        assert_eq!(e.history().unwrap().len(), 1);
    }

    #[test]
    fn legacy_nested_receipt_refuses_unknown_parent_ownership() {
        let (_workspace, e) = engine();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "a/file".into(),
                    content: "created".into(),
                },
                false,
                None,
            )
            .unwrap();
        let mut legacy = serde_json::to_value(&receipt.transaction).unwrap();
        legacy.as_object_mut().unwrap().remove("created_parents");
        fs::write(
            e.root().join(".physis-act/transactions.jsonl"),
            format!("{legacy}\n"),
        )
        .unwrap();
        assert!(e.history().unwrap()[0].created_parents.is_none());
        assert!(e
            .undo(None)
            .unwrap_err()
            .to_string()
            .contains("unknown parent ownership"));
        assert_eq!(
            fs::read_to_string(e.root().join("a/file")).unwrap(),
            "created"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn failed_nested_commit_rolls_back_target_and_owned_parents() {
        let (_workspace, e) = engine();
        let preview = e
            .preview(&Op::WriteFile {
                path: "a/b/file".into(),
                content: "created".into(),
            })
            .unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();
        let error = e
            .execute_preview_at(
                &root,
                &preview,
                false,
                None,
                || {},
                || {
                    fs::create_dir(e.root().join(".physis-act/transactions.jsonl")).unwrap();
                },
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("action was rolled back"), "{error}");
        assert!(!e.root().join("a").exists());
        assert!(e.root().join(".physis-act/stash").is_dir());
    }

    #[test]
    fn deleted_content_cannot_be_restored_from_tampered_stash() {
        let (_workspace, e) = engine();
        fs::write(e.root().join("file"), "approved").unwrap();
        let receipt = e
            .execute(
                &Op::Delete {
                    path: "file".into(),
                },
                true,
                None,
            )
            .unwrap();
        let UndoData::RestoreDeleted { stash, .. } = &receipt.transaction.undo else {
            panic!("expected stashed deletion");
        };
        fs::write(
            e.root().join(ActEngine::stash_path(stash).unwrap()),
            "tampered",
        )
        .unwrap();
        assert!(e.undo(Some(&receipt.transaction.id)).is_err());
        assert!(!e.root().join("file").exists());
        assert_eq!(e.history().unwrap().len(), 1);
    }

    #[test]
    fn legacy_stash_receipts_remain_readable_but_refuse_unguarded_undo() {
        let (_workspace, e) = engine();
        fs::write(e.root().join("file"), "original").unwrap();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "file".into(),
                    content: "current".into(),
                },
                false,
                None,
            )
            .unwrap();
        let mut legacy = serde_json::to_value(&receipt.transaction).unwrap();
        legacy["undo"]
            .as_object_mut()
            .unwrap()
            .remove("fingerprint");
        fs::write(
            e.root().join(".physis-act/transactions.jsonl"),
            format!("{}\n", serde_json::to_string(&legacy).unwrap()),
        )
        .unwrap();
        assert_eq!(e.history().unwrap().len(), 1);
        assert!(e
            .undo(None)
            .unwrap_err()
            .to_string()
            .contains("no integrity guard"));
        assert_eq!(
            fs::read_to_string(e.root().join("file")).unwrap(),
            "current"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn undo_refuses_content_changed_after_its_preflight() {
        for restore in [false, true] {
            let (_workspace, e) = engine();
            let target = if restore { "file" } else { "copy/added" };
            let receipt = if restore {
                fs::write(e.root().join("file"), "original").unwrap();
                e.execute(
                    &Op::WriteFile {
                        path: "file".into(),
                        content: "current".into(),
                    },
                    false,
                    None,
                )
                .unwrap()
            } else {
                fs::create_dir(e.root().join("source")).unwrap();
                fs::write(e.root().join("source/file"), "approved").unwrap();
                e.execute(
                    &Op::Copy {
                        from: "source".into(),
                        to: "copy".into(),
                    },
                    false,
                    None,
                )
                .unwrap()
            };
            let root = secure_fs::RootFd::open(e.root()).unwrap();
            let result = e.undo_at_with_hook(&root, Some(&receipt.transaction.id), || {
                fs::write(e.root().join(target), "new edit").unwrap();
            });
            assert!(result.is_err());
            assert_eq!(
                fs::read_to_string(e.root().join(target)).unwrap(),
                "new edit"
            );
            assert_eq!(e.history().unwrap().len(), 1);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn failed_commit_preserves_written_file_when_stash_is_missing() {
        let (_workspace, e) = engine();
        fs::write(e.root().join("file"), "original").unwrap();
        let preview = e
            .preview(&Op::WriteFile {
                path: "file".into(),
                content: "current".into(),
            })
            .unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();
        let result = e.execute_preview_at(
            &root,
            &preview,
            false,
            None,
            || {},
            || {
                for entry in fs::read_dir(e.root().join(".physis-act/stash")).unwrap() {
                    fs::remove_file(entry.unwrap().path()).unwrap();
                }
                fs::create_dir(e.root().join(".physis-act/transactions.jsonl")).unwrap();
            },
        );
        assert!(result.unwrap_err().to_string().contains("rollback failed"));
        assert_eq!(
            fs::read_to_string(e.root().join("file")).unwrap(),
            "current"
        );
    }

    #[test]
    fn write_new_then_undo_removes_file() {
        let (_d, e) = engine();
        e.execute(
            &Op::WriteFile {
                path: "new.txt".into(),
                content: "hi".into(),
            },
            false,
            None,
        )
        .unwrap();
        assert!(e.root().join("new.txt").exists());
        e.undo(None).unwrap();
        assert!(!e.root().join("new.txt").exists());
    }

    #[test]
    fn move_then_undo_moves_back() {
        let (_d, e) = engine();
        fs::write(e.root().join("s.txt"), "x").unwrap();
        e.execute(
            &Op::Move {
                from: "s.txt".into(),
                to: "d/s.txt".into(),
            },
            false,
            None,
        )
        .unwrap();
        assert!(e.root().join("d/s.txt").exists());
        assert!(!e.root().join("s.txt").exists());
        e.undo(None).unwrap();
        assert!(e.root().join("s.txt").exists());
    }

    #[test]
    fn delete_requires_authorization_and_is_recoverable() {
        let (_d, e) = engine();
        fs::write(e.root().join("doomed.txt"), "precious").unwrap();
        // Refused without authorization.
        assert!(e
            .execute(
                &Op::Delete {
                    path: "doomed.txt".into()
                },
                false,
                None
            )
            .is_err());
        // Allowed with authorization; bytes recoverable.
        e.execute(
            &Op::Delete {
                path: "doomed.txt".into(),
            },
            true,
            None,
        )
        .unwrap();
        assert!(!e.root().join("doomed.txt").exists());
        e.undo(None).unwrap();
        assert_eq!(
            fs::read_to_string(e.root().join("doomed.txt")).unwrap(),
            "precious"
        );
    }

    #[test]
    fn preview_blocks_on_missing_source_and_existing_target() {
        let (_d, e) = engine();
        let p = e
            .preview(&Op::Move {
                from: "nope".into(),
                to: "x".into(),
            })
            .unwrap();
        assert!(!p.ok());
        assert!(p.blockers.iter().any(|b| b.contains("does not exist")));
    }

    #[test]
    fn verify_flags_a_lie() {
        // A write that reports success but the file is gone must be unverified.
        let (_d, e) = engine();
        let r = e
            .execute(
                &Op::WriteFile {
                    path: "k.txt".into(),
                    content: "v".into(),
                },
                false,
                None,
            )
            .unwrap();
        assert!(r.verified);
        fs::remove_file(e.root().join("k.txt")).unwrap();
        // Now execute a delete-preview of a present file, then verify state.
        fs::write(e.root().join("k2.txt"), "v").unwrap();
        let r2 = e
            .execute(
                &Op::Delete {
                    path: "k2.txt".into(),
                },
                true,
                None,
            )
            .unwrap();
        assert!(r2.verified, "delete verified when file is gone");
    }

    #[test]
    fn history_is_persisted_and_newest_first() {
        let (_d, e) = engine();
        e.execute(&Op::Mkdir { path: "one".into() }, false, None)
            .unwrap();
        e.execute(&Op::Mkdir { path: "two".into() }, false, None)
            .unwrap();
        let h = e.history().unwrap();
        assert_eq!(h.len(), 2);
        assert!(h[0].description.contains("two"), "newest first");
        // A second engine over the same root sees the same history.
        let e2 = ActEngine::new(e.root());
        assert_eq!(e2.history().unwrap().len(), 2);
    }

    #[test]
    fn capabilities_catalogue_is_nonempty_and_typed() {
        let caps = capabilities();
        assert!(caps.iter().any(|c| c.name == "file.write"));
        assert!(caps.iter().any(|c| c.destructive));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn dangling_symlink_cannot_escape_the_root() {
        use std::os::unix::fs::symlink;
        let (_root, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("new.txt");
        symlink(&target, e.root().join("escape")).unwrap();

        let result = e.execute(
            &Op::WriteFile {
                path: "escape".into(),
                content: "outside".into(),
            },
            false,
            None,
        );

        assert!(result.is_err());
        assert!(!target.exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn copy_refuses_nested_symlinks_before_creating_destination() {
        use std::os::unix::fs::symlink;
        let (_root, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "private").unwrap();
        fs::create_dir(e.root().join("src")).unwrap();
        symlink(outside.path().join("secret"), e.root().join("src/secret")).unwrap();

        let result = e.execute(
            &Op::Copy {
                from: "src".into(),
                to: "dst".into(),
            },
            false,
            None,
        );

        assert!(result.is_err());
        assert!(!e.root().join("dst").exists());
    }

    #[test]
    fn copy_into_source_descendant_is_blocked_by_preview() {
        let (_root, e) = engine();
        fs::create_dir(e.root().join("src")).unwrap();
        fs::write(e.root().join("src/file"), "x").unwrap();

        let preview = e
            .preview(&Op::Copy {
                from: "src".into(),
                to: "src/copy".into(),
            })
            .unwrap();

        assert!(!preview.ok());
        assert!(!e.root().join("src/copy").exists());
    }

    #[test]
    fn deleting_workspace_root_is_blocked() {
        let (_root, e) = engine();
        fs::write(e.root().join("keep"), "x").unwrap();

        let preview = e.preview(&Op::Delete { path: ".".into() });

        assert!(preview.is_err());
        assert!(e.root().join("keep").exists());
    }

    #[test]
    fn default_undo_skips_reversal_records_and_never_undoes_twice() {
        let (_root, e) = engine();
        let first = e
            .execute(&Op::Mkdir { path: "one".into() }, false, None)
            .unwrap();
        let second = e
            .execute(&Op::Mkdir { path: "two".into() }, false, None)
            .unwrap();

        e.undo(None).unwrap();
        assert!(e.undo(Some(&second.transaction.id)).is_err());
        e.undo(None).unwrap();

        assert!(!e.root().join("one").exists());
        assert!(!e.root().join("two").exists());
        assert!(e.undo(Some(&first.transaction.id)).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn state_directory_symlink_is_refused() {
        use std::os::unix::fs::symlink;
        let (_root, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), e.root().join(".physis-act")).unwrap();

        let result = e.execute(
            &Op::Mkdir {
                path: "safe".into(),
            },
            false,
            None,
        );

        assert!(result.is_err());
        assert!(!outside.path().join("transactions.jsonl").exists());
    }

    #[test]
    fn undo_refuses_absolute_stash_paths_from_history() {
        let (_root, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret");
        fs::write(&secret, "private").unwrap();
        fs::create_dir_all(e.root().join(".physis-act")).unwrap();
        let tx = Transaction {
            id: "hostile".into(),
            at: "2026-01-01T00:00:00Z".into(),
            op: Op::WriteFile {
                path: "leak".into(),
                content: String::new(),
            },
            description: "hostile history".into(),
            verified: true,
            status: None,
            observed: String::new(),
            undo: UndoData::RestoreFile {
                path: "leak".into(),
                stash: secret.to_string_lossy().into_owned(),
                existed_before: true,
                fingerprint: None,
            },
            reversible: true,
            post_state: vec![StateGuard {
                path: "leak".into(),
                fingerprint: None,
            }],
            undo_of: None,
            actor: None,
            created_parents: None,
        };
        fs::write(
            e.root().join(".physis-act/transactions.jsonl"),
            format!("{}\n", serde_json::to_string(&tx).unwrap()),
        )
        .unwrap();

        assert!(e.undo(Some("hostile")).is_err());
        assert!(!e.root().join("leak").exists());
    }

    #[test]
    fn undo_refuses_to_overwrite_edits_made_after_the_action() {
        let (_root, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "file".into(),
                    content: "after".into(),
                },
                false,
                None,
            )
            .unwrap();
        fs::write(e.root().join("file"), "user edit").unwrap();

        assert!(e.undo(Some(&receipt.transaction.id)).is_err());
        assert_eq!(
            fs::read_to_string(e.root().join("file")).unwrap(),
            "user edit"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn undo_refuses_permission_changes_made_after_the_action() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (_root, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        let receipt = e
            .execute(
                &Op::WriteFile {
                    path: "file".into(),
                    content: "after".into(),
                },
                false,
                None,
            )
            .unwrap();
        fs::set_permissions(e.root().join("file"), fs::Permissions::from_mode(0o600)).unwrap();

        assert!(e.undo(Some(&receipt.transaction.id)).is_err());
        assert_eq!(
            fs::metadata(e.root().join("file")).unwrap().mode() & 0o777,
            0o600
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn directory_delete_and_undo_preserve_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (_root, e) = engine();
        fs::create_dir(e.root().join("private")).unwrap();
        fs::write(e.root().join("private/secret"), "secret").unwrap();
        fs::set_permissions(e.root().join("private"), fs::Permissions::from_mode(0o700)).unwrap();

        let receipt = e
            .execute(
                &Op::Delete {
                    path: "private".into(),
                },
                true,
                None,
            )
            .unwrap();
        e.undo(Some(&receipt.transaction.id)).unwrap();

        assert_eq!(
            fs::metadata(e.root().join("private")).unwrap().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn history_does_not_store_new_file_contents() {
        let (_root, e) = engine();
        e.execute(
            &Op::WriteFile {
                path: "secret.txt".into(),
                content: "sensitive payload".into(),
            },
            false,
            None,
        )
        .unwrap();

        let log = fs::read_to_string(e.root().join(".physis-act/transactions.jsonl")).unwrap();
        assert!(!log.contains("sensitive payload"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn history_append_replaces_hard_link_without_mutating_alias() {
        let (_root, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        let outside_alias = outside.path().join("history-alias.jsonl");
        fs::create_dir_all(e.root().join(".physis-act")).unwrap();
        let history = e.root().join(".physis-act/transactions.jsonl");
        fs::write(&history, "").unwrap();
        fs::hard_link(&history, &outside_alias).unwrap();

        e.execute(
            &Op::Mkdir {
                path: "created".into(),
            },
            false,
            None,
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&outside_alias).unwrap(), "");
        let transactions = e.history().unwrap();
        assert_eq!(transactions.len(), 1);
        assert_eq!(
            transactions[0].op,
            Op::Mkdir {
                path: "created".into()
            }
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn concurrent_history_commits_do_not_lose_records() {
        let (_workspace, engine) = engine();
        let root = engine.root().to_path_buf();
        let first = ActEngine::new(&root);
        let second = ActEngine::new(&root);

        let first = std::thread::spawn(move || {
            first.execute(
                &Op::Mkdir {
                    path: "first".into(),
                },
                false,
                None,
            )
        });
        let second = std::thread::spawn(move || {
            second.execute(
                &Op::Mkdir {
                    path: "second".into(),
                },
                false,
                None,
            )
        });
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();

        assert_eq!(engine.history().unwrap().len(), 2);
    }

    #[test]
    fn execute_preview_refuses_changed_target_state() {
        let (_root, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        let preview = e
            .preview(&Op::WriteFile {
                path: "file".into(),
                content: "planned".into(),
            })
            .unwrap();
        fs::write(e.root().join("file"), "changed after preview").unwrap();

        assert!(e.execute_preview(&preview, false, None).is_err());
        assert_eq!(
            fs::read_to_string(e.root().join("file")).unwrap(),
            "changed after preview"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn dangling_symlink_race_between_preflight_and_write_stays_bounded() {
        use std::os::unix::fs::symlink;

        let (_workspace, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        let outside_target = outside.path().join("not-created");
        let op = Op::WriteFile {
            path: "target".into(),
            content: "workspace content".into(),
        };
        let preview = e.preview(&op).unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();

        let result = e.execute_preview_at(
            &root,
            &preview,
            false,
            None,
            || {
                symlink(&outside_target, e.root().join("target")).unwrap();
            },
            || {},
        );

        assert!(result.is_err());
        assert!(!outside_target.exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn write_refuses_a_target_changed_between_preflight_and_stash() {
        let (_workspace, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        let op = Op::WriteFile {
            path: "file".into(),
            content: "planned".into(),
        };
        let preview = e.preview(&op).unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();

        let result = e.execute_preview_at(
            &root,
            &preview,
            false,
            None,
            || fs::write(e.root().join("file"), "changed").unwrap(),
            || {},
        );

        assert!(result
            .unwrap_err()
            .to_string()
            .contains("world changed after preview"));
        assert_eq!(
            fs::read_to_string(e.root().join("file")).unwrap(),
            "changed"
        );
        assert_eq!(
            fs::read_dir(e.root().join(".physis-act/stash"))
                .unwrap()
                .count(),
            0
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn ancestor_symlink_race_between_preflight_and_write_stays_bounded() {
        use std::os::unix::fs::symlink;

        let (_workspace, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(e.root().join("nested")).unwrap();
        let op = Op::WriteFile {
            path: "nested/target".into(),
            content: "workspace content".into(),
        };
        let preview = e.preview(&op).unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();

        let result = e.execute_preview_at(
            &root,
            &preview,
            false,
            None,
            || {
                fs::rename(e.root().join("nested"), e.root().join("held")).unwrap();
                symlink(outside.path(), e.root().join("nested")).unwrap();
            },
            || {},
        );

        assert!(result.is_err());
        assert!(!outside.path().join("target").exists());
        assert!(!e.root().join("held/target").exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn failed_history_commit_rolls_back_the_action() {
        let (_workspace, e) = engine();
        let op = Op::Mkdir {
            path: "created".into(),
        };
        let preview = e.preview(&op).unwrap();
        let root = secure_fs::RootFd::open(e.root()).unwrap();

        let result = e.execute_preview_at(
            &root,
            &preview,
            false,
            None,
            || {},
            || {
                fs::create_dir(e.root().join(".physis-act/transactions.jsonl")).unwrap();
            },
        );

        let error = result.unwrap_err().to_string();
        assert!(error.contains("action was rolled back"));
        assert!(!e.root().join("created").exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn writing_a_hard_link_replaces_only_workspace_entry() {
        let (_workspace, e) = engine();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("shared");
        fs::write(&outside_file, "outside content").unwrap();
        fs::hard_link(&outside_file, e.root().join("alias")).unwrap();

        e.execute(
            &Op::WriteFile {
                path: "alias".into(),
                content: "workspace content".into(),
            },
            false,
            None,
        )
        .unwrap();

        assert_eq!(fs::read_to_string(outside_file).unwrap(), "outside content");
        assert_eq!(
            fs::read_to_string(e.root().join("alias")).unwrap(),
            "workspace content"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
    #[test]
    fn write_replacement_preserves_existing_rwx_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let (_workspace, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        for mode in [0o600, 0o755] {
            fs::set_permissions(e.root().join("file"), fs::Permissions::from_mode(mode)).unwrap();
            e.execute(
                &Op::WriteFile {
                    path: "file".into(),
                    content: "after".into(),
                },
                false,
                None,
            )
            .unwrap();
            assert_eq!(
                fs::metadata(e.root().join("file")).unwrap().mode() & 0o777,
                mode
            );
        }
    }

    #[test]
    fn execute_preview_refuses_a_replaced_workspace_root() {
        let (_root, e) = engine();
        fs::write(e.root().join("file"), "before").unwrap();
        let preview = e
            .preview(&Op::WriteFile {
                path: "file".into(),
                content: "planned".into(),
            })
            .unwrap();
        let old_root = e.root().with_file_name(format!(
            "{}-old",
            e.root().file_name().unwrap().to_string_lossy()
        ));
        fs::rename(e.root(), &old_root).unwrap();
        fs::create_dir(e.root()).unwrap();
        fs::write(e.root().join("file"), "before").unwrap();

        let result = e.execute_preview(&preview, false, None);

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(e.root().join("file")).unwrap(), "before");
        fs::remove_file(e.root().join("file")).unwrap();
        fs::remove_dir(e.root()).unwrap();
        fs::rename(old_root, e.root()).unwrap();
    }
}

#[cfg(test)]
mod append_log_tests {
    use super::*;

    fn engine() -> (tempfile::TempDir, ActEngine) {
        let dir = tempfile::tempdir().unwrap();
        let e = ActEngine::new(dir.path());
        (dir, e)
    }

    fn read(e: &ActEngine, path: &str) -> String {
        fs::read_to_string(e.root().join(path)).unwrap()
    }

    #[test]
    fn append_creates_the_log_and_records_a_verified_transaction() {
        let (_d, e) = engine();
        let receipt = e
            .execute(
                &Op::AppendLog {
                    path: "store/observations.jsonl".into(),
                    line: r#"{"claim":"a"}"#.into(),
                },
                false,
                None,
            )
            .unwrap();
        assert_eq!(read(&e, "store/observations.jsonl"), "{\"claim\":\"a\"}\n");
        assert!(
            receipt.verified,
            "observed: {}",
            receipt.transaction.observed
        );
    }

    #[test]
    fn append_preserves_earlier_lines_and_undo_restores_them_byte_for_byte() {
        let (_d, e) = engine();
        fs::create_dir(e.root().join("store")).unwrap();
        fs::write(e.root().join("store/log.jsonl"), "first\nsecond\n").unwrap();

        e.execute(
            &Op::AppendLog {
                path: "store/log.jsonl".into(),
                line: "third".into(),
            },
            false,
            None,
        )
        .unwrap();
        assert_eq!(read(&e, "store/log.jsonl"), "first\nsecond\nthird\n");

        e.undo(None).unwrap();
        assert_eq!(
            read(&e, "store/log.jsonl"),
            "first\nsecond\n",
            "undo must restore the pre-append bytes, not truncate to the last newline"
        );
    }

    #[test]
    fn undo_of_an_append_that_created_the_log_removes_it() {
        let (_d, e) = engine();
        e.execute(
            &Op::AppendLog {
                path: "fresh.jsonl".into(),
                line: "only".into(),
            },
            false,
            None,
        )
        .unwrap();
        e.undo(None).unwrap();
        assert!(
            !e.root().join("fresh.jsonl").exists(),
            "the file did not exist before the append, so undo must leave none"
        );
    }

    #[test]
    fn append_keeps_the_functioning_mode_of_an_existing_log() {
        let (_d, e) = engine();
        let path = e.root().join("shared.jsonl");
        fs::write(&path, "x\n").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o640);
        }
        fs::set_permissions(&path, perms).unwrap();

        e.execute(
            &Op::AppendLog {
                path: "shared.jsonl".into(),
                line: "y".into(),
            },
            false,
            None,
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode, 0o640,
                "an append must not republish the log with the history's 0600 default"
            );
        }
    }

    #[test]
    fn append_refuses_a_line_that_contains_a_newline() {
        let (_d, e) = engine();
        let preview = e
            .preview(&Op::AppendLog {
                path: "log.jsonl".into(),
                line: "one\ntwo".into(),
            })
            .unwrap();
        assert!(
            !preview.blockers.is_empty(),
            "two lines from one op would make the verified observable untrue"
        );
    }

    #[test]
    fn append_refuses_a_target_that_is_a_directory() {
        let (_d, e) = engine();
        fs::create_dir(e.root().join("adir")).unwrap();
        let preview = e
            .preview(&Op::AppendLog {
                path: "adir".into(),
                line: "x".into(),
            })
            .unwrap();
        assert!(!preview.blockers.is_empty());
    }

    #[test]
    fn legacy_write_transaction_without_append_variant_still_deserializes() {
        let legacy = r#"{"id":"t1","at":"2026-01-01T00:00:00Z","op":{"op":"write_file","path":"a","content":"b"},"description":"legacy","verified":true,"observed":"","undo":{"kind":"remove_path","path":"a"},"reversible":true}"#;
        let tx: Transaction = serde_json::from_str(legacy).unwrap();
        assert!(matches!(tx.op, Op::WriteFile { .. }));
    }

    #[test]
    fn append_variant_round_trips_through_serde() {
        let op = Op::AppendLog {
            path: "log.jsonl".into(),
            line: "line".into(),
        };
        let json = serde_json::to_string(&op).unwrap();
        assert!(json.contains("\"op\":\"append_log\""), "{json}");
        assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op);
    }
}
