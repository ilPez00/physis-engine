//! Linux confinement for explicitly authorized terminal effects. No fallback.

use std::path::Path;

pub(super) fn sensitive(name: &str) -> bool {
    name.starts_with(".env")
        || matches!(
            name,
            ".physis"
                | ".physis-next"
                | ".ssh"
                | ".gnupg"
                | ".aws"
                | ".kube"
                | ".cargo"
                | "credentials"
                | "id_rsa"
                | "id_ed25519"
        )
        || name.starts_with("praxis_auth")
        || name.starts_with("supabase_praxis_client_")
        || [".key", ".pem", ".p12", ".pfx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

pub(super) fn trusted_store(root: &Path) -> anyhow::Result<()> {
    let root = root.canonicalize()?;
    let store = physis_store::StorePaths::resolve(&root, None).root;
    match std::fs::symlink_metadata(&store) {
        Ok(metadata) => anyhow::ensure!(
            metadata.is_dir() && !metadata.is_symlink(),
            "private store must be a real directory"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&store)?,
        Err(error) => return Err(error.into()),
    }
    anyhow::ensure!(
        store.canonicalize()? == store,
        "private store path was redirected"
    );
    for entry in std::fs::read_dir(&store)? {
        anyhow::ensure!(
            !entry?.file_type()?.is_symlink(),
            "private store contains a symlink; receipt refused"
        );
    }
    Ok(())
}

/// The one bubblewrap binary a confined path may use. Both the CLI and the MCP
/// executor are pinned to it, so there is no configuration a model can point at
/// a different binary.
pub const BWRAP: &str = "/usr/bin/bwrap";

pub(super) fn argv(root: &Path, command: &[String]) -> anyhow::Result<Vec<String>> {
    argv_at(root, command, Path::new(BWRAP))
}

/// [`argv`] with the bubblewrap path as a parameter, for the executor's refusal
/// test (a path that does not exist must refuse, never fall back).
pub(super) fn argv_at(
    root: &Path,
    command: &[String],
    bwrap: &Path,
) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(
        cfg!(target_os = "linux") && bwrap.is_file(),
        "terminal execution requires Linux bubblewrap; proposal retained, no unconfined fallback"
    );
    let root = root.canonicalize()?;
    // Reserve the receipt mount even when this is a new, unobserved workspace.
    trusted_store(&root)?;
    let tool = Path::new("/usr/bin").join(&command[0]);
    anyhow::ensure!(tool.is_file(), "system tool unavailable: {}", command[0]);
    let mut args: Vec<String> = vec![bwrap.display().to_string()];
    args.extend(
        [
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
            "--setenv",
            "GIT_CONFIG_NOSYSTEM",
            "1",
            "--setenv",
            "GIT_CONFIG_GLOBAL",
            "/dev/null",
            "--setenv",
            "GIT_OPTIONAL_LOCKS",
            "0",
            "--setenv",
            "CARGO_HOME",
            "/cargo",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    for path in ["/usr", "/bin", "/lib", "/lib64"] {
        if Path::new(path).exists() {
            args.extend(["--ro-bind".into(), path.into(), path.into()]);
        }
    }
    args.extend(
        [
            "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/cargo",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    use physis_config::env::Env;
    let env = physis_config::env::system();
    let cargo = env
        .get("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| env.get("HOME").map(|h| Path::new(&h).join(".cargo")));
    if let Some(cargo) = cargo {
        // Dependency sources only: never mount Cargo credentials or user config.
        for part in ["registry", "git"] {
            let source = cargo.join(part);
            if source.is_dir() {
                args.extend([
                    "--ro-bind".into(),
                    source.display().to_string(),
                    format!("/cargo/{part}"),
                ]);
            }
        }
    }
    args.extend([
        "--bind".into(),
        root.display().to_string(),
        root.display().to_string(),
    ]);
    let mut masks = 0;
    let mut entries = 0;
    // Inspect children before pruning private directories so the mask is retained.
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            entries += 1;
            anyhow::ensure!(
                entries <= 100_000,
                "workspace too large for bounded secret-mask scan"
            );
            let path = entry.path();
            let kind = entry.file_type()?;
            if sensitive(&entry.file_name().to_string_lossy()) {
                masks += 1;
                anyhow::ensure!(masks <= 256, "too many private paths for terminal sandbox");
                anyhow::ensure!(!kind.is_symlink(), "private-path symlink refused");
                if kind.is_dir() {
                    args.extend(["--tmpfs".into(), path.display().to_string()]);
                } else {
                    args.extend([
                        "--ro-bind".into(),
                        "/dev/null".into(),
                        path.display().to_string(),
                    ]);
                }
            } else if kind.is_dir() {
                if entry.file_name() == ".git" {
                    args.extend(["--tmpfs".into(), path.display().to_string()]);
                    // No config, hooks or credentialed remotes; only structural
                    // Git data. Linked-worktree metadata outside root stays absent.
                    for name in ["HEAD", "index", "objects", "refs", "packed-refs", "shallow"] {
                        let source = path.join(name);
                        if source.exists() {
                            anyhow::ensure!(
                                source.canonicalize()?.starts_with(&path),
                                "Git metadata symlink escape"
                            );
                            args.extend([
                                "--ro-bind".into(),
                                source.display().to_string(),
                                source.display().to_string(),
                            ]);
                        }
                    }
                } else {
                    dirs.push(path);
                }
            }
        }
    }
    args.extend([
        "--chdir".into(),
        root.display().to_string(),
        "--".into(),
        tool.display().to_string(),
    ]);
    if command[0] == "git" {
        args.extend(
            [
                "--no-pager",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    args.extend(command[1..].iter().cloned());
    if command[0] == "cargo" {
        args.extend(["--offline".into(), "--locked".into()]);
    } else if command[0] == "git" && ["diff", "log", "show", "blame"].contains(&command[1].as_str())
    {
        args.extend(["--no-ext-diff".into(), "--no-textconv".into()]);
    } else if command[0] == "rg" {
        args.push("--no-config".into());
    }
    Ok(args)
}

/// Run `command` in the workspace sandbox and return its bounded outcome, or
/// refuse. This is the executor the MCP `physis.terminal.run` tool uses, so the
/// two surfaces share one guarantee: no bubblewrap, no namespace setup, or a
/// failed secret-mask scan means the command does not run — there is no
/// unconfined fallback on either path.
///
/// `bwrap` is a parameter so a test can prove the refusal by pointing it at a
/// path that does not exist; every production caller passes [`BWRAP`]. It can
/// only change *which* bubblewrap is invoked, never whether one is.
pub fn run_confined_at(
    root: &Path,
    command: &[String],
    timeout: std::time::Duration,
    bwrap: &Path,
) -> anyhow::Result<physis_exec::ExecOutcome> {
    let sandbox = argv_at(root, command, bwrap)?;
    physis_exec::mirrord::run_bounded_in(root, &sandbox, timeout)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn sandbox_always_masks_receipt_store_before_repository_code() {
        let root = tempfile::tempdir().unwrap();
        let command = vec![
            "python3".into(),
            "-c".into(),
            r#"import pathlib,os
try: os.symlink('/outside-world', '.physis-next')
except OSError: pass
assert not pathlib.Path('.physis-next').is_symlink()
"#
            .into(),
        ];
        let sandbox = argv(root.path(), &command).unwrap();
        let result = physis_exec::mirrord::run_bounded_in(
            root.path(),
            &sandbox,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result.exit_code, Some(0), "{}", result.stderr);
        assert!(root.path().join(".physis-next").is_dir());
        assert!(!root.path().join(".physis-next").is_symlink());
    }

    #[test]
    fn sandbox_confines_writes_masks_private_state_and_drops_network_and_environment() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".env"), "fake-private").unwrap();
        std::fs::create_dir(root.path().join(".physis-next")).unwrap();
        std::fs::write(
            root.path().join(".physis-next/settings.json"),
            "fake-settings",
        )
        .unwrap();
        std::fs::write(outside.path().join("private"), "outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("outside-link")).unwrap();
        let code = r#"import os,pathlib,socket
assert os.environ['HOME']=='/tmp'
assert not any('KEY' in k or 'TOKEN' in k or 'SECRET' in k for k in os.environ)
for path in [".env", ".physis-next/settings.json", "outside-link/private"]:
    try:
        text=pathlib.Path(path).read_text()
        assert not text, path
    except OSError:
        pass
assert [name for _,name in socket.if_nameindex()]==['lo']
pathlib.Path('allowed-write').write_text('workspace effect')
print('confined')
"#;
        let command = vec!["python3".into(), "-c".into(), code.into()];
        let sandbox = argv(root.path(), &command).unwrap();
        let result = physis_exec::mirrord::run_bounded_in(
            root.path(),
            &sandbox,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result.exit_code, Some(0), "{}", result.stderr);
        assert_eq!(
            std::fs::read_to_string(root.path().join("allowed-write")).unwrap(),
            "workspace effect"
        );
        assert!(!outside.path().join("allowed-write").exists());
    }

    #[test]
    fn timeout_reaps_sandbox_descendants_and_output_is_bounded() {
        let root = tempfile::tempdir().unwrap();
        let command = vec![
            "python3".into(),
            "-c".into(),
            "import os,time; os.fork(); print('x'*100000,flush=True); time.sleep(10)".into(),
        ];
        let sandbox = argv(root.path(), &command).unwrap();
        let started = std::time::Instant::now();
        let result = physis_exec::mirrord::run_bounded_in(
            root.path(),
            &sandbox,
            std::time::Duration::from_millis(100),
        )
        .unwrap();
        assert!(result.timed_out);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(result.stdout.len() <= 8300, "{} bytes", result.stdout.len());
    }

    /// The refusal is the guarantee: a caller that cannot get a sandbox gets no
    /// process, not an unconfined one. The marker command is the witness.
    #[test]
    fn a_missing_bubblewrap_refuses_and_never_runs_the_command() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("spawned");
        let command = vec!["touch".into(), marker.display().to_string()];
        let error = run_confined_at(
            root.path(),
            &command,
            std::time::Duration::from_secs(5),
            Path::new("/nonexistent/bwrap"),
        )
        .expect_err("a missing sandbox must refuse");
        assert!(
            error.to_string().contains("no unconfined fallback"),
            "{error}"
        );
        assert!(!marker.exists(), "the command must not have run at all");
    }

    #[test]
    fn git_status_works_without_exposing_repository_configuration() {
        let root = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("/usr/bin/git")
            .args(["init", "--quiet"])
            .arg(root.path())
            .status()
            .unwrap();
        assert!(init.success());
        let command = vec!["git".into(), "status".into(), "--short".into()];
        let sandbox = argv(root.path(), &command).unwrap();
        let result = physis_exec::mirrord::run_bounded_in(
            root.path(),
            &sandbox,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result.exit_code, Some(0), "{}", result.stderr);
        assert!(result.stdout.is_empty());
    }
}
