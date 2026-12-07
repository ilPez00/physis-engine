//! `physis control` — the CLI renderer over the shared read-only projection.
//!
//! The read model lives in `physis-control` so the HUD's Control tab reads the
//! same ledgers with the same rules. This file only parses args and renders.
//!
//! Plan: `docs/plans/2026-11-20-physis-control-p0.md`.

use std::path::PathBuf;

use physis_control::{build_fleet, build_status, Fleet, Status};

use crate::cmd_trace::{cmd_trace, TraceCmd};
use crate::render::emit;

#[derive(clap::Subcommand)]
pub enum ControlCmd {
    /// Fleet strip: queue lifecycle, gate verdicts, blockers and the newest
    /// events. Read-only.
    Status {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Number of newest event rows to show; 0 shows all.
        #[arg(long, default_value_t = 12)]
        tail: usize,
    },
    /// One row per card: id, kind, queue status, host, gate. Read-only.
    Fleet {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Only rows with this queue status (case-insensitive), e.g. `todo`.
        #[arg(long)]
        status: Option<String>,
    },
    /// Why a causal action record acted (delegates to `trace why`).
    Why {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Why a card is in this state: its queue row, recorded verdicts, Lab
    /// finding and repair packet, each naming its source. Read-only.
    Explain {
        id: String,
        /// Compare against this receipt file (relative to --path) instead of
        /// only reporting the newest one.
        #[arg(long)]
        against: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Read-only Agent of Empires sessions via `aoe list --json --all`. A
    /// missing binary, an error and an empty fleet are reported separately.
    Sessions {
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
    },
    /// Read-only AOS-1 orchestrator state: goals, tasks, events and verdicts.
    Aos {
        /// Orchestrator state root (default: $AOS_ORCH_DIR, $XDG_STATE_HOME/aos/orch, ~/.aos/orch).
        #[arg(long)]
        root: Option<PathBuf>,
        /// Cross-reference the top goals' repos for causal records bound by
        /// AOS_GOAL_ID. Off by default: it reads each repo's log tail.
        #[arg(long)]
        causal: bool,
        /// List task rows (goal, id, status, tries, branch) after the goals.
        #[arg(long)]
        tasks: bool,
    },
    /// Follow one Agent of Empires session: its worktree, and that worktree's
    /// loop/gate state when it is a Physis checkout. Read-only.
    Session {
        id: String,
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
        /// Event rows to show from the followed worktree.
        #[arg(long, default_value_t = 8)]
        tail: usize,
    },
    /// Read-only Agent of Empires live session processes (`aoe ps --json`).
    Ps {
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
    },
    /// Read-only Lab view: the experiment queue and the measured findings.
    Lab {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Newest findings to show.
        #[arg(long, default_value_t = 8)]
        tail: usize,
    },
    /// One line per source: is the console wired to a queue, receipts, a
    /// repair packet, an event log, AoE, AOS and the Lab? Read-only.
    Health {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
    },
    /// One deterministic operator brief: the five questions in one screen,
    /// with the next action named. Read-only.
    Brief {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
    },
    /// Repeat the operator brief until Ctrl-C. `--once` prints one and exits.
    Watch {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// The aoe binary (default: resolved on PATH).
        #[arg(long, default_value = "aoe")]
        bin: String,
        /// Seconds between refreshes (minimum 1).
        #[arg(long, default_value_t = 5)]
        interval: u64,
        /// Print one brief and exit (the testable form).
        #[arg(long)]
        once: bool,
    },
    /// Print the effective control settings and where each came from.
    Config {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value = "aoe")]
        bin: String,
        #[arg(long, default_value_t = 12)]
        tail: usize,
    },
    /// Cue-triggered delivery: inject the evidence a failure, a file edit or a
    /// release needs, or reconstruct state from the ledgers (the default).
    Cues {
        /// A failure/gate id or text to match repair packets and FAIL rows.
        #[arg(long)]
        failure: Option<String>,
        /// A file path to deliver invariants, repairs and the last fix for.
        #[arg(long, value_name = "FILE")]
        file: Option<String>,
        /// Deliver what a release must respect: version, tags, note, constraints.
        #[arg(long)]
        release: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 8)]
        limit: usize,
    },
}

#[derive(serde::Serialize)]
struct Health {
    root: String,
    queue_total: usize,
    queue_done: usize,
    receipt: Option<String>,
    verdicts: usize,
    blockers: usize,
    events: usize,
    lab_findings: usize,
    lab_pass: usize,
    lab_fail: usize,
    aoe_installed: bool,
    aoe_error: Option<String>,
    aoe_sessions: usize,
    aos_available: bool,
    aos_goals: usize,
    aos_root: String,
    aos_error: Option<String>,
}

pub fn cmd_control(cmd: ControlCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        ControlCmd::Status { path, tail } => {
            let path = resolve_path(path);
            let tail = resolve_tail(tail);
            let status = build_status(&path, tail);
            let text = render_status(&status);
            emit(json, &status, &text);
        }
        ControlCmd::Fleet { path, status } => {
            let path = resolve_path(path);
            let mut fleet = build_fleet(&path);
            if let Some(filter) = status.as_deref() {
                fleet
                    .rows
                    .retain(|row| row.status.eq_ignore_ascii_case(filter));
            }
            let text = render_fleet(&fleet, status.as_deref());
            emit(json, &fleet, &text);
        }
        ControlCmd::Why { id, path } => {
            let path = resolve_path(path);
            cmd_trace(TraceCmd::Why { id, path }, json)?;
        }
        ControlCmd::Explain { id, against, path } => {
            let path = resolve_path(path);
            let explained = match against.as_deref() {
                Some(receipt) => physis_control::explain::explain_against(&path, &id, receipt),
                None => physis_control::explain::explain(&path, &id),
            };
            let text = render_explanation(&explained);
            emit(json, &explained, &text);
        }
        ControlCmd::Sessions { bin } => {
            let bin = resolve_bin(bin);
            let view = physis_control::aoe::read_aoe_sessions(std::path::Path::new(&bin));
            let text = render_sessions(&view);
            emit(json, &view, &text);
        }
        ControlCmd::Aos {
            root,
            causal,
            tasks,
        } => {
            let root = root.unwrap_or_else(|| {
                physis_control::aos::default_root(&physis_config::env::system())
            });
            let view = physis_control::aos::read_aos(&root);
            let mut links = std::collections::BTreeMap::new();
            if causal && view.available {
                for goal in view.goals.iter().take(3) {
                    let Some(repo) = goal.repo.as_deref() else {
                        continue;
                    };
                    let records =
                        crate::cmd_trace::recent_causal_records(std::path::Path::new(repo), 50);
                    let ids = crate::cmd_trace::bound_goal_ids(&records, &goal.id, 5);
                    if !ids.is_empty() {
                        links.insert(goal.id.clone(), ids);
                    }
                }
            }
            let text = render_aos(&view, &links, causal, tasks);
            let value = serde_json::json!({ "aos": view, "causal": links });
            emit(json, &value, &text);
        }
        ControlCmd::Session { id, bin, tail } => {
            let bin = resolve_bin(bin);
            let tail = resolve_tail(tail);
            let view = physis_control::aoe::read_aoe_sessions(std::path::Path::new(&bin));
            if !view.installed {
                anyhow::bail!(
                    "aoe not installed: {}",
                    view.error.as_deref().unwrap_or("(no reason recorded)")
                );
            }
            if let Some(error) = &view.error {
                anyhow::bail!("aoe unreadable: {error}");
            }
            let Some(session) = view.sessions.iter().find(|s| s.id == id) else {
                let ids: Vec<&str> = view.sessions.iter().map(|s| s.id.as_str()).collect();
                anyhow::bail!(
                    "no session `{id}`; known: {}",
                    if ids.is_empty() {
                        "(none)".to_string()
                    } else {
                        ids.join(", ")
                    }
                );
            };
            let status = {
                let path = std::path::Path::new(&session.path);
                if path.join("research/loops").is_dir() {
                    Some(build_status(path, tail))
                } else {
                    None
                }
            };
            let (causal, bound) = match &status {
                Some(_) => {
                    let records = crate::cmd_trace::recent_causal_records(
                        std::path::Path::new(&session.path),
                        50,
                    );
                    let bound = crate::cmd_trace::bound_causal_ids(&records, &session.id, 5);
                    let ids = records.iter().take(5).map(|r| r.id.clone()).collect();
                    (ids, bound)
                }
                None => (Vec::new(), Vec::new()),
            };
            let text = render_follow(session, status.as_ref(), &causal, &bound);
            let value = serde_json::json!({
                "session": session,
                "worktree": status,
                "causal": causal,
                "causal_bound": bound,
            });
            emit(json, &value, &text);
        }
        ControlCmd::Ps { bin } => {
            let bin = resolve_bin(bin);
            let view = physis_control::aoe::read_aoe_processes(std::path::Path::new(&bin));
            let text = render_processes(&view);
            emit(json, &view, &text);
        }
        ControlCmd::Lab { path, tail } => {
            let path = resolve_path(path);
            let tail = resolve_tail(tail);
            let lab = physis_control::lab::read_lab(&path, tail);
            let cards: std::collections::BTreeMap<String, (String, String)> = build_fleet(&path)
                .rows
                .into_iter()
                .map(|row| (row.id, (row.kind, row.status)))
                .collect();
            let text = render_lab(&lab, &cards);
            emit(json, &lab, &text);
        }
        ControlCmd::Health { path, bin } => {
            let path = resolve_path(path);
            let bin = resolve_bin(bin);
            let status = build_status(&path, 8);
            let lab = physis_control::lab::read_lab(&path, 0);
            let aoe = physis_control::aoe::read_aoe_sessions(std::path::Path::new(&bin));
            let aos_root = physis_control::aos::default_root(&physis_config::env::system());
            let aos = physis_control::aos::read_aos(&aos_root);
            let health = Health {
                root: path.display().to_string(),
                queue_total: status.queue.total,
                queue_done: status.queue.done,
                receipt: status.receipt.clone(),
                verdicts: status.verdicts.pass
                    + status.verdicts.fail
                    + status.verdicts.unverifiable,
                blockers: status.blockers.len(),
                events: status.events.len(),
                lab_findings: lab.findings_total,
                lab_pass: lab.findings_pass,
                lab_fail: lab.findings_fail,
                aoe_installed: aoe.installed,
                aoe_error: aoe.error.clone(),
                aoe_sessions: aoe.sessions.len(),
                aos_available: aos.available,
                aos_goals: aos.goals.len(),
                aos_root: aos.root.clone(),
                aos_error: aos.error.clone(),
            };
            let text = render_health(&health);
            emit(json, &health, &text);
        }
        ControlCmd::Brief { path, bin } => {
            let path = resolve_path(path);
            let bin = resolve_bin(bin);
            let brief = brief_view(&path, &bin);
            let text = render_brief(
                &brief.status,
                &brief.lab,
                &brief.aoe,
                &brief.aos,
                &brief.next,
            );
            emit(json, &brief, &text);
        }
        ControlCmd::Watch {
            path,
            bin,
            interval,
            once,
        } => {
            use std::io::Write;
            let path = resolve_path(path);
            let bin = resolve_bin(bin);
            let interval = interval.max(1);
            loop {
                let brief = brief_view(&path, &bin);
                let text = render_brief(
                    &brief.status,
                    &brief.lab,
                    &brief.aoe,
                    &brief.aos,
                    &brief.next,
                );
                if !once {
                    print!("\x1b[2J\x1b[H");
                }
                println!("{text}");
                if once {
                    break;
                }
                println!("(every {interval}s · Ctrl-C to stop)");
                let _ = std::io::stdout().flush();
                std::thread::sleep(std::time::Duration::from_secs(interval));
            }
        }
        ControlCmd::Cues {
            failure,
            file,
            release,
            path,
            limit,
        } => {
            let path = resolve_path(path);
            let cues = if let Some(needle) = failure.as_deref() {
                physis_control::cues::failure(&path, needle, limit)
            } else if let Some(file) = file.as_deref() {
                physis_control::cues::path(&path, file, limit)
            } else if release {
                physis_control::cues::release(&path, limit)
            } else {
                physis_control::cues::resume(&path, limit)
            };
            let text = cues
                .iter()
                .map(|cue| format!("[{}] {}: {}", cue.kind, cue.id, cue.text))
                .collect::<Vec<_>>()
                .join("\n");
            emit(json, &cues, &text);
        }
        ControlCmd::Config { path, bin, tail } => {
            let (root, root_source) = resolve_path_src(path);
            let (bin, bin_source) = resolve_bin_src(bin);
            let (tail, tail_source) = resolve_tail_src(tail, 12);
            let text = format!(
                "CONTROL CONFIG\n  root: {} ({root_source})\n  aoe:  {bin} ({bin_source})\n  tail: {tail} ({tail_source})\n  env:  PHYSIS_CONTROL_ROOT, PHYSIS_CONTROL_AOE_BIN, PHYSIS_CONTROL_TAIL\n",
                root.display()
            );
            let value = serde_json::json!({
                "root": root,
                "root_source": root_source,
                "aoe_bin": bin,
                "aoe_source": bin_source,
                "tail": tail,
                "tail_source": tail_source,
                "env": [
                    "PHYSIS_CONTROL_ROOT",
                    "PHYSIS_CONTROL_AOE_BIN",
                    "PHYSIS_CONTROL_TAIL"
                ],
            });
            emit(json, &value, &text);
        }
    }
    Ok(())
}

/// One composition, in the shared crate, so the CLI, the HUD and MCP cannot
/// disagree about what the brief says or what to do next.
fn brief_view(path: &std::path::Path, bin: &str) -> physis_control::brief::Brief {
    physis_control::brief::build(path, bin)
}

fn render_brief(
    status: &Status,
    lab: &physis_control::lab::Lab,
    aoe: &physis_control::aoe::AoeView,
    aos: &physis_control::aos::AosView,
    next: &str,
) -> String {
    let mut out = format!("BRIEF  {}\n", status.root);
    out.push_str(&format!(
        "  queue:    {} cards — {} done, {} running, {} todo, {} blocked\n",
        status.queue.total,
        status.queue.done,
        status.queue.running,
        status.queue.todo,
        status.queue.blocked
    ));
    out.push_str(&format!(
        "  gates:    {} pass, {} fail, {} unverifiable{}\n",
        status.verdicts.pass,
        status.verdicts.fail,
        status.verdicts.unverifiable,
        status
            .receipt
            .as_deref()
            .map(|receipt| format!(" ({receipt})"))
            .unwrap_or_default()
    ));
    let newest_fail = lab.newest.iter().find(|finding| finding.exit_code != 0);
    out.push_str(&format!(
        "  lab:      {} findings — {} pass, {} fail{}\n",
        lab.findings_total,
        lab.findings_pass,
        lab.findings_fail,
        newest_fail
            .map(|finding| format!(
                "; newest failure `{}` (exit {})",
                finding.id, finding.exit_code
            ))
            .unwrap_or_default()
    ));
    if status.blockers.is_empty() {
        out.push_str("  blockers: none recorded\n");
    } else {
        out.push_str(&format!("  blockers: {}\n", status.blockers.join(", ")));
    }
    if aoe.installed && aoe.error.is_none() {
        out.push_str(&format!(
            "  sessions: {} AoE session(s)\n",
            aoe.sessions.len()
        ));
    } else if aoe.installed {
        out.push_str(&format!(
            "  sessions: aoe unreadable — {}\n",
            aoe.error.as_deref().unwrap_or("(no reason recorded)")
        ));
    } else {
        out.push_str("  sessions: aoe not installed\n");
    }
    if aos.available {
        out.push_str(&format!("  aos:      {} goal(s)\n", aos.goals.len()));
    } else {
        out.push_str("  aos:      no state\n");
    }
    out.push_str(&format!("  next:     {next}\n"));
    out
}

fn render_health(health: &Health) -> String {
    let mut out = format!("HEALTH  {}\n", health.root);
    out.push_str(&format!(
        "  queue      ok {} card(s) ({} done)\n",
        health.queue_total, health.queue_done
    ));
    let results = match &health.receipt {
        Some(name) => format!("ok {name} · {} verdict(s)", health.verdicts),
        None => "missing · no results/*.jsonl".to_string(),
    };
    out.push_str(&format!("  results    {results}\n"));
    out.push_str(&format!("  repair     ok {} blocker(s)\n", health.blockers));
    out.push_str(&format!(
        "  day-loop   ok {} event(s) in tail\n",
        health.events
    ));
    out.push_str(&format!(
        "  lab        ok {} finding(s) ({} pass / {} fail)\n",
        health.lab_findings, health.lab_pass, health.lab_fail
    ));
    if health.aoe_installed {
        match &health.aoe_error {
            Some(error) => out.push_str(&format!("  aoe        installed, unreadable — {error}\n")),
            None => out.push_str(&format!(
                "  aoe        ok {} session(s)\n",
                health.aoe_sessions
            )),
        }
    } else {
        out.push_str(&format!(
            "  aoe        not installed — {}\n",
            health
                .aoe_error
                .as_deref()
                .unwrap_or("(no reason recorded)")
        ));
    }
    if health.aos_available {
        out.push_str(&format!(
            "  aos        ok {} goal(s) at {}\n",
            health.aos_goals, health.aos_root
        ));
    } else {
        out.push_str(&format!(
            "  aos        no state at {} — {}\n",
            health.aos_root,
            health
                .aos_error
                .as_deref()
                .unwrap_or("(no reason recorded)")
        ));
    }
    out
}

fn render_lab(
    lab: &physis_control::lab::Lab,
    cards: &std::collections::BTreeMap<String, (String, String)>,
) -> String {
    let mut out = format!(
        "LAB\nqueue:    {} total · {} running · {} todo · {} done · {} blocked\n",
        lab.queue.total, lab.queue.running, lab.queue.todo, lab.queue.done, lab.queue.blocked,
    );
    out.push_str(&format!(
        "findings: {} · {} pass · {} fail · {} malformed\n",
        lab.findings_total, lab.findings_pass, lab.findings_fail, lab.malformed,
    ));
    if lab.newest.is_empty() {
        out.push_str("newest: none recorded\n");
    } else {
        out.push_str("newest:\n");
        for finding in &lab.newest {
            let verdict = if finding.exit_code == 0 {
                "PASS".to_string()
            } else {
                format!("FAIL({})", finding.exit_code)
            };
            let card = cards
                .get(&finding.id)
                .map(|(kind, status)| format!("[{kind}/{status}]"))
                .unwrap_or_else(|| "[no card]".to_string());
            out.push_str(&format!(
                "  {} {} {} {:.1}s {}  {}\n",
                finding.ts,
                truncate(&finding.id, 24),
                verdict,
                finding.duration_secs,
                card,
                truncate(&finding.summary, 60),
            ));
        }
    }
    out
}

fn render_processes(view: &physis_control::aoe::AoePsView) -> String {
    if !view.installed {
        return format!(
            "aoe: not installed\n  {}\n",
            view.error.as_deref().unwrap_or("(no reason recorded)")
        );
    }
    if let Some(error) = &view.error {
        return format!("aoe: installed, unreadable\n  {error}\n");
    }
    if view.processes.is_empty() {
        return "aoe: 0 processes\n".to_string();
    }
    let mut out = format!("aoe processes ({}):\n", view.processes.len());
    out.push_str(&format!(
        "{:<24} {:<10} {:<10} {:<8} {:<8} {}\n",
        "session", "substrate", "state", "pid", "age_s", "agent"
    ));
    for process in &view.processes {
        let pid = process
            .pid
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        let age = process
            .age_secs
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<24} {:<10} {:<10} {:<8} {:<8} {}\n",
            truncate(&process.session, 24),
            truncate(&process.substrate, 10),
            truncate(&process.state, 10),
            pid,
            age,
            process.agent,
        ));
    }
    out
}

fn render_follow(
    session: &physis_control::aoe::AoeSession,
    status: Option<&Status>,
    causal: &[String],
    bound: &[String],
) -> String {
    let mut out = format!(
        "SESSION {}  [{}] {}\n",
        session.id, session.tool, session.state
    );
    out.push_str(&format!("  title:  {}\n", session.title));
    out.push_str(&format!("  path:   {}\n", session.path));
    out.push_str(&format!(
        "  branch: {}\n",
        session.branch.as_deref().unwrap_or("-")
    ));
    out.push_str(&format!(
        "  parent: {}\n",
        session.parent_session_id.as_deref().unwrap_or("-")
    ));
    match status {
        None => out.push_str("  worktree: no research/loops here (not a Physis checkout)\n"),
        Some(status) => {
            out.push_str(&format!(
                "  gate:   {} PASS · {} FAIL · {} UNVERIFIABLE\n",
                status.verdicts.pass, status.verdicts.fail, status.verdicts.unverifiable
            ));
            out.push_str(&format!(
                "  queue:  {} total · {} running · {} todo · {} done · {} blocked\n",
                status.queue.total,
                status.queue.running,
                status.queue.todo,
                status.queue.done,
                status.queue.blocked
            ));
            for failure in status.failures.iter().take(5) {
                out.push_str(&format!("  FAIL {}: {}\n", failure.card, failure.why));
            }
            if !status.blockers.is_empty() {
                out.push_str(&format!("  blocked: {}\n", status.blockers.join(", ")));
            }
            if !bound.is_empty() {
                out.push_str(&format!("  causal (this session): {}\n", bound.join(", ")));
                out.push_str(&format!(
                    "    why: physis trace why {} --path {}\n",
                    bound[0], session.path
                ));
            } else if causal.is_empty() {
                out.push_str("  causal: none in the recent log tail\n");
            } else {
                out.push_str(&format!(
                    "  causal: none bound to this session; worktree records: {}\n",
                    causal.join(", ")
                ));
            }
        }
    }
    out
}

fn render_aos(
    view: &physis_control::aos::AosView,
    links: &std::collections::BTreeMap<String, Vec<String>>,
    causal: bool,
    tasks: bool,
) -> String {
    if !view.available {
        return format!(
            "aos: no orchestrator state at {}\n  {}\n",
            view.root,
            view.error.as_deref().unwrap_or("(no reason recorded)")
        );
    }
    let mut out = format!("aos orchestrator  {}\n", view.root);
    if view.goals.is_empty() {
        out.push_str("goals: none recorded\n");
    } else {
        out.push_str(&format!("goals ({}):\n", view.goals.len()));
        out.push_str(&format!(
            "{:<20} {:<10} {:>7}  {}\n",
            "id", "status", "done", "title"
        ));
        for goal in &view.goals {
            let done = format!("{}/{}", goal.tasks_done, goal.tasks_total);
            out.push_str(&format!(
                "{:<20} {:<10} {:>7}  {}\n",
                truncate(&goal.id, 20),
                truncate(&goal.status, 10),
                done,
                truncate(&goal.title, 48),
            ));
            if let Some(reason) = &goal.blocked_reason {
                out.push_str(&format!("    blocked: {reason}\n"));
            }
            if let Some(ids) = links.get(&goal.id) {
                out.push_str(&format!("    causal: {}\n", ids.join(", ")));
            }
        }
    }
    if tasks {
        if view.tasks.is_empty() {
            out.push_str("tasks: none recorded\n");
        } else {
            out.push_str(&format!("tasks ({}):\n", view.tasks.len()));
            out.push_str(&format!(
                "{:<14} {:<24} {:<10} {:>7}  {}\n",
                "goal", "id", "status", "tries", "branch"
            ));
            for task in view.tasks.iter().take(20) {
                let tries = format!("{}/{}", task.attempts, task.max_attempts);
                out.push_str(&format!(
                    "{:<14} {:<24} {:<10} {:>7}  {}\n",
                    truncate(&task.goal_id, 14),
                    truncate(&task.id, 24),
                    truncate(&task.status, 10),
                    tries,
                    task.branch.as_deref().unwrap_or("-"),
                ));
            }
        }
    }
    if causal {
        if links.is_empty() {
            out.push_str("causal: no bound records in the scanned goals\n");
        } else {
            out.push_str(&format!(
                "causal: {} goal(s) with bound records\n",
                links.len()
            ));
        }
    }
    if !view.verdicts.is_empty() {
        let accepted = view.verdicts.iter().filter(|v| v.accepted).count();
        out.push_str(&format!(
            "verdicts ({}): {} accepted · {} rejected\n",
            view.verdicts.len(),
            accepted,
            view.verdicts.len() - accepted,
        ));
        for verdict in view.verdicts.iter().take(5) {
            let reason = verdict
                .rejections
                .first()
                .map(String::as_str)
                .unwrap_or("-");
            out.push_str(&format!(
                "  {} {} · {}\n",
                verdict.id,
                if verdict.accepted {
                    "accepted"
                } else {
                    "rejected"
                },
                reason,
            ));
        }
    }
    if !view.events.is_empty() {
        out.push_str("events:\n");
        for event in view.events.iter().rev().take(5) {
            let text = event
                .text
                .as_deref()
                .map(|t| format!(" — {t}"))
                .unwrap_or_default();
            out.push_str(&format!("  {} {}{text}\n", event.ts, event.kind));
        }
    }
    if view.skipped > 0 {
        out.push_str(&format!("skipped: {} unparseable row(s)\n", view.skipped));
    }
    out
}

fn render_explanation(ex: &physis_control::explain::Explanation) -> String {
    let mut out = format!("EXPLAIN {}  {}\n", ex.id, ex.root);
    out.push_str(&format!(
        "  queue:   {}\n",
        ex.queue_status.as_deref().unwrap_or("(no queue row)")
    ));
    if let Some(gate) = ex.gate.as_deref() {
        out.push_str(&format!("  gate:    {gate}\n"));
    }
    out.push_str(&format!(
        "  verdict: {}{}\n",
        ex.verdict,
        ex.why
            .as_deref()
            .map(|why| format!(" — {why}"))
            .unwrap_or_default()
    ));
    if !ex.results.is_empty() {
        out.push_str("  results (newest first):\n");
        for step in &ex.results {
            let source = step.citation.as_deref().unwrap_or(&step.source);
            out.push_str(&format!("    [{source}] {}\n", step.text));
        }
    }
    if !ex.findings.is_empty() {
        out.push_str("  findings:\n");
        for step in &ex.findings {
            out.push_str(&format!("    [{}] {}\n", step.source, step.text));
        }
    }
    match &ex.repair {
        Some(step) => {
            out.push_str(&format!("  repair:  {}\n", step.source));
            for line in step.text.lines() {
                out.push_str(&format!("    {line}\n"));
            }
        }
        None => out.push_str("  repair:  (none recorded)\n"),
    }
    out.push_str(&format!("  binding: {}\n", ex.binding));
    if let Some(against) = &ex.against {
        out.push_str(&format!("  against: {}\n", against.receipt));
        if let Some(note) = &against.note {
            out.push_str(&format!("    {note}\n"));
        }
        for change in &against.changes {
            out.push_str(&format!(
                "    changed: {} {} -> {}\n",
                change.field, change.before, change.after
            ));
        }
        if against.changes.is_empty() && against.note.is_none() {
            out.push_str("    unchanged: verdict, why, session and goal agree\n");
        }
    }
    out.push_str(&format!("  next:    {}\n", ex.next));
    out
}

fn render_sessions(view: &physis_control::aoe::AoeView) -> String {
    if !view.installed {
        return format!(
            "aoe: not installed\n  {}\n",
            view.error.as_deref().unwrap_or("(no reason recorded)")
        );
    }
    if let Some(error) = &view.error {
        return format!("aoe: installed, unreadable\n  {error}\n");
    }
    if view.sessions.is_empty() {
        return "aoe: 0 sessions\n".to_string();
    }
    let mut out = format!("aoe sessions ({}):\n", view.sessions.len());
    out.push_str(&format!(
        "{:<24} {:<10} {:<10} {:<10} {:<14} {}\n",
        "id", "tool", "state", "profile", "branch", "path"
    ));
    for s in &view.sessions {
        out.push_str(&format!(
            "{:<24} {:<10} {:<10} {:<10} {:<14} {}\n",
            truncate(&s.id, 24),
            truncate(&s.tool, 10),
            truncate(&s.state, 10),
            truncate(&s.profile, 10),
            truncate(s.branch.as_deref().unwrap_or("-"), 14),
            truncate(&s.path, 50),
        ));
    }
    out
}

fn env_nonempty(name: &str) -> Option<String> {
    use physis_config::env::Env;
    physis_config::env::system()
        .get(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn resolve_path_src(path: PathBuf) -> (PathBuf, &'static str) {
    if path != std::path::Path::new(".") {
        return (path, "flag");
    }
    match env_nonempty("PHYSIS_CONTROL_ROOT") {
        Some(value) => (PathBuf::from(value), "env"),
        None => (path, "default"),
    }
}

fn resolve_path(path: PathBuf) -> PathBuf {
    resolve_path_src(path).0
}

fn resolve_bin_src(bin: String) -> (String, &'static str) {
    if bin != "aoe" {
        return (bin, "flag");
    }
    match env_nonempty("PHYSIS_CONTROL_AOE_BIN") {
        Some(value) => (value, "env"),
        None => (bin, "default"),
    }
}

fn resolve_bin(bin: String) -> String {
    resolve_bin_src(bin).0
}

fn resolve_tail_src(tail: usize, default: usize) -> (usize, &'static str) {
    if tail != default {
        return (tail, "flag");
    }
    match env_nonempty("PHYSIS_CONTROL_TAIL").and_then(|value| value.parse().ok()) {
        Some(value) => (value, "env"),
        None => (tail, "default"),
    }
}

fn resolve_tail(tail: usize) -> usize {
    resolve_tail_src(tail, 12).0
}

fn truncate(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn render_status(status: &Status) -> String {
    let mut out = format!("PHYSIS / CONTROL  {}\n", status.root);
    out.push_str(&format!(
        "queue: {} total · {} running · {} todo · {} done · {} blocked · {} other\n",
        status.queue.total,
        status.queue.running,
        status.queue.todo,
        status.queue.done,
        status.queue.blocked,
        status.queue.other,
    ));
    let other = if status.verdicts.other > 0 {
        format!(" · {} other", status.verdicts.other)
    } else {
        String::new()
    };
    out.push_str(&format!(
        "gate:  {} PASS · {} FAIL · {} UNVERIFIABLE{}   (a queue `done` is not evidence)\n",
        status.verdicts.pass, status.verdicts.fail, status.verdicts.unverifiable, other,
    ));
    for failure in status.failures.iter().take(5) {
        out.push_str(&format!("  FAIL {}: {}\n", failure.card, failure.why));
    }
    out.push_str(&format!(
        "receipt: {}\n",
        status.receipt.as_deref().unwrap_or("(none)")
    ));
    if status.blockers.is_empty() {
        out.push_str("blocked: none recorded\n");
    } else {
        out.push_str(&format!("blocked: {}\n", status.blockers.join(", ")));
    }
    if status.malformed > 0 {
        out.push_str(&format!(
            "malformed: {} line(s) skipped\n",
            status.malformed
        ));
    }
    if status.events.is_empty() {
        out.push_str("events: none recorded\n");
    } else {
        out.push_str("events (oldest first):\n");
        for event in &status.events {
            let tick = event.tick.map(|t| format!("t{t} ")).unwrap_or_default();
            let why = event
                .why
                .as_deref()
                .map(|w| format!("  — {w}"))
                .unwrap_or_default();
            out.push_str(&format!("  {tick}{} {}{why}\n", event.stage, event.outcome));
        }
    }
    out
}

fn render_fleet(fleet: &Fleet, filter: Option<&str>) -> String {
    if fleet.rows.is_empty() {
        let message = match filter {
            Some(status) => format!("no rows match status `{status}`"),
            None => "no queue rows under research/loops/experiments/queue.tsv".to_string(),
        };
        return format!("PHYSIS / CONTROL  {}\n{message}\n", fleet.root);
    }
    let mut out = format!("PHYSIS / CONTROL  {}\n", fleet.root);
    out.push_str(&format!(
        "{:<40} {:<8} {:<10} {:<10} {}\n",
        "id", "kind", "status", "host", "gate"
    ));
    for row in &fleet.rows {
        out.push_str(&format!(
            "{:<40} {:<8} {:<10} {:<10} {}\n",
            truncate(&row.id, 40),
            truncate(&row.kind, 8),
            truncate(&row.status, 10),
            row.host.as_deref().unwrap_or("-"),
            truncate(&row.gate, 60),
        ));
    }
    if fleet.malformed > 0 {
        out.push_str(&format!("malformed: {} line(s) skipped\n", fleet.malformed));
    }
    out
}
