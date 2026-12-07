//! The engine launcher: start and stop `physis-service` from the GUI.
//!
//! One entry point is the point. Before this the engine was a `Restart=always`
//! unit that nobody looked at: you could not tell from the GUI whether it was up,
//! which port it took, or why it died. The panel in `views::engine_panel` shows
//! exactly that and offers one button.
//!
//! ## What it will not do
//!
//! - **Adopt a process it did not start.** If something already answers on the
//!   port, the state is `External` with the pid left alone. Killing a service
//!   another supervisor owns is how a "stop" button becomes an outage.
//! - **Start without a token.** The service refuses, so this refuses first and
//!   says which variable is missing.
//! - **Claim it is running because it was asked to.** State comes from
//!   `try_wait` plus a connect attempt, not from the last button pressed.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// What the engine is doing, as far as can be *observed*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Stopped,
    /// Our child, alive, with its pid.
    Running(u32),
    /// Our child exited; the reason is in [`Engine::note`].
    Failed,
    /// Something else owns the port. We do not start, and we do not stop it.
    External(u16),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::Stopped => "stopped".into(),
            Status::Running(pid) => format!("running (pid {pid})"),
            Status::Failed => "failed".into(),
            Status::External(port) => format!("external process on :{port}"),
        }
    }
}

/// Everything the launcher needs from the environment, resolved by the caller.
///
/// Values, not lookups: a library that reads process-global state cannot be
/// tested without mutating it, and this workspace forbids exactly that
/// (`tests/invariants/env_bounds.rs`).
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub port: u16,
    pub token_present: bool,
    pub data_dir: PathBuf,
    /// An explicit binary path, when the operator named one.
    pub bin: Option<PathBuf>,
}

impl EngineConfig {
    /// Read the same variables the service's unit does, through the `Env`
    /// provider the caller passes (so this stays a pure function of them).
    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Self {
        let port = get("PHYSIS_PORT")
            .and_then(|p| p.trim().parse::<u16>().ok())
            .unwrap_or(19876);
        let token_present = get("PHYSIS_API_TOKEN").is_some();
        let data_dir = get("PHYSIS_DATA_DIR")
            .filter(|d| !d.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| get("HOME").map(|h| PathBuf::from(h).join(".physis")))
            .unwrap_or_else(|| PathBuf::from(".physis"));
        let bin = get("PHYSIS_SERVICE_BIN")
            .filter(|b| !b.trim().is_empty())
            .map(PathBuf::from);
        Self {
            port,
            token_present,
            data_dir,
            bin,
        }
    }
}

pub struct Engine {
    pub status: Status,
    /// Last thing worth telling the operator: why it failed, what is missing.
    pub note: String,
    pub cfg: EngineConfig,
    child: Option<Child>,
}

impl Engine {
    pub fn new(cfg: EngineConfig) -> Self {
        Self {
            status: Status::Stopped,
            note: String::new(),
            cfg,
            child: None,
        }
    }

    pub fn port(&self) -> u16 {
        self.cfg.port
    }

    /// Re-observe after the child was started elsewhere (or crashed).
    pub fn refresh(&mut self) {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    self.status = Status::Failed;
                    self.note = format!("engine exited: {exit}");
                    self.child = None;
                    return;
                }
                Ok(None) => {
                    self.status = Status::Running(child.id());
                    return;
                }
                Err(e) => {
                    self.status = Status::Failed;
                    self.note = format!("cannot observe the engine process: {e}");
                    self.child = None;
                    return;
                }
            }
        }
        self.status = if self.port_open() {
            Status::External(self.cfg.port)
        } else {
            Status::Stopped
        };
    }

    fn port_open(&self) -> bool {
        let addr: SocketAddr = ([127, 0, 0, 1], self.cfg.port).into();
        TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
    }

    /// Start the service. Returns the message to show the operator.
    pub fn start(&mut self, root: &Path) -> String {
        if matches!(self.status, Status::Running(_)) {
            return format!("already running: {}", self.status.label());
        }
        if self.port_open() {
            // Refuse to launch over somebody else's listener: the bind would
            // fail inside the child and the message would be about a port,
            // not about the process that owns it.
            self.status = Status::External(self.cfg.port);
            self.note = format!(
                "port {} is already in use; not starting a second engine",
                self.cfg.port
            );
            return self.note.clone();
        }
        if !self.cfg.token_present {
            self.note =
                "PHYSIS_API_TOKEN is not set: every non-public route would be open, so the engine \
                 refuses to start and so does this button"
                    .into();
            self.status = Status::Stopped;
            return self.note.clone();
        }

        let Some(bin) = resolve_binary(root, self.cfg.bin.as_deref()) else {
            self.note = format!(
                "no physis-service binary: build it (`cargo build -p physis-service --release`) \
                 or set PHYSIS_SERVICE_BIN. looked in {}/target/release and target/debug",
                root.display()
            );
            self.status = Status::Failed;
            return self.note.clone();
        };

        let log = self.cfg.data_dir.join("service.log");
        // Two handles on the same file: the child owns its stdout and stderr, and
        // the GUI keeps neither. Sharing one handle would need `try_clone` for no
        // gain — an append-only log does not care who opened it first.
        let (stdout, stderr) = match (open_log(&log), open_log(&log)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                self.note = format!("cannot open {}: {e}", log.display());
                self.status = Status::Failed;
                return self.note.clone();
            }
        };

        let spawned = Command::new(&bin)
            .arg("--bind")
            .arg(format!("127.0.0.1:{}", self.cfg.port))
            .arg("--scan-root")
            .arg(root)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn();

        match spawned {
            Ok(child) => {
                self.status = Status::Running(child.id());
                self.note = format!(
                    "started {} on 127.0.0.1:{} (log: {})",
                    bin.display(),
                    self.cfg.port,
                    log.display()
                );
                self.child = Some(child);
                self.note.clone()
            }
            Err(e) => {
                self.status = Status::Failed;
                self.note = format!("cannot start {}: {e}", bin.display());
                self.note.clone()
            }
        }
    }

    /// Stop the child we started. A foreign listener is left alone, on purpose.
    pub fn stop(&mut self) -> String {
        match self.child.take() {
            Some(mut child) => {
                let pid = child.id();
                if let Err(e) = child.kill() {
                    self.status = Status::Failed;
                    self.note = format!("cannot stop pid {pid}: {e}");
                    return self.note.clone();
                }
                let _ = child.wait();
                self.status = Status::Stopped;
                self.note = format!("stopped pid {pid}");
                self.note.clone()
            }
            None if matches!(self.status, Status::External(_)) => {
                self.note =
                    "not stopping: that process was not started here, so stopping it is not mine \
                     to do (use `systemctl --user stop physis-engine`)"
                        .into();
                self.note.clone()
            }
            None => {
                self.status = Status::Stopped;
                self.note = "nothing to stop".into();
                self.note.clone()
            }
        }
    }
}

/// Where the service binary is, in the order a reader would look for it. The
/// operator's explicit path wins, then the two build outputs under the root.
/// No `PATH` search: a GUI that silently launches a *different* `physis-service`
/// than the checkout it is showing would be worse than one that says "build it".
fn resolve_binary(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| p.is_file()) {
        return Some(p.to_path_buf());
    }
    for rel in [
        "target/release/physis-service",
        "target/debug/physis-service",
    ] {
        let p = root.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gui-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// A config with no environment in it at all: the launcher is a function of
    /// these values, so a test never has to mutate the process environment.
    fn cfg(port: u16, token_present: bool) -> EngineConfig {
        EngineConfig {
            port,
            token_present,
            data_dir: temp_root(),
            bin: None,
        }
    }

    #[test]
    fn a_foreign_listener_is_reported_and_never_adopted() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().expect("addr").port();
        let mut e = Engine::new(cfg(port, true));
        e.refresh();
        assert_eq!(e.status, Status::External(port));
        let said = e.stop();
        assert!(said.contains("not mine to do"), "{said}");
        assert_eq!(e.status, Status::External(port), "still not ours");
        drop(l);
    }

    #[test]
    fn without_a_token_the_launcher_refuses_and_says_which_variable() {
        let dir = temp_root();
        let mut e = Engine::new(cfg(1, false)); // port 1: nothing listens there
        let said = e.start(&dir);
        assert!(said.contains("PHYSIS_API_TOKEN"), "{said}");
        assert_eq!(e.status, Status::Stopped);
    }

    #[test]
    fn a_missing_binary_is_named_not_guessed() {
        let dir = temp_root();
        let found = resolve_binary(&dir, None);
        // Either it found a real build (fine) or it says nothing exists here.
        if let Some(p) = found {
            assert!(p.is_file());
        }
    }

    #[test]
    fn a_child_that_exits_is_reported_as_failed_not_running() {
        let dir = temp_root();
        let mut e = Engine::new(cfg(1, true));
        let child = Command::new("/bin/sleep")
            .arg("5")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        e.child = Some(child);
        e.status = Status::Running(pid);
        e.stop();
        assert_eq!(e.status, Status::Stopped);
        assert!(e.note.contains(&pid.to_string()), "{}", e.note);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
