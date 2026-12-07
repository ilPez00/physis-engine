//! Append-only JSONL log IO with truncated-tail recovery.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use physis_config::env::{Env, SystemEnv};
use physis_kernel::{Event, Observation};

use crate::redact;

/// Resolved store file locations.
#[derive(Debug, Clone)]
pub struct StorePaths {
    pub root: PathBuf,
}

/// Env override for the store directory. Exists so a scanned tree never has to
/// be writable: tests and read-only checkouts point the store at a temp dir
/// while the observed tree stays untouched (`crates/physis-store` writes only
/// under `StorePaths::root`).
pub const STORE_DIR_ENV: &str = "PHYSIS_STORE_DIR";

/// Branch name selecting one observable graph under the same tree, tokensave's
/// `graph_branch`. Each branch keeps its own store at
/// `<root>/.physis-next/branches/<name>`, so the same question can be asked of
/// `main` and of a PR without either world overwriting the other.
pub const BRANCH_ENV: &str = "PHYSIS_BRANCH";

impl StorePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    /// Default store dir for a scanned tree: `<root>/.physis-next`, unless
    /// `PHYSIS_STORE_DIR` names another directory (used by tests and by
    /// read-only checkouts, which must not be written into).
    ///
    /// Reads the process environment. This is the entrypoint convenience;
    /// everything that already holds an [`Env`] should call
    /// [`StorePaths::for_tree_with`] so the redirect stays a local decision.
    pub fn for_tree(tree: &Path) -> Self {
        Self::for_tree_with(tree, &physis_config::env::system())
    }

    /// As [`StorePaths::for_tree`], with the override supplied by the caller.
    ///
    /// Prefer this wherever an [`physis_config::env::Env`] is already in scope:
    /// it keeps the store redirect a decision of the composition root instead
    /// of a process-global read. [`StorePaths::for_tree`] remains the
    /// convenience default for entrypoints.
    pub fn for_tree_with(tree: &Path, env: &dyn Env) -> Self {
        Self::resolve_with_branch(tree, env.get_raw(STORE_DIR_ENV), env.get_raw(BRANCH_ENV))
    }

    /// Pure resolution behind [`StorePaths::for_tree`]: the env read is the
    /// only side input, so the rule itself is unit-testable without touching
    /// process-global state.
    pub fn resolve(tree: &Path, override_dir: Option<std::ffi::OsString>) -> Self {
        Self::resolve_with_branch(tree, override_dir, None)
    }

    /// Resolution with the branch dimension. An explicit store directory wins
    /// over a branch (it is the stronger redirect, used by tests and read-only
    /// checkouts); a branch moves the default under `branches/<name>`.
    pub fn resolve_with_branch(
        tree: &Path,
        override_dir: Option<std::ffi::OsString>,
        branch: Option<std::ffi::OsString>,
    ) -> Self {
        match override_dir {
            Some(dir) if !dir.is_empty() => Self::new(PathBuf::from(dir)),
            _ => match branch {
                Some(b) if !b.is_empty() => Self::new(Self::branch_dir(tree, &b)),
                _ => Self::new(tree.join(".physis-next")),
            },
        }
    }

    /// `<root>/.physis-next/branches/<name>`, with the name reduced to
    /// `[A-Za-z0-9._-]`. A name that reduces to nothing, or to dots only,
    /// becomes `default` rather than a path that could escape the tree.
    fn branch_dir(tree: &Path, branch: &std::ffi::OsStr) -> PathBuf {
        let raw = branch.to_string_lossy();
        let mut name: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if name.is_empty() || name.chars().all(|c| c == '.') {
            name = "default".to_string();
        }
        tree.join(".physis-next").join("branches").join(name)
    }
    pub fn observations(&self) -> PathBuf {
        self.root.join("observations.jsonl")
    }
    /// Content-addressed body archive: `<store>/blobs/<fnv-hex>`. Append-only
    /// and never evicted — eviction would delete exactly the deleted-file
    /// history this archive exists to keep.
    pub fn blobs(&self) -> PathBuf {
        self.root.join("blobs")
    }
    pub fn observation_lock(&self) -> PathBuf {
        self.root.join("observations.lock")
    }
    pub fn events(&self) -> PathBuf {
        self.root.join("events.jsonl")
    }
    pub fn event_lock(&self) -> PathBuf {
        self.root.join("events.lock")
    }
    pub fn revisions(&self) -> PathBuf {
        self.root.join("revisions.json")
    }

    /// Consumer checkpoints: per-consumer (event, seq). Mirrors
    /// <https://redis.io/docs/data-types/streams> consumer-group cursors but
    /// stays local/deterministic — no acks, no pending-entries-list.
    /// Inspirations licensed: Redis Streams concepts (RSALv2, concepts only).
    /// Implementation: physis-next original.
    pub fn cursors(&self) -> PathBuf {
        self.root.join("cursors.json")
    }

    /// Persisted watermark cursors per (source, table), for incremental
    /// RowSource re-ingest (P16).
    pub fn watermarks(&self) -> PathBuf {
        self.root.join("watermarks.json")
    }

    // --- non-log workspace paths ------------------------------------------------
    //
    // These live under the same root as the append-only logs but are not
    // themselves event logs. They are declared here so no crate re-derives
    // the `.physis-next` layout by hand, and so they inherit the
    // `PHYSIS_STORE_DIR` override like everything else — a hermetic test that
    // redirects the store must not leave files behind in the scanned tree.

    /// Disk-memoized model embeddings (content-hash keyed, model-namespaced).
    pub fn embed_cache(&self) -> PathBuf {
        self.root.join("embed-cache")
    }

    /// Interview retrieval cache.
    pub fn interview_cache(&self) -> PathBuf {
        self.root.join("interview-cache")
    }

    /// Append-only editable-primitive log (last row per id wins).
    pub fn primitives(&self) -> PathBuf {
        self.root.join("primitives.jsonl")
    }

    /// Hypothesis storage log.
    pub fn hypotheses(&self) -> PathBuf {
        self.root.join("hypotheses.jsonl")
    }

    /// Constraint log: one append-only entry per `physis solve` run,
    /// reconciling a stated desired state against the derived delta
    /// and verdict.
    pub fn constraints(&self) -> PathBuf {
        self.root.join("constraints.jsonl")
    }

    /// Executor scratch/config dir (`physis-exec` run plans).
    pub fn exec_dir(&self) -> PathBuf {
        self.root.join("exec")
    }

    /// Notebook dir; one JSON file per notebook.
    pub fn notebooks_dir(&self) -> PathBuf {
        self.root.join("notebooks")
    }

    /// Every path this struct resolves, for invariant checks.
    pub fn all_paths(&self) -> Vec<PathBuf> {
        vec![
            self.observations(),
            self.observation_lock(),
            self.events(),
            self.event_lock(),
            self.revisions(),
            self.cursors(),
            self.watermarks(),
            self.embed_cache(),
            self.interview_cache(),
            self.primitives(),
            self.hypotheses(),
            self.constraints(),
            self.exec_dir(),
            self.notebooks_dir(),
        ]
    }

    pub fn ensure(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("create {}", self.root.display()))
    }
}

/// Take the exclusive append lock for one log, creating the store if needed.
///
/// Every writer of a log takes the same lock, so sequence allocation and the
/// append are one critical section. Observations and events have separate
/// locks because they are separate files with separate sequences.
fn append_guard(paths: &StorePaths, lock: &Path, what: &str) -> anyhow::Result<File> {
    paths.ensure()?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                if started.elapsed() >= std::time::Duration::from_secs(10) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("{what} log lock busy for 10 seconds"),
                    )
                    .into());
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn observation_guard(paths: &StorePaths) -> anyhow::Result<File> {
    append_guard(paths, &paths.observation_lock(), "observation")
}

fn observation_prefix(paths: &StorePaths) -> anyhow::Result<(Vec<Observation>, u64)> {
    let (items, truncated) = load_observations(&paths.observations());
    anyhow::ensure!(
        !truncated,
        "observation log has a torn tail; append refused without deleting evidence"
    );
    let next = match items.last() {
        Some(last) => last
            .seq
            .checked_add(1)
            .context("observation sequence exhausted")?,
        None => 0,
    };
    Ok((items, next))
}

/// The event half of [`observation_prefix`], with the same refusal.
///
/// Appending past a torn tail would give every later row a sequence number
/// that skips the damaged one, so the gap would be permanent and invisible.
fn event_prefix(paths: &StorePaths) -> anyhow::Result<Vec<Event>> {
    let (items, truncated) = load_events(&paths.events());
    anyhow::ensure!(
        !truncated,
        "event log has a torn tail; append refused without deleting evidence"
    );
    Ok(items)
}

/// Append one observation, assigning the next monotonic seq.
pub fn append_observation(paths: &StorePaths, obs: Observation) -> anyhow::Result<Observation> {
    append_observation_if(paths, obs, |_| Ok(true))?.context("unconditional append was rejected")
}

/// Attribute an observation to the session that caused it, when the writer did
/// not already say so.
///
/// Session identity rides in `props`, never in `produced_by`: that field names
/// the mechanism (`write_object`, `scan_fs`, a connector) and overwriting it
/// would lose which producer made the observation. An explicit
/// `physis_session_id` set by the caller (an MCP request-scoped id, an AoE
/// instance) always wins over the process environment, because one shared
/// process cannot represent two concurrent sessions.
///
/// Stamp at the last common point before the write so every Rust-side writer is
/// covered and a session's delta is verifiable rather than inferred from timing.
fn stamp_session(obs: &mut Observation, lookup: impl Fn(&str) -> Option<String>) {
    if obs.get("physis_session_id").is_some() {
        return;
    }
    // A scoped override beats the process environment: a launcher that scans on
    // a session's behalf must not depend on its own env, and must not set the
    // env for threads that are not part of the run.
    let id = match scoped_session() {
        Some(id) => Some(id),
        None => lookup("PHYSIS_SESSION_ID"),
    };
    let Some(id) = id else { return };
    let id = id.trim();
    if id.is_empty() {
        return;
    }
    obs.props
        .insert("physis_session_id".to_string(), id.to_string());
}

thread_local! {
    /// Set by [`with_session`] for the duration of one call on one thread.
    static CURRENT_SESSION: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn scoped_session() -> Option<String> {
    CURRENT_SESSION.with(|c| c.borrow().clone())
}

/// Run `f` with every observation it appends stamped as `session`.
///
/// The launcher uses this to record what a delegated run changed: the harness's
/// own writes may reach the log through another engine, but the scan the
/// launcher performs over the worktree it handed over is unambiguously this
/// session's, and this is how it says so without touching process env, which
/// other threads share.
pub fn with_session<T>(session: &str, f: impl FnOnce() -> T) -> T {
    let _guard = ScopedSession::set(session);
    f()
}

struct ScopedSession(Option<String>);

impl ScopedSession {
    fn set(session: &str) -> Self {
        let previous = CURRENT_SESSION.with(|c| c.borrow_mut().replace(session.to_string()));
        Self(previous)
    }
}

impl Drop for ScopedSession {
    fn drop(&mut self) {
        let previous = self.0.take();
        CURRENT_SESSION.with(|c| *c.borrow_mut() = previous);
    }
}

/// Evaluate a domain precondition and assign/write its observation under one
/// cross-process lock. All observation writers share this lock, including batches.
/// The domain owns deduplication/refusal semantics; the store owns ordering and IO.
pub fn append_observation_if(
    paths: &StorePaths,
    mut obs: Observation,
    condition: impl FnOnce(&[Observation]) -> anyhow::Result<bool>,
) -> anyhow::Result<Option<Observation>> {
    let _guard = observation_guard(paths)?;
    let (existing, next) = observation_prefix(paths)?;
    if !condition(&existing)? {
        return Ok(None);
    }
    // Last point before an irreversible write: a secret that reaches the line
    // is in every future fold, packet and read.
    redact::scrub(&mut obs);
    stamp_session(&mut obs, |k| SystemEnv.get(k));
    obs.seq = next;
    let line = serde_json::to_string(&obs)?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.observations())?;
    writeln!(f, "{line}")?;
    Ok(Some(obs))
}

/// Append MANY observations with a single sequential pass.
///
/// `append_observation` re-`load_observations` per call — O(N²) on the log
/// size, which made a full observe of a ~4k-observation repo take minutes.
/// Loading once up front and assigning seq locally makes observe O(N).
pub fn append_observations(
    paths: &StorePaths,
    items: impl IntoIterator<Item = Observation>,
) -> anyhow::Result<Vec<Observation>> {
    append_observations_if(paths, items, |_| Ok(true))?.context("unconditional batch rejected")
}

/// Atomically check the observation prefix before appending a batch.
pub fn append_observations_if(
    paths: &StorePaths,
    items: impl IntoIterator<Item = Observation>,
    condition: impl FnOnce(&[Observation]) -> anyhow::Result<bool>,
) -> anyhow::Result<Option<Vec<Observation>>> {
    let _guard = observation_guard(paths)?;
    let (existing, mut seq) = observation_prefix(paths)?;
    if !condition(&existing)? {
        return Ok(None);
    }
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.observations())?;
    let mut out = Vec::new();
    for mut obs in items {
        redact::scrub(&mut obs);
        stamp_session(&mut obs, |k| SystemEnv.get(k));
        let s = seq;
        obs.seq = s;
        seq = s.checked_add(1).context("observation sequence exhausted")?;
        let line = serde_json::to_string(&obs)?;
        writeln!(f, "{line}")?;
        out.push(obs);
    }
    Ok(Some(out))
}

/// Append MANY events with a single sequential pass.
///
/// `append_event` used to reload the whole event log per call to find the next
/// seq — measured at 566 ms for 1000 events, superlinear. A first observe of a
/// large tree commits one event per changed file, so that shape needs a batch.
///
/// The load, the sequence assignment and the append are one critical section
/// under `events.lock`, exactly as observations are. Two concurrent writers
/// that each loaded the same last seq would otherwise both claim it.
pub fn append_events(
    paths: &StorePaths,
    items: impl IntoIterator<Item = Event>,
) -> anyhow::Result<Vec<Event>> {
    let _guard = append_guard(paths, &paths.event_lock(), "event")?;
    let existing = event_prefix(paths)?;
    let mut seq = existing.last().map(|e| e.seq + 1).unwrap_or(0);
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.events())?;
    let mut out = Vec::new();
    for mut ev in items {
        redact::scrub_event(&mut ev);
        ev.seq = seq;
        seq = seq.checked_add(1).context("event sequence exhausted")?;
        let line = serde_json::to_string(&ev)?;
        writeln!(f, "{line}")?;
        out.push(ev);
    }
    Ok(out)
}

/// Append one event, assigning the next monotonic seq.
///
/// Delegates to [`append_events`] so the single and batch paths cannot drift
/// apart on locking, torn-tail handling or redaction.
pub fn append_event(paths: &StorePaths, ev: Event) -> anyhow::Result<Event> {
    append_events(paths, [ev])?
        .pop()
        .context("event append produced no row")
}

/// Load the valid prefix of a JSONL log. Returns `(items, truncated)` where
/// `truncated` is true when a torn tail was skipped.
pub fn load_observations(path: &Path) -> (Vec<Observation>, bool) {
    load_prefix(path)
}

/// Authorization must not mistake an unreadable or incomplete log for public data.
pub fn load_observations_strict(path: &Path) -> anyhow::Result<Vec<Observation>> {
    let bytes = std::fs::read(path).context("cannot read observation authorization state")?;
    let (rows, truncated) = parse_prefix_bytes(&bytes);
    anyhow::ensure!(!truncated, "incomplete observation authorization state");
    Ok(rows)
}

/// Read a complete, bounded log for evidence pinning. A missing event log is
/// valid for an observation-only world; an unreadable or incomplete one isn't.
pub fn load_preview_log<T>(
    path: &Path,
    max_bytes: u64,
    allow_missing: bool,
) -> anyhow::Result<Vec<T>>
where
    T: serde::de::DeserializeOwned + Send,
{
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new())
        }
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "preview log is not a regular file"
    );
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= max_bytes,
        "preview log exceeds its byte cap"
    );
    let (rows, truncated) = parse_prefix_bytes(&bytes);
    anyhow::ensure!(!truncated, "incomplete preview log");
    Ok(rows)
}

/// Load the valid prefix of the event log.
pub fn load_events(path: &Path) -> (Vec<Event>, bool) {
    load_prefix(path)
}

/// Append-only event log consumer cursor.
/// Persisted per-consumer so independent consumers replay from their own
/// checkpoint — local analogue of a Redis Streams consumer group cursor.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct ConsumerCursor {
    pub consumer: String,
    pub seq: u64,
}

impl ConsumerCursor {
    pub fn new(consumer: impl Into<String>, seq: u64) -> Self {
        Self {
            consumer: consumer.into(),
            seq,
        }
    }
}

/// Persisted cursors per consumer name.
pub mod cursors {
    use std::collections::BTreeMap;
    use std::path::Path;

    #[derive(Default, serde::Serialize, serde::Deserialize)]
    pub struct CursorLog(BTreeMap<String, crate::ConsumerCursor>);

    impl CursorLog {
        pub fn load(root: &Path) -> Self {
            let p = crate::StorePaths::for_tree(root).cursors();
            let Ok(b) = std::fs::read_to_string(&p) else {
                return Self::default();
            };
            serde_json::from_str(&b).unwrap_or_default()
        }
        pub fn get(&self, consumer: &str) -> Option<&crate::ConsumerCursor> {
            self.0.get(consumer)
        }
        pub fn set(&mut self, consumer: &str, seq: u64) {
            self.0.insert(
                consumer.to_string(),
                crate::ConsumerCursor::new(consumer, seq),
            );
        }
        pub fn save(&self, root: &Path) -> anyhow::Result<()> {
            let p = crate::StorePaths::for_tree(root).cursors();
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(p, serde_json::to_string_pretty(self)?)?;
            Ok(())
        }
    }
}

/// Events with seq >= `from_seq` (exclusive boundary: from_seq is *last
/// consumed*). Returns the same valid-prefix semantics as `load_events`.
pub fn load_events_since(path: &Path, from_seq: u64) -> (Vec<Event>, bool) {
    let (all, truncated) = load_events(path);
    let filtered: Vec<Event> = all.into_iter().filter(|e| e.seq >= from_seq).collect();
    (filtered, truncated)
}

fn load_prefix<T>(path: &Path) -> (Vec<T>, bool)
where
    T: serde::de::DeserializeOwned + Send,
{
    let Ok(bytes) = std::fs::read(path) else {
        return (Vec::new(), false);
    };
    parse_prefix_bytes(&bytes)
}

fn parse_prefix_bytes<T>(bytes: &[u8]) -> (Vec<T>, bool)
where
    T: serde::de::DeserializeOwned + Send,
{
    if bytes.is_empty() {
        return (Vec::new(), false);
    }
    // One parse per thread instead of one per line on one thread. The log is
    // this repo's own 565 MB, and every command paid ~20 s to parse it in
    // sequence. Chunks are cut at newline boundaries so no line is split, and
    // results are concatenated in chunk order, which keeps the semantics of the
    // serial loop exactly: the first line that fails to parse ends the log.
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    let chunks = split_at_newlines(bytes, threads);

    let mut parts: Vec<(Vec<T>, bool)> = Vec::with_capacity(chunks.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(chunks.len());
        for chunk in &chunks {
            handles.push(scope.spawn(move || parse_chunk::<T>(chunk)));
        }
        for handle in handles {
            parts.push(handle.join().expect("log chunk parser panicked"));
        }
    });

    let mut items = Vec::new();
    let mut truncated = false;
    for (parsed, failed) in parts {
        items.extend(parsed);
        if failed {
            truncated = true;
            break;
        }
    }
    (items, truncated)
}

/// Byte ranges covering `bytes`, each ending just after a newline (except the
/// last). Empty ranges are dropped, so a file smaller than `parts` yields one.
fn split_at_newlines(bytes: &[u8], parts: usize) -> Vec<&[u8]> {
    let target = bytes.len().div_ceil(parts.max(1));
    let mut out = Vec::with_capacity(parts);
    let mut start = 0usize;
    while start < bytes.len() {
        let end = if out.len() + 1 == parts {
            bytes.len()
        } else {
            let want = (start + target).min(bytes.len());
            match bytes[want..].iter().position(|b| *b == b'\n') {
                Some(offset) => want + offset + 1,
                None => bytes.len(),
            }
        };
        out.push(&bytes[start..end]);
        start = end;
    }
    out
}

/// Parse every line of one chunk. `true` means a line failed, so this chunk is
/// the last one whose items count — the serial loader stops at the first bad
/// line and everything after it is dropped.
fn parse_chunk<T>(chunk: &[u8]) -> (Vec<T>, bool)
where
    T: serde::de::DeserializeOwned,
{
    let mut items = Vec::new();
    for line in chunk.split(|b| *b == b'\n') {
        let line = trim_ascii(line);
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice::<T>(line) {
            Ok(v) => items.push(v),
            Err(_) => return (items, true),
        }
    }
    (items, false)
}

fn trim_ascii(mut line: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = line {
        if first.is_ascii_whitespace() {
            line = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = line {
        if last.is_ascii_whitespace() {
            line = rest;
        } else {
            break;
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn strict_observation_reads_refuse_missing_or_incomplete_state() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("observations.jsonl");
        assert!(load_observations_strict(&path).is_err());
        let row = Observation::new("test", "file:a");
        std::fs::write(
            &path,
            format!("{}\n{{torn", serde_json::to_string(&row).unwrap()),
        )
        .unwrap();
        assert_eq!(
            load_observations(&path).0.len(),
            1,
            "legacy recovery remains available"
        );
        assert!(load_observations_strict(&path).is_err());
        std::fs::write(&path, serde_json::to_string(&row).unwrap()).unwrap();
        assert_eq!(load_observations_strict(&path).unwrap().len(), 1);
    }

    /// Session identity must ride in `props` and never replace `produced_by`,
    /// and an identity the caller set must survive the process environment.
    #[test]
    fn the_session_stamp_is_props_only_and_yields_to_the_caller() {
        let env = |k: &str| (k == "PHYSIS_SESSION_ID").then(|| " s7 ".to_string());

        let mut stamped = Observation::new("write_object", "file:a.rs").by("write_object");
        stamp_session(&mut stamped, env);
        assert_eq!(stamped.get("physis_session_id"), Some("s7"));
        assert_eq!(
            stamped.produced_by.as_deref(),
            Some("write_object"),
            "producer provenance must not be overwritten by session identity"
        );

        let mut explicit = Observation::new("mcp", "file:b.rs").prop("physis_session_id", "s9");
        stamp_session(&mut explicit, env);
        assert_eq!(
            explicit.get("physis_session_id"),
            Some("s9"),
            "a request-scoped id beats the process environment"
        );

        let mut unstamped = Observation::new("scan_fs", "file:c.rs");
        stamp_session(&mut unstamped, |_| None);
        assert_eq!(unstamped.get("physis_session_id"), None);
        let mut blank = Observation::new("scan_fs", "file:d.rs");
        stamp_session(&mut blank, |_| Some("  ".into()));
        assert_eq!(blank.get("physis_session_id"), None, "blank is absent");
    }

    #[test]
    fn blobs_dir_resolves_inside_the_store_root() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        assert_eq!(paths.blobs(), dir.path().join("blobs"));
        // Redirected store: blobs stay inside the override dir, not the tree.
        let tree = tempdir().unwrap();
        let redirected =
            StorePaths::resolve(tree.path(), Some(dir.path().as_os_str().to_os_string()));
        assert_eq!(redirected.blobs(), dir.path().join("blobs"));
        assert_ne!(redirected.blobs(), tree.path().join("blobs"));
    }

    #[test]
    fn conditional_batch_refuses_stale_prefix_without_appending() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        append_observation(&paths, Observation::new("test", "first")).unwrap();
        let written =
            append_observations_if(&paths, [Observation::new("test", "second")], |rows| {
                Ok(rows.is_empty())
            })
            .unwrap();
        assert!(written.is_none());
        assert_eq!(load_observations(&paths.observations()).0.len(), 1);
    }

    #[test]
    fn concurrent_single_batch_and_conditional_writers_share_ordering() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let barrier = barrier.clone();
                let paths = &paths;
                scope.spawn(move || {
                    barrier.wait();
                    append_observation_if(paths, Observation::new("test", "once"), |rows| {
                        Ok(!rows.iter().any(|o| o.subject == "once"))
                    })
                    .unwrap();
                    append_observation(paths, Observation::new("test", format!("single-{writer}")))
                        .unwrap();
                    append_observations(
                        paths,
                        [Observation::new("test", format!("batch-{writer}"))],
                    )
                    .unwrap();
                });
            }
        });
        let (rows, truncated) = load_observations(&paths.observations());
        assert!(!truncated);
        assert_eq!(rows.len(), 17);
        assert_eq!(rows.iter().filter(|o| o.subject == "once").count(), 1);
        assert_eq!(
            rows.iter().map(|o| o.seq).collect::<Vec<_>>(),
            (0..17).collect::<Vec<_>>()
        );
    }

    #[test]
    fn appending_never_hides_or_deletes_a_torn_tail() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        append_observation(&paths, Observation::new("test", "good")).unwrap();
        let mut file = OpenOptions::new()
            .append(true)
            .open(paths.observations())
            .unwrap();
        write!(file, "{{broken").unwrap();
        drop(file);
        let before = std::fs::read(paths.observations()).unwrap();
        assert!(append_observation(&paths, Observation::new("test", "lost")).is_err());
        assert!(append_observations(&paths, [Observation::new("test", "lost-batch")]).is_err());
        assert_eq!(std::fs::read(paths.observations()).unwrap(), before);
    }

    /// The event log had neither half of the observation log's protection:
    /// `append_events` assigned seqs from an unlocked load, and both event
    /// writers ignored the truncated flag. Either can bury every later row.
    #[test]
    fn event_appends_share_one_ordering_under_contention() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let event = |writer: usize| Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("test".into()),
            cause: format!("writer-{writer}"),
            delta: physis_kernel::Delta::default(),
            evidence: Vec::new(),
            provenance: None,
        };
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let barrier = barrier.clone();
                let paths = &paths;
                scope.spawn(move || {
                    barrier.wait();
                    // Single and batch paths must contend on the same lock.
                    append_event(paths, event(writer)).unwrap();
                    append_events(paths, [event(writer), event(writer)]).unwrap();
                });
            }
        });
        let (rows, truncated) = load_events(&paths.events());
        assert!(!truncated);
        assert_eq!(rows.len(), 24);
        assert_eq!(
            rows.iter().map(|e| e.seq).collect::<Vec<_>>(),
            (0..24).collect::<Vec<_>>(),
            "a duplicate or skipped sequence means two writers shared one slot"
        );
    }

    #[test]
    fn event_appends_refuse_a_torn_tail() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        append_event(
            &paths,
            Event {
                seq: 0,
                at: chrono::Utc::now(),
                actor: physis_kernel::ActorId("test".into()),
                cause: "good".into(),
                delta: physis_kernel::Delta::default(),
                evidence: Vec::new(),
                provenance: None,
            },
        )
        .unwrap();
        let mut file = OpenOptions::new()
            .append(true)
            .open(paths.events())
            .unwrap();
        write!(file, "{{broken").unwrap();
        drop(file);
        let before = std::fs::read(paths.events()).unwrap();
        let late = |cause: &str| Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("test".into()),
            cause: cause.into(),
            delta: physis_kernel::Delta::default(),
            evidence: Vec::new(),
            provenance: None,
        };
        assert!(append_event(&paths, late("lost")).is_err());
        assert!(append_events(&paths, [late("lost-batch")]).is_err());
        assert_eq!(std::fs::read(paths.events()).unwrap(), before);
    }

    /// tokensave `graph_branch`: one tree, several observable graphs. The
    /// explicit store directory still wins, and a branch name cannot walk out
    /// of the tree.
    #[test]
    fn branch_selects_a_store_under_the_tree() {
        let tree = Path::new("/tmp/some/tree");
        let branch = |b: &str| Some(std::ffi::OsString::from(b));
        assert_eq!(
            StorePaths::resolve_with_branch(tree, None, branch("pr-42")).root,
            PathBuf::from("/tmp/some/tree/.physis-next/branches/pr-42")
        );
        assert_eq!(
            StorePaths::resolve_with_branch(tree, None, branch("../../etc")).root,
            PathBuf::from("/tmp/some/tree/.physis-next/branches/.._.._etc"),
            "separators collapse to a single name: no traversal out of the store"
        );
        assert_eq!(
            StorePaths::resolve_with_branch(tree, None, branch("..")).root,
            PathBuf::from("/tmp/some/tree/.physis-next/branches/default")
        );
        assert_eq!(
            StorePaths::resolve_with_branch(
                tree,
                Some(std::ffi::OsString::from("/tmp/store")),
                branch("pr-42")
            )
            .root,
            PathBuf::from("/tmp/store"),
            "an explicit store directory wins over a branch"
        );
        assert_eq!(
            StorePaths::resolve_with_branch(tree, None, None).root,
            PathBuf::from("/tmp/some/tree/.physis-next")
        );
    }

    #[test]
    fn store_dir_defaults_to_tree_and_honours_the_override() {
        let tree = Path::new("/tmp/some/tree");
        // Default: the scanned tree owns its store.
        assert_eq!(
            StorePaths::resolve(tree, None).root,
            PathBuf::from("/tmp/some/tree/.physis-next")
        );
        // Empty override is treated as unset (a set-but-empty env var must not
        // silently relocate the store to "").
        assert_eq!(
            StorePaths::resolve(tree, Some(std::ffi::OsString::from(""))).root,
            PathBuf::from("/tmp/some/tree/.physis-next")
        );
        // Explicit override: the tree stays read-only, the store moves.
        assert_eq!(
            StorePaths::resolve(tree, Some(std::ffi::OsString::from("/tmp/store"))).root,
            PathBuf::from("/tmp/store")
        );
    }

    #[test]
    fn load_events_since_is_independent_and_replay_stable() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        paths.ensure().unwrap();
        // seq 0,1,2 appended
        for cause in ["a", "b", "c"] {
            let ev = Event {
                seq: 0,
                at: chrono::Utc::now(),
                actor: physis_kernel::ActorId("test:t".into()),
                cause: cause.into(),
                delta: physis_kernel::Delta::default(),
                evidence: vec![],
                provenance: None,
            };
            append_event(&paths, ev).unwrap();
        }
        // Two consumers from different checkpoints read independent ranges.
        let (lo, _) = load_events_since(&paths.events(), 0);
        let (mid, _) = load_events_since(&paths.events(), 1);
        assert_eq!(lo.len(), 3);
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0].seq, 1);
        // Replay stability: reload from disk, identical sequences.
        let (lo2, _) = load_events_since(&paths.events(), 0);
        let seqs = |v: &[Event]| v.iter().map(|e| e.seq).collect::<Vec<_>>();
        assert_eq!(seqs(&lo), seqs(&lo2));
        // Cursor persistence round-trips.
        let mut log = cursors::CursorLog::load(dir.path());
        log.set("pattern-detector", 2);
        log.save(dir.path()).unwrap();
        let log2 = cursors::CursorLog::load(dir.path());
        assert_eq!(log2.get("pattern-detector").map(|c| c.seq), Some(2));
        // independent consumer untouched
        assert!(log2.get("anomaly-detector").is_none());
    }

    /// A structured body must survive the scrub: the claim, trace and fixture
    /// readers parse `body` as JSON, and a plain-text audit suffix made every
    /// such record unreadable after a perfectly ordinary redaction.
    #[test]
    fn a_scrubbed_structured_body_still_round_trips_as_json() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let body = format!("{{\"text\":\"sk-{}\"}}", "a".repeat(30));
        let written = append_observation(
            &paths,
            physis_kernel::Observation::new("epistemic", "claim:review").with_body(body),
        )
        .unwrap();

        let (loaded, truncated) = load_observations(&paths.observations());
        assert!(!truncated);
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].body.contains("sk-"), "body: {}", loaded[0].body);
        assert_eq!(loaded[0].body, written.body);
        assert!(
            serde_json::from_str::<serde_json::Value>(&loaded[0].body).is_ok(),
            "structured body did not survive the scrub: {}",
            loaded[0].body
        );
    }

    #[test]
    fn append_events_assigns_consecutive_seqs_in_one_pass() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let event = |i: u64| physis_kernel::Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("test".into()),
            cause: format!("cause-{i}"),
            delta: physis_kernel::Delta::default(),
            evidence: vec![i],
            provenance: None,
        };

        let written = append_events(&paths, (0..50).map(event)).unwrap();
        assert_eq!(written.len(), 50);
        let (loaded, truncated) = load_events(&paths.events());
        assert!(!truncated);
        assert_eq!(loaded.len(), 50);
        assert_eq!(loaded.first().unwrap().seq, 0);
        assert_eq!(loaded.last().unwrap().seq, 49);

        // A second batch continues the sequence instead of restarting it.
        let more = append_events(&paths, vec![event(50)]).unwrap();
        assert_eq!(more[0].seq, 50);
    }

    /// Measurement, not a claim: `append_event` reloads the whole event log to
    /// find the next seq, so appending N events is quadratic. Phase 4 of
    /// docs/plans/2026-11-04-instance-contracts.md needs a number before it
    /// chooses between one event per observe and one per changed file.
    #[test]
    #[ignore]
    fn measure_append_event_cost() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let started = std::time::Instant::now();
        for i in 0..1000u64 {
            let event = physis_kernel::Event {
                seq: 0,
                at: chrono::Utc::now(),
                actor: physis_kernel::ActorId("measurement".into()),
                cause: "bench".into(),
                delta: physis_kernel::Delta::default(),
                evidence: vec![i],
                provenance: None,
            };
            append_event(&paths, event).unwrap();
            if i == 0 || i == 99 || i == 999 {
                eprintln!("after {} events: {:?}", i + 1, started.elapsed());
            }
        }
    }

    #[test]
    fn append_observation_records_a_routed_executor_receipt() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let obs = physis_kernel::Observation::new("exec", "executor:mirrord")
            .with_body("caps: process.local, network.cluster");
        let written = append_observation(&paths, obs).unwrap();
        assert_eq!(written.source.0, "exec");
        assert_eq!(written.subject, "executor:mirrord");
        assert!(written.body.contains("process.local"));
        // Re-load and confirm the receipt is durable in the observation log so
        // the Live spine can surface it.
        let (loaded, _) = load_observations(&paths.observations());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].subject, "executor:mirrord");
    }

    /// The parallel loader must keep the serial contract: order preserved, and a
    /// torn line ends the log (everything after it is dropped, `truncated` is
    /// true). Enough lines to span every chunk boundary.
    #[test]
    fn a_parallel_load_keeps_order_and_stops_at_the_first_bad_line() {
        let dir = tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        paths.ensure().unwrap();
        let mut lines: Vec<String> = (1..=60u64)
            .map(|seq| {
                let mut o = Observation::new("test", format!("s{seq}"));
                o.seq = seq;
                serde_json::to_string(&o).unwrap()
            })
            .collect();
        std::fs::write(paths.observations(), lines.join("\n") + "\n").unwrap();

        let (all, truncated) = load_observations(&paths.observations());
        assert!(!truncated);
        assert_eq!(all.len(), 60);
        let seqs: Vec<u64> = all.iter().map(|o| o.seq).collect();
        assert_eq!(seqs, (1..=60).collect::<Vec<u64>>(), "order must survive");

        // A torn line in the middle: 20 good, one bad, 40 good.
        lines.insert(20, "{\"torn\":".to_string());
        std::fs::write(paths.observations(), lines.join("\n") + "\n").unwrap();
        let (prefix, truncated) = load_observations(&paths.observations());
        assert!(truncated, "a torn line marks the log truncated");
        assert_eq!(prefix.len(), 20, "everything after the bad line is dropped");
        assert_eq!(prefix.last().map(|o| o.seq), Some(20));
    }
}
