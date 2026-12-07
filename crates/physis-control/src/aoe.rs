//! Read-only adapter for Agent of Empires' `aoe list --json`.
//!
//! Surface, not source: AoE is a single application crate on ratatui 0.30, so
//! its session layer is not importable and its widgets are a port. The stable
//! integration is its JSON surface. Pinned upstream commit and the full
//! steal/refuse table: `docs/recon/2026-11-20-prior-art-what-to-steal.md`.
//!
//! `aoe list --json --all` emits a JSON array of session rows. A missing
//! binary, a non-zero exit and unparseable output are three different states
//! and stay apart; none of them is "an empty fleet".

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct AoeSession {
    pub id: String,
    pub title: String,
    pub tool: String,
    pub state: String,
    pub profile: String,
    pub group: String,
    /// The session's working directory. For a managed-worktree session this is
    /// the primary worktree path, so it is the object to follow.
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct AoeView {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub sessions: Vec<AoeSession>,
}

/// Only the fields Physis reads. Unknown fields are ignored, so an upstream
/// addition does not break the adapter.
#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    group: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    worktree: Option<Worktree>,
    #[serde(default)]
    parent_session_id: Option<String>,
}

#[derive(Deserialize)]
struct Worktree {
    #[serde(default)]
    branch: String,
    #[serde(default)]
    main_repo_path: String,
    #[serde(default)]
    managed_by_aoe: bool,
}

/// Every external call is bounded: a hung daemon probe must not hang the
/// console. No shell is involved; the binary name is still the caller's.
const AOE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

fn spawn_bounded(bin: &Path, args: &[&str]) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let mut cmd = Command::new(bin);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    match cmd.spawn() {
        Ok(child) => Ok(child),
        // A missing binary is a permanent state; do not retry it.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(e),
        // One bounded retry for transient spawn pressure (fork/EAGAIN under
        // parallel test load). A persistent failure still surfaces on the
        // second attempt.
        Err(_e) => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            cmd.spawn()
        }
    }
}

fn run_bounded(
    bin: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    let mut child = spawn_bounded(bin, args)?;
    let started = std::time::Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output();
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            // Reap the direct child; do not wait on its pipes. A grandchild can
            // hold stdout open, and `wait_with_output` would then block past the
            // bound — the exact thing the bound exists to prevent.
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("aoe did not answer within {timeout:?}"),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Run one AoE JSON command. `Err` carries `(installed, reason)` so the caller
/// keeps "binary missing" apart from "binary ran and failed".
fn read_rows<T: serde::de::DeserializeOwned>(
    bin: &Path,
    args: &[&str],
) -> Result<Vec<T>, (bool, String)> {
    let output = match run_bounded(bin, args, AOE_TIMEOUT) {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err((false, format!("aoe not on PATH ({e})")));
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return Err((true, e.to_string()));
        }
        Err(e) => return Err((false, format!("aoe launch failed: {e}"))),
    };
    if !output.status.success() {
        let code = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut tail: Vec<&str> = stderr.lines().rev().take(3).collect();
        tail.reverse();
        return Err((true, format!("aoe exited {code}: {}", tail.join(" / "))));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    match serde_json::from_str::<Vec<T>>(&text) {
        Ok(rows) => Ok(rows),
        Err(e) => Err((true, format!("unparseable aoe output: {e}"))),
    }
}

/// Run `aoe list --json --all` and map the rows. Read-only; never starts,
/// stops or sends to a session.
pub fn read_aoe_sessions(bin: &Path) -> AoeView {
    match read_rows::<Row>(bin, &["list", "--json", "--all"]) {
        Ok(rows) => AoeView {
            installed: true,
            error: None,
            sessions: rows
                .into_iter()
                .map(|row| {
                    let (branch, worktree) = match row.worktree {
                        Some(w) if w.managed_by_aoe => (
                            Some(w.branch).filter(|b| !b.is_empty()),
                            Some(w.main_repo_path).filter(|p| !p.is_empty()),
                        ),
                        _ => (None, None),
                    };
                    AoeSession {
                        id: row.id,
                        title: row.title,
                        tool: row.tool,
                        state: row.state,
                        profile: row.profile,
                        group: row.group,
                        path: row.path,
                        branch,
                        worktree,
                        parent_session_id: row.parent_session_id,
                    }
                })
                .collect(),
        },
        Err((installed, error)) => AoeView {
            installed,
            error: Some(error),
            sessions: Vec::new(),
        },
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AoeProcess {
    pub session: String,
    pub substrate: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_secs: Option<u64>,
    pub agent: String,
}

#[derive(Debug, Default, Serialize)]
pub struct AoePsView {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub processes: Vec<AoeProcess>,
}

#[derive(Deserialize)]
struct PsRow {
    #[serde(default)]
    session: String,
    #[serde(default)]
    substrate: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    age_secs: Option<u64>,
    #[serde(default)]
    agent: String,
}

/// Run `aoe ps --json`: live session processes. Same honest-state rules as
/// `read_aoe_sessions`.
pub fn read_aoe_processes(bin: &Path) -> AoePsView {
    match read_rows::<PsRow>(bin, &["ps", "--json"]) {
        Ok(rows) => AoePsView {
            installed: true,
            error: None,
            processes: rows
                .into_iter()
                .map(|row| AoeProcess {
                    session: row.session,
                    substrate: row.substrate,
                    state: row.state,
                    pid: row.pid,
                    age_secs: row.age_secs,
                    agent: row.agent,
                })
                .collect(),
        },
        Err((installed, error)) => AoePsView {
            installed,
            error: Some(error),
            processes: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        // Write then rename: exec'ing a file another test thread still holds
        // open returns ETXTBSY, which made these tests flaky under the harness.
        let path = dir.join("aoe");
        let staging = dir.join("aoe.staging");
        let mut f = std::fs::File::create(&staging).expect("create script");
        f.write_all(body.as_bytes()).expect("write script");
        drop(f);
        let mut perms = std::fs::metadata(&staging).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&staging, perms).expect("chmod");
        std::fs::rename(&staging, &path).expect("rename");
        path
    }

    #[test]
    fn maps_sessions_and_managed_worktrees() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = script(
            dir.path(),
            "#!/bin/sh\ncat <<'EOF'\n[{\"id\":\"s1\",\"title\":\"Worker\",\"tool\":\"hermes\",\"state\":\"Running\",\"profile\":\"default\",\"group\":\"g\",\"path\":\"/repo/wt\",\"worktree\":{\"branch\":\"feat/x\",\"main_repo_path\":\"/repo\",\"managed_by_aoe\":true},\"parent_session_id\":null}]\nEOF\n",
        );
        let view = read_aoe_sessions(&bin);
        assert!(view.installed);
        assert!(view.error.is_none());
        assert_eq!(view.sessions.len(), 1);
        let s = &view.sessions[0];
        assert_eq!(s.tool, "hermes");
        assert_eq!(s.state, "Running");
        assert_eq!(s.path, "/repo/wt");
        assert_eq!(s.branch.as_deref(), Some("feat/x"));
        assert_eq!(s.worktree.as_deref(), Some("/repo"));
    }

    #[test]
    fn missing_binary_is_not_an_empty_fleet() {
        let view = read_aoe_sessions(Path::new("/nonexistent/aoe-xyz"));
        assert!(!view.installed);
        assert!(view.error.as_deref().unwrap_or("").contains("not on PATH"));
        assert!(view.sessions.is_empty());
    }

    #[test]
    fn a_missing_binary_is_reported_without_retrying() {
        let err = run_bounded(Path::new("/nonexistent/aoe-xyz"), &["list"], AOE_TIMEOUT)
            .expect_err("a missing binary must error");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn non_zero_exit_is_reported_not_swallowed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = script(dir.path(), "#!/bin/sh\necho boom >&2\nexit 3\n");
        let view = read_aoe_sessions(&bin);
        assert!(view.installed);
        assert!(view.error.as_deref().unwrap_or("").contains('3'));
        assert!(view.sessions.is_empty());
    }

    #[test]
    fn unparseable_output_names_the_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = script(dir.path(), "#!/bin/sh\necho not-json\n");
        let view = read_aoe_sessions(&bin);
        assert!(view.installed);
        assert!(view.error.as_deref().unwrap_or("").contains("unparseable"));
        assert!(view.sessions.is_empty());
    }

    #[test]
    fn maps_process_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = script(
            dir.path(),
            "#!/bin/sh\ncat <<'EOF'\n[{\"session\":\"s1\",\"substrate\":\"tmux\",\"state\":\"Running\",\"pid\":42,\"age_secs\":7,\"agent\":\"hermes\"}]\nEOF\n",
        );
        let view = read_aoe_processes(&bin);
        assert!(view.installed);
        assert_eq!(view.processes.len(), 1);
        assert_eq!(view.processes[0].pid, Some(42));
        assert_eq!(view.processes[0].substrate, "tmux");
        assert_eq!(view.processes[0].agent, "hermes");
    }

    #[test]
    fn a_hung_command_is_killed_at_the_bound() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = script(dir.path(), "#!/bin/sh\nsleep 5\n");
        let started = std::time::Instant::now();
        let err = run_bounded(&bin, &["list"], std::time::Duration::from_millis(100))
            .expect_err("must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }
}
