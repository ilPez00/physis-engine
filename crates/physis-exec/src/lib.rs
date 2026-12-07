//! `physis-exec` — the executor adapter layer.
//!
//! One conceptual operation: compile an *action* (intent + required
//! capabilities + command) into the smallest environment it actually needs,
//! then (only when asked) execute it.
//!
//! Boundaries:
//! - `physis-kernel` owns capability semantics, deterministic selection and
//!   the world `ActionReceipt`.
//! - this crate owns executor-specific reality: plan construction and the
//!   mirrord session adapter (`mirrord.rs`).
//! - CLI and MCP are thin projections over [`plan`] / [`run_plan`], so their
//!   outputs are structurally identical by construction.

pub mod fleet;
pub mod manage;
pub mod mirrord;
pub mod net;
pub mod openlineage;
pub mod remote;
pub mod trace;
pub mod world;

use std::time::Duration;

use anyhow::{Context, Result};
use physis_kernel::{Capability, ExecutorSelection, RouteDecision};
use serde::Serialize;

pub use mirrord::{ExecOutcome, IncomingMode};
pub use world::{record_action_receipt, record_action_receipt_rows};

/// Executors this build knows how to plan for. Order is the explicit,
/// deterministic tie-break when two candidates expose equal excess surface.
pub fn default_executors() -> Vec<String> {
    vec![
        "local".to_string(),
        "mirrord".to_string(),
        "ssh".to_string(),
    ]
}

/// A request to compile an action into a route plan.
#[derive(Debug, Clone, Default)]
pub struct ExecRequest {
    /// Semantic intent, shown in the plan (never used for capability inference).
    pub intent: String,
    /// Required capabilities, canonical strings. The router fails closed on
    /// unknown values; it never guesses intent from prose.
    pub caps: Vec<String>,
    /// Target environment (e.g. `deployment/demo-api@physis-loop`).
    pub target: Option<String>,
    /// Command argv (argv[0] = binary). Never reordered.
    pub command: Vec<String>,
    /// Incoming traffic mode (mirrord).
    pub incoming_mode: IncomingMode,
    /// Ports for incoming steal; required when mode is `Steal`.
    pub incoming_ports: Vec<u16>,
    /// Explicit session key override; generated when absent.
    pub session_key: Option<String>,
    /// Executor labels to consider; defaults to [`default_executors`].
    pub available: Vec<String>,
}

/// One executor that was considered and rejected.
#[derive(Debug, Clone, Serialize)]
pub struct PlanRejection {
    pub executor: String,
    pub missing: Vec<String>,
    pub reason: String,
}

/// Deterministic, inspectable route plan — the object the CLI and MCP both emit.
#[derive(Debug, Clone, Serialize)]
pub struct RoutePlan {
    /// Semantic intent.
    pub intent: String,
    /// Canonical requirements, declared order.
    pub requirements: Vec<String>,
    /// Winning executor label (null when nothing satisfies the requirements).
    pub executor: Option<String>,
    /// Where the process runs: `local` (mirrord/local/docker) or `target` (ssh/k8s).
    pub execution_process: String,
    /// Target environment string, when one is declared.
    pub target: Option<String>,
    /// Command argv as routed.
    pub command: Vec<String>,
    /// Capabilities the winning executor supplies.
    pub supplied: Vec<String>,
    /// Requirements plain-local cannot satisfy — reality borrowed from a target.
    pub borrowed: Vec<String>,
    /// Supplied-but-unrequested surface (least-excess criterion audit).
    pub excess: Vec<String>,
    /// Executors considered and rejected, each with a deterministic reason.
    pub rejected: Vec<PlanRejection>,
    /// Deterministic selection reason.
    pub reason: String,
    /// True when a winning executor was selected.
    pub accepted: bool,
    /// True when this plan is being executed (plan mode keeps it false).
    pub will_execute: bool,
    /// Incoming mode label (`off`/`steal`), when the executor supports it.
    pub incoming_mode: Option<String>,
    /// Incoming ports under steal.
    pub incoming_ports: Vec<u16>,
    /// Session key scoping filtered incoming traffic (not a secret).
    pub session_key: Option<String>,
    /// Generated mirrord session config (only for the mirrord executor).
    pub mirrord_config: Option<serde_json::Value>,
}

/// Map requirements onto the mirrord session features they imply.
fn mirrord_request(req: &ExecRequest, decision: &RouteDecision) -> mirrord::MirrordConfigRequest {
    let has = |c: Capability| decision.requirements.contains(&c);
    mirrord::MirrordConfigRequest {
        target: req.target.clone().unwrap_or_default(),
        incoming_mode: req.incoming_mode,
        incoming_ports: req.incoming_ports.clone(),
        session_key: req.session_key.clone(),
        needs_env: has(Capability::EnvironmentTarget),
        needs_outgoing: has(Capability::NetworkCluster) || has(Capability::DnsCluster),
        needs_fs_read: has(Capability::FilesystemTargetRead)
            || has(Capability::FilesystemTargetWrite),
        needs_fs_write: has(Capability::FilesystemTargetWrite),
    }
}

/// Compile an action into a route plan. Pure: never spawns anything.
///
/// Fails closed on unknown capabilities and on unsafe mirrord requests
/// (e.g. unfiltered incoming steal).
pub fn plan(req: &ExecRequest) -> Result<RoutePlan> {
    let cap_refs: Vec<&str> = req.caps.iter().map(String::as_str).collect();
    let requirements = ExecutorSelection::parse_requirements(&cap_refs)
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("action declared capabilities the router does not know")?;

    let available = if req.available.is_empty() {
        default_executors()
    } else {
        req.available.clone()
    };

    let decision = ExecutorSelection::route(&requirements, &available);

    let execution_process = match decision.chosen.as_deref() {
        Some("ssh") | Some("k8s") => "target",
        Some(_) => "local",
        None => "none",
    }
    .to_string();

    // mirrord-specific config, generated only when mirrord won.
    let (mirrord_config, session_key) = if decision.chosen.as_deref() == Some("mirrord") {
        let mreq = mirrord_request(req, &decision);
        let (cfg, key) =
            mirrord::generate_config(&mreq).context("mirrord session config refused")?;
        (Some(cfg), key)
    } else {
        (None, None)
    };

    let incoming_mode = if decision.accepted() {
        Some(
            match req.incoming_mode {
                IncomingMode::Off => "off",
                IncomingMode::Steal => "steal",
            }
            .to_string(),
        )
    } else {
        None
    };

    Ok(RoutePlan {
        intent: req.intent.clone(),
        requirements: decision
            .requirements
            .iter()
            .map(|c| c.as_str().to_string())
            .collect(),
        executor: decision.chosen.clone(),
        execution_process,
        target: req.target.clone(),
        command: req.command.clone(),
        supplied: decision
            .supplied
            .iter()
            .map(|c| c.as_str().to_string())
            .collect(),
        borrowed: decision
            .borrowed
            .iter()
            .map(|c| c.as_str().to_string())
            .collect(),
        excess: decision
            .excess
            .iter()
            .map(|c| c.as_str().to_string())
            .collect(),
        rejected: decision
            .rejected
            .iter()
            .map(|r| PlanRejection {
                executor: r.executor.clone(),
                missing: r.missing.iter().map(|c| c.as_str().to_string()).collect(),
                reason: r.reason.clone(),
            })
            .collect(),
        reason: decision.reason.clone(),
        accepted: decision.accepted(),
        will_execute: false,
        incoming_mode,
        incoming_ports: req.incoming_ports.clone(),
        session_key,
        mirrord_config,
    })
}

/// Result of an executed plan: the bounded process outcome plus the config
/// path that was materialized (for disclosure/debugging).
#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    /// Bounded execution outcome.
    pub outcome: ExecOutcome,
    /// mirrord config file written for this session, when applicable.
    pub config_path: Option<String>,
    /// Executor that ran.
    pub executor: String,
    /// File accesses the run made, as traced by `trace.rs`. Untraced executors
    /// (remote, sandboxed, manage) carry an explicit `unrecorded` reason
    /// instead of silent absence.
    pub file_trace: trace::FileTrace,
}

/// Execute a plan. Refuses plans with no winning executor. `ssh` spawns via
/// the system ssh client (BatchMode, bounded connect); `k8s` spawns via
/// `kubectl exec` on `pod/<name>[@<ns>]` targets only.
///
/// Reads `MIRRORD_BIN` / `SSH_BIN` / `KUBECTL_BIN` from the process
/// environment. Use [`run_plan_with`] to supply an injected [`Env`] instead —
/// which is how a test exercises a non-default binary without mutating global
/// state, and how two runtimes in one process can name different executors.
pub fn run_plan(
    plan: &RoutePlan,
    timeout: Duration,
    config_dir: &std::path::Path,
) -> Result<RunReport> {
    run_plan_with(plan, timeout, config_dir, &physis_config::env::system())
}

/// As [`run_plan`], with an injected environment.
pub fn run_plan_with(
    plan: &RoutePlan,
    timeout: Duration,
    config_dir: &std::path::Path,
    env: &dyn physis_config::env::Env,
) -> Result<RunReport> {
    let executor = plan
        .executor
        .clone()
        .context("no executor satisfies the requirements; nothing to run")?;
    match executor.as_str() {
        "local" => {
            let (outcome, file_trace) = trace::trace_run(&plan.command, timeout, env)?;
            Ok(RunReport {
                outcome,
                config_path: None,
                executor,
                file_trace,
            })
        }
        "mirrord" => {
            let target = plan
                .target
                .as_deref()
                .context("mirrord requires a target (e.g. deployment/demo-api@namespace)")?;
            let cfg = plan
                .mirrord_config
                .as_ref()
                .context("plan has no generated mirrord config; replan first")?;
            let outcome = mirrord::run(target, cfg, config_dir, &plan.command, timeout, env)?;
            let config_path = Some(
                config_dir
                    .join(mirrord::CONFIG_FILE_NAME)
                    .to_string_lossy()
                    .into_owned(),
            );
            Ok(RunReport {
                outcome,
                config_path,
                executor,
                file_trace: trace::FileTrace::unrecorded("off"),
            })
        }
        "ssh" => {
            let target = plan
                .target
                .as_deref()
                .context("ssh requires a target (`[user@]host[:port]`)")?;
            let argv = remote::ssh_argv(&remote::ssh_bin(env), target, &plan.command)?;
            let outcome = mirrord::run_bounded(&argv, timeout)?;
            Ok(RunReport {
                outcome,
                config_path: None,
                executor,
                file_trace: trace::FileTrace::unrecorded("off"),
            })
        }
        "k8s" => {
            let target = plan
                .target
                .as_deref()
                .context("k8s requires a target (`pod/<name>[@<ns>]`)")?;
            let argv = remote::kubectl_argv(&remote::kubectl_bin(env), target, &plan.command)?;
            let outcome = mirrord::run_bounded(&argv, timeout)?;
            Ok(RunReport {
                outcome,
                config_path: None,
                executor,
                file_trace: trace::FileTrace::unrecorded("off"),
            })
        }
        other => anyhow::bail!(
            "executor `{other}` was routed but has no spawn path in this build (route-only)"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_request() -> ExecRequest {
        ExecRequest {
            intent: "verify local demo-api against cluster reality".to_string(),
            caps: vec![
                "process.local".into(),
                "network.cluster".into(),
                "dns.cluster".into(),
                "environment.target".into(),
            ],
            target: Some("deployment/demo-api@physis-loop".into()),
            command: vec!["echo".into(), "hello".into()],
            ..Default::default()
        }
    }

    #[test]
    fn plan_routes_cluster_reality_to_mirrord_and_borrows_target_bits() {
        let plan = plan(&demo_request()).unwrap();
        assert!(plan.accepted);
        assert_eq!(plan.executor.as_deref(), Some("mirrord"));
        assert_eq!(plan.execution_process, "local");
        assert_eq!(
            plan.borrowed,
            vec!["network.cluster", "dns.cluster", "environment.target"]
        );
        assert!(!plan.will_execute, "plan mode must never execute");
        assert!(plan.mirrord_config.is_some());
        assert_eq!(plan.incoming_mode.as_deref(), Some("off"));
        // Local was considered and rejected with per-capability gaps.
        let local = plan
            .rejected
            .iter()
            .find(|r| r.executor == "local")
            .unwrap();
        assert!(local.missing.contains(&"network.cluster".to_string()));
        assert!(local.missing.contains(&"dns.cluster".to_string()));
    }

    #[test]
    fn plan_for_plain_local_borrows_nothing() {
        let req = ExecRequest {
            caps: vec!["process.local".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        assert_eq!(plan.executor.as_deref(), Some("local"));
        assert!(plan.borrowed.is_empty());
        assert!(plan.mirrord_config.is_none());
        assert_eq!(plan.execution_process, "local");
    }

    #[test]
    fn plan_fails_closed_on_unknown_capability() {
        let req = ExecRequest {
            caps: vec!["quantum.teleport".into()],
            ..Default::default()
        };
        let err = plan(&req).unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("quantum.teleport"), "got: {chain}");
    }

    #[test]
    fn plan_reflects_requirements_into_mirrord_config_features() {
        let mut req = demo_request();
        req.caps.push("filesystem.target.read".into());
        let plan = plan(&req).unwrap();
        let cfg = plan.mirrord_config.as_ref().unwrap();
        assert_eq!(cfg["feature"]["fs"], "read");
        assert_eq!(cfg["feature"]["env"], true);
        assert_eq!(cfg["feature"]["network"]["dns"]["enabled"], true);
        assert_eq!(cfg["feature"]["network"]["outgoing"]["tcp"], true);
        assert!(cfg["feature"]["network"].get("incoming").is_none());
    }

    #[test]
    fn plan_generates_filtered_steal_config_when_incoming_required() {
        let mut req = demo_request();
        req.caps.push("traffic.incoming.filtered".into());
        req.incoming_mode = IncomingMode::Steal;
        req.incoming_ports = vec![8080];
        let plan = plan(&req).unwrap();
        let cfg = plan.mirrord_config.as_ref().unwrap();
        assert_eq!(cfg["feature"]["network"]["incoming"]["mode"], "steal");
        assert_eq!(cfg["feature"]["network"]["incoming"]["ports"][0], 8080);
        let header = cfg["feature"]["network"]["incoming"]["http_filter"]["header_filter"]
            .as_str()
            .unwrap();
        assert!(header.contains("baggage"));
        let key = plan.session_key.as_deref().unwrap();
        assert!(header.contains(key));
    }

    #[test]
    fn steal_without_ports_is_refused_at_plan_time() {
        let mut req = demo_request();
        req.incoming_mode = IncomingMode::Steal;
        let err = format!("{:#}", plan(&req).unwrap_err());
        assert!(err.contains("explicit ports"), "got: {err}");
    }

    #[test]
    fn rejected_plan_has_no_executor_and_a_reason() {
        let req = ExecRequest {
            caps: vec!["gpu".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        assert!(!plan.accepted);
        assert_eq!(plan.executor, None);
        assert_eq!(plan.execution_process, "none");
        assert!(plan.reason.contains("no executor"));
        // Every considered executor explains its gap.
        assert_eq!(plan.rejected.len(), 3);
        assert!(plan
            .rejected
            .iter()
            .all(|r| r.missing.contains(&"gpu".to_string())));
    }

    #[test]
    fn run_plan_refuses_when_no_executor_was_selected() {
        let req = ExecRequest {
            caps: vec!["gpu".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        let err = run_plan(&plan, Duration::from_secs(1), &std::env::temp_dir())
            .unwrap_err()
            .to_string();
        assert!(err.contains("no executor"), "got: {err}");
    }

    #[test]
    fn run_plan_local_executes_only_after_a_successful_route() {
        let req = ExecRequest {
            caps: vec!["process.local".into()],
            command: vec!["sh".into(), "-c".into(), "echo planned".into()],
            ..Default::default()
        };
        let mut plan = plan(&req).unwrap();
        assert!(plan.accepted);
        plan.will_execute = true;
        let report = run_plan(&plan, Duration::from_secs(5), &std::env::temp_dir()).unwrap();
        assert_eq!(report.outcome.exit_code, Some(0));
        assert!(report.outcome.stdout.contains("planned"));
        assert!(report.config_path.is_none());
    }

    #[test]
    fn run_plan_mirrord_fails_loudly_when_binary_is_missing() {
        let plan = plan(&demo_request()).unwrap();
        let old = std::env::var("MIRRORD_BIN").ok();
        std::env::set_var("MIRRORD_BIN", "mirrord-not-installed-abc");
        let result = run_plan(&plan, Duration::from_secs(2), &std::env::temp_dir());
        match old {
            Some(v) => std::env::set_var("MIRRORD_BIN", v),
            None => std::env::remove_var("MIRRORD_BIN"),
        }
        let err = result.unwrap_err().to_string();
        assert!(err.contains("mirrord-not-installed-abc"), "got: {err}");
    }

    fn with_env(key: &str, val: &str) -> Option<String> {
        let old = std::env::var(key).ok();
        std::env::set_var(key, val);
        old
    }

    fn restore_env(key: &str, old: Option<String>) {
        match old {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn ssh_run_plan_dispatches_through_ssh_argv() {
        // Hermetic: SSH_BIN points at echo, so no network is touched; the
        // exit-0 outcome proves argv construction + dispatch wiring.
        let old = with_env("SSH_BIN", "/bin/echo");
        let req = ExecRequest {
            intent: "check remote host".into(),
            caps: vec!["process.remote".into()],
            target: Some("testhost".into()),
            command: vec!["echo".into(), "hi".into()],
            available: vec!["ssh".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        assert_eq!(plan.executor.as_deref(), Some("ssh"));
        let report = run_plan(&plan, Duration::from_secs(10), &std::env::temp_dir()).unwrap();
        restore_env("SSH_BIN", old);
        assert_eq!(report.executor, "ssh");
        assert_eq!(report.outcome.exit_code, Some(0));
        assert!(report.config_path.is_none());
    }

    #[test]
    fn k8s_run_plan_dispatches_through_kubectl_argv() {
        let old = with_env("KUBECTL_BIN", "/bin/echo");
        let req = ExecRequest {
            intent: "check pod".into(),
            caps: vec!["process.remote".into()],
            target: Some("pod/demo-abc@physis-loop".into()),
            command: vec!["echo".into(), "hi".into()],
            available: vec!["k8s".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        assert_eq!(plan.executor.as_deref(), Some("k8s"));
        let report = run_plan(&plan, Duration::from_secs(10), &std::env::temp_dir()).unwrap();
        restore_env("KUBECTL_BIN", old);
        assert_eq!(report.executor, "k8s");
        assert_eq!(report.outcome.exit_code, Some(0));
    }

    #[test]
    fn k8s_run_plan_refuses_deploy_targets_with_guidance() {
        let req = ExecRequest {
            intent: "check deploy".into(),
            caps: vec!["process.remote".into()],
            target: Some("deploy/demo-api@physis-loop".into()),
            command: vec!["echo".into(), "hi".into()],
            available: vec!["k8s".into()],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        let err = run_plan(&plan, Duration::from_secs(2), &std::env::temp_dir())
            .unwrap_err()
            .to_string();
        assert!(err.contains("pod/<name>"), "got: {err}");
    }

    #[test]
    fn plan_never_spawns_in_plan_mode() {
        // A command that would create a marker file; plan mode must not.
        let dir = std::env::temp_dir();
        let marker = dir.join(format!("physis-exec-plan-marker-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let req = ExecRequest {
            caps: vec!["process.local".into()],
            command: vec![
                "sh".into(),
                "-c".into(),
                format!("touch {}", marker.display()),
            ],
            ..Default::default()
        };
        let plan = plan(&req).unwrap();
        assert!(plan.accepted);
        assert!(!plan.will_execute);
        assert!(!marker.exists(), "plan mode must never spawn the command");
    }
}
