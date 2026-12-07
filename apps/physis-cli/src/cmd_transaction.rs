//! `physis transaction` — the joined agent transaction (V-8 smallest slice).
//!
//! Contract: `docs/plans/2026-12-06-agent-transaction-design.md`; slice spec
//! and prototype evidence: `docs/plans/2026-12-07-transaction-v8-slice.md`.
//! One addressable transaction = one agent session plus a `txn:<id>:<step>`
//! observation stream (intent -> plan+lease -> approval -> act -> verdict).
//! Approval is an observation; acting without it (or outside the declared
//! lease) is a recorded refusal, not a missing step. Verify re-observes and
//! runs the oracle: the agent's claim is never verdict input. Resume
//! reconstructs from the store; a world that moved past the checkpoint is
//! refused as stale until a re-observe lands a fresh checkpoint.

use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use physis_agent::session::{
    append_event, load_session, output_digest, start_session, SessionEvent, SessionRecord, Verdict,
};
use physis_config::env::Env;
use physis_kernel::observation::Observation;
use physis_runtime::StorePaths;

const TXN_SOURCE: &str = "agent-transaction";

#[derive(Subcommand)]
pub enum TxnCmd {
    /// Open a transaction: intent + declared lease + session launch.
    Start {
        id: String,
        #[arg(long)]
        intent: String,
        /// Files this transaction may change, comma-separated. Required.
        #[arg(long, value_delimiter = ',')]
        lease: Vec<String>,
        #[arg(long, default_value = "cli-user")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Record approval by a named actor. Advance refuses without it.
    Approve {
        id: String,
        #[arg(long, default_value = "human")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Apply one bounded literal replacement inside the declared lease.
    Advance {
        id: String,
        #[arg(long)]
        edit: PathBuf,
        #[arg(long = "from")]
        from_text: String,
        #[arg(long = "to")]
        to_text: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Fresh-observe, run the oracle, diff vs HEAD -> recorded verdict.
    Verify {
        id: String,
        /// Oracle command line (whitespace-split, no shell), e.g.
        /// "python3 -m unittest -q test_contract".
        #[arg(long)]
        oracle: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Reconstruct state from the store. Refuses when the world moved
    /// past the checkpoint, unless --reobserve lands a fresh one.
    Resume {
        id: String,
        #[arg(long)]
        reobserve: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

fn store(path: &Path, env: &dyn Env) -> StorePaths {
    StorePaths::for_tree_with(path, env)
}

fn root_string(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

fn git_branch(root: &Path) -> String {
    ProcCommand::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "rev-parse",
            "--abbrev-ref",
            "HEAD",
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn load_rt(path: &Path, env: &dyn Env) -> Result<physis_runtime::Runtime> {
    Ok(physis_runtime::Runtime::load_with_env(path, env)?)
}

fn require_session(paths: &StorePaths, id: &str) -> Result<SessionRecord> {
    load_session(paths, id)?.ok_or_else(|| anyhow::anyhow!("unknown transaction `{id}`"))
}

fn txn_rows<'a>(rt: &'a physis_runtime::Runtime, id: &str, step: &str) -> Vec<&'a Observation> {
    let subject = format!("txn:{id}:{step}");
    rt.snap
        .observations
        .iter()
        .filter(|o| o.subject == subject)
        .collect()
}

fn record(
    paths: &StorePaths,
    id: &str,
    step: &str,
    body: String,
    props: &[(&str, String)],
) -> Result<u64> {
    let mut obs = Observation::new(TXN_SOURCE, format!("txn:{id}:{step}")).with_body(body);
    for (k, v) in props {
        obs = obs.prop(k.to_string(), v.clone());
    }
    let saved = physis_store::append_observation(paths, obs)
        .with_context(|| format!("cannot record transaction step {step}"))?;
    Ok(saved.seq)
}

fn lease_of(rt: &physis_runtime::Runtime, id: &str) -> Result<Vec<String>> {
    let rows = txn_rows(rt, id, "plan");
    let plan = rows.last().ok_or_else(|| {
        anyhow::anyhow!("transaction `{id}` has no plan; run `transaction start` first")
    })?;
    let token = plan
        .body
        .split_whitespace()
        .find(|w| w.starts_with("lease="))
        .ok_or_else(|| anyhow::anyhow!("plan for `{id}` carries no lease"))?;
    Ok(token
        .trim_start_matches("lease=")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

fn approved(rt: &physis_runtime::Runtime, id: &str) -> bool {
    txn_rows(rt, id, "approval")
        .iter()
        .any(|o| o.body.contains("APPROVED"))
}

fn done_edits(rt: &physis_runtime::Runtime, id: &str) -> Vec<String> {
    let mut done = Vec::new();
    for row in txn_rows(rt, id, "act") {
        if let Some(token) = row.body.split_whitespace().find(|w| w.starts_with("file=")) {
            done.push(token.trim_start_matches("file=").to_string());
        }
    }
    done
}

fn latest_checkpoint_seq(rt: &physis_runtime::Runtime, id: &str) -> Option<u64> {
    txn_rows(rt, id, "checkpoint").iter().map(|o| o.seq).max()
}

fn max_seq(rt: &physis_runtime::Runtime) -> u64 {
    rt.snap
        .observations
        .iter()
        .map(|o| o.seq)
        .max()
        .unwrap_or(0)
}

fn fresh_observe(path: &Path, env: &dyn Env) -> Result<()> {
    let cfg = physis_discover::DiscoverConfig {
        ..Default::default()
    };
    physis_runtime::Runtime::observe_with_env(path, &cfg, env)?;
    Ok(())
}

/// Append the session checkpoint event, then the txn checkpoint observation
/// LAST (its seq is the freshness watermark `resume` compares against).
#[allow(clippy::too_many_arguments)]
fn touch_checkpoint(
    paths: &StorePaths,
    rt: &physis_runtime::Runtime,
    session: &SessionRecord,
    id: &str,
    path: &Path,
    note: &str,
    actions: u64,
) -> Result<u64> {
    let revision = rt
        .snap
        .revision
        .clone()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| session.base_revision.clone());
    append_event(
        paths,
        id,
        SessionEvent::Checkpoint {
            revision,
            worktree: root_string(path),
            branch: git_branch(path),
            actions,
            note: note.to_string(),
        },
    )?;
    record(paths, id, "checkpoint", format!("CHECKPOINT {note}"), &[])
}

pub fn cmd_transaction(cmd: TxnCmd, json: bool, env: &dyn Env) -> Result<()> {
    match cmd {
        TxnCmd::Start {
            id,
            intent,
            lease,
            actor,
            path,
        } => {
            if lease.is_empty() {
                bail!("--lease is required: declare the files this transaction may change");
            }
            let rt = load_rt(&path, env)?;
            let revision = rt
                .snap
                .revision
                .clone()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the world at {} has no revision; observe it before opening a transaction",
                        path.display()
                    )
                })?;
            let id = physis_agent::session::validate_id(&id)?;
            let paths = store(&path, env);
            let session_record = start_session(
                &paths,
                &id,
                &intent,
                &actor,
                &root_string(&path),
                &revision,
                None,
            )?;
            record(
                &paths,
                &id,
                "intent",
                format!("INTENT {intent}"),
                &[("txn", id.clone())],
            )?;
            record(
                &paths,
                &id,
                "plan",
                format!("PLAN lease={} impact=declared-by-actor", lease.join(",")),
                &[("txn", id.clone())],
            )?;
            append_event(
                &paths,
                &id,
                SessionEvent::Card {
                    id: id.clone(),
                    title: intent.clone(),
                    gate: "(transaction verify)".to_string(),
                    files: lease.clone(),
                },
            )?;
            let ckpt_seq = touch_checkpoint(
                &paths,
                &rt,
                &session_record,
                &id,
                &path,
                "transaction start",
                0,
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "id": id, "lease": lease, "base_revision": revision,
                        "start_seq": session_record.start_seq, "checkpoint_seq": ckpt_seq,
                    })
                );
            } else {
                println!(
                    "transaction {id} started\n  lease: {}\n  base revision: {revision}\n  start seq: {}",
                    lease.join(", "),
                    session_record.start_seq
                );
            }
        }
        TxnCmd::Approve { id, actor, path } => {
            let paths = store(&path, env);
            let session = require_session(&paths, &id)?;
            let rt = load_rt(&path, env)?;
            let actions = done_edits(&rt, &id).len() as u64;
            let seq = record(
                &paths,
                &id,
                "approval",
                format!("APPROVED by {actor}"),
                &[("actor", actor.clone())],
            )?;
            touch_checkpoint(&paths, &rt, &session, &id, &path, "approved", actions)?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"id": id, "actor": actor, "seq": seq})
                );
            } else {
                println!("transaction {id} approved by {actor} (seq {seq})");
            }
        }
        TxnCmd::Advance {
            id,
            edit,
            from_text,
            to_text,
            path,
        } => {
            let paths = store(&path, env);
            let session = require_session(&paths, &id)?;
            let rt = load_rt(&path, env)?;
            let lease = lease_of(&rt, &id)?;
            let rel = edit.display().to_string();
            if !lease.iter().any(|f| f == &rel) {
                record(
                    &paths,
                    &id,
                    "refusal",
                    format!(
                        "REFUSED unauthorized write to {rel}: outside plan lease {}",
                        lease.join(",")
                    ),
                    &[("file", rel.clone())],
                )?;
                bail!(
                    "REFUSED: {rel} is outside the declared lease ({})",
                    lease.join(", ")
                );
            }
            if !approved(&rt, &id) {
                record(
                    &paths,
                    &id,
                    "refusal",
                    format!("REFUSED act on {rel}: no approval observation"),
                    &[("file", rel.clone())],
                )?;
                bail!(
                    "REFUSED: transaction {id} has no approval observation; \
                     run `physis transaction approve {id}` first"
                );
            }
            let target = path.join(&edit);
            let content =
                std::fs::read_to_string(&target).with_context(|| format!("cannot read {rel}"))?;
            if !content.contains(&from_text) {
                bail!("edit anchor not found in {rel}: {from_text:?}");
            }
            std::fs::write(&target, content.replace(&from_text, &to_text))
                .with_context(|| format!("cannot write {rel}"))?;
            let act_seq = record(
                &paths,
                &id,
                "act",
                format!("EDIT file={rel} from={from_text} to={to_text}"),
                &[("file", rel.clone())],
            )?;
            append_event(
                &paths,
                &id,
                SessionEvent::Action {
                    tool: "transaction-advance".to_string(),
                    summary: format!("edit {rel}"),
                    observation_seq: Some(act_seq),
                    call_id: None,
                },
            )?;
            let actions = done_edits(&rt, &id).len() as u64 + 1;
            touch_checkpoint(
                &paths,
                &rt,
                &session,
                &id,
                &path,
                &format!("after advance {rel}"),
                actions,
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"id": id, "edited": rel, "act_seq": act_seq})
                );
            } else {
                println!("advanced {id}: edited {rel} (act seq {act_seq})");
            }
        }
        TxnCmd::Verify { id, oracle, path } => {
            let paths = store(&path, env);
            let session = require_session(&paths, &id)?;
            fresh_observe(&path, env)?;
            let rt = load_rt(&path, env)?;

            let (oracle_exit, oracle_out, oracle_desc): (Option<i32>, String, String) =
                match &oracle {
                    Some(cmdline) => {
                        let parts: Vec<&str> = cmdline.split_whitespace().collect();
                        if parts.is_empty() {
                            bail!("--oracle needs a command");
                        }
                        let out = ProcCommand::new(parts[0])
                            .args(&parts[1..])
                            .current_dir(&path)
                            .output()
                            .with_context(|| format!("spawning oracle `{cmdline}`"))?;
                        let code = out.status.code().unwrap_or(-1);
                        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                        text.push_str(&String::from_utf8_lossy(&out.stderr));
                        (Some(code), text, cmdline.clone())
                    }
                    None => (None, String::new(), "(none)".to_string()),
                };

            let diff = ProcCommand::new("git")
                .args(["-C", &path.to_string_lossy(), "diff", "--name-only", "HEAD"])
                .output();
            let (git_ok, diff_files): (bool, Vec<String>) = match diff {
                Ok(o) if o.status.success() => (
                    true,
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                ),
                _ => (false, Vec::new()),
            };

            let (verdict, reasons): (&str, Vec<String>) = if oracle_exit == Some(0) {
                if git_ok && diff_files.is_empty() {
                    (
                        "MISMATCH",
                        vec![
                            "oracle green but intended change absent (empty diff vs HEAD)"
                                .to_string(),
                        ],
                    )
                } else if git_ok {
                    ("VERIFIED", vec!["oracle green; change present".to_string()])
                } else {
                    (
                        "VERIFIED",
                        vec!["oracle green; git diff unavailable (not a git tree?)".to_string()],
                    )
                }
            } else if oracle_exit.is_some() {
                ("MISMATCH", vec![format!("oracle exit {:?}", oracle_exit)])
            } else if git_ok && diff_files.is_empty() {
                (
                    "MISMATCH",
                    vec!["no oracle supplied and no change present".to_string()],
                )
            } else {
                (
                    "VERIFIED",
                    vec!["no oracle supplied; change present".to_string()],
                )
            };

            record(
                &paths,
                &id,
                "verdict",
                format!(
                    "VERDICT {verdict} oracle_exit={oracle_exit:?} diff_files={} {}",
                    diff_files.len(),
                    reasons.join("; ")
                ),
                &[
                    ("verdict", verdict.to_string()),
                    ("output_sha256", output_digest(oracle_out.as_bytes())),
                ],
            )?;
            append_event(
                &paths,
                &id,
                SessionEvent::Receipt {
                    card: id.clone(),
                    verdict: if verdict == "VERIFIED" {
                        Verdict::Pass
                    } else {
                        Verdict::Fail
                    },
                    command: oracle_desc.clone(),
                    output_sha256: output_digest(oracle_out.as_bytes()),
                    output_excerpt: oracle_out.chars().take(2000).collect(),
                },
            )?;
            let actions = done_edits(&rt, &id).len() as u64;
            touch_checkpoint(&paths, &rt, &session, &id, &path, "after verify", actions)?;

            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "id": id, "verdict": verdict, "reasons": reasons,
                        "oracle_exit": oracle_exit, "diff_files": diff_files,
                    })
                );
            } else {
                println!("VERDICT {verdict}: {}", reasons.join("; "));
            }
            if verdict != "VERIFIED" {
                bail!("VERDICT {verdict}: {}", reasons.join("; "));
            }
        }
        TxnCmd::Resume {
            id,
            reobserve,
            path,
        } => {
            let paths = store(&path, env);
            let session = require_session(&paths, &id)?;
            let mut rt = load_rt(&path, env)?;
            let lease = lease_of(&rt, &id)?;
            let done = done_edits(&rt, &id);
            let pending: Vec<String> = lease
                .iter()
                .filter(|f| !done.contains(f))
                .cloned()
                .collect();
            let ckpt_seq = latest_checkpoint_seq(&rt, &id)
                .ok_or_else(|| anyhow::anyhow!("transaction `{id}` has no checkpoint"))?;
            let cur = max_seq(&rt);

            if reobserve {
                fresh_observe(&path, env)?;
                record(
                    &paths,
                    &id,
                    "reobserve",
                    format!("REOBSERVE at seq={cur}; fresh checkpoint"),
                    &[],
                )?;
                rt = load_rt(&path, env)?;
                touch_checkpoint(
                    &paths,
                    &rt,
                    &session,
                    &id,
                    &path,
                    "after re-observe",
                    done.len() as u64,
                )?;
            } else if cur != ckpt_seq {
                record(
                    &paths,
                    &id,
                    "refusal",
                    format!("REFUSED stale checkpoint seq={ckpt_seq} current={cur}"),
                    &[],
                )?;
                bail!(
                    "stale checkpoint: transaction {id} checkpointed at seq {ckpt_seq}, \
                     world is at {cur}; re-run with --reobserve"
                );
            }

            let latest_verdict = txn_rows(&rt, &id, "verdict").last().map(|o| o.body.clone());
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "id": id, "done": done, "pending": pending,
                        "checkpoint_seq": ckpt_seq, "current_seq": cur,
                        "latest_verdict": latest_verdict,
                    })
                );
            } else {
                println!("transaction {id} resumed");
                println!(
                    "  done: {}",
                    if done.is_empty() {
                        "(none)".to_string()
                    } else {
                        done.join(", ")
                    }
                );
                println!(
                    "  pending: {}",
                    if pending.is_empty() {
                        "(none)".to_string()
                    } else {
                        pending.join(", ")
                    }
                );
                if let Some(v) = latest_verdict {
                    println!("  latest verdict: {v}");
                }
            }
        }
    }
    Ok(())
}
