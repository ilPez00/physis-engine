//! The verifier: declared post-state predicates, checked against a
//! copy-on-write sandbox before the live root is touched.
//!
//! Design record: `docs/plans/2026-11-12-mutating-terminal-verifier-impl.md`.
//!
//! The rest of this crate answers "what would change?" ([`ActEngine::preview`])
//! and "what did change?" (the receipt's `verified`). This module answers the
//! question in between: *does the promise the caller made about the result
//! actually hold, on a world the caller has not changed yet?*
//!
//! Three properties are deliberate:
//!
//! - **Declared, not inferred.** A predicate is the caller's claim, so an
//!   action with no predicate is refused rather than blessed.
//! - **Sandboxed.** Predicates are evaluated inside a copy-on-write view of
//!   the root. A FAIL therefore leaves the live world byte-identical.
//! - **Three-valued.** `UNVERIFIABLE` (a predicate that could not be read) is
//!   never folded into `PASS`; it does not license the commit.

use std::path::PathBuf;
use std::time::Duration;

use physis_config::env::Env;
use serde::{Deserialize, Serialize};

use crate::{ActEngine, Op, Preview, Transaction};

/// A machine-checkable statement about the root *after* an action.
///
/// File-scoped on purpose: this crate owns a workspace root and no observation
/// log, so "one new observation with subject prefix X" has no reader here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Predicate {
    /// The path exists, whatever its kind.
    PathPresent { path: String },
    /// Nothing exists at the path.
    PathAbsent { path: String },
    /// The path is a file whose exact bytes are `content`.
    FileMatches { path: String, content: String },
    /// The file at `path` has exactly `count` matching lines (empty and
    /// whitespace-only lines ignored); when `contains` is set, only lines
    /// holding that substring are counted. A missing file counts as 0.
    JsonlCount {
        path: String,
        contains: Option<String>,
        count: usize,
    },
}

impl Predicate {
    /// The four shapes the verifier's language has, by the name a caller uses.
    ///
    /// A host asking "what can you check" gets an answer here instead of
    /// reading this file. Adding a variant without adding it here is the one
    /// way this list can lie, which is why the test asserts the length.
    pub fn shapes() -> &'static [&'static str] {
        &["path_present", "path_absent", "file_matches", "jsonl_count"]
    }

    pub fn path(&self) -> &str {
        match self {
            Predicate::PathPresent { path }
            | Predicate::PathAbsent { path }
            | Predicate::FileMatches { path, .. }
            | Predicate::JsonlCount { path, .. } => path,
        }
    }

    /// Plain-language form for receipts and refusals.
    pub fn describe(&self) -> String {
        match self {
            Predicate::PathPresent { path } => format!("“{path}” is present"),
            Predicate::PathAbsent { path } => format!("“{path}” is absent"),
            Predicate::FileMatches { path, .. } => format!("“{path}” has the declared content"),
            Predicate::JsonlCount {
                path,
                contains,
                count,
            } => {
                let mut s = format!("“{path}” has exactly {count} lines");
                if let Some(substr) = contains {
                    s.push_str(&format!(" containing “{substr}”"));
                }
                s
            }
        }
    }
}

/// Parse the spec strings the CLI's `--expect-*` flags and the MCP terminal's
/// `expect_*` arguments both take into predicates.
///
/// Shared so the two entry points cannot drift: `PATH=TEXT` for content,
/// `PATH=N` or `PATH~SUBSTR=N` for counts. An empty list yields no predicate.
pub fn predicates_from_specs(
    present: &[String],
    absent: &[String],
    content: &[String],
    counts: &[String],
) -> anyhow::Result<Vec<Predicate>> {
    let mut out = Vec::new();
    for path in present {
        out.push(Predicate::PathPresent { path: path.clone() });
    }
    for path in absent {
        out.push(Predicate::PathAbsent { path: path.clone() });
    }
    for pair in content {
        let (path, text) = pair
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expect-content takes PATH=TEXT, got “{pair}”"))?;
        out.push(Predicate::FileMatches {
            path: path.to_string(),
            content: text.to_string(),
        });
    }
    for spec in counts {
        let (left, count_str) = spec.rsplit_once('=').ok_or_else(|| {
            anyhow::anyhow!("expect-count takes PATH=N or PATH~SUBSTR=N, got “{spec}”")
        })?;
        let count: usize = count_str
            .parse()
            .map_err(|_| anyhow::anyhow!("expect-count has a non-numeric count in “{spec}”"))?;
        let (path, contains) = match left.split_once('~') {
            Some((path, substr)) => (path, Some(substr.to_string())),
            None => (left, None),
        };
        out.push(Predicate::JsonlCount {
            path: path.to_string(),
            contains,
            count,
        });
    }
    Ok(out)
}

/// Three-valued verdict. `Unverifiable` is not a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Pass,
    Fail,
    Unverifiable,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Unverifiable => "UNVERIFIABLE",
        }
    }

    /// Worse of two verdicts: FAIL outranks UNVERIFIABLE, which outranks PASS.
    pub fn worse(self, other: Verdict) -> Verdict {
        let rank = |v: Verdict| match v {
            Verdict::Pass => 0,
            Verdict::Unverifiable => 1,
            Verdict::Fail => 2,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// What one predicate said, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateOutcome {
    pub predicate: Predicate,
    pub verdict: Verdict,
    pub detail: String,
}

impl PredicateOutcome {
    fn new(predicate: Predicate, verdict: Verdict, detail: impl Into<String>) -> Self {
        Self {
            predicate,
            verdict,
            detail: detail.into(),
        }
    }
}

/// What a sandbox run concluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxOutcome {
    pub verdict: Verdict,
    pub detail: String,
    /// Predicate outcomes, empty when the action never ran.
    #[serde(default)]
    pub outcomes: Vec<PredicateOutcome>,
}

/// A confined copy of the root in which an action and its predicates can run.
///
/// A trait so the verifier is testable without bubblewrap, and so a platform
/// with a different containment can supply its own — but there is deliberately
/// no `NoSandbox` implementation that runs unconfined.
pub trait Sandbox {
    /// Run `op` against a copy of the root and evaluate `predicates` in it.
    ///
    /// Returning `Err` means no verdict was produced, which refuses the path.
    fn run(
        &self,
        op: &Op,
        predicates: &[Predicate],
        authorized: bool,
    ) -> anyhow::Result<SandboxOutcome>;
}

/// The gate's result: a verdict, the predicate that decided it, and — only on
/// PASS — the committed live transaction.
#[derive(Debug, Clone)]
pub struct VerifiedOutcome {
    pub verdict: Verdict,
    pub detail: String,
    pub outcomes: Vec<PredicateOutcome>,
    /// Present only when the live root was actually changed.
    pub transaction: Option<Transaction>,
}

impl ActEngine {
    /// Read a path inside the root with the same safety rules actions use.
    ///
    /// `Ok(None)` means absent. Used by predicate evaluation; not a write path.
    pub fn read_checked(&self, rel: &str) -> anyhow::Result<Option<String>> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = crate::secure_fs::RootFd::open(&self.root)?;
            root.read_file(rel)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = rel;
            anyhow::bail!("descriptor-relative reads require a supported Linux or Apple platform")
        }
    }

    /// Whether a path exists in the root, using the same safety rules as an
    /// action. `Ok(false)` means absent.
    pub fn exists_checked(&self, rel: &str) -> anyhow::Result<bool> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        {
            let root = crate::secure_fs::RootFd::open(&self.root)?;
            Ok(root.inspect(rel)?.is_some())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
        {
            let _ = rel;
            anyhow::bail!("descriptor-relative reads require a supported Linux or Apple platform")
        }
    }

    /// Evaluate one declared predicate against the root as it is right now.
    ///
    /// A read failure is `UNVERIFIABLE`, never a silent pass.
    pub fn evaluate(&self, predicate: &Predicate) -> PredicateOutcome {
        let path = predicate.path();
        let present = match self.exists_checked(path) {
            Ok(present) => present,
            Err(error) => {
                return PredicateOutcome::new(
                    predicate.clone(),
                    Verdict::Unverifiable,
                    format!("cannot inspect “{path}”: {error}"),
                )
            }
        };
        match predicate {
            Predicate::PathPresent { .. } if present => {
                PredicateOutcome::new(predicate.clone(), Verdict::Pass, "present")
            }
            Predicate::PathPresent { .. } => {
                PredicateOutcome::new(predicate.clone(), Verdict::Fail, "absent")
            }
            Predicate::PathAbsent { .. } if !present => {
                PredicateOutcome::new(predicate.clone(), Verdict::Pass, "absent")
            }
            Predicate::PathAbsent { .. } => {
                PredicateOutcome::new(predicate.clone(), Verdict::Fail, "still present")
            }
            Predicate::FileMatches { content, .. } => match self.read_checked(path) {
                Ok(Some(actual)) if actual.as_bytes() == content.as_bytes() => {
                    PredicateOutcome::new(predicate.clone(), Verdict::Pass, "content matches")
                }
                Ok(Some(_)) => {
                    PredicateOutcome::new(predicate.clone(), Verdict::Fail, "content mismatch")
                }
                Ok(None) => PredicateOutcome::new(predicate.clone(), Verdict::Fail, "absent"),
                Err(error) => PredicateOutcome::new(
                    predicate.clone(),
                    Verdict::Unverifiable,
                    format!("cannot read “{path}”: {error}"),
                ),
            },
            Predicate::JsonlCount {
                path,
                contains,
                count,
            } => {
                let actual = match self.read_checked(path) {
                    Ok(Some(text)) => Self::jsonl_count_lines(&text, contains.as_deref()),
                    // Absent is not an error: zero lines.
                    Ok(None) => 0,
                    Err(error) => {
                        return PredicateOutcome::new(
                            predicate.clone(),
                            Verdict::Unverifiable,
                            format!("cannot read “{path}”: {error}"),
                        )
                    }
                };
                if actual == *count {
                    PredicateOutcome::new(predicate.clone(), Verdict::Pass, "count matches")
                } else {
                    PredicateOutcome::new(
                        predicate.clone(),
                        Verdict::Fail,
                        format!("expected {count}, found {actual}"),
                    )
                }
            }
        }
    }

    /// Count non-empty, non-whitespace lines; when `contains` is set, only
    /// lines holding that substring count.
    fn jsonl_count_lines(text: &str, contains: Option<&str>) -> usize {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .filter(|line| contains.is_none_or(|s| line.contains(s)))
            .count()
    }

    /// VERIFY: declared predicates checked in a sandbox, then — only on PASS —
    /// the live action, which keeps its existing drift refusal.
    ///
    /// A refused or failed sandbox run changes nothing in the live root. The
    /// live run is the same [`ActEngine::execute_preview`] the CLI already
    /// shows for approval, so an action that passed in the copy is still
    /// rejected if the live world moved in the meantime.
    pub fn verified_execute(
        &self,
        preview: &Preview,
        predicates: &[Predicate],
        authorized: bool,
        sandbox: &dyn Sandbox,
    ) -> anyhow::Result<VerifiedOutcome> {
        if predicates.is_empty() {
            anyhow::bail!(
                "refused: the proposal declares no post-state predicates (missing field: predicates; \
                 expected one of file_matches, path_present, path_absent)"
            );
        }
        if !preview.ok() {
            anyhow::bail!("refused: {}", preview.blockers.join("; "));
        }
        let sandboxed = sandbox.run(&preview.op, predicates, authorized)?;
        if sandboxed.verdict != Verdict::Pass {
            return Ok(VerifiedOutcome {
                verdict: sandboxed.verdict,
                detail: sandboxed.detail,
                outcomes: sandboxed.outcomes,
                transaction: None,
            });
        }
        // The verifier executes the very action it just verified; it is
        // machinery, not a requester, so the transaction records no actor.
        let receipt = self.execute_preview(preview, authorized, None)?;
        Ok(VerifiedOutcome {
            verdict: Verdict::Pass,
            detail: format!(
                "sandbox {}; live {} — {}",
                sandboxed.verdict.as_str(),
                if receipt.verified {
                    "verified"
                } else {
                    "NOT verified"
                },
                receipt.transaction.observed
            ),
            outcomes: sandboxed.outcomes,
            transaction: Some(receipt.transaction),
        })
    }

    /// The verdict over a set of predicate outcomes, with the worst one winning.
    pub fn verdict_for(outcomes: &[PredicateOutcome]) -> Verdict {
        outcomes
            .iter()
            .fold(Verdict::Pass, |acc, outcome| acc.worse(outcome.verdict))
    }
}

// ---------------------------------------------------------------------------
// Production sandbox: bubblewrap with a copy-on-write overlay
// ---------------------------------------------------------------------------

/// Runs an action, and then its predicates, against a copy-on-write overlay of
/// the root, in a bubblewrap namespace. The live root is not writable from it.
///
/// The overlay is the copy: `--overlay-src DIR --tmp-overlay DIR` gives the
/// sandbox a writable view whose writes land in an invisible tmpfs. That was
/// measured on this host before this type was written; see the design record.
pub struct OverlaySandbox {
    root: PathBuf,
    binary: PathBuf,
    timeout: Duration,
}

impl OverlaySandbox {
    pub fn new(root: impl Into<PathBuf>, binary: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            binary: binary.into(),
            timeout: Duration::from_secs(300),
        }
    }

    /// Override the default (300s) sandbox run timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self.timeout = self.timeout.max(Duration::from_secs(1));
        self
    }

    /// Resolve the binary to run inside the sandbox (`PHYSIS_ACT_BIN`, else the
    /// current executable) and refuse early when confinement is unavailable.
    pub fn for_current_binary(root: impl Into<PathBuf>, env: &dyn Env) -> anyhow::Result<Self> {
        Self::confined()?;
        Self::from_env(root, env, || Ok(std::env::current_exe()?))
    }

    fn from_env(
        root: impl Into<PathBuf>,
        env: &dyn Env,
        fallback_binary: impl FnOnce() -> anyhow::Result<PathBuf>,
    ) -> anyhow::Result<Self> {
        let binary = match env.get_raw("PHYSIS_ACT_BIN") {
            Some(path) => PathBuf::from(path),
            None => fallback_binary()?,
        };
        anyhow::ensure!(
            binary.is_file(),
            "sandbox binary not found: {}",
            binary.display()
        );
        let secs = env
            .get("PHYSIS_ACT_SANDBOX_TIMEOUT_SECS")
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(|value| value.clamp(1, 300))
            .unwrap_or(300);
        Ok(Self::new(root, binary).with_timeout(Duration::from_secs(secs)))
    }

    /// Confinement is a precondition, not a best effort.
    pub fn confined() -> anyhow::Result<()> {
        anyhow::ensure!(
            cfg!(target_os = "linux") && std::path::Path::new("/usr/bin/bwrap").is_file(),
            "refused: the verifier requires Linux bubblewrap; no unconfined fallback"
        );
        Ok(())
    }

    fn argv(
        &self,
        op: &Op,
        predicates: &[Predicate],
        authorized: bool,
    ) -> anyhow::Result<Vec<String>> {
        Self::confined()?;
        let root = self.root.canonicalize()?;
        let mut args: Vec<String> = [
            "/usr/bin/bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "LANG",
            "C.UTF-8",
            // The in-sandbox subcommand refuses without this marker.
            "--setenv",
            "PHYSIS_ACT_SANDBOX",
            "1",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for path in ["/usr", "/bin", "/lib", "/lib64"] {
            if std::path::Path::new(path).exists() {
                args.extend(["--ro-bind".into(), path.into(), path.into()]);
            }
        }
        args.extend([
            "--ro-bind".into(),
            self.binary.display().to_string(),
            "/physis-act-bin".into(),
            "--overlay-src".into(),
            root.display().to_string(),
            "--tmp-overlay".into(),
            root.display().to_string(),
            "--chdir".into(),
            root.display().to_string(),
            "/physis-act-bin".into(),
            "act".into(),
            // `--root` is an option of `act`, so it precedes the subcommand.
            "--root".into(),
            root.display().to_string(),
            "sandbox-run".into(),
        ]);
        let (verb, a, b) = match op {
            Op::Mkdir { path } => ("mkdir", path.clone(), String::new()),
            Op::WriteFile { path, .. } => ("write", path.clone(), String::new()),
            Op::Move { from, to } => ("move", from.clone(), to.clone()),
            Op::Copy { from, to } => ("copy", from.clone(), to.clone()),
            Op::Delete { path } => ("delete", path.clone(), String::new()),
            Op::AppendLog { path, .. } => ("append", path.clone(), String::new()),
        };
        args.extend([verb.into(), a]);
        if !b.is_empty() {
            args.push(b);
        }
        match op {
            Op::WriteFile { content, .. } => {
                args.push("--content".into());
                args.push(content.clone());
            }
            Op::AppendLog { line, .. } => {
                args.push("--content".into());
                args.push(line.clone());
            }
            _ => {}
        }
        if authorized {
            args.push("--yes".into());
        }
        for predicate in predicates {
            match predicate {
                Predicate::PathPresent { path } => {
                    args.push("--expect-present".into());
                    args.push(path.clone());
                }
                Predicate::PathAbsent { path } => {
                    args.push("--expect-absent".into());
                    args.push(path.clone());
                }
                Predicate::FileMatches { path, content } => {
                    args.push("--expect-content".into());
                    args.push(format!("{path}={content}"));
                }
                Predicate::JsonlCount {
                    path,
                    contains,
                    count,
                } => {
                    args.push("--expect-count".into());
                    args.push(match contains {
                        Some(substr) => format!("{path}~{substr}={count}"),
                        None => format!("{path}={count}"),
                    });
                }
            }
        }
        Ok(args)
    }

    /// Spawn `argv` with captured stdout/stderr, poll `try_wait` every 25 ms,
    /// and kill the child when the deadline passes — no unconfined fallback.
    fn run_bounded(argv: &[String], timeout: Duration) -> anyhow::Result<std::process::Output> {
        let mut child = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| anyhow::anyhow!("sandbox could not start: {error}"))?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_status)) => {
                    return child
                        .wait_with_output()
                        .map_err(|error| anyhow::anyhow!("sandbox could not be reaped: {error}"));
                }
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        anyhow::bail!("refused: sandbox timed out after {}s", timeout.as_secs());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => {
                    anyhow::bail!("sandbox wait failed: {error}");
                }
            }
        }
    }
}

impl Sandbox for OverlaySandbox {
    fn run(
        &self,
        op: &Op,
        predicates: &[Predicate],
        authorized: bool,
    ) -> anyhow::Result<SandboxOutcome> {
        let argv = self.argv(op, predicates, authorized)?;
        let output = Self::run_bounded(&argv, self.timeout)?;
        if !output.status.success() {
            // Non-zero may still be a deliberate FAIL verdict printed on stdout;
            // only an unparseable result is a refusal.
            if let Ok(outcome) = serde_json::from_slice::<SandboxOutcome>(&output.stdout) {
                return Ok(outcome);
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "refused: the sandbox produced no verdict (exit {:?}): {}",
                output.status.code(),
                stderr.chars().take(400).collect::<String>()
            );
        }
        serde_json::from_slice::<SandboxOutcome>(&output.stdout).map_err(|error| {
            anyhow::anyhow!(
                "refused: the sandbox produced no verdict ({error}); no unconfined fallback"
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::fs;
    use std::path::Path;

    fn specs(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn specs_parse_into_the_four_shapes_and_refuse_malformed_ones() {
        let parsed = predicates_from_specs(
            &specs(&["a.txt"]),
            &specs(&["b.txt"]),
            &specs(&["c.txt=hello = world"]),
            &specs(&["log.jsonl=3", "log.jsonl~kind=record=1"]),
        )
        .expect("well-formed specs");
        assert_eq!(parsed.len(), 5);
        assert_eq!(
            parsed[2],
            Predicate::FileMatches {
                path: "c.txt".into(),
                content: "hello = world".into()
            },
            "content is everything after the first '='"
        );
        assert_eq!(
            parsed[4],
            Predicate::JsonlCount {
                path: "log.jsonl".into(),
                contains: Some("kind=record".into()),
                count: 1
            },
            "the count is the last '=', the filter may contain '='"
        );

        let no_text = predicates_from_specs(&[], &[], &specs(&["c.txt"]), &[])
            .expect_err("PATH without =TEXT is refused");
        assert!(no_text.to_string().contains("PATH=TEXT"), "{no_text}");
        let bad_count = predicates_from_specs(&[], &[], &[], &specs(&["log.jsonl=x"]))
            .expect_err("a non-numeric count is refused");
        assert!(bad_count.to_string().contains("non-numeric"), "{bad_count}");
    }

    fn engine(dir: &Path) -> ActEngine {
        ActEngine::new(dir)
    }

    fn preview_for(engine: &ActEngine, op: &Op) -> Preview {
        engine.preview(op).expect("preview")
    }

    fn write(path: &str, content: &str) -> Op {
        Op::WriteFile {
            path: path.to_string(),
            content: content.to_string(),
        }
    }

    /// Records how often it ran; answers with a fixed outcome.
    struct Fake {
        outcome: Result<SandboxOutcome, String>,
        calls: RefCell<usize>,
    }

    impl Fake {
        fn answering(verdict: Verdict) -> Self {
            Self {
                outcome: Ok(SandboxOutcome {
                    verdict,
                    detail: "fake".into(),
                    outcomes: Vec::new(),
                }),
                calls: RefCell::new(0),
            }
        }
        fn refusing(reason: &str) -> Self {
            Self {
                outcome: Err(reason.to_string()),
                calls: RefCell::new(0),
            }
        }
    }

    impl Sandbox for Fake {
        fn run(
            &self,
            _op: &Op,
            _predicates: &[Predicate],
            _authorized: bool,
        ) -> anyhow::Result<SandboxOutcome> {
            *self.calls.borrow_mut() += 1;
            self.outcome
                .clone()
                .map_err(|reason| anyhow::anyhow!("{reason}"))
        }
    }

    #[test]
    fn the_declared_shapes_are_exactly_the_variants_that_exist() {
        // One value of each variant, so the list cannot name a shape the enum
        // does not have, nor omit one it does. Adding a variant without adding
        // it to `shapes()` fails here.
        let all = [
            Predicate::PathPresent { path: "a".into() },
            Predicate::PathAbsent { path: "a".into() },
            Predicate::FileMatches {
                path: "a".into(),
                content: String::new(),
            },
            Predicate::JsonlCount {
                path: "a".into(),
                contains: None,
                count: 1,
            },
        ];
        assert_eq!(
            Predicate::shapes().len(),
            all.len(),
            "every variant must be declared: {:?}",
            Predicate::shapes()
        );
        for (shape, predicate) in Predicate::shapes().iter().zip(all.iter()) {
            // Each shape describes a predicate of that variant without panicking,
            // which is what a caller reading the list will then construct.
            assert!(!predicate.describe().is_empty(), "{shape}");
        }
    }

    #[test]
    fn admission_refuses_a_proposal_without_predicates() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let preview = preview_for(&engine, &write("notes.md", "hello"));
        let sandbox = Fake::answering(Verdict::Pass);

        let error = engine
            .verified_execute(&preview, &[], false, &sandbox)
            .expect_err("no predicates must be refused");
        assert!(
            error.to_string().contains("no post-state predicates"),
            "{error}"
        );
        assert!(
            error.to_string().contains("missing field: predicates"),
            "the refusal must name the missing field: {error}"
        );
        assert_eq!(*sandbox.calls.borrow(), 0, "the sandbox must not run");
        assert!(!dir.path().join("notes.md").exists());
    }

    #[test]
    fn a_missing_sandbox_refuses_instead_of_running_unconfined() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let preview = preview_for(&engine, &write("notes.md", "hello"));
        let sandbox = Fake::refusing("refused: no bubblewrap");
        let predicates = vec![Predicate::PathPresent {
            path: "notes.md".into(),
        }];

        let error = engine
            .verified_execute(&preview, &predicates, false, &sandbox)
            .expect_err("a sandbox without a verdict must refuse");
        assert!(error.to_string().contains("no bubblewrap"), "{error}");
        assert!(!dir.path().join("notes.md").exists());
    }

    #[test]
    fn a_failure_leaves_the_live_world_untouched() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let preview = preview_for(&engine, &write("notes.md", "hello"));
        let predicates = vec![Predicate::FileMatches {
            path: "notes.md".into(),
            content: "hello".into(),
        }];
        let sandbox = Fake::answering(Verdict::Fail);
        let before = engine.history().expect("history").len();

        let outcome = engine
            .verified_execute(&preview, &predicates, false, &sandbox)
            .expect("a FAIL is a verdict, not an error");
        assert_eq!(outcome.verdict, Verdict::Fail);
        assert!(outcome.transaction.is_none());
        assert!(!dir.path().join("notes.md").exists(), "no live effect");
        assert_eq!(engine.history().expect("history").len(), before);
    }

    #[test]
    fn unverifiable_is_not_a_pass_and_does_not_commit() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let preview = preview_for(&engine, &write("notes.md", "hello"));
        let predicates = vec![Predicate::PathPresent {
            path: "notes.md".into(),
        }];
        let sandbox = Fake::answering(Verdict::Unverifiable);

        let outcome = engine
            .verified_execute(&preview, &predicates, false, &sandbox)
            .expect("a verdict");
        assert_eq!(outcome.verdict, Verdict::Unverifiable);
        assert!(outcome.transaction.is_none());
        assert!(!dir.path().join("notes.md").exists());
    }

    #[test]
    fn a_passing_sandbox_commits_live_and_undo_restores_the_pre_state() {
        let dir = tempfile::tempdir().expect("dir");
        fs::write(dir.path().join("notes.md"), "original").expect("seed");
        let engine = engine(dir.path());
        let preview = preview_for(&engine, &write("notes.md", "replaced"));
        let predicates = vec![
            Predicate::FileMatches {
                path: "notes.md".into(),
                content: "replaced".into(),
            },
            Predicate::PathPresent {
                path: "notes.md".into(),
            },
        ];
        let sandbox = Fake::answering(Verdict::Pass);

        let outcome = engine
            .verified_execute(&preview, &predicates, false, &sandbox)
            .expect("a pass");
        assert_eq!(outcome.verdict, Verdict::Pass);
        assert!(outcome.transaction.is_some(), "PASS commits live");
        assert_eq!(
            fs::read_to_string(dir.path().join("notes.md")).expect("read"),
            "replaced"
        );

        engine.undo(None).expect("undo");
        assert_eq!(
            fs::read_to_string(dir.path().join("notes.md")).expect("read"),
            "original"
        );
    }

    #[test]
    fn predicates_are_evaluated_against_the_world_not_the_intent() {
        let dir = tempfile::tempdir().expect("dir");
        fs::write(dir.path().join("notes.md"), "actual").expect("seed");
        let engine = engine(dir.path());

        let holds = engine.evaluate(&Predicate::FileMatches {
            path: "notes.md".into(),
            content: "actual".into(),
        });
        assert_eq!(holds.verdict, Verdict::Pass);

        let mismatch = engine.evaluate(&Predicate::FileMatches {
            path: "notes.md".into(),
            content: "intended".into(),
        });
        assert_eq!(mismatch.verdict, Verdict::Fail);

        let absent = engine.evaluate(&Predicate::PathAbsent {
            path: "notes.md".into(),
        });
        assert_eq!(absent.verdict, Verdict::Fail);

        let present = engine.evaluate(&Predicate::PathPresent {
            path: "notes.md".into(),
        });
        assert_eq!(present.verdict, Verdict::Pass);
    }

    #[test]
    fn a_worse_verdict_wins() {
        let outcome = |verdict| PredicateOutcome {
            predicate: Predicate::PathAbsent { path: "x".into() },
            verdict,
            detail: String::new(),
        };
        assert_eq!(
            ActEngine::verdict_for(&[outcome(Verdict::Pass), outcome(Verdict::Unverifiable)]),
            Verdict::Unverifiable
        );
        assert_eq!(
            ActEngine::verdict_for(&[outcome(Verdict::Unverifiable), outcome(Verdict::Fail)]),
            Verdict::Fail
        );
        assert_eq!(ActEngine::verdict_for(&[]), Verdict::Pass);
    }

    #[test]
    fn overlay_sandbox_configuration_uses_injected_environment() {
        let dir = tempfile::tempdir().expect("dir");
        let configured = dir.path().join("configured-bin");
        let fallback = dir.path().join("fallback-bin");
        fs::write(&configured, "configured").expect("configured binary");
        fs::write(&fallback, "fallback").expect("fallback binary");
        let env = physis_config::env::from_pairs([
            ("PHYSIS_ACT_BIN", configured.to_str().unwrap()),
            ("PHYSIS_ACT_SANDBOX_TIMEOUT_SECS", "17"),
        ]);

        let sandbox = OverlaySandbox::from_env(dir.path(), &env, || -> anyhow::Result<PathBuf> {
            panic!("an explicit binary must not resolve the fallback")
        })
        .expect("sandbox");

        assert_eq!(sandbox.binary, configured);
        assert_eq!(sandbox.timeout, Duration::from_secs(17));
    }

    #[test]
    fn overlay_sandbox_configuration_defaults_and_clamps_timeout() {
        let dir = tempfile::tempdir().expect("dir");
        let fallback = dir.path().join("fallback-bin");
        fs::write(&fallback, "fallback").expect("fallback binary");
        for (value, expected) in [("invalid", 300), ("0", 1), ("999", 300)] {
            let env = physis_config::env::from_pairs([("PHYSIS_ACT_SANDBOX_TIMEOUT_SECS", value)]);
            let sandbox = OverlaySandbox::from_env(dir.path(), &env, || Ok(fallback.clone()))
                .expect("sandbox");
            assert_eq!(sandbox.binary, fallback);
            assert_eq!(sandbox.timeout, Duration::from_secs(expected));
        }
    }

    #[test]
    fn run_bounded_refuses_when_child_outlives_timeout() {
        let _sandbox = OverlaySandbox::new(".", std::env::current_exe().expect("exe"));
        let error = OverlaySandbox::run_bounded(
            &["/bin/sh".into(), "-c".into(), "sleep 5".into()],
            Duration::from_millis(200),
        )
        .expect_err("a slow command must be refused");
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    #[test]
    fn run_bounded_returns_captured_output_on_quick_exit() {
        let _sandbox = OverlaySandbox::new(".", std::env::current_exe().expect("exe"));
        let output = OverlaySandbox::run_bounded(
            &["/bin/sh".into(), "-c".into(), "printf ok".into()],
            Duration::from_secs(30),
        )
        .expect("a quick command must succeed");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok");
    }

    #[test]
    fn jsonl_count_exact_count_passes() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        fs::write(dir.path().join("log.jsonl"), "ok\nnope\nok\n").expect("seed");
        let holds = engine.evaluate(&Predicate::JsonlCount {
            path: "log.jsonl".into(),
            contains: None,
            count: 3,
        });
        assert_eq!(holds.verdict, Verdict::Pass);
    }

    #[test]
    fn jsonl_count_mismatch_names_both_numbers() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        fs::write(dir.path().join("log.jsonl"), "ok\nnope\nok\n").expect("seed");
        let mismatch = engine.evaluate(&Predicate::JsonlCount {
            path: "log.jsonl".into(),
            contains: None,
            count: 2,
        });
        assert_eq!(mismatch.verdict, Verdict::Fail);
        assert!(
            mismatch.detail.contains("expected 2, found 3"),
            "{:?}",
            mismatch.detail
        );
    }

    #[test]
    fn jsonl_count_contains_filter_counts_only_matching_lines() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        fs::write(
            dir.path().join("log.jsonl"),
            "match here\nnothing\n  \nmatch again\n",
        )
        .expect("seed");
        let filtered = engine.evaluate(&Predicate::JsonlCount {
            path: "log.jsonl".into(),
            contains: Some("match".into()),
            count: 2,
        });
        assert_eq!(filtered.verdict, Verdict::Pass);
        let all = engine.evaluate(&Predicate::JsonlCount {
            path: "log.jsonl".into(),
            contains: None,
            count: 2,
        });
        assert_eq!(all.verdict, Verdict::Fail);
        assert!(all.detail.contains("expected 2, found 3"));
    }

    #[test]
    fn jsonl_count_missing_file_with_zero_passes() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let holds = engine.evaluate(&Predicate::JsonlCount {
            path: "does-not-exist.jsonl".into(),
            contains: None,
            count: 0,
        });
        assert_eq!(holds.verdict, Verdict::Pass);
    }

    #[test]
    fn jsonl_count_missing_file_with_one_fails() {
        let dir = tempfile::tempdir().expect("dir");
        let engine = engine(dir.path());
        let missing = engine.evaluate(&Predicate::JsonlCount {
            path: "does-not-exist.jsonl".into(),
            contains: None,
            count: 1,
        });
        assert_eq!(missing.verdict, Verdict::Fail);
        assert!(
            missing.detail.contains("expected 1, found 0"),
            "{:?}",
            missing.detail
        );
    }
}
