//! Falsifying tests for the entity slice.
//!
//! Each test is written so that it can fail: the oracle is a direct filesystem
//! read that does not go through the entity, the snapshot or the transaction
//! log. Where a test asserts that something did *not* happen, the world is
//! re-read to prove it.

use std::path::Path;

use physis_act::entity::{Behavior, Entity, Snapshot};
use physis_act::verifier::{Predicate, PredicateOutcome, Sandbox, SandboxOutcome, Verdict};
use physis_act::{ActEngine, Op};

/// A sandbox that copies the root, runs the op in the copy, and evaluates the
/// predicates there. The trait exists for exactly this: the verifier is
/// testable without bubblewrap, and there is deliberately no unconfined
/// fallback in the crate itself.
struct CopySandbox {
    root: std::path::PathBuf,
}

impl Sandbox for CopySandbox {
    fn run(
        &self,
        op: &Op,
        predicates: &[Predicate],
        authorized: bool,
    ) -> anyhow::Result<SandboxOutcome> {
        let copy = tempfile::tempdir()?;
        copy_tree(&self.root, copy.path())?;
        let engine = ActEngine::new(copy.path());
        if let Err(e) = engine.execute(op, authorized, None) {
            return Ok(SandboxOutcome {
                verdict: Verdict::Fail,
                detail: format!("sandbox action refused: {e}"),
                outcomes: Vec::new(),
            });
        }
        let outcomes: Vec<PredicateOutcome> =
            predicates.iter().map(|p| engine.evaluate(p)).collect();
        let verdict = ActEngine::verdict_for(&outcomes);
        Ok(SandboxOutcome {
            verdict,
            detail: format!("copy sandbox: {}", verdict.as_str()),
            outcomes,
        })
    }
}

fn copy_tree(from: &Path, to: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else if meta.file_type().is_symlink() {
            // Snapshots record symlinks and never follow them; the copy does
            // the same so a behavior cannot reach outside the root through one.
            continue;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn fixture() -> (tempfile::TempDir, Entity, CopySandbox) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "original\n").unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/b.txt"), "nested\n").unwrap();
    let entity = Entity::directory("dir:work", dir.path());
    let sandbox = CopySandbox {
        root: dir.path().to_path_buf(),
    };
    (dir, entity, sandbox)
}

fn write_behavior(name: &str, path: &str, content: &str) -> Behavior {
    Behavior {
        name: name.into(),
        op: Op::WriteFile {
            path: path.into(),
            content: content.into(),
        },
        requires: Vec::new(),
        ensures: vec![Predicate::FileMatches {
            path: path.into(),
            content: content.into(),
        }],
    }
}

/// The model must describe the directory that exists, not one that was hoped
/// for. The oracle is `Snapshot::of` reading the filesystem directly.
#[test]
fn the_model_matches_the_directory_it_was_built_from() {
    let (dir, entity, _sandbox) = fixture();
    let model = entity.observe().unwrap();
    let reconciliation = entity.reconcile(&model).unwrap();
    assert!(
        reconciliation.agrees(),
        "a model built from the directory must agree with it: {:?}",
        reconciliation.divergences
    );
    assert_eq!(
        reconciliation
            .observed
            .get("a.txt")
            .map(|e| e.kind.as_str()),
        Some("file")
    );
    assert_eq!(
        reconciliation.observed.get("sub").map(|e| e.kind.as_str()),
        Some("dir"),
        "a directory is part of the model, not just its files"
    );
    assert!(dir.path().join("a.txt").is_file());
}

/// A declared behavior must change the real filesystem, and the change must be
/// readable without asking the entity anything.
#[test]
fn a_declared_behavior_changes_the_real_filesystem() {
    let (dir, entity, sandbox) = fixture();
    let entity = entity.with_behavior(write_behavior("write", "made.txt", "hello\n"));
    let run = entity.execute("write", true, &sandbox).unwrap();

    assert_eq!(run.verdict, Verdict::Pass, "{}", run.detail);
    assert!(
        run.transaction.is_some(),
        "a PASS must commit a transaction"
    );
    assert!(run.changed(), "the snapshot must show the change");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("made.txt")).unwrap(),
        "hello\n",
        "the oracle reads the file directly, not through the entity"
    );
}

/// A behavior whose promise does not hold must not reach the live root, and
/// the model must not be updated to the state that was *wanted*.
#[test]
fn a_failed_postcondition_leaves_the_world_and_the_model_alone() {
    let (dir, entity, sandbox) = fixture();
    let wrong = Behavior {
        name: "write".into(),
        op: Op::WriteFile {
            path: "made.txt".into(),
            content: "hello\n".into(),
        },
        requires: Vec::new(),
        ensures: vec![Predicate::FileMatches {
            path: "made.txt".into(),
            content: "not what was written\n".into(),
        }],
    };
    let run = entity
        .with_behavior(wrong)
        .execute("write", true, &sandbox)
        .unwrap();

    assert_eq!(run.verdict, Verdict::Fail);
    assert!(run.transaction.is_none(), "a FAIL must not commit");
    assert_eq!(run.before, run.after, "the world must be byte-identical");
    assert!(
        !dir.path().join("made.txt").exists(),
        "the live root must be untouched, not restored afterwards"
    );
}

/// The point of the whole exercise: a change made outside the entity is
/// visible as a disagreement, not silently absorbed.
#[test]
fn an_external_change_is_detected_as_divergence() {
    let (dir, entity, _sandbox) = fixture();
    let model = entity.observe().unwrap();

    std::fs::write(
        dir.path().join("a.txt"),
        "changed behind the model's back\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("intruder.txt"), "new\n").unwrap();

    let reconciliation = entity.reconcile(&model).unwrap();
    assert!(!reconciliation.agrees());
    let paths: Vec<&str> = reconciliation
        .divergences
        .iter()
        .map(|d| d.path.as_str())
        .collect();
    assert!(paths.contains(&"a.txt"), "{paths:?}");
    assert!(paths.contains(&"intruder.txt"), "{paths:?}");
    assert!(
        reconciliation
            .divergences
            .iter()
            .any(|d| d.path == "intruder.txt" && d.modeled.is_none()),
        "a path the model never knew must be reported as the world's, not the model's"
    );
}

/// Two observations that disagree are both kept. Reconciliation reports; it
/// does not overwrite the model with the world.
#[test]
fn conflicting_observations_are_kept_not_overwritten() {
    let (dir, entity, _sandbox) = fixture();
    let modeled = entity.observe().unwrap();
    let modeled_hash = modeled.get("a.txt").unwrap().sha256.clone();

    std::fs::write(dir.path().join("a.txt"), "different\n").unwrap();
    let reconciliation = entity.reconcile(&modeled).unwrap();

    assert_eq!(
        modeled.get("a.txt").unwrap().sha256,
        modeled_hash,
        "the model snapshot must still say what it said"
    );
    assert_ne!(
        reconciliation.observed.get("a.txt").unwrap().sha256,
        modeled_hash,
        "the fresh observation must say what the world says"
    );
    assert_eq!(reconciliation.divergences.len(), 1);
    assert_eq!(reconciliation.divergences[0].path, "a.txt");
}

/// An invariant is not decoration: it refuses a run when it is already broken,
/// and it stops a behavior that would break it from committing.
#[test]
fn an_invariant_is_checked_before_and_after() {
    let (dir, entity, sandbox) = fixture();
    let entity = entity
        .with_invariant(Predicate::PathPresent {
            path: "a.txt".into(),
        })
        .with_behavior(Behavior {
            name: "delete".into(),
            op: Op::Delete {
                path: "a.txt".into(),
            },
            requires: Vec::new(),
            ensures: vec![Predicate::PathAbsent {
                path: "a.txt".into(),
            }],
        });

    // After: the behavior's own promise holds, but the invariant would not.
    let run = entity.execute("delete", true, &sandbox).unwrap();
    assert_eq!(run.verdict, Verdict::Fail, "{}", run.detail);
    assert!(run.transaction.is_none());
    assert!(
        dir.path().join("a.txt").is_file(),
        "the invariant is what stopped it, so the file must still be there"
    );

    // Before: once the world already breaks it, nothing runs at all.
    std::fs::remove_file(dir.path().join("a.txt")).unwrap();
    let err = entity
        .execute("delete", true, &sandbox)
        .unwrap_err()
        .to_string();
    assert!(err.contains("already breaks"), "{err}");
}

/// Provenance is the transaction log, and reconciling must not lose it.
#[test]
fn history_and_provenance_survive_reconciliation() {
    let (dir, entity, sandbox) = fixture();
    let entity = entity.with_behavior(write_behavior("write", "made.txt", "hello\n"));
    let run = entity.execute("write", true, &sandbox).unwrap();
    let tx_id = run.transaction.as_ref().unwrap().id.clone();
    assert!(run.transaction.as_ref().unwrap().verified);

    let model = run.after.clone();
    std::fs::write(dir.path().join("made.txt"), "meddled with\n").unwrap();
    let reconciliation = entity.reconcile(&model).unwrap();
    assert!(!reconciliation.agrees());

    let history = ActEngine::new(dir.path()).history().unwrap();
    assert_eq!(
        history.len(),
        1,
        "reconciliation must not append a transaction"
    );
    assert_eq!(history[0].id, tx_id);
    assert_eq!(history[0].op.target(), "made.txt");
    // The history records the path, not the bytes: `append` clears a
    // `WriteFile` payload and leaves the content in the undo stash. A test that
    // expected the content here would be asserting a leak.
    assert!(
        matches!(&history[0].op, Op::WriteFile { content, .. } if content.is_empty()),
        "the transaction log must not persist file contents: {:?}",
        history[0].op
    );

    // And the provenance is still *usable* after reconciliation, which is the
    // property that matters: undo reverses the run from the recorded history —
    // but only over the world the run produced. The drift guard refuses it
    // while the file has been meddled with, which is the correct answer, not a
    // limitation of the log.
    let engine = ActEngine::new(dir.path());
    let refusal = engine.undo(Some(&tx_id)).unwrap_err().to_string();
    assert!(refusal.contains("changed after transaction"), "{refusal}");

    std::fs::write(dir.path().join("made.txt"), "hello\n").unwrap();
    engine.undo(Some(&tx_id)).unwrap();
    assert!(
        !dir.path().join("made.txt").exists(),
        "once the world is back to what the run produced, the log is enough to reverse it"
    );
}

/// A behavior that was never declared has no operation, so there is nothing to
/// execute. This is the check that keeps a typo from becoming an action.
#[test]
fn an_undeclared_behavior_cannot_execute() {
    let (_dir, entity, sandbox) = fixture();
    let err = entity
        .execute("write", true, &sandbox)
        .unwrap_err()
        .to_string();
    assert!(err.contains("declares no behavior `write`"), "{err}");
    assert!(err.contains("declared: []"), "{err}");
}

/// A destructive operation without authorization must not run, even when the
/// entity declares it and its postcondition would hold.
#[test]
fn an_unauthorized_destructive_behavior_is_rejected() {
    let (dir, entity, sandbox) = fixture();
    let entity = entity.with_behavior(Behavior {
        name: "delete".into(),
        op: Op::Delete {
            path: "a.txt".into(),
        },
        requires: Vec::new(),
        ensures: vec![Predicate::PathAbsent {
            path: "a.txt".into(),
        }],
    });
    let run = entity.execute("delete", false, &sandbox).unwrap();
    assert_eq!(run.verdict, Verdict::Fail);
    assert!(run.transaction.is_none());
    assert!(
        run.detail.contains("authorization"),
        "the refusal must name authorization: {}",
        run.detail
    );
    assert!(dir.path().join("a.txt").is_file());

    // And with authorization it does run — the refusal is about the flag, not
    // about the operation being impossible.
    let run = entity.execute("delete", true, &sandbox).unwrap();
    assert_eq!(run.verdict, Verdict::Pass, "{}", run.detail);
    assert!(!dir.path().join("a.txt").exists());
}

/// A snapshot is not a graph: it must not claim to see through a symlink it
/// records, because `Op` refuses symlinks and the two views would disagree.
#[test]
fn a_symlink_is_recorded_and_never_followed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("real.txt"), "target\n").unwrap();
    std::os::unix::fs::symlink("real.txt", dir.path().join("link.txt")).unwrap();
    let snapshot = Snapshot::of(dir.path()).unwrap();
    assert_eq!(snapshot.get("link.txt").unwrap().kind, "symlink");
    assert_eq!(
        snapshot.get("link.txt").unwrap().bytes,
        0,
        "following the link would report the target's size"
    );
}
