//! mirrord adapter: safe config generation + argv construction + spawn.
//!
//! mirrord-specific domain logic lives here — never in `physis-kernel`
//! (capability semantics/receipts) and never in the MCP protocol layer
//! (a thin projection over the same plan/run implementation).
//!
//! Safety defaults, in order of the product brief:
//! - incoming traffic is OFF unless explicitly required;
//! - remote environment values are enabled only when the action requires
//!   `environment.target`;
//! - target filesystem is READ-only unless `filesystem.target.write` is
//!   required;
//! - outgoing TCP/UDP + DNS are enabled only when cluster network is required;
//! - incoming `steal` is refused unless scoped by an HTTP header filter and
//!   explicit ports — never steal all traffic by default;
//! - HTTP filtering is scoped per session via the W3C `baggage` header:
//!   `baggage: mirrord-session=<session-key>`.
//!
//! The generated config never contains secrets: env mirroring is a boolean
//! feature switch, values are supplied by the target at runtime.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use physis_config::env::Env;
use serde::{Deserialize, Serialize};

/// Incoming traffic handling for a mirrord session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncomingMode {
    /// No incoming traffic is mirrored/stolen (default, safe).
    #[default]
    Off,
    /// Filtered steal: only requests carrying the session baggage header are
    /// routed to the local process.
    Steal,
}

/// Everything needed to generate one mirrord session config.
#[derive(Debug, Clone, Default)]
pub struct MirrordConfigRequest {
    /// Kubernetes target, `deployment/demo-api` or `deployment/demo-api@ns`.
    pub target: String,
    /// Incoming traffic mode.
    pub incoming_mode: IncomingMode,
    /// Ports to steal/filter when incoming mode is `Steal` (required then).
    pub incoming_ports: Vec<u16>,
    /// Session key for baggage-based request isolation. Generated when absent.
    pub session_key: Option<String>,
    /// Enable target environment variables (`environment.target` required).
    pub needs_env: bool,
    /// Enable outgoing TCP/UDP + DNS (cluster network required).
    pub needs_outgoing: bool,
    /// Enable target filesystem read.
    pub needs_fs_read: bool,
    /// Enable target filesystem write (implies read).
    pub needs_fs_write: bool,
}

/// The mirrord binary name, honouring `MIRRORD_BIN` from the injected
/// environment.
pub fn bin(env: &dyn Env) -> String {
    env.get_or("MIRRORD_BIN", "mirrord")
}

/// Resolve the mirrord binary and verify it answers `--version`.
///
/// Fails closed and loud: a missing binary is an explicit diagnostic, never a
/// silent fallback to plain local execution.
pub fn resolve_binary(env: &dyn Env) -> Result<(String, String)> {
    let bin = bin(env);
    let out = Command::new(&bin)
        .arg("--version")
        .output()
        .with_context(|| {
            format!("mirrord binary `{bin}` not found on PATH (set MIRRORD_BIN or install mirrord)")
        })?;
    if !out.status.success() {
        anyhow::bail!(
            "`{bin} --version` failed with status {:?}",
            out.status.code()
        );
    }
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((bin, version))
}

/// Split `deployment/demo-api@physis-loop` into (target, namespace).
pub fn split_target(target: &str) -> (String, String) {
    match target.split_once('@') {
        Some((t, ns)) => (t.to_string(), ns.to_string()),
        None => (target.to_string(), String::new()),
    }
}

/// Generate a unique session key for request isolation.
pub fn new_session_key() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Filename of the config written alongside a plan (kept for disclosure).
pub const CONFIG_FILE_NAME: &str = "mirrord.json";

/// Build the safe mirrord session config.
///
/// Refuses `Steal` without explicit ports (and therefore without the generated
/// header filter): filtered steal is the only steal this adapter will emit.
pub fn generate_config(req: &MirrordConfigRequest) -> Result<(serde_json::Value, Option<String>)> {
    if req.target.trim().is_empty() {
        anyhow::bail!("mirrord target is required (e.g. deployment/demo-api@namespace)");
    }

    let mut feature = serde_json::Map::new();

    // Filesystem: write implies read; read only when requested.
    if req.needs_fs_write {
        feature.insert("fs".into(), serde_json::Value::String("write".into()));
    } else if req.needs_fs_read {
        feature.insert("fs".into(), serde_json::Value::String("read".into()));
    }

    // Environment: boolean switch only — values come from the target at runtime.
    if req.needs_env {
        feature.insert("env".into(), serde_json::Value::Bool(true));
    }

    let mut network = serde_json::Map::new();

    let mut session_key = None;
    match req.incoming_mode {
        IncomingMode::Off => {}
        IncomingMode::Steal => {
            if req.incoming_ports.is_empty() {
                anyhow::bail!(
                    "incoming steal requires explicit ports (--incoming-port); refusing to steal unfiltered traffic"
                );
            }
            let key = req.session_key.clone().unwrap_or_else(new_session_key);
            // Scoped per session: only requests already tagged with our
            // baggage session key are stolen. This is the filter that makes
            // steal safe by default.
            let header_filter = format!("^baggage: .*mirrord-session={key}.*$");
            let ports: Vec<serde_json::Value> = req
                .incoming_ports
                .iter()
                .map(|p| serde_json::Value::from(*p))
                .collect();
            network.insert(
                "incoming".into(),
                serde_json::json!({
                    "mode": "steal",
                    "ports": ports,
                    "http_filter": {
                        "header_filter": header_filter,
                        "ports": ports,
                    }
                }),
            );
            session_key = Some(key);
        }
    }

    if req.needs_outgoing {
        network.insert(
            "outgoing".into(),
            serde_json::json!({ "tcp": true, "udp": true }),
        );
        network.insert("dns".into(), serde_json::json!({ "enabled": true }));
    }

    if !network.is_empty() {
        feature.insert("network".into(), serde_json::Value::Object(network));
    }

    let mut cfg = serde_json::Map::new();
    cfg.insert(
        "target".into(),
        serde_json::Value::String(req.target.clone()),
    );
    if let Some(key) = &session_key {
        // mirrord substitutes `{{ key }}` in filters for the session key.
        cfg.insert("key".into(), serde_json::Value::String(key.clone()));
    }
    cfg.insert("feature".into(), serde_json::Value::Object(feature));

    let cfg = serde_json::Value::Object(cfg);
    validate_config(&cfg)?;
    Ok((cfg, session_key))
}

/// Validate a mirrord config before it is written or executed.
///
/// Invariants:
/// - `incoming.mode == "steal"` must carry an `http_filter` with a non-empty
///   `header_filter` and non-empty `ports` (filtered steal only);
/// - `incoming.mode` (when present) must be one of `off|steal`.
pub fn validate_config(cfg: &serde_json::Value) -> Result<()> {
    let incoming = cfg
        .pointer("/feature/network/incoming")
        .and_then(|v| v.as_object());
    let Some(incoming) = incoming else {
        return Ok(());
    };
    let mode = incoming
        .get("mode")
        .and_then(|m| m.as_str())
        .unwrap_or("off");
    match mode {
        "off" => {}
        "steal" => {
            let filter = incoming
                .get("http_filter")
                .and_then(|f| f.as_object())
                .context("incoming steal requires an http_filter (refusing unfiltered steal)")?;
            let header = filter
                .get("header_filter")
                .and_then(|h| h.as_str())
                .unwrap_or("");
            if header.is_empty() {
                anyhow::bail!("incoming steal requires a non-empty http_filter.header_filter");
            }
            let filter_ports = filter
                .get("ports")
                .and_then(|p| p.as_array())
                .map(|p| p.len())
                .unwrap_or(0);
            if filter_ports == 0 {
                anyhow::bail!("incoming steal requires explicit non-empty ports");
            }
        }
        other => anyhow::bail!("unsupported incoming mode `{other}` (off|steal)"),
    }
    Ok(())
}

/// Write the config into `dir`, returning the config path.
pub fn write_config(cfg: &serde_json::Value, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(CONFIG_FILE_NAME);
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    Ok(path)
}

/// Construct the mirrord argv. The local program stays the executable and
/// its argument order is preserved exactly.
pub fn argv(bin: &str, config: &Path, target: &str, command: &[String]) -> Vec<String> {
    let (tpath, ns) = split_target(target);
    let mut argv = vec![
        bin.to_string(),
        "exec".to_string(),
        "-f".to_string(),
        config.to_string_lossy().into_owned(),
        "-t".to_string(),
        tpath,
    ];
    if !ns.is_empty() {
        argv.push("-n".to_string());
        argv.push(ns);
    }
    argv.push("--".to_string());
    argv.extend(command.iter().cloned());
    argv
}

const OUTPUT_LIMIT_BYTES: usize = 8 * 1024;

fn read_bounded<R: Read>(mut r: R, limit: usize) -> (String, bool) {
    let mut buf = [0u8; 4096];
    let mut kept = Vec::new();
    let mut truncated = false;
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                truncated |= n > limit.saturating_sub(kept.len());
                if kept.len() < limit {
                    let remaining = limit - kept.len();
                    kept.extend_from_slice(&buf[..n.min(remaining)]);
                }
                // Keep draining past the limit so the child never blocks on a
                // full pipe; the excess is intentionally discarded.
            }
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), truncated)
}

/// Outcome of a bounded execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecOutcome {
    /// argv actually executed (argv[0] = binary).
    pub argv: Vec<String>,
    /// Exit code when the process exited normally.
    pub exit_code: Option<i32>,
    /// Bounded stdout.
    pub stdout: String,
    /// Bounded stderr.
    pub stderr: String,
    #[serde(default)]
    pub stdout_truncated: bool,
    #[serde(default)]
    pub stderr_truncated: bool,
    /// True when the process was killed on timeout.
    pub timed_out: bool,
}

impl ExecOutcome {
    /// Deterministic pass/fail verdict from the process result only.
    pub fn verdict(&self) -> &'static str {
        if self.timed_out {
            "fail"
        } else if self.exit_code == Some(0) {
            "pass"
        } else {
            "fail"
        }
    }
}

/// Run an argv with bounded output capture and a hard timeout, in `dir`.
///
/// The working directory is explicit because a bounded action loop runs
/// verifiers inside a worktree, not wherever the caller happened to type.
pub fn run_bounded_in(
    dir: &std::path::Path,
    argv: &[String],
    timeout: Duration,
) -> Result<ExecOutcome> {
    if argv.is_empty() {
        anyhow::bail!("no command to execute");
    }
    let mut child = Command::new(&argv[0])
        .current_dir(dir)
        .args(&argv[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to spawn `{}`", argv[0]))?;

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_thread = std::thread::spawn(move || read_bounded(stdout, OUTPUT_LIMIT_BYTES));
    let err_thread = std::thread::spawn(move || read_bounded(stderr, OUTPUT_LIMIT_BYTES));

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let exit_code;
    loop {
        match child.try_wait()? {
            Some(status) => {
                exit_code = status.code();
                break;
            }
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    exit_code = None;
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    let (stdout, stdout_truncated) = out_thread.join().unwrap_or_default();
    let (stderr, stderr_truncated) = err_thread.join().unwrap_or_default();
    Ok(ExecOutcome {
        argv: argv.to_vec(),
        exit_code,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        timed_out,
    })
}

/// Run an argv in the process's current directory. Kept as the named entry
/// point every existing caller uses.
pub fn run_bounded(argv: &[String], timeout: Duration) -> Result<ExecOutcome> {
    run_bounded_in(std::path::Path::new("."), argv, timeout)
}

/// Execute `command` through mirrord against `target`.
///
/// The caller owns the plan; this function only materializes it:
/// resolve binary -> write config -> build argv -> bounded run.
pub fn run(
    target: &str,
    config: &serde_json::Value,
    config_dir: &Path,
    command: &[String],
    timeout: Duration,
    env: &dyn Env,
) -> Result<ExecOutcome> {
    if command.is_empty() {
        anyhow::bail!("no command to execute (everything after `--`)");
    }
    let (bin, _version) = resolve_binary(env)?;
    let path = write_config(config, config_dir)?;
    let argv = argv(&bin, &path, target, command);
    run_bounded(&argv, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn base_request() -> MirrordConfigRequest {
        MirrordConfigRequest {
            target: "deployment/demo-api@physis-loop".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn empty_target_is_refused() {
        let req = MirrordConfigRequest::default();
        assert!(generate_config(&req).is_err());
    }

    #[test]
    fn default_config_is_safe_minimal() {
        let (cfg, key) = generate_config(&base_request()).unwrap();
        assert!(key.is_none(), "no session key without incoming steal");
        assert_eq!(cfg["target"], "deployment/demo-api@physis-loop");
        // Nothing borrowed beyond the target string.
        assert!(cfg.pointer("/feature/network").is_none());
        assert!(cfg.pointer("/feature/env").is_none());
        assert!(cfg.pointer("/feature/fs").is_none());
    }

    #[test]
    fn needed_features_appear_in_the_config() {
        let req = MirrordConfigRequest {
            needs_env: true,
            needs_outgoing: true,
            needs_fs_read: true,
            ..base_request()
        };
        let (cfg, _) = generate_config(&req).unwrap();
        assert_eq!(cfg["feature"]["fs"], "read");
        assert_eq!(cfg["feature"]["env"], true);
        assert_eq!(cfg["feature"]["network"]["outgoing"]["tcp"], true);
        assert_eq!(cfg["feature"]["network"]["dns"]["enabled"], true);
        assert!(cfg["feature"]["network"].get("incoming").is_none());
    }

    #[test]
    fn fs_write_implies_read_semantics() {
        let req = MirrordConfigRequest {
            needs_fs_write: true,
            ..base_request()
        };
        let (cfg, _) = generate_config(&req).unwrap();
        assert_eq!(cfg["feature"]["fs"], "write");
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn incoming_steal_requires_explicit_ports() {
        let req = MirrordConfigRequest {
            incoming_mode: IncomingMode::Steal,
            incoming_ports: vec![],
            ..base_request()
        };
        let err = generate_config(&req).unwrap_err().to_string();
        assert!(
            err.contains("incoming steal requires explicit ports"),
            "got: {err}"
        );
    }

    #[test]
    fn incoming_steal_generates_baggage_scoped_filter() {
        let req = MirrordConfigRequest {
            incoming_mode: IncomingMode::Steal,
            incoming_ports: vec![8080],
            session_key: Some("sess-123".to_string()),
            ..base_request()
        };
        let (cfg, key) = generate_config(&req).unwrap();
        assert_eq!(key.as_deref(), Some("sess-123"));
        assert_eq!(cfg["key"], "sess-123");
        assert_eq!(cfg["feature"]["network"]["incoming"]["mode"], "steal");
        assert_eq!(cfg["feature"]["network"]["incoming"]["ports"][0], 8080);
        let header = cfg["feature"]["network"]["incoming"]["http_filter"]["header_filter"]
            .as_str()
            .unwrap();
        assert!(
            header.contains("baggage"),
            "filter must target the baggage header: {header}"
        );
        assert!(
            header.contains("mirrord-session=sess-123"),
            "filter must scope to the session key: {header}"
        );
    }

    #[test]
    fn generated_config_always_parses_and_validates() {
        let req = MirrordConfigRequest {
            needs_env: true,
            needs_outgoing: true,
            needs_fs_write: true,
            incoming_mode: IncomingMode::Steal,
            incoming_ports: vec![8080, 9090],
            ..base_request()
        };
        let (cfg, _) = generate_config(&req).unwrap();
        let text = serde_json::to_string(&cfg).unwrap();
        let reparsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed, cfg, "config must round-trip through JSON");
        assert!(validate_config(&reparsed).is_ok());
    }

    #[test]
    fn unfiltered_steal_config_is_refused() {
        let bad = serde_json::json!({
            "target": "deployment/x",
            "feature": { "network": { "incoming": { "mode": "steal", "ports": [8080] } } }
        });
        let err = validate_config(&bad).unwrap_err().to_string();
        assert!(err.contains("http_filter"), "got: {err}");
    }

    #[test]
    fn steal_without_ports_in_filter_is_refused() {
        let bad = serde_json::json!({
            "target": "deployment/x",
            "feature": { "network": { "incoming": {
                "mode": "steal",
                "ports": [8080],
                "http_filter": { "header_filter": "^baggage: .*x.*$" }
            } } }
        });
        let err = validate_config(&bad).unwrap_err().to_string();
        assert!(err.contains("ports"), "got: {err}");
    }

    #[test]
    fn unknown_incoming_mode_is_refused() {
        let bad = serde_json::json!({
            "target": "deployment/x",
            "feature": { "network": { "incoming": { "mode": "mirror-all" } } }
        });
        assert!(validate_config(&bad).is_err());
    }

    #[test]
    fn argv_preserves_command_order_and_places_flags_first() {
        let cmd = vec![
            "cargo".to_string(),
            "run".to_string(),
            "--bin".to_string(),
            "demo-api".to_string(),
        ];
        let argv = argv(
            "mirrord",
            Path::new("/tmp/cfg.json"),
            "deploy/api@ns-1",
            &cmd,
        );
        assert_eq!(
            argv,
            vec![
                "mirrord",
                "exec",
                "-f",
                "/tmp/cfg.json",
                "-t",
                "deploy/api",
                "-n",
                "ns-1",
                "--",
                "cargo",
                "run",
                "--bin",
                "demo-api",
            ]
        );
    }

    #[test]
    fn argv_omits_namespace_flag_when_absent() {
        let cmd = vec!["echo".to_string(), "hi".to_string()];
        let argv = argv(
            "mirrord",
            Path::new("/tmp/cfg.json"),
            "deployment/demo-api",
            &cmd,
        );
        assert_eq!(
            argv,
            vec![
                "mirrord",
                "exec",
                "-f",
                "/tmp/cfg.json",
                "-t",
                "deployment/demo-api",
                "--",
                "echo",
                "hi"
            ]
        );
        assert!(!argv.contains(&"-n".to_string()));
    }

    #[test]
    fn write_config_lands_in_the_requested_dir() {
        let dir = tempdir().unwrap();
        let (cfg, _) = generate_config(&base_request()).unwrap();
        let path = write_config(&cfg, dir.path()).unwrap();
        assert!(path.ends_with(CONFIG_FILE_NAME));
        let text = std::fs::read_to_string(&path).unwrap();
        let reparsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed["target"], "deployment/demo-api@physis-loop");
    }

    #[test]
    fn run_bounded_captures_output_and_exit_code() {
        let argv = vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo out; echo err >&2; exit 3".to_string(),
        ];
        let outcome = run_bounded(&argv, Duration::from_secs(5)).unwrap();
        assert_eq!(outcome.exit_code, Some(3));
        assert!(outcome.stdout.contains("out"));
        assert!(outcome.stderr.contains("err"));
        assert!(!outcome.timed_out);
        assert_eq!(outcome.verdict(), "fail");
    }

    #[test]
    fn run_bounded_times_out_and_kills() {
        let argv = vec!["sleep".to_string(), "10".to_string()];
        let outcome = run_bounded(&argv, Duration::from_millis(150)).unwrap();
        assert!(outcome.timed_out);
        assert_eq!(outcome.verdict(), "fail");
    }

    #[test]
    fn run_bounded_refuses_empty_argv() {
        assert!(run_bounded(&[], Duration::from_secs(1)).is_err());
    }

    #[test]
    fn missing_mirrord_binary_is_a_clear_failure() {
        // Point MIRRORD_BIN at a name that cannot exist; must fail with a
        // message naming the binary, never fall through to local execution.
        // Injected env: no process mutation, no save/restore, no lock — the
        // test cannot race a parallel one that reads the same variable.
        let env = physis_config::env::from_pairs([(
            "MIRRORD_BIN",
            "mirrord-definitely-not-installed-xyz",
        )]);
        let err = resolve_binary(&env).unwrap_err().to_string();
        assert!(
            err.contains("mirrord-definitely-not-installed-xyz"),
            "got: {err}"
        );
    }

    #[test]
    fn session_keys_are_unique() {
        let a = new_session_key();
        let b = new_session_key();
        assert_ne!(a, b);
        assert!(!a.is_empty());
    }

    #[test]
    fn split_target_handles_optional_namespace() {
        assert_eq!(
            split_target("deployment/demo-api@physis-loop"),
            ("deployment/demo-api".to_string(), "physis-loop".to_string())
        );
        assert_eq!(
            split_target("deployment/demo-api"),
            ("deployment/demo-api".to_string(), String::new())
        );
    }
}
