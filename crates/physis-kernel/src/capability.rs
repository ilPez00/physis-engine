//! Capability-driven executor selection.
//!
//! Inspired by tpt-telos's `@boundary(...)` routing (tpt-telos-router) and
//! the `.physis-capabilities` manifest discipline: actions declare
//! requirements (capabilities), and the router deterministically selects
//! a compatible executor. Unknown / unsatisfiable requirements fail closed
//! with an explicit diagnostic.
//!
//! Salvage provenance: tpt-telos-router `Target` enum + `RoutingDiagnostic`
//! — generalized from Rust/Go/Python targets to capability-based executors.
//! Receipt: `research/quarry/tpt/STEAL_MATRIX.md` "capability_router" row.
//!
//! Capability semantics describe *what reality the process needs*, not where
//! bytes execute. In particular `mirrord` runs a LOCAL process while lending
//! it parts of a target Kubernetes environment: it therefore provides
//! `process.local` + cluster network/DNS/target-environment, and never
//! `process.remote` (nothing is spawned remotely).

use serde::{Deserialize, Serialize};

/// Capabilities an action or executor may declare.
///
/// These describe the environmental requirements or provisions of an
/// execution target. A capability must come from BOTH a write site
/// (executor provides it) AND a read site (action declares it) to be
/// considered live — matching the `.physis-capabilities` two-half check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Capability {
    /// network.cluster: can resolve cluster-internal DNS and reach peer services.
    NetworkCluster,
    /// dns.cluster: cluster DNS resolution capability.
    DnsCluster,
    /// filesystem.local: access to the local filesystem (read/write).
    FilesystemLocal,
    /// filesystem.target.read: read access to the target environment's filesystem.
    FilesystemTargetRead,
    /// filesystem.target.write: write access to the target environment's filesystem.
    FilesystemTargetWrite,
    /// environment.target: the target environment's variables/secrets are visible.
    /// `environment.remote` is accepted as a compatibility alias.
    EnvironmentTarget,
    /// process.local: can spawn processes locally.
    ProcessLocal,
    /// process.remote: can spawn processes on a remote host/cluster.
    ProcessRemote,
    /// traffic.incoming: receives incoming network traffic.
    TrafficIncoming,
    /// traffic.incoming.filtered: receives only session-filtered incoming traffic
    /// (e.g. mirrord HTTP header filter scoped to one session key).
    TrafficIncomingFiltered,
    /// gpu: GPU hardware available.
    Gpu,
    /// browser: browser-based environment.
    Browser,
    /// hardware: direct hardware access (GPIO, sensors, etc.).
    Hardware,
    /// privileged: elevated privileges.
    Privileged,
}

impl Capability {
    /// Returns the canonical string form of this capability.
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::NetworkCluster => "network.cluster",
            Capability::DnsCluster => "dns.cluster",
            Capability::FilesystemLocal => "filesystem.local",
            Capability::FilesystemTargetRead => "filesystem.target.read",
            Capability::FilesystemTargetWrite => "filesystem.target.write",
            Capability::EnvironmentTarget => "environment.target",
            Capability::ProcessLocal => "process.local",
            Capability::ProcessRemote => "process.remote",
            Capability::TrafficIncoming => "traffic.incoming",
            Capability::TrafficIncomingFiltered => "traffic.incoming.filtered",
            Capability::Gpu => "gpu",
            Capability::Browser => "browser",
            Capability::Hardware => "hardware",
            Capability::Privileged => "privileged",
        }
    }

    /// Parse a canonical capability string (e.g. "network.cluster" → NetworkCluster).
    ///
    /// `environment.remote` remains a compatibility alias for
    /// `environment.target`: pre-refactor callers meant the same thing.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "network.cluster" => Some(Self::NetworkCluster),
            "dns.cluster" => Some(Self::DnsCluster),
            "filesystem.local" => Some(Self::FilesystemLocal),
            "filesystem.target.read" => Some(Self::FilesystemTargetRead),
            "filesystem.target.write" => Some(Self::FilesystemTargetWrite),
            "environment.target" | "environment.remote" => Some(Self::EnvironmentTarget),
            "process.local" => Some(Self::ProcessLocal),
            "process.remote" => Some(Self::ProcessRemote),
            "traffic.incoming" => Some(Self::TrafficIncoming),
            "traffic.incoming.filtered" => Some(Self::TrafficIncomingFiltered),
            "gpu" => Some(Self::Gpu),
            "browser" => Some(Self::Browser),
            "hardware" => Some(Self::Hardware),
            "privileged" => Some(Self::Privileged),
            _ => None,
        }
    }

    /// All known capabilities (for iteration).
    pub fn all() -> &'static [Capability] {
        static ALL: [Capability; 14] = [
            Capability::NetworkCluster,
            Capability::DnsCluster,
            Capability::FilesystemLocal,
            Capability::FilesystemTargetRead,
            Capability::FilesystemTargetWrite,
            Capability::EnvironmentTarget,
            Capability::ProcessLocal,
            Capability::ProcessRemote,
            Capability::TrafficIncoming,
            Capability::TrafficIncomingFiltered,
            Capability::Gpu,
            Capability::Browser,
            Capability::Hardware,
            Capability::Privileged,
        ];
        &ALL
    }

    /// Capabilities provided by a given executor (by canonical label).
    ///
    /// This is a static mapping for known executors. In production, this
    /// list is read from the `.physis-capabilities` manifest's write-half.
    ///
    /// Honesty rules:
    /// - `local` provides process/filesystem locality only. It has no cluster
    ///   network, no cluster DNS, and no target environment.
    /// - `mirrord` runs a LOCAL process (process.local) and *lends* target
    ///   reality (network/dns/environment/target filesystem/traffic). It never
    ///   provides `process.remote`.
    /// - `ssh` spawns remotely (process.remote) with the remote environment and
    ///   host filesystem.
    pub fn supported_by(executor: &str) -> Vec<Capability> {
        match executor {
            "local" => vec![Capability::ProcessLocal, Capability::FilesystemLocal],
            "mirrord" => vec![
                Capability::ProcessLocal,
                Capability::NetworkCluster,
                Capability::DnsCluster,
                Capability::EnvironmentTarget,
                Capability::FilesystemLocal,
                Capability::FilesystemTargetRead,
                Capability::FilesystemTargetWrite,
                Capability::TrafficIncoming,
                Capability::TrafficIncomingFiltered,
            ],
            "ssh" => vec![
                Capability::ProcessRemote,
                Capability::EnvironmentTarget,
                Capability::FilesystemTargetRead,
                Capability::FilesystemTargetWrite,
            ],
            "docker" => vec![
                Capability::ProcessLocal,
                Capability::FilesystemLocal,
                Capability::NetworkCluster,
                Capability::EnvironmentTarget,
            ],
            "k8s" => vec![
                Capability::ProcessRemote,
                Capability::NetworkCluster,
                Capability::DnsCluster,
                Capability::EnvironmentTarget,
                Capability::TrafficIncoming,
            ],
            _ => Vec::new(),
        }
    }
}

/// Error when executor selection fails — fail closed with diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutorError {
    /// No executor could satisfy all required capabilities.
    CapabilityMismatch {
        /// Required capabilities.
        requirements: Vec<Capability>,
        /// Available executor labels.
        available: Vec<String>,
        /// Missing capabilities for each available executor (best-case gap).
        gaps: Vec<(String, Vec<Capability>)>,
    },
    /// At least one requirement is unknown (not a recognized Capability).
    UnknownCapability {
        unknown: Vec<String>,
        available: Vec<Capability>,
    },
}

impl std::fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecutorError::CapabilityMismatch {
                requirements,
                available,
                gaps,
            } => {
                write!(f, "no executor satisfies all required capabilities: ")?;
                for (i, c) in requirements.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", c.as_str())?;
                }
                write!(f, "\nAvailable executors: ")?;
                for (i, a) in available.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", a)?;
                }
                write!(f, "\nGaps: ")?;
                for (i, (exec, missing)) in gaps.iter().enumerate() {
                    if i > 0 {
                        write!(f, "; ")?;
                    }
                    write!(f, "{} missing ", exec)?;
                    for (j, m) in missing.iter().enumerate() {
                        if j > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", m.as_str())?;
                    }
                }
                Ok(())
            }
            ExecutorError::UnknownCapability { unknown, available } => {
                write!(f, "unknown capabilities: ")?;
                for (i, u) in unknown.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "'{}'", u)?;
                }
                write!(f, "\nKnown capabilities: ")?;
                for (i, a) in available.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", a.as_str())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ExecutorError {}

/// One executor considered by the router that did not win.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedExecutor {
    /// Executor label.
    pub executor: String,
    /// Requirements this executor could not satisfy (empty = candidate lost on excess).
    pub missing: Vec<Capability>,
    /// Extra capability surface this executor would have exposed (candidates only).
    pub excess: Vec<Capability>,
    /// Why it was not chosen (deterministic, human-readable).
    pub reason: String,
}

/// Structured, deterministic routing decision.
///
/// `chosen == None` means every candidate was rejected; `rejected` then lists
/// each considered executor with the requirements it could not satisfy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteDecision {
    /// Canonical requirements (deduplicated, declared order preserved).
    pub requirements: Vec<Capability>,
    /// Winning executor label, if any.
    pub chosen: Option<String>,
    /// Capabilities the winning executor supplies.
    pub supplied: Vec<Capability>,
    /// Requirements no plain-local execution could satisfy — the "borrowed"
    /// reality the target lends. Empty when local covers everything.
    pub borrowed: Vec<Capability>,
    /// Supplied but unrequested capability surface (least-excess criterion).
    pub excess: Vec<Capability>,
    /// Every executor considered and why it lost.
    pub rejected: Vec<RejectedExecutor>,
    /// Deterministic, human-readable selection reason.
    pub reason: String,
}

impl RouteDecision {
    /// True when a winning executor was selected.
    pub fn accepted(&self) -> bool {
        self.chosen.is_some()
    }
}

/// Deterministic executor selection driven by capability requirements.
///
/// Selection rules (deterministic, documented, measured):
/// 1. All required capabilities must be parseable (fail closed on unknown).
/// 2. Candidates are executors that satisfy *all* requirements.
/// 3. Among candidates, the one with the **least excess capability surface**
///    wins (fewest supplied-but-unrequested capabilities).
/// 4. Ties are broken by the caller-provided `available` order — an explicit,
///    stable preference list rather than an implicit map iteration.
/// 5. If no candidate satisfies all requirements, fail closed with a
///    diagnostic listing each executor's gaps.
///
/// `borrowed` reports requirements that plain `local` cannot satisfy: this is
/// the target reality an executor like `mirrord` lends to a local process.
pub struct ExecutorSelection;

impl ExecutorSelection {
    /// Select the best executor for a set of requirement strings.
    ///
    /// `requirements` should be parsed from action metadata (e.g., `.physis-capabilities`
    /// read-half entries). `available` is the list of executor labels
    /// declared by the deployment (e.g., ["local", "mirrord", "ssh"]).
    pub fn select_str(requirements: &[&str], available: &[&str]) -> Result<String, ExecutorError> {
        let reqs = Self::parse_requirements(requirements)?;
        let avail: Vec<String> = available.iter().map(|s| s.to_string()).collect();
        Self::select(&reqs, &avail)
    }

    /// Select executor given parsed Capability requirements.
    pub fn select(
        requirements: &[Capability],
        available: &[String],
    ) -> Result<String, ExecutorError> {
        let decision = Self::route(requirements, available);
        decision.chosen.ok_or_else(|| {
            let gaps: Vec<(String, Vec<Capability>)> = decision
                .rejected
                .iter()
                .map(|r| (r.executor.clone(), r.missing.clone()))
                .collect();
            ExecutorError::CapabilityMismatch {
                requirements: decision.requirements.clone(),
                available: available.to_vec(),
                gaps,
            }
        })
    }

    /// Route requirements to an executor, returning the full structured
    /// decision (winners and losers) rather than only the winner.
    pub fn route(requirements: &[Capability], available: &[String]) -> RouteDecision {
        // Deduplicate, preserve declared order (determinism).
        let mut reqs: Vec<Capability> = Vec::new();
        for r in requirements {
            if !reqs.contains(r) {
                reqs.push(*r);
            }
        }

        let local_supplied = Capability::supported_by("local");
        let borrowed: Vec<Capability> = reqs
            .iter()
            .filter(|r| !local_supplied.contains(r))
            .copied()
            .collect();

        // Empty requirements: prefer local (least surface), else first available.
        if reqs.is_empty() {
            let chosen = available
                .iter()
                .find(|a| a.as_str() == "local")
                .or_else(|| available.first())
                .cloned();
            return RouteDecision {
                requirements: reqs,
                supplied: chosen
                    .as_deref()
                    .map(Capability::supported_by)
                    .unwrap_or_default(),
                borrowed,
                excess: Vec::new(),
                rejected: Vec::new(),
                chosen,
                reason: "no requirements; local preferred, then first available".to_string(),
            };
        }

        // Evaluate every executor once.
        struct Eval {
            label: String,
            supplied: Vec<Capability>,
            missing: Vec<Capability>,
            excess: Vec<Capability>,
            order: usize,
        }
        let evals: Vec<Eval> = available
            .iter()
            .enumerate()
            .map(|(order, label)| {
                let supplied = Capability::supported_by(label);
                let missing: Vec<Capability> = reqs
                    .iter()
                    .filter(|r| !supplied.contains(r))
                    .copied()
                    .collect();
                let excess: Vec<Capability> = supplied
                    .iter()
                    .filter(|s| !reqs.contains(s))
                    .copied()
                    .collect();
                Eval {
                    label: label.clone(),
                    supplied,
                    missing,
                    excess,
                    order,
                }
            })
            .collect();

        // Candidates satisfy all requirements; minimize excess, then stable order.
        let winner = evals
            .iter()
            .filter(|e| e.missing.is_empty())
            .min_by_key(|e| (e.excess.len(), e.order));

        let chosen = winner.map(|e| e.label.clone());
        let supplied = winner.map(|e| e.supplied.clone()).unwrap_or_default();
        let excess = winner.map(|e| e.excess.clone()).unwrap_or_default();

        let rejected: Vec<RejectedExecutor> = evals
            .iter()
            .filter(|e| Some(&e.label) != chosen.as_ref())
            .map(|e| {
                let reason = if e.missing.is_empty() {
                    format!(
                        "satisfies requirements but exposes {} excess capability(s)",
                        e.excess.len()
                    )
                } else {
                    format!(
                        "missing {}",
                        e.missing
                            .iter()
                            .map(|c| c.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                RejectedExecutor {
                    executor: e.label.clone(),
                    missing: e.missing.clone(),
                    excess: e.excess.clone(),
                    reason,
                }
            })
            .collect();

        let reason = match (&chosen, winner) {
            (Some(label), Some(w)) => format!(
                "{} satisfies all {} requirement(s) with least excess surface ({} excess)",
                label,
                reqs.len(),
                w.excess.len()
            ),
            _ => "no executor satisfies all requirements".to_string(),
        };

        RouteDecision {
            requirements: reqs,
            chosen,
            supplied,
            borrowed,
            excess,
            rejected,
            reason,
        }
    }

    /// Parse requirement strings, failing closed on any unknown capability.
    pub fn parse_requirements(requirements: &[&str]) -> Result<Vec<Capability>, ExecutorError> {
        let parsed: Vec<(String, Option<Capability>)> = requirements
            .iter()
            .map(|s| (s.to_string(), Capability::parse(s)))
            .collect();

        let unknown: Vec<String> = parsed
            .iter()
            .filter(|(_, c)| c.is_none())
            .map(|(s, _)| s.clone())
            .collect();
        if !unknown.is_empty() {
            return Err(ExecutorError::UnknownCapability {
                unknown,
                available: Capability::all().to_vec(),
            });
        }

        Ok(parsed.into_iter().filter_map(|(_, c)| c).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_string_roundtrip() {
        for c in Capability::all() {
            assert_eq!(
                Capability::parse(c.as_str()),
                Some(*c),
                "roundtrip failed for {}",
                c.as_str()
            );
        }
        assert_eq!(Capability::parse("unknown.thing"), None);
    }

    #[test]
    fn environment_remote_is_a_compat_alias_for_target() {
        assert_eq!(
            Capability::parse("environment.remote"),
            Some(Capability::EnvironmentTarget)
        );
        assert_eq!(Capability::EnvironmentTarget.as_str(), "environment.target");
    }

    #[test]
    fn local_cannot_satisfy_cluster_dns() {
        let d = ExecutorSelection::route(&[Capability::DnsCluster], &["local".into()]);
        assert!(!d.accepted());
        assert_eq!(d.rejected[0].missing, vec![Capability::DnsCluster]);
    }

    #[test]
    fn local_cannot_satisfy_target_environment() {
        let d = ExecutorSelection::route(&[Capability::EnvironmentTarget], &["local".into()]);
        assert!(!d.accepted());
        assert!(d.rejected[0]
            .missing
            .contains(&Capability::EnvironmentTarget));
    }

    #[test]
    fn mirrord_satisfies_process_local_plus_cluster_reality() {
        let reqs = vec![
            Capability::ProcessLocal,
            Capability::NetworkCluster,
            Capability::DnsCluster,
            Capability::EnvironmentTarget,
        ];
        let d = ExecutorSelection::route(&reqs, &["local".into(), "mirrord".into(), "ssh".into()]);
        assert_eq!(d.chosen.as_deref(), Some("mirrord"));
        assert_eq!(
            d.borrowed,
            vec![
                Capability::NetworkCluster,
                Capability::DnsCluster,
                Capability::EnvironmentTarget
            ],
            "borrowed = requirements local cannot supply"
        );
        // Local was rejected for missing the cluster bits.
        let local = d.rejected.iter().find(|r| r.executor == "local").unwrap();
        assert_eq!(local.missing.len(), 3);
    }

    #[test]
    fn mirrord_is_not_treated_as_process_remote() {
        // Nothing in the local/mirrord pair spawns remotely.
        let d = ExecutorSelection::route(
            &[Capability::ProcessRemote],
            &["local".into(), "mirrord".into()],
        );
        assert!(!d.accepted(), "mirrord must not claim process.remote");
        // k8s (a real remote spawner) does satisfy it.
        let k = ExecutorSelection::route(&[Capability::ProcessRemote], &["k8s".into()]);
        assert_eq!(k.chosen.as_deref(), Some("k8s"));
    }

    #[test]
    fn minimal_excess_surface_wins() {
        // local+cluster network: docker (4 caps) beats mirrord (9 caps).
        let reqs = vec![Capability::ProcessLocal, Capability::NetworkCluster];
        let d = ExecutorSelection::route(&reqs, &["mirrord".into(), "docker".into()]);
        assert_eq!(d.chosen.as_deref(), Some("docker"));
        assert_eq!(
            d.excess,
            vec![Capability::FilesystemLocal, Capability::EnvironmentTarget]
        );
        let mirrord = d.rejected.iter().find(|r| r.executor == "mirrord").unwrap();
        assert!(mirrord.reason.contains("excess"));
    }

    #[test]
    fn selection_is_deterministic_across_repeated_calls() {
        let reqs = vec![
            Capability::ProcessLocal,
            Capability::NetworkCluster,
            Capability::DnsCluster,
            Capability::EnvironmentTarget,
        ];
        let avail = vec![
            "local".to_string(),
            "mirrord".to_string(),
            "ssh".to_string(),
        ];
        let first = ExecutorSelection::select(&reqs, &avail).unwrap();
        for _ in 0..50 {
            assert_eq!(ExecutorSelection::select(&reqs, &avail).unwrap(), first);
        }
        assert_eq!(first, "mirrord");
        // Reversed available list must not change a unique winner.
        let rev = vec![
            "ssh".to_string(),
            "mirrord".to_string(),
            "local".to_string(),
        ];
        assert_eq!(ExecutorSelection::select(&reqs, &rev).unwrap(), "mirrord");
    }

    #[test]
    fn executor_selection_default_local() {
        let result = ExecutorSelection::select(&[], &["local".to_string(), "mirrord".to_string()]);
        assert_eq!(result.unwrap(), "local");
    }

    #[test]
    fn executor_selection_process_local_prefers_local() {
        let result = ExecutorSelection::select(
            &[Capability::ProcessLocal],
            &["local".to_string(), "mirrord".to_string()],
        );
        assert_eq!(result.unwrap(), "local");
    }

    #[test]
    fn impossible_combination_reports_per_executor_gaps() {
        let err = ExecutorSelection::select(
            &[Capability::Gpu, Capability::ProcessRemote],
            &["local".to_string(), "ssh".to_string()],
        )
        .unwrap_err();
        match err {
            ExecutorError::CapabilityMismatch { gaps, .. } => {
                let local = gaps.iter().find(|(e, _)| e == "local").unwrap();
                assert!(local.1.contains(&Capability::Gpu));
                let ssh = gaps.iter().find(|(e, _)| e == "ssh").unwrap();
                assert!(ssh.1.contains(&Capability::Gpu));
                assert!(!ssh.1.contains(&Capability::ProcessRemote));
            }
            other => panic!("expected CapabilityMismatch, got {other:?}"),
        }
    }

    #[test]
    fn unknown_capability_fails_closed() {
        let result = ExecutorSelection::select_str(&["definitely.not.a.cap"], &["local"]);
        assert!(matches!(
            result,
            Err(ExecutorError::UnknownCapability { .. })
        ));
    }

    #[test]
    fn route_receipt_reports_supplied_and_rejected() {
        let reqs = vec![Capability::ProcessLocal, Capability::DnsCluster];
        let d = ExecutorSelection::route(&reqs, &["local".into(), "mirrord".into()]);
        assert_eq!(d.chosen.as_deref(), Some("mirrord"));
        assert!(d.supplied.contains(&Capability::ProcessLocal));
        assert!(d.supplied.contains(&Capability::DnsCluster));
        assert_eq!(d.borrowed, vec![Capability::DnsCluster]);
        // Supplied-but-unrequested surface is reported, not hidden.
        assert!(d.excess.contains(&Capability::TrafficIncomingFiltered));
        assert!(d.reason.contains("mirrord"));
    }
}
