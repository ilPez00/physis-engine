//! B1 — remote read-only host scan over the existing ssh leg.
//!
//! The remote node runs `physis host-scan` (NDJSON observations). We parse
//! those and namespace every id by node, so two nodes' `iface:eth0` cannot
//! collide in one world. Nothing here executes a mutating command.

use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use physis_kernel::Observation;

/// Injected command runner: tests never spawn ssh.
pub trait Runner {
    fn run(&self, argv: &[String]) -> Result<Output>;
}

/// The real runner: argv[0] is the binary, the rest is passed through.
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, argv: &[String]) -> Result<Output> {
        run_bounded(argv, Duration::from_secs(30), 16 * 1024 * 1024)
    }
}

fn run_bounded(argv: &[String], timeout: Duration, limit: usize) -> Result<Output> {
    let (bin, args) = argv.split_first().context("empty argv")?;
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().with_context(|| format!("spawn {bin}"))?;
    let capture = |reader: Box<dyn Read + Send>, cap: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = reader
                .take(cap as u64 + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = tx.send(result);
        });
        rx
    };
    let stdout = capture(
        Box::new(child.stdout.take().context("missing stdout")?),
        limit,
    );
    let stderr = capture(
        Box::new(child.stderr.take().context("missing stderr")?),
        64 * 1024,
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            #[cfg(unix)]
            {
                extern "C" {
                    fn kill(pid: i32, sig: i32) -> i32;
                }
                // The child is the process-group leader, so this targets its group.
                unsafe {
                    kill(-(child.id() as i32), 9);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("command timed out after {} ms", timeout.as_millis());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
    let stderr = stderr.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
    anyhow::ensure!(
        stdout.len() <= limit && stderr.len() <= 64 * 1024,
        "command output exceeded limit"
    );
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// ssh argv that asks the node for its host observations as NDJSON.
pub fn scan_argv(ssh_bin: &str, node: &str) -> Result<Vec<String>> {
    ssh_argv(
        ssh_bin,
        node,
        &["physis".into(), "host-scan".into(), "--json".into()],
    )
}

/// Fleet SSH always verifies the peer's existing host key.
pub fn ssh_argv(ssh_bin: &str, node: &str, command: &[String]) -> Result<Vec<String>> {
    validate_node(node)?;
    let mut argv = crate::remote::ssh_argv(ssh_bin, node, command)?;
    argv.splice(
        1..1,
        ["-o".to_string(), "StrictHostKeyChecking=yes".to_string()],
    );
    Ok(argv)
}

/// Only operator-owned fleet aliases may be addressed by fleet commands.
pub fn validate_node(node: &str) -> Result<()> {
    canonical_node(node).map(|_| ())
}

/// Resolve approved SSH aliases to a stable fleet identity.
pub fn canonical_node(node: &str) -> Result<&'static str> {
    let (host, _) = crate::remote::split_ssh_target(node)?;
    let name = host.rsplit('@').next().unwrap_or("");
    match name {
        "pansa" | "pansa-ts" => Ok("pansa"),
        "omo" | "omo-ts" => Ok("omo"),
        "feather" | "feather-ts" | "feather-1" => Ok("feather"),
        "air" | "air-ts" => Ok("air"),
        _ => anyhow::bail!("refused: target is not an allowed fleet alias"),
    }
}

/// Parse NDJSON (one `Observation` JSON object per line).
pub fn parse_scan_json(text: &str) -> Result<Vec<Observation>> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let obs: Observation = serde_json::from_str(line).context("bad observation line")?;
        anyhow::ensure!(
            obs.source.0 == "host" && valid_host_subject(&obs.subject),
            "unsupported host observation"
        );
        out.push(obs);
    }
    anyhow::ensure!(!out.is_empty(), "empty host scan");
    Ok(out)
}

fn valid_host_subject(subject: &str) -> bool {
    fn entity(subject: &str) -> bool {
        subject.split_once(':').is_some_and(|(kind, rest)| {
            !rest.is_empty()
                && matches!(
                    kind,
                    "machine"
                        | "boot"
                        | "service"
                        | "process"
                        | "socket"
                        | "iface"
                        | "route"
                        | "file"
                        | "dir"
                )
        })
    }
    if matches!(subject, "scan:host:ifaces" | "scan:host:routes") {
        return true;
    }
    if let Some(rest) = subject.strip_prefix("rel|") {
        let parts: Vec<_> = rest.split('|').collect();
        return parts.len() == 3
            && matches!(
                parts[0],
                "RUNS"
                    | "OWNS"
                    | "EXECUTES"
                    | "WORKS_IN"
                    | "LISTENS"
                    | "ATTACHES"
                    | "ROUTES_THROUGH"
            )
            && entity(parts[1])
            && entity(parts[2]);
    }
    entity(subject)
}

/// Namespace one object id by node.
///
/// `machine:<m>` -> `machine:<node>`; `boot:<b>` -> `boot:<node>:<b>`;
/// `service|process|socket|iface|route:<machine>:<rest>` ->
/// `<kind>:<node>:<rest>`. Unknown subjects pass through unchanged.
pub fn namespace_subject(node: &str, subject: &str) -> String {
    for kind in ["file", "dir"] {
        if let Some(rest) = subject.strip_prefix(&format!("{kind}:")) {
            return format!("remote-{kind}:{node}:{rest}");
        }
    }
    if subject.starts_with("machine:") {
        return format!("machine:{node}");
    }
    if let Some(rest) = subject.strip_prefix("boot:") {
        return format!("boot:{node}:{rest}");
    }
    for kind in ["service", "process", "socket", "iface", "route"] {
        let prefix = format!("{kind}:");
        if let Some(rest) = subject.strip_prefix(&prefix) {
            // Drop the remote machine-id qualifier, keep the tail.
            if let Some((_machine, tail)) = rest.split_once(':') {
                return format!("{kind}:{node}:{tail}");
            }
        }
    }
    subject.to_string()
}

/// Namespace a `rel|VERB|a|b` subject on both endpoints.
pub fn namespace_relation(node: &str, subject: &str) -> String {
    let parts: Vec<&str> = subject.split('|').collect();
    if parts.len() == 4 && parts[0] == "rel" {
        return format!(
            "rel|{}|{}|{}",
            parts[1],
            namespace_subject(node, parts[2]),
            namespace_subject(node, parts[3])
        );
    }
    subject.to_string()
}

/// Namespace one observation in place (subject only; body is preserved).
pub fn namespace_observation(node: &str, obs: &Observation) -> Observation {
    let mut out = obs.clone();
    out.subject = if out.subject.starts_with("rel|") {
        namespace_relation(node, &out.subject)
    } else {
        namespace_subject(node, &out.subject)
    };
    out
}

/// Scan one node and return node-namespaced observations.
pub fn scan_node(runner: &dyn Runner, ssh_bin: &str, node: &str) -> Result<Vec<Observation>> {
    let argv = scan_argv(ssh_bin, node)?;
    let out = runner.run(&argv)?;
    if !out.status.success() {
        anyhow::bail!(
            "ssh scan of {node} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = std::str::from_utf8(&out.stdout).context("host scan is not UTF-8")?;
    let obs = parse_scan_json(text)?;
    let canonical = canonical_node(node)?;
    Ok(obs
        .into_iter()
        .map(|o| namespace_observation(canonical, &o))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    struct Fake(Vec<u8>, ExitStatus);
    impl Runner for Fake {
        fn run(&self, _argv: &[String]) -> Result<Output> {
            Ok(Output {
                status: self.1,
                stdout: self.0.clone(),
                stderr: Vec::new(),
            })
        }
    }

    fn obs_json(subject: &str) -> String {
        serde_json::to_string(&Observation::new("host", subject)).unwrap()
    }

    #[test]
    fn remote_file_references_do_not_collide_with_local_files() {
        assert_eq!(
            namespace_subject("air", "file:/usr/bin/ssh"),
            "remote-file:air:/usr/bin/ssh"
        );
        assert_eq!(
            namespace_subject("air", "dir:/home/gio"),
            "remote-dir:air:/home/gio"
        );
        assert_eq!(canonical_node("gio@air-ts:22").unwrap(), "air");
        assert_eq!(canonical_node("air").unwrap(), "air");
    }

    #[test]
    fn scan_rejects_empty_and_invalid_unicode_output() {
        assert!(parse_scan_json("").is_err());
        assert!(parse_scan_json(&format!("a{}", "€".repeat(30))).is_err());
        let foreign = serde_json::to_string(&Observation::new("fs", "file:local")).unwrap();
        assert!(parse_scan_json(&foreign).is_err());
        assert!(parse_scan_json(&obs_json("rel|CALLS|file:a|file:b")).is_err());
    }

    #[test]
    fn runner_bounds_time_and_output() {
        let too_much = vec!["/bin/sh".into(), "-c".into(), "printf '%02048d' 0".into()];
        assert!(run_bounded(&too_much, std::time::Duration::from_secs(2), 1024).is_err());
        let slow = vec!["/bin/sleep".into(), "2".into()];
        assert!(run_bounded(&slow, std::time::Duration::from_millis(50), 1024).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_child_process_group() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("late-write");
        let command = vec![
            "/bin/sh".into(),
            "-c".into(),
            "(sleep 0.4; printf x > \"$1\") & wait".into(),
            "sh".into(),
            marker.to_string_lossy().into_owned(),
        ];
        assert!(run_bounded(&command, Duration::from_millis(80), 1024).is_err());
        std::thread::sleep(Duration::from_millis(500));
        assert!(!marker.exists(), "timed-out descendant continued running");
    }

    #[test]
    fn scan_is_limited_to_fleet_aliases() {
        assert!(scan_argv("ssh", "gio@air-ts:22").is_ok());
        assert!(scan_argv("ssh", "air-ts")
            .unwrap()
            .iter()
            .any(|a| a == "StrictHostKeyChecking=yes"));
        for target in ["example.com", "localhost", "-oProxyCommand=whoami"] {
            assert!(scan_argv("ssh", target).is_err(), "accepted {target:?}");
        }
    }

    #[test]
    fn ids_are_namespaced_by_node() {
        assert_eq!(namespace_subject("air", "machine:abc"), "machine:air");
        assert_eq!(namespace_subject("air", "boot:b1"), "boot:air:b1");
        assert_eq!(namespace_subject("air", "iface:abc:eth0"), "iface:air:eth0");
        assert_eq!(
            namespace_subject("air", "process:abc:b1:42"),
            "process:air:b1:42"
        );
        assert_eq!(
            namespace_subject("air", "route:abc:0.0.0.0:0.0.0.0:192.168.0.1:eth0:100"),
            "route:air:0.0.0.0:0.0.0.0:192.168.0.1:eth0:100"
        );
        assert_eq!(
            namespace_subject("air", "file:/etc/passwd"),
            "remote-file:air:/etc/passwd"
        );
    }

    #[test]
    fn relations_namespace_both_ends() {
        assert_eq!(
            namespace_relation(
                "air",
                "rel|LISTENS|process:abc:b1:42|socket:abc:tcp:0.0.0.0:80"
            ),
            "rel|LISTENS|process:air:b1:42|socket:air:tcp:0.0.0.0:80"
        );
    }

    #[test]
    fn scan_parses_and_namespaces_ndjson() {
        let text = format!(
            "{}\n{}\n",
            obs_json("iface:abc:eth0"),
            obs_json("rel|ATTACHES|machine:abc|iface:abc:eth0")
        );
        let runner = Fake(text.into_bytes(), ExitStatus::from_raw(0));
        let got = scan_node(&runner, "ssh", "air").unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].subject, "iface:air:eth0");
        assert_eq!(got[1].subject, "rel|ATTACHES|machine:air|iface:air:eth0");
    }

    #[test]
    fn failed_ssh_is_an_error_not_empty_evidence() {
        let runner = Fake(Vec::new(), ExitStatus::from_raw(255 << 8));
        // ExitStatus::from_raw(255<<8) is exit code 255.
        assert!(scan_node(&runner, "ssh", "air").is_err());
    }
}
