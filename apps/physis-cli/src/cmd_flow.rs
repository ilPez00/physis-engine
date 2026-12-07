//! `physis flow` — CLI wrapper over `physis_runtime::flow` (M5).
//!
//! Parsing and printing only; the surface-agnostic core lives in
//! `physis_runtime::flow` so CLI/GUI/MCP share one implementation and
//! on-disk format.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, Subcommand};
use physis_config::env::{system, Env as _};

#[allow(unused_imports)]
pub use physis_runtime::flow::{
    approve, format_verify, list_proposals, proposal_path, proposals_dir, propose, read_proposal,
    sha256_hex, verify, ApproveResult, FlowEvent, Proposal, ProposeResult, VerifyResult,
};

#[derive(Subcommand)]
pub enum FlowCmd {
    /// Write a write-file proposal and print its token, preview, and world delta.
    Propose(ProposeArgs),
    /// Load, display, and (with --yes) execute a proposal.
    Approve(ApproveArgs),
    /// Check the target file's hash against the proposal's claimed content.
    Verify(VerifyArgs),
}

#[derive(Args)]
pub struct ProposeArgs {
    /// Operation to propose (currently only `write-file`).
    #[arg(long = "op")]
    pub op: String,
    /// Target path, relative to the world root.
    #[arg(long = "path")]
    pub path: String,
    /// File whose contents become the proposed write.
    #[arg(long = "content-file")]
    pub content_file: PathBuf,
    /// World/workspace root (default: current directory).
    #[arg(long = "world", default_value = ".")]
    pub world: PathBuf,
}

#[derive(Args)]
pub struct ApproveArgs {
    /// Proposal token.
    pub token: String,
    /// World/workspace root (default: current directory).
    #[arg(long = "world", default_value = ".")]
    pub world: PathBuf,
    /// Authorize execution. Without this, the proposal is printed and no
    /// execution happens.
    #[arg(long)]
    pub yes: bool,
    /// Who is approving (recorded in the transaction and the proposal event
    /// history). Falls back to PHYSIS_ACTOR. Omitted = not declared.
    #[arg(long)]
    pub actor: Option<String>,
}

#[derive(Args)]
pub struct VerifyArgs {
    /// Proposal token.
    pub token: String,
    /// World/workspace root (default: current directory).
    #[arg(long = "world", default_value = ".")]
    pub world: PathBuf,
}

pub fn cmd_flow(cmd: FlowCmd, json: bool) -> Result<()> {
    match cmd {
        FlowCmd::Propose(args) => {
            let res = propose(&args.op, &args.path, &args.content_file, &args.world)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "token": res.token,
                        "preview": res.preview,
                        "world_delta": res.world_delta,
                        "proposal": res.proposal_path.display().to_string(),
                    }))?
                );
            } else {
                println!("token: {}", res.token);
                println!("preview: {}", res.preview);
                println!("world delta: {}", res.world_delta);
            }
            Ok(())
        }
        FlowCmd::Approve(args) => {
            let actor = args.actor.or_else(|| system().get("PHYSIS_ACTOR"));
            let res = approve(&args.token, &args.world, args.yes, actor.as_deref())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "executed": res.executed,
                        "status": res.status,
                        "message": res.message,
                    }))?
                );
            } else {
                println!("{}", res.message);
            }
            Ok(())
        }
        FlowCmd::Verify(args) => {
            let res = verify(&args.token, &args.world)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "verdict": res.verdict,
                        "claimed_sha256": res.claimed_sha256,
                        "current_sha256": res.current_sha256,
                        "reason": res.reason,
                    }))?
                );
            } else {
                println!("{}", format_verify(&res));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_world(name: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("physis-flow-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp world");
        dir
    }

    fn write_temp_file(dir: &Path, name: &str, content: &str) -> PathBuf {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, content).expect("write temp file");
        p
    }

    fn read_proposal_json(world: &Path, token: &str) -> serde_json::Value {
        let path = proposal_path(world, token);
        let text = fs::read_to_string(&path).expect("read proposal");
        serde_json::from_str(&text).expect("parse proposal json")
    }

    #[test]
    fn propose_writes_proposal_with_token_and_sha256() {
        let world = temp_world("propose");
        let content_file = write_temp_file(&world, "input.txt", "hello flow");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        assert_eq!(res.token.len(), 8);
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["token"], res.token);
        assert_eq!(p["content_sha256"], sha256_hex(b"hello flow"));
        assert_eq!(p["target_path"], "target.txt");
        assert_eq!(p["op"], "write-file");
        assert_eq!(p["status"], "proposed");
        assert!(p["events"].is_array());
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_without_yes_does_not_execute() {
        let world = temp_world("approve-no-yes");
        let content_file = write_temp_file(&world, "input.txt", "content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let target = world.join("target.txt");
        assert!(!target.exists());
        let out = approve(&res.token, &world, false, None).expect("approve without yes ok");
        assert!(!out.executed);
        assert!(!target.exists(), "file must remain unchanged without --yes");
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["status"], "proposed");
        // past events preserved (still only proposed)
        assert_eq!(p["events"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_records_actor_in_event_and_transaction() {
        let world = temp_world("approve-actor");
        let content_file = write_temp_file(&world, "input.txt", "attributed content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let out =
            approve(&res.token, &world, true, Some("operator:gio")).expect("approve with yes");
        assert!(out.executed);
        let p = read_proposal_json(&world, &res.token);
        let events = p["events"].as_array().unwrap();
        let executed = events
            .iter()
            .find(|e| e["kind"] == "executed")
            .expect("executed event recorded");
        let detail = executed["detail"].as_str().unwrap();
        assert!(
            detail.contains("operator:gio"),
            "event must name the actor: {detail}"
        );
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_without_actor_says_unnamed_caller_not_a_name() {
        let world = temp_world("approve-unnamed");
        let content_file = write_temp_file(&world, "input.txt", "unnamed content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let out = approve(&res.token, &world, true, None).expect("approve with yes");
        assert!(out.executed);
        let p = read_proposal_json(&world, &res.token);
        let events = p["events"].as_array().unwrap();
        let executed = events
            .iter()
            .find(|e| e["kind"] == "executed")
            .expect("executed event recorded");
        let detail = executed["detail"].as_str().unwrap();
        assert!(
            detail.contains("an unnamed caller"),
            "absence must be visible as an unnamed caller, never an invented name: {detail}"
        );
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_with_yes_executes_and_marks_executed() {
        let world = temp_world("approve-yes");
        let content_file = write_temp_file(&world, "input.txt", "executed content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let out = approve(&res.token, &world, true, None).expect("approve with yes");
        assert!(out.executed);
        let target = world.join("target.txt");
        assert!(target.exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), "executed content");
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["status"], "executed");
        let events = p["events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            2,
            "history must keep proposed + executed events"
        );
        assert_eq!(events[0]["kind"], "proposed");
        assert_eq!(events[1]["kind"], "executed");
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn verify_reports_match_after_execution() {
        let world = temp_world("verify-match");
        let content_file = write_temp_file(&world, "input.txt", "verify me");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        approve(&res.token, &world, true, None).expect("approve");
        let v = verify(&res.token, &world).expect("verify");
        assert_eq!(v.verdict, "MATCH");
        assert_eq!(v.claimed_sha256, sha256_hex(b"verify me"));
        assert_eq!(
            v.current_sha256.as_deref(),
            Some(sha256_hex(b"verify me").as_str())
        );
        let text = format_verify(&v);
        assert!(text.contains("MATCH"));
        assert!(text.contains(&v.claimed_sha256));
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn verify_reports_diverged_when_file_modified() {
        let world = temp_world("verify-diverged");
        let content_file = write_temp_file(&world, "input.txt", "original");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        approve(&res.token, &world, true, None).expect("approve");
        // Modify after execution.
        fs::write(world.join("target.txt"), "tampered").expect("tamper");
        let v = verify(&res.token, &world).expect("verify");
        assert_eq!(v.verdict, "DIVERGED");
        assert_eq!(v.claimed_sha256, sha256_hex(b"original"));
        assert_eq!(
            v.current_sha256.as_deref(),
            Some(sha256_hex(b"tampered").as_str())
        );
        let text = format_verify(&v);
        assert!(text.contains("DIVERGED"));
        assert!(
            text.contains(&v.claimed_sha256),
            "both hashes shown: claimed"
        );
        assert!(
            text.contains(v.current_sha256.as_ref().unwrap()),
            "both hashes shown: current"
        );
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_refuses_when_content_file_changed_since_propose() {
        let world = temp_world("toctou");
        let content_file = write_temp_file(&world, "input.txt", "original");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        // Change content file between propose and approve.
        fs::write(&content_file, "changed").expect("modify content file");
        let err = approve(&res.token, &world, true, None).expect_err("must refuse on sha mismatch");
        let msg = err.to_string();
        assert!(
            msg.contains("sha256 mismatch") || msg.contains("changed since propose"),
            "{msg}"
        );
        assert!(
            !world.join("target.txt").exists(),
            "must not execute on mismatch"
        );
        let _ = fs::remove_dir_all(&world);
    }
}
