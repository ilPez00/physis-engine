//! D2 execution-boundary regressions (physis-agent side).
//!
//! These fail on the unpatched baseline:
//! - `run_bounded` drains the child's pipes only after it exits, so a
//!   noisy child that fills the OS pipe buffer blocks until the
//!   deadline and is reported as a timeout even though it would have
//!   exited on its own (and its retained output is read unbounded).
//! - `run_bounded` kills only the direct child, so descendants
//!   (background jobs) survive the timeout kill — and keep the pipe
//!   write ends open, which stalls the post-hoc read too.
//! - `launch_packet` did not exist, so a previewed handoff could not
//!   be launched as the exact previewed bytes bound to root/revision.

use physis_agent::{launch_packet, run_bounded, HandoffPacket};

/// A noisy child: writes 2 MB to stdout, then exits 0. The OS pipe
/// buffer (~64 KB) fills long before that, so a parent that does not
/// drain concurrently never observes the exit before the deadline.
#[test]
fn run_bounded_noisy_child_exits_promptly() {
    let start = std::time::Instant::now();
    let (status, lines) =
        run_bounded("sh", &["-c".into(), "yes | head -c 2000000".into()], 2).unwrap();
    assert!(
        status.starts_with("exit:0"),
        "noisy child must exit 0 once drained, got {status}"
    );
    assert!(
        start.elapsed().as_secs() < 2,
        "noisy child must not run out the deadline"
    );
    assert!(
        lines.len() <= 41,
        "retained output must stay capped (40 lines + marker), got {}",
        lines.len()
    );
}

/// A child with descendants: two background sleeps plus `wait`. The
/// timeout kill must take the whole process tree, not just the shell,
/// and must leave no survivors behind.
#[test]
fn run_bounded_timeout_kills_descendants() {
    let marker = std::env::temp_dir().join(format!("d2-descendants-{}.pids", std::process::id()));
    let script = format!(
        "sleep 30 & echo $! > {}; sleep 30 & echo $! >> {}; wait",
        marker.display(),
        marker.display()
    );
    let start = std::time::Instant::now();
    let (status, _) = run_bounded("sh", &["-c".into(), script], 1).unwrap();
    assert!(
        status.starts_with("timeout:"),
        "must report the timeout, got {status}"
    );
    assert!(
        start.elapsed().as_secs() < 15,
        "must not wait out the descendant sleeps"
    );

    let pids: Vec<u32> = std::fs::read_to_string(&marker)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect();
    std::fs::remove_file(&marker).ok();
    assert_eq!(pids.len(), 2, "fixture must record both descendants");

    // A killed child can remain briefly as a zombie under /proc. It has
    // exited and cannot run, so wait for reaping and count only live states.
    let running = || {
        pids.iter()
            .copied()
            .filter(|pid| {
                let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    return false;
                };
                stat.rsplit_once(") ")
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                    .is_some_and(|state| state != "Z")
            })
            .collect::<Vec<_>>()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut survivors = running();
    while !survivors.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        survivors = running();
    }
    // Best-effort cleanup so a red run never leaks the sleepers.
    if !survivors.is_empty() {
        for pid in &survivors {
            std::process::Command::new("kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .status()
                .ok();
        }
    }
    assert!(
        survivors.is_empty(),
        "timeout kill must leave no descendants; survivors: {survivors:?}"
    );
}

/// The submission bytes are canonical: same inputs, same bytes, and
/// the bytes carry the world binding (root, revision) they were
/// compiled against.
#[test]
fn handoff_packet_bytes_are_canonical() {
    let a = sample_packet();
    let b = sample_packet();
    assert_eq!(a.to_bytes(), b.to_bytes(), "canonical bytes must be stable");
    let text = String::from_utf8(a.to_bytes()).unwrap();
    assert!(
        text.contains("explain the budget"),
        "packet must carry the task"
    );
    assert!(text.contains(&a.root), "packet must carry the bound root");
    assert!(
        text.contains(&a.revision),
        "packet must carry the bound revision"
    );
    // Round-trip: the submitted bytes parse back to the same packet.
    let parsed: HandoffPacket =
        serde_json::from_slice(&a.to_bytes()).expect("packet bytes must round-trip");
    assert_eq!(parsed, a);
}

/// Launch refuses when the world moved since the preview: the packet
/// is bound to the revision it was compiled against, and a launch
/// against a different revision must be refused, not silently
/// submitted.
#[test]
fn launch_packet_refuses_when_world_moved_since_preview() {
    let (fx, rt) = observed_world();
    let bound = rt.snap.revision.clone().unwrap_or_default();
    let packet = HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: fx.path.display().to_string(),
        revision: bound.clone(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: "explain the budget".into(),
    };

    // Move the world the way production does: a delegate result
    // against a changed tree commits a delta event, which is the
    // path that advances the revision between the preview and the
    // second Enter.
    std::fs::write(fx.path.join("src/moved.rs"), "pub fn moved() {}\n").unwrap();
    let (moved, _) = rt.ingest_delegate_result("jev-review", &[]).unwrap();
    let now = moved.snap.revision.clone().unwrap_or_default();
    assert_ne!(now, bound, "fixture: the world must actually move");

    let err = launch_packet("jev-review", &packet, 5)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("world moved"),
        "launch must refuse on a revision mismatch, got: {err}"
    );
}

/// Launch submits the EXACT previewed packet bytes: a registered
/// adapter resolved by id receives one argument — the packet's
/// canonical bytes — nothing else.
#[test]
fn launch_packet_submits_exact_previewed_packet_bytes() {
    let (fx, rt) = observed_world();
    let packet = HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: fx.path.display().to_string(),
        revision: rt.snap.revision.clone().unwrap_or_default(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: "explain the budget".into(),
    };

    let (bin_dir, marker) = fake_adapter_dir("jev_review");
    let path = std::env::var("PATH").unwrap_or_default();
    const PATH_SEP: &str = if cfg!(windows) { ";" } else { ":" };
    let new_path = format!("{}{}{}", bin_dir.path.display(), PATH_SEP, path);
    let _guard = PathGuard::new(new_path);

    let res = launch_packet("jev-review", &packet, 10).unwrap();
    let submitted = std::fs::read(&marker).unwrap();
    let mut expected = packet.to_bytes();
    expected.push(b'\0');
    assert_eq!(
        submitted, expected,
        "adapter must receive exactly the previewed packet bytes"
    );
    assert!(
        res.items.iter().any(|i| i.starts_with("status: exit:0")),
        "adapter must have run cleanly; got {:?}",
        res.items
    );
}

/// Remote adapter crosses an ssh shell boundary: the packet must be
/// one quoted word, the target/work dir fixed registry constants, and
/// the agent box must get a bounded `hermes chat --worktree` command.
#[test]
fn launch_packet_remote_adapter_quotes_packet_and_binds_target() {
    let (fx, rt) = observed_world();
    let task = "review '; echo PWNED; $(id) — evil-host";
    let packet = HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: fx.path.display().to_string(),
        revision: rt.snap.revision.clone().unwrap_or_default(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: task.into(),
    };

    let (bin_dir, marker) = fake_adapter_dir("fake-ssh");
    let path = std::env::var("PATH").unwrap_or_default();
    const PATH_SEP: &str = if cfg!(windows) { ";" } else { ":" };
    let _path = PathGuard::new(format!("{}{}{}", bin_dir.path.display(), PATH_SEP, path));
    let _ssh = EnvGuard::new("SSH_BIN", "fake-ssh");

    let res = launch_packet("pansa-hermes", &packet, 900).unwrap();
    let raw = std::fs::read(&marker).unwrap();
    let args: Vec<&[u8]> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).collect();
    let text: Vec<String> = args
        .iter()
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    assert_eq!(
        text[..6].iter().map(String::as_str).collect::<Vec<_>>(),
        vec![
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "--",
            "pansa"
        ]
    );
    assert_eq!(
        text[6..9].iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["hermes", "chat", "-q"]
    );
    let json = String::from_utf8(packet.to_bytes()).unwrap();
    let expected = format!("'{}'", json.replace('\'', "'\\''"));
    assert_eq!(text[9], expected, "packet must be one quoted shell word");
    assert_eq!(
        unquote(&text[9]),
        json,
        "unquoted word must be the exact previewed bytes"
    );
    assert!(text.contains(&"--worktree".to_string()));
    assert!(text.contains(&"--in".to_string()));
    assert!(text.contains(&"/home/gio/dev/physis-agent-box".to_string()));
    assert!(text.contains(&"--run-budget".to_string()));
    assert!(text.contains(&"840".to_string()));
    assert!(
        !text
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 9)
            .any(|(_, a)| a.contains("evil-host")),
        "task text must stay inside the quoted packet, never a target/command token: {text:?}"
    );
    assert!(
        res.items.iter().any(|i| i.starts_with("status: exit:0")),
        "remote adapter must have run cleanly; got {:?}",
        res.items
    );
}

/// Undo the single-word shell quoting applied at the ssh boundary.
fn unquote(s: &str) -> String {
    let inner = s
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .unwrap();
    inner.replace("'\\''", "'")
}

/// Restores an env var on drop; tests that inject SSH_BIN/PATH use it.
struct EnvGuard(&'static str, Option<std::ffi::OsString>);
impl EnvGuard {
    fn new(key: &'static str, value: &str) -> Self {
        let old = std::env::var_os(key);
        std::env::set_var(key, value);
        EnvGuard(key, old)
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.1 {
            Some(v) => std::env::set_var(self.0, v),
            None => std::env::remove_var(self.0),
        }
    }
}

fn sample_packet() -> HandoffPacket {
    HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: "/tmp/physis-agent-d2-sample".into(),
        revision: "sample-revision".into(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: "explain the budget".into(),
    }
}

/// Std-only unique scratch dir, removed on drop — the workspace's
/// hermetic-fixture pattern (physis-hud `hermetic.rs`).
/// physis-agent declares no tempfile dev-dependency.
struct Scratch {
    path: std::path::PathBuf,
}
impl Scratch {
    fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("physis-agent-d2-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch { path }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Small observed tree: fresh store, deterministic content.
fn fixture_root() -> Scratch {
    let fx = Scratch::new("root");
    std::fs::create_dir_all(fx.path.join("src")).unwrap();
    std::fs::write(fx.path.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(fx.path.join("README.md"), "# fixture\n").unwrap();
    fx
}

/// A world bound to a real (non-empty) revision. A plain observe
/// never commits an event, so the revision would stay empty and the
/// preview binding vacuous; the production path that advances the
/// revision is a delegate result against a changed tree, so the
/// fixture ingests one against the fresh tree.
fn observed_world() -> (Scratch, physis_runtime::Runtime) {
    let fx = fixture_root();
    let rt = physis_runtime::Runtime::load(&fx.path).unwrap();
    std::fs::write(fx.path.join("src/seed.rs"), "pub fn seed() {}\n").unwrap();
    let (rt, _) = rt.ingest_delegate_result("jev-review", &[]).unwrap();
    assert!(
        !rt.snap.revision.clone().unwrap_or_default().is_empty(),
        "fixture: a delegate ingest must commit a revision"
    );
    (fx, rt)
}

/// Launch opens a session in the world's own store, before the harness runs,
/// and tells the harness which session it is. Without the env the harness's
/// writes are unattributable; without the record the operator has nowhere to
/// cite them.
#[test]
fn launch_opens_a_session_and_hands_its_id_to_the_adapter() {
    let (fx, rt) = observed_world();
    let packet = HandoffPacket {
        budget: 2000,
        selected: vec!["file:src/lib.rs".into()],
        selected_tokens: 10,
        candidate_tokens: 40,
        strategies: vec!["lexical".into()],
        embedder: "offline".into(),
        embedder_semantic: false,
        root: fx.path.display().to_string(),
        revision: rt.snap.revision.clone().unwrap_or_default(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: "cite what you touch".into(),
    };

    // An adapter that records the session id it was handed.
    let bin_dir = Scratch::new("env-adapter");
    let bin = bin_dir.path.join("jev_review");
    let marker = bin_dir.path.join("session.env");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s' \"$PHYSIS_SESSION_ID\" > {}\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var("PATH").unwrap_or_default();
    const PATH_SEP: &str = if cfg!(windows) { ";" } else { ":" };
    let _guard = PathGuard::new(format!("{}{}{}", bin_dir.path.display(), PATH_SEP, path));

    let res = launch_packet("jev-review", &packet, 10).unwrap();
    let handed = std::fs::read_to_string(&marker).unwrap();
    assert!(
        !handed.trim().is_empty(),
        "the adapter must receive a session id"
    );
    assert!(
        res.items
            .iter()
            .any(|i| i.contains("session: ") && i.contains(&handed)),
        "the receipt must name the session it opened; got {:?}",
        res.items
    );

    let paths = physis_store::StorePaths::for_tree(&rt.paths.root);
    let record = physis_agent::session::load_session(&paths, handed.trim())
        .unwrap()
        .expect("the launched session must be in the world's own store");
    assert_eq!(record.actor, "jev-review");
    assert_eq!(record.goal, "cite what you touch");
    assert_eq!(record.base_revision, packet.revision);
    assert!(
        !record.is_finished(),
        "a launch cannot finish a session: that needs a PASS receipt and an independent review"
    );
}

/// A fake `jev_review` adapter on a private PATH dir that records its
/// exact argv (NUL-separated) to `marker`.
fn fake_adapter_dir(bin_name: &str) -> (Scratch, std::path::PathBuf) {
    let fx = Scratch::new("adapter");
    let bin = fx.path.join(bin_name);
    let marker = fx.path.join("submitted.argv");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > {}\necho fake-adapter-ran\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (fx, marker)
}

/// Restores the process PATH on drop. Tests in one binary run in
/// parallel; nothing else in this suite resolves the adapter binary
/// names, so the window is safe.
struct PathGuard(String);
impl PathGuard {
    fn new(value: String) -> Self {
        std::env::set_var("PATH", &value);
        PathGuard(value)
    }
}
impl Drop for PathGuard {
    fn drop(&mut self) {
        std::env::set_var("PATH", &self.0);
    }
}
