//! Hud application state, load, render, snapshot dispatch, and helper
//! functions. Moved verbatim from main.rs as part of PIM-A extraction.
//! Run loop and key dispatch live in `event.rs`; render arms in `views.rs`;
//! frame layout in `layout.rs`.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use physis_kernel::InvariantReport;
use physis_runtime::Runtime;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::focus;
use crate::interview;
use crate::lens;
use crate::textbox;
use crate::views;
use physis_notebook as notebook;

#[derive(Parser)]
#[command(name = "physis-hud", version, about = "Physis-next diagnostic HUD")]
pub struct Cli {
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
    /// Render one text frame and exit (CI/docs).
    #[arg(long)]
    pub snapshot: bool,
    /// Snapshot view (only with --snapshot).
    #[arg(long, default_value = "overview")]
    pub view: String,
    /// Print the setup gap report and exit (PH-024 style).
    #[arg(long)]
    pub setup: bool,
    /// Query tab preset.
    #[arg(long, default_value = "what depends on Observation?")]
    pub query: String,
    /// Shared object link: focus a canonical id once the world loads.
    #[arg(long, value_name = "ID")]
    pub select: Option<String>,
    /// Compact horizontal ribbon above the panes: workspace, tab, focus and
    /// lens on one line. Additive; without it the HUD is unchanged.
    #[arg(long)]
    pub workbench: bool,
}

/// Resolve a shared object link against the ids actually in the world.
/// An absent or non-canonical target yields no focus, never a guess.
pub(crate) fn resolve_link_focus(select: Option<String>, ids: &[String]) -> Option<String> {
    let id = select?;
    ids.iter().find(|candidate| **candidate == id).cloned()
}

/// Tab labels — order must stay stable (numeric keys 1-9,0 map to indices).
/// Tab 16 (Scale) is reachable via `l` lens cycling and `:module
/// physis-projection`; no numeric key changes.
pub(crate) const TABS: [&str; 26] = [
    "Overview",
    "Search",
    "Context",
    "Diff",
    "Tasks",
    "History",
    "Architecture",
    "Invariants",
    "Relations",
    "Live",
    "Ontologies",
    "Tools",
    "Help",
    "Modules",
    "Settings",
    "Notebook",
    "Scale",
    "Editor",
    "Interview",
    "Cognition",
    "Semantic",
    "Checks",
    "Loop",
    "Control",
    "Agent",
    "Animalarium",
];
pub(crate) use crate::theme::{ACCENT, MUTED as DIM};

/// Public tab count for integration harnesses (the array itself stays
/// crate-private so a caller cannot mutate tab order by indexing it).
pub fn tab_count() -> usize {
    TABS.len()
}

pub(crate) fn mid_trunc(s: &str, max: usize) -> String {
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

fn age_label(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h {}m", seconds / 3_600, (seconds % 3_600) / 60)
    } else {
        format!("{}d {}h", seconds / 86_400, (seconds % 86_400) / 3_600)
    }
}

pub struct Hud {
    pub(crate) root: PathBuf,
    pub(crate) observed_at: std::time::SystemTime,
    pub(crate) rt: Runtime,
    pub(crate) tab: usize,
    pub(crate) scroll: usize,
    pub(crate) search_query: String,
    /// The magic textbox is an *input*, not a label: `input_active` means the
    /// user is typing into it and printable keys append to `search_query`
    /// instead of being read as view shortcuts. Opened with `:` or `/` (whose
    /// only purpose is to open the box) or `` ` `` for a bare search.
    ///
    /// Without this the box rendered a hint but nothing could ever be typed
    /// into it, which left every `:verb` unreachable from the keyboard.
    pub(crate) input_active: bool,
    /// Caret position within `search_query`, in **char** indices (not bytes) so
    /// a multi-byte character can never be split by a left/right move.
    pub(crate) input_cursor: usize,
    pub(crate) search_results: Vec<physis_projection::SearchResult>,
    /// Deterministic notebook answer (Q7): ask_prompt-formatted over the
    /// packed token budget, with a degradation `note` when no provider ran.
    pub(crate) notebook_answer: Option<String>,
    pub(crate) notebook_note: Option<String>,
    pub(crate) context_query: String,
    pub(crate) context_packet: Option<physis_query::ContextPacket>,
    pub(crate) diff_from: String,
    pub(crate) diff_to: String,
    pub(crate) diff_report: Option<physis_runtime::DiffReport>,
    /// Cached formatted STAT line (avoids cloning diff_report.stat each frame).
    pub(crate) diff_stat_cache: Option<String>,
    pub(crate) task_list: Vec<String>,
    pub(crate) invariants_report: Vec<InvariantReport>,
    /// Architecture facts memoized per world revision. `Runtime::architecture()`
    /// walks the whole observation log; the Architecture tab used to call it
    /// from the draw loop, so every frame paid the full walk — measured at
    /// 17.6 ms per frame in a debug build on a populated world, over the 60fps
    /// frame the `frame_budget` gate protects. Keyed by
    /// `(observations, entities)`, both of which grow on any append or
    /// re-observe, so the cache is stale only when the log did not move.
    pub(crate) arch_cache: std::cell::RefCell<Option<(usize, usize, physis_runtime::Architecture)>>,
    /// Cached source histogram for the Overview tab (`bar`).
    /// `bar` walked the whole observation log on every frame —
    /// on a populated world (63,987 observations measured) that
    /// walk was the bulk of the pane's render and pushed it over
    /// the 60fps frame the `frame_budget` gate protects. Keyed by
    /// the log length: the log is append-only, so the histogram
    /// changes only when the count moves — the same staleness
    /// rule as `arch_cache`.
    pub(crate) bar_cache: std::cell::RefCell<Option<(usize, String)>>,
    /// Cached spine telemetry for the Live-tab footer
    /// (`live_footer`). Same per-frame full-log walk as `bar`,
    /// memoized the same way.
    pub(crate) spine_cache: std::cell::RefCell<Option<(usize, SpineTelemetry)>>,
    pub(crate) epistemic_cache: std::cell::RefCell<Option<(usize, bool)>>,
    /// Control tab: the loop projection and the AoE session view are built on
    /// first draw and on `r`, never per frame. `aoe` spawns a process, so a
    /// per-frame rebuild would launch one per redraw.
    pub(crate) control_cache:
        std::cell::RefCell<Option<(std::time::Instant, physis_control::Status)>>,
    pub(crate) aoe_cache:
        std::cell::RefCell<Option<(std::time::Instant, physis_control::aoe::AoeView)>>,
    pub(crate) aos_cache:
        std::cell::RefCell<Option<(std::time::Instant, physis_control::aos::AosView)>>,
    pub(crate) lab_cache:
        std::cell::RefCell<Option<(std::time::Instant, physis_control::lab::Lab)>>,
    /// Cached host census and latest self-improvement receipt for the global
    /// overview. Receipt metadata is rechecked on the two-second update tick.
    host_cache: std::cell::RefCell<Option<(usize, usize, HostInventory)>>,
    pub(crate) loop_receipt: Option<LoopReceiptStatus>,
    pub(crate) live_scroll: usize,
    /// S10: cursor over the graph pane rows. Rows are derived from the
    /// focused object's incident edges (deterministic order), or the graph
    /// head when nothing is focused. j/k move it; Enter focuses the selected
    /// neighbour through the one focus system.
    pub(crate) graph_sel: usize,
    /// Explicit read-only graph projection selected with `:graph <mode>`.
    /// `None` keeps the original navigable incident-edge list.
    pub(crate) graph_mode: Option<String>,
    /// Center entity for the Relations tab lens (None = raw edge table).
    /// Universal focus: one object, many lenses (lens cycles with `l`).
    pub(crate) focus: focus::FocusState,
    /// Compiled context cache (context lens). Compiled on explicit action,
    /// never in the draw loop; key = (query, budget).
    pub(crate) compiled: Option<physis_search::CompiledContext>,
    pub(crate) compiled_key: Option<(String, usize)>,
    /// N16: how many times the context lens has been compiled.
    /// Enter and `r` both count, so a test (and the status line)
    /// can prove an explicit `r` recompiled even when
    /// `compiled_key` did not move.
    pub(crate) ctx_recompiles: usize,
    /// Working context budget for the lens (seeded from config ctx_budget;
    /// +/- adjusts, Enter recompiles).
    pub(crate) ctx_budget: usize,
    /// Magic-box extras: relations edge filter (`/PRED`) + status line.
    pub(crate) edge_filter: Option<String>,
    pub(crate) magic_status: Option<String>,
    /// N3: module palette (`M`). A selection list over the module
    /// ids (`TAB_TO_MODULE`, deduplicated — see
    /// `crate::modules::palette_modules`). `j`/`k` move the
    /// cursor, Enter routes exactly like `:module <id>`, Esc
    /// closes. View state only; routing goes through
    /// `module_to_tab`, so the palette can never open a tab that
    /// does not exist.
    pub(crate) module_palette: bool,
    pub(crate) module_palette_sel: usize,
    /// Ctrl-K command palette: grouped/fuzzy/frecency over modules and verbs.
    /// Separate state from `M` so the module palette's tested ordering stays
    /// a stable contract. Disabled rows carry their refusal reason.
    pub(crate) cmd_palette: bool,
    pub(crate) cmd_palette_query: String,
    pub(crate) cmd_palette_sel: usize,
    /// id → (uses, last-use sequence); recency tie-break inside fuzzy ranks.
    pub(crate) cmd_frecency: std::collections::HashMap<String, (u32, u64)>,
    pub(crate) cmd_use_seq: u64,
    /// Shape-only Braille minimap of the focused neighbourhood in the graph
    /// pane. Off by default; `:graph minimap on|off` toggles it. Identity stays
    /// in the adjacent text list.
    pub(crate) graph_minimap: bool,
    /// Shape-only Braille constellation of operation-bearing world entities.
    /// Off by default; `:ops map on|off` toggles it. Identity stays in the
    /// exact-id list below the canvas; focus is never changed by the toggle.
    pub(crate) ops_map: bool,
    /// Ontology inspector: explicit proof or file-sort preview, computed on command not per frame.
    pub(crate) epistemic_panel: Option<String>,
    /// Two identical submissions required for a new assertion.
    pub(crate) pending_claim: Option<String>,
    /// Pending agent handoff (`/agent [id] task`): first Enter previews the
    /// compiled packet, a second identical Enter launches the delegate.
    pub(crate) pending_agent: Option<(String, String)>,
    /// V16b: the one in-flight agent delegate, if any. The slow
    /// work runs on a stdlib thread that owns its strings; this
    /// state holds only the bookkeeping (ids, root, revision,
    /// instants, result channel), so the run loop stays responsive
    /// and can drain the channel every frame.
    pub(crate) running_agent: Option<RunningAgent>,
    /// Agent activity pane (tab 24): a bounded stream of handoff
    /// preview/launch/result and world-delta lines. View state only —
    /// it never grants the agent new authority and never writes the world.
    pub(crate) agent_lines: Vec<String>,
    pub(crate) agent_scroll: usize,
    /// Settings (live edit): resolved config file, working draft, the baseline
    /// it was loaded from (dirty = draft vs baseline), selected row, pending
    /// edit buffer, and a status line.
    pub(crate) cfg_path: PathBuf,
    pub(crate) cfg_draft: physis_config::RuntimeConfig,
    pub(crate) cfg_baseline: physis_config::RuntimeConfig,
    pub(crate) cfg_sel: usize,
    pub(crate) cfg_edit: Option<String>,
    pub(crate) cfg_status: String,
    /// Notebook: persistent cells of references into the world. Loaded from
    /// `.physis-next/notebooks/default.json`; `n` pins the current focus.
    /// Interview lens (tab 18): primitive corpus + traversal cursor. Loaded
    /// once at Hud load; a missing corpus is a reported state, never a crash.
    pub(crate) interview: interview::InterviewState,
    pub(crate) nb: notebook::Notebook,
    pub(crate) nb_sel: usize,
    pub(crate) nb_pending_delete: bool,
    pub(crate) nb_status: String,
    /// Composition selection: notebook cell indices, capped at two. `space`
    /// marks and unmarks; `c` composes the marked pair. Selection is view
    /// state — it never changes the one universal focus.
    pub(crate) nb_marks: Vec<usize>,
    /// Last discovered composition between the two marked cells (tab 15, `c`).
    pub(crate) compose_report: Option<physis_runtime::ComposeReport>,
    /// Armed composition mutation (`merge` / `link`): first keypress arms,
    /// the identical second press executes. Mirrors the delete ×2 convention.
    pub(crate) compose_pending: Option<&'static str>,
    /// Full-screen module toggle (S4: graph-centred shell).
    /// When true, the module pane fills the body and the graph is hidden.
    pub(crate) fullscreen: bool,
    /// Opt-in ribbon row: one line naming workspace, tab, focus and lens.
    pub(crate) workbench: bool,
    /// S7 zoom: the current PROJECTION id (e.g. "crate:physis-search"),
    /// deliberately separate from `focus.current`, which is always a
    /// canonical entity id. Projection nodes are never written into the
    /// canonical world; this is view state only.
    pub(crate) scale_zoom: Option<String>,
    /// S7 zoom-in result: lower-scale children of the zoom projection, held
    /// so the view and the snapshot render the same list that the zoom
    /// command computed. Empty when zoomed out.
    pub(crate) scale_children: Vec<String>,
    /// Cursor over `scale_children`, moved with `j`/`k` in the Scale view.
    /// `:zoom in` refuses to pick a child on the user's behalf, so the user
    /// needs a way to make that choice; this is it.
    pub(crate) scale_sel: usize,
    /// Last zoom action's outcome, shown in the magic box.
    pub(crate) scale_status: String,
    /// S9 editor module. Buffer/cursor/dirty are UI state; canonical content
    /// stays in the filesystem and every write goes through
    /// `Runtime::write_object`.
    pub(crate) editor: physis_editor::Editor,
    /// Cognition module (N6): last `:cog` line + prev/current traces for the
    /// old/new rerun diff. View state only; canonical primitives live in
    /// `primitives.rs` (builtins + `primitives.jsonl`).
    pub(crate) cognition: crate::modules::cognition::CognitionModule,
    /// Animalarium pane: cursor over the built-in mechanism catalogue.
    pub(crate) animalarium: crate::animalarium::Animalarium,
    /// Cached language inspection; generated on command, never during rendering.
    pub(crate) language_report: Option<(usize, String)>,
    /// S13 watcher: fingerprint of the tree at the last observe/refresh.
    /// `autorefresh` compares it and re-observes only when it moved.
    pub(crate) tree_fingerprint: u64,
}

/// The delegate wall-clock bound, in seconds. Must match the
/// `60` handed to `physis_agent::delegate` in `agent_launch`.
pub(crate) const AGENT_BOUND_SECS: u64 = 60;
/// The remote agent box needs longer than a local PATH probe: its bound
/// covers the ssh hop, bounded connect, and a `hermes chat --run-budget`
/// run inside an isolated worktree. The HUD thread stays responsive.
pub(crate) const REMOTE_AGENT_BOUND_SECS: u64 = 900;

/// Per-adapter wall-clock bound. Local adapters keep the 60 s contract;
/// only the registry-declared remote adapter gets the longer bound.
pub(crate) fn agent_bound_secs(id: &str) -> u64 {
    if physis_registry::is_remote_adapter(id) {
        REMOTE_AGENT_BOUND_SECS
    } else {
        AGENT_BOUND_SECS
    }
}

/// Cap on the agent activity pane's ring buffer. Old lines are dropped
/// (never silently truncated mid-line) so a chatty delegate cannot grow
/// Hud state without bound.
pub(crate) const AGENT_LOG_CAP: usize = 500;

/// What the launch thread sends back: exactly `agent_launch`'s
/// return — (output text, optional (adapter id, evidence lines)).
pub(crate) type AgentOutcome = (String, Option<(String, Vec<String>)>);

/// V16b: one in-flight agent delegate (see `Hud::running_agent`).
///
/// The delegate itself runs on a stdlib thread that **owns** the
/// adapter id and task strings — it never borrows the `Hud`, so no
/// runtime lock is held across the slow work. This struct holds only
/// what the run loop needs: the identity of the op, the world it was
/// launched against (root + revision, for the stale-rejection gate),
/// the timing instants (render-side elapsed computation, no per-frame
/// mutation), and the receiving half of the result channel.
pub(crate) struct RunningAgent {
    /// Resolved adapter id (`/agent <id>` named it, or the first
    /// PATH-available registered harness).
    pub(crate) adapter_id: String,
    /// The task text handed to the delegate.
    pub(crate) task: String,
    /// Workspace root captured at launch.
    pub(crate) root: PathBuf,
    /// World revision (`rt.snap.revision`) captured at launch.
    pub(crate) revision: Option<String>,
    /// Launch instant.
    pub(crate) start: std::time::Instant,
    /// `start + AGENT_BOUND_SECS` — the delegate's own bound.
    pub(crate) deadline: std::time::Instant,
    /// Set by the cancel key. A cancelled op discards its result
    /// instead of applying it.
    pub(crate) cancelled: bool,
    /// Receiving half of the result channel; `None` once the
    /// result was consumed or the Receiver was dropped (cancel).
    pub(crate) rx: Option<std::sync::mpsc::Receiver<AgentOutcome>>,
}

/// Redis-spine telemetry for the Live tab footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpineTelemetry {
    pub event_seq_high: u64,
    pub observations: usize,
    pub memory_decisions: usize,
    /// Last routed executor from an `exec` observation (e.g. "mirrord"), if any.
    pub executor: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LoopReceiptStatus {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    bytes: u64,
    decision: physis_cognition::LoopDecision,
    first_failure: Option<(String, String)>,
}

#[derive(Debug, Clone, Default)]
struct HostInventory {
    machine: usize,
    boot: usize,
    service: usize,
    process: usize,
    socket: usize,
}

impl HostInventory {
    fn total(&self) -> usize {
        self.machine + self.boot + self.service + self.process + self.socket
    }
}

const LOOP_RECEIPT_MAX_BYTES: u64 = 1_048_576;

/// Read the newest bounded receipt with the loop controller's own parser.
/// The result describes that recorded run; it does not certify the current tree.
pub(crate) fn latest_loop_receipt(
    root: &std::path::Path,
    previous: Option<&LoopReceiptStatus>,
    env: &dyn physis_config::env::Env,
) -> Option<LoopReceiptStatus> {
    let results = env
        .get("PHYSIS_LOOP_RESULTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("research/loops/results"));
    latest_loop_receipt_from_dir(&results, root, previous)
}

pub(crate) fn latest_loop_receipt_from_dir(
    results: &std::path::Path,
    root: &std::path::Path,
    previous: Option<&LoopReceiptStatus>,
) -> Option<LoopReceiptStatus> {
    use std::io::Read;

    let path = physis_cognition::newest_receipt(results)?;
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    let modified = metadata.modified().ok();
    let bytes = metadata.len();
    if let Some(old) = previous {
        if metadata.file_type().is_file()
            && old.path == path
            && old.modified == modified
            && old.bytes == bytes
        {
            return Some(old.clone());
        }
    }
    let label = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .display()
        .to_string();
    let (decision, first_failure) = if !metadata.file_type().is_file() {
        (
            physis_cognition::LoopDecision::re_run(
                &label,
                "receipt is not a regular non-symlink file",
            ),
            None,
        )
    } else if bytes > LOOP_RECEIPT_MAX_BYTES {
        (
            physis_cognition::LoopDecision::re_run(
                &label,
                "receipt exceeds the HUD's 1 MiB read bound",
            ),
            None,
        )
    } else {
        let mut content = String::with_capacity(bytes as usize);
        match std::fs::File::open(&path).and_then(|file| {
            file.take(LOOP_RECEIPT_MAX_BYTES + 1)
                .read_to_string(&mut content)
        }) {
            Ok(_) if content.len() as u64 > LOOP_RECEIPT_MAX_BYTES => (
                physis_cognition::LoopDecision::re_run(
                    &label,
                    "receipt exceeds the HUD's 1 MiB read bound",
                ),
                None,
            ),
            Ok(_) => {
                let tally = physis_cognition::parse_receipt(&content);
                let decision = physis_cognition::decide(&tally, &label);
                let first_failure = decision.failing_cards.first().and_then(|card| {
                    content.lines().find_map(|line| {
                        let row = serde_json::from_str::<serde_json::Value>(line).ok()?;
                        (row["verdict"].as_str() == Some("FAIL")
                            && row["card"].as_str() == Some(card.as_str()))
                        .then(|| {
                            (
                                card.clone(),
                                row["why"]
                                    .as_str()
                                    .map(|why| mid_trunc(why, 120))
                                    .unwrap_or_else(|| "reason absent in receipt".into()),
                            )
                        })
                    })
                });
                (decision, first_failure)
            }
            Err(_) => (
                physis_cognition::LoopDecision::re_run(&label, "receipt unreadable by HUD"),
                None,
            ),
        }
    };
    Some(LoopReceiptStatus {
        path,
        modified,
        bytes,
        decision,
        first_failure,
    })
}

/// Redis-spine telemetry for the Live tab footer (events/state/memory).
/// Pure: derivable from the snapshot alone, no extra I/O per frame.
pub fn spine_telemetry(snap: &physis_query::Snapshot) -> SpineTelemetry {
    let mut max_seq = 0u64;
    let mut memory = 0usize;
    let mut executor: Option<String> = None;
    for o in &snap.observations {
        if o.seq > max_seq {
            max_seq = o.seq;
        }
        if o.source.0 == "memory" {
            memory += 1;
        }
        if o.source.0 == "exec" {
            if let Some(rest) = o.subject.strip_prefix("executor:") {
                executor = Some(rest.to_string());
            }
        }
    }
    SpineTelemetry {
        event_seq_high: max_seq,
        observations: snap.observations.len(),
        memory_decisions: memory,
        executor,
    }
}

/// Full Live-tab footer: spine telemetry + System-One cognition telemetry.
///
/// The cognition fields (`decisions`, `deterministic`, `escalated`, `lat`)
/// are appended **only** when `decisions > 0`; when there have been no
/// decisions the cognition portion is hidden entirely (not shown as zeros),
/// so the footer stays identical to the pre-cognition layout.
///
/// This is the single home for the extended footer string — `render_live`
/// in views.rs calls this rather than duplicating the format.
pub(crate) fn live_footer(hud: &Hud) -> String {
    let spine = hud.spine();
    let exec = spine.executor.as_deref().unwrap_or("—");
    let mut footer = format!(
        "events@{} obs={} memory:{} executor:{}",
        spine.event_seq_high, spine.observations, spine.memory_decisions, exec,
    );
    let cog = hud.rt.cognition_snapshot();
    if cog.decisions > 0 {
        let det_pct = (cog.deterministic_ops as f64 * 100.0) / cog.decisions as f64;
        let esc_pct = (cog.escalations as f64 * 100.0) / cog.decisions as f64;
        let compiled_pct = cog.ratio() * 100.0;
        footer.push_str(&format!(
            " · decisions {} · deterministic {:.0}% · escalated {:.0}% · compiled {:.0}% · replay hits {} · lat {:.0}ms",
            cog.decisions, det_pct, esc_pct, compiled_pct,
            cog.compiled_hits, cog.avg_latency_ms,
        ));
    }
    footer.push_str(" — redis spine telemetry");
    footer
}

/// Owns the terminal in raw mode + alternate screen, and restores both when
/// dropped.
///
/// Every exit path — clean return, `?` propagation, or a panic unwinding
/// through the loop — drops this and puts the terminal back. Restoring on the
/// happy path only (the previous shape) left the user staring at an
/// alternate screen with no echo after any error.
pub struct TerminalGuard {
    term: ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        use crossterm::terminal::{disable_raw_mode, LeaveAlternateScreen};
        use crossterm::ExecutableCommand;
        // Best-effort: if restoring fails there is nothing useful left to do,
        // and panicking in a Drop during unwind would abort the process.
        let _ = disable_raw_mode();
        let _ = self.term.backend_mut().execute(LeaveAlternateScreen);
    }
}

/// Put the terminal into raw mode on the alternate screen.
fn enter_terminal() -> Result<TerminalGuard> {
    use crossterm::terminal::{enable_raw_mode, EnterAlternateScreen};
    use crossterm::ExecutableCommand;
    use ratatui::backend::CrosstermBackend;
    use ratatui::Terminal;

    enable_raw_mode()?;
    let mut out = std::io::stdout();
    if let Err(e) = out.execute(EnterAlternateScreen) {
        // Raw mode is already on; undo it rather than leaving a raw terminal.
        let _ = crossterm::terminal::disable_raw_mode();
        return Err(e.into());
    }
    let backend = CrosstermBackend::new(out);
    let term = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            let _ = crossterm::terminal::disable_raw_mode();
            use crossterm::terminal::LeaveAlternateScreen;
            let _ = std::io::stdout().execute(LeaveAlternateScreen);
            return Err(e.into());
        }
    };
    Ok(TerminalGuard { term })
}

/// Control-tab caches refresh after this, so a pane left open does not show a
/// stale world until `r`; `r` still forces a rebuild.
const CONTROL_TTL: std::time::Duration = std::time::Duration::from_secs(15);

fn cached_view<'a, T>(
    cache: &'a std::cell::RefCell<Option<(std::time::Instant, T)>>,
    ttl: std::time::Duration,
    build: impl FnOnce() -> T,
) -> std::cell::Ref<'a, T> {
    let stale = match cache.borrow().as_ref() {
        Some((at, _)) => at.elapsed() >= ttl,
        None => true,
    };
    if stale {
        *cache.borrow_mut() = Some((std::time::Instant::now(), build()));
    }
    std::cell::Ref::map(cache.borrow(), |c| {
        &c.as_ref().expect("cache filled above").1
    })
}

impl Hud {
    /// Load and apply a shared object link. `Hud::load` keeps its signature so
    /// every existing fixture call site stays valid.
    pub fn load_with_select(
        path: &std::path::Path,
        query: String,
        select: Option<String>,
    ) -> Result<Self> {
        let mut hud = Self::load(path, query)?;
        let ids: Vec<String> = hud.rt.snap.entities.keys().cloned().collect();
        if let Some(id) = resolve_link_focus(select, &ids) {
            hud.focus.set(physis_kernel::EntityId(id));
        }
        Ok(hud)
    }

    /// Enable the compact ribbon row (opt-in `--workbench`).
    pub fn set_workbench(&mut self, on: bool) {
        self.workbench = on;
    }

    pub fn load(path: &std::path::Path, query: String) -> Result<Self> {
        let observed_at = std::time::SystemTime::now();
        let rt = physis_runtime::Runtime::load(path)?;
        // Warm the Search tab with the query's BM25 results at load (PH-024
        // bug #2: the discarded `answer` call never seeded anything).
        let search_results = if query.trim().is_empty() {
            vec![]
        } else {
            rt.bm25_search(&query, 20)
        };
        let task_list = std::fs::read_dir(path.join("worktrees"))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let cfg_path = physis_config::RuntimeConfig::path_for(path);
        let cfg_baseline = physis_config::RuntimeConfig::load(Some(&cfg_path));
        let cfg_status = if cfg_path.exists() {
            format!("loaded {}", cfg_path.display())
        } else {
            "no config file yet (defaults); s will create it".to_string()
        };
        let hud = Self {
            root: path.to_path_buf(),
            observed_at,
            rt,
            tab: 0,
            scroll: 0,
            search_query: query,
            input_active: false,
            input_cursor: 0,
            search_results,
            notebook_answer: None,
            notebook_note: None,
            context_query: String::new(),
            context_packet: None,
            diff_from: "HEAD~1".into(),
            diff_to: "HEAD".into(),
            diff_report: None,
            diff_stat_cache: None,
            task_list,
            invariants_report: collect_invariant_report(path),
            arch_cache: std::cell::RefCell::new(None),
            bar_cache: std::cell::RefCell::new(None),
            spine_cache: std::cell::RefCell::new(None),
            epistemic_cache: std::cell::RefCell::new(None),
            control_cache: std::cell::RefCell::new(None),
            aoe_cache: std::cell::RefCell::new(None),
            aos_cache: std::cell::RefCell::new(None),
            lab_cache: std::cell::RefCell::new(None),
            host_cache: std::cell::RefCell::new(None),
            loop_receipt: latest_loop_receipt(path, None, &physis_config::env::system()),
            live_scroll: 0,
            graph_sel: 0,
            graph_mode: None,
            focus: focus::FocusState::default(),
            compiled: None,
            compiled_key: None,
            ctx_recompiles: 0,
            ctx_budget: cfg_baseline.ctx_budget,
            edge_filter: None,
            magic_status: None,
            module_palette: false,
            module_palette_sel: 0,
            cmd_palette: false,
            cmd_palette_query: String::new(),
            cmd_palette_sel: 0,
            cmd_frecency: std::collections::HashMap::new(),
            cmd_use_seq: 0,
            graph_minimap: false,
            ops_map: false,
            epistemic_panel: None,
            pending_claim: None,
            pending_agent: None,
            running_agent: None,
            agent_lines: Vec::new(),
            agent_scroll: 0,
            cfg_draft: cfg_baseline.clone(),
            cfg_baseline,
            cfg_path,
            cfg_sel: 0,
            cfg_edit: None,
            cfg_status,
            interview: interview::InterviewState::load(path),
            // The last `:nb open` selection survives a restart; `default`
            // when nothing was ever selected (gap 3 retired 2026-11-17).
            nb: notebook::Notebook::load(path, &notebook::last_selection(path)),
            nb_sel: 0,
            nb_pending_delete: false,
            nb_status: "n pin focus · R refresh baseline · j/k select · Enter focus ref · x delete (×2) · a ask · space mark 2 · c compose".into(),
            nb_marks: Vec::new(),
            compose_report: None,
            compose_pending: None,
            fullscreen: false,
            workbench: false,
            scale_zoom: None,
            scale_children: Vec::new(),
            scale_sel: 0,
            scale_status: "zoom: :zoom out | :zoom in | :zoom crate | :zoom file".into(),
            editor: physis_editor::Editor::default(),
            cognition: crate::modules::cognition::CognitionModule::new(),
            animalarium: crate::animalarium::Animalarium::default(),
            language_report: None,
            tree_fingerprint: physis_runtime::Runtime::tree_fingerprint(path),
        };
        hud.spine();
        hud.host_inventory();
        Ok(hud)
    }

    fn host_inventory(&self) -> HostInventory {
        let key = (self.rt.snap.observations.len(), self.rt.snap.entities.len());
        if let Some((observations, entities, inventory)) = self.host_cache.borrow().as_ref() {
            if (*observations, *entities) == key {
                return inventory.clone();
            }
        }
        let mut inventory = HostInventory::default();
        for entity in self.rt.snap.entities.values() {
            match entity.kind.as_str() {
                "machine" => inventory.machine += 1,
                "boot" => inventory.boot += 1,
                "service" => inventory.service += 1,
                "process" => inventory.process += 1,
                "socket" => inventory.socket += 1,
                _ => {}
            }
        }
        *self.host_cache.borrow_mut() = Some((key.0, key.1, inventory.clone()));
        inventory
    }

    /// Shared global overview content for the TUI and `--snapshot --view=overview`.
    pub(crate) fn global_overview_lines(&self) -> Vec<String> {
        use chrono::Utc;

        let snap = &self.rt.snap;
        let focus = match self.focus.current.as_ref() {
            Some(id) => {
                let entity = snap.entities.get(&id.0);
                format!(
                    "OBJECT {} · {} · {}",
                    mid_trunc(&id.0, 40),
                    entity.map(|e| e.kind.as_str()).unwrap_or("unknown"),
                    if entity.is_some() {
                        "CURRENT"
                    } else {
                        "MISSING"
                    }
                )
            }
            None => "OBJECT none · search or select an object".into(),
        };
        let root = snap
            .root
            .as_deref()
            .map(|p| mid_trunc(&p.display().to_string(), 68))
            .unwrap_or_else(|| "UNVERIFIABLE (snapshot has no root)".into());
        let revision = snap
            .revision
            .as_deref()
            .map(|r| mid_trunc(r, 16))
            .unwrap_or_else(|| "UNVERIFIABLE".into());
        let dirty = match snap.worktree_dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "UNVERIFIABLE",
        };
        let last_observation = snap
            .observations
            .last()
            .map(|o| {
                let seconds = Utc::now().signed_duration_since(o.at).num_seconds();
                let age = if seconds < 0 {
                    format!("clock ahead {}s", seconds.unsigned_abs())
                } else {
                    age_label(seconds as u64)
                };
                format!("{} · {age} old", o.at.format("%Y-%m-%d %H:%M:%S UTC"))
            })
            .unwrap_or_else(|| "UNVERIFIABLE (no observations)".into());
        let host = self.host_inventory();
        let host = if host.total() == 0 {
            "UNVERIFIABLE (no host entities in snapshot)".into()
        } else {
            format!(
                "machine {} · boot {} · service {} · process {} · socket {}",
                host.machine, host.boot, host.service, host.process, host.socket
            )
        };
        let spine = self.spine();
        let cognition = self.rt.cognition_snapshot();
        let executor = spine.executor.as_deref().unwrap_or("UNVERIFIABLE");
        let agent = self
            .agent_progress()
            .unwrap_or_else(|| "none in flight".into());
        let context = match self.compiled.as_ref() {
            Some(compiled) => format!(
                "cap {} heuristic tok · selected {}/{} · assembly +{} heuristic tok",
                compiled.stats.budget,
                compiled.stats.selected_tokens,
                compiled.stats.budget,
                compiled
                    .assembled_tokens
                    .saturating_sub(compiled.stats.selected_tokens)
            ),
            None => format!(
                "cap {} heuristic tok · compile accounting UNVERIFIABLE (none this session)",
                self.ctx_budget
            ),
        };
        let mut lines = Vec::new();
        // First-run guidance: a world with nothing user-authored in it is a
        // new user's first screen. Say what to do in plain language, with
        // the exact command, before any status jargon. Trigger is the
        // absence of content entities (file/document/symbol) — an observe
        // of an empty directory still records adapters and the root dir,
        // so observation counts alone never mean "empty".
        let has_content = snap.entities.keys().any(|id| {
            let orig = snap.original_id(id);
            orig.starts_with("file:")
                || orig.starts_with("document:")
                || orig.starts_with("symbol:")
        });
        if !has_content {
            lines.push("FIRST RUN — this world has nothing from your project yet.".into());
            lines.push("TRY 1. `physis observe .` — record this project".into());
            lines.push("TRY 2. `physis host` — record this machine".into());
            lines.push("TRY 3. `physis-hud` — reopen and look again".into());
            lines.push("Everything marked UNVERIFIABLE below is simply not recorded here yet — it is never guessed.".into());
        }
        lines.push(focus);
        lines.push(format!("ROOT  {root}"));
        lines.push(format!(
            "WORLD obs {} · entities {} · rel {} · rev {} · worktree {}",
            snap.observations.len(),
            snap.entities.len(),
            snap.edges.len(),
            revision,
            dirty
        ));
        lines.push(format!("LAST OBS {last_observation}"));
        lines.push(format!("HOST  {host}"));
        lines.push(format!("AGENT {agent}"));
        lines.push(format!(
            "EXEC  executor {executor} · cognition {} decisions / {} escalated · events@{}",
            cognition.decisions, cognition.escalations, spine.event_seq_high
        ));
        lines.push(format!("CTX   {context}"));
        lines.push("MCP TOKENSAVE UNVERIFIABLE · no session usage receipt in this world".into());
        // Legend: wherever UNVERIFIABLE appears in the overview, say once,
        // in plain language, what it means. Omit when nothing is unknown.
        if lines.iter().any(|l| l.contains("UNVERIFIABLE")) {
            lines.push(
                "LEGEND UNVERIFIABLE = not recorded in this world yet — run the named command; never guessed"
                    .into(),
            );
        }
        match self.loop_receipt.as_ref() {
            Some(receipt) if receipt.decision.has_summary && receipt.decision.cards_ran > 0 => {
                let name = receipt
                    .path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown receipt");
                let age = receipt
                    .modified
                    .and_then(|m| m.elapsed().ok())
                    .map(|d| age_label(d.as_secs()))
                    .unwrap_or_else(|| "age UNVERIFIABLE".into());
                lines.push(format!(
                    "LOOP recorded {name} · {} checked · {} PASS / {} FAIL / {} UNVERIFIABLE · {age}",
                    receipt.decision.cards_ran,
                    receipt.decision.pass,
                    receipt.decision.fail,
                    receipt.decision.unverifiable
                ));
                lines.push(format!(
                    "LOOP scope {} · current source/artifact binding UNVERIFIABLE",
                    receipt.decision.scope.as_deref().unwrap_or("UNVERIFIABLE")
                ));
                lines.push(format!(
                    "LOOP advisory {} · not execution authority",
                    receipt.decision.action.as_str()
                ));
                if let Some((card, why)) = &receipt.first_failure {
                    lines.push(format!("FAIL {card}: {why}"));
                }
            }
            Some(receipt) => lines.push(format!(
                "LOOP UNVERIFIABLE · {} · receipt {} bytes",
                receipt.decision.reason, receipt.bytes
            )),
            None => lines.push("LOOP UNVERIFIABLE · no receipt in research/loops/results".into()),
        }
        lines.push(
            "DETAIL :task <id> · --view=counterexample:<receipt> · --view=agent:<task>".into(),
        );
        lines.push("NEXT   :ops index (all verbs) · :ops map on (Braille map)".into());
        lines.push("       o overview · Tab cycles tabs · :help".into());
        lines
    }

    pub fn header(&self) -> Line<'static> {
        let (focus_label, type_state) = match self.focus.current.as_ref() {
            Some(e) => {
                let ent = self.rt.snap.entities.get(&e.0);
                let kind = ent.map(|x| x.kind.as_str()).unwrap_or("unknown");
                // Non-color state words: CURRENT when the entity is live in
                // the snapshot, MISSING when focus points at something gone.
                let state = if ent.is_some() { "CURRENT" } else { "MISSING" };
                (mid_trunc(&e.0, 42), format!("{kind} · {state}"))
            }
            None => ("none".to_string(), "no focus".to_string()),
        };
        let rev = self.rt.snap.revision.as_deref().unwrap_or("uncommitted");
        Line::from(vec![
            Span::styled(
                "◈ physis-next",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(focus_label, Style::default().fg(ACCENT)),
            Span::raw("  "),
            Span::styled(type_state, Style::default().fg(DIM)),
            Span::raw("  "),
            Span::styled(format!("rev {rev}"), Style::default().fg(DIM)),
            Span::raw("  "),
            Span::styled(
                format!(
                    "obs {} · entities {} · rel {}",
                    self.rt.snap.observations.len(),
                    self.rt.snap.entities.len(),
                    self.rt.snap.edges.len(),
                ),
                Style::default().fg(DIM),
            ),
        ])
    }

    pub fn bar(&self, _area: &str) -> String {
        let key = self.rt.snap.observations.len();
        if let Some((k, s)) = self.bar_cache.borrow().as_ref() {
            if *k == key {
                return s.clone();
            }
        }
        let total = key.max(1) as f64;
        let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for o in &self.rt.snap.observations {
            *counts.entry(o.source.0.as_str()).or_default() += 1;
        }
        let s = counts
            .into_iter()
            .map(|(k, v)| {
                let n = ((v as f64 / total) * 24.0).round() as usize;
                format!("{k:8} {}{}", "█".repeat(n), "░".repeat(24 - n.min(24)))
            })
            .collect::<Vec<_>>()
            .join("\n");
        *self.bar_cache.borrow_mut() = Some((key, s.clone()));
        s
    }

    /// Memoized answer to "does the world carry any epistemic observation?".
    /// The Ontologies pane renders every frame; the answer changes only
    /// when the observation log grows (append-only), so it is cached under
    /// the log length — same staleness rule as [`Hud::bar`].
    pub(crate) fn has_epistemic(&self) -> bool {
        let key = self.rt.snap.observations.len();
        if let Some((k, v)) = self.epistemic_cache.borrow().as_ref() {
            if *k == key {
                return *v;
            }
        }
        let v = self
            .rt
            .snap
            .observations
            .iter()
            .any(|o| o.source.0 == "epistemic");
        *self.epistemic_cache.borrow_mut() = Some((key, v));
        v
    }
    pub(crate) fn spine(&self) -> SpineTelemetry {
        let key = self.rt.snap.observations.len();
        if let Some((k, t)) = self.spine_cache.borrow().as_ref() {
            if *k == key {
                return t.clone();
            }
        }
        let t = spine_telemetry(&self.rt.snap);
        *self.spine_cache.borrow_mut() = Some((key, t.clone()));
        t
    }

    /// Architecture facts, recomputed only when the world moves.
    ///
    /// The Architecture tab renders every frame; the facts behind it change
    /// only when the observation log grows, so the report is memoized under
    /// `(observations, entities)` and rebuilt on the first draw after a
    /// re-observe. The returned `Ref` keeps the borrow for the duration of the
    /// draw, so no per-frame clone of the package list.
    pub(crate) fn architecture(&self) -> std::cell::Ref<'_, physis_runtime::Architecture> {
        let key = (self.rt.snap.observations.len(), self.rt.snap.entities.len());
        {
            let mut cache = self.arch_cache.borrow_mut();
            let stale = match cache.as_ref() {
                Some((obs, ent, _)) => (*obs, *ent) != key,
                None => true,
            };
            if stale {
                *cache = Some((key.0, key.1, self.rt.architecture()));
            }
        }
        std::cell::Ref::map(self.arch_cache.borrow(), |c| {
            &c.as_ref().expect("architecture cache filled above").2
        })
    }

    /// The Control tab's loop projection, refreshed after the TTL or on `r`.
    pub(crate) fn control_status(&self) -> std::cell::Ref<'_, physis_control::Status> {
        cached_view(&self.control_cache, CONTROL_TTL, || {
            physis_control::build_status(&self.root, 12)
        })
    }

    /// The Control tab's AoE sessions, same lazy + TTL rule.
    pub(crate) fn aoe_view(&self) -> std::cell::Ref<'_, physis_control::aoe::AoeView> {
        cached_view(&self.aoe_cache, CONTROL_TTL, || {
            physis_control::aoe::read_aoe_sessions(std::path::Path::new("aoe"))
        })
    }

    /// The Control tab's AOS goals/verdicts, same lazy + TTL rule.
    pub(crate) fn aos_view(&self) -> std::cell::Ref<'_, physis_control::aos::AosView> {
        cached_view(&self.aos_cache, CONTROL_TTL, || {
            let root = physis_control::aos::default_root(&physis_config::env::system());
            physis_control::aos::read_aos(&root)
        })
    }

    /// The Control tab's Lab findings, same lazy + TTL rule.
    pub(crate) fn lab_view(&self) -> std::cell::Ref<'_, physis_control::lab::Lab> {
        cached_view(&self.lab_cache, CONTROL_TTL, || {
            physis_control::lab::read_lab(&self.root, 3)
        })
    }

    /// Render one frame: breadcrumb → graph|module → magic → status → footer.
    pub fn render(&self, f: &mut Frame) {
        let area = f.size();
        // The magic box grows while the palette is showing (S4d): the
        // palette holds up to 20 ids plus the verb list, which no
        // 3-row box can fit. The body is a Min constraint, so it
        // absorbs the squeeze and the fixed chrome keeps its rows.
        let rows = crate::layout::split(area, self.magic_height(area));

        // Row 0: Breadcrumb (scope/focus/lens/token bar).
        f.render_widget(Paragraph::new(self.header()), rows[0]);

        // Row 1: Body — graph|module when the graph earns its width;
        // otherwise the module fills the body (editor, notebook, empty world).
        let single_pane_tabs = matches!(self.tab, 0 | 15 | 17); // Overview, Notebook, Editor
        let graph_empty = self.rt.snap.edges.is_empty();
        let show_graph = !self.fullscreen
            && !single_pane_tabs
            && !graph_empty
            && !crate::layout::is_narrow(area);
        // Opt-in ribbon: one row naming workspace, tab, focus and lens. The
        // body absorbs the row, so the fixed chrome is untouched.
        let body = crate::layout::body_with_ribbon(rows[1], self.workbench);
        if body[0] != Rect::default() {
            let focus = self.focus.current.as_ref().map(|id| id.0.as_str());
            let line = views::ribbon_line(
                "Development",
                crate::app::TABS[self.tab],
                focus,
                self.focus.lens.label(),
            );
            f.render_widget(
                Paragraph::new(line).style(Style::default().fg(ACCENT)),
                body[0],
            );
        }
        let panes = crate::layout::body_split(body[1], !show_graph);
        if show_graph && panes[1] != Rect::default() {
            // LEFT (where this object came from) · CENTER (the focused object
            // under its active lens) · RIGHT (where it leads). The graph pane
            // was already the neighbourhood pane with a working `j`/`k`/Enter
            // cursor; moving it right of the focus is a Rect change, not a
            // rewrite.
            let three = crate::layout::spatial_split(body[1]);
            views::render_left(self, three[0], f);
            views::render(self.tab, self, three[1], f);
            views::render_graph(self, three[2], f);
        } else {
            // Full-screen or narrow or single-purpose tab: one pane.
            views::render(self.tab, self, panes[0], f);
        }

        // Row 2: Magic textbox.
        f.render_widget(self.magic_paragraph(), rows[2]);

        // Row 3: Status/provenance/receipt line.
        let mod_id = crate::modules::tab_to_module(self.tab).unwrap_or("?");
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " physis-next ",
                    Style::default().add_modifier(Modifier::REVERSED),
                ),
                Span::raw(format!(" tab={}:{} ", self.tab, mod_id)),
                Span::raw(format!(
                    "focus={}",
                    self.focus
                        .current
                        .as_ref()
                        .map(|e| e.0.as_str())
                        .unwrap_or("none")
                )),
            ])),
            rows[3],
        );

        // Row 4: Footer key hints.
        crate::layout::render_footer(f, rows[4]);
    }

    /// Build the magic-box widget. Borrows the status text instead of
    /// cloning it per frame, so a 200 ms repaint loop does not allocate.
    ///
    /// While the box is active it renders the typed text with a caret, because
    /// a box you cannot see what you typed into is not an input. When the
    /// palette is showing (box open, empty buffer) the suggestions render
    /// below the caret line, inside the same box.
    fn magic_paragraph(&self) -> Paragraph<'_> {
        const HINT: &str = "type :help · /filter · /agent · F fullscreen";
        let text: std::borrow::Cow<'_, str> = if self.cmd_palette {
            std::borrow::Cow::Owned(self.command_palette_line())
        } else if self.module_palette {
            std::borrow::Cow::Owned(self.module_palette_line())
        } else if let Some(palette) = self.magic_palette() {
            let mut lines = vec![self.caret_line()];
            lines.extend(palette);
            std::borrow::Cow::Owned(lines.join("\n"))
        } else if self.input_active {
            std::borrow::Cow::Owned(self.caret_line())
        } else if let Some(progress) = self.agent_progress() {
            // V16b: live elapsed-vs-deadline while a delegate
            // runs — computed per frame from the stored
            // instants, never mutated here.
            std::borrow::Cow::Owned(progress)
        } else {
            match self.magic_status.as_deref() {
                Some(s) => std::borrow::Cow::Borrowed(s),
                None => std::borrow::Cow::Borrowed(HINT),
            }
        };
        Paragraph::new(text).block(Block::default().borders(Borders::ALL).title("magic"))
    }

    /// The magic-box row height for `area`: 3 (one content row
    /// plus borders) normally, grown to fit the palette while it
    /// shows — caret row + palette rows + 2 border rows, bounded
    /// so a short terminal keeps its fixed chrome (1+6+1+1).
    pub(crate) fn magic_height(&self, area: Rect) -> u16 {
        let want = if self.cmd_palette {
            14 // header + 12 ranked rows + borders
        } else {
            match self.magic_palette() {
                Some(lines) => lines.len() as u16 + 3,
                None => 3,
            }
        };
        want.min(area.height.saturating_sub(9).max(3))
    }

    /// The typed buffer with a caret at `input_cursor` (a char index,
    /// so a multi-byte character is never split).
    fn caret_line(&self) -> String {
        let at = self.input_cursor.min(self.search_query.chars().count());
        let head: String = self.search_query.chars().take(at).collect();
        let tail: String = self.search_query.chars().skip(at).collect();
        format!("{head}▏{tail}")
    }

    /// The magic-box palette (S4d), or `None` when it is not showing.
    ///
    /// Suggestions come from the snapshot only — no model, no network:
    /// up to 20 entity ids whose id carries the last focus kind
    /// (`file:`, `symbol:`, `package:`, …), or every id in
    /// deterministic snapshot order (the entity map is a BTreeMap)
    /// when there is no focus, then the verb list. Ordering is
    /// deterministic and the whole function is total.
    pub(crate) fn magic_palette(&self) -> Option<Vec<String>> {
        if !self.palette_showing() {
            return None;
        }
        let kind = self
            .focus
            .current
            .as_ref()
            .and_then(|e| e.0.split_once(':'))
            .map(|(k, _)| k);
        let ids: Vec<&str> = self
            .rt
            .snap
            .entities
            .keys()
            .map(String::as_str)
            .filter(|id| match kind {
                // `strip_prefix` + `starts_with(':')` so a kind never
                // matches a longer kind that merely starts with it
                // (`file:` does not match `filex:`).
                Some(k) => id.strip_prefix(k).is_some_and(|rest| rest.starts_with(':')),
                None => true,
            })
            .take(20)
            .collect();
        let mut lines: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        // The verb list is the same completion data the Search tab
        // title shows for `:`, plus the agent route.
        let mut verbs = textbox::suggestions(":");
        verbs.push("/agent".to_string());
        lines.push(format!("verbs: {}", verbs.join(" ")));
        Some(lines)
    }

    /// The palette shows only for an empty buffer: no text, or just
    /// the character that opens the box. Anything typed beyond the
    /// opener is input, not a request for suggestions.
    fn palette_showing(&self) -> bool {
        self.input_active && matches!(self.search_query.trim(), "" | ":" | "/" | "`")
    }

    /// Ctrl-K palette as a group-aware, ranked list inside the magic box.
    /// Matched characters are uppercased; disabled rows keep their reason
    /// visible instead of silently disappearing.
    pub(crate) fn command_palette_line(&self) -> String {
        use crate::command_palette::{entries, highlight, rank};
        let all = entries();
        let ranked = rank(&all, &self.cmd_palette_query, &self.cmd_frecency);
        let mut lines = vec![format!(
            "command palette ›{} · groups: navigate(M) view(:) act(/) refused(:) · j/k · Enter · Esc",
            self.cmd_palette_query
        )];
        if ranked.is_empty() {
            lines.push("  no match — refine or Esc".into());
        }
        for (n, &idx) in ranked.iter().take(12).enumerate() {
            let e = &all[idx];
            let hay = format!("{} {} {}", e.prefix, e.group, e.label);
            let reason = e.disabled.map(|r| format!("  ⊘ {r}")).unwrap_or_default();
            lines.push(format!(
                "  {} {} [{}] {}{}",
                if n == self.cmd_palette_sel {
                    '›'
                } else {
                    ' '
                },
                e.group,
                n + 1,
                highlight(&self.cmd_palette_query, &hay),
                reason
            ));
        }
        lines.join("\n")
    }

    /// N3: the module palette as one line in the magic box — a
    /// window over the selection (previous · ›selected (tab n) ·
    /// next) plus the keys that drive it.
    fn module_palette_line(&self) -> String {
        let mods = crate::modules::palette_modules();
        let total = mods.len();
        if total == 0 {
            return "module palette: no modules registered".into();
        }
        let sel = self.module_palette_sel.min(total - 1);
        let id = mods[sel];
        let tab = crate::modules::module_to_tab(id).unwrap_or(0);
        let prev = sel
            .checked_sub(1)
            .and_then(|i| mods.get(i))
            .copied()
            .unwrap_or("…");
        let next = mods.get(sel + 1).copied().unwrap_or("…");
        format!(
            "module palette {}/{} · {} › {} (tab {}) · {} · j/k select · Enter route · Esc close",
            sel + 1,
            total,
            prev,
            id,
            tab,
            next,
        )
    }

    /// Open the magic box for typing, seeding it with `seed`.
    pub fn open_input(&mut self, seed: &str) {
        self.input_active = true;
        // The box and the palette are both modal over the magic
        // row; opening one closes the other.
        self.module_palette = false;
        self.cmd_palette = false;
        self.search_query = seed.to_string();
        self.input_cursor = self.search_query.chars().count();
    }

    /// Close the box. The text stays visible so the last command can be read.
    pub fn close_input(&mut self) {
        self.input_active = false;
    }

    /// Insert `ch` at the caret.
    ///
    /// The caret is a **char** index, so the byte offset is looked up rather
    /// than assumed. Counting bytes here is what would let a move land inside a
    /// multi-byte code point and panic on the next insert.
    pub fn input_insert(&mut self, ch: char) {
        let at = self.input_cursor.min(self.search_query.chars().count());
        let byte = self
            .search_query
            .char_indices()
            .nth(at)
            .map(|(b, _)| b)
            .unwrap_or(self.search_query.len());
        self.search_query.insert(byte, ch);
        self.input_cursor = at + 1;
    }

    /// Delete the character before the caret. No-op at the start.
    pub fn input_backspace(&mut self) {
        if self.input_cursor == 0 {
            return;
        }
        let at = self.input_cursor.min(self.search_query.chars().count());
        let byte = self
            .search_query
            .char_indices()
            .nth(at - 1)
            .map(|(b, _)| b)
            .unwrap_or(0);
        self.search_query.remove(byte);
        self.input_cursor = at - 1;
    }

    /// Delete the character under the caret. No-op at the end.
    pub fn input_delete(&mut self) {
        let len = self.search_query.chars().count();
        if self.input_cursor >= len {
            return;
        }
        let head: String = self.search_query.chars().take(self.input_cursor).collect();
        let tail: String = self
            .search_query
            .chars()
            .skip(self.input_cursor + 1)
            .collect();
        self.search_query = format!("{head}{tail}");
    }

    /// Move the caret left one character, clamped at the start.
    pub fn input_left(&mut self) {
        self.input_cursor = self.input_cursor.saturating_sub(1);
    }

    /// Move the caret right one character, clamped at the end.
    pub fn input_right(&mut self) {
        let len = self.search_query.chars().count();
        if self.input_cursor < len {
            self.input_cursor += 1;
        }
    }

    /// Clear the box and close it.
    pub fn input_clear(&mut self) {
        self.search_query.clear();
        self.input_cursor = 0;
        self.input_active = false;
    }

    /// S7 zoom out: canonical focus → owning-crate projection. Focus is NOT
    /// moved — the conceptual object stays the same, the abstraction level
    /// changes. Projection identity lives in `scale_zoom`, never in the world.
    pub(crate) fn zoom_out(&mut self) -> String {
        let Some(focus) = self.focus.current.as_ref().map(|e| e.0.clone()) else {
            return "zoom out: no focus (search or select an object first)".into();
        };
        match scale_projection_of(&focus) {
            Some(p) => {
                self.scale_zoom = Some(p.clone());
                self.scale_children.clear();
                self.focus.lens = crate::focus::Lens::Scale;
                self.scale_status = format!("zoom out: {focus} → {p}");
                self.scale_status.clone()
            }
            None => "zoom out: object has no owning crate (outside crates/ and apps/)".into(),
        }
    }

    /// S7 zoom in: from the zoom projection (or the focus's crate when not
    /// zoomed), list lower-scale children. Exactly one child auto-focuses;
    /// multiple children list and NEVER silently pick one.
    pub(crate) fn zoom_in(&mut self) -> String {
        let Some(p) = self.scale_zoom.clone() else {
            return self.zoom_out_and_in();
        };
        let Some(crate_dir) = p.strip_prefix("crate:") else {
            return format!("zoom in: {p} is not a crate projection");
        };
        let children = scale_children_of(&self.rt.snap, crate_dir);
        match children.len() {
            0 => "zoom in: no lower-scale children".into(),
            1 => {
                let id = children[0].clone();
                if let Some(e) = self.rt.snap.entities.get(&id) {
                    self.focus.set(e.id.clone());
                }
                self.scale_children.clear();
                self.scale_zoom = None;
                self.scale_status = format!("zoom in: single child → focused {id}");
                self.scale_status.clone()
            }
            n => {
                self.scale_children = children;
                self.scale_sel = 0;
                self.scale_status = format!(
                    "zoom in: {n} children — pick one (no silent choice); list in the Scale view"
                );
                self.scale_status.clone()
            }
        }
    }

    /// `:zoom in` with nothing zoomed: project to the crate first, then list
    /// its children. Deterministic, one step, no guessing.
    fn zoom_out_and_in(&mut self) -> String {
        let projected = self.zoom_out();
        if self.scale_zoom.is_none() {
            return projected;
        }
        self.zoom_in()
    }

    /// S7 `:zoom file`: zoom to the FILE-scale children of the current crate
    /// projection. Same one-child rule as `:zoom in`, restricted to files.
    pub(crate) fn zoom_file(&mut self) -> String {
        if self.scale_zoom.is_none() {
            let projected = self.zoom_out();
            if self.scale_zoom.is_none() {
                return projected;
            }
        }
        let p = self.scale_zoom.clone().unwrap_or_default();
        let Some(crate_dir) = p.strip_prefix("crate:") else {
            return format!("zoom file: {p} is not a crate projection");
        };
        let files: Vec<String> = scale_children_of(&self.rt.snap, crate_dir)
            .into_iter()
            .filter(|id| self.rt.snap.original_id(id).starts_with("file:"))
            .collect();
        match files.len() {
            0 => "zoom file: no files in this crate (unexpected)".into(),
            1 => {
                let id = files[0].clone();
                if let Some(e) = self.rt.snap.entities.get(&id) {
                    self.focus.set(e.id.clone());
                }
                self.scale_children.clear();
                self.scale_zoom = None;
                self.scale_status = format!("zoom file: single file → focused {id}");
                self.scale_status.clone()
            }
            n => {
                self.scale_children = files;
                self.scale_sel = 0;
                self.scale_status =
                    format!("zoom file: {n} files — pick one; list in the Scale view");
                self.scale_status.clone()
            }
        }
    }

    /// S13: re-observe when the tree moved since the last fingerprint.
    /// Returns a status line when a refresh happened, None when nothing
    /// moved. Cheap: one bounded walk, no store write unless something
    /// changed. The run loop calls this on a tick; tests call it directly.
    pub fn autorefresh(&mut self) -> Option<String> {
        self.loop_receipt = latest_loop_receipt(
            &self.root,
            self.loop_receipt.as_ref(),
            &physis_config::env::system(),
        );
        let fp = physis_runtime::Runtime::tree_fingerprint(&self.root);
        if fp == self.tree_fingerprint {
            return None;
        }
        self.tree_fingerprint = fp;
        let before = self.world_counts();
        match physis_runtime::Runtime::observe(
            &self.root,
            &physis_discover::DiscoverConfig::default(),
        ) {
            Ok((rt, found)) => {
                self.rt = rt;
                self.observed_at = std::time::SystemTime::now();
                self.push_world_delta(before, "autorefresh");
                Some(format!(
                    "world auto-refreshed: {} files · {} entities · {} relations",
                    found.files,
                    self.rt.snap.entities.len(),
                    self.rt.snap.edges.len()
                ))
            }
            Err(e) => Some(format!("auto-refresh failed: {e}")),
        }
    }

    /// V16b: launch a previewed `/agent` delegate on a stdlib
    /// thread and return immediately (acknowledgement ≤250 ms).
    ///
    /// The thread owns the resolved adapter id and the task
    /// string — `agent_launch` is a free fn over `&str`, so the
    /// thread hands it clones — and never borrows this `Hud`, so
    /// no runtime lock is held across the up-to-60 s delegate.
    /// The returned string is the acknowledgement shown in
    /// `magic_status`; the delegate's result arrives later
    /// through the channel and is applied by
    /// [`Hud::drain_running_agent`].
    pub(crate) fn spawn_agent(&mut self, id: &str, task: &str) -> String {
        if self.running_agent.is_some() {
            return "agent already running (bounded) — wait for it or Esc to cancel".to_string();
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
        let thread_root = self.rt.tree.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = agent_launch(&thread_root, &thread_adapter, &thread_task);
            // If the Receiver was dropped (cancel), this send
            // fails and the outcome is discarded — the thread
            // then ends on its own.
            let _ = tx.send(outcome);
        });
        let start = std::time::Instant::now();
        let revision = self.rt.snap.revision.clone();
        let bound = agent_bound_secs(&adapter_id);
        self.running_agent = Some(RunningAgent {
            adapter_id: adapter_id.clone(),
            task: task.to_string(),
            root: self.root.clone(),
            revision: revision.clone(),
            start,
            deadline: start + std::time::Duration::from_secs(bound),
            cancelled: false,
            rx: Some(rx),
        });
        self.push_agent_line(&format!(
            "launch /agent {adapter_id}: \"{task}\" (bound {bound}s, rev {revision:?})",
        ));
        format!("/agent {adapter_id} running ({bound} s bound)")
    }

    /// V16b: cancel the running delegate (Esc while one runs).
    ///
    /// stdlib cannot kill a thread, so cancellation drops the
    /// Receiver instead: the delegate thread self-terminates at
    /// its 60 s bound, and its `send` then fails into the void.
    /// Any result still in flight is discarded, never applied.
    /// Returns the "cancelled" status (distinct from the
    /// "completed" status `drain_running_agent` builds), or
    /// `None` when nothing was running.
    pub(crate) fn cancel_running_agent(&mut self) -> Option<String> {
        let adapter_id = {
            let running = self.running_agent.as_mut()?;
            running.cancelled = true;
            // Drop the Receiver: the thread cannot be killed, only
            // abandoned to its bound, and its result is discarded.
            running.rx = None;
            running.adapter_id.clone()
        };
        let bound = agent_bound_secs(&adapter_id);
        self.push_agent_line(&format!(
            "cancelled /agent {adapter_id} (result discarded; thread ends at its {bound}s bound)"
        ));
        Some(format!(
            "agent cancelled: {adapter_id} (thread ends at its {bound} s bound; result discarded)"
        ))
    }

    /// V16b: drain the running delegate's channel. Called once
    /// per run-loop iteration, before the draw — this is the
    /// testable state machine of the async launch (pure state
    /// transitions over an already-delivered outcome; no I/O, no
    /// threads here).
    ///
    /// Returns `Some(status)` when the op ended:
    /// - a completed result whose captured root **and** world
    ///   revision still match the HUD's current root/revision is
    ///   applied (delegate evidence ingested into the world) and
    ///   the status carries the delegate output;
    /// - a result whose root or revision no longer matches is a
    ///   **stale** result: it is NOT applied — current
    ///   focus/edits/world are untouched — and is retained as
    ///   evidence in the status;
    /// - a cancelled op discards its result and says so;
    /// - a thread that ended without a result (or a delegate
    ///   failure) is reported as retryable, without poisoning
    ///   state.
    ///
    /// Returns `None` while the delegate is still running.
    pub(crate) fn drain_running_agent(&mut self) -> Option<String> {
        let mut running = self.running_agent.take()?;
        if running.cancelled {
            let id = running.adapter_id.clone();
            self.push_agent_line(&format!("result discarded (cancelled): /agent {id}"));
            return Some(format!(
                "agent result discarded (cancelled): {}",
                running.adapter_id
            ));
        }
        let Some(rx) = running.rx.take() else {
            self.push_agent_line("delegate ended without a result (retry: /agent <id> <task>)");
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
            // The thread panicked or ended without sending:
            // report it; the op is retryable, state is clean.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.push_agent_line("delegate ended without a result (channel disconnected)");
                Some(format!(
                    "agent delegate ended without a result: {} (retry: /agent <id> <task>)",
                    running.adapter_id
                ))
            }
            Ok((out, evidence)) => {
                // Stale-rejection gate: apply ONLY when the world
                // the result was computed against is still the
                // world in focus. A stale result must not replace
                // current focus/edits — it is retained as
                // evidence in the status instead.
                if running.root != self.root || running.revision != self.rt.snap.revision {
                    self.push_agent_line(&format!("stale result discarded (world moved)\n{out}"));
                    return Some(format!(
                        "stale agent result discarded (world moved):\n{out}"
                    ));
                }
                let Some((resolved, evidence)) = evidence else {
                    // Delegate failure report: retryable, no
                    // state poisoned.
                    self.push_agent_line(&out);
                    return Some(out);
                };
                let before = self.world_counts();
                self.push_agent_line(&out);
                match self.rt.ingest_delegate_result(&resolved, &evidence) {
                    Ok((rt, delta)) => {
                        self.rt = rt;
                        self.observed_at = std::time::SystemTime::now();
                        self.push_world_delta(before, "delegate");
                        Some(format!(
                            "{out}\ndelta {}: {} changed · {} removed · +{} observations",
                            delta.delta_id,
                            delta.changed_files.len(),
                            delta.removed_files.len(),
                            delta.observations_added
                        ))
                    }
                    Err(e) => {
                        self.push_agent_line(&format!("delta ingestion failed: {e}"));
                        Some(format!("{out}\ndelta ingestion failed: {e}"))
                    }
                }
            }
        }
    }

    /// Append agent activity to the bounded timeline. Called from
    /// lifecycle methods only, never from rendering.
    pub(crate) fn push_agent_line(&mut self, text: &str) {
        // Follow the newest line only while the operator is already at the
        // bottom. A busy remote feed must not yank the viewport off the line
        // being read.
        let following = self.agent_scroll + 1 >= self.agent_lines.len();
        for line in text.lines() {
            self.agent_lines.push(line.to_string());
        }
        let mut excess = 0;
        if self.agent_lines.len() > AGENT_LOG_CAP {
            excess = self.agent_lines.len() - AGENT_LOG_CAP;
            self.agent_lines.drain(..excess);
        }
        if following {
            self.agent_scroll = self.agent_lines.len().saturating_sub(1);
        } else {
            // Dropped older lines shift every retained line up.
            self.agent_scroll = self.agent_scroll.saturating_sub(excess);
        }
    }

    /// Text rendered by both the pane and `--snapshot --view=agent-log`.
    pub(crate) fn agent_log_text(&self) -> String {
        if self.agent_lines.is_empty() {
            "agent — no activity yet; preview with /agent <id> <task> from any tab".to_string()
        } else {
            self.agent_lines.join("\n")
        }
    }

    fn world_counts(&self) -> (usize, usize, usize, Option<String>) {
        (
            self.rt.snap.observations.len(),
            self.rt.snap.entities.len(),
            self.rt.snap.edges.len(),
            self.rt.snap.revision.clone(),
        )
    }

    /// Emit a visible delta line only when the world actually moved.
    /// Reuses the loaded snapshot, so pane and CLI report the same counts.
    fn push_world_delta(&mut self, before: (usize, usize, usize, Option<String>), cause: &str) {
        let after = self.world_counts();
        if after == before {
            return;
        }
        let seq = self
            .rt
            .snap
            .observations
            .last()
            .map(|o| format!(" · newest seq #{}", o.seq))
            .unwrap_or_default();
        self.push_agent_line(&format!(
            "world delta ({cause}): obs {}→{} · entities {}→{} · relations {}→{} · rev {:?}→{:?}{seq}",
            before.0, after.0, before.1, after.1, before.2, after.2, before.3, after.3
        ));
    }

    /// V16b: live progress line for the running delegate,
    /// computed at render time from the stored instants — pure
    /// read, no per-frame mutation. Shown in the magic box
    /// while the op runs.
    pub(crate) fn agent_progress(&self) -> Option<String> {
        let running = self.running_agent.as_ref()?;
        let elapsed = running.start.elapsed();
        let left = running
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        let task = mid_trunc(&running.task, 40);
        let bound = agent_bound_secs(&running.adapter_id);
        Some(format!(
            "agent {} running · \"{task}\" · {} s elapsed · {} s left of {bound} s bound · Esc cancels",
            running.adapter_id,
            elapsed.as_secs(),
            left.as_secs(),
        ))
    }

    /// Interactive event loop.
    pub fn run(&mut self) -> Result<()> {
        use crossterm::event::{self as ct_event, Event};
        use std::time::Duration;

        // Enter the alternate screen only after raw mode is on, and restore
        // both on *every* exit path. The previous version restored on the
        // happy path only, so any `?` inside the loop (a draw error, a read
        // error) or any panic left the user in a raw-mode alternate screen
        // they had to `reset` out of. The guard restores on unwind too.
        let mut _terminal = enter_terminal()?;

        let mut last_check = std::time::Instant::now();
        loop {
            // V16b: drain the async agent channel before the
            // draw, so a completed delegate's result is on
            // screen in the next frame — and the HUD repaints
            // at full speed while the delegate runs on its
            // thread.
            if let Some(status) = self.drain_running_agent() {
                self.magic_status = Some(status);
            }
            _terminal.term.draw(|f| {
                self.render(f);
            })?;
            if last_check.elapsed() >= Duration::from_secs(2) {
                last_check = std::time::Instant::now();
                if let Some(status) = self.autorefresh() {
                    self.magic_status = Some(status);
                }
            }
            if ct_event::poll(Duration::from_millis(200))? {
                if let Event::Key(k) = ct_event::read()? {
                    if !crate::event::handle_key(self, k) {
                        break;
                    }
                }
            }
        }
        // Restoring is the guard's job; nothing to do here.
        Ok(())
    }

    /// Dispatch `--snapshot --view=<view>` after Hud is loaded.
    pub fn snapshot(&self, view: &str) -> Result<()> {
        match view {
            v if v.starts_with("language:") => {
                print!("{}", self.language_report_for(&v["language:".len()..])?);
            }
            "modules" => print!("{}", modules_snapshot()),
            "checks" => print!("{}", checks_snapshot(self)),
            "memory" => print!("{}", memory_snapshot(self)),
            "setup" => print!("{}", setup_report(&self.root)),
            "settings" => print!("{}", settings_snapshot(&self.root)),
            v if v.starts_with("graph:") => {
                print!("{}", graph_view(self, &v["graph:".len()..]));
            }
            "graph" => print!("{}", graph_snapshot(self)),
            v if v == "loop" || v.starts_with("loop:") => {
                let (id, cut) = loop_target(v);
                print!("{}", loop_report(self, id, cut));
            }
            v if v.starts_with("editor:") => {
                let id = v["editor:".len()..].to_string();
                match physis_editor::Editor::open(&self.root, &id) {
                    Ok(ed) => print!("{}", ed.report()),
                    Err(e) => println!("editor: {e}"),
                }
            }
            v if v.starts_with("scale:") => {
                let id = v["scale:".len()..].to_string();
                print!("{}", scale_report(self, &id, 20));
            }
            v if v.starts_with("entity:") => {
                let id = v["entity:".len()..].to_string();
                print!("{}", entity_lens_snapshot(self, id, 100, 30));
            }
            // `--view=object:<kind>:<key>` renders any object generically:
            // identity, in-relations, out-relations, provenance. This is how a
            // new entity type is proven renderable before a pane exists for
            // it, and it never needs a code change when the world adds one.
            v if v.starts_with("object:") => {
                let spec = v["object:".len()..].trim();
                match spec.split_once(':') {
                    Some((kind, key)) => {
                        let id = physis_kernel::EntityId::new(kind, key);
                        println!("{}", crate::object::render_text(&self.rt.snap, &id));
                    }
                    None => println!("usage: --view=object:<kind>:<key> (got `{spec}`)"),
                }
            }
            v if v.starts_with("notebook-cells:") => {
                let id = v["notebook-cells:".len()..].to_string();
                print!("{}", notebook_cells_report(self, &id));
            }
            // Store-free composition snapshot: `--view=compose:<a>|<b>`. Same
            // report the CLI prints; reads the loaded snapshot only.
            v if v.starts_with("compose:") => {
                let spec = v["compose:".len()..].to_string();
                match spec.split_once('|') {
                    Some((a, b)) => {
                        use physis_runtime::WorldView;
                        let report = self.rt.compose(
                            &physis_runtime::ComposeInput::new("a", a.trim(), vec![]),
                            &physis_runtime::ComposeInput::new("b", b.trim(), vec![]),
                        );
                        print!("{}", report.render_text());
                    }
                    None => println!("usage: --view=compose:<a>|<b>"),
                }
            }
            v if v.starts_with("notebook:") => {
                let q = v["notebook:".len()..].to_string();
                print!("{}", notebook_snapshot(self, &q, 800));
            }
            v if v.starts_with("context:") => {
                let q = v["context:".len()..].to_string();
                let cc = self.rt.compile_context(&q, self.ctx_budget, None);
                let s = &cc.stats;
                let mut out = format!(
                    "◈ physis-next — context · token economy\n\nQUERY: {}\n",
                    cc.query
                );
                out.push_str(&format!(
                    "BUDGET {} tok (hard) · selected {} / {} tok · {:.1}% used\n",
                    s.budget,
                    s.selected_tokens,
                    s.budget,
                    s.utilization * 100.0
                ));
                out.push_str(&format!(
                    "candidates {} obj / {} tok · dropped {} tok ({:.1}% removed) · strategies {}\ntruncated: {}\n\n",
                    s.candidate_objects, s.candidate_tokens, s.dropped_tokens,
                    s.reduction_pct * 100.0, s.strategies.join(" + "), s.truncated));
                out.push_str("SELECTED\n");
                for c in cc.candidates.iter().filter(|c| c.selected).take(10) {
                    out.push_str(&format!("  [{}] {} — {}\n", c.kind, c.id, reason_text(c)));
                }
                print!("{out}");
            }
            v if v.starts_with("agent:") => {
                let body = v["agent:".len()..].to_string();
                let (id, task) = match body.split_once(char::is_whitespace) {
                    Some((a, t)) if textbox::KNOWN_AGENTS.contains(&a) => {
                        (a.to_string(), t.trim().to_string())
                    }
                    _ => (String::new(), body.trim().to_string()),
                };
                print!("{}", agent_preview(&self.rt, &id, &task, self.ctx_budget));
            }
            // `--view=counterexample:<receipt.json>` renders
            // the D3 card: structural PASS beside behavioral
            // FAIL, with the failed check's stable links.
            v if v.starts_with("counterexample:") => {
                let path = v["counterexample:".len()..].trim();
                match std::fs::read_to_string(path) {
                    Ok(text) => {
                        match serde_json::from_str::<crate::counterexample::Counterexample>(&text) {
                            Ok(card) => print!("{}", card.render(100)),
                            Err(e) => println!("counterexample: invalid receipt: {e}"),
                        }
                    }
                    Err(e) => println!("counterexample: cannot read {path}: {e}"),
                }
            }
            "ontology" | "ontologies" => print!("{}", crate::views::ontology_snapshot(self)),
            "cognition" => print!("{}", crate::modules::cognition::cognition_snapshot(self)),
            "animalarium" => print!("{}", crate::animalarium::snapshot()),
            v if v.starts_with("cognition:") => {
                let line = v["cognition:".len()..].to_string();
                print!(
                    "{}",
                    crate::modules::cognition::cognition_trace_snapshot(&self.rt, &line)
                );
            }
            v if v.starts_with("primitive:") => {
                let name = v["primitive:".len()..].to_string();
                print!(
                    "{}",
                    crate::modules::cognition::primitive_snapshot(self, &name)
                );
            }
            "overview" | "" => print!("{}", snapshot_fn(self)),
            "agent-log" => print!("{}", self.agent_log_text()),
            other => {
                eprintln!("unknown snapshot view: {other}");
                std::process::exit(2);
            }
        }
        Ok(())
    }

    pub(crate) fn language_report_for(&self, spec: &str) -> Result<String> {
        use physis_runtime::language::{SourceLanguage, MAX_PROOF_STEPS};
        let spec = spec.trim();
        if spec.starts_with("language-source:")
            || spec.starts_with("proposition:")
            || spec.starts_with("proof:")
        {
            let record = self.rt.language_explain(spec)?;
            return Ok(format!(
                "SOURCE TEXT\n{}\n{}",
                record.analysis.source,
                record.render()
            ));
        }
        let (language, source) = spec.split_once(char::is_whitespace).ok_or_else(|| {
            anyhow::anyhow!("usage: :language <en|it|formal> <source> or :language <persisted-id>")
        })?;
        let language = SourceLanguage::parse(language).map_err(anyhow::Error::msg)?;
        let source = source.trim();
        let analysis = self.rt.language_inspect(source, language)?;
        let report = if analysis.complete {
            self.rt
                .language_infer(source, language, MAX_PROOF_STEPS)?
                .render()
        } else {
            analysis.render()
        };
        Ok(format!("SOURCE TEXT\n{source}\n{report}"))
    }
}

// ---- helper functions (moved from main.rs) ----

/// Human reason for a candidate's selected/dropped state (context lens rows).
pub(crate) fn reason_text(c: &physis_search::ContextCandidate) -> String {
    use physis_search::Reason;
    match &c.reason {
        Some(Reason::ExactMatch) => "exact match".into(),
        Some(Reason::Ranked { rank, fused_score }) => {
            format!("rank {rank} (fused {fused_score:.3})")
        }
        Some(Reason::Neighbor { predicate }) => format!("neighbour via {predicate}"),
        Some(Reason::DuplicateOf { of }) => format!("duplicate of {of}"),
        Some(Reason::BudgetExceeded { needed, remaining }) => {
            format!("over budget (needs {needed}, {remaining} left)")
        }
        Some(Reason::Lifted {
            transition,
            support,
        }) => format!("lifted {transition} (support {support})"),
        Some(Reason::RepresentedBy { id }) => format!("represented by {id}"),
        Some(Reason::WindowClosed { window }) => format!("outside window ({window})"),
        Some(Reason::PatternRepresented { support }) => {
            format!("compressed pattern (support {support})")
        }
        Some(Reason::CacheHit {
            deps_ok,
            similarity,
        }) => format!("cache hit (deps ok: {deps_ok}, sim {similarity:.3})"),
        Some(Reason::CacheInvalidated {
            changed,
            similarity,
        }) => format!(
            "cache invalidated (changed: {}, sim {similarity:.3})",
            changed.join(",")
        ),
        None => "?".into(),
    }
}

/// The armed handoffs: `(adapter id, task) → bound packet`, most
/// recent last. `agent_preview` arms one; `agent_launch` takes it.
/// A small bounded map (not a single slot) so a preview stays armed
/// while another task is previewed alongside it — the interactive
/// flow arms one at a time anyway (`Hud::pending_agent`), but direct
/// callers and tests preview several tasks in one process.
static PREVIEWED_HANDOFFS: std::sync::OnceLock<
    std::sync::Mutex<Vec<(String, String, physis_agent::HandoffPacket)>>,
> = std::sync::OnceLock::new();

/// Armed-handoff capacity: the last this many previews stay launchable.
const MAX_ARMED_HANDOFFS: usize = 16;

pub(crate) fn armed_handoffs(
) -> &'static std::sync::Mutex<Vec<(String, String, physis_agent::HandoffPacket)>> {
    PREVIEWED_HANDOFFS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Arm `packet` as the previewed handoff for exactly `(id, task)`.
fn store_handoff(id: &str, task: &str, packet: physis_agent::HandoffPacket) {
    if let Ok(mut list) = armed_handoffs().lock() {
        list.retain(|(i, t, _)| !(i == id && t == task));
        list.push((id.to_string(), task.to_string(), packet));
        if list.len() > MAX_ARMED_HANDOFFS {
            list.remove(0);
        }
    }
}

/// The packet bound by the most recent `agent_preview` for exactly
/// this `(id, task)`, if that handoff is still armed.
pub(crate) fn previewed_handoff(id: &str, task: &str) -> Option<physis_agent::HandoffPacket> {
    armed_handoffs().lock().ok().and_then(|list| {
        list.iter()
            .find(|(i, t, _)| i == id && t == task)
            .map(|(_, _, packet)| packet.clone())
    })
}

/// Take (consume) the armed handoff for `(id, task)`: one preview
/// arms one bound launch.
fn take_handoff(id: &str, task: &str) -> Option<physis_agent::HandoffPacket> {
    let mut list = armed_handoffs().lock().ok()?;
    let pos = list.iter().position(|(i, t, _)| i == id && t == task)?;
    Some(list.remove(pos).2)
}

/// Human-readable name of a card's hash binding: a digest over
/// the canonical packet bytes the launch will submit verbatim.
pub(crate) fn packet_digest(packet: &physis_agent::HandoffPacket) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    packet.to_bytes().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `/agent` handoff preview, shared by the interactive magic box and the
/// `--snapshot --view=agent:<task>` CI path. Compiles the task into a bounded
/// packet (the exact context the delegate would receive) and reports it —
/// never launches. Launch is a second, explicit step.
///
/// The preview also **arms** the launch: the compiled packet is bound to
/// the world it was compiled against (root, revision) and stored as the
/// exact bytes `agent_launch` will submit, so the launch can never drift
/// from the preview the operator saw.
pub(crate) fn agent_preview(
    rt: &physis_runtime::Runtime,
    id: &str,
    task: &str,
    budget: usize,
) -> String {
    let cc = rt.compile_context(task, budget, None);
    let st = &cc.stats;
    let who = if id.is_empty() {
        "default adapter".to_string()
    } else {
        format!("/{id}")
    };
    let packet = physis_agent::HandoffPacket {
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
    // Read-only reuse peek; the launch itself advances the lineage.
    let reuse_line = match physis_agent::session_handoff::peek_handoff_reuse(
        &rt.paths.root,
        physis_agent::HANDOFF_SESSION,
        &packet,
    ) {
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
        st.selected_objects, st.selected_tokens, st.budget,
        st.candidate_objects.saturating_sub(st.selected_objects),
        st.strategies.join("+"), cc.embedder_label, cc.embedder_semantic,
        packet.root, packet.revision)
}

/// Launch a previewed handoff: check the card's authority and
/// root binding, then run the exact previewed bytes bounded.
///
/// The submission is the exact packet bytes the preview armed —
/// the launch re-derives nothing and re-splits nothing — and it
/// refuses (rather than runs) when the named adapter is not
/// registered and available (denied authority), when no preview
/// armed this handoff, when the card is bound to another root
/// than the live world, or when the world (revision) moved
/// since the preview (stale approval). Refusals print their
/// cause and leave the card armed; only a successful launch
/// consumes it. Output is clipped to 8 lines so one chatty
/// harness cannot blow the HUD frame.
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
    // Denied authority: only a registered adapter may be
    // named. Checked before anything is consumed, so an
    // operator can name a registered harness and launch
    // the same armed card. (A registered adapter whose
    // binary is missing fails at spawn with the spawn
    // error — still a refusal, never an unbound run.)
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
    // Wrong root: the card is bound to the world the operator
    // previewed it in. Launching it against a different live
    // world would change a tree nobody looked at.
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
    let bound = agent_bound_secs(&resolved);
    // Stale approval is checked inside launch_packet: it re-loads
    // the bound root and refuses when the revision moved.
    match physis_agent::launch_packet(&resolved, &packet, bound) {
        Ok(res) => {
            take_handoff(id, task); // one-shot approval: consume it
            let evidence = res.items.clone();
            let digest = packet_digest(&packet);
            let mut out = format!(
                "/{resolved} launched ({bound} s bound, {} tok, card {digest}):\n",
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

/// Overview snapshot (`--snapshot --view=overview`).
pub(crate) fn snapshot_fn(h: &Hud) -> String {
    format!(
        "◈ physis-next — global HUD\n\n{}\n",
        h.global_overview_lines().join("\n")
    )
}

pub(crate) fn graph_snapshot(h: &Hud) -> String {
    let mut s = format!(
        "{}\n\nobs={} entities={} relations={}\n\nEDGES\n",
        "◈ physis-next — world graph",
        h.rt.snap.observations.len(),
        h.rt.snap.entities.len(),
        h.rt.snap.edges.len(),
    );
    for e in h.rt.snap.edges.iter().take(50) {
        s.push_str(&format!(
            "{} --{}--> {}\n",
            e.source.0,
            e.predicate.as_str(),
            e.target.0
        ));
    }
    // Adjacency view: sources with >=1 outgoing edge, capped at 30 rows.
    let mut adj: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for e in &h.rt.snap.edges {
        adj.entry(e.source.0.as_str())
            .or_default()
            .push(e.target.0.as_str());
    }
    s.push_str("\nADJACENCY (out)\n");
    for (src, tgts) in adj.iter().take(30) {
        let mut t = tgts.clone();
        t.sort();
        t.dedup();
        s.push_str(&format!("{src}: {}\n", t.join(", ")));
    }
    s
}

/// Read-only graph projections over the snapshot the HUD already loaded.
/// Every mode is deterministic and bounded: no new store, effect or network.
pub(crate) const GRAPH_MODES: &[&str] = &[
    "neighbors",
    "kinds",
    "predicates",
    "hubs",
    "crates",
    "timeline",
    "isolated",
    "all",
    "path",
    "jump",
    "minimap",
    "ops",
    "ops-index",
    "reset",
];

fn fnv1a(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Bounded, deterministic shape of the focused neighbourhood: focus at the
/// origin plus up to 12 distinct incident neighbours at hashed positions.
/// No labels are part of the shape — identity stays in the text list.
/// Same snapshot + focus = same coordinates, with no store or random state.
pub(crate) fn minimap_shape(h: &Hud) -> Vec<(f64, f64, bool)> {
    use std::collections::HashSet;
    let mut out = vec![(0.0_f64, 0.0_f64, true)]; // focus marker
    let mut seen: HashSet<String> = HashSet::new();
    for row in graph_rows(h, 12).into_iter().take(12) {
        if !seen.insert(row.other.clone()) {
            continue;
        }
        let k = fnv1a(&row.other);
        let x = ((k & 0xffff) as f64 / 65_535.0) * 1.6 - 0.8;
        let y = (((k >> 16) & 0xffff) as f64 / 65_535.0) * 1.6 - 0.8;
        out.push((x, y, row.outgoing));
    }
    out
}

/// Headless proof of the same layout the interactive Braille canvas paints.
pub(crate) fn minimap_report(h: &Hud) -> String {
    let shape = minimap_shape(h);
    let center = h
        .focus
        .current
        .as_ref()
        .map(|e| e.0.as_str())
        .unwrap_or("none — graph head");
    let mut out = format!(
        "◈ physis-next — graph view: minimap\n\nshape only · identity in the incident-edge list\ncenter: {center}\nneighbours: {}\n\n",
        shape.len().saturating_sub(1)
    );
    let (cols, rows) = (21usize, 9usize);
    let mut grid = vec![vec![' '; cols]; rows];
    for (x, y, outgoing) in &shape {
        let col = (((x + 1.0) / 2.0) * (cols - 1) as f64).round() as usize;
        let row = (((1.0 - y) / 2.0) * (rows - 1) as f64).round() as usize;
        let mark = if *x == 0.0 && *y == 0.0 {
            '+'
        } else if *outgoing {
            'o'
        } else {
            'x'
        };
        if let Some(line) = grid.get_mut(row) {
            if let Some(cell) = line.get_mut(col) {
                *cell = mark;
            }
        }
    }
    for line in grid {
        out.push_str(&format!("|{}|\n", line.iter().collect::<String>()));
    }
    out.push_str("\nlegend: + focus · o outgoing · x incoming · deterministic FNV layout\n");
    out
}

/// Kinds an operator can act on. Everything else in the world is context:
/// still plotted, but with the context mark so the shape reads as terrain.
const OPS_KINDS: &[&str] = &[
    "machine",
    "boot",
    "service",
    "process",
    "socket",
    "file",
    "repo",
    "crate",
    "task",
    "agent",
    "tool",
    "claim",
    "decision",
    "goal",
    "step",
    "program",
    "notebook",
    "observation",
];

fn is_ops_kind(kind: &str) -> bool {
    OPS_KINDS.contains(&kind)
}

/// Bounded, deterministic constellation of operation-bearing world entities.
/// Anchor at the origin, up to 12 distinct canonical ids at FNV positions.
/// Shape only: no label, no store access, no per-frame scan. The exact-id list
/// beside the canvas remains the identity surface.
pub(crate) fn ops_shape(h: &Hud) -> Vec<(f64, f64, bool)> {
    use std::collections::HashSet;
    let mut out = vec![(0.0_f64, 0.0_f64, true)]; // anchor marker
    let mut seen: HashSet<String> = HashSet::new();
    for (id, ent) in h.rt.snap.entities.iter().take(12) {
        if !seen.insert(id.clone()) {
            continue;
        }
        let k = fnv1a(id);
        let x = ((k & 0xffff) as f64 / 65_535.0) * 1.6 - 0.8;
        let y = (((k >> 16) & 0xffff) as f64 / 65_535.0) * 1.6 - 0.8;
        out.push((x, y, is_ops_kind(&ent.kind)));
    }
    out
}

/// Headless proof of the same layout the interactive Braille canvas paints.
/// Prints only the anchor id, aggregate counts and kind counts — never a
/// neighbour id — so the text stays a shape report, not a second identity list.
pub(crate) fn ops_report(h: &Hud) -> String {
    use std::collections::BTreeMap;
    let shape = ops_shape(h);
    let anchor = h
        .focus
        .current
        .as_ref()
        .map(|e| e.0.as_str())
        .or_else(|| h.rt.snap.entities.keys().next().map(String::as_str))
        .unwrap_or("none — empty world");
    let mut ops = 0usize;
    let mut context = 0usize;
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for ent in h.rt.snap.entities.values() {
        if is_ops_kind(&ent.kind) {
            ops += 1;
        } else {
            context += 1;
        }
        *kinds.entry(ent.kind.as_str()).or_insert(0) += 1;
    }
    let mut kind_parts: Vec<String> = kinds
        .iter()
        .take(12)
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    if kinds.len() > 12 {
        kind_parts.push("…".into());
    }
    let mut out = format!(
        "◈ physis-next — graph view: ops constellation\n\nshape only · identity in the exact-id list\nanchor: {anchor}\noperations: {ops} · context: {context}\nkinds: {}\n\n",
        kind_parts.join(" ")
    );
    let (cols, rows) = (21usize, 9usize);
    let mut grid = vec![vec![' '; cols]; rows];
    for (x, y, operation) in &shape {
        let col = (((x + 1.0) / 2.0) * (cols - 1) as f64).round() as usize;
        let row = (((1.0 - y) / 2.0) * (rows - 1) as f64).round() as usize;
        let mark = if *x == 0.0 && *y == 0.0 {
            '+'
        } else if *operation {
            'o'
        } else {
            'x'
        };
        if let Some(line) = grid.get_mut(row) {
            if let Some(cell) = line.get_mut(col) {
                *cell = mark;
            }
        }
    }
    for line in grid {
        out.push_str(&format!("|{}|\n", line.iter().collect::<String>()));
    }
    out.push_str("\nlegend: + anchor · o operation · x context · deterministic FNV layout\n");
    out
}

/// Generated index of every exposed CLI verb, embedded at build time from the
/// deterministic generator output. Read-only, bounded, and deliberately not a
/// source of new capabilities: `docs/HALF_WIRED.md` remains the honest gap list.
pub(crate) fn ops_index_report() -> String {
    format!(
        "◈ physis-next — graph view: ops index\n\n{}",
        include_str!("../../../docs/OPERATIONS.summary.txt")
    )
}

fn graph_cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn id_kind<'a>(id: &'a str, snap: &'a physis_query::Snapshot) -> &'a str {
    let orig = snap.original_id(id);
    orig.split_once(':').map(|p| p.0).unwrap_or(orig)
}

fn id_crate(id: &str, snap: &physis_query::Snapshot) -> String {
    let orig = snap.original_id(id);
    let path = orig.strip_prefix("file:").unwrap_or(orig);
    let mut parts = path.split('/');
    let head = parts.next().unwrap_or("");
    if head == "crates" || head == "apps" {
        format!("{}/{}", head, parts.next().unwrap_or("(root)"))
    } else {
        "(root)".to_string()
    }
}

/// Bounded, deterministic path between two exact canonical ids. Undirected
/// traversal with directed predicates, depth cap 6, no nearest-label fallback.
fn graph_path_report(h: &Hud, from: &str, to: &str) -> String {
    use std::collections::{BTreeMap, VecDeque};
    let snap = &h.rt.snap;
    let head = "◈ physis-next — graph view: path\n\n";
    if !snap.entities.contains_key(from) || !snap.entities.contains_key(to) {
        return format!(
            "{head}refused: unknown exact id\nfrom: {from}\nto:   {to}\nuse `:graph jump <id>` only with an id printed by the world\n"
        );
    }
    if from == to {
        return format!("{head}from: {from}\nto:   {to}\nhops: 0 (same object)\n");
    }
    let mut adj: BTreeMap<&str, Vec<(&str, &str, bool)>> = BTreeMap::new();
    for e in &snap.edges {
        adj.entry(e.source.0.as_str()).or_default().push((
            e.target.0.as_str(),
            e.predicate.as_str(),
            true,
        ));
        adj.entry(e.target.0.as_str()).or_default().push((
            e.source.0.as_str(),
            e.predicate.as_str(),
            false,
        ));
    }
    for neighbours in adj.values_mut() {
        neighbours.sort();
    }
    let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
    let mut prev: BTreeMap<&str, (&str, &str, bool)> = BTreeMap::new();
    let mut queue = VecDeque::from([from]);
    depth.insert(from, 0);
    let mut found = false;
    while let Some(cur) = queue.pop_front() {
        if cur == to {
            found = true;
            break;
        }
        let d = *depth.get(cur).unwrap_or(&0);
        if d >= 6 {
            continue;
        }
        if let Some(neighbours) = adj.get(cur) {
            for &(next, predicate, outgoing) in neighbours {
                if depth.contains_key(next) {
                    continue;
                }
                depth.insert(next, d + 1);
                prev.insert(next, (cur, predicate, outgoing));
                queue.push_back(next);
            }
        }
    }
    let mut out = format!("{head}from: {from}\nto:   {to}\n");
    if !found {
        out.push_str("refused: no path within 6 hops (undirected traversal)\n");
        return out;
    }
    let mut nodes = vec![to];
    let mut hops: Vec<(&str, bool)> = Vec::new();
    let mut cur = to;
    while cur != from {
        let (parent, predicate, outgoing) = *prev.get(cur).expect("BFS predecessor");
        nodes.push(parent);
        hops.push((predicate, outgoing));
        cur = parent;
    }
    nodes.reverse();
    hops.reverse();
    out.push_str(&format!("hops: {}\n\n#0 {from}\n", hops.len()));
    for (i, (predicate, outgoing)) in hops.iter().enumerate() {
        out.push_str(&format!(
            "#{} {} {} {}\n",
            i + 1,
            if *outgoing { "→" } else { "←" },
            predicate,
            nodes[i + 1]
        ));
    }
    out
}

/// `--view=graph:<mode>` and the live `:graph <mode>` pane share this text.
pub(crate) fn graph_view(h: &Hud, mode: &str) -> String {
    let raw = mode.trim();
    let mode = raw.split('|').next().unwrap_or("").to_ascii_lowercase();
    let snap = &h.rt.snap;
    match mode.as_str() {
        "all" => format!("◈ physis-next — graph view: all\n{}", graph_snapshot(h)),
        "minimap" => minimap_report(h),
        "ops" => ops_report(h),
        "ops-index" => ops_index_report(),
        "neighbors" => {
            let mut out = String::from("◈ physis-next — graph view: neighbors\n\n");
            match h.focus.current.as_ref().map(|e| e.0.as_str()) {
                None => {
                    out.push_str("no focus — select an object in the Graph tab (j/k + Enter)\n");
                }
                Some(center) => {
                    let mut rows: Vec<(bool, &str, &str)> = Vec::new();
                    for e in &snap.edges {
                        if e.source.0 == center {
                            rows.push((true, e.predicate.as_str(), e.target.0.as_str()));
                        } else if e.target.0 == center {
                            rows.push((false, e.predicate.as_str(), e.source.0.as_str()));
                        }
                    }
                    rows.sort();
                    rows.dedup();
                    out.push_str(&format!(
                        "center: {center} · incident edges: {}\n\n",
                        rows.len()
                    ));
                    for (outgoing, predicate, other) in rows.into_iter().take(60) {
                        out.push_str(&format!(
                            "{} {} {}\n",
                            if outgoing { "→" } else { "←" },
                            predicate,
                            other
                        ));
                    }
                }
            }
            out
        }
        "kinds" => {
            let mut counts: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for id in snap.entities.keys() {
                *counts.entry(id_kind(id.as_str(), snap)).or_default() += 1;
            }
            let mut out = format!(
                "◈ physis-next — graph view: kinds\n\nentities={} relations={} observations={}\n\nKIND             COUNT\n",
                snap.entities.len(),
                snap.edges.len(),
                snap.observations.len()
            );
            for (kind, n) in counts.iter().take(40) {
                out.push_str(&format!("{kind:<17} {n}\n"));
            }
            out
        }
        "predicates" => {
            let mut counts: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            let mut samples: std::collections::BTreeMap<&str, Vec<String>> =
                std::collections::BTreeMap::new();
            for e in &snap.edges {
                let p = e.predicate.as_str();
                *counts.entry(p).or_default() += 1;
                let sample = samples.entry(p).or_default();
                if sample.len() < 2 {
                    sample.push(format!("{} -> {}", e.source.0, e.target.0));
                }
            }
            let mut out = format!(
                "◈ physis-next — graph view: predicates\n\nrelations={}\n\nPREDICATE              COUNT  SAMPLE\n",
                snap.edges.len()
            );
            for (predicate, n) in counts.iter().take(30) {
                let sample = samples
                    .get(predicate)
                    .map(|v| v.join(" ; "))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "{predicate:<23} {n:<6} {}\n",
                    graph_cut(&sample, 60)
                ));
            }
            out
        }
        "hubs" => {
            let mut degree: std::collections::BTreeMap<&str, (usize, usize)> =
                std::collections::BTreeMap::new();
            for e in &snap.edges {
                degree.entry(e.source.0.as_str()).or_default().0 += 1;
                degree.entry(e.target.0.as_str()).or_default().1 += 1;
            }
            let mut rows: Vec<(usize, usize, usize, &str)> = degree
                .into_iter()
                .map(|(id, (out, incoming))| (out + incoming, out, incoming, id))
                .collect();
            rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.3.cmp(b.3)));
            let mut out =
                String::from("◈ physis-next — graph view: hubs\n\nTOTAL  OUT  IN  ENTITY\n");
            for (total, out_n, in_n, id) in rows.into_iter().take(15) {
                out.push_str(&format!(
                    "{total:<6} {out_n:<4} {in_n:<3} {}\n",
                    graph_cut(id, 78)
                ));
            }
            out
        }
        "crates" => {
            let mut files: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for id in snap.entities.keys() {
                *files.entry(id_crate(id.as_str(), snap)).or_default() += 1;
            }
            let mut pairs: std::collections::BTreeMap<(String, String), usize> =
                std::collections::BTreeMap::new();
            for e in &snap.edges {
                let a = id_crate(e.source.0.as_str(), snap);
                let b = id_crate(e.target.0.as_str(), snap);
                if a != b {
                    *pairs.entry((a, b)).or_default() += 1;
                }
            }
            let mut crates: Vec<_> = files.into_iter().collect();
            crates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut cross: Vec<_> = pairs.into_iter().collect();
            cross.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut out = String::from("◈ physis-next — graph view: crates\n\nFILES  CRATE\n");
            for (name, n) in crates.into_iter().take(15) {
                out.push_str(&format!("{n:<6} {}\n", graph_cut(&name, 60)));
            }
            out.push_str("\nCROSS-CRATE EDGES\n");
            for ((a, b), n) in cross.into_iter().take(12) {
                out.push_str(&format!(
                    "{n:<4} {} -> {}\n",
                    graph_cut(&a, 30),
                    graph_cut(&b, 30)
                ));
            }
            out
        }
        "timeline" => {
            let mut out = String::from(
                "◈ physis-next — graph view: timeline\n\nNEWEST OBSERVATIONS (seq source subject)\n",
            );
            for o in snap.observations.iter().rev().take(20) {
                out.push_str(&format!(
                    "#{} {} {}\n",
                    o.seq,
                    graph_cut(&o.source.0, 14),
                    graph_cut(&o.subject, 70)
                ));
            }
            let mut sources: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for o in &snap.observations {
                *sources.entry(o.source.0.as_str()).or_default() += 1;
            }
            out.push_str("\nSOURCES\n");
            let mut src: Vec<_> = sources.into_iter().collect();
            src.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            for (source, n) in src.into_iter().take(12) {
                out.push_str(&format!("{n:<6} {}\n", graph_cut(source, 60)));
            }
            out
        }
        "isolated" => {
            let mut linked: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            for e in &snap.edges {
                linked.insert(e.source.0.as_str());
                linked.insert(e.target.0.as_str());
            }
            let mut rows: Vec<&str> = snap
                .entities
                .keys()
                .map(|id| id.as_str())
                .filter(|id| !linked.contains(id))
                .collect();
            rows.sort();
            let mut out = format!(
                "◈ physis-next — graph view: isolated\n\nentities={} linked={} isolated={}\n\n",
                snap.entities.len(),
                linked.len(),
                rows.len()
            );
            for id in rows.into_iter().take(40) {
                out.push_str(&format!("{}\n", graph_cut(id, 100)));
            }
            out
        }
        "path" => {
            let parts: Vec<&str> = raw.split('|').collect();
            if parts.len() != 3 || parts[1].is_empty() || parts[2].is_empty() {
                "usage: --view=graph:path|<from-exact-id>|<to-exact-id>\n".into()
            } else {
                graph_path_report(h, parts[1], parts[2])
            }
        }
        "jump" => "usage: :graph jump <exact-canonical-id>\n".into(),
        "reset" => {
            "◈ physis-next — graph view: reset\nlive pane restored to navigable edges\n".into()
        }
        other => format!(
            "graph: unknown mode `{other}`\ntry: {}",
            GRAPH_MODES.join(" ")
        ),
    }
}

/// `loop`, `loop:<id>` or `loop:<id>@<seq>` — the id may itself contain `:`,
/// so only a trailing `@<u64>` is read as a bitemporal cut.
fn loop_target(arg: &str) -> (Option<&str>, Option<u64>) {
    let spec = arg.strip_prefix("loop:").unwrap_or("");
    if spec.is_empty() {
        return (None, None);
    }
    if let Some((id, seq)) = spec.rsplit_once('@') {
        if let Ok(seq) = seq.parse::<u64>() {
            return (Some(id), Some(seq));
        }
    }
    (Some(spec), None)
}

/// Bitemporal loop report for one object: effective values at a cut, the
/// observations that produced them, downstream edges, and W1 cache economics.
///
/// Shared by the pane (`views::render_loop`) and the snapshot
/// (`--snapshot --view=loop[:<seq>]`), so the two can never disagree.
pub(crate) fn loop_report(hud: &Hud, id_override: Option<&str>, cut: Option<u64>) -> String {
    use std::fmt::Write as _;
    let rt = &hud.rt;
    let id = id_override
        .map(str::to_string)
        .or_else(|| hud.focus.current.as_ref().map(|e| e.0.clone()));
    let Some(id) = id else {
        return "◈ LOOP — no focus\n\nfocus an object (:open <id> or a search result) to see its\nvalues, timeline, downstream edges and cache economics\n"
            .to_string();
    };
    let mut out = String::new();
    let _ = writeln!(out, "◈ LOOP — {id}");
    match cut {
        Some(seq) => {
            let _ = writeln!(
                out,
                "as of #{seq} (bitemporal cut; later rows do not exist)"
            );
        }
        None => {
            let _ = writeln!(
                out,
                "as of the latest observation ({} rows)",
                rt.snap.observations.len()
            );
        }
    }

    let vals = rt.effective_values(&id, cut);
    let _ = writeln!(
        out,
        "\nEFFECTIVE VALUES — {} field(s), {} correction(s)",
        vals.fields.len(),
        vals.corrections
    );
    if vals.fields.is_empty() {
        let _ = writeln!(out, "  (no typed values; missing is unknown, never zero)");
    }
    for f in vals.fields.iter().take(40) {
        let _ = writeln!(
            out,
            "  {} = {}  [#{}]{}",
            f.field,
            f.value,
            f.seq,
            if f.overridden { " corrected" } else { "" }
        );
    }

    let timeline: Vec<_> = rt
        .snap
        .observations
        .iter()
        .filter(|o| cut.is_none_or(|c| o.seq <= c))
        .filter(|o| {
            o.subject == id
                || o.subject.starts_with(&format!("{id}::"))
                || o.props.get("ref") == Some(&id)
                || o.props.get("subject") == Some(&id)
        })
        .collect();
    let _ = writeln!(out, "\nTIMELINE — {} row(s)", timeline.len());
    let start = timeline.len().saturating_sub(12);
    for o in timeline.iter().skip(start) {
        let body: String = o.body.chars().take(90).collect();
        let _ = writeln!(
            out,
            "  #{} {} {} · {}",
            o.seq,
            o.at.format("%H:%M:%S"),
            o.source.0,
            body
        );
    }
    if start > 0 {
        let _ = writeln!(out, "  … {} earlier row(s)", start);
    }

    let downstream: Vec<_> = rt
        .snap
        .edges
        .iter()
        .filter(|e| e.source.0 == id)
        .map(|e| {
            format!(
                "{} --{}--> {}",
                e.source.0,
                e.predicate.as_str(),
                e.target.0
            )
        })
        .collect();
    let _ = writeln!(out, "\nDOWNSTREAM — {} edge(s)", downstream.len());
    for row in downstream.iter().take(20) {
        let _ = writeln!(out, "  {row}");
    }

    let violations: Vec<_> = rt
        .snap
        .contradictions
        .iter()
        .filter(|v| v.source == id || v.target == id)
        .collect();
    let _ = writeln!(
        out,
        "\nVIOLATIONS — {} (schema disagreements naming this object)",
        violations.len()
    );
    for v in violations.iter().take(10) {
        let _ = writeln!(
            out,
            "  {} {} -> {} · {}  [#{}]",
            v.predicate, v.source, v.target, v.reason, v.seq
        );
    }

    let mut receipts = 0usize;
    let mut hits = 0usize;
    let mut selected = 0u64;
    let mut saved = 0u64;
    for o in &rt.snap.observations {
        if o.props
            .get("kind")
            .map(|k| k == "context-receipt")
            .unwrap_or(false)
        {
            receipts += 1;
            let mut kv = std::collections::BTreeMap::new();
            for t in o.body.split_whitespace() {
                if let Some((k, v)) = t.split_once('=') {
                    kv.insert(k, v);
                }
            }
            if kv.get("cache_hit") == Some(&"true") {
                hits += 1;
            }
            selected += kv
                .get("selected_tokens")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            saved += kv
                .get("saved_tokens")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    let rate = if receipts > 0 {
        hits as f64 / receipts as f64 * 100.0
    } else {
        0.0
    };
    let _ = writeln!(
        out,
        "\nCACHE — {receipts} receipt(s), {hits} hit(s) ({rate:.0}%), ~{selected} selected tok, ~{saved} saved tok"
    );
    let _ = writeln!(
        out,
        "  (heuristic token estimates from compile receipts, never billing)"
    );
    out
}

/// Snapshot of a focused entity lens: `--snapshot --view=entity:<id>`.
pub(crate) fn entity_lens_snapshot(hud: &Hud, id: String, w: u16, h: u16) -> String {
    let mut out = format!("◈ physis-next — entity lens ({})\n\n", w);
    let center = hud.rt.snap.entities.get(&id);
    let center = match center {
        Some(c) => c,
        None => {
            out.push_str(&format!("entity not found: {id}\n"));
            return out;
        }
    };
    let lens = lens::EntityLens::project(&hud.rt.snap, center);
    out.push_str(&lens::Lens::snapshot(&lens, w, h));
    out.push('\n');
    out
}

// ---- S10: navigable graph pane --------------------------------------------

/// One graph-pane row: the predicate, the OTHER endpoint (canonical id), and
/// which direction the edge points relative to the pane's center.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GraphRow {
    pub predicate: &'static str,
    pub other: String,
    pub outgoing: bool,
    pub label: String,
}

/// Deterministic rows for the graph pane. With a focus: the incident edges of
/// the focused object, sorted by (predicate, other id). Without: the first
/// `head` edges of the world, so the pane still shows the graph and Enter can
/// start navigation from anywhere. Same snapshot + same focus = same rows.
pub(crate) fn graph_rows(hud: &Hud, head: usize) -> Vec<GraphRow> {
    let snap = &hud.rt.snap;
    let filter = hud.edge_filter.as_deref();
    // A filter set via `/…` or the textbox. It used to be stored and shown in
    // the title but never applied, so the affordance filtered nothing. Applied
    // here — the single place both the graph pane and the `j`/`k`/Enter cursor
    // read from, so a filtered row and a selected row can never disagree.
    let matches = |e: &physis_kernel::Relation| match filter {
        None => true,
        Some(f) => edge_matches(f, e),
    };
    let mut rows: Vec<GraphRow> = Vec::new();
    match hud.focus.current.as_ref().map(|e| e.0.as_str()) {
        Some(center) => {
            for e in &snap.edges {
                if !matches(e) {
                    continue;
                }
                let (other, outgoing) = if e.source.0 == center {
                    (e.target.0.clone(), true)
                } else if e.target.0 == center {
                    (e.source.0.clone(), false)
                } else {
                    continue;
                };
                let label = snap
                    .entities
                    .get(&other)
                    .map(|x| x.label.clone())
                    .unwrap_or_else(|| other.clone());
                rows.push(GraphRow {
                    predicate: e.predicate.as_str(),
                    other,
                    outgoing,
                    label,
                });
            }
            rows.sort_by(|a, b| (a.predicate, &a.other).cmp(&(b.predicate, &b.other)));
            rows.dedup_by(|a, b| a.predicate == b.predicate && a.other == b.other);
        }
        None => {
            for e in snap.edges.iter().filter(|e| matches(e)).take(head) {
                let label = snap
                    .entities
                    .get(&e.target.0)
                    .map(|x| x.label.clone())
                    .unwrap_or_else(|| e.target.0.clone());
                rows.push(GraphRow {
                    predicate: e.predicate.as_str(),
                    other: e.target.0.clone(),
                    outgoing: true,
                    label,
                });
            }
        }
    }
    rows
}

/// Does a predicate filter string select this predicate?
///
/// Predicates are SCREAMING_SNAKE (`DEPENDS_ON`). Accept the bare verb in any
/// case, and also a directional form (`--DEPENDS_ON-->`, `-->DEPENDS_ON`) so
/// a filter copied out of a rendered edge still works.
pub(crate) fn predicate_matches(filter: &str, predicate: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_matches(|c: char| c == '-' || c == '>' || c == '<' || c.is_whitespace())
            .to_ascii_uppercase()
    };
    norm(filter) == norm(predicate)
}

/// Does a filter string select this relation?
///
/// Whitespace-separated tokens, all of which must hold (AND). Three kinds:
/// the relation verb (`DEPENDS_ON`, or the directional forms `predicate_matches`
/// accepts), `lang:<ext>`, and `crate:<name>`. The last two match when *either*
/// endpoint qualifies. The world is no longer Rust-only, and the verb axis
/// cannot tell a Rust `CALLS` edge from a TypeScript one.
///
/// Neither axis needs a schema change: ids already carry the path
/// (`file:src/app.ts`, `symbol:src/app.ts::run`) and `owner_crate` already
/// resolves one to its crate. A crate id carries no extension, so it matches
/// no language rather than matching all of them. `crate:` is not restricted to
/// this workspace's layout — see `crate_matches`, which falls back to the
/// top-level path directory, so a TypeScript repo groups by `lib/` or `src/`.
///
/// An empty filter means no filter, which is what `/` with no argument sends —
/// the pane has always told the user that clears it.
pub(crate) fn edge_matches(filter: &str, e: &physis_kernel::Relation) -> bool {
    let mut tokens = filter.split_whitespace().peekable();
    if tokens.peek().is_none() {
        return true;
    }
    tokens.all(|t| {
        if let Some(lang) = t.strip_prefix("lang:") {
            lang_matches(lang, &e.source.0) || lang_matches(lang, &e.target.0)
        } else if let Some(dir) = t.strip_prefix("crate:") {
            crate_matches(dir, &e.source.0) || crate_matches(dir, &e.target.0)
        } else {
            predicate_matches(t, e.predicate.as_str())
        }
    })
}

/// Is this entity id owned by the named crate? Accepts `physis-query` as well
/// as `crates/physis-query`, since the full path is what ids carry and the
/// bare name is what a person types.
///
/// Two ways an id can belong to a group, and both are tried, because a
/// repository only has one of them: `owner_crate` knows this workspace's
/// `crates/` and `apps/` layout and resolves one file to one crate, while a
/// TypeScript or Python repo has no such directories — there the group is the
/// top-level path directory (`lib/`, `src/`). Answering only for `crates/` and
/// `apps/` would return an empty pane on exactly the market this feature is for;
/// answering only for directories would make `crate:crates` a whole tree rather
/// than one crate. So both spellings select, and neither is a special case.
fn crate_matches(dir: &str, id: &str) -> bool {
    let want = dir.trim().trim_end_matches('/');
    if want.is_empty() {
        return false;
    }
    if let Some(owned) = physis_projection::scale::owner_crate(id) {
        if owned == want
            || owned.strip_prefix("crates/") == Some(want)
            || owned.strip_prefix("apps/") == Some(want)
        {
            return true;
        }
    }
    top_dir(id).is_some_and(|top| top == want)
}

/// Top-level directory of an entity id's path, or `None` when the file sits at
/// the root (`file:index.js`) and so has no directory to group by.
///
/// Reuses `lang_matches`' id shape: strip the `kind:` prefix, then the `::name`
/// suffix a `symbol:` id carries.
fn top_dir(id: &str) -> Option<&str> {
    let rest = id.split_once(':').map_or(id, |(_, rest)| rest);
    let path = rest.split_once("::").map_or(rest, |(path, _)| path);
    path.split_once('/').map(|(dir, _)| dir)
}

/// Is this entity id a file of the named extension?
fn lang_matches(lang: &str, id: &str) -> bool {
    let path = id.split_once("::").map_or(id, |(path, _)| path);
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(lang.trim()))
}

/// How many edges match the active filter.
pub(crate) fn filtered_edge_count(hud: &Hud) -> usize {
    match hud.edge_filter.as_deref() {
        None => hud.rt.snap.edges.len(),
        Some(f) => hud
            .rt
            .snap
            .edges
            .iter()
            .filter(|e| edge_matches(f, e))
            .count(),
    }
}

// ---- S7: scale lens + zoom -------------------------------------------------

/// Canonical id → projection id for the owning crate. Projection identities
/// are prefixed `crate:` and are NEVER written into the world: they exist so
/// the view can name "the crate" without pretending it is an entity.
pub(crate) fn scale_projection_of(id: &str) -> Option<String> {
    physis_projection::scale::owner_crate(id).map(|c| format!("crate:{c}"))
}

/// Lower-scale entities owned by a crate directory, canonical ids, sorted.
/// This is the zoom-in child list: deterministic by construction (BTreeMap
/// order over entity ids).
pub(crate) fn scale_children_of(snap: &physis_query::Snapshot, crate_dir: &str) -> Vec<String> {
    snap.entities
        .values()
        .filter(|e| physis_projection::scale::owner_crate(&e.id.0).as_deref() == Some(crate_dir))
        .map(|e| e.id.0.clone())
        .collect()
}

/// Deterministic scale report for one canonical id. Renders real measured
/// numbers (support counts, signature precision/recall/compression over this
/// snapshot) and never animates. This is both the `scale:<id>` snapshot and
/// the body of the Scale view.
pub(crate) fn scale_report(hud: &Hud, id: &str, max_rows: usize) -> String {
    let snap = &hud.rt.snap;
    let mut out = format!("◈ scale — {id}\n\n");

    // Projection mode: the argument is a crate projection (`crate:<dir>`),
    // which is view state, not a world entity. Canonical mode: a real entity.
    let (crate_dir, canonical_line) = if let Some(dir) = id.strip_prefix("crate:") {
        (
            dir.to_string(),
            format!("CANONICAL   none — this is a projection view of {dir}\nPROJECTION  {id}   (view identity — never world state)\n"),
        )
    } else {
        let Some(e) = snap.entities.get(id) else {
            out.push_str(&format!("entity not found: {id}\n"));
            return out;
        };
        let canonical = format!("CANONICAL   {}  [{}] {}\n", e.id.0, e.kind, e.label);
        match physis_projection::scale::owner_crate(id) {
            Some(c) => (
                c.clone(),
                format!("{canonical}PROJECTION  crate:{c}   (view identity — never world state)\n"),
            ),
            None => {
                out.push_str(&canonical);
                out.push_str(
                    "PROJECTION  none (outside crates/ and apps/ — excluded, never guessed)\n",
                );
                out.push_str("\nNo scale projection exists for this object. That is the reported fact, not an error.\n");
                return out;
            }
        }
    };
    out.push_str(&canonical_line);
    out.push_str("SCALE       file/symbol → crate\n");

    // Lower-scale children.
    let children = scale_children_of(snap, &crate_dir);
    out.push_str(&format!(
        "\nCHILDREN    {} lower-scale entities in {crate_dir}\n",
        children.len()
    ));
    for c in children.iter().take(max_rows) {
        out.push_str(&format!("  - {c}\n"));
    }
    if children.len() > max_rows {
        out.push_str(&format!("  … {} more\n", children.len() - max_rows));
    }

    // Lifted IMPORTS relations incident to the crate, with support keys.
    // Keys are DEDUPED: several `use` statements between the same pair
    // collapse to one canonical edge key, and support must count distinct
    // facts, not repetitions of one fact.
    let mut grouped: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = Default::default();
    for edge in &snap.edges {
        if edge.predicate != physis_kernel::RelationType::Imports {
            continue;
        }
        let (Some(s), Some(t)) = (
            physis_projection::scale::owner_crate(&edge.source.0),
            physis_projection::scale::owner_crate(&edge.target.0),
        ) else {
            continue;
        };
        if s == t || (s != crate_dir && t != crate_dir) {
            continue;
        }
        grouped.entry((s, t)).or_default().insert(edge.key());
    }
    out.push_str(&format!(
        "\nLIFTED IMPORTS (incident)  {} crate-level relations\n",
        grouped.len()
    ));
    for ((s, t), keys) in grouped.iter().take(max_rows) {
        out.push_str(&format!("  {s} IMPORTS {t}   support: {}\n", keys.len()));
        for k in keys.iter().take(3) {
            out.push_str(&format!("      support: {k}\n"));
        }
        if keys.len() > 3 {
            out.push_str(&format!(
                "      … {} more supporting facts\n",
                keys.len() - 3
            ));
        }
    }
    if grouped.len() > max_rows {
        out.push_str(&format!(
            "  … {} more relations\n",
            grouped.len() - max_rows
        ));
    }

    // Comparable observed layer (manifest) + signature with explicit
    // denominators. Precision/recall are only meaningful against the
    // workspace-comparable subset; the signature reports both.
    let sig = physis_projection::scale::signature(snap);
    out.push_str(&format!(
        "\nSIGNATURE   relation {} · transition {}\n  precision {:.2} · recall {:.2} · compression {:.2}\n",
        sig.relation, sig.scale_transition, sig.precision, sig.recall, sig.compression,
    ));
    out.push_str(&format!(
        "  lower edges {} · resolvable {} · liftable {} · lifted {} · observed comparable {} · external {} · overlap {}\n",
        sig.file_edges, sig.lower_edges_resolvable, sig.lower_edges_liftable,
        sig.crate_edges_lifted, sig.observed_comparable, sig.observed_external, sig.overlap,
    ));
    out.push_str(&format!(
        "  unsupported observed {} · false lifted {} · excluded lower edges {}\n",
        sig.unsupported_observed, sig.false_lifted, sig.excluded_lower_edges,
    ));
    match sig.breakpoint {
        Some(b) => out.push_str(&format!("  breakpoint {b}\n")),
        None => out.push_str("  breakpoint none measured\n"),
    }
    out.push_str(&format!(
        "EXCLUSIONS  {} lower-scale facts not liftable (no crate resolution or intra-crate) — reported by absence at {} scale\n",
        sig.file_edges.saturating_sub(sig.lower_edges_liftable), sig.scale_transition,
    ));
    out
}

/// Deterministic notebook snapshot (Q7): pack BM25 hits to `budget`, render the
/// citation prompt. `note` degrades when no provider ran — never silent.
/// Deterministic cell inventory for a notebook id: live/stale/note markers
/// against the current world, plus validation problems if any. Reads only —
/// a snapshot must never rewrite the notebook file.
pub(crate) fn ref_fingerprint(hud: &Hud, id: &str) -> Option<String> {
    hud.rt.snap.entities.get(id).map(|e| {
        let last = e.evidence.iter().max().copied().unwrap_or(0);
        let mut fingerprint = format!("{}:{}:{}", e.kind, last, e.label);
        // Definition evidence may stay unchanged when only the body changes.
        // Include the owning file's recorded evidence, never live disk bytes.
        if let Some(path) = hud
            .rt
            .snap
            .original_id(id)
            .strip_prefix("symbol:")
            .or_else(|| hud.rt.snap.original_id(id).strip_prefix("test:"))
            .and_then(|key| key.split_once("::").map(|(path, _)| path))
        {
            // Owning file by original id (its live key may be a handle).
            let file_id = format!("file:{path}");
            let file_key = hud
                .rt
                .snap
                .entities
                .keys()
                .find(|k| hud.rt.snap.original_id(k) == file_id)
                .cloned();
            if let Some(file) = file_key.and_then(|k| hud.rt.snap.entities.get(&k)) {
                let seq = file.evidence.iter().max().copied().unwrap_or(0);
                fingerprint.push_str(&format!(";file:{path}:{seq}"));
            }
        }
        fingerprint
    })
}

/// L09: non-color state word for a ref cell against the live world.
///
/// - `MISSING` — object gone from the snapshot
/// - `CHANGED` — baseline recorded, world fingerprint differs
/// - `CURRENT` — baseline recorded and matches
/// - `UNKNOWN` — baseline-unknown (legacy JSON or never refreshed); the
///   object may still be live, but nothing claims the thought is current
pub(crate) fn ref_state(hud: &Hud, observed: Option<&str>, id: &str) -> &'static str {
    let current = ref_fingerprint(hud, id);
    match (current, observed) {
        (None, _) => "MISSING",
        (Some(_), None) => "UNKNOWN",
        (Some(cur), Some(base)) => {
            if cur == base {
                "CURRENT"
            } else {
                "CHANGED"
            }
        }
    }
}

pub(crate) fn notebook_cells_report(hud: &Hud, id: &str) -> String {
    let nb = notebook::Notebook::load(&hud.root, id);
    let mut out = format!(
        "◈ notebook cells — {} ({} cells, max {})\n\n",
        nb.id,
        nb.cells.len(),
        notebook::MAX_CELLS
    );
    if let Err(errors) = notebook::validate(&nb) {
        out.push_str("INVALID\n");
        for e in errors {
            out.push_str(&format!("  - {e}\n"));
        }
    }
    if nb.cells.is_empty() {
        out.push_str("(empty — focus an object and press n in the Notebook tab)\n");
        return out;
    }
    for (i, cell) in nb.cells.iter().enumerate() {
        let marker = match cell.object_id() {
            Some(cid) => {
                if hud.rt.snap.entities.contains_key(cid) {
                    "live "
                } else {
                    "stale"
                }
            }
            None => {
                if matches!(cell, notebook::Cell::Step { .. }) {
                    "step "
                } else {
                    "note "
                }
            }
        };
        out.push_str(&format!("{:>3}. [{marker}] ", i + 1));
        match cell {
            notebook::Cell::Ref { id, note, .. } => {
                out.push_str(id);
                if let Some(n) = note {
                    out.push_str(&format!("  — {n}"));
                }
            }
            notebook::Cell::Note { text, .. } => out.push_str(text),
            notebook::Cell::Ask {
                question, answer, ..
            } => {
                // A transcript entry: the question, then the answer. The
                // model view is never printed as the answer.
                out.push_str("Q ");
                out.push_str(question);
                out.push_str("  — ");
                out.push_str(answer);
            }
            notebook::Cell::Step { program, note } => {
                out.push_str(program);
                if let Some(n) = note {
                    out.push_str(&format!("  — {n}"));
                }
            }
            notebook::Cell::Goal {
                text,
                target,
                scope,
            } => {
                // A goal is stated first, then where it points and what part of
                // it — because "re-point this at X, scoped to Y" is the whole
                // point of having one.
                out.push_str("GOAL ");
                out.push_str(text);
                match target {
                    Some(t) => out.push_str(&format!("  → {t}")),
                    None => out.push_str("  → (unpointed)"),
                }
                if let Some(s) = scope {
                    out.push_str(&format!("  [{s}]"));
                }
            }
        }
        if let notebook::Cell::Ref { id, observed, .. } = cell {
            out.push_str(&format!("  [{}]", ref_state(hud, observed.as_deref(), id)));
        }
        out.push('\n');
    }
    out
}

pub(crate) fn notebook_snapshot(hud: &Hud, query: &str, budget: usize) -> String {
    let hits: Vec<_> = hud
        .rt
        .search(query, 20)
        .iter()
        .map(|r| physis_search::SearchNodeHit {
            kind: "node".into(),
            id: r.entity_id.clone(),
            label: r.snippet.chars().take(60).collect(),
            score: r.score as f32,
            tokens: physis_search::count_tokens(&r.snippet),
            verdict: None,
        })
        .collect();
    let (packed, used, truncated) = physis_search::pack_token_budgeted(hits, budget);
    let mut out = format!("◈ physis-next — notebook ask\n\nQUERY: {query}\n");
    out.push_str(&format!(
        "BUDGET: {used}/{} tokens (truncated={})\n\n",
        budget, truncated
    ));
    if packed.is_empty() {
        out.push_str("note: nothing in the graph matches yet\n");
        return out;
    }
    out.push_str(&physis_search::ask_prompt(&packed, query, false));
    out
}

/// `--snapshot --view=checks`: the typed-layer verdicts as text, so the Checks
/// pane is verifiable in CI without a terminal.
pub fn checks_snapshot(hud: &Hud) -> String {
    let violations = &hud.rt.snap.contradictions;
    let mode = if physis_query::REASONING_MODE == "reasoning=owl" {
        "reasoning: owl"
    } else {
        "reasoning: typed — no inference diagnostics exist"
    };
    let mut out = format!(
        "◈ physis-next — checks: {} violation(s) · {mode}\n",
        violations.len()
    );
    if violations.is_empty() {
        out.push_str("no typed-relation violations — every folded edge fits the active ontology\n");
    }
    for violation in violations.iter().take(100) {
        // Same contract as the pane: `seq 0` rows are synthesized inference
        // diagnostics, not observation-backed claims (ONT-07).
        let mark = if violation.seq == 0 {
            "inference diagnostic · "
        } else {
            ""
        };
        out.push_str(&format!(
            "- {mark}{} · {} → {} · {} (#{})\n",
            violation.predicate,
            violation.source,
            violation.target,
            violation.reason,
            violation.seq
        ));
    }
    out
}

/// `--snapshot --view=memory`: remembered outcomes with citation staleness.
/// Same `Runtime::recall` the CLI and MCP use, so the surfaces cannot differ.
pub fn memory_snapshot(hud: &Hud) -> String {
    let rows = hud.rt.recall("", 20, true, None, false);
    let mut out = format!(
        "◈ physis-next — memory: {} note(s) (newest 20)\n",
        rows.len()
    );
    for row in &rows {
        out.push_str(&format!(
            "#{} {} {} · {}d · {}",
            row.seq, row.outcome, row.actor, row.age_days, row.text
        ));
        if !row.stale.is_empty() {
            out.push_str(&format!(" · STALE {}", row.stale.join(",")));
        }
        out.push('\n');
    }
    out
}

/// Store-free snapshot: no Runtime is loaded here, so this reads the cached
/// process registry rather than owning one (see `setup_report`).
pub fn modules_snapshot() -> String {
    let mut s = String::from("◈ physis-next — modules\n\n");
    for m in physis_registry::registry().modules() {
        s.push_str(&format!("- [{}] {} — {:?}\n", m.id, m.name, m.status));
    }
    s
}

/// Collect the invariant suite definitions from `root/tests/invariants/*.rs`.
/// Pure helper: walks the path, returns one report row per file (excluding
/// `mod.rs`). Status is "DEFINED" — a file's presence, not its runtime verdict.
/// Wire this to the Invariants tab so it stops rendering an empty list forever.
pub(crate) fn collect_invariant_report(
    root: &std::path::Path,
) -> Vec<physis_kernel::InvariantReport> {
    let dir = root.join("tests/invariants");
    let Some(entries) = std::fs::read_dir(&dir).ok() else {
        return vec![];
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            e.path()
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
        })
        .filter(|name| name.ends_with(".rs") && name != "mod.rs")
        .map(|name| {
            let stem = name.trim_end_matches(".rs");
            physis_kernel::InvariantReport {
                id: stem.to_string(),
                status: "DEFINED".to_string(),
                detail: dir.join(&name).display().to_string(),
            }
        })
        .collect()
}

/// Setup gap report (PH-024 step 4 shape, over physis-next primitives).
/// Store-free: reads the registry + path only, no workspace load. With no
/// Runtime in scope there is nothing to own a registry, so this uses the
/// cached process registry deliberately.
pub fn setup_report(path: &std::path::Path) -> String {
    let mut s = String::from("◈ physis-next — setup\n\n");

    // WORKSPACE
    let workspace_exists = path.is_dir();
    s.push_str(&format!(
        "WORKSPACE  {}\n  {}\n\n",
        if workspace_exists { "OK" } else { "MISSING" },
        path.display()
    ));

    // MODULES
    let mods: Vec<_> = physis_registry::registry().modules().collect();
    let unav = mods
        .iter()
        .filter(|m| !matches!(m.status, physis_registry::ModuleStatus::Available))
        .count();
    s.push_str(&format!(
        "MODULES  {} registered ({} not Available)\n  run `physis agent modules` for status\n\n",
        mods.len(),
        unav
    ));

    // EMBEDDER (quarry-gated)
    #[cfg(feature = "quarry")]
    {
        s.push_str(
            "EMBEDDER  linked (physis-core)\n  `physis agent embed \"<text>\"` available\n\n",
        );
    }
    #[cfg(not(feature = "quarry"))]
    {
        s.push_str("EMBEDDER  OFF (lexical/structural only)\n  build with --features quarry to link physis-core\n\n");
    }

    // INTELLIGENCE (System-One backend, from config)
    let cfg =
        physis_config::RuntimeConfig::load(Some(&physis_config::RuntimeConfig::path_for(path)));
    let backend_label = match cfg.sys1_backend.as_str() {
        "deterministic" => "deterministic".to_string(),
        "embedding" => "embed:bge-small".to_string(),
        "causal" => "causal:smollm2-135m".to_string(),
        other => format!("off (sys1_backend={})", other),
    };
    let model = if cfg.sys1_model.is_empty() {
        "none".to_string()
    } else {
        cfg.sys1_model.clone()
    };
    s.push_str(&format!(
        "INTELLIGENCE  {}\n  sys1_backend = {} · model = {} · device = {} · quant = {}\n\n",
        backend_label, cfg.sys1_backend, model, cfg.sys1_device, cfg.sys1_quant
    ));

    // ESCALATION (from config)
    s.push_str(&format!(
        "ESCALATION  {} (remote: {})\n  sys1_accept = {} · sys1_escalate = {} · lang = {}\n\n",
        if cfg.escalation { "on" } else { "off" },
        if cfg.escalation_remote {
            "true"
        } else {
            "false"
        },
        cfg.sys1_accept,
        cfg.sys1_escalate,
        cfg.lang_backend
    ));

    // PROVIDERS (status roll from registry)
    let prov: Vec<_> = mods
        .iter()
        .filter(|m| {
            m.category.starts_with("provider") || m.id.contains("embed") || m.id.contains("llm")
        })
        .collect();
    let n = prov.len();
    s.push_str(&format!(
        "PROVIDERS  {} capability-bearing module(s)\n  {}\n\n",
        n,
        if prov.is_empty() {
            "none".to_string()
        } else {
            prov.iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
                .join(", ")
        }
    ));

    // NEXT
    if !workspace_exists {
        s.push_str("NEXT  workspace path missing or not a directory — pass --path <dir>\n");
    } else {
        s.push_str(
            "NEXT  inventory only: runtime readiness not checked (observe, providers, models)\n",
        );
    }
    s
}

/// Settings table: the five runtime knobs + their env-var names, from the
/// resolved config file. Secrets are never shown — only env var names
/// (PH-024 invariant). `--snapshot --view=settings` renders this.
pub fn settings_snapshot(root: &std::path::Path) -> String {
    let path = physis_config::RuntimeConfig::path_for(root);
    let cfg = physis_config::RuntimeConfig::load(Some(&path));
    let mut s = String::from("◈ physis-next — settings\n\n");
    s.push_str(&format!("CONFIG  {}\n", path.display()));
    s.push_str(&format!("EXISTS  {}\n", path.exists()));
    s.push_str("  live edit: e (type value) · s (saves only changed keys) · r reload · d revert\n");
    s.push_str("  env vars override file values\n\n");
    s.push_str(&format!(
        "{:<18} {:<6} {:<14} {}\n",
        "KEY", "KIND", "VALUE", "ENV VAR"
    ));
    s.push_str(&format!(
        "{:<18} {:<6} {:<14} {}\n",
        "---", "----", "-----", "-------"
    ));
    let rows = cfg.rows();
    for (k, kind, v, env) in rows {
        // Section header: rows from sys1_backend onward are "Intelligence".
        if k == "sys1_backend" {
            s.push('\n');
            s.push_str("Intelligence\n");
            s.push_str(&format!(
                "{:<18} {:<6} {:<14} {} {}\n",
                "---", "----", "-----", "---", "[allowed]"
            ));
        }
        // Inline allowed values for enum-ish string fields (WO-1 table).
        let allowed = physis_config::allowed_values(k);
        let allowed_str = if allowed.is_empty() {
            String::new()
        } else {
            format!(" [{}]", allowed.join("|"))
        };
        s.push_str(&format!(
            "{:<18} {:<6} {:<14} {}{}\n",
            k, kind, v, env, allowed_str
        ));
    }
    s.push('\n');
    // Providers/commands status from the registry (read-only surface).
    let mods: Vec<_> = physis_registry::registry().modules().collect();
    s.push_str(&format!("MODULES  {} registered\n", mods.len()));
    s
}

/// Stage a typed value into the settings draft. Returns the status line the
/// Settings tab shows. Kept pure so the edit path has a runnable check.
pub(crate) fn stage_cfg_edit(
    draft: &mut physis_config::RuntimeConfig,
    sel: usize,
    buf: &str,
) -> String {
    let rows = draft.rows();
    let key = rows[sel].0;
    let kind = rows[sel].1;
    match draft.set(key, buf) {
        Ok(()) => format!("{key} = {buf} ({kind}, unsaved)"),
        Err(e) => e,
    }
}
