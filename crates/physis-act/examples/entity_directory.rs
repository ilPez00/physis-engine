//! A directory as an executable entity: observe it, declare what it can do,
//! run one behavior, then re-observe and reconcile.
//!
//! Run it with the sandbox binary named explicitly, because confinement is a
//! precondition rather than a best effort:
//!
//! ```text
//! cargo build -p physis-cli
//! cargo run -p physis-act --example entity_directory -- target/debug/physis
//! ```
//!
//! The binary is an argument rather than an environment variable on purpose:
//! `tests/invariants/env_bounds.rs` forbids library code from reading the
//! process environment, and an example is library code.
//!
//! Every claim printed here is read back from the filesystem directly. Nothing
//! is asserted from the entity's own record.

use physis_act::entity::{Behavior, Entity};
use physis_act::verifier::{OverlaySandbox, Predicate, Verdict};
use physis_act::Op;

fn main() -> anyhow::Result<()> {
    let bin = std::env::args().nth(1).ok_or_else(|| {
        anyhow::anyhow!(
            "pass a built `physis` binary as the first argument: the sandbox is \
             required, there is no unconfined fallback"
        )
    })?;
    let bin = std::path::PathBuf::from(bin);
    anyhow::ensure!(bin.is_file(), "sandbox binary not found: {}", bin.display());

    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("a.txt"), "original\n")?;
    std::fs::create_dir_all(dir.path().join("sub"))?;
    std::fs::write(dir.path().join("sub/b.txt"), "nested\n")?;
    println!("== root {}", dir.path().display());

    // 1. What the entity is: observed, not declared.
    let entity = Entity::directory("dir:demo", dir.path())
        .with_invariant(Predicate::PathPresent {
            path: "a.txt".into(),
        })
        .with_behavior(Behavior {
            name: "write".into(),
            op: Op::WriteFile {
                path: "made.txt".into(),
                content: "hello from the entity\n".into(),
            },
            requires: Vec::new(),
            ensures: vec![Predicate::FileMatches {
                path: "made.txt".into(),
                content: "hello from the entity\n".into(),
            }],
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

    let model = entity.observe()?;
    println!("-- model ({} entries)", model.entries.len());
    for entry in &model.entries {
        println!("   {} {} {}B", entry.kind, entry.path, entry.bytes);
    }

    // 2. Run a declared behavior through the sandbox.
    let sandbox = OverlaySandbox::new(dir.path(), &bin);
    let run = entity.execute("write", true, &sandbox)?;
    println!(
        "-- behavior `{}`: {} · transaction {}",
        run.behavior,
        run.verdict.as_str(),
        run.transaction
            .as_ref()
            .map(|t| t.id.as_str())
            .unwrap_or("-")
    );
    println!("   {}", run.detail);
    println!(
        "   world says made.txt = {:?}",
        std::fs::read_to_string(dir.path().join("made.txt"))?
    );

    // 3. Change the world behind the model's back, then reconcile.
    std::fs::write(dir.path().join("a.txt"), "changed outside the entity\n")?;
    let reconciliation = entity.reconcile(&model)?;
    println!(
        "-- reconcile against the model taken before the run: {} divergence(s)",
        reconciliation.divergences.len()
    );
    for divergence in &reconciliation.divergences {
        println!("   {}", divergence.describe());
    }

    // 4. A destructive behavior without authorization must not run.
    let refused = entity.execute("delete", false, &sandbox)?;
    println!(
        "-- behavior `delete` unauthorized: {} · {}",
        refused.verdict.as_str(),
        refused.detail
    );
    println!(
        "   world says a.txt is {}",
        if dir.path().join("a.txt").is_file() {
            "still present"
        } else {
            "GONE"
        }
    );
    anyhow::ensure!(
        refused.verdict == Verdict::Fail && dir.path().join("a.txt").is_file(),
        "an unauthorized destructive behavior must leave the world alone"
    );

    // 5. Authorized is not the same as permitted. The same behavior now passes
    //    the authorization check and is still refused — by the entity's own
    //    invariant, which the delete would break.
    let blocked = entity.execute("delete", true, &sandbox)?;
    println!(
        "-- behavior `delete` authorized: {} · a.txt {}",
        blocked.verdict.as_str(),
        if dir.path().join("a.txt").exists() {
            "still present"
        } else {
            "gone"
        }
    );
    println!("   {}", blocked.detail);
    anyhow::ensure!(
        blocked.verdict == Verdict::Fail && dir.path().join("a.txt").is_file(),
        "an invariant must stop a behavior that would break it, even when authorized"
    );

    // 6. The same behavior on an entity that declares no such invariant runs.
    let unguarded = Entity::directory("dir:demo-unguarded", dir.path()).with_behavior(Behavior {
        name: "delete".into(),
        op: Op::Delete {
            path: "a.txt".into(),
        },
        requires: Vec::new(),
        ensures: vec![Predicate::PathAbsent {
            path: "a.txt".into(),
        }],
    });
    let deleted = unguarded.execute("delete", true, &sandbox)?;
    println!(
        "-- behavior `delete` authorized, no invariant: {} · a.txt {}",
        deleted.verdict.as_str(),
        if dir.path().join("a.txt").exists() {
            "still present"
        } else {
            "gone"
        }
    );
    anyhow::ensure!(
        deleted.verdict == Verdict::Pass && !dir.path().join("a.txt").exists(),
        "with no invariant against it, the authorized behavior must run"
    );
    Ok(())
}
