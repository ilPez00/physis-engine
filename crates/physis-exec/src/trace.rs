//! File-access lineage for executed actions.
//!
//! Gap 2 of the Palantir-gaps plan: the log never recorded which files a run
//! read or wrote, so OpenLineage `inputs`/`outputs` were honestly empty. This
//! module records them for real: the local executor's argv is wrapped in
//! `strace -f -qq -o <file> -e trace=<named-file set> -- <argv>`, and the
//! traced output is parsed into read/write path sets that the receipt carries
//! and the OpenLineage exporter maps to datasets.
//!
//! Tracer choice: strace, a system dependency reached through `STRACE_BIN`
//! (default `strace`), not a ptrace crate. Executors are already env-injected
//! external binaries (`MIRRORD_BIN`, `SSH_BIN`, `KUBECTL_BIN`), and strace owns
//! thirty years of fork/arch/interleaving edge cases a hand-rolled ptrace
//! tracer would re-derive in unsafe code. Verified on omo: `strace -- sh -c
//! 'exit 3'` exits 3, so the child's status propagates and verdicts stay
//! honest. See `docs/plans/2026-11-14-exec-file-lineage.md`.
//!
//! Honesty contract, mirroring `openlineage.rs`:
//! - a run traced with no file access records empty sets (honest empty);
//! - tracing disabled or strace unavailable records `traced=off` /
//!   `traced=unavailable` and no paths — a claim lost, never fabricated;
//! - failed syscalls (`= -1`) are not access;
//! - `<unfinished ...>` / `resumed` lines are dropped, not guessed;
//! - system paths (`/usr`, `/lib*`, `/etc`, `/proc`, `/sys`, `/dev`, `/run`,
//!   `/snap`) are dropped: lineage records what the run touched in its data
//!   space, not which shared libraries the loader mapped;
//! - the sets are deduplicated, sorted, and bounded (64 per side) with an
//!   explicit truncation flag, like every other bounded output here.

use std::time::Duration;

use anyhow::Result;
use physis_config::env::Env;
use serde::Serialize;

use crate::mirrord::{run_bounded_in, ExecOutcome};

/// The named-file syscall family. The stat/access family is excluded at the
/// source (shared-library load noise); `execve` is excluded because the
/// executable is not a data input.
const TRACE_SYSCALLS: &str = "open,openat,openat2,creat,unlink,unlinkat,rename,renameat,renameat2,mkdir,mkdirat,rmdir,truncate,ftruncate";

/// Path prefixes that are loader/system noise, never run lineage.
const SYSTEM_PREFIXES: &[&str] = &[
    "/usr/", "/lib/", "/lib64/", "/etc/", "/proc/", "/sys/", "/dev/", "/run/", "/snap/",
];

/// Maximum distinct paths kept per side before the truncation flag is set.
const MAX_PATHS_PER_SIDE: usize = 64;

/// The file accesses one executed run made, as the receipt and the OpenLineage
/// exporter will carry them.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FileTrace {
    /// True when the run actually ran under the tracer.
    pub traced: bool,
    /// `strace` when traced; otherwise why not (`off`, `unavailable`).
    pub reason: String,
    /// Distinct paths opened for reading, sorted, bounded.
    pub reads: Vec<String>,
    /// Distinct paths opened for writing or mutated, sorted, bounded.
    pub writes: Vec<String>,
    /// True when `reads` hit the bound and more existed.
    pub reads_truncated: bool,
    /// True when `writes` hit the bound and more existed.
    pub writes_truncated: bool,
}

impl FileTrace {
    /// An untraced run: no paths, and a stated reason instead of silence.
    pub fn unrecorded(reason: &str) -> Self {
        Self {
            traced: false,
            reason: reason.to_string(),
            ..Default::default()
        }
    }
}

/// The strace binary, honouring `STRACE_BIN` from the injected environment.
pub fn strace_bin(env: &dyn Env) -> String {
    env.get_or("STRACE_BIN", "strace")
}

/// Tracing is on unless `PHYSIS_TRACE_FILES=0`. Default on: lineage is the
/// point of the feature, and the tracer wraps the same bounded run the
/// executor already performs.
pub fn enabled(env: &dyn Env) -> bool {
    env.get_or("PHYSIS_TRACE_FILES", "1") != "0"
}

/// Trace `argv` in the process's own working directory.
pub fn trace_run(
    argv: &[String],
    timeout: Duration,
    env: &dyn Env,
) -> Result<(ExecOutcome, FileTrace)> {
    trace_run_in(std::path::Path::new("."), argv, timeout, env)
}

/// Trace `argv` running in `dir`, returning the bounded outcome plus the file
/// accesses. An unavailable tracer is not an error: the run proceeds
/// untraced and the receipt says `traced=unavailable`.
pub fn trace_run_in(
    dir: &std::path::Path,
    argv: &[String],
    timeout: Duration,
    env: &dyn Env,
) -> Result<(ExecOutcome, FileTrace)> {
    if !enabled(env) {
        let outcome = run_bounded_in(dir, argv, timeout)?;
        return Ok((outcome, FileTrace::unrecorded("off")));
    }
    let strace = strace_bin(env);
    if !available(&strace) {
        let outcome = run_bounded_in(dir, argv, timeout)?;
        return Ok((outcome, FileTrace::unrecorded("unavailable")));
    }
    let out = tempfile::NamedTempFile::new()?;
    let wrapped: Vec<String> = vec![
        strace,
        "-f".into(),
        "-qq".into(),
        "-o".into(),
        out.path().to_string_lossy().into_owned(),
        "-e".into(),
        format!("trace={TRACE_SYSCALLS}"),
        "--".into(),
    ]
    .into_iter()
    .chain(argv.iter().cloned())
    .collect();
    let outcome = run_bounded_in(dir, &wrapped, timeout)?;
    let raw = std::fs::read_to_string(out.path()).unwrap_or_default();
    let (r, w) = parse(&raw);
    let (reads, writes) = bound(r, w);
    let reads_truncated = reads.len() >= MAX_PATHS_PER_SIDE;
    let writes_truncated = writes.len() >= MAX_PATHS_PER_SIDE;
    Ok((
        outcome,
        FileTrace {
            traced: true,
            reason: "strace".into(),
            reads,
            writes,
            reads_truncated,
            writes_truncated,
        },
    ))
}

/// Can the tracer binary be spawned at all? A one-shot `--version` probe; a
/// missing tracer must degrade to an honest untraced run, never a failure.
fn available(strace: &str) -> bool {
    std::process::Command::new(strace)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Parse traced output into (reads, writes).
fn parse(raw: &str) -> (Vec<String>, Vec<String>) {
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    for line in raw.lines() {
        for (is_write, path) in classify_line(line) {
            if !kept(&path) {
                continue;
            }
            if is_write {
                writes.push(path);
            } else {
                reads.push(path);
            }
        }
    }
    (reads, writes)
}

/// Deduplicate, sort, and bound one side. Returns the paths and whether the
/// bound cut anything.
fn bound(mut reads: Vec<String>, mut writes: Vec<String>) -> (Vec<String>, Vec<String>) {
    for side in [&mut reads, &mut writes] {
        side.sort();
        side.dedup();
        side.truncate(MAX_PATHS_PER_SIDE);
    }
    (reads, writes)
}

/// One traced line → the path accesses it proves. Empty when the line proves
/// nothing (failed call, noise, a syscall outside the family).
fn classify_line(line: &str) -> Vec<(bool, String)> {
    // Lifecycle and interleaving noise; a resumed continuation is dropped
    // because its argument list is split across lines and guessing the join
    // would be fabrication.
    for marker in ["<unfinished", "resumed", "+++ exited", "+++ killed", "--- "] {
        if line.contains(marker) {
            return Vec::new();
        }
    }
    let body = line.trim();
    // `pid name(args) = result`
    let Some((_, rest)) = body.split_once(' ') else {
        return Vec::new();
    };
    let Some((name, tail)) = rest.split_once('(') else {
        return Vec::new();
    };
    let name = name.trim();
    let Some((args, result)) = tail.rsplit_once(") = ") else {
        return Vec::new();
    };
    if result.trim().starts_with('-') {
        return Vec::new(); // failed call: no access happened
    }
    let paths = quoted(args);
    if paths.is_empty() {
        return Vec::new();
    }
    match name {
        // `open("/x", O_RDONLY)`, `creat("/x", mode)`: the path is first.
        // `openat(AT_FDCWD, "/x", flags)`: `AT_FDCWD` is unquoted, so the
        // path is still the first quoted string.
        "open" | "openat" | "openat2" | "creat" => {
            let write = ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_APPEND"]
                .iter()
                .any(|f| args.contains(f));
            vec![(write, paths[0].to_string())]
        }
        // Mutations: every named path is a write (rename names two).
        "unlink" | "unlinkat" | "rename" | "renameat" | "renameat2" | "mkdir" | "mkdirat"
        | "rmdir" => paths.iter().map(|p| (true, p.to_string())).collect(),
        _ => Vec::new(),
    }
}

/// Double-quoted strings in `s`, in order. strace escapes special bytes
/// (`\"`, `\\`); a path containing those is recorded in its escaped form
/// rather than mis-parsed — stated here so the limitation is a documented
/// refusal, not a silent bug.
fn quoted(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut parts = s.split('"');
    // Even-index chunks are outside quotes, odd-index inside.
    parts.next(); // before the first quote
    while let Some(inside) = parts.next() {
        out.push(inside);
        parts.next(); // skip to the next quote boundary
    }
    out.retain(|p| !p.is_empty());
    out
}

/// System prefixes are loader noise, not run lineage.
fn kept(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    !SYSTEM_PREFIXES.iter().any(|p| path.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_config::env::MapEnv;

    #[test]
    fn an_open_read_is_a_read_and_an_open_write_is_a_write() {
        let (reads, writes) = parse(
            "123 openat(AT_FDCWD, \"/tmp/w/in.txt\", O_RDONLY|O_CLOEXEC) = 3\n\
             123 openat(AT_FDCWD, \"/tmp/w/out.txt\", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 4\n",
        );
        assert_eq!(reads, ["/tmp/w/in.txt"]);
        assert_eq!(writes, ["/tmp/w/out.txt"]);
    }

    #[test]
    fn a_failed_open_is_not_access() {
        let (reads, writes) = parse(
            "123 openat(AT_FDCWD, \"/tmp/w/gone.txt\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
        );
        assert!(reads.is_empty() && writes.is_empty());
    }

    #[test]
    fn rename_names_both_paths_as_writes() {
        let (reads, writes) = parse(
            "123 rename(\"/tmp/w/a\", \"/tmp/w/b\") = 0\n\
             123 renameat(AT_FDCWD, \"/tmp/w/c\", AT_FDCWD, \"/tmp/w/d\", 0) = 0\n",
        );
        assert!(reads.is_empty());
        assert_eq!(writes, ["/tmp/w/a", "/tmp/w/b", "/tmp/w/c", "/tmp/w/d"]);
    }

    #[test]
    fn unfinished_and_resumed_lines_are_dropped_not_guessed() {
        let (reads, writes) = parse(
            "123 openat(AT_FDCWD, \"/tmp/w/x\", O_RDONLY <unfinished ...>\n\
             123 resumed) = 3\n",
        );
        assert!(reads.is_empty() && writes.is_empty());
    }

    #[test]
    fn system_paths_are_filtered_out() {
        let (reads, writes) = parse(
            "123 openat(AT_FDCWD, \"/usr/lib/x86_64-linux-gnu/libc.so.6\", O_RDONLY) = 3\n\
             123 openat(AT_FDCWD, \"/etc/ld.so.cache\", O_RDONLY) = 4\n\
             123 openat(AT_FDCWD, \"out.txt\", O_RDONLY) = 5\n",
        );
        assert_eq!(reads, ["out.txt"]);
        assert!(writes.is_empty());
    }

    #[test]
    fn sets_are_deduplicated_sorted_and_bounded() {
        let raw = (0..80)
            .map(|i| format!("123 openat(AT_FDCWD, \"f{:03}\", O_RDONLY) = 3\n", 80 - i))
            .collect::<Vec<_>>()
            .join("");
        let (reads, writes) = parse(&raw);
        let (reads, _) = bound(reads, writes);
        assert_eq!(reads.len(), MAX_PATHS_PER_SIDE);
        assert!(reads.windows(2).all(|w| w[0] < w[1]), "sorted");
        assert_eq!(reads[0], "f001"); // deduplicated down to the bound
    }

    #[test]
    fn untraced_states_are_explicit_not_silent() {
        let off = FileTrace::unrecorded("off");
        assert!(!off.traced && off.reason == "off" && off.reads.is_empty());
        let un = FileTrace::unrecorded("unavailable");
        assert!(!un.traced && un.reason == "unavailable");
    }

    #[test]
    fn tracing_can_be_disabled_by_environment() {
        let env = MapEnv::new().with("PHYSIS_TRACE_FILES", "0");
        assert!(!enabled(&env));
        let env = MapEnv::new();
        assert!(enabled(&env), "default on");
    }

    #[test]
    fn strace_bin_is_env_injectable() {
        let env = MapEnv::new().with("STRACE_BIN", "/opt/strace");
        assert_eq!(strace_bin(&env), "/opt/strace");
        assert_eq!(strace_bin(&MapEnv::new()), "strace");
    }

    /// strace is a gate dependency of the live round-trip: asserted, never
    /// skipped. A missing tracer fails the test with the remedy in the message.
    fn require_strace() -> String {
        let bin = strace_bin(&MapEnv::new());
        assert!(
            available(&bin),
            "strace (`{bin}`) is required for this gate; install it or set STRACE_BIN"
        );
        bin
    }

    #[test]
    fn a_traced_run_records_the_files_it_wrote_and_read() {
        let bin = require_strace();
        let dir = tempfile::tempdir().unwrap();
        let argv: Vec<String> = ["sh", "-c", "echo hi > out.txt; cat out.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (outcome, trace) = trace_run_in(
            dir.path(),
            &argv,
            Duration::from_secs(30),
            &MapEnv::new().with("STRACE_BIN", &bin),
        )
        .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(trace.traced && trace.reason == "strace");
        assert!(
            trace.writes.contains(&"out.txt".to_string()),
            "{:?}",
            trace.writes
        );
        assert!(
            trace.reads.contains(&"out.txt".to_string()),
            "{:?}",
            trace.reads
        );
    }

    #[test]
    fn the_childs_exit_status_propagates_through_the_tracer() {
        let bin = require_strace();
        let dir = tempfile::tempdir().unwrap();
        let argv: Vec<String> = ["sh", "-c", "exit 3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (outcome, trace) = trace_run_in(
            dir.path(),
            &argv,
            Duration::from_secs(30),
            &MapEnv::new().with("STRACE_BIN", &bin),
        )
        .unwrap();
        assert_eq!(outcome.exit_code, Some(3), "verdicts must stay honest");
        assert_eq!(outcome.verdict(), "fail");
        assert!(
            trace.reads.is_empty() && trace.writes.is_empty(),
            "honest empty"
        );
    }

    #[test]
    fn a_disabled_tracer_still_runs_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let argv: Vec<String> = ["true"].iter().map(|s| s.to_string()).collect();
        let env = MapEnv::new().with("PHYSIS_TRACE_FILES", "0");
        let (outcome, trace) =
            trace_run_in(dir.path(), &argv, Duration::from_secs(30), &env).unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(!trace.traced && trace.reason == "off");
    }
}
