//! Heavy operational tools: execution, delegation, adapters, and the invariant/test gate.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use physis_config::env::Env;
use physis_kernel::Observation;
use serde_json::json;

use super::super::{read_bounded, registry_command, render_plan_text, s, EXEC_OUTPUT_LIMIT};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.transcribe" => {
            let file = s(args, "file");
            if file.trim().is_empty() {
                return ToolOutcome::err("file is required");
            }
            let model_arg = s(args, "model");
            let model = (!model_arg.is_empty()).then(|| std::path::PathBuf::from(&model_arg));
            let redo = args.get("redo").and_then(|v| v.as_bool()).unwrap_or(false);
            let abs = match std::fs::canonicalize(root.join(&file)) {
                Ok(a) => a,
                Err(e) => return ToolOutcome::err(format!("cannot resolve {file}: {e}")),
            };
            let rel = abs
                .strip_prefix(std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()))
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| file.clone());
            match physis_interface::transcribe_file(&abs, model.as_deref()) {
                Ok((raw, label)) => {
                    match physis_interface::record_transcript(root, &rel, &raw, &label, redo) {
                        Ok(obs) if obs.is_empty() => ToolOutcome::ok(
                            json!({"rel": rel, "skipped": true}),
                            format!("already recorded: {rel} (pass redo to append)"),
                        ),
                        Ok(obs) => {
                            let subjects: Vec<String> =
                                obs.iter().map(|o| o.subject.clone()).collect();
                            ToolOutcome::ok(
                                json!({"rel": rel, "model": label, "subjects": subjects}),
                                format!(
                                    "transcribed {rel} with {label}: {} observation(s)",
                                    obs.len()
                                ),
                            )
                        }
                        Err(e) => ToolOutcome::err(format!("cannot record transcript: {e}")),
                    }
                }
                Err(e) => {
                    let _ = physis_interface::record_transcript_failure(root, &rel, &e.to_string());
                    ToolOutcome::err(format!("transcription failed for {rel}: {e}"))
                }
            }
        }
        "physis.delegate" => {
            let id = s(args, "id");
            let dargs: Vec<String> = args["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            match physis_agent::delegate(&id, &dargs, 20) {
                Ok(r) => match rt.ingest_delegate_result_in(&id, &r.items, &dargs.join(" ")) {
                    Ok((mut next, delta)) => {
                        // Keep the historical run-evidence key used by
                        // physis.predict, but route world mutation through the
                        // canonical Runtime ingestion path above.
                        let subject = format!("run:{id} {}", dargs.join(" "));
                        let status_line =
                            r.items.iter().find(|i| i.starts_with("status:")).cloned();
                        if let Ok(saved) = physis_store::append_observation(
                            &next.paths,
                            Observation::new("mcp", subject)
                                .with_body(status_line.unwrap_or_else(|| "status:unknown".into()))
                                .by("mcp:delegate"),
                        ) {
                            std::sync::Arc::make_mut(&mut next.snap)
                                .observations
                                .push(saved);
                        }
                        let text = r.items.join("\n");
                        let structured = json!({
                            "adapter": id,
                            "args": dargs,
                            "items": &r.items,
                            "tokens": r.tokens,
                            "delta": delta,
                        });
                        *rt = next;
                        ToolOutcome::ok(structured, text)
                    }
                    Err(e) => {
                        ToolOutcome::err(format!("delegate ran but delta ingestion failed: {e}"))
                    }
                },
                Err(e) => ToolOutcome::err(format!("delegate rejected: {e}")),
            }
        }

        "physis.action.run" => {
            let module = s(args, "module");
            let action = s(args, "action");
            let extra: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            match registry_command(rt, &module, &action, &extra) {
                Ok(cmd) => {
                    let argv_repr = cmd.argv.join(" ");
                    ToolOutcome::ok(
                        json!({"module":module,"action":action,"command":cmd.bin,"argv":argv_repr,"status":"recorded","note":"deterministic mapping; execution is physis.action.execute"}),
                        format!("{module}/{action} -> {argv_repr} (recorded)"),
                    )
                }
                Err(e) => ToolOutcome::err(e.to_string()),
            }
        }

        "physis.action.execute" => {
            let module = s(args, "module");
            let action = s(args, "action");
            let extra: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let cmd = match registry_command(rt, &module, &action, &extra) {
                Ok(c) => c,
                Err(e) => return ToolOutcome::err(e.to_string()),
            };
            // Only the `physis` binary may be invoked — no shell, no arbitrary
            // bins. cwd is the workspace root; bounded by `timeout_secs`.
            if cmd.bin != "physis" {
                return ToolOutcome::err(format!("unsafe executor: {}", cmd.bin));
            }
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(120)
                .clamp(1, 3600);
            let started = std::time::Instant::now();
            let exe: Option<std::path::PathBuf> = physis_config::env::system()
                .get("PHYSIS_BIN")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|c| c.parent().map(|p| p.join("physis")))
                });
            if exe.as_ref().map(|p| !p.exists()).unwrap_or(true) {
                return ToolOutcome::err(String::from("physis binary not found (PHYSIS_BIN unset and current_exe has no sibling physis) — execute refused"));
            }
            let exe = exe.unwrap();
            let out = std::process::Command::new(&exe)
                .args(&cmd.argv)
                .current_dir(root)
                // Durable attribution: the subprocess records this env var as
                // the actor when the tool call declares no --actor, so an
                // MCP-driven act is never an undeclared actor in history.
                .env("PHYSIS_ACTOR", "mcp")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn();
            match out {
                Ok(mut child) => {
                    // Drain both pipes concurrently. Without this the child
                    // blocks on write once a pipe buffer fills (~64 kB) and the
                    // wait loop below spins to the timeout with no output.
                    let out_pipe = child.stdout.take().expect("piped stdout");
                    let err_pipe = child.stderr.take().expect("piped stderr");
                    let out_thread =
                        std::thread::spawn(move || read_bounded(out_pipe, EXEC_OUTPUT_LIMIT));
                    let err_thread =
                        std::thread::spawn(move || read_bounded(err_pipe, EXEC_OUTPUT_LIMIT));
                    let deadline = started + std::time::Duration::from_secs(timeout_secs);
                    let mut timed_out = false;
                    let status = loop {
                        match child.try_wait() {
                            Ok(Some(st)) => break Ok(st),
                            Ok(None) => {
                                if std::time::Instant::now() >= deadline {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    timed_out = true;
                                    break Ok(std::process::ExitStatus::default());
                                }
                                std::thread::sleep(std::time::Duration::from_millis(25));
                            }
                            Err(e) => break Err(anyhow::Error::from(e)),
                        }
                    };
                    let stdout = out_thread.join().unwrap_or_default();
                    let stderr = err_thread.join().unwrap_or_default();
                    let elapsed = started.elapsed();
                    let kind = if timed_out {
                        "timeout"
                    } else {
                        match status {
                            Ok(ref st) if st.success() => "completed",
                            Ok(_) => "failed",
                            Err(_) => "failed",
                        }
                    };
                    let mut structured = json!({
                        "module": module, "action": action,
                        "command": cmd.bin, "argv": cmd.argv.join(" "),
                        "status": kind, "timed_out": timed_out,
                        "duration_ms": elapsed.as_millis(),
                        "stdout": stdout, "stderr": stderr,
                        "note": "captured output is truncated to a bounded head; the full output is not retained"
                    });
                    // A killed child never exited: the fabricated
                    // default status would claim exit 0 next to a
                    // timeout, so the exit code is reported only for
                    // a child that actually exited.
                    if !timed_out {
                        if let Ok(st) = status {
                            structured["exit_code"] = json!(st.code());
                        }
                    }
                    let tail = if !stderr.is_empty() {
                        stderr.clone()
                    } else {
                        stdout.clone()
                    };
                    let text = format!(
                        "{module}/{action} {kind} ({} ms){}",
                        elapsed.as_millis(),
                        if tail.is_empty() {
                            String::new()
                        } else {
                            format!("\n{}", tail.trim())
                        }
                    );
                    if kind == "completed" {
                        return ToolOutcome::ok(structured, text);
                    }
                    // The dispatch succeeded but the child did not:
                    // a failed or timed-out run must not read as a
                    // completed one. The exit/timeout status, the
                    // bounded output and the classification stay
                    // inspectable in the structured report.
                    structured["error"] = json!(format!("{module}/{action} {kind}"));
                    structured["code"] = json!(ErrorCode::Environment.as_str());
                    structured["retryable"] = json!(ErrorCode::Environment.retryable());
                    ToolOutcome {
                        structured,
                        text,
                        is_error: true,
                        notification: None,
                    }
                }
                Err(e) => ToolOutcome::err(format!("subprocess spawn failed: {e}")),
            }
        }

        "physis.flow.propose" => {
            // A proposal, not a write: the bytes and their sha256 are stored,
            // nothing is executed, and approval is a separate call.
            let target = s(args, "target");
            if target.trim().is_empty() {
                return ToolOutcome::err(
                    "target is required: the path to write, relative to the world root",
                );
            }
            // Presence, not emptiness: proposing an empty file is a real
            // intent, and guessing it from a missing key would be a guess.
            let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
                return ToolOutcome::err(
                    "content is required: pass the exact bytes to propose (send \"\" for an empty file)",
                );
            };
            let op = match args.get("op").and_then(|v| v.as_str()) {
                None | Some("write-file") => "write-file",
                Some(other) => {
                    return ToolOutcome::err(format!(
                        "unsupported op `{other}`: only `write-file` is available"
                    ))
                }
            };
            let actor = crate::transport::current_actor().map(|(a, _)| a);
            let reason = args.get("reason").and_then(|v| v.as_str());
            let scenario = args.get("scenario").and_then(|v| v.as_u64());
            let world_stamp = physis_runtime::flow::WorldStamp {
                observations: rt.snap.observations.len() as u64,
                last_seq: rt
                    .snap
                    .observations
                    .iter()
                    .map(|o| o.seq)
                    .max()
                    .unwrap_or(0),
            };
            match physis_runtime::flow::propose_inline(
                op,
                &target,
                content,
                root,
                physis_runtime::flow::ProposalMeta {
                    proposer: actor.as_deref(),
                    reason,
                    scenario,
                    world: Some(world_stamp),
                },
            ) {
                Ok(r) => ToolOutcome::ok(
                    json!({
                        "token": r.token,
                        "op": op,
                        "target": target,
                        "content_sha256": physis_runtime::flow::sha256_hex(content.as_bytes()),
                        "preview": r.preview,
                        "world_delta": r.world_delta,
                        "proposed_by": actor,
                        "scenario": scenario,
                        "world": world_stamp,
                        "target_before": r.before,
                        "status": "proposed",
                        "proposal": r.proposal_path.display().to_string(),
                        "note": "nothing was written; approval is physis.flow.approve with confirm:true",
                    }),
                    format!(
                        "proposed {} -> {target}\ntoken: {}\npreview: {}\n(nothing written; approve with confirm:true)",
                        op, r.token, r.preview
                    ),
                ),
                Err(e) => ToolOutcome::err(format!("propose failed: {e}")),
            }
        }

        "physis.flow.list" => match physis_runtime::flow::list_proposals(root) {
            Ok(list) => {
                let rows: Vec<serde_json::Value> = list
                    .iter()
                    .map(|p| {
                        json!({
                            "token": p.token,
                            "op": p.op,
                            "target": p.target_path,
                            "status": p.status,
                            "proposed_at": p.timestamp,
                            "proposer": p.proposer,
                            "reason": p.reason,
                            "scenario": p.scenario,
                        })
                    })
                    .collect();
                let text = if rows.is_empty() {
                    "flow: no proposals".to_string()
                } else {
                    let mut t = format!("flow: {} proposal(s)\n", rows.len());
                    for p in &list {
                        t.push_str(&format!(
                            "  {} [{}] {} -> {}{}\n",
                            p.token,
                            p.status,
                            p.op,
                            p.target_path,
                            p.scenario
                                .map(|s| format!(" scenario:{s}"))
                                .unwrap_or_default()
                        ));
                    }
                    t
                };
                ToolOutcome::ok(json!({"proposals": rows}), text)
            }
            Err(e) => ToolOutcome::err(format!("cannot list proposals: {e}")),
        },

        "physis.flow.approve" => {
            // `confirm` is the whole difference between reading a proposal and
            // executing it. Without it this arm shows what would happen and
            // writes nothing.
            let token = s(args, "token");
            if token.trim().is_empty() {
                return ToolOutcome::err("token is required: see physis.flow.list");
            }
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let actor = crate::transport::current_actor().map(|(a, _)| a);
            let require_unchanged = args
                .get("require_unchanged")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let current = physis_runtime::flow::WorldStamp {
                observations: rt.snap.observations.len() as u64,
                last_seq: rt
                    .snap
                    .observations
                    .iter()
                    .map(|o| o.seq)
                    .max()
                    .unwrap_or(0),
            };
            match physis_runtime::flow::approve_with(
                &token,
                root,
                confirm,
                actor.as_deref(),
                physis_runtime::flow::ApprovalGuard {
                    require_unchanged,
                    current: Some(current),
                },
            ) {
                Ok(r) => ToolOutcome::ok(
                    json!({
                        "token": token,
                        "executed": r.executed,
                        "status": r.status,
                        "approved_by": if r.executed { actor } else { None },
                        "message": r.message,
                        "scenario": r.scenario,
                        "world_moved": r.world_moved,
                        "note": if r.executed {
                            "executed; physis.flow.verify checks the target's hash"
                        } else {
                            "not executed: pass confirm:true to execute"
                        },
                    }),
                    r.message,
                ),
                Err(e) => ToolOutcome::err(format!("approve failed: {e}")),
            }
        }

        "physis.flow.verify" => {
            let token = s(args, "token");
            if token.trim().is_empty() {
                return ToolOutcome::err("token is required: see physis.flow.list");
            }
            match physis_runtime::flow::verify(&token, root) {
                Ok(r) => ToolOutcome::ok(
                    json!({
                        "token": token,
                        "verdict": r.verdict,
                        "claimed_sha256": r.claimed_sha256,
                        "current_sha256": r.current_sha256,
                        "reason": r.reason,
                        "target_before": r.before,
                        "change": r.change,
                    }),
                    physis_runtime::flow::format_verify(&r),
                ),
                Err(e) => ToolOutcome::err(format!("verify failed: {e}")),
            }
        }

        "physis.test.run" => {
            // Invariant + test gate against the current snapshot. Delegates to
            // physis-kernel::evaluate_invariants over the in-memory snapshot;
            // real subprocess test execution is P1.
            let snap = &rt.snap;
            let mono = snap.observations.windows(2).all(|w| w[0].seq <= w[1].seq);
            let (events, _truncated) = physis_store::load_events(&rt.paths.events());
            let replay_deterministic = if events.is_empty() {
                None
            } else {
                Some(physis_store::replay_twice_equal(&events))
            };
            let seq_identity = physis_kernel::seq_collisions(
                snap.observations.iter().map(|o| (o.seq, o.subject.clone())),
            );
            let reports: Vec<serde_json::Value> = physis_kernel::evaluate_invariants(
                mono,
                &format!("{} observations", snap.observations.len()),
                replay_deterministic,
                seq_identity.as_ref(),
            )
            .into_iter()
            .map(|r| serde_json::to_value(&r).unwrap_or_default())
            .collect();
            let failures: Vec<&serde_json::Value> = reports
                .iter()
                .filter(|r| r["status"].as_str() == Some("FAIL"))
                .collect();
            // Keep the full id/status/detail, not just the ids: a gate that
            // reports `passed: false` without the reason is a false alarm an
            // agent learns to ignore.
            let fail_count = failures.len();
            let checked = reports.len();
            let reports_json = serde_json::to_value(&reports).unwrap_or_default();
            let structured = json!({"passed": failures.is_empty(), "observed": snap.observations.len(),
                "entities": snap.entities.len(), "edges": snap.edges.len(),
                "invariants": reports.iter().map(|r| &r["id"]).collect::<Vec<_>>(),
                "reports": reports_json});
            ToolOutcome::ok(
                structured,
                format!("invariants: {fail_count} fail / {checked} checked"),
            )
        }

        "physis.aion.list-nodes" => crate::bridge::list_nodes(root),

        "physis.aion.node-status" => {
            let id = s(args, "node_id");
            crate::bridge::node_status(root, &id)
        }

        "physis.aion.node-run" => {
            let id = s(args, "node_id");
            let prompt = s(args, "prompt");
            let harness = s(args, "harness");
            if prompt.trim().is_empty() {
                return ToolOutcome::err(String::from("prompt is required (aion /run prompt)"));
            }
            crate::bridge::node_run(root, &id, &prompt, &harness)
        }

        "physis.exec" => {
            // Thin projection over the same plan/run implementation the CLI uses,
            // so both surfaces produce structurally identical route plans.
            let caps: Vec<String> = args
                .get("caps")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let command: Vec<String> = args
                .get("command")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            // Ports are `Vec<u16>` in the executor contract, but the
            // declared schema does not state that bound, so the
            // conversion is checked here: a value above 65535 would
            // silently wrap (`as u16`) and route the wrong port, and
            // a negative value is not a port at all.
            let incoming_ports: Vec<u16> = match args
                .get("incoming_ports")
                .and_then(|v| v.as_array())
            {
                None => Vec::new(),
                Some(items) => {
                    let mut ports = Vec::with_capacity(items.len());
                    for v in items {
                        match v.as_u64() {
                            Some(p) if p <= u64::from(u16::MAX) => ports.push(p as u16),
                            Some(p) => {
                                return ToolOutcome::err_code(
                                    ErrorCode::InvalidArgument,
                                    format!(
                                        "incoming_ports: {p} is not a valid port (u16 range 0..=65535); it would silently wrap into u16"
                                    ),
                                    Some("declare each incoming port within 0..=65535"),
                                );
                            }
                            None => {
                                return ToolOutcome::err_code(
                                    ErrorCode::InvalidArgument,
                                    format!(
                                        "incoming_ports: {v} is not a valid port (u16 range 0..=65535)"
                                    ),
                                    Some("declare each incoming port as an integer within 0..=65535"),
                                );
                            }
                        }
                    }
                    ports
                }
            };
            let request = physis_exec::ExecRequest {
                intent: args
                    .get("intent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                caps,
                target: args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                command,
                incoming_mode: match args.get("incoming_mode").and_then(|v| v.as_str()) {
                    Some("steal") => physis_exec::IncomingMode::Steal,
                    _ => physis_exec::IncomingMode::Off,
                },
                incoming_ports,
                session_key: args
                    .get("session_key")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                available: Vec::new(),
            };
            let mut plan = match physis_exec::plan(&request) {
                Ok(p) => p,
                Err(e) => return ToolOutcome::err(format!("{e:#}")),
            };
            let run = args.get("run").and_then(|v| v.as_bool()).unwrap_or(false);
            plan.will_execute = run;
            if !run {
                let text = render_plan_text(&plan);
                return ToolOutcome::ok(json!({"plan": plan}), text);
            }
            let timeout = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(60);
            let config_dir = physis_store::StorePaths::for_tree(root).exec_dir();
            let report = match physis_exec::run_plan(
                &plan,
                std::time::Duration::from_secs(timeout),
                &config_dir,
            ) {
                Ok(r) => r,
                Err(e) => return ToolOutcome::err(format!("{e:#}")),
            };
            let (receipt, receipt_rows) =
                physis_exec::record_action_receipt_rows(root, &plan, &report);
            // The exec layer writes the receipt rows to the log directly; a
            // long-lived surface must mirror them so a read in this same
            // session (no reload) sees the receipt it just produced.
            for row in receipt_rows {
                std::sync::Arc::make_mut(&mut rt.snap)
                    .observations
                    .push(row);
            }
            // The verdict comes from the process result: a timed-out
            // or nonzero-exit child is an unsuccessful execution even
            // though the dispatch and the receipt both succeeded.
            // Captured before the report moves into the payload below.
            let outcome_exit = report.outcome.exit_code;
            let outcome_timed_out = report.outcome.timed_out;
            let failed = outcome_timed_out || outcome_exit != Some(0);
            let mut structured = json!({
                "plan": plan,
                "run": report,
                "receipt": {
                    "id": receipt.id(),
                    "executor": receipt.executor,
                    "target": receipt.target,
                    "verdict": receipt.verdict as i32,
                    "action": receipt.action,
                    "revision": receipt.revision.0,
                }
            });
            if failed {
                structured["error"] = json!(format!(
                    "execution {} (exit={:?}, timed_out={})",
                    if outcome_timed_out {
                        "timed out"
                    } else {
                        "failed"
                    },
                    outcome_exit,
                    outcome_timed_out
                ));
                structured["code"] = json!(ErrorCode::Environment.as_str());
                structured["retryable"] = json!(ErrorCode::Environment.retryable());
            }
            // Text-only clients read `content[].text`, not `structuredContent`.
            // Make the text arm the JSON rendering of the same payload so a
            // text-only client gets the full execution result, not a summary.
            let text = serde_json::to_string(&structured).expect("structured is serializable");
            if failed {
                return ToolOutcome {
                    structured,
                    text,
                    is_error: true,
                    notification: None,
                };
            }
            ToolOutcome::ok(structured, text)
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.action.execute"
            | "physis.action.run"
            | "physis.aion.list-nodes"
            | "physis.aion.node-run"
            | "physis.aion.node-status"
            | "physis.delegate"
            | "physis.transcribe"
            | "physis.exec"
            | "physis.flow.approve"
            | "physis.flow.list"
            | "physis.flow.propose"
            | "physis.flow.verify"
            | "physis.test.run"
    )
}
