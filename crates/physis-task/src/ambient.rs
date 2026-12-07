//! Gate verdicts must name the ambient context they were reached in.
//!
//! Three confident false negatives in one day (GitHub issue #1):
//!
//! 1. A stale cached rlib — `cargo test -p physis-hud` reported
//!    compile errors demanding a field that does not exist in this
//!    line's source, because the `target/` directory was shared
//!    across worktrees and held another commit's `physis-notebook`.
//! 2. An unpinned toolchain — `gate/fmt` failed on one machine and
//!    passed on another, on identical source, because the rustfmt
//!    differed and the repo pinned no toolchain.
//! 3. A gate annotated FAIL that does not reproduce — a delegated
//!    worker recorded `gate/invariants` as a chronic failure that
//!    passes on this line, because the verdict was recorded without
//!    the context it was reached in.
//!
//! Each verdict was *about the machine*, not the code, and none of
//! them could prove it either way: the receipt recorded no context,
//! so a false failure is indistinguishable from a real one. The
//! failure mode is a confident false verdict, not a visible failure.
//!
//! The fix has two halves, both in this module:
//!
//! * **Declare** — every gate names the ambient inputs it reads
//!   ([`AmbientInput`]: toolchain, target dir, store dir, working
//!   tree). A gate that declares nothing cannot be attributed.
//! * **Record** — the measured values of those inputs travel with
//!   the verdict ([`AmbientContext`], [`GateReceipt`]), so a PASS
//!   names its context and a FAIL can be attributed to the machine
//!   instead of the code.
//!
//! The vocabulary is deliberately fixed and small: these are the
//! four inputs a gate in this repository actually reads. A wider
//! vocabulary is a declaration nobody enforces.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::CheckStatus;
use physis_store::env::Env;

/// The ambient inputs a gate verdict can depend on.
///
/// Every gate declares the subset it reads; the runner records the
/// declared inputs' measured values in the receipt. The four are
/// the ones a gate here reads: the toolchain that compiles and
/// formats, the build cache the commands run against, the store
/// the observed world lives in, and the working tree the verdict
/// is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbientInput {
    /// The pinned toolchain and the rustc/cargo/rustfmt that ran.
    Toolchain,
    /// The build cache: `CARGO_TARGET_DIR`, else `<root>/target`.
    TargetDir,
    /// The physis store: `PHYSIS_STORE_DIR`, else `<root>/.physis-next`.
    StoreDir,
    /// The git HEAD the tree is at, and how many paths are dirty.
    WorkingTree,
}

/// The toolchain a gate ran with.
///
/// `pin` is `None` when the tree pins no toolchain — the unpinned
/// case is recorded as unpinned, never guessed, because an
/// unpinned tree is exactly the machine-dependent verdict class
/// the pin file exists to close. Each version is `None` when its
/// binary is not on PATH: an absent tool is recorded, not invented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toolchain {
    pub pin: Option<String>,
    pub rustc: Option<String>,
    pub cargo: Option<String>,
    pub rustfmt: Option<String>,
}

impl Toolchain {
    /// Measure the toolchain of the tree at `root`.
    pub fn measure(root: &Path) -> Self {
        Self {
            pin: pin_from(root),
            rustc: version("rustc"),
            cargo: version("cargo"),
            rustfmt: version("rustfmt"),
        }
    }
}

/// The working tree a gate ran against. `head` is `None` when the
/// tree is not a git checkout; `dirty` counts uncommitted paths,
/// because a verdict on a tree someone is mid-edit on cannot be
/// attributed to the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingTree {
    pub head: Option<String>,
    pub dirty: usize,
}

impl WorkingTree {
    /// Measure the working tree at `root`.
    pub fn measure(root: &Path) -> Self {
        Self {
            head: git(root, &["rev-parse", "--short=7", "HEAD"]),
            dirty: git(root, &["status", "--porcelain"])
                .map(|status| status.lines().filter(|l| !l.trim().is_empty()).count())
                .unwrap_or(0),
        }
    }
}

/// The measured ambient context of one gate run.
///
/// Every field is always measured; the honest absences live inside
/// the fields (`pin: None`, `head: None`), so a receipt names its
/// context completely instead of quietly dropping what it could not
/// measure. A context that omits an unmeasurable input is the
/// false-confidence shape this module exists to remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbientContext {
    pub toolchain: Toolchain,
    pub target_dir: PathBuf,
    pub store_dir: PathBuf,
    pub working_tree: WorkingTree,
}

impl AmbientContext {
    /// Measure every ambient input of the tree at `root`,
    /// reading the process environment.
    ///
    /// Measurement never fails: each input degrades to its honest
    /// absence rather than erroring, because a gate verdict must not
    /// die because its context could not be fully measured — it must
    /// record what it could measure and say so.
    pub fn measure(root: &Path) -> Self {
        Self::measure_with(root, &physis_store::env::system())
    }

    /// [`AmbientContext::measure`] with the environment as an
    /// injectable dependency: `CARGO_TARGET_DIR` and
    /// `PHYSIS_STORE_DIR` are read through `env`, so two captures
    /// in one process can hold different configurations and a test
    /// needs no process-global mutation.
    pub fn measure_with(root: &Path, env: &dyn Env) -> Self {
        Self {
            toolchain: Toolchain::measure(root),
            target_dir: target_dir(root, env),
            store_dir: physis_store::StorePaths::for_tree_with(root, env).root,
            working_tree: WorkingTree::measure(root),
        }
    }
}

/// One gate verdict with the context it was reached in — the
/// receipt row a gate runner writes.
///
/// `declared` is the gate's own declaration of the ambient inputs
/// it reads; `context` is the full measurement, so the receipt
/// shows both what the gate depends on and what the machine looked
/// like. When two receipts of the same card disagree, the declared
/// inputs are the suspect list and the context is the evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReceipt {
    pub card: String,
    pub verdict: CheckStatus,
    pub declared: BTreeSet<AmbientInput>,
    pub context: AmbientContext,
}

impl GateReceipt {
    /// Record one gate verdict, measuring the context at `root`.
    pub fn new(
        card: impl Into<String>,
        verdict: CheckStatus,
        declared: BTreeSet<AmbientInput>,
        root: &Path,
    ) -> Self {
        Self {
            card: card.into(),
            verdict,
            declared,
            context: AmbientContext::measure(root),
        }
    }

    /// One JSON line, as appended to a receipt file.
    pub fn to_receipt_line(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// The pinned channel from the tree's own `rust-toolchain.toml`.
///
/// Only the tree's own file is read: a pin is a fact about the
/// checkout the gate ran against, and a pin borrowed from another
/// tree or from the environment would be a second source of truth.
fn pin_from(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("rust-toolchain.toml")).ok()?;
    text.lines().find_map(|line| {
        let line = line.trim();
        let rest = line.strip_prefix("channel")?;
        let value = rest
            .trim_start()
            .trim_start_matches('=')
            .trim()
            .trim_matches('"');
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// `<tool> --version`, first line, without the tool's own name.
fn version(tool: &str) -> Option<String> {
    let out = Command::new(tool).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?;
    // "rustc 1.98.1 (48a229ceae 2025-09-15)" -> "1.98.1 (…)".
    let rest = first.split_once(' ').map_or(first, |(_, rest)| rest);
    (!rest.is_empty()).then(|| rest.trim().to_string())
}

/// The build cache the gate's commands used: `CARGO_TARGET_DIR`
/// when set, else `<root>/target`.
///
/// The resolved path — not the variable — is what a receipt
/// records: a `target/` directory shared across worktrees is how a
/// stale rlib from another commit reaches a gate, and the shared
/// path is the fact a reader needs to see that hazard.
fn target_dir(root: &Path, env: &dyn Env) -> PathBuf {
    // `Env::get` reads a blank value as unset, which is exactly
    // the rule here: an exported-but-empty variable must not
    // silently point every gate at "".
    match env.get("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => root.join("target"),
    }
}

/// One `git -C <root>` invocation's trimmed stdout; `None` when
/// git cannot answer (no git binary, or the tree is not a checkout).
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique scratch dir under the system temp dir, removed on
    /// drop. The crate deliberately carries no dev-dependency on
    /// the tempfile crate (the test modules in lib.rs roll their
    /// own for the same reason).
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "physis-ambient-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A declared set for one card, in declaration order.
    fn declared(inputs: &[AmbientInput]) -> BTreeSet<AmbientInput> {
        inputs.iter().copied().collect()
    }

    #[test]
    fn a_pinned_tree_reports_its_own_channel() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .parent()
            .expect("repo root")
            .to_path_buf();
        let text = std::fs::read_to_string(root.join("rust-toolchain.toml"))
            .expect("this tree pins its toolchain");
        let pinned = text
            .lines()
            .find_map(|line| {
                let rest = line.trim().strip_prefix("channel")?;
                let value = rest
                    .trim_start()
                    .trim_start_matches('=')
                    .trim()
                    .trim_matches('"');
                (!value.is_empty()).then(|| value.to_string())
            })
            .expect("the pin file declares a channel");
        let ctx = AmbientContext::measure(&root);
        assert_eq!(
            ctx.toolchain.pin,
            Some(pinned),
            "the pin must be read from this tree's own file, not guessed"
        );
    }

    #[test]
    fn an_unpinned_tree_is_recorded_as_unpinned() {
        let dir = Scratch::new("unpinned");
        let ctx = AmbientContext::measure(dir.path());
        assert_eq!(
            ctx.toolchain.pin, None,
            "a tree with no rust-toolchain.toml must be recorded as unpinned"
        );
        // The machine's own toolchain is still named: unpinned is a
        // fact about the tree, not about the machine.
        assert!(ctx.toolchain.rustc.is_some());
    }

    #[test]
    fn a_missing_tool_is_recorded_as_absent_not_invented() {
        // A binary name that cannot exist on PATH: the capture must
        // report absence rather than invent a version.
        assert_eq!(version("physis-no-such-tool-xyz"), None);
    }

    #[test]
    fn a_shared_target_dir_override_is_recorded_resolved() {
        // The rule is pinned through the Env dependency, so the
        // test never mutates process-global state: whatever
        // CARGO_TARGET_DIR says, the receipt records the resolved
        // path the commands actually used.
        let dir = Scratch::new("targetdir");
        let shared = physis_store::env::from_pairs([(
            "CARGO_TARGET_DIR",
            "/tmp/a-target-shared-across-worktrees",
        )]);
        let ctx = AmbientContext::measure_with(dir.path(), &shared);
        assert_eq!(
            ctx.target_dir,
            PathBuf::from("/tmp/a-target-shared-across-worktrees")
        );
        let bare = physis_store::env::MapEnv::default();
        let ctx = AmbientContext::measure_with(dir.path(), &bare);
        assert_eq!(ctx.target_dir, dir.path().join("target"));
    }

    #[test]
    fn a_store_redirect_is_recorded_resolved() {
        // The store dir comes from the same Env dependency, so a
        // redirected store is a decision of the composition root,
        // not a process-global read.
        let dir = Scratch::new("storedir");
        let redirected =
            physis_store::env::from_pairs([("PHYSIS_STORE_DIR", "/tmp/an-isolated-store")]);
        let ctx = AmbientContext::measure_with(dir.path(), &redirected);
        assert_eq!(ctx.store_dir, PathBuf::from("/tmp/an-isolated-store"));
        let bare = physis_store::env::MapEnv::default();
        let ctx = AmbientContext::measure_with(dir.path(), &bare);
        assert_eq!(
            ctx.store_dir,
            physis_store::StorePaths::for_tree(dir.path()).root
        );
    }

    #[test]
    fn a_receipt_names_its_context_and_its_declared_inputs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .parent()
            .expect("repo root")
            .to_path_buf();
        let receipt = GateReceipt::new(
            "gate/fmt",
            CheckStatus::Passed,
            declared(&[AmbientInput::Toolchain, AmbientInput::WorkingTree]),
            &root,
        );
        let line = receipt.to_receipt_line().expect("one JSON line");
        let json: serde_json::Value =
            serde_json::from_str(&line).expect("the line is one JSON object");
        assert_eq!(json["card"], "gate/fmt");
        assert_eq!(json["verdict"], "passed");
        assert_eq!(
            json["declared"],
            serde_json::json!(["toolchain", "working_tree"]),
            "the declaration is part of the receipt"
        );
        assert!(
            json["context"]["toolchain"]["rustc"].is_string(),
            "the context is measured, not asserted: {json}"
        );
        assert!(
            json["context"]["working_tree"]["head"].is_string(),
            "this tree is a git checkout, so its HEAD is named: {json}"
        );
    }

    #[test]
    fn a_receipt_round_trips_through_json() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .parent()
            .expect("repo root")
            .to_path_buf();
        let receipt = GateReceipt::new(
            "gate/ci",
            CheckStatus::Failed,
            declared(&[
                AmbientInput::Toolchain,
                AmbientInput::TargetDir,
                AmbientInput::StoreDir,
                AmbientInput::WorkingTree,
            ]),
            &root,
        );
        let line = receipt.to_receipt_line().expect("one JSON line");
        let back: GateReceipt = serde_json::from_str(&line).expect("a receipt row loads back");
        assert_eq!(back, receipt);
    }
}
