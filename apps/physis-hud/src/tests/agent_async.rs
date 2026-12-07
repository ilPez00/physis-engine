//! V16b: responsive HUD while an agent delegate runs.
//!
//! The delegate launches on a stdlib thread and the run loop
//! drains its result channel every frame. These tests exercise
//! the state machine — `Hud::drain_running_agent` — with
//! outcomes injected straight into the channel, so no real
//! adapter is ever spawned and no test waits on a 60 s bound.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::hermetic::{cleanup, test_hud};
use crate::app::{
    agent_bound_secs, AgentOutcome, Hud, RunningAgent, AGENT_BOUND_SECS, AGENT_LOG_CAP,
    REMOTE_AGENT_BOUND_SECS,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn hud() -> Hud {
    test_hud()
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn press(hud: &mut Hud, k: KeyEvent) -> bool {
    crate::event::handle_key(hud, k)
}

fn enter(hud: &mut Hud) {
    press(hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

fn esc(hud: &mut Hud) {
    press(hud, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
}

fn type_text(hud: &mut Hud, text: &str) {
    for c in text.chars() {
        press(hud, key(c));
    }
}

/// Stage a `/agent <id> <task>` in the magic box (first Enter).
fn stage_agent(hud: &mut Hud, id: &str, task: &str) {
    press(hud, key('/'));
    type_text(hud, &format!("agent {id} {task}"));
    enter(hud);
}

/// Install a running op over an injected channel — the test seam
/// for `drain_running_agent`. Never spawns a real delegate.
fn install_running(
    hud: &mut Hud,
    adapter: &str,
    revision: Option<String>,
) -> mpsc::Sender<AgentOutcome> {
    let (tx, rx) = mpsc::channel();
    hud.running_agent = Some(RunningAgent::with_channel(
        adapter,
        "test task",
        hud.root.clone(),
        revision,
        rx,
    ));
    tx
}

impl RunningAgent {
    /// Test/constructor form: a running op over an **injected**
    /// channel, so tests can deliver an outcome without spawning a
    /// real 60 s delegate. Production always goes through
    /// `Hud::spawn_agent`, which creates the channel and moves the
    /// sending half onto the thread.
    #[cfg(test)]
    pub(crate) fn with_channel(
        adapter_id: &str,
        task: &str,
        root: PathBuf,
        revision: Option<String>,
        rx: std::sync::mpsc::Receiver<AgentOutcome>,
    ) -> Self {
        let start = std::time::Instant::now();
        Self {
            adapter_id: adapter_id.to_string(),
            task: task.to_string(),
            root,
            revision,
            start,
            deadline: start + std::time::Duration::from_secs(AGENT_BOUND_SECS),
            cancelled: false,
            rx: Some(rx),
        }
    }
}

/// The world's current revision, cloned out before any
/// mutable borrow of `hud`.
fn current_revision(hud: &Hud) -> Option<String> {
    hud.rt.snap.revision.clone()
}

fn done_outcome() -> AgentOutcome {
    (
        "/opencode launched (60 s bound, 12 tok):\n  status: done\n".into(),
        Some((
            "opencode".into(),
            vec!["adapter: opencode".into(), "status: done".into()],
        )),
    )
}

/// Second Enter on a staged `/agent` spawns the delegate on a
/// thread and the key handler returns immediately: the op is in
/// state, the acknowledgement is in `magic_status`, and no
/// result has been applied yet.
///
/// `jev-review` is a KNOWN_AGENTS id whose binary is not on
/// PATH here, so the thread's `agent_launch` fails at adapter
/// resolution without spawning anything — the launch flow is
/// exercised end-to-end with no real delegate.
#[test]
fn second_enter_launches_the_delegate_async() {
    let mut hud = hud();
    stage_agent(&mut hud, "jev-review", "brief the file");
    assert!(hud.pending_agent.is_some(), "first Enter stages");
    assert!(hud.running_agent.is_none());

    let t0 = Instant::now();
    enter(&mut hud);
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "second Enter must acknowledge within 250 ms"
    );
    assert!(hud.pending_agent.is_none(), "pending consumed");
    let running = hud
        .running_agent
        .as_ref()
        .expect("a running op is in state");
    assert_eq!(running.adapter_id, "jev-review");
    assert_eq!(running.task, "brief the file");
    assert_eq!(running.root, hud.root);
    assert_eq!(running.revision, hud.rt.snap.revision);
    assert!(!running.cancelled);
    let status = hud.magic_status.clone().unwrap_or_default();
    assert!(status.contains("running"), "ack: {status}");
    assert!(status.contains("60 s bound"), "ack: {status}");
    // Clean up without waiting on the (fast-failing) thread.
    hud.cancel_running_agent();
    hud.drain_running_agent();
    assert!(hud.running_agent.is_none());
    cleanup(&hud);
}

/// A completed result whose captured root AND world revision
/// still match is applied: the delegate output lands in
/// `magic_status` and its evidence is ingested into the world.
#[test]
fn a_matching_completion_is_applied() {
    let mut hud = hud();
    let obs_before = hud.rt.snap.observations.len();
    let rev = current_revision(&hud);
    let tx = install_running(&mut hud, "opencode", rev);
    tx.send(done_outcome()).expect("inject outcome");

    let status = hud.drain_running_agent().expect("completion reports");
    assert!(status.contains("status: done"), "output carried: {status}");
    assert!(
        status.contains("delta delegate:opencode"),
        "delta receipt: {status}"
    );
    assert!(hud.running_agent.is_none(), "op cleared on completion");
    assert!(
        hud.rt.snap.observations.len() > obs_before,
        "delegate evidence was ingested into the world"
    );
    cleanup(&hud);
}

/// A result whose captured revision no longer matches the
/// HUD's world is stale: it is NOT applied — world, focus and
/// edits are untouched — and its output is retained as
/// evidence in `magic_status`.
#[test]
fn a_stale_result_is_rejected_and_retained_as_evidence() {
    let mut hud = hud();
    hud.focus
        .set(physis_kernel::EntityId("file:README.md".into()));
    let obs_before = hud.rt.snap.observations.len();
    // The world moved between launch and completion (the
    // revision the delegate ran against no longer exists).
    let tx = install_running(&mut hud, "opencode", Some("revision-at-launch".into()));
    tx.send(done_outcome()).expect("inject outcome");

    let status = hud.drain_running_agent().expect("stale rejection reports");
    assert!(
        status.contains("stale agent result discarded (world moved)"),
        "stale rejection: {status}"
    );
    assert!(
        status.contains("status: done"),
        "evidence retained: {status}"
    );
    assert_eq!(
        hud.rt.snap.observations.len(),
        obs_before,
        "world untouched"
    );
    assert_eq!(
        hud.focus.current.as_ref().map(|e| e.0.as_str()),
        Some("file:README.md"),
        "focus untouched"
    );
    assert!(hud.running_agent.is_none(), "op cleared");
    cleanup(&hud);
}

/// Esc on a running op cancels it: the status says "cancelled"
/// (distinct from "completed"), and the in-flight result is
/// discarded, not applied.
#[test]
fn cancel_discards_the_result_and_says_cancelled() {
    let mut hud = hud();
    let obs_before = hud.rt.snap.observations.len();
    let rev = current_revision(&hud);
    let tx = install_running(&mut hud, "opencode", rev);
    // The delegate finished; its result is in flight…
    tx.send(done_outcome()).expect("inject outcome");

    // …but the user hits Esc first.
    esc(&mut hud);
    let ack = hud.magic_status.clone().unwrap_or_default();
    assert!(ack.contains("cancelled"), "cancel ack: {ack}");
    assert!(!ack.contains("completed"), "cancelled ≠ completed: {ack}");

    let drained = hud
        .drain_running_agent()
        .expect("drain reports the discard");
    assert!(
        drained.contains("discarded (cancelled)"),
        "drain: {drained}"
    );
    assert!(hud.running_agent.is_none());
    assert_eq!(
        hud.rt.snap.observations.len(),
        obs_before,
        "world untouched"
    );
    cleanup(&hud);
}

/// The drain-level guard: a result buffered before the cancel
/// is discarded even though the Receiver is still open — the
/// race the key handler cannot always win.
#[test]
fn drain_discards_a_result_that_lands_after_cancel() {
    let mut hud = hud();
    let obs_before = hud.rt.snap.observations.len();
    let rev = current_revision(&hud);
    let tx = install_running(&mut hud, "opencode", rev);
    tx.send(done_outcome()).expect("inject outcome");
    hud.running_agent.as_mut().unwrap().cancelled = true;

    let drained = hud
        .drain_running_agent()
        .expect("drain reports the discard");
    assert!(
        drained.contains("discarded (cancelled)"),
        "drain: {drained}"
    );
    assert_eq!(
        hud.rt.snap.observations.len(),
        obs_before,
        "world untouched"
    );
    cleanup(&hud);
}

/// One active op: a second `/agent` launch while one runs is
/// refused, and the original op is untouched.
#[test]
fn a_second_launch_while_one_runs_is_refused() {
    let mut hud = hud();
    let rev = current_revision(&hud);
    let tx = install_running(&mut hud, "opencode", rev);
    drop(tx); // the op stays running; no outcome will arrive

    stage_agent(&mut hud, "hermes", "another task");
    assert!(hud.pending_agent.is_some());
    enter(&mut hud);
    let status = hud.magic_status.clone().unwrap_or_default();
    assert!(
        status.contains("agent already running"),
        "refusal: {status}"
    );
    let running = hud.running_agent.as_ref().expect("original op survives");
    assert_eq!(running.adapter_id, "opencode");
    assert_eq!(running.task, "test task");
    cleanup(&hud);
}

/// The magic box renders live elapsed-vs-deadline while the op
/// runs — computed per frame from the stored instants.
#[test]
fn progress_renders_elapsed_against_the_deadline() {
    // Build both HUDs before the `hud` name is shadowed.
    let mut hud2 = hud();
    let mut hud = hud();
    let rev = current_revision(&hud);
    install_running(&mut hud, "opencode", rev);
    let progress = hud.agent_progress().expect("progress while running");
    assert!(progress.contains("agent opencode running"), "{progress}");
    assert!(progress.contains("elapsed"), "{progress}");
    assert!(progress.contains("60 s bound"), "{progress}");
    assert!(progress.contains("Esc cancels"), "{progress}");
    // No op → no progress line.
    hud.running_agent = None;
    assert!(hud.agent_progress().is_none());

    // Render-level proof: the progress line lands in the magic box.
    let rev2 = current_revision(&hud2);
    install_running(&mut hud2, "opencode", rev2);
    let text = render_to_text(120, 40, &hud2);
    assert!(
        text.contains("agent opencode running"),
        "progress must render in the magic box:\n{text}"
    );
    cleanup(&hud);
    cleanup(&hud2);
}

/// Render the whole frame to text (the tests/textbox.rs pattern).
fn render_to_text(width: u16, height: u16, hud: &Hud) -> String {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut term = ratatui::Terminal::new(backend).expect("terminal");
    term.draw(|f| hud.render(f)).expect("draw");
    let buf = term.backend().buffer();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf.get(x, y).symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<String>>()
        .join("\n")
}

/// Tab 24 records the lifecycle in a bounded timeline. Preview and
/// launch are visible; the second Enter still goes through the real
/// authority checks (here `jev-review` has no binary on PATH, so no
/// delegate actually runs).
#[test]
fn agent_pane_records_preview_and_launch() {
    let mut hud = hud();
    stage_agent(&mut hud, "opencode", "review the budget");
    let log = hud.agent_log_text();
    assert!(
        log.contains("preview /agent opencode review the budget"),
        "preview missing: {log}"
    );

    let ack = hud.spawn_agent("jev-review", "safe task");
    assert!(ack.contains("running"), "ack: {ack}");
    let log = hud.agent_log_text();
    assert!(
        log.contains("launch /agent jev-review: \"safe task\""),
        "{log}"
    );
    cleanup(&hud);
}

/// The timeline drops old lines instead of growing without bound,
/// and j/k + g/G scroll it without touching world or focus.
#[test]
fn agent_pane_is_bounded_and_scrollable() {
    let mut hud = hud();
    for i in 0..AGENT_LOG_CAP + 25 {
        hud.push_agent_line(&format!("line-{i}"));
    }
    assert_eq!(hud.agent_lines.len(), AGENT_LOG_CAP);
    let log = hud.agent_log_text();
    assert!(
        log.contains(&format!("line-{}", 25)),
        "oldest kept line missing"
    );
    assert!(!log.contains("line-0\n"), "over-cap line retained");

    hud.tab = 24;
    press(&mut hud, key('g'));
    assert_eq!(hud.agent_scroll, 0);
    press(&mut hud, key('j'));
    assert_eq!(hud.agent_scroll, 1);
    press(&mut hud, key('k'));
    assert_eq!(hud.agent_scroll, 0);
    press(&mut hud, key('G'));
    assert_eq!(hud.agent_scroll, AGENT_LOG_CAP - 1);
    press(&mut hud, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(hud.agent_scroll, AGENT_LOG_CAP - 2);
    cleanup(&hud);
}

/// Cancellation and stale-rejection write their verdict into the
/// same timeline instead of only the status line.
#[test]
fn agent_pane_shows_cancel_and_stale_verdicts() {
    let mut cancel_hud = hud();
    let rev = current_revision(&cancel_hud);
    let tx = install_running(&mut cancel_hud, "opencode", rev);
    cancel_hud.cancel_running_agent();
    drop(tx);
    cancel_hud.drain_running_agent();
    let log = cancel_hud.agent_log_text();
    assert!(log.contains("cancelled /agent opencode"), "{log}");
    assert!(log.contains("result discarded (cancelled)"), "{log}");
    cleanup(&cancel_hud);

    let mut stale_hud = hud();
    let tx = install_running(&mut stale_hud, "opencode", Some("stale-rev".into()));
    tx.send(done_outcome()).expect("outcome delivered");
    let status = stale_hud
        .drain_running_agent()
        .expect("stale result reported");
    assert!(status.contains("stale"), "{status}");
    assert!(
        stale_hud
            .agent_log_text()
            .contains("stale result discarded"),
        "{}",
        stale_hud.agent_log_text()
    );
    cleanup(&stale_hud);
}

/// The real-world part: an external file change is re-observed by
/// `autorefresh`, and the resulting counts are shown in the pane.
#[test]
fn agent_pane_shows_world_delta_after_autorefresh() {
    let mut hud = hud();
    std::fs::write(hud.root.join("agent_edit.rs"), "pub fn added() {}\n")
        .expect("agent-style edit lands on disk");
    let status = hud.autorefresh().expect("fingerprint moved");
    assert!(status.contains("world auto-refreshed"), "{status}");
    let log = hud.agent_log_text();
    assert!(log.contains("world delta (autorefresh)"), "{log}");
    assert!(log.contains("obs "), "{log}");
    cleanup(&hud);
}

/// A busy remote feed must not yank the viewport off the line the
/// operator is reading; follow only while already at the newest line.
#[test]
fn agent_pane_keeps_scroll_when_new_lines_arrive() {
    let mut hud = hud();
    for i in 0..10 {
        hud.push_agent_line(&format!("line {i}"));
    }
    hud.agent_scroll = 2;
    hud.push_agent_line("new line while reading");
    assert_eq!(hud.agent_scroll, 2, "scroll must stay on the read line");
    hud.agent_scroll = hud.agent_lines.len() - 1;
    hud.push_agent_line("newest line while following");
    assert_eq!(
        hud.agent_scroll,
        hud.agent_lines.len() - 1,
        "bottom-following must still track the newest line"
    );
    cleanup(&hud);
}

/// Only the registry-declared remote adapter gets the longer bound;
/// local adapters keep the 60 s contract and its test-visible text.
#[test]
fn remote_adapter_uses_its_own_bound() {
    assert_eq!(agent_bound_secs("pansa-hermes"), REMOTE_AGENT_BOUND_SECS);
    assert_eq!(agent_bound_secs("opencode"), AGENT_BOUND_SECS);
    assert_eq!(agent_bound_secs(""), AGENT_BOUND_SECS);
}
