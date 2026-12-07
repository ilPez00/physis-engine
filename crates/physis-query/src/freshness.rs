//! Recorded-world identity. HEAD at query time is never its observed identity.
use physis_kernel::Observation;
use std::path::Path;

pub const BASE_COMMIT_SOURCE: &str = "git";
pub const BASE_COMMIT_SUBJECT: &str = "world-base";

fn git_at(root: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn base_commit_at(root: &Path) -> Option<String> {
    git_at(root, &["rev-parse", "HEAD"]).filter(|s| !s.is_empty())
}

/// Whether the working tree at `root` has uncommitted changes.
///
/// Public because a caller that reuses a cached snapshot has to recompute it:
/// dirtiness is a property of the tree right now, not of the log.
pub fn worktree_dirty_at(root: &Path) -> Option<bool> {
    git_at(root, &["status", "--porcelain"]).map(|s| !s.is_empty())
}

pub(crate) fn recorded_base_commit(observations: &[Observation]) -> Option<String> {
    observations
        .iter()
        .rev()
        .find(|o| o.source.0 == BASE_COMMIT_SOURCE && o.subject == BASE_COMMIT_SUBJECT)
        .map(|o| o.body.trim().to_owned())
        .filter(|s| !s.is_empty() && s != "none")
}

/// Incomplete scans must not advance the recorded identity. Compare only the
/// latest marker: observing A -> B -> A must record the return to A.
pub fn world_base_observation(
    root: &Path,
    existing: &[Observation],
    truncated: bool,
) -> Option<Observation> {
    if truncated {
        return None;
    }
    let base = base_commit_at(root).unwrap_or_else(|| "none".into());
    let latest = existing
        .iter()
        .rev()
        .find(|o| o.source.0 == BASE_COMMIT_SOURCE && o.subject == BASE_COMMIT_SUBJECT);
    if latest.is_some_and(|o| o.body.trim() == base) {
        return None;
    }
    Some(
        Observation::new(BASE_COMMIT_SOURCE, BASE_COMMIT_SUBJECT)
            .with_body(base)
            .by("observe"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Staleness {
    Current,
    Behind {
        base: String,
        head: String,
    },
    HeadMovedUnknown {
        base: String,
    },
    /// The recorded commit still matches HEAD, but the worktree was clean when
    /// the world was observed and is dirty now: files changed without a commit,
    /// which a HEAD comparison alone cannot see. Reported by `staleness_at`.
    DirtySinceObservation {
        base: String,
    },
    Unknown,
}

/// The world-staleness rule, in one place so the open engine and the
/// commercial server cannot drift.
///
/// A world observed on an already-dirty tree keeps reporting `Current` while it
/// is still dirty: its recorded `worktree_dirty` says the observed content
/// already includes uncommitted state, and with only a boolean recorded there
/// is no way to tell "same dirty state" from "changed again" — so the honest
/// answer is the one that does not invent a difference.
pub fn staleness_at(
    base_commit: Option<&str>,
    recorded_dirty: Option<bool>,
    root: &Path,
) -> Staleness {
    let Some(base) = base_commit else {
        return Staleness::Unknown;
    };
    match base_commit_at(root) {
        Some(head) if head == base => {
            if recorded_dirty != Some(true) && worktree_dirty_at(root) == Some(true) {
                Staleness::DirtySinceObservation {
                    base: base.to_owned(),
                }
            } else {
                Staleness::Current
            }
        }
        Some(head) => Staleness::Behind {
            base: base.to_owned(),
            head,
        },
        None => Staleness::HeadMovedUnknown {
            base: base.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_scan_cannot_record_identity() {
        assert!(world_base_observation(Path::new("."), &[], true).is_none());
    }
    #[test]
    fn marker_requires_exact_subject_and_latest_none_clears_identity() {
        let old = Observation::new("git", "world-base").with_body("a");
        let unrelated = Observation::new("git", "world-baseless").with_body("b");
        assert_eq!(
            recorded_base_commit(&[old.clone(), unrelated]),
            Some("a".into())
        );
        assert_eq!(
            recorded_base_commit(&[old, Observation::new("git", "world-base").with_body("none")]),
            None
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn repo_with_one_commit() -> (std::path::PathBuf, String) {
        let d = std::env::temp_dir().join(format!("physis-staleness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        git(&d, &["init", "-q"]);
        git(&d, &["config", "user.email", "test@example.invalid"]);
        git(&d, &["config", "user.name", "test"]);
        std::fs::write(d.join("a.rs"), "pub fn a() {}\n").unwrap();
        git(&d, &["add", "a.rs"]);
        git(&d, &["commit", "-qm", "one"]);
        let base = base_commit_at(&d).expect("HEAD of a fresh repo");
        (d, base)
    }

    #[test]
    fn uncommitted_edits_after_a_clean_observation_are_not_current() {
        let (dir, base) = repo_with_one_commit();
        // Observed on a clean tree.
        assert_eq!(
            staleness_at(Some(&base), Some(false), &dir),
            Staleness::Current
        );
        // Edited, not committed: HEAD did not move, the files did.
        std::fs::write(dir.join("a.rs"), "pub fn a() { changed }\n").unwrap();
        assert_eq!(
            staleness_at(Some(&base), Some(false), &dir),
            Staleness::DirtySinceObservation { base: base.clone() }
        );
        // Restored to the recorded revision: current again (no commit involved).
        git(&dir, &["checkout", "--", "a.rs"]);
        assert_eq!(
            staleness_at(Some(&base), Some(false), &dir),
            Staleness::Current
        );
        // A new commit moves HEAD: the world is behind, not dirty.
        std::fs::write(dir.join("a.rs"), "pub fn a() { again }\n").unwrap();
        git(&dir, &["commit", "-qam", "two"]);
        let head = base_commit_at(&dir).unwrap();
        assert_eq!(
            staleness_at(Some(&base), Some(false), &dir),
            Staleness::Behind {
                base: base.clone(),
                head: head.clone()
            }
        );
        // A world observed on an already-dirty tree is not re-labelled while it
        // stays dirty: a recorded boolean cannot tell "same state" from
        // "changed again", so no difference is invented.
        std::fs::write(dir.join("a.rs"), "pub fn a() { uncommitted }\n").unwrap();
        assert_eq!(
            staleness_at(Some(&head), Some(true), &dir),
            Staleness::Current
        );
        // The same dirt on a clean-observed world is reported.
        assert_eq!(
            staleness_at(Some(&head), Some(false), &dir),
            Staleness::DirtySinceObservation { base: head }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
