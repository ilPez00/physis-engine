//! `physis session` — durable, evidence-backed agent sessions.
//!
//! Every verb appends one event to the canonical observation log; `show`
//! folds the stream back into a record. Nothing here decides whether work is
//! correct: a receipt carries the command and the captured output digest, and
//! `finish` refuses a session with no PASS receipt, a non-PASS review, or a
//! standing FAIL.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use physis_agent::session::{
    append_event, finish_session, list_sessions, load_session, output_digest, start_session,
    SessionEvent, Verdict,
};
use physis_config::env::Env;
use physis_runtime::StorePaths;

#[derive(Subcommand)]
pub enum SessionCmd {
    /// Open a session: goal, actor, and the world revision it starts from.
    Start {
        goal: String,
        #[arg(long)]
        actor: String,
        /// Default: `session-<unix-ms>`.
        #[arg(long)]
        id: Option<String>,
        /// Canonical id of the context packet the session opens with.
        #[arg(long)]
        context_packet: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Add one bounded card (a gate is required).
    Card {
        id: String,
        card: String,
        title: String,
        #[arg(long)]
        gate: String,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record the worker and worktree a card runs in.
    Worker {
        id: String,
        worker: String,
        #[arg(long)]
        adapter: String,
        #[arg(long)]
        worktree: String,
        /// The field id must not be `branch`: clap shares arg ids with the
        /// global `--branch`, which would scope the store instead.
        #[arg(long = "git-branch")]
        git_branch: String,
        /// Process id of the running harness, for reattachment.
        #[arg(long)]
        pid: Option<u32>,
        /// Host the harness runs on; defaults to this host.
        #[arg(long)]
        host: Option<String>,
        /// Session id the harness itself reports (`opencode -s`, Hermes, …).
        #[arg(long = "native-session")]
        native_session: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record an action the session took.
    Action {
        id: String,
        #[arg(long)]
        tool: String,
        #[arg(long)]
        summary: String,
        /// Observation the action left behind.
        #[arg(long)]
        observation_seq: Option<u64>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record a card's verdict and the command that produced it.
    ///
    /// A PASS receipt requires `--output`: the gate's captured output is
    /// hashed and a bounded excerpt is kept, so the verdict is reproducible.
    Receipt {
        id: String,
        #[arg(long)]
        card: String,
        /// PASS | FAIL | UNVERIFIABLE
        #[arg(long)]
        verdict: String,
        #[arg(long)]
        command: String,
        /// File holding the command's captured output.
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record the independent verifier's verdict.
    Review {
        id: String,
        /// PASS | FAIL | UNVERIFIABLE
        #[arg(long)]
        verdict: String,
        #[arg(long)]
        by: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Finish a clean session and compute its world delta from the log.
    Finish {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Fold and print one session.
    Show {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// List sessions, newest first.
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Open a session and bind it to a live harness run (`opencode` only).
    ///
    /// Starts the session, launches the harness with `PHYSIS_SESSION_ID` set,
    /// records the harness pid, host and native session id, and streams its
    /// JSON events into the ledger. Use `session attach` to inspect and
    /// `session continue` to resume the same native conversation.
    Launch {
        #[arg(long)]
        adapter: String,
        #[arg(long)]
        task: String,
        #[arg(long)]
        id: Option<String>,
        /// Directory the harness works in. Default: `--path`.
        #[arg(long)]
        worktree: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Continue the last native OpenCode session recorded in a Physis session.
    ///
    /// The Physis session remains authoritative; this starts a fresh CLI
    /// process and resumes the native conversation using the recorded handle.
    Continue {
        id: String,
        #[arg(long)]
        task: String,
        /// Allow continuation even when the worktree revision moved since the last checkpoint.
        #[arg(long)]
        allow_moved: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Print how to resume a bound harness session (and whether its pid lives).
    Attach {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record a resume point Physis owns, independent of the harness.
    ///
    /// `session attach` needs the harness to still know its own session id; a
    /// checkpoint is what this record can always answer on its own — worktree,
    /// branch, world revision, tool calls so far. `session resume` reads the
    /// last one, so reattachment survives the harness forgetting.
    Checkpoint {
        id: String,
        /// What is in flight, or what to do next.
        #[arg(long, default_value = "")]
        note: String,
        /// Worktree the session holds. Default: the session's recorded root.
        #[arg(long)]
        worktree: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Print where a session resumes from: the last checkpoint, and whether its
    /// worktree still holds the world revision it recorded.
    Resume {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

/// This host's name, recorded on a worker so a session is not assumed local.
fn hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| physis_config::env::Env::get(&physis_config::env::SystemEnv, "HOSTNAME"))
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Returns whether a recorded worker is alive on this host. None means the
/// host or process state cannot be checked here; it is not treated as stopped.
fn worker_alive_here(worker: &physis_agent::session::Worker) -> Option<bool> {
    let local_host = hostname()?;
    if worker.host.as_deref() != Some(local_host.as_str()) {
        return None;
    }
    let pid = worker.pid?;
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Some(false),
            Some(libc::EPERM) => Some(true),
            _ => None,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

fn parse_verdict(s: &str) -> Result<Verdict> {
    match s.trim().to_ascii_uppercase().as_str() {
        "PASS" => Ok(Verdict::Pass),
        "FAIL" => Ok(Verdict::Fail),
        "UNVERIFIABLE" => Ok(Verdict::Unverifiable),
        other => bail!("verdict must be PASS, FAIL or UNVERIFIABLE; got `{other}`"),
    }
}

fn store(path: &std::path::Path, env: &dyn Env) -> StorePaths {
    StorePaths::for_tree_with(path, env)
}

/// Process-level exclusion for operations that own a native runtime session.
/// Unix advisory locks are released by the kernel on process exit, including
/// a crash; the lock file itself is just a stable inode under the existing
/// Physis store, not another state store.
#[cfg(unix)]
struct SessionLock {
    _file: std::fs::File,
}

#[cfg(not(unix))]
struct SessionLock {
    _file: std::fs::File,
    path: PathBuf,
}

impl SessionLock {
    fn acquire(paths: &StorePaths, id: &str) -> Result<Self> {
        let lock_dir = paths.root.join("locks");
        std::fs::create_dir_all(&lock_dir)?;
        let key = physis_kernel::stable_id(&["agent-session-lock", id]);
        let lock_path = lock_dir.join(format!("{key}.lock"));

        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::OpenOptionsExt;

            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                // The file is a lock inode, not a record: its bytes are never
                // read, so truncating it would only be a second syscall.
                .truncate(false)
                .mode(0o600)
                .open(&lock_path)?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::WouldBlock {
                    bail!("session `{id}` already has an active native worker or finish operation");
                }
                return Err(error.into());
            }
            Ok(Self { _file: file })
        }

        #[cfg(not(unix))]
        {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
                .with_context(|| {
                    format!(
                        "session `{id}` already has an active operation or a stale lock at {}",
                        lock_path.display()
                    )
                })?;
            Ok(Self {
                _file: file,
                path: lock_path,
            })
        }
    }
}

#[cfg(not(unix))]
impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What a launch can show the session owns: rows the run's own writer stamped,
/// and rows the launcher cited because they fall inside the worktree it held.
///
/// Two numbers rather than one, because they are different evidence. A stamped
/// row says the producer knew which session it wrote for. A cited row says only
/// that the launcher held this tree for this window. Adding them silently into
/// one figure would let the weaker kind pass for the stronger.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Claim {
    pub stamped: u64,
    pub cited: u64,
}

impl Claim {
    pub fn total(&self) -> u64 {
        self.stamped + self.cited
    }
}

fn cite_run_observations(
    paths: &StorePaths,
    id: &str,
    root: &std::path::Path,
    start_seq: u64,
) -> Result<Claim> {
    let (all, _) = physis_store::load_observations(&paths.observations());
    let scope = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut claim = Claim::default();
    for obs in &all {
        if obs.seq <= start_seq || obs.source.0 == "agent-session" {
            continue;
        }
        match obs.get("physis_session_id") {
            // Already attributed by the writer's own stamp: nothing to add, but
            // counted — this is the strongest evidence available.
            Some(stamp) if stamp == id => {
                claim.stamped += 1;
                continue;
            }
            // Stamped for somebody else. Two sessions may share a worktree, and
            // the other one's work is not this one's to claim.
            Some(_) => continue,
            None => {}
        }
        let Some(rel) = obs.subject.strip_prefix("file:").or_else(|| {
            obs.subject
                .strip_prefix("doc:")
                .map(|rest| rest.split("::").next().unwrap_or(rest))
        }) else {
            continue;
        };
        if inside_tree(&scope, rel) != Some(true) {
            continue;
        }
        append_event(
            paths,
            id,
            SessionEvent::Action {
                tool: "launch.scan".into(),
                summary: format!("#{} {}", obs.seq, obs.subject),
                observation_seq: Some(obs.seq),
                call_id: None,
            },
        )?;
        claim.cited += 1;
    }
    Ok(claim)
}

/// Whether a world-relative subject names a path inside `scope`. `None` when the
/// subject is not a path at all (git rows, adapter rows, summaries).
///
/// A path that does not exist yet is still judged lexically, so `..` cannot pass
/// a prefix test by being unresolved: `tree/../outside.rs` is outside `tree`
/// even though the string starts with it.
fn inside_tree(scope: &std::path::Path, rel: &str) -> Option<bool> {
    if rel.is_empty() || rel.starts_with("http") {
        return None;
    }
    let joined = scope.join(rel);
    let candidate = std::fs::canonicalize(&joined).unwrap_or_else(|_| normalize(&joined));
    Some(candidate.starts_with(scope))
}

/// Lexical normalization: drop `.`, resolve `..` against the previous component.
fn normalize(path: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn cmd_session(cmd: SessionCmd, json: bool, env: &dyn Env) -> Result<()> {
    match cmd {
        SessionCmd::Start {
            goal,
            actor,
            id,
            context_packet,
            path,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the world at {} has no revision; observe it before opening a session",
                        path.display()
                    )
                })?;
            let id = id.unwrap_or_else(|| {
                format!(
                    "session-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                )
            });
            let root = std::fs::canonicalize(&path)
                .unwrap_or(path.clone())
                .display()
                .to_string();
            let record = start_session(
                &store(&path, env),
                &id,
                &goal,
                &actor,
                &root,
                &revision,
                context_packet.as_deref(),
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&record)?);
            } else {
                println!(
                    "session {} started\n  goal: {}\n  base revision: {}\n  start seq: {}",
                    record.id, record.goal, record.base_revision, record.start_seq
                );
            }
        }
        SessionCmd::Card {
            id,
            card,
            title,
            gate,
            files,
            path,
        } => {
            let record = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Card {
                    id: card,
                    title,
                    gate,
                    files,
                },
            )?;
            print_event(json, &record, "card")?;
        }
        SessionCmd::Worker {
            id,
            worker,
            adapter,
            worktree,
            git_branch,
            pid,
            host,
            native_session,
            path,
        } => {
            let record = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Worker {
                    id: worker,
                    adapter,
                    worktree,
                    branch: git_branch,
                    pid,
                    host: host.or_else(hostname),
                    native_session,
                },
            )?;
            print_event(json, &record, "worker")?;
        }
        SessionCmd::Action {
            id,
            tool,
            summary,
            observation_seq,
            path,
        } => {
            let record = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Action {
                    tool,
                    summary,
                    observation_seq,
                    call_id: None,
                },
            )?;
            print_event(json, &record, "action")?;
        }
        SessionCmd::Receipt {
            id,
            card,
            verdict,
            command,
            output,
            path,
        } => {
            let verdict = parse_verdict(&verdict)?;
            let captured = match &output {
                Some(p) => std::fs::read(p)
                    .with_context(|| format!("cannot read captured output {}", p.display()))?,
                None => Vec::new(),
            };
            if verdict == Verdict::Pass && captured.is_empty() {
                bail!("a PASS receipt needs --output: the captured gate output is the evidence");
            }
            let excerpt: String = String::from_utf8_lossy(&captured)
                .chars()
                .take(2000)
                .collect();
            let record = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Receipt {
                    card,
                    verdict,
                    command,
                    output_sha256: output_digest(&captured),
                    output_excerpt: excerpt,
                },
            )?;
            print_event(json, &record, verdict.as_str())?;
        }
        SessionCmd::Review {
            id,
            verdict,
            by,
            note,
            path,
        } => {
            let record = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Review {
                    verdict: parse_verdict(&verdict)?,
                    by,
                    note,
                },
            )?;
            print_event(json, &record, "review")?;
        }
        SessionCmd::Finish { id, path } => {
            let paths = store(&path, env);
            let _session_lock = SessionLock::acquire(&paths, &id)?;
            if let Some(worker) = load_session(&paths, &id)?
                .and_then(|record| record.workers.into_iter().rev().find(|w| w.pid.is_some()))
            {
                match worker_alive_here(&worker) {
                    Some(true) => bail!(
                        "session `{id}` still has a live native worker (pid {}); stop it before finishing",
                        worker.pid.unwrap_or_default()
                    ),
                    Some(false) => {}
                    None => bail!(
                        "cannot verify that session `{id}`'s previous worker stopped (host {}, pid {:?}); refusing to finish",
                        worker.host.as_deref().unwrap_or("unknown"),
                        worker.pid
                    ),
                }
            }
            let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| anyhow::anyhow!("the world has no revision to record"))?;
            let record = finish_session(&store(&path, env), &id, &revision)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&record)?);
            } else {
                let fin = record
                    .finished
                    .as_ref()
                    .expect("finish_session returns a finished record");
                println!(
                    "session {} finished\n  revision: {}\n  cards: {} · receipts: {}\n  world delta: {} attributed observation(s) · {} unattributed during the session\n  subjects:{}{}",
                    record.id,
                    fin.revision,
                    record.cards.len(),
                    record.receipts.len(),
                    fin.observations,
                    fin.unattributed,
                    if fin.subjects.is_empty() { " none".into() } else { format!("\n    {}", fin.subjects.join("\n    ")) },
                    if fin.observations as usize > fin.subjects.len() {
                        format!("\n  (subjects capped at {})", fin.subjects.len())
                    } else {
                        String::new()
                    }
                );
            }
        }
        SessionCmd::Show { id, path } => {
            let record = load_session(&store(&path, env), &id)?
                .ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&record)?);
            } else {
                println!(
                    "session {}\n  goal: {}\n  actor: {}\n  base revision: {}\n  cards: {} · workers: {} · actions: {} · receipts: {}\n  review: {}",
                    record.id,
                    record.goal,
                    record.actor,
                    record.base_revision,
                    record.cards.len(),
                    record.workers.len(),
                    record.actions.len(),
                    record.receipts.len(),
                    record
                        .review
                        .as_ref()
                        .map(|r| format!("{} by {}", r.verdict.as_str(), r.by))
                        .unwrap_or_else(|| "none".into())
                );
                for w in &record.workers {
                    let bound = match (&w.host, w.pid, &w.native_session) {
                        (host, pid, native)
                            if host.is_some() || pid.is_some() || native.is_some() =>
                        {
                            format!(
                                " [{} pid {} native {}]",
                                host.as_deref().unwrap_or("?"),
                                pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
                                native.as_deref().unwrap_or("?")
                            )
                        }
                        _ => String::new(),
                    };
                    println!(
                        "  worker {} · {} · {}{}",
                        w.id, w.adapter, w.worktree, bound
                    );
                }
                // Every action, not a count: the record exists so a reader can
                // see what the agent actually did. A citation is marked so the
                // two kinds — harness calls and attributed observations — cannot
                // be mistaken for each other.
                for a in &record.actions {
                    match a.observation_seq {
                        Some(seq) => println!("  action #{} cites #{seq} — {}", a.seq, a.tool),
                        None => println!(
                            "  action #{} {}{} — {}",
                            a.seq,
                            a.tool,
                            a.call_id
                                .as_deref()
                                .map(|c| format!(" ({c})"))
                                .unwrap_or_default(),
                            a.summary
                        ),
                    }
                }
                for cp in &record.checkpoints {
                    println!(
                        "  checkpoint #{} · revision {} · {} action(s) · {} · {}{}",
                        cp.seq,
                        cp.revision,
                        cp.actions,
                        cp.worktree,
                        cp.branch,
                        if cp.note.is_empty() {
                            String::new()
                        } else {
                            format!(" — {}", cp.note)
                        }
                    );
                }
                for r in &record.receipts {
                    println!(
                        "  receipt #{} card {} {} — {}",
                        r.seq,
                        r.card,
                        r.verdict.as_str(),
                        r.command
                    );
                }
                match &record.finished {
                    Some(f) => println!(
                        "  finished: revision {} · {} attributed observation(s) · \
                         {} unattributed during the session · {} subject(s) sampled\n  cited seqs: {:?}",
                        f.revision,
                        f.observations,
                        f.unattributed,
                        f.subjects.len(),
                        f.cited
                    ),
                    None => println!("  finished: no"),
                }
            }
        }
        SessionCmd::Launch {
            adapter,
            task,
            id,
            worktree,
            path,
        } => {
            if adapter != "opencode" {
                bail!(
                    "`session launch` supports `opencode`: it is the only adapter with a \
                     demonstrated create -> native id -> resume cycle. Record `{adapter}` \
                     with `session worker --pid --native-session` instead"
                );
            }
            let bin = physis_registry::adapter_bin(&adapter)
                .ok_or_else(|| anyhow::anyhow!("no registered adapter `{adapter}`"))?;
            let root = worktree.clone().unwrap_or_else(|| path.clone());
            let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the world at {} has no revision; observe it before launching",
                        path.display()
                    )
                })?;
            let id = id.unwrap_or_else(|| {
                format!(
                    "session-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                )
            });
            let root = std::fs::canonicalize(&root)
                .unwrap_or(root.clone())
                .display()
                .to_string();
            let session_paths = store(&path, env);
            let _session_lock = SessionLock::acquire(&session_paths, &id)?;
            let started =
                start_session(&session_paths, &id, &task, &adapter, &root, &revision, None)?;
            let branch = Command::new("git")
                .args(["-C", &root, "rev-parse", "--abbrev-ref", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "-".into());

            let mut child = Command::new(bin);
            child
                .args(["run", "--format", "json", "--auto", "--dir", &root, &task])
                .env("PHYSIS_SESSION_ID", &id)
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            // The harness must reach the SAME engine that launched it. Without
            // this, an installed `physis` earlier on PATH answers the agent's
            // `physis observe` and its writes carry no stamp — measured: a real
            // turn produced 6 observations and 0 attributed, because the agent
            // used a build from before this attribute existed.
            if let Some(path) = physis_agent::exe_dir_path() {
                child.env("PATH", path);
            }
            let mut child = child
                .spawn()
                .with_context(|| format!("cannot launch `{bin}`"))?;
            let pid = child.id();
            let run_token = format!(
                "{}-{}",
                pid,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let mut native: Option<String> = None;
            // Persist the process binding before reading its output: if the
            // host or UI disappears during the run, the open session still
            // names the worker process that was launched.
            if let Err(e) = append_event(
                &store(&path, env),
                &id,
                SessionEvent::Worker {
                    id: format!("{adapter}-process-{run_token}"),
                    adapter: adapter.clone(),
                    worktree: root.clone(),
                    branch: branch.clone(),
                    pid: Some(pid),
                    host: hostname(),
                    native_session: None,
                },
            ) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    e.context("could not record the harness process; the worker was stopped")
                );
            }
            let mut streamed_actions = 0usize;
            let mut stream_record_errors: Vec<String> = Vec::new();
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines() {
                    let line = match line {
                        Ok(line) => line,
                        Err(e) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(e.into());
                        }
                    };
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(session_id) = v
                            .get("sessionID")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            if native.as_deref() != Some(session_id) {
                                native = Some(session_id.to_string());
                                if let Err(e) = append_event(
                                    &store(&path, env),
                                    &id,
                                    SessionEvent::Worker {
                                        id: format!("{adapter}-native-{run_token}"),
                                        adapter: adapter.clone(),
                                        worktree: root.clone(),
                                        branch: branch.clone(),
                                        pid: Some(pid),
                                        host: hostname(),
                                        native_session: native.clone(),
                                    },
                                ) {
                                    stream_record_errors.push(format!("native handle: {e}"));
                                    let _ = child.kill();
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(call) = physis_agent::harness_stream::tool_call_from_line(&line) {
                        match append_event(
                            &store(&path, env),
                            &id,
                            SessionEvent::Action {
                                tool: call.tool,
                                summary: format!("{} [{}]", call.summary, call.status),
                                observation_seq: None,
                                call_id: call.call_id,
                            },
                        ) {
                            Ok(_) => streamed_actions += 1,
                            Err(e) => {
                                if stream_record_errors.len() < 3 {
                                    stream_record_errors.push(format!("tool call: {e}"));
                                }
                                // Stop the worker rather than let it continue
                                // making changes after its action ledger failed.
                                let _ = child.kill();
                                break;
                            }
                        }
                    }
                    println!("{line}");
                }
            }
            let status = child.wait()?;
            // Record what the run changed, from this side, three ways that each
            // say something different and none of which guesses:
            //  1. the launcher's own stamped scan (bounded by whatever it can
            //     still observe — dedup may append nothing, see 2),
            //  2. a citation of every observation appended during the run whose
            //     subject lies inside the worktree this session held,
            //  3. the worker record itself.
            let delta = physis_store::with_session(&id, || {
                physis_runtime::Runtime::observe(
                    std::path::Path::new(&root),
                    &physis_discover::scan::DiscoverConfig::default(),
                )
                .map(|(rt, found)| (rt.snap.observations.len(), found.files))
            });
            let cited = cite_run_observations(
                &store(&path, env),
                &id,
                std::path::Path::new(&root),
                started.start_seq,
            );
            if !stream_record_errors.is_empty() {
                println!(
                    "  stream ledger warnings: {}",
                    stream_record_errors.join(" | ")
                );
            }
            println!(
                "session {id} · native {} · pid {pid} · exit {}",
                native.as_deref().unwrap_or("(none reported)"),
                status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into())
            );
            match delta {
                Ok((observations, files)) => println!(
                    "  scanned: {root} ({files} files, {observations} observations in the world)"
                ),
                Err(e) => println!("  scanned: failed — {e}. Nothing is claimed from the scan"),
            }
            println!("  actions: {streamed_actions} tool call(s) recorded as they streamed");
            match cited {
                Ok(c) if c.total() == 0 => println!(
                    "  attributed: 0 observation(s) — the run appended nothing inside {root}, \
                     and nothing it wrote carries this session's stamp"
                ),
                Ok(c) => println!(
                    "  attributed: {} observation(s) — {} stamped by the writer for this session, \
                     {} cited from inside {root}; work anywhere else stays unattributed",
                    c.total(),
                    c.stamped,
                    c.cited
                ),
                Err(e) => println!("  attributed: citation failed — {e}"),
            }
            // A resume point the record owns. The harness handle above dies with
            // the process and means nothing on another machine; this survives
            // both, so an interrupted session can always be picked up.
            let revision_now =
                physis_runtime::Runtime::load_with_env(std::path::Path::new(&root), env)
                    .ok()
                    .and_then(|rt| rt.snap.revision.clone())
                    .filter(|r| !r.is_empty());
            match revision_now {
                Some(rev) => {
                    let actions = load_session(&store(&path, env), &id)?
                        .map(|r| r.actions.len() as u64)
                        .unwrap_or(0);
                    append_event(
                        &store(&path, env),
                        &id,
                        SessionEvent::Checkpoint {
                            revision: rev.clone(),
                            worktree: root.clone(),
                            branch: load_session(&store(&path, env), &id)?
                                .and_then(|r| r.workers.last().map(|w| w.branch.clone()))
                                .unwrap_or_else(|| "-".into()),
                            actions,
                            note: format!(
                                "after `session launch` of {adapter}, exit {}",
                                status
                                    .code()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "signal".into())
                            ),
                        },
                    )?;
                    println!("  checkpoint: revision {rev} — `physis session resume {id}`");
                }
                None => println!(
                    "  checkpoint: none — the world at {root} has no revision, so a resume \
                     point would anchor to nothing"
                ),
            }
            if !status.success() {
                bail!("harness exited non-zero; the session stays open for a re-run or `session attach`");
            }
        }
        SessionCmd::Continue {
            id,
            task,
            allow_moved,
            path,
        } => {
            if task.trim().is_empty() {
                bail!("a continuation task is required");
            }
            let paths = store(&path, env);
            let _session_lock = SessionLock::acquire(&paths, &id)?;
            let record = load_session(&paths, &id)?
                .ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
            if record.is_finished() {
                bail!("session `{id}` is finished; a finished session cannot be continued");
            }
            let worker = record
                .workers
                .iter()
                .rev()
                .find(|w| w.adapter == "opencode" && w.native_session.is_some())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "session `{id}` has no resumable OpenCode native session; launch it with `physis session launch --adapter opencode` first"
                    )
                })?
                .clone();
            match worker_alive_here(&worker) {
                Some(true) => bail!(
                    "session `{id}` still has a live native worker (pid {}). Do not resume the same OpenCode conversation concurrently",
                    worker.pid.unwrap_or_default()
                ),
                Some(false) => {}
                None => bail!(
                    "cannot verify that session `{id}`'s previous worker stopped (host {}, pid {:?}); refusing a potentially concurrent resume",
                    worker.host.as_deref().unwrap_or("unknown"),
                    worker.pid
                ),
            }
            let native = worker.native_session.clone().unwrap_or_default();
            let root_path = std::path::Path::new(&worker.worktree);
            if !root_path.is_dir() {
                bail!(
                    "session worktree {} is missing; restore or relocate it before continuing",
                    worker.worktree
                );
            }
            let root = std::fs::canonicalize(root_path)
                .unwrap_or_else(|_| root_path.to_path_buf())
                .display()
                .to_string();
            let rt = physis_runtime::Runtime::load_with_env(std::path::Path::new(&root), env)
                .with_context(|| format!("cannot read the Physis world at {root}"))?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the world at {root} has no revision; observe it before continuing"
                    )
                })?;
            let expected_revision = record
                .latest_checkpoint()
                .map(|cp| cp.revision.as_str())
                .unwrap_or(record.base_revision.as_str());
            if revision != expected_revision && !allow_moved {
                bail!(
                    "refusing to continue session `{id}`: worktree revision moved ({} -> {}). Re-observe and review the changes, or pass --allow-moved explicitly",
                    expected_revision,
                    revision
                );
            }
            // The follow-up instruction belongs in Physis's canonical
            // session history too; the native CLI transcript is not the only
            // place where a continuation request should live.
            let prompted = append_event(
                &paths,
                &id,
                SessionEvent::Action {
                    tool: "session.continue".into(),
                    summary: task.clone(),
                    observation_seq: None,
                    call_id: None,
                },
            )?;
            let branch = Command::new("git")
                .args(["-C", &root, "rev-parse", "--abbrev-ref", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "-".into());
            // The pre-turn checkpoint is the attribution boundary. A resumed
            // session must not recount observations from its earlier turns.
            let before = append_event(
                &paths,
                &id,
                SessionEvent::Checkpoint {
                    revision: revision.clone(),
                    worktree: root.clone(),
                    branch: branch.clone(),
                    actions: prompted.actions.len() as u64,
                    note: format!("before OpenCode continuation ({native})"),
                },
            )?;
            let turn_start_seq = before
                .events
                .last()
                .map(|event| event.seq)
                .unwrap_or(record.start_seq);
            let bin = physis_registry::adapter_bin("opencode")
                .ok_or_else(|| anyhow::anyhow!("the registered opencode adapter has no binary"))?;
            let mut child = Command::new(bin);
            child
                .args([
                    "run", "--format", "json", "--auto", "--dir", &root, "-s", &native, &task,
                ])
                .env("PHYSIS_SESSION_ID", &id)
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            if let Some(path) = physis_agent::exe_dir_path() {
                child.env("PATH", path);
            }
            let mut child = child
                .spawn()
                .with_context(|| format!("cannot resume OpenCode session {native}"))?;
            let pid = child.id();
            let run_token = format!(
                "{}-{}",
                pid,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            if let Err(e) = append_event(
                &paths,
                &id,
                SessionEvent::Worker {
                    id: format!("opencode-continue-{run_token}"),
                    adapter: "opencode".into(),
                    worktree: root.clone(),
                    branch: branch.clone(),
                    pid: Some(pid),
                    host: hostname(),
                    native_session: Some(native.clone()),
                },
            ) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.context("could not record the resumed worker; it was stopped"));
            }
            let mut current_native = native.clone();
            let mut streamed_actions = 0usize;
            let mut stream_record_errors: Vec<String> = Vec::new();
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines() {
                    let line = match line {
                        Ok(line) => line,
                        Err(e) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(e.into());
                        }
                    };
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(session_id) = v
                            .get("sessionID")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            if session_id != current_native {
                                current_native = session_id.to_string();
                                if let Err(e) = append_event(
                                    &paths,
                                    &id,
                                    SessionEvent::Worker {
                                        id: format!("opencode-continued-native-{run_token}"),
                                        adapter: "opencode".into(),
                                        worktree: root.clone(),
                                        branch: branch.clone(),
                                        pid: Some(pid),
                                        host: hostname(),
                                        native_session: Some(current_native.clone()),
                                    },
                                ) {
                                    stream_record_errors.push(format!("native handle: {e}"));
                                    let _ = child.kill();
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(call) = physis_agent::harness_stream::tool_call_from_line(&line) {
                        match append_event(
                            &paths,
                            &id,
                            SessionEvent::Action {
                                tool: call.tool,
                                summary: format!("{} [{}]", call.summary, call.status),
                                observation_seq: None,
                                call_id: call.call_id,
                            },
                        ) {
                            Ok(_) => streamed_actions += 1,
                            Err(e) => {
                                if stream_record_errors.len() < 3 {
                                    stream_record_errors.push(format!("tool call: {e}"));
                                }
                                // Stop the worker rather than let it continue
                                // making changes after its action ledger failed.
                                let _ = child.kill();
                                break;
                            }
                        }
                    }
                    println!("{line}");
                }
            }
            let status = child.wait()?;
            let delta = physis_store::with_session(&id, || {
                physis_runtime::Runtime::observe(
                    std::path::Path::new(&root),
                    &physis_discover::scan::DiscoverConfig::default(),
                )
                .map(|(rt, found)| (rt.snap.observations.len(), found.files))
            });
            let cited =
                cite_run_observations(&paths, &id, std::path::Path::new(&root), turn_start_seq);
            if !stream_record_errors.is_empty() {
                println!(
                    "  stream ledger warnings: {}",
                    stream_record_errors.join(" | ")
                );
            }
            println!(
                "session {id} continued · native {current_native} · pid {pid} · exit {}",
                status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into())
            );
            println!("  actions: {streamed_actions} tool call(s) recorded as they streamed");
            match delta {
                Ok((observations, files)) => println!(
                    "  scanned: {root} ({files} files, {observations} observations in the world)"
                ),
                Err(e) => println!("  scanned: failed — {e}. Nothing is claimed from the scan"),
            }
            match cited {
                Ok(c) => println!(
                    "  attributed this turn: {} observation(s) — {} stamped, {} cited; earlier turns are excluded",
                    c.total(),
                    c.stamped,
                    c.cited
                ),
                Err(e) => println!("  attribution: citation failed — {e}"),
            }
            let revision_now =
                physis_runtime::Runtime::load_with_env(std::path::Path::new(&root), env)
                    .ok()
                    .and_then(|rt| rt.snap.revision.clone())
                    .filter(|r| !r.is_empty());
            if let Some(rev) = revision_now {
                let latest = load_session(&paths, &id)?;
                let actions = latest.as_ref().map(|r| r.actions.len() as u64).unwrap_or(0);
                append_event(
                    &paths,
                    &id,
                    SessionEvent::Checkpoint {
                        revision: rev.clone(),
                        worktree: root.clone(),
                        branch,
                        actions,
                        note: format!(
                            "after OpenCode continuation ({current_native}), exit {}",
                            status
                                .code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "signal".into())
                        ),
                    },
                )?;
                println!("  checkpoint: revision {rev} — `physis session resume {id}`");
            } else {
                println!(
                    "  checkpoint: none — the world at {root} has no revision, so a resume point would anchor to nothing"
                );
            }
            if !status.success() {
                bail!("OpenCode continuation exited non-zero; session `{id}` remains open");
            }
        }
        SessionCmd::Attach { id, path } => {
            let record = load_session(&store(&path, env), &id)?
                .ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
            let worker = record
                .workers
                .iter()
                .rev()
                .find(|w| w.native_session.is_some())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "session `{id}` has no bound harness (no worker with a native session id)"
                    )
                })?;
            let native = worker.native_session.as_deref().unwrap_or_default();
            let process_state = worker_alive_here(worker);
            println!(
                "session {id} · worker {} on {}{} · native {native} · pid {}",
                worker.id,
                worker.host.as_deref().unwrap_or("?"),
                match process_state {
                    Some(true) => " (running)",
                    Some(false) => " (not running)",
                    None => " (host/pid not checked here)",
                },
                worker
                    .pid
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "?".into())
            );
            match process_state {
                Some(false) => {
                    println!(
                        "continue: physis session continue {id} --task \"<next task>\" --path {}",
                        path.display()
                    );
                    println!(
                        "native fallback (bypasses Physis action attribution): opencode run --dir {} -s {native} \"<next task>\"",
                        worker.worktree
                    );
                }
                Some(true) => println!(
                    "worker is still running; this build can inspect it but cannot yet reattach through a persistent host channel"
                ),
                None => println!(
                    "worker state is unverified here; `session continue` will refuse until its previous process is known to have stopped"
                ),
            }
        }
        SessionCmd::Checkpoint {
            id,
            note,
            worktree,
            path,
        } => {
            let store_paths = store(&path, env);
            let record = load_session(&store_paths, &id)?
                .ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
            let worktree = match worktree {
                Some(w) => std::fs::canonicalize(&w).unwrap_or(w).display().to_string(),
                None => record.root.clone(),
            };
            // The revision this record can see right now, from the worktree it
            // holds. An unreadable world is a refusal: a checkpoint anchored to
            // a revision nobody measured would resume against nothing.
            let rt = physis_runtime::Runtime::load_with_env(std::path::Path::new(&worktree), env)
                .with_context(|| format!("cannot read the world at {worktree}"))?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the world at {worktree} has no revision; observe it before checkpointing"
                    )
                })?;
            let branch = Command::new("git")
                .args(["-C", &worktree, "rev-parse", "--abbrev-ref", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "-".into());
            let actions = record.actions.len() as u64;
            let saved = append_event(
                &store_paths,
                &id,
                SessionEvent::Checkpoint {
                    revision: revision.clone(),
                    worktree: worktree.clone(),
                    branch: branch.clone(),
                    actions,
                    note: note.clone(),
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&saved)?);
            } else {
                println!(
                    "checkpoint recorded at #{} · revision {revision} · {actions} action(s) · {branch}\n  worktree: {worktree}{}",
                    saved.events.last().map(|e| e.seq).unwrap_or_default(),
                    if note.is_empty() {
                        String::new()
                    } else {
                        format!("\n  note: {note}")
                    }
                );
            }
        }
        SessionCmd::Resume { id, path } => {
            let record = load_session(&store(&path, env), &id)?
                .ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
            let Some(cp) = record.latest_checkpoint() else {
                // Not an error, and not a fake resume: say what is available.
                match record
                    .workers
                    .iter()
                    .rev()
                    .find(|w| w.native_session.is_some())
                {
                    Some(w) => {
                        println!(
                            "session {id} has no Physis checkpoint — only a harness handle:\n  \
                             native {} · worktree {}\n  \
                             resume: opencode run --dir {} -s {} \"continue\"",
                            w.native_session.as_deref().unwrap_or("?"),
                            w.worktree,
                            w.worktree,
                            w.native_session.as_deref().unwrap_or("?"),
                        );
                    }
                    None => println!(
                        "session {id} has no checkpoint and no bound harness; record one with \
                         `physis session checkpoint {id}` while the work is in flight"
                    ),
                }
                return Ok(());
            };
            // Whether the world still matches is the one thing a resumer must
            // know, so measure it rather than assume it.
            let now =
                physis_runtime::Runtime::load_with_env(std::path::Path::new(&cp.worktree), env)
                    .ok()
                    .and_then(|rt| rt.snap.revision.clone())
                    .unwrap_or_default();
            let state = if now.is_empty() {
                "unreadable (the worktree is gone or has no world)"
            } else if now == cp.revision {
                "unchanged"
            } else {
                "MOVED — re-observe before trusting this resume point"
            };
            let alive = record
                .workers
                .last()
                .and_then(|w| w.pid)
                .map(|p| std::path::Path::new(&format!("/proc/{p}")).exists())
                .unwrap_or(false);
            println!(
                "session {id} resumes from checkpoint #{} · {state}\n  \
                 revision {}\n  worktree {}\n  branch {}\n  actions recorded {}\n  \
                 harness {}\n  note: {}",
                cp.seq,
                cp.revision,
                cp.worktree,
                cp.branch,
                cp.actions,
                if alive {
                    "still running"
                } else {
                    "not running"
                },
                if cp.note.is_empty() {
                    "(none)"
                } else {
                    &cp.note
                },
            );
            println!(
                "next: cd {} && physis observe . && physis session show {id}",
                cp.worktree
            );
        }
        SessionCmd::List { path } => {
            let rows = list_sessions(&store(&path, env))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else if rows.is_empty() {
                println!("no agent sessions");
            } else {
                for r in rows {
                    println!(
                        "{}  {:<9} {}  cards:{} receipts:{}/{}  {}",
                        r.started_at.format("%Y-%m-%d %H:%M"),
                        if r.finished { "finished" } else { "open" },
                        r.id,
                        r.cards,
                        r.passes,
                        r.receipts,
                        r.goal
                    );
                }
            }
        }
    }
    Ok(())
}

fn print_event(
    json: bool,
    record: &physis_agent::session::SessionRecord,
    label: &str,
) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(record)?);
    } else {
        let seq = record
            .events
            .last()
            .map(|e| e.seq)
            .unwrap_or(record.start_seq);
        println!("{} recorded at #{} (session {})", label, seq, record.id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::Observation;

    fn scoped(dir: &std::path::Path) -> std::path::PathBuf {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn worker_liveness_is_host_scoped_and_conservative() {
        let local = hostname().expect("test host name must be readable");
        let current = physis_agent::session::Worker {
            id: "worker-current".into(),
            adapter: "opencode".into(),
            worktree: ".".into(),
            branch: "-".into(),
            pid: Some(std::process::id()),
            host: Some(local.clone()),
            native_session: Some("ses-current".into()),
        };
        assert_eq!(worker_alive_here(&current), Some(true));

        let mut remote = current.clone();
        remote.host = Some("different-host.invalid".into());
        assert_eq!(worker_alive_here(&remote), None);

        let mut child = Command::new("true")
            .spawn()
            .expect("spawn short-lived process");
        let dead_pid = child.id();
        child.wait().expect("wait for short-lived process");
        let mut dead = current;
        dead.pid = Some(dead_pid);
        assert_eq!(worker_alive_here(&dead), Some(false));
    }

    #[test]
    fn native_session_lock_is_exclusive_and_released_on_drop() {
        let dir = std::env::temp_dir().join(format!("physis-session-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = StorePaths::new(dir.join("store"));
        paths.ensure().unwrap();

        let first = SessionLock::acquire(&paths, "S1").unwrap();
        assert!(
            SessionLock::acquire(&paths, "S1").is_err(),
            "a second process must not concurrently resume the same native session"
        );
        let other_session = SessionLock::acquire(&paths, "S2");
        assert!(
            other_session.is_ok(),
            "different Physis sessions may run concurrently"
        );
        drop(other_session);
        drop(first);

        // `flock` is released when the owning fd closes, but a child forked by
        // a concurrently running test inherits the fd and holds the lock until
        // it execs. That window is microseconds and it is not this session's
        // lock being wrong — so poll for the release instead of asserting it is
        // observable at one instant. Measured: this test failed ~1 run in 5
        // before the retry, never after.
        let mut released = None;
        let mut last = String::new();
        for _ in 0..200 {
            match SessionLock::acquire(&paths, "S1") {
                Ok(lock) => {
                    released = Some(lock);
                    break;
                }
                Err(e) => {
                    last = e.to_string();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        assert!(
            released.is_some(),
            "the lock must be released when its owner exits: {last}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stamped row is evidence the producer knew its session; a cited row is
    /// only evidence the launcher held the tree. They are counted apart so the
    /// weaker kind cannot pass for the stronger in the printed figure.
    #[test]
    fn a_stamped_row_is_counted_apart_from_a_cited_one() {
        let dir = std::env::temp_dir().join(format!("physis-claim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = physis_store::StorePaths::new(dir.join("store"));
        paths.ensure().unwrap();
        let root = scoped(&dir.join("tree"));
        let started = physis_agent::session::start_session(
            &paths,
            "claims",
            "split the evidence",
            "opencode",
            &root.display().to_string(),
            "rev-1",
            None,
        )
        .unwrap();
        physis_store::append_observation(
            &paths,
            Observation::new("scan_fs", "file:src/stamped.rs").prop("physis_session_id", "claims"),
        )
        .unwrap();
        physis_store::append_observation(&paths, Observation::new("scan_fs", "file:src/cited.rs"))
            .unwrap();

        let claim = cite_run_observations(&paths, "claims", &root, started.start_seq).unwrap();
        assert_eq!(
            claim.stamped, 1,
            "the writer said which session it wrote for"
        );
        assert_eq!(
            claim.cited, 1,
            "the launcher held the tree, and says only that"
        );
        assert_eq!(claim.total(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_subject_inside_the_tree_is_in_scope_and_one_outside_is_not() {
        let dir = std::env::temp_dir().join(format!("physis-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scope = scoped(&dir);
        std::fs::write(scope.join("src/lib.rs"), "// x\n").unwrap();
        assert_eq!(inside_tree(&scope, "src/lib.rs"), Some(true));
        // A path that does not exist yet is still in scope: the agent may have
        // created it and the store recorded the row before the file settled.
        assert_eq!(inside_tree(&scope, "src/new.rs"), Some(true));
        // Escape by `..` is outside once canonicalized.
        assert_eq!(inside_tree(&scope, "../../etc/passwd"), Some(false));
        // Not a path at all.
        assert_eq!(inside_tree(&scope, ""), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The hole this test closes: two sessions may hold the same worktree. The
    /// other session's stamped observation must not be claimed by proximity.
    #[test]
    fn a_cited_run_skips_work_stamped_by_another_session() {
        let dir = std::env::temp_dir().join(format!("physis-cite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = physis_store::StorePaths::new(dir.join("store"));
        paths.ensure().unwrap();
        let root = scoped(&dir.join("tree"));

        let started = physis_agent::session::start_session(
            &paths,
            "mine",
            "cite the run",
            "opencode",
            &root.display().to_string(),
            "rev-1",
            None,
        )
        .unwrap();
        let in_tree = physis_store::append_observation(
            &paths,
            Observation::new("scan_fs", "file:src/mine.rs"),
        )
        .unwrap();
        physis_store::append_observation(
            &paths,
            Observation::new("scan_fs", "file:src/theirs.rs")
                .prop("physis_session_id", "someone-else"),
        )
        .unwrap();
        physis_store::append_observation(&paths, Observation::new("scan_fs", "file:../outside.rs"))
            .unwrap();

        let cited = cite_run_observations(&paths, "mine", &root, started.start_seq).unwrap();
        assert_eq!(
            cited,
            Claim {
                stamped: 0,
                cited: 1
            },
            "only the unstamped in-tree row is cited"
        );

        let record = physis_agent::session::load_session(&paths, "mine")
            .unwrap()
            .expect("the session must fold");
        let seqs: Vec<u64> = record
            .actions
            .iter()
            .filter_map(|a| a.observation_seq)
            .collect();
        assert_eq!(
            seqs,
            vec![in_tree.seq],
            "the citation must name that row and only that row — never another \
             session's work, never a path outside the held worktree"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
