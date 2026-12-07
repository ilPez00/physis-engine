//! Agent delegation for the GUI: `/agent <id> <task>` — preview on first
//! Enter, launch on second Enter, per-frame drain, stale-rejection gate,
//! Esc cancel.
//!
//! Mirrors `apps/physis-hud/src/app.rs` (spawn_agent / drain_running_agent /
//! cancel_running_agent / agent_progress / agent_preview / agent_launch) so
//! the GUI and the HUD share one harness contract. Nothing here touches the
//! HUD; the GUI has its own armed-handoff store and RunningAgent state.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use physis_agent::HandoffPacket;
use physis_registry;
use physis_runtime::Runtime;

/// The delegate wall-clock bound, in seconds. Must match the `60` handed to
/// `physis_agent::launch_packet` in `agent_launch`.
pub(crate) const AGENT_BOUND_SECS: u64 = 60;

/// What the launch thread sends back: exactly `agent_launch`'s return —
/// (output text, optional (adapter id, evidence lines)).
pub(crate) type AgentOutcome = (String, Option<(String, Vec<String>)>);

/// One in-flight agent delegate. The thread owns id+task and never borrows
/// the GUI, so no lock is held across the slow work; this struct holds only
/// what the render loop needs.
pub(crate) struct RunningAgent {
    /// Resolved adapter id (named by `/agent <id>`, or the first available
    /// registered harness).
    pub(crate) adapter_id: String,
    /// The task text handed to the delegate.
    pub(crate) task: String,
    /// World root captured at launch.
    pub(crate) root: PathBuf,
    /// World revision (`rt.snap.revision`) captured at launch.
    pub(crate) revision: Option<String>,
    /// Launch instant.
    pub(crate) start: Instant,
    /// `start + AGENT_BOUND_SECS` — the delegate's own bound.
    pub(crate) deadline: Instant,
    /// Set by the cancel key. A cancelled op discards its result instead of
    /// applying it.
    pub(crate) cancelled: bool,
    /// Receiving half of the result channel; `None` once the result was
    /// consumed or the Receiver was dropped (cancel).
    pub(crate) rx: Option<mpsc::Receiver<AgentOutcome>>,
}

/// The packet bound by the most recent `agent_preview` for exactly this
/// `(id, task)`, if that handoff is still armed.
fn previewed_handoff(id: &str, task: &str) -> Option<HandoffPacket> {
    armed_handoffs().lock().ok().and_then(|list| {
        list.iter()
            .find(|(i, t, _)| i == id && t == task)
            .map(|(_, _, packet)| packet.clone())
    })
}

/// Take (consume) the armed handoff for `(id, task)`: one preview arms one
/// bound launch.
fn take_handoff(id: &str, task: &str) -> Option<HandoffPacket> {
    let mut list = armed_handoffs().lock().ok()?;
    let pos = list.iter().position(|(i, t, _)| i == id && t == task)?;
    Some(list.remove(pos).2)
}

/// Human-readable name of a card's hash binding: a digest over the canonical
/// packet bytes the launch will submit verbatim.
fn packet_digest(packet: &HandoffPacket) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    packet.to_bytes().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `/agent` handoff preview, shared by the interactive command box. Compiles
/// the task into a bounded packet (the exact context the delegate would
/// receive) and reports it — never launches. Launch is a second, explicit
/// step.
///
/// The preview also **arms** the launch: the compiled packet is bound to
/// the world it was compiled against (root, revision) and stored as the
/// exact bytes `agent_launch` will submit, so the launch can never drift
/// from the preview the operator saw.
pub(crate) fn agent_preview(rt: &Runtime, id: &str, task: &str, budget: usize) -> String {
    let cc = rt.compile_context(task, budget, None);
    let st = &cc.stats;
    let who = if id.is_empty() {
        "default adapter".to_string()
    } else {
        format!("/{id}")
    };
    let packet = HandoffPacket {
        budget,
        selected: cc
            .candidates
            .iter()
            .filter(|c| c.selected)
            .map(|c| c.id.clone())
            .collect(),
        selected_tokens: st.selected_tokens,
        candidate_tokens: st.candidate_tokens,
        strategies: st.strategies.iter().map(|s| s.to_string()).collect(),
        embedder: cc.embedder_label.to_string(),
        embedder_semantic: cc.embedder_semantic,
        root: rt.tree.display().to_string(),
        revision: rt.snap.revision.clone().unwrap_or_default(),
        session: physis_agent::HANDOFF_SESSION.into(),
        task: task.to_string(),
    };
    // Read-only reuse peek against the session's previous LAUNCHED packet —
    // previewing must never advance the lineage (only a launch does), so
    // repeated previews of one task report the same number.
    let reuse = physis_agent::session_handoff::peek_handoff_reuse(
        &rt.paths.root,
        physis_agent::HANDOFF_SESSION,
        &packet,
    )
    .map_err(|e| e.to_string());
    let reuse_line = match &reuse {
        Ok(r) if r.first_turn => {
            " · reuse: first turn in this session (not launched here before)".to_string()
        }
        Ok(r) => format!(
            " · reuse: {:.1}% ({} of {} B shared with the last launch)",
            r.reuse_ratio * 100.0,
            r.shared_bytes_with_previous,
            r.packet_bytes
        ),
        Err(e) => format!(" · reuse: unavailable ({e})"),
    };
    store_handoff(id, task, packet.clone());
    let digest = packet_digest(&packet);
    format!(
        "/agent handoff preview → {who}\ntask: \"{task}\"{reuse_line}\npacket: {} selected objects · {}/{} tok · {} omitted · strategies {} · embedder {} (semantic: {})\nbound: root {} · revision {}\ncard digest: {digest} (the exact bytes the next Enter submits)\n(Enter /agent again to launch — bounded: 60 s, output clipped)",
        st.selected_objects,
        st.selected_tokens,
        st.budget,
        st.candidate_objects.saturating_sub(st.selected_objects),
        st.strategies.join("+"),
        cc.embedder_label,
        cc.embedder_semantic,
        packet.root,
        packet.revision
    )
}

/// Launch a previewed handoff: check the card's authority and root binding,
/// then run the exact previewed bytes bounded.
///
/// The submission is the exact packet bytes the preview armed — the launch
/// re-derives nothing and re-splits nothing — and it refuses (rather than
/// runs) when the named adapter is not registered and available (denied
/// authority), when no preview armed this handoff, when the card is bound
/// to another root than the live world, or when the world (revision) moved
/// since the preview (stale approval). Refusals print their cause and leave
/// the card armed; only a successful launch consumes it. Output is clipped
/// to 8 lines so one chatty harness cannot blow the GUI frame.
pub(crate) fn agent_launch(
    live_root: &std::path::Path,
    id: &str,
    task: &str,
) -> (String, Option<(String, Vec<String>)>) {
    let who = if id.is_empty() {
        "default adapter".to_string()
    } else {
        id.to_string()
    };
    // Denied authority: only a registered adapter may be named. Checked
    // before anything is consumed, so an operator can name a registered
    // harness and launch the same armed card. (A registered adapter whose
    // binary is missing fails at spawn with the spawn error — still a
    // refusal, never an unbound run.)
    if !id.is_empty() && !physis_registry::adapter_ids().contains(&id) {
        return (
            format!(
                "/{who} refused: denied authority — adapter `{id}` is not registered (registered: {}); name a registered adapter",
                physis_registry::adapter_ids().join(", ")
            ),
            None,
        );
    }
    let Some(packet) = previewed_handoff(id, task) else {
        return (
            format!(
                "/{who} refused: no previewed packet armed for this handoff — preview it first (first Enter arms the exact bytes, bound to root/revision)"
            ),
            None,
        );
    };
    // Wrong root: the card is bound to the world the operator previewed it
    // in. Launching it against a different live world would change a tree
    // nobody looked at.
    let live_root_str = live_root.display().to_string();
    if packet.root != live_root_str {
        return (
            format!(
                "/{who} refused: wrong root — card bound to {} but the live world is {live_root_str}; re-preview in the world you want to change",
                packet.root
            ),
            None,
        );
    }
    let resolved: String = if id.is_empty() {
        match physis_registry::available_adapters()
            .into_iter()
            .find(|(_, _, avail, _)| *avail)
        {
            Some((aid, _, _, _)) => aid.to_string(),
            None => {
                return (
                    format!(
                        "no adapter binary on PATH (known: {}); install one or name it: /agent <id> <task>",
                        physis_registry::adapter_ids().join(", ")
                    ),
                    None,
                )
            }
        }
    } else {
        id.to_string()
    };
    // Stale approval is checked inside launch_packet: it re-loads the bound
    // root and refuses when the revision moved.
    match physis_agent::launch_packet(&resolved, &packet, AGENT_BOUND_SECS) {
        Ok(res) => {
            take_handoff(id, task); // one-shot approval: consume it
            let evidence = res.items.clone();
            let digest = packet_digest(&packet);
            let mut out = format!(
                "/{resolved} launched ({AGENT_BOUND_SECS} s bound, {} tok, card {digest}):\n",
                res.tokens
            );
            for line in res.items.iter().take(8) {
                let clipped: String = line.chars().take(160).collect();
                out.push_str(&format!("  {clipped}\n"));
            }
            if res.items.len() > 8 {
                out.push_str(&format!(
                    "  … ({} more lines clipped)\n",
                    res.items.len() - 8
                ));
            }
            (out, Some((resolved, evidence)))
        }
        Err(e) => (format!("/{resolved} failed to launch: {e}"), None),
    }
}

/// Armed (previewed, not yet launched) handoffs, keyed by (id, task). One
/// preview arms exactly one bound launch; launch consumes it.
fn armed_handoffs() -> &'static std::sync::Mutex<Vec<(String, String, HandoffPacket)>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String, HandoffPacket)>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn store_handoff(id: &str, task: &str, packet: HandoffPacket) {
    if let Ok(mut list) = armed_handoffs().lock() {
        list.push((id.to_string(), task.to_string(), packet));
    }
}

impl crate::app::GuiApp {
    /// Launch a previewed `/agent` delegate on a stdlib thread and return
    /// immediately (acknowledgement ≤250 ms). The thread owns the resolved
    /// adapter id and task string — `agent_launch` is a free fn over
    /// `&str`, so the thread hands it clones — and never borrows this GUI,
    /// so no runtime lock is held across the up-to-60 s delegate.
    pub(crate) fn spawn_agent(&mut self, id: &str, task: &str) -> String {
        if self.running_agent.is_some() {
            return format!(
                "agent already running ({AGENT_BOUND_SECS} s bound) — wait for it or Esc to cancel"
            );
        }
        let adapter_id = if !id.is_empty() {
            id.to_string()
        } else {
            match physis_registry::available_adapters()
                .into_iter()
                .find(|(_, _, avail, _)| *avail)
            {
                Some((aid, _, _, _)) => aid.to_string(),
                None => {
                    return format!(
                        "no adapter binary on PATH (known: {}); install one or name it: /agent <id> <task>",
                        physis_registry::adapter_ids().join(", ")
                    );
                }
            }
        };
        let thread_adapter = adapter_id.clone();
        let thread_task = task.to_string();
        let thread_root = self.path.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let outcome = agent_launch(&thread_root, &thread_adapter, &thread_task);
            // If the Receiver was dropped (cancel), this send fails and the
            // outcome is discarded — the thread then ends on its own.
            let _ = tx.send(outcome);
        });
        let start = Instant::now();
        self.running_agent = Some(RunningAgent {
            adapter_id: adapter_id.clone(),
            task: task.to_string(),
            root: self.path.clone(),
            revision: self
                .rt
                .as_ref()
                .map(|rt| rt.snap.revision.clone())
                .unwrap_or_default(),
            start,
            deadline: start + Duration::from_secs(AGENT_BOUND_SECS),
            cancelled: false,
            rx: Some(rx),
        });
        format!("/agent {adapter_id} running ({AGENT_BOUND_SECS} s bound)")
    }

    /// Cancel the running delegate (Esc while one runs). stdlib cannot kill
    /// a thread, so cancellation drops the Receiver instead: the delegate
    /// thread self-terminates at its 60 s bound, and its `send` then fails
    /// into the void. Any result still in flight is discarded, never
    /// applied. Returns the "cancelled" status, or `None` when nothing was
    /// running.
    pub(crate) fn cancel_running_agent(&mut self) -> Option<String> {
        let running = self.running_agent.as_mut()?;
        running.cancelled = true;
        running.rx = None;
        Some(format!(
            "agent cancelled: {} (thread ends at its {AGENT_BOUND_SECS} s bound; result discarded)",
            running.adapter_id
        ))
    }

    /// Drain the running delegate's channel. Called once per frame, before
    /// the draw — pure state transitions over an already-delivered outcome;
    /// no I/O, no threads here. Returns `Some(status)` when the op ended,
    /// `None` while the delegate is still running.
    pub(crate) fn drain_running_agent(&mut self) -> Option<String> {
        let mut running = self.running_agent.take()?;
        if running.cancelled {
            return Some(format!(
                "agent result discarded (cancelled): {}",
                running.adapter_id
            ));
        }
        let Some(rx) = running.rx.take() else {
            return Some(
                "agent delegate ended without a result (retry: /agent <id> <task>)".into(),
            );
        };
        match rx.try_recv() {
            // Still running: put the op back, nothing to report.
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                running.rx = Some(rx);
                self.running_agent = Some(running);
                None
            }
            // The thread panicked or ended without sending: report it; the
            // op is retryable, state is clean.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(format!(
                "agent delegate ended without a result: {} (retry: /agent <id> <task>)",
                running.adapter_id
            )),
            Ok((out, evidence)) => {
                // Stale-rejection gate: apply ONLY when the world the result
                // was computed against is still the world in focus. A stale
                // result must not replace current focus/edits — it is
                // retained as evidence in the status instead.
                let rt = match self.rt.as_ref() {
                    Some(rt) => rt,
                    None => {
                        let id = running.adapter_id.clone();
                        running.rx = Some(rx);
                        self.running_agent = Some(running);
                        return Some(format!("world not loaded; agent result for {id} discarded"));
                    }
                };
                if running.root != self.path || running.revision != rt.snap.revision {
                    return Some(format!(
                        "stale agent result discarded (world moved):\n{out}"
                    ));
                }
                let Some((resolved, evidence)) = evidence else {
                    // Delegate failure report: retryable, no state poisoned.
                    return Some(out);
                };
                match rt.ingest_delegate_result_in(&resolved, &evidence, &running.task) {
                    Ok((new_rt, delta)) => {
                        self.rt = Some(new_rt);
                        self.flash_agent = Some(running.adapter_id.clone());
                        self.observed_at = Some(Instant::now());
                        Some(format!(
                            "{out}\ndelta {}: {} changed · {} removed · +{} observations",
                            delta.delta_id,
                            delta.changed_files.len(),
                            delta.removed_files.len(),
                            delta.observations_added
                        ))
                    }
                    Err(e) => Some(format!("{out}\ndelta ingestion failed: {e}")),
                }
            }
        }
    }

    /// Live progress line for the running delegate, computed at render time
    /// from the stored instants — pure read, no per-frame mutation. Shown in
    /// the command box while the op runs.
    pub(crate) fn agent_progress(&self) -> Option<String> {
        let running = self.running_agent.as_ref()?;
        let elapsed = running.start.elapsed();
        let left = running
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        let task = mid_trunc(&running.task, 40);
        Some(format!(
            "agent {} running · \"{task}\" · {} s elapsed · {} s left of {AGENT_BOUND_SECS} s bound · Esc cancels",
            running.adapter_id,
            elapsed.as_secs(),
            left.as_secs(),
        ))
    }
}

/// Mid-truncate a string to `max` chars, keeping head and tail.
fn mid_trunc(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1) / 2;
    let chars: Vec<char> = s.chars().collect();
    let head: String = chars[..keep].iter().collect();
    let tail: String = chars[n - keep..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(root: &str) -> HandoffPacket {
        HandoffPacket {
            budget: 512,
            selected: vec!["symbol:a.rs::alpha".into()],
            selected_tokens: 128,
            candidate_tokens: 512,
            strategies: vec!["lexical".into()],
            embedder: "synthetic-ngram".into(),
            embedder_semantic: false,
            root: root.into(),
            revision: "rev-1".into(),
            session: physis_agent::HANDOFF_SESSION.into(),
            task: "do the thing".into(),
        }
    }

    #[test]
    fn a_launch_with_nothing_armed_refuses_instead_of_running() {
        let (text, evidence) = agent_launch(std::path::Path::new("/tmp"), "", "unarmed task");
        assert!(text.contains("no previewed packet armed"), "got: {text}");
        assert!(evidence.is_none(), "a refusal must not produce evidence");
    }

    #[test]
    fn a_launch_naming_an_unregistered_adapter_is_denied_authority() {
        let (text, evidence) =
            agent_launch(std::path::Path::new("/tmp"), "no-such-adapter", "any task");
        assert!(text.contains("denied authority"), "got: {text}");
        assert!(evidence.is_none(), "a refusal must not produce evidence");
    }

    #[test]
    fn one_preview_arms_exactly_one_launch() {
        let task = format!("arm-once-{}", std::process::id());
        store_handoff("", &task, packet("/tmp"));
        assert!(
            previewed_handoff("", &task).is_some(),
            "a stored preview must be armed"
        );
        assert!(
            take_handoff("", &task).is_some(),
            "the launch must consume the armed card"
        );
        assert!(
            previewed_handoff("", &task).is_none(),
            "a consumed card must not launch twice"
        );
    }

    #[test]
    fn a_refusal_leaves_the_card_armed() {
        let task = format!("refusal-keeps-{}", std::process::id());
        store_handoff("", &task, packet("/tmp"));
        // The card is bound to /tmp but the live world is /var: wrong-root
        // refusal, which must not consume the card.
        let (text, evidence) = agent_launch(std::path::Path::new("/var"), "", &task);
        assert!(text.contains("wrong root"), "got: {text}");
        assert!(evidence.is_none());
        assert!(
            previewed_handoff("", &task).is_some(),
            "a refusal must leave the card armed for a correct re-launch"
        );
        assert!(take_handoff("", &task).is_some(), "tidy up the armed card");
    }
}
