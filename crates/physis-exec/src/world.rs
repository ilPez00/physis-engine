//! World-path integration for executed plans.
//!
//! One receipt builder shared by every surface (CLI, MCP): the ActionReceipt is
//! constructed from the plan + bounded run outcome and ingested through the
//! existing observation log — there is no parallel exec/mirrord history.
//!
//! The logged observation body is deliberately bounded (id, executor, target,
//! verdict, exit) so the spine stays cheap to read; the full receipt is
//! returned to the caller for structured output.

use std::path::Path;

use physis_kernel::{
    stable_id, ActionReceipt, ActorId, Delta, Observation, ObservationId, Verdict, Verification,
};
use physis_store::StorePaths;

use crate::{RoutePlan, RunReport};

/// Best-effort git HEAD revision for receipts; empty when not a git checkout.
pub fn git_head(root: &Path) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Build and persist the world `ActionReceipt` for an executed plan.
///
/// Deterministic fields derive from the plan and the bounded outcome; the
/// verdict comes only from the process result (never from a model).
fn action_receipt(
    root: &Path,
    plan: &RoutePlan,
    report: &RunReport,
    world_before: ObservationId,
    world_after: ObservationId,
) -> ActionReceipt {
    let paths = StorePaths::for_tree(root);
    let (events, _) = physis_store::load_events(&paths.events());
    let revision = physis_store::revision_for(&events).id;

    let outcome = &report.outcome;
    // Bounded evidence: first line only, per stream.
    let stdout_line = outcome.stdout.lines().next().unwrap_or("").trim();
    let stderr_line = outcome.stderr.lines().next().unwrap_or("").trim();

    let mut bounded_observations =
        vec![
            Observation::new("exec", format!("executor:{}", report.executor)).with_body(format!(
                "exit={:?} timed_out={}",
                outcome.exit_code, outcome.timed_out
            )),
        ];
    if !stdout_line.is_empty() {
        bounded_observations
            .push(Observation::new("exec", "stdout").with_body(stdout_line.to_string()));
    }
    if !stderr_line.is_empty() {
        bounded_observations
            .push(Observation::new("exec", "stderr").with_body(stderr_line.to_string()));
    }

    let verification = {
        Verification::from_summary(
            "process-exit",
            format!(
                "exit={:?} timed_out={}\n{}",
                outcome.exit_code, outcome.timed_out, stdout_line
            ),
        )
    };

    ActionReceipt {
        world_before,
        context_packet_hash: stable_id(&[
            "exec-context",
            &plan.requirements.join(","),
            plan.target.as_deref().unwrap_or("-"),
        ]),
        actor: ActorId("cli:physis-exec".to_string()),
        proposal: plan.intent.clone(),
        action: outcome.argv.clone(),
        executor: report.executor.clone(),
        target: plan.target.clone().unwrap_or_else(|| "local".to_string()),
        diff: Delta::default(),
        observations: bounded_observations,
        verification,
        world_after,
        revision,
        verdict: if outcome.verdict() == "pass" {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        git_revision: git_head(root),
        source_revision: stable_id(&["exec-source", &plan.command.join(" ")]),
        provenance: None,
    }
}

pub fn record_action_receipt(root: &Path, plan: &RoutePlan, report: &RunReport) -> ActionReceipt {
    record_action_receipt_rows(root, plan, report).0
}

/// As [`record_action_receipt`], also returning the rows actually appended so
/// a long-lived surface can mirror them into its own snapshot. Without that
/// mirror, a read in the same session cannot see the receipt it just wrote.
pub fn record_action_receipt_rows(
    root: &Path,
    plan: &RoutePlan,
    report: &RunReport,
) -> (ActionReceipt, Vec<Observation>) {
    let paths = StorePaths::for_tree(root);
    let (observations, _) = physis_store::load_observations(&paths.observations());
    let before = observations.last().map(|o| o.seq).unwrap_or(0);
    let receipt = action_receipt(
        root,
        plan,
        report,
        ObservationId(before),
        ObservationId(before + 1),
    );
    let outcome = &report.outcome;
    // Ingest through the existing world path (observation log), bounded body.
    // File lineage: counts live in the body (the canonical receipt form), the
    // exact paths in props as compact JSON arrays — props are exact key/value
    // pairs, so a path containing spaces survives; the body's whitespace
    // splitting would not.
    let trace = &report.file_trace;
    let mut body = format!(
        "executor={} target={} verdict={} exit={:?}",
        receipt.executor,
        receipt.target,
        outcome.verdict(),
        outcome.exit_code
    );
    if trace.traced {
        body.push_str(&format!(
            " reads={} writes={}",
            trace.reads.len(),
            trace.writes.len()
        ));
    }
    let mut obs = Observation::new("exec", format!("receipt:{}", receipt.id()))
        .with_body(body)
        .prop("traced", trace.reason.clone());
    if trace.traced {
        obs = obs
            .prop(
                "read_paths",
                serde_json::to_string(&trace.reads).unwrap_or_default(),
            )
            .prop(
                "write_paths",
                serde_json::to_string(&trace.writes).unwrap_or_default(),
            );
    }
    let mut written: Vec<Observation> = Vec::new();
    if let Ok(saved) = physis_store::append_observation(&paths, obs) {
        written.push(saved);
    }
    // W2: same action identity → deterministic learning. A successful plan
    // becomes positive transition evidence; a failed one stays negative and can
    // never be promoted into a preferred action. Bounded: first command token
    // plus argv hash would be nicer, but the argv is already the action id the
    // decision path uses (`run:<argv>`).
    let action = outcome.argv.join(" ");
    let action = if action.chars().count() > 300 {
        action.chars().take(300).collect::<String>()
    } else {
        action
    };
    let success =
        receipt.verdict == Verdict::Pass && outcome.exit_code == Some(0) && !outcome.timed_out;
    let transition = serde_json::json!({
        "action": action,
        "state_before": plan.intent,
        "state_after": format!("exit:{:?}", outcome.exit_code),
        "outcome": if success { "success" } else { "failure" },
        "exit": outcome.exit_code,
        "receipt": receipt.id(),
    });
    if let Ok(saved) = physis_store::append_observation(
        &paths,
        Observation::new("exec", format!("transition:{action}"))
            .with_body(transition.to_string())
            .prop("kind", "transition".to_string())
            .prop("class", "internal".to_string()),
    ) {
        written.push(saved);
    }
    (receipt, written)
}

/// Persist the complete receipt, refusing torn logs and concurrent stale writes.
pub fn record_action_receipt_checked(
    root: &Path,
    plan: &RoutePlan,
    report: &RunReport,
    actor: ActorId,
) -> anyhow::Result<ActionReceipt> {
    let paths = StorePaths::for_tree(root);
    for _ in 0..3 {
        let (observations, truncated) = physis_store::load_observations(&paths.observations());
        anyhow::ensure!(!truncated, "observation log has a torn tail");
        let last = observations.last().map(|o| o.seq);
        let next = match last {
            Some(seq) => seq
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("observation sequence exhausted"))?,
            None => 0,
        };
        let mut receipt = action_receipt(
            root,
            plan,
            report,
            ObservationId(last.unwrap_or(0)),
            ObservationId(next),
        );
        receipt.actor = actor.clone();
        let row = Observation::new("exec", format!("receipt:{}", receipt.id()))
            .with_body(serde_json::to_string(&receipt)?);
        if physis_store::append_observation_if(&paths, row, |rows| {
            Ok(rows.last().map(|o| o.seq) == last)
        })?
        .is_some()
        {
            return Ok(receipt);
        }
    }
    anyhow::bail!("observation log changed while recording action receipt")
}

/// Build and persist a receipt for a restricted transition check.
///
/// No formal checker is available; verdicts remain inconclusive.
pub fn record_transition_receipt(
    root: &std::path::Path,
    transition: &physis_kernel::Transition,
    expected_postcondition: &str,
    _checker: &str,
) -> anyhow::Result<physis_kernel::ActionReceipt> {
    record_transition_receipt_with_source(root, transition, expected_postcondition, String::new())
}

/// Record an inconclusive transition receipt bound to the exact source bytes.
pub fn record_source_transition_receipt(
    root: &Path,
    transition: &physis_kernel::Transition,
    expected_postcondition: &str,
    source: &Path,
) -> anyhow::Result<ActionReceipt> {
    use sha2::{Digest, Sha256};
    let source = source.canonicalize()?;
    anyhow::ensure!(
        source.starts_with(root.canonicalize()?),
        "source outside workspace"
    );
    let source_hash = format!("{:x}", Sha256::digest(std::fs::read(source)?));
    record_transition_receipt_with_source(root, transition, expected_postcondition, source_hash)
}

fn record_transition_receipt_with_source(
    root: &Path,
    transition: &physis_kernel::Transition,
    expected_postcondition: &str,
    source_hash: String,
) -> anyhow::Result<ActionReceipt> {
    use physis_kernel::{
        stable_id, ActionReceipt, ActorId, Delta, Observation, ObservationId, Verdict, Verification,
    };
    use physis_store::StorePaths;
    use sha2::{Digest, Sha256};

    let paths = StorePaths::for_tree(root);
    let (observations, truncated) = physis_store::load_observations(&paths.observations());
    anyhow::ensure!(!truncated, "observation log has a torn tail");
    let world_before = ObservationId(observations.last().map(|o| o.seq).unwrap_or(0));
    let expected_next = match observations.last() {
        Some(last) => last
            .seq
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("observation sequence exhausted"))?,
        None => 0,
    };
    let (events, _) = physis_store::load_events(&paths.events());
    let revision = physis_store::revision_for(&events).id;

    let (status, reason) = physis_kernel::check_admissibility(transition, expected_postcondition);
    anyhow::ensure!(
        matches!(
            status,
            physis_kernel::ProofStatus::Unverifiable | physis_kernel::ProofStatus::Unmodeled
        ),
        "transition receipt requires a verified formal checker"
    );
    let context = serde_json::to_vec(&(transition, expected_postcondition))?;
    let context_hash = format!("{:x}", Sha256::digest(&context));
    let proof_status = status;
    let verdict = match status {
        physis_kernel::ProofStatus::Proved => Verdict::Pass,
        physis_kernel::ProofStatus::Refuted => Verdict::Fail,
        _ => Verdict::Inconclusive,
    };

    let verification = Verification {
        method: "transition-checker".into(),
        details_hash: stable_id(&["verification", &reason]),
        summary: vec![reason.clone()],
        proof_status,
    };

    let receipt = ActionReceipt {
        world_before,
        context_packet_hash: context_hash,
        actor: ActorId("cli:physis-transition".to_string()),
        proposal: format!("check {}", transition.id),
        action: vec!["no-formal-checker".to_string(), transition.id.clone()],
        executor: "none".to_string(),
        target: "local".to_string(),
        diff: Delta::default(),
        observations: vec![Observation::new("transition", transition.id.clone())
            .with_body(format!("status={:?}", proof_status))],
        verification,
        world_after: ObservationId(expected_next),
        revision,
        verdict,
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        git_revision: git_head(root),
        source_revision: source_hash,
        provenance: None,
    };

    let body = serde_json::to_string(&serde_json::json!({
        "receipt": &receipt,
        "transition": transition,
        "expected_postcondition": expected_postcondition,
    }))?;
    physis_store::append_observation_if(
        &paths,
        Observation::new("transition", format!("receipt:{}", receipt.id())).with_body(body),
        |rows| Ok(rows.last().map(|o| o.seq) == observations.last().map(|o| o.seq)),
    )?
    .ok_or_else(|| anyhow::anyhow!("observation log changed while creating receipt"))?;
    Ok(receipt)
}

/// Replay a stored transition receipt against a trusted, previously recorded ID.
/// This verifies the receipt and modeled inputs, not source freshness or proof.
pub fn replay_transition_receipt(body: &str, expected_id: &str) -> anyhow::Result<ActionReceipt> {
    let receipt = replay_transition_receipt_inner(body, expected_id)?;
    anyhow::ensure!(
        receipt.source_revision.is_empty(),
        "source-bound receipt requires source replay"
    );
    Ok(receipt)
}

fn replay_transition_receipt_inner(body: &str, expected_id: &str) -> anyhow::Result<ActionReceipt> {
    use sha2::{Digest, Sha256};
    let value: serde_json::Value = serde_json::from_str(body)?;
    let receipt: ActionReceipt = serde_json::from_value(value["receipt"].clone())?;
    let transition: physis_kernel::Transition =
        serde_json::from_value(value["transition"].clone())?;
    let postcondition = value["expected_postcondition"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing postcondition"))?;
    let context = serde_json::to_vec(&(&transition, postcondition))?;
    anyhow::ensure!(
        receipt.matches_stored_id(expected_id),
        "receipt ID mismatch"
    );
    anyhow::ensure!(
        receipt.context_packet_hash == format!("{:x}", Sha256::digest(&context)),
        "transition context mismatch"
    );
    anyhow::ensure!(receipt.validate(), "invalid receipt");
    let (status, reason) = physis_kernel::check_admissibility(&transition, postcondition);
    anyhow::ensure!(
        receipt.verification.proof_status == status && receipt.verification.summary == [reason],
        "verification result mismatch"
    );
    anyhow::ensure!(
        receipt.verdict == Verdict::Inconclusive,
        "transition receipt is not inconclusive"
    );
    Ok(receipt)
}

/// Replay and compare source bytes; this is freshness evidence, not a proof.
pub fn replay_source_transition_receipt(
    body: &str,
    expected_id: &str,
    source: &Path,
) -> anyhow::Result<ActionReceipt> {
    use sha2::{Digest, Sha256};
    let receipt = replay_transition_receipt_inner(body, expected_id)?;
    anyhow::ensure!(
        !receipt.source_revision.is_empty(),
        "receipt has no source binding"
    );
    let hash = format!("{:x}", Sha256::digest(std::fs::read(source)?));
    anyhow::ensure!(
        receipt.source_revision == hash,
        "source changed since receipt"
    );
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{plan, run_plan, ExecRequest};
    use std::time::Duration;

    #[test]
    fn receipt_is_built_and_ingested_through_the_observation_log() {
        let dir = tempfile::tempdir().unwrap();
        let request = ExecRequest {
            intent: "world-path smoke".to_string(),
            caps: vec!["process.local".into()],
            command: vec!["sh".into(), "-c".into(), "echo world-ok".into()],
            ..Default::default()
        };
        let mut p = plan(&request).unwrap();
        p.will_execute = true;
        let report = run_plan(&p, Duration::from_secs(5), dir.path()).unwrap();
        let receipt = record_action_receipt(dir.path(), &p, &report);

        assert_eq!(receipt.executor, "local");
        assert_eq!(receipt.verdict, Verdict::Pass);
        assert!(receipt.validate(), "receipt must be self-consistent");
        assert!(receipt.matches_stored_id(&receipt.id()));

        // The shared builder ingests exactly one observation (the receipt);
        // the routing marker is written separately by the calling surface.
        let paths = StorePaths::for_tree(dir.path());
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert_eq!(obs.len(), 2, "receipt + transition observation");
        let receipt_obs = obs
            .iter()
            .find(|o| o.subject.starts_with("receipt:"))
            .unwrap();
        let tr = obs
            .iter()
            .find(|o| o.subject.starts_with("transition:"))
            .expect("transition evidence");
        assert!(tr.body.contains("\"outcome\":\"success\""));
        assert!(receipt_obs.body.contains("executor=local"));
        assert!(receipt_obs.body.contains("verdict=pass"));
    }

    #[test]
    fn recorded_rows_are_returned_so_a_warm_snapshot_can_see_them() {
        let dir = tempfile::tempdir().unwrap();
        let request = ExecRequest {
            caps: vec!["process.local".into()],
            command: vec!["sh".into(), "-c".into(), "true".into()],
            ..Default::default()
        };
        let mut p = plan(&request).unwrap();
        p.will_execute = true;
        let report = run_plan(&p, Duration::from_secs(5), dir.path()).unwrap();
        let (receipt, written) = record_action_receipt_rows(dir.path(), &p, &report);
        assert_eq!(written.len(), 2, "receipt + transition are both returned");
        assert_eq!(written[0].subject, format!("receipt:{}", receipt.id()));
        assert!(written[1].subject.starts_with("transition:"));
        assert_eq!(
            written[1].seq,
            written[0].seq + 1,
            "append order is preserved"
        );
    }

    #[test]
    fn failed_run_yields_fail_verdict_and_replay_finds_the_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let request = ExecRequest {
            caps: vec!["process.local".into()],
            command: vec!["sh".into(), "-c".into(), "exit 7".into()],
            ..Default::default()
        };
        let mut p = plan(&request).unwrap();
        p.will_execute = true;
        let report = run_plan(&p, Duration::from_secs(5), dir.path()).unwrap();
        let receipt = record_action_receipt(dir.path(), &p, &report);
        assert_eq!(receipt.verdict, Verdict::Fail);
        assert_eq!(receipt.world_after.0, receipt.world_before.0 + 1);
        // Replay: the receipt is discoverable in the log it wrote to.
        let paths = StorePaths::for_tree(dir.path());
        let (obs, _) = physis_store::load_observations(&paths.observations());
        assert!(obs
            .iter()
            .any(|o| o.subject == format!("receipt:{}", receipt.id())));
        let tr = obs
            .iter()
            .find(|o| o.subject.starts_with("transition:"))
            .expect("failed runs also leave transition evidence");
        assert!(tr.body.contains("\"outcome\":\"failure\""));
    }

    #[test]
    fn transition_receipt_does_not_prove_identity() {
        use physis_kernel::transition::{Action, Transition, TransitionState};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let transition = Transition::new(
            "t-valid",
            TransitionState::new("s0", json!({"value": 1})),
            Action::new("identity", vec![]),
            vec![],
        );
        let receipt = record_transition_receipt(
            dir.path(),
            &transition,
            "state unchanged",
            "restricted-checker",
        )
        .unwrap();
        assert_eq!(receipt.verdict, Verdict::Inconclusive);
        assert_eq!(
            receipt.verification.proof_status,
            physis_kernel::ProofStatus::Unverifiable
        );
        assert!(receipt.validate());
    }

    #[test]
    fn transition_receipt_does_not_refute_unknown_postcondition() {
        use physis_kernel::transition::{Action, Transition, TransitionState};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let transition = Transition::new(
            "t-invalid",
            TransitionState::new("s0", json!({"value": 1})),
            Action::new("identity", vec![]),
            vec![],
        );
        let receipt =
            record_transition_receipt(dir.path(), &transition, "impossible", "restricted-checker")
                .unwrap();
        assert_eq!(receipt.verdict, Verdict::Inconclusive);
        assert_eq!(
            receipt.verification.proof_status,
            physis_kernel::ProofStatus::Unverifiable
        );
    }

    #[test]
    fn transition_receipt_marks_unmodeled_as_inconclusive() {
        use physis_kernel::transition::{Action, Transition, TransitionState};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let transition = Transition::new(
            "t-unmodeled",
            TransitionState::new("s0", json!({"value": 1})),
            Action::new("delete-everything", vec![]),
            vec![],
        );
        let receipt = record_transition_receipt(
            dir.path(),
            &transition,
            "state unchanged",
            "restricted-checker",
        )
        .unwrap();
        assert_eq!(receipt.verdict, Verdict::Inconclusive);
        assert_eq!(
            receipt.verification.proof_status,
            physis_kernel::ProofStatus::Unmodeled
        );
        assert!(receipt.validate());
        let paths = StorePaths::for_tree(dir.path());
        let (observations, truncated) = physis_store::load_observations(&paths.observations());
        assert!(!truncated);
        let stored = observations.last().unwrap();
        assert_eq!(stored.seq, receipt.world_after.0);
        assert_eq!(stored.subject, format!("receipt:{}", receipt.id()));
        let body: serde_json::Value = serde_json::from_str(&stored.body).unwrap();
        let reloaded: ActionReceipt = serde_json::from_value(body["receipt"].clone()).unwrap();
        assert!(reloaded.matches_stored_id(&receipt.id()));
        assert_eq!(
            body["transition"],
            serde_json::to_value(&transition).unwrap()
        );
        assert_eq!(body["expected_postcondition"], "state unchanged");
    }
}
