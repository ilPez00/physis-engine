//! Proposal-first workspace read/write actions: policy gate, confined run,
//! world receipt.
//!
//! One loop iteration is: propose an argv, pass the gate, run it with a
//! timeout, record a receipt. The gate is a closed allowlist of binaries *and*
//! subcommands, and it is deny-by-default: a tool
//! becomes available by an edit to [`READ_ONLY`] here, never by a runtime flag
//! a model can set. A model may therefore *propose* an action, and the only
//! proposals that run are ones this table already permits — which is the whole
//! point of putting the policy outside the proposer.
//!
//! Cargo and repository code can write the workspace. Execution requires explicit
//! operator authorization and an offline OS sandbox; proposals default to preview.
//! General file edits retain `physis-act`'s preview/execute/undo path. Confinement
//! protects the host, not workspace contents from an authorized build or test.
//!
//! This lives in the runtime, not the CLI, because execution is a seam: the
//! surface guard (`tests/surface_facade_guard.rs`) forbids a surface from
//! naming `physis_exec` directly, and it is right to.

use std::path::Path;

use physis_exec::{ExecOutcome, ExecRequest, RoutePlan, RunReport};
use serde::Serialize;

/// Fixed tools/subcommands. Options are checked separately; actual execution
/// always uses the workspace read/write sandbox, including build/test code.
const READ_ONLY: &[(&str, &[&str], &[&str])] = &[
    ("ls", &[], &["process.local", "filesystem.local"]),
    ("cat", &[], &["process.local", "filesystem.local"]),
    ("head", &[], &["process.local", "filesystem.local"]),
    ("tail", &[], &["process.local", "filesystem.local"]),
    ("wc", &[], &["process.local", "filesystem.local"]),
    ("rg", &[], &["process.local", "filesystem.local"]),
    ("stat", &[], &["process.local", "filesystem.local"]),
    (
        "git",
        &[
            "status",
            "diff",
            "log",
            "show",
            "rev-parse",
            "ls-files",
            "blame",
        ],
        &["process.local", "filesystem.local"],
    ),
    (
        "cargo",
        &["check", "test", "clippy", "build", "metadata", "tree"],
        &["process.local"],
    ),
    (
        "physis",
        &[
            "query",
            "context",
            "diff",
            "architecture",
            "compile",
            "chat",
            "ask",
            "state",
        ],
        &["process.local", "filesystem.local"],
    ),
];

/// Tokens denied wherever they appear: secret files, and the flags that turn
/// a read into a write or skip a check.
const DENY_TOKENS: &[&str] = &[
    ".env",
    ".ssh",
    ".physis-next",
    ".physis/",
    ".aws",
    ".gnupg",
    ".kube",
    "credentials",
    "id_rsa",
    "id_ed25519",
    "secrets",
    "praxis_auth",
    "--force",
    "--hard",
    "--no-verify",
    "-rf",
];

/// The policy verdict for one proposed action. `allowed = false` is a refusal,
/// and the reason is what the caller (human or model) gets back.
#[derive(Debug, Clone, Serialize)]
pub struct Decision {
    pub allowed: bool,
    pub reason: String,
    pub caps: Vec<String>,
}

/// Decide whether `argv` may run under `root`.
///
/// Every check is a refusal, never a rewrite: an action the gate does not
/// understand is not fixed up into one it does.
pub fn decide(argv: &[String], root: &Path) -> Decision {
    let deny = |reason: String| Decision {
        allowed: false,
        reason,
        caps: Vec::new(),
    };
    let Some(bin) = argv.first() else {
        return deny("no command given".into());
    };
    let Ok(root) = root.canonicalize() else {
        return deny("workspace root must exist".into());
    };
    if !root.is_dir() || root.parent().is_none() {
        return deny("workspace must be a directory below the filesystem root".into());
    }
    // A path-qualified binary (`./x`, `/usr/bin/x`) is how an allowlisted name
    // is smuggled past a name check, so only bare names are accepted.
    if bin.contains('/') {
        return deny(format!(
            "`{bin}` is path-qualified; name the tool without a path"
        ));
    }
    let Some((_, subs, caps)) = READ_ONLY.iter().find(|(name, _, _)| name == bin) else {
        return deny(format!("`{bin}` is not on the read-only allowlist"));
    };
    if let Some(token) = argv
        .iter()
        .flat_map(|arg| arg.split(['=', ' ']))
        .find(|token| DENY_TOKENS.iter().any(|denied| token.contains(denied)))
    {
        return deny(format!(
            "`{token}` names a secret path or a write/skip flag"
        ));
    }
    if !subs.is_empty() {
        let Some(sub) = argv.get(1) else {
            return deny(format!(
                "`{bin}` needs an explicit read subcommand: {}",
                subs.join("|")
            ));
        };
        if !subs.contains(&sub.as_str()) {
            return deny(format!(
                "`{bin} {sub}` is not read-only; allowed: {}",
                subs.join("|")
            ));
        }
    }
    for arg in argv.iter().skip(1) {
        if arg.starts_with('-') && !option_allowed(bin, arg) {
            return deny(format!("option `{arg}` is not allowed for `{bin}`"));
        }
    }
    // Paths the command names must live inside the root. `..` is refused even
    // when it would resolve back inside: the check must be readable.
    for arg in argv.iter().skip(1) {
        if arg == ".." || arg.starts_with("../") || arg.contains("/../") {
            return deny(format!("`{arg}` escapes the root"));
        }
        let candidate = Path::new(arg);
        let path = root.join(candidate);
        if candidate.is_absolute() || path.exists() || path.is_symlink() {
            let Ok(resolved) = path.canonicalize() else {
                return deny(format!("`{arg}` cannot be resolved"));
            };
            if !resolved.starts_with(&root) {
                return deny(format!("`{arg}` is outside {}", root.display()));
            }
            if resolved
                .components()
                .any(|c| crate::terminal_sandbox::sensitive(&c.as_os_str().to_string_lossy()))
            {
                return deny("resolved operand names private state".into());
            }
        }
    }
    Decision {
        allowed: true,
        reason: format!(
            "`{bin}` admitted for explicitly authorized, confined workspace read/write execution"
        ),
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
    }
}

fn option_allowed(bin: &str, arg: &str) -> bool {
    match bin {
        "git" => {
            matches!(
                arg,
                "--short"
                    | "--oneline"
                    | "--stat"
                    | "--name-only"
                    | "--name-status"
                    | "--no-color"
                    | "--"
            ) || arg.strip_prefix('-').is_some_and(|n| {
                !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit())
            })
        }
        "cargo" => matches!(
            arg,
            "-q" | "--quiet"
                | "--lib"
                | "--tests"
                | "--workspace"
                | "--all-targets"
                | "--no-default-features"
                | "--offline"
                | "--locked"
        ),
        _ => arg == "--",
    }
}

/// The closed action set a proposer may choose from.
///
/// A proposal is an **id**, never an argv. English (or a model's JSON) selects
/// one of these rows; the argv is built here, so the only commands a proposer
/// can cause are commands an operator wrote down. An unknown id is a refusal,
/// which is why "push"/"deploy" cannot be proposed even by a model that emits
/// them confidently.
const ACTIONS: &[(&str, &[&str])] = &[
    ("status", &["git", "status", "--short"]),
    ("diff", &["git", "diff"]),
    ("log", &["git", "log", "--oneline", "-20"]),
    ("tests", &["cargo", "test", "-q"]),
    ("check", &["cargo", "check"]),
    ("files", &["ls"]),
    ("find", &["rg"]),
];

/// Action ids, for the refusal text and for tests.
pub fn action_ids() -> Vec<&'static str> {
    ACTIONS.iter().map(|(id, _)| *id).collect()
}

/// One resolved proposal: an allowlisted action plus at most one argument.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Proposal {
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arg: Option<String>,
}

impl Proposal {
    /// argv for this action. The argument is appended last and never treated
    /// as a flag: a `-`-prefixed argument is refused before this is called.
    pub fn argv(&self) -> Vec<String> {
        let Some((_, base)) = ACTIONS.iter().find(|(id, _)| *id == self.action) else {
            return Vec::new();
        };
        let mut argv: Vec<String> = base.iter().map(|s| (*s).to_string()).collect();
        if let Some(arg) = &self.arg {
            argv.push(arg.clone());
        }
        argv
    }
}

/// Parse a proposer's JSON reply. Strict, like the chat rewriter:
///
/// - the last non-empty line must be one JSON object;
/// - `action` must be exactly an id from [`ACTIONS`];
/// - `arg` (optional) must be a single line that does not start with `-`
///   (a flag smuggled through an argument is how an allowlist is bypassed).
///
/// Anything else is `None`. An unknown action is a refusal, never a best match.
pub fn parse_proposal(reply: &str) -> Option<Proposal> {
    let line = reply.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let action = object.get("action")?.as_str()?.trim().to_string();
    if !ACTIONS.iter().any(|(id, _)| *id == action) {
        return None;
    }
    let arg = match object.get("arg") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let raw = v.as_str()?.trim();
            if raw.is_empty() || raw.contains('\n') || raw.starts_with('-') {
                return None;
            }
            Some(raw.to_string())
        }
    };
    Some(Proposal { action, arg })
}

/// Map an English request onto an allowlisted action, or abstain.
///
/// A phrase table, not a model: it covers the requests this action set was
/// written for and refuses everything else. Every accepted phrase ends in one
/// of the ids above, so widening this table cannot widen what may run.
pub fn propose(utterance: &str) -> Option<Proposal> {
    let text = utterance
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(['?', '!', '.'])
        .trim()
        .to_string();
    if text.is_empty() {
        return None;
    }
    let has = |needle: &str| text.split_whitespace().any(|w| w == needle);
    // `find`/`search` carry the query; everything after the trigger is the arg.
    for trigger in ["find", "search", "grep", "rg"] {
        if let Some(rest) = text.strip_prefix(trigger).map(str::trim) {
            let rest = rest.trim_start_matches("for ").trim();
            if !rest.is_empty() && !rest.starts_with('-') {
                return Some(Proposal {
                    action: "find".into(),
                    arg: Some(rest.to_string()),
                });
            }
        }
    }
    if has("tests") || has("test") {
        return Some(Proposal {
            action: "tests".into(),
            arg: None,
        });
    }
    if has("typecheck") || text.contains("cargo check") || has("check") {
        return Some(Proposal {
            action: "check".into(),
            arg: None,
        });
    }
    if has("diff") || text.contains("what changed") || text.contains("changes") {
        return Some(Proposal {
            action: "diff".into(),
            arg: None,
        });
    }
    if has("status") {
        return Some(Proposal {
            action: "status".into(),
            arg: None,
        });
    }
    if has("log") || text.contains("recent commits") || text.contains("commit history") {
        return Some(Proposal {
            action: "log".into(),
            arg: None,
        });
    }
    if has("ls") || has("files") || text.contains("list files") {
        return Some(Proposal {
            action: "files".into(),
            arg: None,
        });
    }
    None
}

/// Resolve a proposal from text: a JSON object if it parses as one, else the
/// English phrase table. One entrance, two dialects, one closed action set.
pub fn resolve(text: &str) -> Option<Proposal> {
    parse_proposal(text).or_else(|| propose(text))
}

/// One executed (or planned) action.
#[derive(Debug, Serialize)]
pub struct Execution {
    pub decision: Decision,
    pub plan: Option<RoutePlan>,
    pub outcome: Option<ExecOutcome>,
    pub receipt: Option<physis_kernel::ActionReceipt>,
}

/// Gate, then (unless `dry_run`) plan, run in `root`, and record the world
/// receipt. A refusal returns without spawning anything — that is a result,
/// not an error, because the loop needs to read why.
pub fn run(
    root: &Path,
    argv: &[String],
    timeout_secs: u64,
    dry_run: bool,
) -> anyhow::Result<Execution> {
    let decision = decide(argv, root);
    if !decision.allowed {
        return Ok(Execution {
            decision,
            plan: None,
            outcome: None,
            receipt: None,
        });
    }
    let request = ExecRequest {
        intent: format!("terminal:{}", argv[0]),
        caps: decision.caps.clone(),
        target: None,
        command: argv.to_vec(),
        incoming_mode: physis_exec::IncomingMode::Off,
        incoming_ports: Vec::new(),
        session_key: None,
        available: vec!["local".to_string()],
    };
    let mut plan = physis_exec::plan(&request)?;
    plan.will_execute = !dry_run;
    if dry_run {
        return Ok(Execution {
            decision,
            plan: Some(plan),
            outcome: None,
            receipt: None,
        });
    }
    let sandbox = crate::terminal_sandbox::argv(root, argv)?;
    let mut outcome = physis_exec::mirrord::run_bounded_in(
        root,
        &sandbox,
        std::time::Duration::from_secs(timeout_secs.clamp(1, 300)),
    )?;
    outcome.argv = argv.to_vec();
    if outcome.stdout_truncated {
        outcome.stdout = "[truncated output withheld before redaction]".into();
    }
    if outcome.stderr_truncated {
        outcome.stderr = "[truncated output withheld before redaction]".into();
    }
    for text in [&mut outcome.stdout, &mut outcome.stderr] {
        let mut obs =
            physis_kernel::Observation::new("terminal", "output").with_body(std::mem::take(text));
        physis_store::redact::scrub(&mut obs);
        *text = obs.body;
    }
    let report = RunReport {
        outcome: outcome.clone(),
        config_path: None,
        executor: "local".to_string(),
        // The sandbox owns this execution; wrapping it in the tracer is a
        // follow-up (docs/plans/2026-11-14-exec-file-lineage.md, out of scope).
        file_trace: physis_exec::trace::FileTrace::unrecorded("off"),
    };
    crate::terminal_sandbox::trusted_store(root)?;
    let receipt = physis_exec::world::record_action_receipt_checked(
        root,
        &plan,
        &report,
        physis_kernel::ActorId("cli:physis-terminal".into()),
    )
    .map_err(|error| {
        anyhow::anyhow!("command ran and workspace may have changed, but receipt failed: {error}")
    })?;
    Ok(Execution {
        decision,
        plan: Some(plan),
        outcome: Some(outcome),
        receipt: Some(receipt),
    })
}

/// Gate, plan and run a proposed action.
///
/// The proposal is resolved first (JSON or English), then turned into argv by
/// the table, then handed to [`run`]: there is no path from text to a process
/// that does not pass through the same gate as an explicit argv.
pub fn run_proposal(
    root: &Path,
    text: &str,
    timeout_secs: u64,
    dry_run: bool,
) -> anyhow::Result<Option<(Proposal, Execution)>> {
    let Some(proposal) = resolve(text) else {
        return Ok(None);
    };
    let exec = run(root, &proposal.argv(), timeout_secs, dry_run)?;
    Ok(Some((proposal, exec)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn truncated_terminal_output_cannot_persist_a_credential_fragment() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("output.txt"),
            format!("{}sk-{}", "x".repeat(8176), "a".repeat(40)),
        )
        .unwrap();
        let result = run(root.path(), &argv(&["cat", "output.txt"]), 5, false).unwrap();
        let outcome = result.outcome.unwrap();
        assert!(outcome.stdout_truncated);
        assert!(
            !outcome.stdout.contains("sk-"),
            "captured credential fragment escaped redaction"
        );
        assert!(outcome.stdout.contains("withheld"));
    }

    #[test]
    fn execution_hooks_and_output_options_are_refused() {
        for cmd in [
            vec!["rg", "--pre=./helper", "needle", "README.md"],
            vec!["rg", "--hidden", "--no-ignore", "."],
            vec!["git", "diff", "--output=README.md", "HEAD~1", "HEAD"],
            vec!["git", "show", "--ext-diff"],
            vec![
                "cargo",
                "check",
                "--config",
                "build.rustc-wrapper='./helper'",
            ],
        ] {
            assert!(!decide(&argv(&cmd), &root()).allowed, "{cmd:?}");
        }
    }

    #[test]
    fn relative_paths_resolve_inside_root_and_settings_stay_private() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("config"), "fake-private").unwrap();
        std::fs::create_dir_all(workspace.path().join(".physis-next")).unwrap();
        std::fs::write(workspace.path().join(".physis-next/settings.json"), "{}").unwrap();
        assert!(
            !decide(
                &argv(&["cat", ".physis-next/settings.json"]),
                workspace.path()
            )
            .allowed
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), workspace.path().join("outside-link"))
                .unwrap();
            assert!(!decide(&argv(&["cat", "outside-link/config"]), workspace.path()).allowed);
        }
    }

    fn root() -> std::path::PathBuf {
        std::fs::canonicalize(".").unwrap()
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn unlisted_binaries_are_refused() {
        let d = decide(&argv(&["rm", "-rf", "/"]), &root());
        assert!(!d.allowed, "{d:?}");
        assert!(d.reason.contains("not on the read-only allowlist"), "{d:?}");
        // A path-qualified form of an allowed binary is refused too.
        let d = decide(&argv(&["./cat", "README.md"]), &root());
        assert!(!d.allowed, "{d:?}");
    }

    #[test]
    fn mutating_subcommands_of_allowed_binaries_are_refused() {
        for cmd in [
            vec!["git", "push"],
            vec!["git", "reset", "--hard", "HEAD"],
            vec!["git", "commit", "-m", "x"],
            vec!["cargo", "publish"],
        ] {
            let d = decide(&argv(&cmd), &root());
            assert!(!d.allowed, "{cmd:?} must be refused");
        }
        // Named as a value flag, not just as a subcommand.
        let d = decide(&argv(&["git", "diff", "--no-verify"]), &root());
        assert!(!d.allowed, "{d:?}");
    }

    #[test]
    fn read_only_commands_pass_with_their_capabilities() {
        let d = decide(&argv(&["git", "status"]), &root());
        assert!(d.allowed, "{d:?}");
        assert!(d.caps.contains(&"process.local".to_string()), "{d:?}");
        let d = decide(&argv(&["cargo", "test"]), &root());
        assert!(d.allowed, "{d:?}");
        let d = decide(&argv(&["rg", "fn main"]), &root());
        assert!(d.allowed, "{d:?}");
    }

    #[test]
    fn secret_paths_and_escapes_are_refused() {
        for cmd in [
            vec!["cat", "~/Praxis/praxis_webapp/.env"],
            vec!["cat", "id_rsa"],
            vec!["git", "diff", "../../etc/passwd"],
        ] {
            let d = decide(&argv(&cmd), &root());
            assert!(!d.allowed, "{cmd:?} must be refused");
        }
    }

    #[test]
    fn english_selects_a_listed_action_or_abstains() {
        for (text, want) in [
            ("run the tests", "tests"),
            ("cargo check", "check"),
            ("git status", "status"),
            ("what changed", "diff"),
            ("show recent commits", "log"),
            ("list files", "files"),
        ] {
            let p = propose(text).unwrap_or_else(|| panic!("{text:?} must resolve"));
            assert_eq!(p.action, want, "{text:?}");
            assert!(p.arg.is_none(), "{text:?}");
        }
        let find = propose("find save_primitive_edit").unwrap();
        assert_eq!(find.action, "find");
        assert_eq!(find.arg.as_deref(), Some("save_primitive_edit"));
        for text in ["tell me a joke", "deploy to production", "remove the build"] {
            assert!(propose(text).is_none(), "{text:?} must abstain");
        }
    }

    #[test]
    fn a_json_proposal_is_only_a_listed_action_and_never_a_flag() {
        let p = parse_proposal(r#"{"action":"tests"}"#).unwrap();
        assert_eq!(p.argv(), vec!["cargo", "test", "-q"]);
        let p = parse_proposal(r#"{"action":"find","arg":"redact"}"#).unwrap();
        assert_eq!(p.argv(), vec!["rg", "redact"]);
        for bad in [
            r#"{"action":"push"}"#,
            r#"{"action":"run","arg":"rm -rf /"}"#,
            r#"{"action":"diff","arg":"--no-index"}"#,
            "{\"action\":\"tests\"} and then push",
            "run the tests",
        ] {
            assert!(parse_proposal(bad).is_none(), "{bad:?} must abstain");
        }
    }

    #[test]
    fn every_action_in_the_table_is_allowed_by_the_gate() {
        // The table and the gate are two lists of the same fact. If they drift,
        // a proposer can name an action the gate refuses (confusing) or, worse,
        // the table grows a mutating entry nobody re-checked. This binds them.
        let root = root();
        for id in action_ids() {
            for arg in [None, Some("README.md")] {
                let proposal = Proposal {
                    action: id.to_string(),
                    arg: arg.map(str::to_string),
                };
                let decision = decide(&proposal.argv(), &root);
                assert!(
                    decision.allowed,
                    "`{id}` with {arg:?} must pass the gate: {decision:?}"
                );
            }
        }
        // A write verb in the read-only table is a design error, not a policy
        // question: writes belong to `physis act`.
        for forbidden in ["do", "write", "delete", "move", "copy", "push", "commit"] {
            assert!(
                !action_ids().contains(&forbidden),
                "`{forbidden}` must not be a terminal action"
            );
        }
    }

    #[test]
    fn a_proposed_action_passes_the_same_gate_as_an_explicit_argv() {
        let root = root();
        let (proposal, exec) = run_proposal(&root, "run the tests", 5, true)
            .unwrap()
            .expect("proposal resolves");
        assert_eq!(proposal.action, "tests");
        assert!(exec.decision.allowed, "{exec:?}");
        assert!(exec.outcome.is_none(), "dry run must not spawn");
        assert_eq!(
            exec.plan.as_ref().and_then(|p| p.executor.clone()),
            Some("local".to_string())
        );
        assert!(run_proposal(&root, "tell me a joke", 5, true)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_refusal_from_run_spawns_nothing() {
        let exec = run(&root(), &argv(&["git", "push"]), 5, false).unwrap();
        assert!(!exec.decision.allowed);
        assert!(exec.plan.is_none() && exec.outcome.is_none() && exec.receipt.is_none());
    }

    #[test]
    fn a_dry_run_plans_on_the_local_executor_without_spawning() {
        let exec = run(&root(), &argv(&["git", "status"]), 5, true).unwrap();
        assert!(exec.decision.allowed);
        let plan = exec.plan.expect("plan");
        assert_eq!(plan.executor.as_deref(), Some("local"));
        assert!(exec.outcome.is_none(), "dry run must not spawn");
    }
}
