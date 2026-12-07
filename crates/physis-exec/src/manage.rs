//! B2 — manage a fleet node through the ssh leg, default-deny.
//!
//! Only a fixed verb whitelist and a conservative unit-name shape are
//! accepted. Mutating verbs (`start`, `stop`, `restart`) require an injected
//! `Authorizer`; with no authorizer configured they are refused before any
//! command is built. `status` is read-only. Mutations require a routed plan
//! and a writable audit log before the remote command is executed.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::fleet::{Runner, SystemRunner};
use crate::trace;
use crate::{ExecOutcome, ExecRequest, RunReport};

/// Injected authorization for mutating service actions.
///
/// Fail-closed: `None` (no authorizer configured) refuses every mutation.
/// The caller supplies explicit authorization for a specific request.
pub trait Authorizer {
    /// Returns true when the caller may run `verb` on `unit` at `node`.
    fn may_mutate(&self, node: &str, verb: &str, unit: &str) -> bool;
}

/// Authorizer that refuses every mutation. Used when no policy is configured.
pub struct DenyAll;
impl Authorizer for DenyAll {
    fn may_mutate(&self, _node: &str, _verb: &str, _unit: &str) -> bool {
        false
    }
}

/// The only service verbs this build will run remotely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Restart,
    Start,
    Stop,
    Status,
}

impl Verb {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "restart" => Ok(Self::Restart),
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            "status" => Ok(Self::Status),
            other => bail!("refused: unknown verb `{other}` (restart|start|stop|status)"),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Status => "status",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub node: String,
    pub verb: Verb,
    pub unit: String,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub allowed: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub receipt_id: Option<String>,
}

/// Reject anything that is not a plain systemd unit name. Keeps the argv from
/// becoming a shell string (`;`, spaces, `..`, a leading `-` which systemctl
/// would read as an option).
pub fn validate_unit(unit: &str) -> Result<()> {
    if unit.is_empty() {
        bail!("refused: unit is empty");
    }
    if unit.len() > 128 {
        bail!("refused: unit name too long");
    }
    if unit.starts_with('-') {
        bail!("refused: unit must not start with `-`");
    }
    let ok = unit
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | ':' | '-'));
    if !ok {
        bail!("refused: unit `{unit}` contains characters outside [A-Za-z0-9@._:-]");
    }
    Ok(())
}

/// The ssh argv for a request, after validation.
pub fn manage_argv(ssh_bin: &str, req: &Request) -> Result<Vec<String>> {
    validate_unit(&req.unit)?;
    crate::fleet::ssh_argv(
        ssh_bin,
        &req.node,
        &[
            "systemctl".to_string(),
            req.verb.as_str().to_string(),
            req.unit.clone(),
        ],
    )
}

/// Run a read-only request. Mutations must use [`manage_authorized`].
pub fn manage(
    runner: &dyn Runner,
    _authorizer: Option<&dyn Authorizer>,
    ssh_bin: &str,
    req: &Request,
) -> Result<Outcome> {
    if req.verb != Verb::Status {
        bail!("refused: mutation requires the audited management path");
    }
    let argv = manage_argv(ssh_bin, req)?;
    let out = runner.run(&argv)?;
    Ok(Outcome {
        allowed: true,
        exit_code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        receipt_id: None,
    })
}

/// Execute a specifically authorized mutation through the SSH capability route.
/// An intent is recorded before spawn; a failed receipt write is reported as an
/// uncertain outcome because the remote operation may already have happened.
pub fn manage_authorized(
    root: &Path,
    runner: &dyn Runner,
    authorizer: Option<&dyn Authorizer>,
    ssh_bin: &str,
    req: &Request,
) -> Result<Outcome> {
    if req.verb == Verb::Status {
        return manage(runner, authorizer, ssh_bin, req);
    }
    let argv = manage_argv(ssh_bin, req)?;
    let auth = authorizer.context("refused: mutating service actions require authorization")?;
    anyhow::ensure!(
        auth.may_mutate(&req.node, req.verb.as_str(), &req.unit),
        "refused: service action not authorized"
    );
    let attempt = uuid::Uuid::new_v4();
    let plan = crate::plan(&ExecRequest {
        intent: format!(
            "systemctl {} {} (attempt {attempt})",
            req.verb.as_str(),
            req.unit
        ),
        caps: vec!["process.remote".to_string()],
        target: Some(req.node.clone()),
        command: vec![
            "systemctl".to_string(),
            req.verb.as_str().to_string(),
            req.unit.clone(),
        ],
        available: vec!["ssh".to_string()],
        ..Default::default()
    })?;
    anyhow::ensure!(
        plan.accepted && plan.executor.as_deref() == Some("ssh"),
        "refused: no SSH capability route"
    );
    let paths = physis_store::StorePaths::for_tree(root);
    physis_store::append_observation(
        &paths,
        physis_kernel::Observation::new("exec", format!("fleet-action:{attempt}")).with_body(
            format!(
                "started node={} verb={} unit={}",
                req.node,
                req.verb.as_str(),
                req.unit
            ),
        ),
    )
    .context("refused: cannot record action intent")?;
    let result = runner.run(&argv);
    let exit_code = result.as_ref().ok().and_then(|out| out.status.code());
    let report = RunReport {
        outcome: ExecOutcome {
            argv,
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
        },
        config_path: None,
        executor: "ssh".to_string(),
        // Remote execution: strace cannot attach on the far host.
        file_trace: trace::FileTrace::unrecorded("off"),
    };
    let receipt = crate::world::record_action_receipt_checked(
        root,
        &plan,
        &report,
        physis_kernel::ActorId("fleet:manage".into()),
    )
    .context("service action may have run; audit receipt could not be recorded")?;
    let out = result.context("service action outcome unavailable; action may have run and a failure receipt was recorded")?;
    Ok(Outcome {
        allowed: true,
        exit_code,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        receipt_id: Some(receipt.id()),
    })
}

/// Convenience for the CLI: real runner, same audited path.
pub fn manage_node(
    root: &Path,
    ssh_bin: &str,
    authorizer: Option<&dyn Authorizer>,
    req: &Request,
) -> Result<Outcome> {
    manage_authorized(root, &SystemRunner, authorizer, ssh_bin, req)
        .with_context(|| format!("manage {}", req.node))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    struct Fake(Vec<u8>);
    impl Runner for Fake {
        fn run(&self, _argv: &[String]) -> Result<Output> {
            Ok(Output {
                status: ExitStatus::from_raw(0),
                stdout: self.0.clone(),
                stderr: Vec::new(),
            })
        }
    }

    struct AllowAll;
    impl Authorizer for AllowAll {
        fn may_mutate(&self, _: &str, _: &str, _: &str) -> bool {
            true
        }
    }

    struct DenySpecific;
    impl Authorizer for DenySpecific {
        fn may_mutate(&self, _node: &str, verb: &str, unit: &str) -> bool {
            verb == "stop" && unit == "nginx"
        }
    }

    fn req(unit: &str) -> Request {
        Request {
            node: "air".into(),
            verb: Verb::Restart,
            unit: unit.into(),
        }
    }

    #[test]
    fn accepts_a_plain_unit() {
        assert!(validate_unit("nginx").is_ok());
        assert!(validate_unit("physis-backend@blue.service").is_ok());
    }

    #[test]
    fn refuses_shell_metacharacters_and_traversal() {
        for bad in ["a; rm -rf /", "a b", "../etc", "a|b", "a$b", "a`id`", "-rf"] {
            assert!(validate_unit(bad).is_err(), "should refuse {bad:?}");
        }
        assert!(validate_unit("").is_err());
    }

    #[test]
    fn unknown_verb_is_refused() {
        assert!(Verb::parse("reload").is_err());
        assert!(Verb::parse("status").is_ok());
    }

    #[test]
    fn argv_uses_only_validated_remote_arguments() {
        let argv = manage_argv("ssh", &req("nginx")).unwrap();
        assert_eq!(
            argv,
            vec![
                "ssh",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "--",
                "air",
                "systemctl",
                "restart",
                "nginx",
            ]
        );
    }

    #[test]
    fn k8s_style_node_is_refused_before_spawn() {
        let mut r = req("nginx");
        r.node = "kind/name@ns".into();
        assert!(manage_argv("ssh", &r).is_err());
    }

    #[test]
    fn status_runs_without_authorizer() {
        let mut request = req("nginx");
        request.verb = Verb::Status;
        let out = manage(&Fake(b"active\n".to_vec()), None, "ssh", &request).unwrap();
        assert!(out.allowed);
        assert_eq!(out.stdout, "active\n");
    }

    #[test]
    fn mutation_is_refused_without_authorizer() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            manage_authorized(root.path(), &Fake(Vec::new()), None, "ssh", &req("nginx")).is_err()
        );
    }

    #[test]
    fn mutation_is_refused_when_authorizer_denies() {
        let root = tempfile::tempdir().unwrap();
        assert!(manage_authorized(
            root.path(),
            &Fake(Vec::new()),
            Some(&DenyAll),
            "ssh",
            &req("nginx")
        )
        .is_err());
    }

    #[test]
    fn authorized_mutation_records_a_receipt() {
        let root = tempfile::tempdir().unwrap();
        let request = req("nginx");
        let out = manage_authorized(
            root.path(),
            &Fake(Vec::new()),
            Some(&AllowAll),
            "ssh",
            &request,
        )
        .unwrap();
        assert_eq!(out.exit_code, Some(0));
        let paths = physis_store::StorePaths::for_tree(root.path());
        let (rows, truncated) = physis_store::load_observations(&paths.observations());
        assert!(!truncated);
        assert!(rows.iter().any(|o| o.subject.starts_with("fleet-action:")));
        let recorded = rows
            .iter()
            .find(|o| o.subject.starts_with("receipt:"))
            .unwrap();
        let receipt: physis_kernel::ActionReceipt = serde_json::from_str(&recorded.body).unwrap();
        assert!(receipt.validate());
        assert_eq!(recorded.subject, format!("receipt:{}", receipt.id()));
        let intent = rows
            .iter()
            .find(|o| o.subject.starts_with("fleet-action:"))
            .unwrap();
        assert!(receipt
            .proposal
            .contains(intent.subject.trim_start_matches("fleet-action:")));
        assert_eq!(receipt.target, "air");
        assert_eq!(receipt.world_after.0, recorded.seq);
        assert!(receipt.action.iter().any(|arg| arg == "restart"));
    }

    #[test]
    fn mutation_does_not_spawn_when_audit_log_cannot_be_opened() {
        struct NeverRun;
        impl Runner for NeverRun {
            fn run(&self, _: &[String]) -> Result<Output> {
                panic!("must not spawn");
            }
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".physis-next"), "not a directory").unwrap();
        assert!(manage_authorized(
            root.path(),
            &NeverRun,
            Some(&AllowAll),
            "ssh",
            &req("nginx")
        )
        .is_err());
    }

    #[test]
    fn mutation_runs_when_authorizer_allows() {
        let root = tempfile::tempdir().unwrap();
        let out = manage_authorized(
            root.path(),
            &Fake(b"ok\n".to_vec()),
            Some(&AllowAll),
            "ssh",
            &req("nginx"),
        )
        .unwrap();
        assert_eq!(out.stdout, "ok\n");
    }

    #[test]
    fn authorizer_can_allow_some_deny_others() {
        let root = tempfile::tempdir().unwrap();
        let mut stop_ok = req("nginx");
        stop_ok.verb = Verb::Stop;
        assert!(manage_authorized(
            root.path(),
            &Fake(b"stopped\n".to_vec()),
            Some(&DenySpecific),
            "ssh",
            &stop_ok,
        )
        .is_ok());

        let mut restart_denied = req("nginx");
        restart_denied.verb = Verb::Restart;
        assert!(manage_authorized(
            root.path(),
            &Fake(Vec::new()),
            Some(&DenySpecific),
            "ssh",
            &restart_denied,
        )
        .is_err());
    }

    #[test]
    fn mutating_actions_are_refused_before_spawn() {
        assert!(manage(&Fake(Vec::new()), None, "ssh", &req("nginx")).is_err());
        assert!(manage(&Fake(Vec::new()), Some(&AllowAll), "ssh", &req("nginx")).is_err());
    }

    #[test]
    fn failed_spawn_still_records_a_failure_receipt() {
        struct Failed;
        impl Runner for Failed {
            fn run(&self, _: &[String]) -> Result<Output> {
                bail!("simulated spawn failure")
            }
        }
        let root = tempfile::tempdir().unwrap();
        let err = manage_authorized(root.path(), &Failed, Some(&AllowAll), "ssh", &req("nginx"))
            .unwrap_err();
        assert!(format!("{err:#}").contains("may have run"));
        let paths = physis_store::StorePaths::for_tree(root.path());
        let (rows, _) = physis_store::load_observations(&paths.observations());
        let record = rows
            .iter()
            .find(|o| o.subject.starts_with("receipt:"))
            .unwrap();
        let receipt: physis_kernel::ActionReceipt = serde_json::from_str(&record.body).unwrap();
        assert_eq!(receipt.verdict, physis_kernel::Verdict::Fail);
    }

    #[test]
    fn manage_reports_output() {
        let mut request = req("nginx");
        request.verb = Verb::Status;
        let out = manage(&Fake(b"active\n".to_vec()), None, "ssh", &request).unwrap();
        assert!(out.allowed);
        assert_eq!(out.stdout, "active\n");
    }
}
