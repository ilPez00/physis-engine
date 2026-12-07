//! `physis terminal` — proposal-first, confined workspace read/write execution.
//!
//! The policy, the bounded run and the receipt live in
//! `physis_runtime::terminal` (a surface may not name the executor crate);
//! this file only parses arguments and prints. A refusal is printed, not
//! raised: the loop reads why.
//!
//! Two entrances, one gate:
//!
//! - `-- <argv>` previews an explicit command the operator typed;
//! - `--propose <text>` resolves English (or a strict JSON
//!   `{"action": "<id>", "arg": …}`) into one of the fixed action ids.
//!
//! Neither can reach a command the allowlist does not already permit.

use std::path::PathBuf;

use clap::Args;

use crate::render::emit;

#[derive(Args)]
pub struct TerminalArgs {
    /// Authorize workspace read/write execution in an offline OS sandbox.
    #[arg(long, conflicts_with = "dry_run")]
    pub execute: bool,
    /// Print the policy verdict and the route plan; spawn nothing.
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
    #[arg(long, default_value_t = 60)]
    pub timeout_secs: u64,
    /// Resolve text into an allowlisted action: English ("run the tests") or a
    /// strict JSON object `{"action":"tests","arg":"…"}`.
    #[arg(long, conflicts_with = "cmd")]
    pub propose: Option<String>,
    /// Command + args (everything after `--`).
    #[arg(last = true)]
    pub cmd: Vec<String>,
}

pub fn cmd_terminal(args: TerminalArgs, json: bool) -> anyhow::Result<()> {
    let root = std::fs::canonicalize(&args.path).unwrap_or(args.path);
    if let Some(text) = &args.propose {
        let Some((proposal, exec)) =
            physis_runtime::terminal::run_proposal(&root, text, args.timeout_secs, !args.execute)?
        else {
            let text = format!(
                "no proposal: I can only map this onto one of {}\nNothing was spawned.\nExecution requires --execute and an available offline sandbox; file edits can use `physis act preview <op> <path>`.",
                physis_runtime::terminal::action_ids().join(", ")
            );
            emit(
                json,
                &serde_json::json!({ "proposal": null, "actions": physis_runtime::terminal::action_ids() }),
                &text,
            );
            return Ok(());
        };
        let text = format!(
            "proposed: {}\n{}",
            render_proposal(&proposal),
            render(&exec)
        );
        emit(
            json,
            &serde_json::json!({ "proposal": proposal, "run": exec }),
            &text,
        );
        return Ok(());
    }
    if args.cmd.is_empty() {
        anyhow::bail!(
            "give a command after `--` or use --propose <text> (actions: {})",
            physis_runtime::terminal::action_ids().join(", ")
        );
    }
    let exec = physis_runtime::terminal::run(&root, &args.cmd, args.timeout_secs, !args.execute)?;
    let text = render(&exec);
    emit(json, &exec, &text);
    Ok(())
}

fn render_proposal(p: &physis_runtime::terminal::Proposal) -> String {
    match &p.arg {
        Some(arg) => format!("{} {}", p.action, arg),
        None => p.action.clone(),
    }
}

fn render(exec: &physis_runtime::terminal::Execution) -> String {
    if !exec.decision.allowed {
        return format!(
            "refused by policy: {}\nno command was spawned",
            exec.decision.reason
        );
    }
    let Some(outcome) = &exec.outcome else {
        return format!(
            "policy: allowed ({})\nproposal only; --execute authorizes workspace read/write effects in an offline sandbox",
            exec.decision.reason
        );
    };
    format!(
        "{}: `{}` (exit={:?}, timed_out={})\npolicy: {}\n{}",
        outcome.verdict(),
        outcome.argv.join(" "),
        outcome.exit_code,
        outcome.timed_out,
        exec.decision.reason,
        outcome.stdout.trim_end()
    )
}
