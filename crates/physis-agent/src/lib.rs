//! physis-agent: tool definitions agents call instead of reading the repo.
//!
//! Each tool is a pure function over `Runtime`: bounded inputs, bounded
//! outputs, JSON-serializable. MCP transport comes later; the shapes are
//! the contract.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::harness_surface::SurfaceSpec;
use physis_kernel::observation::Observation;
use physis_runtime::Runtime;
use physis_store::{append_observation, load_observations};
use serde::{Deserialize, Serialize};

pub mod harness_stream;
pub mod harness_surface;
pub mod session;
pub mod session_entity;
pub mod session_handoff;

/// Default handoff-session lineage label (`session_handoff`). Previews
/// peek against it; launches advance it. A caller grouping its own loop
/// may pass its own label instead — fine, one lineage per label.
pub const HANDOFF_SESSION: &str = "handoff";

/// Tool catalogue (also serves as MCP tool list later).
pub const TOOLS: &[(&str, &str)] = &[
    ("physis.search", "substring search over entities; args: {q, limit}"),
    ("physis.context", "bounded context packet; args: {target, budget}"),
    ("physis.dependencies", "what depends on X; args: {target}"),
    ("physis.diff", "structural diff; args: {from, to}"),
    ("physis.history", "recent git observations for X; args: {target, limit}"),
    ("physis.explain", "answer a structural question; args: {question}"),
    ("physis.invariants", "evaluate kernel invariants; args: {}"),
    ("physis.tests_for", "tests related to X; args: {target}"),
    ("physis.modules", "list federation modules; args: {}"),
    ("physis.navigate", "resolve a module object to its quarry home; args: {target}"),
    ("physis.delegate", "spawn a registered harness adapter with bounded args; args: {id, args}"),
    ("physis.exec", "capability-driven executor routing (local/mirrord/ssh); args: {caps, cmd, --target, --spawn}"),
    ("physis.embed", "embed text via the linked quarry organ; args: {text, dim}"),
    ("physis.harness_read", "read the editable harness tree from disk; args: {}"),
    ("physis.harness_validate", "validate a proposed harness tree; args: {tree}"),
    ("physis.harness_snapshot", "store the current harness as a physis observation; args: {label?}"),
    ("physis.harness_history", "list past harness snapshots; args: {limit?}"),
    ("physis.harness_apply", "apply a validated harness tree to disk + snapshot; args: {tree}"),
    ("physis.harness_ppc", "run one Propose–Probe–Compose harness self-edit cycle; args: {task_id, adapter, tree, adapter_args, timeout_secs?}"),
    ("physis.harness_regain", "restore a past harness snapshot `harness:{tree_id}` to disk + snapshot it; args: {tree_id}"),
];

#[derive(Debug, Deserialize)]
pub struct SearchArgs {
    pub q: String,
    #[serde(default = "d20")]
    pub limit: usize,
    #[serde(default)]
    pub kinds: Vec<String>,
}
fn d20() -> usize {
    20
}

#[derive(Debug, Serialize)]
pub struct ToolResult {
    pub tool: String,
    pub items: Vec<String>,
    pub tokens: usize,
}

fn tokens(items: &[String]) -> usize {
    items.iter().map(|s| physis_query::count_tokens(s)).sum()
}

/// Sample packet for tests and previews that do not have a live compile:
/// field order matches `HandoffPacket`, so byte accounting in the
/// `session_handoff` tests reflects the real serialization.
#[doc(hidden)]
pub fn test_packet(task: &str, revision: &str) -> HandoffPacket {
    HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: "/tmp/physis-agent-d2-sample".into(),
        revision: revision.into(),
        session: "handoff".into(),
        task: task.into(),
    }
}

pub fn search(rt: &Runtime, args: SearchArgs) -> ToolResult {
    // Stage 4: route through Runtime::search (unified SearchService) so CLI,
    // HUD, physis-agent and MCP all use the same exact→substring→graph→BM25
    // RRF path. QueryEngine::search (substring-only, Vec<String>) was the old
    // duplicated path.
    let items: Vec<String> = rt
        .search_kinds(&args.q, args.limit, &args.kinds)
        .iter()
        .map(|r| format!("{:.2} {} {}", r.score, r.entity_id, r.snippet))
        .collect();
    let t = tokens(&items);
    ToolResult {
        tool: "physis.search".into(),
        items,
        tokens: t,
    }
}

pub fn context(rt: &Runtime, target: &str, budget: usize) -> ToolResult {
    let packet = rt.context(target, budget);
    let items = vec![
        format!("object: {}", packet.object),
        format!("defined_in: {}", packet.defined_in.join(", ")),
        format!("depends_on: {}", packet.depends_on.join(", ")),
        format!("used_by: {}", packet.used_by.join(", ")),
        format!("related_tests: {}", packet.related_tests.join(", ")),
        format!("recent_changes: {}", packet.recent_changes.join(", ")),
        format!("relevant_files: {}", packet.relevant_files.join(", ")),
        format!(
            "tokens: {} / budget: {} (truncated: {})",
            packet.tokens, packet.budget, packet.truncated
        ),
    ];
    let t = tokens(&items);
    ToolResult {
        tool: "physis.context".into(),
        items,
        tokens: t,
    }
}

pub fn diff(rt: &Runtime, from: &str, to: &str) -> anyhow::Result<ToolResult> {
    let d = rt.diff(from, to)?;
    let items = vec![
        format!("files: {}", d.files.join(", ")),
        format!("added: {}", d.added.join(", ")),
        format!("removed: {}", d.removed.join(", ")),
        format!("affected: {}", d.affected.join(", ")),
        d.stat.clone(),
    ];
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.diff".into(),
        items,
        tokens: t,
    })
}

pub fn dependencies(rt: &Runtime, target: &str) -> ToolResult {
    let items = rt.engine().depends_on(target);
    let t = tokens(&items);
    ToolResult {
        tool: "physis.dependencies".into(),
        items,
        tokens: t,
    }
}

pub fn tests_for(rt: &Runtime, target: &str) -> ToolResult {
    let items = rt.engine().related_tests(target);
    let t = tokens(&items);
    ToolResult {
        tool: "physis.tests_for".into(),
        items,
        tokens: t,
    }
}

pub fn history(rt: &Runtime, target: &str, limit: usize) -> ToolResult {
    let items = rt.engine().recent_changes(target, limit);
    let t = tokens(&items);
    ToolResult {
        tool: "physis.history".into(),
        items,
        tokens: t,
    }
}

pub fn explain(rt: &Runtime, question: &str) -> ToolResult {
    let items = rt.answer(question, 20);
    let t = tokens(&items);
    ToolResult {
        tool: "physis.explain".into(),
        items,
        tokens: t,
    }
}

pub fn invariants(rt: &Runtime) -> Vec<physis_kernel::InvariantReport> {
    let (mono, detail) = history_detail(
        rt.snap.observations.iter().map(|o| o.seq),
        rt.snap.observations.len(),
    );
    let (events, _truncated) = physis_store::load_events(&rt.paths.events());
    let replay_deterministic = if events.is_empty() {
        None
    } else {
        Some(physis_store::replay_twice_equal(&events))
    };
    let seq_identity = physis_kernel::seq_collisions(
        rt.snap
            .observations
            .iter()
            .map(|o| (o.seq, o.subject.clone())),
    );
    physis_kernel::evaluate_invariants(mono, &detail, replay_deterministic, seq_identity.as_ref())
}

/// Describe the observation sequence honestly. The old detail said
/// "seq-monotonic" unconditionally, so a FAIL read as a pass with a typo.
/// A break is named by position and by the two offending seqs, because the
/// only useful FAIL is one that points at the row to look at.
fn history_detail(seqs: impl Iterator<Item = u64>, count: usize) -> (bool, String) {
    let mut prev: Option<u64> = None;
    let mut first_break: Option<(usize, u64, u64)> = None;
    for (i, s) in seqs.enumerate() {
        if let Some(p) = prev {
            if p > s {
                first_break = Some((i - 1, p, s));
                break;
            }
        }
        prev = Some(s);
    }
    match first_break {
        None => (true, format!("{count} observations, seq-monotonic")),
        Some((i, p, s)) => (
            false,
            format!(
                "{count} observations, NOT seq-monotonic: seq {p} then {s} at index {i} (first break)"
            ),
        ),
    }
}

/// Object-kind `module`: enumerate the federation registry so agents can
/// discover and navigate to organs (quarry link home included).
pub fn modules(rt: &Runtime) -> ToolResult {
    let reg = rt.registry();
    let items: Vec<String> = reg
        .modules()
        .map(|m| {
            let q = m.quarry.as_deref().unwrap_or("");
            let qtag = if q.is_empty() {
                String::new()
            } else {
                format!(" @ {q}")
            };
            format!("{} [{}] {:?}{}", m.id, m.category, m.status, qtag)
        })
        .collect();
    let t = tokens(&items);
    ToolResult {
        tool: "physis.modules".into(),
        items,
        tokens: t,
    }
}

/// Resolve a `module:<id>` target to its quarry home + descriptor. Non-module
/// targets fall back to `physis.search` so the tool never errors for a miss.
pub fn navigate(rt: &Runtime, target: &str) -> ToolResult {
    if let Some(id) = target.strip_prefix("module:") {
        if let Some(m) = rt.registry().module(id) {
            let q = m.quarry.as_deref().unwrap_or("");
            let items = vec![
                format!("id: {}", m.id),
                format!("name: {}", m.name),
                format!("category: {}", m.category),
                format!("status: {:?}", m.status),
                format!("repository: {}", m.repository),
                format!(
                    "quarry: @ {}",
                    if q.is_empty() { "(this workspace)" } else { q }
                ),
                format!("capabilities: {}", m.capabilities.join(", ")),
                format!("actions: {}", m.actions.join(", ")),
            ];
            let t = tokens(&items);
            return ToolResult {
                tool: "physis.navigate".into(),
                items,
                tokens: t,
            };
        }
    }
    // Fallback: structural search (never a hard error).
    search(
        rt,
        SearchArgs {
            q: target.into(),
            limit: 10,
            kinds: vec![],
        },
    )
}

/// Embed text through the linked quarry organ (physis-world shell).
/// Feature `quarry` must be enabled — without it, this tool is a hard
/// contract miss (callers get a clear error rather than silence).
/// Stage P16 invoke — spawn a registered harness adapter (jev-review / hermes /
/// opencode) with bounded arguments and a wall-clock timeout, capture its
/// output, and return it as a `ToolResult` row set.
///
/// The binary is resolved from `physis_registry::adapter_bin`, so a caller
/// cannot invent a command: unknown ids are a hard error naming the knowns.
/// Output is bounded (line count + line length) so one chatty harness cannot
/// blow the agent's context budget.
pub fn delegate(id: &str, args: &[String], timeout_secs: u64) -> anyhow::Result<ToolResult> {
    // `physis.tools.list` prints adapters as `adapter:<id>`; the
    // registry keys them bare. Accept both vocabularies so a caller
    // copying an id out of the catalogue is not rejected for the
    // prefix the catalogue itself gave it.
    let id = id.strip_prefix("adapter:").unwrap_or(id);
    let bin = physis_registry::adapter_bin(id).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown adapter `{id}`; known: {}",
            physis_registry::adapter_ids().join(", ")
        )
    })?;
    let (status, out) = run_bounded(bin, args, timeout_secs)?;
    let mut items = vec![
        format!("adapter: {id}"),
        format!("command: {bin} {}", args.join(" ")),
        format!("status: {status}"),
    ];
    items.extend(out);
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.delegate".into(),
        items,
        tokens: t,
    })
}

/// Bounded subprocess: max `MAX_LINES` output lines, each clipped to
/// `MAX_LINE_CHARS`, and at most `MAX_RETAINED_BYTES` retained in
/// total; killed at `timeout_secs`. Returns (status, lines).
///
/// The child's pipes are drained by concurrent threads while the
/// deadline loop runs, so a noisy child that fills the OS pipe buffer
/// still exits on its own instead of blocking until the timeout (a
/// parent that reads only after exit deadlocks on exactly that fill).
/// Retention is capped — the drain keeps reading and discarding past
/// the cap, so a chatty child can never block on a full pipe and the
/// parent never retains more than the bound. The child is spawned as
/// a process-group leader, so the deadline kill takes the whole
/// process tree (descendants included), not just the direct child.
pub fn run_bounded(
    bin: &str,
    args: &[String],
    timeout_secs: u64,
) -> anyhow::Result<(String, Vec<String>)> {
    run_bounded_env(bin, args, timeout_secs, &[])
}

/// As [`run_bounded`], with environment pairs set on the child only.
///
/// This exists so a launched harness can be told which Physis session it runs
/// under (`PHYSIS_SESSION_ID`) without mutating this process's environment,
/// which other threads share.
pub fn run_bounded_env(
    bin: &str,
    args: &[String],
    timeout_secs: u64,
    env: &[(&str, String)],
) -> anyhow::Result<(String, Vec<String>)> {
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    const MAX_LINES: usize = 40;
    const MAX_LINE_CHARS: usize = 400;
    const MAX_RETAINED_BYTES: usize = 64 * 1024;

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    // Own process group: the group id equals the child's pid, so one
    // `kill(-pgid)` at the deadline takes every descendant that stayed
    // in the group.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot spawn `{bin}`: {e}"))?;

    let retained = Arc::new(RetainedOutput::new(
        MAX_LINES,
        MAX_LINE_CHARS,
        MAX_RETAINED_BYTES,
    ));
    let out_state = Arc::clone(&retained);
    let err_state = Arc::clone(&retained);
    let out_thread = child
        .stdout
        .take()
        .map(|r| thread::spawn(move || drain_pipe(r, out_state)));
    let err_thread = child
        .stderr
        .take()
        .map(|r| thread::spawn(move || drain_pipe(r, err_state)));

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break match st.code() {
                Some(c) => format!("exit:{c}"),
                None => "exit:signal".to_string(),
            };
        }
        if Instant::now() >= deadline {
            kill_tree(&mut child);
            break format!("timeout:{timeout_secs}s (killed)");
        }
        thread::sleep(Duration::from_millis(25));
    };

    // After a clean exit both pipes are at EOF and the drain threads
    // finish immediately; after a tree kill they finish once every
    // writer in the group is gone. A descendant that escaped its
    // group could hold a write end open forever, and `join` has no
    // timeout — so wait a bounded time and detach the rest.
    join_bounded(out_thread, Duration::from_secs(2));
    join_bounded(err_thread, Duration::from_secs(2));

    let mut lines = retained.finish();
    if retained.was_truncated() {
        lines.push(format!("… (truncated at {MAX_LINES} lines)"));
    }
    Ok((status, lines))
}

/// Capped retention shared by the two drain threads: the first
/// `max_lines` lines, each clipped to `max_line_chars`, and at most
/// `max_bytes` of retained text in total. Lines dropped for any cap
/// set the truncation flag (reported once, after the drain joins).
struct RetainedOutput {
    lines: Mutex<Vec<String>>,
    bytes: AtomicUsize,
    truncated: AtomicBool,
    max_lines: usize,
    max_line_chars: usize,
    max_bytes: usize,
}

impl RetainedOutput {
    fn new(max_lines: usize, max_line_chars: usize, max_bytes: usize) -> Self {
        Self {
            lines: Mutex::new(Vec::new()),
            bytes: AtomicUsize::new(0),
            truncated: AtomicBool::new(false),
            max_lines,
            max_line_chars,
            max_bytes,
        }
    }

    /// Retain one raw (newline-free) line, clipped. Empty lines are
    /// skipped, matching the historical output contract.
    fn push(&self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        let clipped = if raw.chars().count() > self.max_line_chars {
            format!(
                "{}…",
                raw.chars().take(self.max_line_chars).collect::<String>()
            )
        } else {
            raw.to_string()
        };
        let mut guard = match self.lines.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let over_lines = guard.len() >= self.max_lines;
        let over_bytes = self.bytes.load(Ordering::Relaxed) + clipped.len() > self.max_bytes;
        if over_lines || over_bytes {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        self.bytes.fetch_add(clipped.len(), Ordering::Relaxed);
        guard.push(clipped);
    }

    fn was_truncated(&self) -> bool {
        self.truncated.load(Ordering::Relaxed)
    }

    /// Consume the retained lines. Called after the drain
    /// threads are joined, so the lock is uncontended; the
    /// Vec is moved out, not cloned.
    fn finish(&self) -> Vec<String> {
        match self.lines.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => Vec::new(),
        }
    }
}

/// Read one pipe to EOF, retaining only the bounded head. Reads in
/// chunks and keeps discarding past the retention cap, so the writer
/// never blocks on a full pipe while the parent waits on the deadline.
fn drain_pipe(mut reader: impl std::io::Read, retained: Arc<RetainedOutput>) {
    let mut buf = [0u8; 8192];
    let mut pending = String::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                while let Some(pos) = pending.find('\n') {
                    let line = pending[..pos].trim_end().to_string();
                    pending.drain(..=pos);
                    retained.push(&line);
                }
                // A single line with no newline would grow `pending`
                // without bound; flush its clipped head and drop the rest.
                if pending.chars().count() > retained.max_line_chars * 2 {
                    let head: String = pending.chars().take(retained.max_line_chars - 1).collect();
                    retained.push(&format!("{head}…"));
                    pending.clear();
                }
            }
            Err(_) => break,
        }
    }
    let tail = pending.trim_end();
    if !tail.is_empty() {
        retained.push(tail);
    }
}

/// Kill the child's whole process tree: the direct child first
/// (guaranteed, std), then the process group — the child was spawned
/// with `process_group(0)`, so every descendant that stayed in the
/// group dies with it. Best-effort: a kill that fails because the
/// target is already dead is fine.
#[cfg(unix)]
fn kill_tree(child: &mut std::process::Child) {
    let pgid = child.id() as i32;
    // Send SIGKILL to the entire process group (-pgid) via the standard
    // POSIX kill(2) syscall. This takes down the child and every descendant
    // that inherited the process group, before the leader can exit.
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        kill(-pgid, 9);
    }
    child.kill().ok();
}

#[cfg(not(unix))]
fn kill_tree(child: &mut std::process::Child) {
    child.kill().ok();
}

/// Join a drain thread, but never past `cap`.
fn join_bounded(handle: Option<std::thread::JoinHandle<()>>, cap: std::time::Duration) {
    let Some(handle) = handle else {
        return;
    };
    let deadline = std::time::Instant::now() + cap;
    while std::time::Instant::now() < deadline {
        if handle.is_finished() {
            handle.join().ok();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A previewed `/agent` handoff: the exact bytes the launch submits,
/// bound to the world (root, revision) the packet was compiled
/// against. `agent_preview` builds it; `launch_packet` submits it
/// verbatim and refuses when the binding no longer holds. The JSON
/// field order is fixed by this struct, so the same packet always
/// serializes to the same bytes — and the order is itself load-bearing:
/// every field the world blesses comes BEFORE `task`, so within one
/// handoff session the later packet extends the earlier one's bytes
/// (`session_handoff`) and a provider prompt cache can reuse the
/// stable head instead of a rewritten prompt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HandoffPacket {
    pub budget: usize,
    /// Canonical ids of the objects selected into the previewed packet.
    pub selected: Vec<String>,
    pub selected_tokens: usize,
    pub candidate_tokens: usize,
    pub strategies: Vec<String>,
    pub embedder: String,
    pub embedder_semantic: bool,
    /// Workspace root the packet was compiled against.
    pub root: String,
    /// World revision (store event-log hash) at preview time. The LAST
    /// stable field: a moved world cuts the byte reuse here, honestly.
    pub revision: String,
    /// Handoff session lineage: one string per session scope, under which
    /// byte reuse is tracked (`session_handoff`). Empty names use
    /// `session_handoff` handling — pick `"handoff"` unless a caller groups
    /// its own loop.
    pub session: String,
    /// The task text. Intentionally LAST: per-turn volatile bytes stay tail,
    /// so nothing stable ever sits after them.
    pub task: String,
}

impl HandoffPacket {
    /// The exact submission bytes: canonical JSON, stable for equal
    /// packets. The launch submits these bytes — nothing derived,
    /// nothing re-split.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("HandoffPacket is plain JSON types")
    }
}

/// Quote one argument for the remote POSIX shell that `ssh` uses to
/// join argv. This is the only place task-derived bytes cross that
/// boundary; the fixed command tokens are registry literals.
fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Open the session record a delegation runs under.
///
/// Called by [`launch_packet`] *before* the harness starts, so the record's
/// start seq precedes whatever the harness appends and the launch is in the
/// same ledger a CLI session writes. The record carries the goal, the adapter
/// as actor, the bound root and revision, and the handoff session label as the
/// context packet, so a later reader can tie it to the preview it came from.
///
/// It is deliberately **not** finished here: finishing requires a PASS receipt
/// and an independent review, neither of which a fire-and-forget launch can
/// produce, and claiming otherwise is the overclaim `finish_session` was fixed
/// to refuse. `physis session show <id>` then `session card/receipt/review/
/// finish` closes it honestly, by the operator or the verifier.
fn open_delegate_session(
    store_root: &std::path::Path,
    adapter: &str,
    packet: &HandoffPacket,
) -> anyhow::Result<String> {
    let id = format!(
        "agent-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let goal: String = packet.task.chars().take(200).collect();
    let dir = format!("session:{}", packet.session);
    crate::session::start_session(
        &physis_store::StorePaths::for_tree(store_root),
        &id,
        &goal,
        adapter,
        &packet.root,
        &packet.revision,
        Some(&dir),
    )?;
    Ok(id)
}

/// Launch a previewed handoff: resolve the adapter by registry id,
/// rebind the packet's root/revision against the live store, refuse
/// on any mismatch, then submit the exact previewed packet bytes as
/// `PATH` with this executable's own directory prepended.
///
/// A launched harness must reach the same engine that launched it, or its
/// observations land in a different store and the session claims nothing
/// (measured: 6 observations, 0 attributed, without this).
///
/// The environment is a dependency rather than a global: this is the launcher
/// entrypoint, so `SystemEnv` is the right source. An unset `PATH` stays unset
/// instead of becoming a trailing `:`, which every shell reads as "the current
/// directory".
pub fn exe_dir_path() -> Option<String> {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))?;
    let dir = dir.display().to_string();
    Some(
        match physis_config::env::Env::get(&physis_config::env::SystemEnv, "PATH") {
            Some(current) => format!("{dir}:{current}"),
            None => dir,
        },
    )
}

/// the adapter's single argument, bounded.
pub fn launch_packet(
    id: &str,
    packet: &HandoffPacket,
    timeout_secs: u64,
) -> anyhow::Result<ToolResult> {
    let bin = physis_registry::adapter_bin(id).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown adapter `{id}`; known: {}",
            physis_registry::adapter_ids().join(", ")
        )
    })?;
    // Bind: the world at the packet's root must still be the world
    // the packet was previewed against. A launch that would submit a
    // packet compiled against a moved world is refused, not run.
    let rt = physis_runtime::Runtime::load(std::path::Path::new(&packet.root))
        .map_err(|e| anyhow::anyhow!("cannot rebind root {}: {e}", packet.root))?;
    let now = rt.snap.revision.clone().unwrap_or_default();
    if now != packet.revision {
        anyhow::bail!(
            "refusing to launch `{id}`: world moved since preview ({} -> {}); re-preview the handoff",
            packet.revision,
            now
        );
    }
    let submission = String::from_utf8(packet.to_bytes())
        .map_err(|e| anyhow::anyhow!("packet bytes are not UTF-8: {e}"))?;
    let submission_len = submission.len();
    // Open the session before the harness starts, so the run is in the same
    // ledger the CLI writes and its start seq precedes whatever the harness
    // appends. Bookkeeping never blocks a launch: if the store refuses, the run
    // still happens and the receipt says the session was not opened.
    let session = open_delegate_session(&rt.paths.root, id, packet);
    // The harness must reach the same engine that launched it: an installed
    // `physis` earlier on PATH would answer the agent's own `physis observe`
    // without the stamp, and the run would look like it changed nothing.
    let mut child_env: Vec<(&str, String)> = match &session {
        Ok(s) => vec![("PHYSIS_SESSION_ID", s.clone())],
        Err(_) => Vec::new(),
    };
    if let Some(path) = exe_dir_path() {
        child_env.push(("PATH", path));
    } // Remote adapters cross a shell boundary (ssh concatenates argv into
      // a remote command line). Quote the single packet argument so JSON
      // bytes — quotes, semicolons, `$()` — stay one inert word. Target and
      // work dir are registry constants; task text can never name a host.
    let (status, out) = match physis_registry::remote_agent_spec(id) {
        Some((target, dir)) => {
            let quoted = shell_quote(&submission);
            let budget = timeout_secs.saturating_sub(60).to_string();
            let command = vec![
                "hermes".to_string(),
                "chat".to_string(),
                "-q".to_string(),
                quoted,
                "--oneshot".to_string(),
                "-Q".to_string(),
                "--worktree".to_string(),
                "--in".to_string(),
                dir.to_string(),
                "--run-budget".to_string(),
                budget,
            ];
            let ssh = physis_exec::remote::ssh_bin(&physis_config::env::system());
            let argv = physis_exec::remote::ssh_argv(&ssh, target, &command)?;
            run_bounded(&argv[0], &argv[1..], timeout_secs)?
        }
        None => run_bounded_env(bin, &[submission], timeout_secs, &child_env)?,
    };
    // Advance the handoff session only after the adapter has actually
    // run: a failed spawn never ghosts bytes into the session's lineage.
    // The store root comes from the re-bound runtime (env overrides apply).
    let advance = session_handoff::advance_handoff(&rt.paths.root, &packet.session, packet)
        .map_err(|e| e.to_string());
    let mut items = vec![
        format!("adapter: {id}"),
        match physis_registry::remote_agent_spec(id) {
            Some((target, dir)) => format!(
                "command: ssh {target} -- hermes chat -q '<packet {submission_len} bytes>' --worktree --in {dir}"
            ),
            None => format!("command: {bin} <packet {submission_len} bytes>"),
        },
        format!("bound-root: {}", packet.root),
        format!("bound-revision: {}", packet.revision),
        format!("status: {status}"),
        match &session {
            Ok(s) => format!(
                "session: {s} (open; observations stamped PHYSIS_SESSION_ID={s} are attributed to it)"
            ),
            Err(e) => format!(
                "session: not opened ({e}); this run is not in the session ledger"
            ),
        },
    ];
    match &advance {
        Ok(a) => items.extend(session_handoff::receipt_lines(a)),
        Err(e) => items.push(format!(
            "handoff-session: advance failed ({e}) — reuse not counted"
        )),
    }
    items.extend(out);
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.delegate".into(),
        items,
        tokens: t,
    })
}

#[cfg(feature = "quarry")]
pub fn embed(_rt: &Runtime, text: &str, dim: usize) -> anyhow::Result<ToolResult> {
    use physis_world::embed::{embed, Layer};
    let v = embed(text, dim, Layer::RandomProjection);
    let items = vec![
        format!("text: {text}"),
        format!("dim: {}", v.len()),
        format!(
            "vector: [{}, {}, ..., {}]",
            v.first().copied().unwrap_or(0.0),
            v.get(1).copied().unwrap_or(0.0),
            v.last().copied().unwrap_or(0.0)
        ),
        format!("magnitude: {:.6}", l2(&v)),
    ];
    Ok(ToolResult {
        tool: "physis.embed".into(),
        tokens: tokens(&items),
        items,
    })
}

/// One stage of a Propose–Probe–Compose harness self-edit cycle
/// (harness2 `core/recursion.py` `Stage`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PPCStage {
    pub label: String,
    pub dim: String,
    pub tree: BTreeMap<String, String>,
    pub kept_base: bool,
    pub fell_back: bool,
    pub error: String,
    pub usd: f64,
    pub attempts: usize,
    pub cached: bool,
    pub notes: String,
}

/// Result of one PPC cycle (harness2 `core/recursion.py` `ModeResult`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PPCResult {
    pub task_id: String,
    pub k: usize,
    pub stages: Vec<PPCStage>,
    pub final_tree_id: Option<String>,
    pub errors: Vec<String>,
}

/// Harness surface on disk: `skills/`, `plugins/`, `scripts/`, `sub_agents/`,
/// always-on text. The agent may edit only these files — nothing in `src/`.
pub const HARNESS_ROOT: &str = "harness";

/// Read the current editable harness tree from disk under `<tree>/harness/`.
pub fn harness_read(rt: &Runtime, _args: HarnessReadArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let harness_dir = rt.tree.join(HARNESS_ROOT);
    let mut rejected = Vec::new();
    let tree = harness_surface::read_tree(&surface, &harness_dir, Some(&mut rejected));
    let census_result =
        harness_surface::validate(&surface, &tree, true, Some(surface.always_on_max), None);
    let mut items: Vec<String> = Vec::new();
    if let Ok(c) = census_result {
        items.push(format!("always_on_chars: {}", c.always_on_chars));
        items.push(format!("n_files: {}", c.n_files));
        items.push(format!("skills: {}", c.skills));
        items.push(format!("sub_agents: {}", c.sub_agents));
        items.push(format!("scripts: {}", c.scripts));
        items.push(format!("plugins: {}", c.plugins));
        items.push(format!("hooks: {}", c.hooks));
    } else {
        items.push(format!(
            "validation-problems: {}",
            census_result.unwrap_err()
        ));
    }
    if !rejected.is_empty() {
        items.push(format!("rejected_off_surface: {}", rejected.join(", ")));
    }
    for (rel, content) in &tree {
        items.push(format!("file: {rel} ({} bytes)", content.len()));
    }
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_read".into(),
        items,
        tokens: t,
    })
}

/// Validate a proposed harness tree without writing it.
pub fn harness_validate(_rt: &Runtime, args: HarnessValidateArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let mut tree = BTreeMap::new();
    for (rel, content) in &args.tree {
        tree.insert(rel.clone(), content.clone());
    }
    match harness_surface::validate(
        &surface,
        &tree,
        args.allow_subagents.unwrap_or(true),
        Some(surface.always_on_max),
        None,
    ) {
        Ok(census) => Ok(ToolResult {
            tool: "physis.harness_validate".into(),
            items: vec![
                "valid: true".to_string(),
                format!("always_on_chars: {}", census.always_on_chars),
                format!("n_files: {}", census.n_files),
                format!("skills: {}", census.skills),
                format!("sub_agents: {}", census.sub_agents),
                format!("scripts: {}", census.scripts),
                format!("plugins: {}", census.plugins),
                format!("hooks: {}", census.hooks),
            ],
            tokens: 0,
        }),
        Err(e) => Ok(ToolResult {
            tool: "physis.harness_validate".into(),
            items: vec!["valid: false".to_string(), format!("problems: {e}")],
            tokens: 0,
        }),
    }
}

/// Snapshot the current harness tree as a physis observation, so past
/// capabilities can be regained and combined later. Returns the stable
/// `tree_id` that names this harness version.
pub fn harness_snapshot(rt: &Runtime, args: HarnessSnapshotArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let harness_dir = rt.tree.join(HARNESS_ROOT);
    let mut rejected = Vec::new();
    let tree = harness_surface::read_tree(&surface, &harness_dir, Some(&mut rejected));
    let tid = harness_surface::tree_id(&tree);
    let body = serde_json::to_string(&tree).unwrap_or_default();
    let label = args.label.unwrap_or_else(|| tid.clone());
    let subject = format!("harness:{tid}");
    let obs = Observation::new("harness", subject.clone())
        .with_body(body)
        .by(format!("agent:{label}"));
    append_observation(&rt.paths, obs)?;
    let mut items = vec![
        format!("tree_id: {tid}"),
        format!("label: {label}"),
        format!("subject: {subject}"),
        format!("n_files: {}", tree.len()),
    ];
    if !rejected.is_empty() {
        items.push(format!("rejected_off_surface: {}", rejected.join(", ")));
    }
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_snapshot".into(),
        items,
        tokens: t,
    })
}

/// List past harness snapshots from physis observations, newest first, so the
/// agent can regain and combine previous capabilities.
pub fn harness_history(rt: &Runtime, args: HarnessHistoryArgs) -> anyhow::Result<ToolResult> {
    let limit = args.limit.unwrap_or(20);
    let (observations, _truncated) = load_observations(&rt.paths.observations());
    let mut snaps: Vec<(u64, String, String, String)> = Vec::new(); // (seq, subject, label, body_preview)
    for obs in observations.iter().rev() {
        if let Some(rest) = obs.subject.strip_prefix("harness:") {
            let tid = rest.to_string();
            // Body is JSON tree; extract a preview (first 120 chars).
            let preview: String = obs.body.chars().take(120).collect();
            snaps.push((
                obs.seq,
                tid,
                obs.produced_by.clone().unwrap_or_default(),
                preview,
            ));
            if snaps.len() >= limit {
                break;
            }
        }
    }
    let mut items: Vec<String> = Vec::new();
    for (seq, tid, by, preview) in &snaps {
        items.push(format!("seq {seq}: harness:{tid} by {by} — {preview}"));
    }
    if snaps.is_empty() {
        items.push("no harness snapshots yet".into());
    }
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_history".into(),
        items,
        tokens: t,
    })
}

/// Apply a validated harness tree to disk under `<tree>/harness/` and snapshot
/// it. This is the "write" half of the harness edit contract.
pub fn harness_apply(rt: &Runtime, args: HarnessApplyArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let mut tree = BTreeMap::new();
    for (rel, content) in &args.tree {
        tree.insert(rel.clone(), content.clone());
    }
    // Validate before writing — a bad proposal never touches disk.
    harness_surface::validate(
        &surface,
        &tree,
        args.allow_subagents.unwrap_or(true),
        Some(surface.always_on_max),
        None,
    )
    .map_err(|e| anyhow::anyhow!("harness validation failed: {e}"))?;
    let harness_dir = rt.tree.join(HARNESS_ROOT);
    harness_surface::write_tree(&surface, &tree, &harness_dir, true);
    // Snapshot the applied harness.
    let tid = harness_surface::tree_id(&tree);
    let body = serde_json::to_string(&tree).unwrap_or_default();
    let obs = Observation::new("harness", format!("harness:{tid}"))
        .with_body(body)
        .by("agent:apply");
    append_observation(&rt.paths, obs)?;
    let census =
        harness_surface::validate(&surface, &tree, true, Some(surface.always_on_max), None)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    let items = vec![
        format!("tree_id: {tid}"),
        format!("applied_to: {}", harness_dir.display()),
        format!("n_files: {}", census.n_files),
        format!("skills: {}", census.skills),
        format!("always_on_chars: {}", census.always_on_chars),
    ];
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_apply".into(),
        items,
        tokens: t,
    })
}

/// Run one Propose–Probe–Compose cycle for harness self-improvement:
/// 1. Read current harness from disk.
/// 2. Validate the proposed tree.
/// 3. Apply the proposed tree to disk.
/// 4. Snapshot pre-probe harness.
/// 5. Probe: run `delegate` with the adapter against the new harness.
/// 6. Compose: `ingest_delegate_result` to record the verified transition.
/// 7. If the probe failed, fall back: restore the previous harness tree.
pub fn harness_ppc(rt: &Runtime, args: HarnessPpcArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let harness_dir = rt.tree.join(HARNESS_ROOT);
    let mut rejected = Vec::new();
    let current = harness_surface::read_tree(&surface, &harness_dir, Some(&mut rejected));
    let mut stages: Vec<PPCStage> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut _final_tree_id: Option<String> = None;

    // Stage 1: propose — validate the proposed tree.
    let mut proposed = BTreeMap::new();
    for (rel, content) in &args.tree {
        proposed.insert(rel.clone(), content.clone());
    }
    let proposal_valid = harness_surface::validate(
        &surface,
        &proposed,
        args.allow_subagents.unwrap_or(true),
        Some(surface.always_on_max),
        None,
    )
    .is_ok();
    let proposal_census = if proposal_valid {
        harness_surface::validate(&surface, &proposed, true, Some(surface.always_on_max), None)
            .unwrap()
    } else {
        Default::default()
    };
    stages.push(PPCStage {
        label: "propose".into(),
        dim: "harness".into(),
        tree: proposed.clone(),
        kept_base: !proposal_valid,
        fell_back: !proposal_valid,
        error: if proposal_valid {
            String::new()
        } else {
            "proposed tree failed validation".into()
        },
        usd: 0.0,
        attempts: 1,
        cached: false,
        notes: format!(
            "proposed {} files ({} skills, {} always_on chars)",
            proposed.len(),
            proposal_census.skills,
            proposal_census.always_on_chars
        ),
    });
    if !proposal_valid {
        errors.push("proposed harness tree failed validation; aborting PPC".into());
        let t = tokens(&stages.iter().map(|s| s.notes.clone()).collect::<Vec<_>>());
        return Ok(ToolResult {
            tool: "physis.harness_ppc".into(),
            items: stages
                .iter()
                .flat_map(|s| {
                    vec![
                        format!("stage {} ({}): {}", s.label, s.dim, s.notes),
                        if !s.error.is_empty() {
                            format!("  error: {}", s.error)
                        } else {
                            String::new()
                        },
                    ]
                })
                .chain(errors.iter().map(|e| format!("error: {e}")))
                .collect(),
            tokens: t,
        });
    }

    // Stage 2: apply — write the proposed tree to disk.
    harness_surface::write_tree(&surface, &proposed, &harness_dir, true);
    let pre_tid = harness_surface::tree_id(&proposed);
    let pre_body = serde_json::to_string(&proposed).unwrap_or_default();
    let pre_obs = Observation::new("harness", format!("harness:{pre_tid}"))
        .with_body(pre_body)
        .by("agent:ppc-pre");
    append_observation(&rt.paths, pre_obs)?;
    stages.push(PPCStage {
        label: "apply".into(),
        dim: "harness".into(),
        tree: proposed.clone(),
        kept_base: false,
        fell_back: false,
        error: String::new(),
        usd: 0.0,
        attempts: 1,
        cached: false,
        notes: format!(
            "wrote harness tree {} to {}",
            pre_tid,
            harness_dir.display()
        ),
    });

    // Stage 3: probe — run the adapter against the new harness.
    let bin = physis_registry::adapter_bin(&args.adapter).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown adapter `{}`; known: {}",
            args.adapter,
            physis_registry::adapter_ids().join(", ")
        )
    })?;
    let (status, out) = crate::run_bounded(bin, &args.adapter_args, args.timeout_secs)?;
    let delegate_items: Vec<String> = std::iter::once(format!("adapter: {}", args.adapter))
        .chain(std::iter::once(format!(
            "command: {bin} {}",
            args.adapter_args.join(" ")
        )))
        .chain(std::iter::once(format!("status: {status}")))
        .chain(out.clone())
        .collect();
    let probe_ok = matches!(
        status.as_str(),
        "ok" | "done" | "success" | "passed" | "pass" | "exit:0"
    );
    stages.push(PPCStage {
        label: "probe".into(),
        dim: args.adapter.clone(),
        tree: proposed.clone(),
        kept_base: false,
        fell_back: !probe_ok,
        error: if probe_ok {
            String::new()
        } else {
            format!("probe failed: {status}")
        },
        usd: 0.0,
        attempts: 1,
        cached: false,
        notes: format!("delegate {} returned {}", args.adapter, status),
    });

    // Stage 4: compose — ingest the delegate result as a verified transition.
    // `state_before` is the task text so a success becomes a reusable transition.
    let (rt_after, receipt) =
        rt.ingest_delegate_result_in(&args.adapter, &delegate_items, &args.task_id)?;
    let _ = rt_after; // re-bound runtime; caller can reload if needed
    stages.push(PPCStage {
        label: "compose".into(),
        dim: "harness".into(),
        tree: proposed.clone(),
        kept_base: false,
        fell_back: false,
        error: String::new(),
        usd: 0.0,
        attempts: 1,
        cached: false,
        notes: format!(
            "ingested delta {}: {} changed, {} removed, {} observations",
            receipt.delta_id,
            receipt.changed_files.len(),
            receipt.removed_files.len(),
            receipt.observations_added
        ),
    });

    // Stage 5: fallback if probe failed — restore the previous harness tree.
    if !probe_ok {
        harness_surface::write_tree(&surface, &current, &harness_dir, true);
        let cur_tid = harness_surface::tree_id(&current);
        let cur_body = serde_json::to_string(&current).unwrap_or_default();
        let cur_obs = Observation::new("harness", format!("harness:{cur_tid}"))
            .with_body(cur_body)
            .by("agent:ppc-fallback");
        append_observation(&rt.paths, cur_obs)?;
        _final_tree_id = Some(cur_tid);
        stages.last_mut().unwrap().fell_back = true;
        stages.last_mut().unwrap().error = "probe failed; restored previous harness".into();
    } else {
        _final_tree_id = Some(pre_tid);
    }

    let mut items: Vec<String> = stages
        .iter()
        .flat_map(|s| {
            vec![
                format!("stage {} ({}): {}", s.label, s.dim, s.notes),
                if !s.error.is_empty() {
                    format!("  error: {}", s.error)
                } else {
                    String::new()
                },
                if s.fell_back {
                    "  fell_back: true".into()
                } else {
                    String::new()
                },
            ]
        })
        .collect();
    items.push(format!(
        "final_tree_id: {}",
        _final_tree_id.unwrap_or_default()
    ));
    items.push(format!("errors: {}", errors.len()));
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_ppc".into(),
        items,
        tokens: t,
    })
}

/// Regain a past harness version: restore the tree stored under observation
/// `harness:{tree_id}` to disk, then snapshot it as the current version. This
/// is the "combine" half — an old capability can be brought back and layered
/// onto the present tree.
pub fn harness_regain(rt: &Runtime, args: HarnessRegainArgs) -> anyhow::Result<ToolResult> {
    let surface = SurfaceSpec::default();
    let harness_dir = rt.tree.join(HARNESS_ROOT);
    let (observations, _truncated) = load_observations(&rt.paths.observations());
    let subject = format!("harness:{}", args.tree_id);
    let obs = observations
        .iter()
        .find(|o| o.subject == subject)
        .ok_or_else(|| anyhow::anyhow!("no harness snapshot named harness:{}", args.tree_id))?;
    let tree: BTreeMap<String, String> = serde_json::from_str(&obs.body)
        .map_err(|e| anyhow::anyhow!("harness:{} body is not a JSON tree: {e}", args.tree_id))?;
    harness_surface::validate(&surface, &tree, true, Some(surface.always_on_max), None)
        .map_err(|e| anyhow::anyhow!("harness:{} fails validation: {e}", args.tree_id))?;
    harness_surface::write_tree(&surface, &tree, &harness_dir, true);
    // Snapshot the regained tree as a new observation.
    let tid = harness_surface::tree_id(&tree);
    let body = serde_json::to_string(&tree).unwrap_or_default();
    let obs_out = Observation::new("harness", format!("harness:{tid}"))
        .with_body(body)
        .by("agent:regain");
    append_observation(&rt.paths, obs_out)?;
    let census =
        harness_surface::validate(&surface, &tree, true, Some(surface.always_on_max), None)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    let items = vec![
        format!("tree_id: {tid}"),
        format!("regained_from: harness:{}", args.tree_id),
        format!("applied_to: {}", harness_dir.display()),
        format!("n_files: {}", census.n_files),
        format!("skills: {}", census.skills),
        format!("always_on_chars: {}", census.always_on_chars),
    ];
    let t = tokens(&items);
    Ok(ToolResult {
        tool: "physis.harness_regain".into(),
        items,
        tokens: t,
    })
}

/// Tool argument structs (serdeDeserialize) for the harness tools.

#[derive(Debug, Deserialize)]
pub struct HarnessReadArgs {
    #[serde(default)]
    pub surface: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessValidateArgs {
    pub tree: BTreeMap<String, String>,
    #[serde(default)]
    pub allow_subagents: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessSnapshotArgs {
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessHistoryArgs {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessApplyArgs {
    pub tree: BTreeMap<String, String>,
    #[serde(default)]
    pub allow_subagents: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessPpcArgs {
    pub task_id: String,
    pub adapter: String,
    pub tree: BTreeMap<String, String>,
    pub adapter_args: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub allow_subagents: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct HarnessRegainArgs {
    pub tree_id: String,
}

fn default_timeout() -> u64 {
    60
}

#[cfg(feature = "quarry")]
fn l2(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegate_rejects_unknown_adapter() {
        let err = delegate("not-a-harness", &[], 5).unwrap_err().to_string();
        assert!(err.contains("unknown adapter"), "got: {err}");
        assert!(
            err.contains("hermes"),
            "must name known adapters; got: {err}"
        );
    }

    #[test]
    fn run_bounded_captures_real_output() {
        let (status, lines) = run_bounded("git", &["--version".into()], 10).unwrap();
        assert!(
            status.starts_with("exit:0"),
            "git --version should exit 0; got {status}"
        );
        assert!(
            lines.iter().any(|l| l.contains("git version")),
            "stdout must carry the version; got {lines:?}"
        );
    }

    #[test]
    fn run_bounded_kills_on_timeout() {
        let start = std::time::Instant::now();
        let (status, _) = run_bounded("sleep", &["30".into()], 1).unwrap();
        assert!(
            status.starts_with("timeout:"),
            "must report timeout; got {status}"
        );
        assert!(start.elapsed().as_secs() < 5, "must not wait out the sleep");
    }

    #[test]
    fn history_detail_never_claims_monotonic_when_it_is_not() {
        let (ok, detail) = history_detail([0u64, 1, 2].into_iter(), 3);
        assert!(ok);
        assert!(detail.contains("seq-monotonic"), "got: {detail}");

        let (ok, detail) = history_detail([0u64, 5, 4, 6].into_iter(), 4);
        assert!(!ok, "a backwards step must not be reported as monotonic");
        assert!(detail.contains("NOT seq-monotonic"), "got: {detail}");
        assert!(
            detail.contains("5 then 4"),
            "must name the offending seqs; got: {detail}"
        );

        let (ok, _) = history_detail(std::iter::empty(), 0);
        assert!(ok, "an empty history is vacuously monotonic");
    }
}
