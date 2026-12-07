//! Spawn paths for the routed-but-remote executors (`ssh`, `k8s`).
//!
//! Both delegate to a system binary (never a library), honour a `*_BIN`
//! override for tests, fail closed (no password prompts, bounded connect),
//! and reuse [`crate::mirrord::run_bounded`] so output/timeout verdicts are
//! identical to every other executor.

use anyhow::{Context, Result};
use physis_config::env::Env;

/// The ssh binary name, honouring `SSH_BIN` from the injected environment.
pub fn ssh_bin(env: &dyn Env) -> String {
    env.get_or("SSH_BIN", "ssh")
}

/// The kubectl binary name, honouring `KUBECTL_BIN` from the injected
/// environment.
pub fn kubectl_bin(env: &dyn Env) -> String {
    env.get_or("KUBECTL_BIN", "kubectl")
}

/// Split an ssh target `[[user@]host[:port]]` into `([user@]host, port)`.
/// Refuses k8s-style `kind/name@ns` targets with guidance. A trailing
/// `:port` is split off only when numeric (IPv6 literals are out of scope).
pub fn split_ssh_target(target: &str) -> Result<(String, Option<String>)> {
    if target.is_empty() {
        anyhow::bail!("ssh target is empty; want `[user@]host[:port]`");
    }
    if target.contains('/') {
        anyhow::bail!(
            "ssh target `{target}` looks like a cluster path; ssh targets are `[user@]host[:port]`"
        );
    }
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) => {
            let parsed: u16 = port.parse().context("ssh port must be in 1..=65535")?;
            anyhow::ensure!(parsed != 0, "ssh port must be in 1..=65535");
            (host, Some(port.to_string()))
        }
        None => (target, None),
    };
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let valid_host = match host.split_once('@') {
        Some((user, hostname)) => valid(user) && valid(hostname),
        None => valid(host),
    };
    anyhow::ensure!(valid_host, "invalid ssh target `{target}`");
    Ok((host.to_string(), port))
}

/// Build an ssh argv: `ssh -o BatchMode=yes -o ConnectTimeout=10 [-p port]
/// -- [user@]host cmd...`.
///
/// `BatchMode=yes` fails closed on auth (never prompts); the connect timeout
/// bounds dial. stdin is null downstream in `run_bounded`.
pub fn ssh_argv(bin: &str, target: &str, command: &[String]) -> Result<Vec<String>> {
    if command.is_empty() {
        anyhow::bail!("no command to execute");
    }
    let (host, port) = split_ssh_target(target)?;
    let mut argv = vec![
        bin.to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=10".to_string(),
    ];
    if let Some(p) = port {
        argv.push("-p".to_string());
        argv.push(p);
    }
    argv.push("--".to_string());
    argv.push(host);
    argv.extend(command.iter().cloned());
    Ok(argv)
}

/// Split a k8s target `pod/<name>[@<ns>]` into `(pod_resource, Option<ns>)`.
/// Only pod targets spawn (a deployment names many pods); anything else is
/// refused with guidance.
pub fn split_k8s_target(target: &str) -> Result<(String, Option<String>)> {
    let (resource, ns) = match target.split_once('@') {
        Some((r, n)) => (r, Some(n)),
        None => (target, None),
    };
    let (kind, name) = resource
        .split_once('/')
        .context(format!("k8s target `{target}` must be `pod/<name>[@<ns>]`"))?;
    if kind != "pod" || name.is_empty() {
        anyhow::bail!(
            "k8s spawn supports `pod/<name>[@<ns>]` only; `{target}` names no single pod (resolve a deployment to one of its pods first)"
        );
    }
    Ok((resource.to_string(), ns.map(str::to_string)))
}

/// Build a kubectl argv: `kubectl [-n ns] exec pod/<name> -- cmd...`.
pub fn kubectl_argv(bin: &str, target: &str, command: &[String]) -> Result<Vec<String>> {
    if command.is_empty() {
        anyhow::bail!("no command to execute");
    }
    let (resource, ns) = split_k8s_target(target)?;
    let mut argv = vec![bin.to_string()];
    if let Some(n) = ns {
        argv.push("-n".to_string());
        argv.push(n);
    }
    argv.push("exec".to_string());
    argv.push(resource);
    argv.push("--".to_string());
    argv.extend(command.iter().cloned());
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binaries_come_from_the_injected_env_not_the_process() {
        let a = physis_config::env::from_pairs([("SSH_BIN", "ssh-a"), ("KUBECTL_BIN", "k-a")]);
        let b = physis_config::env::from_pairs([("SSH_BIN", "ssh-b"), ("KUBECTL_BIN", "k-b")]);
        // Two executors in one process, two different binaries: impossible
        // while these read process-global env.
        assert_eq!(ssh_bin(&a), "ssh-a");
        assert_eq!(kubectl_bin(&a), "k-a");
        assert_eq!(ssh_bin(&b), "ssh-b");
        assert_eq!(kubectl_bin(&b), "k-b");
    }

    #[test]
    fn binaries_default_when_unset_or_blank() {
        let empty = physis_config::env::from_pairs::<&str, &str, _>([]);
        assert_eq!(ssh_bin(&empty), "ssh");
        assert_eq!(kubectl_bin(&empty), "kubectl");
        // Exported-but-blank must not select a binary named "".
        let blank = physis_config::env::from_pairs([("SSH_BIN", "  ")]);
        assert_eq!(ssh_bin(&blank), "ssh");
    }

    #[test]
    fn ssh_argv_is_batchmode_with_connect_timeout() {
        let argv = ssh_argv("ssh", "omo-ts", &["echo".into(), "hi".into()]).unwrap();
        assert_eq!(
            argv,
            vec![
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "--",
                "omo-ts",
                "echo",
                "hi"
            ]
        );
    }

    #[test]
    fn ssh_argv_carries_user_and_port() {
        let argv = ssh_argv("ssh", "gio@omo-ts:2222", &["uptime".into()]).unwrap();
        assert_eq!(
            argv,
            vec![
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-p",
                "2222",
                "--",
                "gio@omo-ts",
                "uptime"
            ]
        );
    }

    #[test]
    fn ssh_targets_cannot_supply_options_or_invalid_ports() {
        for bad in [
            "-oProxyCommand=whoami",
            "host name",
            "@air-ts",
            "air-ts:0",
            "air-ts:65536",
        ] {
            assert!(
                ssh_argv("ssh", bad, &["x".into()]).is_err(),
                "accepted {bad:?}"
            );
        }
    }

    #[test]
    fn ssh_argv_refuses_cluster_paths_and_empty_hosts() {
        assert!(ssh_argv("ssh", "deploy/demo-api@physis-loop", &["x".into()]).is_err());
        assert!(ssh_argv("ssh", "", &["x".into()]).is_err());
        assert!(ssh_argv("ssh", "omo-ts", &[]).is_err());
    }

    #[test]
    fn kubectl_argv_scopes_namespace_and_preserves_command() {
        let argv = kubectl_argv(
            "kubectl",
            "pod/demo-api-abc@physis-loop",
            &["sh".into(), "-c".into(), "echo ok".into()],
        )
        .unwrap();
        assert_eq!(
            argv,
            vec![
                "kubectl",
                "-n",
                "physis-loop",
                "exec",
                "pod/demo-api-abc",
                "--",
                "sh",
                "-c",
                "echo ok"
            ]
        );
    }

    #[test]
    fn kubectl_argv_refuses_non_pod_targets() {
        assert!(kubectl_argv("kubectl", "deploy/demo-api@physis-loop", &["x".into()]).is_err());
        assert!(kubectl_argv("kubectl", "pod/@physis-loop", &["x".into()]).is_err());
        assert!(kubectl_argv("kubectl", "pod/demo-api-abc@physis-loop", &[]).is_err());
    }
}
