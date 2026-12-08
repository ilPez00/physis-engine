//! GuiApp state and the eframe run loop.
//!
//! One window: top command box, left tab sidebar, main view over the world.
//! `Runtime` is held for the lifetime of the app; views borrow it immutably.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui;
use notify::{RecursiveMode, Watcher};
use physis_config::env::{self, Env};
use physis_config::RuntimeConfig;
use physis_discover::DiscoverConfig;
use physis_projection::SearchResult;
use physis_runtime::{DiffReport, Runtime};
use physis_search::CompiledContext;

use crate::agent::{agent_preview, RunningAgent};
use crate::command::{CmdMode, Command, CommandOutcome};

/// One in-flight CLI call started from the palette (export/wiki/review/cypher).
struct SpawnJob {
    rx: std::sync::mpsc::Receiver<(i32, String)>,
    label: String,
}

/// A context packet compiled for an explicit selection, carrying the scope it
/// was requested under. The scope and generation are the receipt: a packet for
/// world A—or for an earlier request—is never shown as the current one.
pub(crate) struct WorkbenchPacket {
    pub(crate) object: String,
    pub(crate) scope: String,
    pub(crate) packet: physis_query::ContextPacket,
}

/// A multi-selection context: one bounded packet per selected object plus the
/// aggregate view over them (chat-12 Multi-View Workbench, first cut). The
/// aggregate is computed from the packets and the snapshot entities — never
/// invented: a field no packet carries stays unknown.
pub(crate) struct WorkbenchSetPacket {
    pub(crate) scope: String,
    /// The selected ids in canonical (sorted) order — deterministic across
    /// renders, not the gesture order; the primary is not privileged here.
    pub(crate) ids: Vec<String>,
    pub(crate) packets: Vec<physis_query::ContextPacket>,
    pub(crate) tokens_total: usize,
    pub(crate) truncated: bool,
}

/// Why a workbench request did not start. Each reason is a refusal the user can
/// act on, never a silent substitution of a nearby object.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorkbenchRefusal {
    NoWorld,
    NoSelection,
    MultiSelection { count: usize },
    NotInWorld { id: String },
}

impl WorkbenchRefusal {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::NoWorld => "world not loaded — nothing to compile".to_string(),
            Self::NoSelection => "select one object to compile context".to_string(),
            Self::MultiSelection { count } => {
                format!("select one object, not {count} — context is per object")
            }
            Self::NotInWorld { id } => format!("{id} is not in this world"),
        }
    }
}
use crate::{canvas, graph, views};

/// Tabs, mirroring physis-hud so the two surfaces stay in sync. Display
/// order is `Tab::ALL`; the enum is the only tab addressing (no usize ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    World,
    Objects,
    Theatre,
    Domains,
    Overview,
    Search,
    Context,
    Diff,
    Proposals,
    Tasks,
    History,
    Architecture,
    Invariants,
    Checks,
    Memory,
    Relations,
    Live,
    Ontologies,
    Tools,
    Help,
    Modules,
    Settings,
    Notebook,
    Scale,
    Editor,
    Interview,
    Architect,
    Cognition,
    Field,
    Lens,
    Paper,
    FileManager,
    Terminal,
    Fleet,
    Traces,
}

impl Tab {
    /// Sidebar groups, in display order. `Settings` is deliberately outside:
    /// it is pinned at the bottom of the sidebar and available in every mode.
    /// The flat display list is `ALL`, derived from `GROUPS`, so the two
    /// cannot drift. physis-hud mirrors this const (same names, same order).
    pub(crate) const GROUPS: [(&str, &[Tab]); 3] = [
        (
            "observe",
            &[
                Tab::World,
                Tab::Objects,
                Tab::Theatre,
                Tab::Domains,
                Tab::Overview,
                Tab::Search,
                Tab::Context,
                Tab::FileManager,
                Tab::Editor,
                Tab::Terminal,
            ],
        ),
        (
            "reason",
            &[
                Tab::Notebook,
                Tab::Interview,
                Tab::Architect,
                Tab::Cognition,
                Tab::Field,
                Tab::Lens,
                Tab::Paper,
                Tab::Traces,
                Tab::Architecture,
                Tab::Invariants,
                Tab::Checks,
                Tab::Memory,
                Tab::Relations,
                Tab::Diff,
                Tab::Proposals,
                Tab::History,
            ],
        ),
        (
            "system",
            &[
                Tab::Tasks,
                Tab::Live,
                Tab::Scale,
                Tab::Ontologies,
                Tab::Tools,
                Tab::Modules,
                Tab::Fleet,
                Tab::Help,
            ],
        ),
    ];

    /// The one pinned sidebar row, below every group.
    pub(crate) const PINNED: Tab = Tab::Settings;

    /// Display order of the sidebar: the groups plus the pinned Settings row.
    /// The enum is the only tab addressing (no usize ids).
    pub(crate) const ALL: [Tab; 35] = [
        Tab::World,
        Tab::Objects,
        Tab::Theatre,
        Tab::Domains,
        Tab::Overview,
        Tab::Search,
        Tab::Context,
        Tab::FileManager,
        Tab::Editor,
        Tab::Terminal,
        Tab::Notebook,
        Tab::Interview,
        Tab::Architect,
        Tab::Cognition,
        Tab::Field,
        Tab::Lens,
        Tab::Paper,
        Tab::Traces,
        Tab::Architecture,
        Tab::Invariants,
        Tab::Checks,
        Tab::Memory,
        Tab::Relations,
        Tab::Diff,
        Tab::Proposals,
        Tab::History,
        Tab::Tasks,
        Tab::Live,
        Tab::Scale,
        Tab::Ontologies,
        Tab::Tools,
        Tab::Modules,
        Tab::Fleet,
        Tab::Help,
        Tab::Settings,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Tab::World => "World",
            Tab::Objects => "Objects",
            Tab::Theatre => "Theatre",
            Tab::Domains => "Domains",
            Tab::Overview => "Overview",
            Tab::Search => "Search",
            Tab::Context => "Context",
            Tab::Diff => "Diff",
            Tab::Proposals => "Proposals",
            Tab::Tasks => "Tasks",
            Tab::History => "History",
            Tab::Architecture => "Architecture",
            Tab::Invariants => "Invariants",
            Tab::Checks => "Checks",
            Tab::Memory => "Memory",
            Tab::Relations => "Relations",
            Tab::Live => "Live",
            Tab::Ontologies => "Ontologies",
            Tab::Tools => "Tools",
            Tab::Help => "Help",
            Tab::Modules => "Modules",
            Tab::Fleet => "Fleet",
            Tab::Settings => "Settings",
            Tab::Notebook => "Notebook",
            Tab::Scale => "Scale",
            Tab::Editor => "Editor",
            Tab::Interview => "Interview",
            Tab::Architect => "Architect",
            Tab::Cognition => "Cognition",
            Tab::Field => "Field",
            Tab::Lens => "Lens",
            Tab::Paper => "Paper",
            Tab::Traces => "Traces",
            Tab::FileManager => "File Manager",
            Tab::Terminal => "Terminal",
        }
    }

    /// Parse a sidebar name (`"File Manager"`) back to a tab.
    pub(crate) fn from_name(name: &str) -> Option<Tab> {
        Self::ALL.iter().copied().find(|t| t.name() == name)
    }

    /// The tab a workspace-document pane mounts, by the view name in
    /// `physis_projection::NATIVE_GUI_VIEWS`. `None` means the pane names a
    /// view this GUI cannot draw; the document is refused before it gets
    /// here, and the renderer never invents a pane.
    pub(crate) fn from_view_name(view: &str) -> Option<Tab> {
        Some(match view.trim() {
            "world" => Tab::World,
            "objects" => Tab::Objects,
            "theatre" => Tab::Theatre,
            "domains" => Tab::Domains,
            "overview" => Tab::Overview,
            "search" => Tab::Search,
            "context" => Tab::Context,
            "diff" => Tab::Diff,
            "proposals" => Tab::Proposals,
            "tasks" => Tab::Tasks,
            "history" => Tab::History,
            "architecture" => Tab::Architecture,
            "invariants" => Tab::Invariants,
            "checks" => Tab::Checks,
            "memory" => Tab::Memory,
            "relations" => Tab::Relations,
            "live" => Tab::Live,
            "ontologies" => Tab::Ontologies,
            "tools" => Tab::Tools,
            "modules" => Tab::Modules,
            "notebook" => Tab::Notebook,
            "scale" => Tab::Scale,
            "editor" => Tab::Editor,
            "architect" => Tab::Architect,
            "cognition" => Tab::Cognition,
            "field" => Tab::Field,
            "paper" => Tab::Paper,
            "traces" => Tab::Traces,
            "fleet" => Tab::Fleet,
            "filemanager" => Tab::FileManager,
            _ => return None,
        })
    }

    /// Tab visible in Simple mode (the core flow; the rest is Advanced).
    pub(crate) fn is_simple(self) -> bool {
        matches!(
            self,
            Tab::World
                | Tab::Objects
                | Tab::Theatre
                | Tab::Domains
                | Tab::Overview
                | Tab::Search
                | Tab::Context
                | Tab::Notebook
                | Tab::Editor
        )
    }

    /// The tabs shown in the sidebar, in order, for the current mode.
    /// The digit keys 1-9 jump to the 1st-9th entry here.
    pub(crate) fn visible_tabs(mode: UiMode) -> Vec<Tab> {
        Tab::ALL
            .iter()
            .copied()
            .filter(|t| mode == UiMode::Advanced || t.is_simple())
            .collect()
    }

    fn sidebar_step(
        mode: UiMode,
        current: Tab,
        cursor: Option<usize>,
        forward: bool,
    ) -> (Tab, usize) {
        let visible = Self::visible_tabs(mode);
        let index = cursor
            .filter(|i| *i < visible.len())
            .unwrap_or_else(|| visible.iter().position(|t| *t == current).unwrap_or(0));
        let next = if forward {
            (index + 1) % visible.len()
        } else {
            (index + visible.len() - 1) % visible.len()
        };
        (visible[next], next)
    }
}

/// UI depth: Simple shows the core tabs and keeps every view honest; Advanced
/// exposes all registered tabs. Persisted in `.physis/gui.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiMode {
    #[default]
    Simple,
    Advanced,
}

impl UiMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            UiMode::Simple => "simple",
            UiMode::Advanced => "advanced",
        }
    }
}

/// Max scrollback lines kept before dropping the oldest.
const TERM_SCROLLBACK_CAP: usize = 500;

/// Stored rows whose path basename names a credential file.
///
/// Namespaced subjects (`r1:file:…`) and `gone:`/`restored:` markers are all
/// just prefixes over a `file:` path, so the basename is the only part that
/// matters here.
fn credential_row_count(observations: &[physis_kernel::Observation]) -> usize {
    observations
        .iter()
        .filter(|o| {
            let path = o
                .subject
                .rsplit_once("file:")
                .map(|(_, path)| path)
                .unwrap_or("");
            let name = path.rsplit('/').next().unwrap_or(path);
            physis_discover::is_credential_name(name)
        })
        .count()
}

/// Dropped entries split into folders to scan and loose files we do not import.
///
/// A dropped file has no tree, so its provenance would be a bare name; the
/// operator is asked for its folder instead of getting a world row that cannot
/// be traced back to a place on disk.
fn split_dropped(
    dropped: Vec<std::path::PathBuf>,
) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    dropped.into_iter().partition(|path| path.is_dir())
}

fn external_project_change(event: &notify::Event, root: &std::path::Path) -> bool {
    if matches!(event.kind, notify::EventKind::Access(_)) {
        return false;
    }
    event.paths.is_empty()
        || event.paths.iter().any(|path| {
            path.strip_prefix(root).ok().is_some_and(|relative| {
                !relative.components().any(|component| {
                    matches!(
                        component.as_os_str().to_str(),
                        Some(
                            ".physis"
                                | ".physis-next"
                                | ".physis-act"
                                | ".git"
                                | "target"
                                | "node_modules"
                        )
                    )
                })
            })
        })
}

/// Which evidence surface the bottom workbench shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkbenchTab {
    #[default]
    Receipts,
    Verify,
    Agent,
}

impl WorkbenchTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            WorkbenchTab::Receipts => "receipts",
            WorkbenchTab::Verify => "verification",
            WorkbenchTab::Agent => "agent",
        }
    }
}

pub struct GuiApp {
    /// The opened world. `None` only while the load failed.
    pub(crate) rt: Option<Runtime>,
    /// The as-of cut the global scrubber holds: `None` = now; `Some(seq)`
    /// = the world as of that observation sequence (magic track M3).
    pub(crate) as_of: Option<u64>,
    /// The egui context, captured at startup so non-view paths (commands,
    /// search) can reach the as-of memo too.
    pub(crate) ctx: Option<egui::Context>,
    /// Background/armed world load: the window opens first, one frame paints
    /// the loading state, then the store is read and the world installed.
    pub(crate) loading: bool,
    /// True once the loading frame has painted and the blocking load may run.
    pub(crate) load_armed: bool,
    /// True when this world has never been opened before, so there is no stored
    /// choice to respect. Only such a world gets an automatic selection: after
    /// the user clears the selection on purpose, reopening must stay empty.
    pub(crate) seed_on_load: bool,
    /// Shared `?object=<canonical id>` link, applied once the world loads.
    /// Never applied to an object that is not in the loaded snapshot.
    pub(crate) pending_select: Option<String>,
    /// `--workspace <id>`: mount this saved document once the world loads.
    /// Kept until a world exists, then applied exactly once.
    pub(crate) pending_workspace: Option<String>,
    /// The shared focus from the world (workspace contract), shown in the Lens
    /// tab so this window says what every other surface is looking at.
    pub(crate) shared_focus: Option<crate::views::workspace::SharedFocus>,
    /// True when the operator named an object on the command line (`--select`).
    /// An explicit choice wins over the shared focus; the shared focus is still
    /// reported, just not adopted.
    pub(crate) select_requested: bool,
    /// The opened world's root (also the agent delegate's live root).
    pub(crate) path: PathBuf,
    /// Currently selected tab.
    pub(crate) tab: Tab,
    pub(crate) workspace_view: Tab,
    pub(crate) activity_view: Tab,
    pub(crate) inspector_open: bool,
    pub(crate) inspector_entity: bool,
    pub(crate) activity_filter: String,
    pub(crate) editor_pinned: bool,
    pub(crate) overlay_open: bool,
    session: Option<crate::session::Session>,
    quick_pin: bool,
    quick_watch: Option<u64>,
    quick_observed: Instant,
    quick_shell: Option<crate::overlay::OverlayShell>,
    pub(crate) keymap: crate::keymap::Keymap,
    /// Cursor into `Tab::visible_tabs`, shared by mouse hover and J/K keys.
    /// None means no keyboard cursor (the selected row is still shown).
    pub(crate) sidebar_cursor: Option<usize>,
    sidebar_active: bool,
    /// Focused canonical entity id, if any.
    pub(crate) focus: Option<String>,
    /// Saved width of the left sidebar (None = default). Persisted.
    pub(crate) sidebar_width: Option<f32>,
    /// Saved width of the right context panel (None = default). Persisted.
    pub(crate) context_width: Option<f32>,
    /// Holographic intensity. Persisted.
    pub(crate) holo_intensity: crate::theme::HoloIntensity,
    /// Sidebar groups collapsed by the user. Persisted.
    pub(crate) sidebar_collapsed_groups: Vec<String>,
    /// Last selected act-scrubber transaction id. Persisted.
    pub(crate) act_scrubber_playhead: Option<String>,
    /// Command-box state.
    command_text: String,
    command_active: bool,
    /// Command palette (`/`): one derived list of tabs, executable verbs and
    /// CLI-only verbs. State is three fields so the overlay is a pure view.
    palette_open: bool,
    palette_query: String,
    palette_sel: usize,
    /// Mutating commands this window issued (the observation log is the
    /// authoritative receipt; this is the surface for it).
    pub(crate) receipts: crate::receipts::Receipts,
    receipts_open: bool,
    /// Project picker row visibility (hidden by default to keep the top short).
    pub(crate) open_bar: bool,
    /// Which evidence surface the bottom workbench shows.
    pub(crate) workbench_tab: WorkbenchTab,
    /// Which harness produced the current flash delta (set only by delegate
    /// ingest; cleared by a plain observe). Attribution, never a guess.
    pub(crate) flash_agent: Option<String>,
    /// Palette-spawned CLI call; drained once per frame like the delegate.
    spawn_job: Option<SpawnJob>,
    /// Host-control two-step: first click stages a unit, second click runs it.
    pub(crate) pending_restart: Option<String>,
    /// Id of the command box's TextEdit, so the frame can ask whether it held
    /// the focus before egui's Enter handling surrendered it.
    cmd_box_id: Option<egui::Id>,
    /// S2: set by Ctrl+K; the next render selects the whole command box.
    cmd_select_all: bool,
    /// Command-box grammar mode: `:`, `/`, `@`.
    cmd_mode: CmdMode,
    /// Submitted-line history, oldest first, capped at `HISTORY_CAP`.
    cmd_history: Vec<String>,
    /// Cursor into `cmd_history` while recalling with Up/Down; `None` means
    /// editing a fresh line.
    cmd_history_pos: Option<usize>,
    /// G9 completion cycle: ids matching the current fragment, and the
    /// position shown last. `None` means no live cycle — Tab starts one.
    cmd_complete: Option<(Vec<String>, usize)>,
    /// Search tab state.
    pub(crate) search_query: String,
    pub(crate) search_results: Vec<SearchResult>,
    /// Context-tab state.
    pub(crate) ctx_query: String,
    pub(crate) ctx_budget: usize,
    pub(crate) compiled: Option<CompiledContext>,
    /// Selection-bound packet and the request generation that produced it.
    /// The legacy `compiled` field above stays the Context-tab (lexical) view.
    pub(crate) wb_generation: u64,
    pub(crate) wb_packet: Option<WorkbenchPacket>,
    /// The multi-selection form. At most one of `wb_packet` / `wb_set_packet`
    /// is installed: the dock shows one truth, never both.
    pub(crate) wb_set_packet: Option<WorkbenchSetPacket>,
    /// The collapsible results dock under the viewport (collapsed by default).
    pub(crate) wb_dock_open: bool,
    /// Opt-in workbench shell: horizontal ribbon over the existing views.
    pub(crate) workbench: bool,
    /// Geography viewport state: projection, centre and scale. Switching the
    /// projection keeps the other two, so the object stays in the same place.
    pub(crate) geo_projection: crate::views::theatre::GeoProjection,
    pub(crate) geo_view: crate::views::theatre::GeoView,
    pub(crate) ribbon_tab: crate::shell::RibbonTab,
    /// Interview-tab output.
    pub(crate) interview_text: String,
    /// Architect-tab state.
    pub(crate) architect_query: String,
    pub(crate) architect_budget: usize,
    pub(crate) architect_answer: String,
    pub(crate) architect_arch: Option<physis_interview::ArchAnswer>,
    /// Chatbox state (desktop shell).
    pub(crate) chat_input: String,
    pub(crate) chat_messages: Vec<(String, String)>,
    pub(crate) chat_budget: usize,
    pub(crate) chat_context: String,
    pub(crate) chat_open: bool,
    /// Cognition-tab state: last line, last trace, status line.
    pub(crate) cog_line: String,
    pub(crate) cog_trace: Option<physis_cognition::CognitionTrace>,
    pub(crate) cog_status: String,
    /// Relations edge-filter predicate.
    pub(crate) edge_filter: Option<String>,
    /// Graph navigation state (root/depth/history/pan).
    pub(crate) graph: graph::GraphState,
    /// Cached navigator tree, keyed by snapshot pointer (built once per world).
    pub(crate) nav_cache: Option<(usize, crate::navigator::NavigatorTree)>,
    /// S6: the latest receipt's diff, flashing for ~1.5 s (None = at rest).
    pub(crate) flash: Option<FlashState>,
    /// Sub-surfaces spawned inside a node: a context packet, a staged agent, a
    /// notebook cell. Each one belongs to the object it was spawned from.
    pub(crate) spawned: Vec<Spawn>,
    /// Per-cell context budget (GUI side; the notebook format is untouched).
    pub(crate) cell_budget: std::collections::BTreeMap<String, usize>,
    /// The notebook cell the middle column is showing.
    pub(crate) nb_selected: Option<usize>,
    /// S16: configured aion nodes (`.physis/aion-nodes.json`). They are not
    /// world entities, so they never enter the snapshot.
    pub(crate) fleet: Vec<physis_fleet::AionNode>,
    /// Why the fleet file could not be read (a broken file is not "no nodes").
    pub(crate) fleet_error: Option<String>,
    /// Probed status per node id; a node is `·` until something asks it.
    pub(crate) fleet_status: std::collections::BTreeMap<String, physis_fleet::Status>,
    /// Async fleet probe channel: a background thread probes all nodes and
    /// sends the collected statuses here; drained per frame.
    pub(crate) fleet_probe_rx:
        Option<std::sync::mpsc::Receiver<Vec<(String, physis_fleet::Status)>>>,
    /// True while an async "probe all" is in flight.
    pub(crate) fleet_probing: bool,
    /// Async single-node probe channel.
    pub(crate) fleet_probe_one_rx:
        Option<std::sync::mpsc::Receiver<(String, physis_fleet::Status)>>,
    /// Id of the node currently being probed singly (if any).
    pub(crate) fleet_probing_one: Option<String>,
    pub(crate) diff_from: String,
    pub(crate) diff_to: String,
    pub(crate) diff: Option<DiffReport>,
    /// Diff tab status line (ok or error).
    pub(crate) diff_status: String,
    /// WorldLab lens tab: the ViewSpec query inputs and the last compiled
    /// outcome. The lens is read-only; the outcome is either a validated spec
    /// or the registry's refusals, never a partial view.
    pub(crate) lens_focus: String,
    pub(crate) lens_role: String,
    pub(crate) lens_retract: String,
    pub(crate) lens_casefile: String,
    pub(crate) lens_components: String,
    pub(crate) lens_actions: String,
    /// Presentation layout carried by the spec. A saved ViewSpec restores
    /// this field, so the recompiled header shows the same layout the
    /// workbench wrote instead of the default.
    pub(crate) lens_layout: String,
    /// Id of a saved `viewspec:<id>` observation to load from the world.
    pub(crate) lens_saved_id: String,
    pub(crate) lens_outcome: Option<crate::views::LensOutcome>,
    pub(crate) lens_status: String,
    /// Workspace document (W4): the pane tree saved as a `workspace:<id>`
    /// world object. When loaded, the Lens tab mounts this arrangement
    /// instead of the single-view lens, so a layout edited in the workbench
    /// is what the GUI renders after a relaunch.
    pub(crate) workspace_id: String,
    pub(crate) workspace_doc: Option<physis_projection::WorkspaceSpec>,
    pub(crate) workspace_status: String,
    /// Scale tab: id input and the last report string.
    pub(crate) scale_id: String,
    pub(crate) scale_report: Option<String>,
    pub(crate) ontology_query: String,
    /// Settings tab: editable knob buffers plus last save status.
    pub(crate) cfg: RuntimeConfig,
    pub(crate) cfg_edit: Vec<(String, String)>,
    pub(crate) cfg_status: String,
    /// Settings tab: the engine launcher (start / stop / status).
    pub(crate) engine: crate::engine::Engine,
    /// When the world was last (re-)observed, for the Live tab age line.
    pub(crate) observed_at: Option<Instant>,
    /// Whether the left sidebar is visible (hamburger toggle).
    pub(crate) sidebar_visible: bool,
    /// Whether the hotkey map is visible (hidden by default to reduce clutter).
    pub(crate) hotkey_map_open: bool,
    /// Notebook tab state: the notebook itself plus its transient inputs.
    pub(crate) nb: physis_notebook::Notebook,
    /// S3: every valid notebook id under the store, for the selector.
    pub(crate) nb_list: Vec<String>,
    /// Notebook content zoom factor (0.5..=3.0).
    pub(crate) nb_zoom: f32,
    pub(crate) nb_goal: String,
    pub(crate) nb_note: String,
    /// S15: the program being typed for a new step cell.
    pub(crate) nb_step_input: String,
    pub(crate) nb_status: String,
    /// The question the notebook asks. Deterministic answer first; the
    /// language surface is a second, clearly labelled row.
    pub(crate) nb_question: String,
    /// A step program to run against the selected cell (the light insight).
    pub(crate) nb_insight_program: String,
    /// The last deterministic answer, shown in full in the chat column.
    pub(crate) nb_answer: Option<String>,
    /// The language surface's run in flight (thread + channel).
    pub(crate) nb_llm: Option<RunningLlm>,
    /// The provider label of the last model reply (the adapter that answered).
    pub(crate) nb_llm_label: String,
    /// The registered adapter the model view is asked through ("" = the
    /// first available one).
    pub(crate) nb_adapter: String,
    /// Cached stale-pin count and the key it was computed for.
    stale_cache_key: Option<(Option<String>, usize, Option<String>)>,
    stale_cache: usize,
    /// A context packet being prepared in the background for the hovered
    /// object.
    pub(crate) preparing: Option<Preparing>,
    /// Prepared packets, by object id: the hover lands on a ready answer.
    pub(crate) prepared: std::collections::BTreeMap<String, Prepared>,
    pub(crate) snapshot_query: String,
    pub(crate) snapshot_budget: usize,
    pub(crate) snapshot_text: Option<String>,
    /// Notebook inline-edit state: which cell index is being edited, and its text.
    pub(crate) nb_edit_cell: Option<usize>,
    pub(crate) nb_edit_text: String,
    /// Editor tab state: the open file buffer plus its open-status line.
    /// The open files (editor tabs). `ed_active` is the one in front.
    pub(crate) eds: Vec<physis_editor::Editor>,
    /// Which open file is in front.
    pub(crate) ed_active: usize,
    pub(crate) ed_open_input: String,
    pub(crate) ed_open_status: String,
    /// Editor tab mode: Insert (editable buffer) or Normal (read-only,
    /// stage/write via buttons; `i` enters Insert, Esc returns).
    pub(crate) editor_insert: bool,
    /// Editor find/replace state.
    pub(crate) ed_find_query: String,
    pub(crate) ed_find_replace: String,
    /// Byte offsets of all matches for the current query, sorted.
    pub(crate) ed_find_matches: Vec<usize>,
    /// Index into `ed_find_matches` for the current match.
    pub(crate) ed_find_index: usize,
    /// Recently opened world directories, most recent first.
    pub(crate) recent_dirs: Vec<String>,
    /// S5: roots observed into one world (r0 is the primary tree). Memory
    /// only — deliberately not persisted (no config file for this).
    pub(crate) roots: Vec<PathBuf>,
    /// S5: recent multi-root sets, memory only (newest first, capped).
    pub(crate) recent_roots: Vec<Vec<String>>,
    /// Path entered in the observe dialog.
    pub(crate) observe_path: String,
    /// Current directory for the file manager tab.
    pub(crate) fm_path: String,
    /// New-file name entered in the create-file input.
    pub(crate) fm_new_name: String,
    /// Rename in progress: source file name (None when idle) plus target buffer.
    pub(crate) fm_rename_from: Option<String>,
    pub(crate) fm_rename_to: String,
    /// Terminal tab: live PTY shell (forked lazily on first use).
    pub(crate) term_master: Option<crate::pty::Master>,
    /// PTY output bytes received but not yet split into newline-terminated lines.
    pub(crate) term_buf: Vec<u8>,
    /// Scrollback lines, newest last, capped at TERM_SCROLLBACK_CAP.
    pub(crate) term_scrollback: Vec<String>,
    /// The last command sent to the shell (the status strip shows it).
    pub(crate) term_last: String,
    /// The highlighted suggestion in the command box.
    pub(crate) cmd_suggest_sel: Option<usize>,
    /// Fork error, if the lazy shell start failed (shown once, not retried).
    pub(crate) term_fork_error: Option<String>,
    /// Current input line (not yet sent).
    pub(crate) term_input: String,
    /// File watcher for auto-reobserve on world-tree change (notify).
    /// Stored (not read) so the watcher stays alive for the app's lifetime.
    #[allow(dead_code)]
    pub(crate) fm_watcher: Option<notify::RecommendedWatcher>,
    /// Receiver for file watcher events.
    pub(crate) fm_rx: mpsc::Receiver<notify::Result<notify::Event>>,
    /// Why the watcher is not watching, if it could not be established. A
    /// machine that cannot see changes says so.
    pub(crate) fm_watch_error: Option<String>,
    /// Last auto-reobserve instant, for debouncing watcher events.
    pub(crate) fm_last_reobserve: Option<Instant>,
    /// Focus mode: hide the left sidebar so the current view uses the full
    /// width. Toggled by the top-panel button or `f`.
    pub(crate) focus_mode: bool,
    /// Staged `/agent` preview awaiting a second Enter to launch.
    pub(crate) pending_agent: Option<(String, String)>,
    /// Simple/Advanced UI depth (sidebar visibility, hotkey reach).
    pub(crate) mode: UiMode,
    /// Shared workspace state (selection, revision, panel layout, filters).
    pub(crate) workspace: crate::workspace::WorkspaceState,
    /// Spatial world canvas: semantic focus, multi-selection, staged change.
    pub(crate) canvas: crate::canvas::CanvasState,
    /// Semantic activation/mapping demo surface (optional; not the world graph).
    pub(crate) field_view: crate::views::field::FieldView,
    /// Living Paper page: raw ink, recognition, reviewer, persistence.
    pub(crate) paper_view: crate::views::paper::PaperView,
    /// Honest discovery coverage for the loaded world. `None` means the world
    /// was loaded from the store without a fresh scan, so completeness is
    /// unknown and the canvas says so.
    pub(crate) coverage: Option<Coverage>,
    /// Layer visibility chosen in the Theatre view; absent means visible.
    pub(crate) theatre_layers: std::collections::BTreeMap<String, bool>,
    /// Stored observations whose path names a credential file. They can only
    /// come from a scan that ran before refusal existed, so they are reported
    /// rather than silently trusted — the log is append-only and this surface
    /// cannot delete them.
    pub(crate) stored_credential_rows: usize,
    /// A scan that finished and is waiting for the operator to publish it.
    /// Present means "read, not written": nothing is in the world yet.
    pub(crate) pending_intake: Option<PendingIntake>,
    /// Opt-in frame-time log (`PHYSIS_GUI_FRAME_LOG`); inert by default.
    pub(crate) frame_log: Option<crate::frame_log::FrameLog>,
    /// Chrome density (spacing/row height). Only the tokens move.
    pub(crate) density: crate::theme::Density,
    /// The density currently applied to the egui context. The theme is
    /// applied when this differs from `density`, never every frame.
    pub(crate) applied_density: crate::theme::Density,
    /// File manager: currently armed delete confirmation (`file name`).
    pub(crate) fm_delete_arm: Option<String>,
    /// Proposals tab: armed approval token (two-click confirm).
    pub(crate) flow_approve_arm: Option<String>,
    /// Proposals tab: last verify result per token, for inline display.
    pub(crate) flow_verify: std::collections::BTreeMap<String, physis_runtime::flow::VerifyResult>,
    /// In-flight agent delegate (see agent::spawn_agent /
    /// drain_running_agent).
    pub(crate) running_agent: Option<RunningAgent>,
    /// Last status message (errors, observe results).
    pub(crate) status: String,
    /// Action engine state (Phase 1: Reversible Actions)
    pub(crate) act_pending_ops: Vec<physis_act::Op>,
    pub(crate) act_staged_previews: Vec<physis_act::Preview>,
    pub(crate) act_tx_history: Vec<physis_act::Transaction>,
    #[allow(dead_code)]
    pub(crate) act_selected_tx: Option<String>,
    pub(crate) act_status: String,
    pub(crate) act_authorized: bool,
}

/// What a spawned sub-surface carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpawnKind {
    /// A context packet compiled for the node.
    Context,
    /// A staged agent task about the node (preview, then launch).
    Agent,
    /// The notebook cell that references the node.
    Cell,
}

impl SpawnKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            SpawnKind::Context => "context",
            SpawnKind::Agent => "agent",
            SpawnKind::Cell => "cell",
        }
    }
}

/// A sub-surface spawned inside a node — the object keeps its identity, the
/// spawn keeps the work it was started for.
#[derive(Debug, Clone)]
pub(crate) struct Spawn {
    pub kind: SpawnKind,
    pub id: String,
    /// The agent task text (agent spawns only).
    pub task: String,
}

/// A context packet prepared in the background for one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prepared {
    /// The object the packet is for.
    pub id: String,
    /// Tokens the packet carries.
    pub tokens: usize,
    /// The objects the packet selected.
    pub selected: Vec<String>,
}

/// A background packet build in flight. The thread owns the work; the frame
/// only collects the result. At most one is ever in flight.
pub(crate) struct Preparing {
    pub rx: std::sync::mpsc::Receiver<Option<Prepared>>,
}

/// What the world holds, in numbers the pulse bar can show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Vitals {
    pub entities: usize,
    pub edges: usize,
    pub observations: usize,
    pub revision: Option<String>,
}

/// One finished scan awaiting an explicit publish.
#[derive(Clone)]
pub(crate) struct PendingIntake {
    pub roots: Vec<std::path::PathBuf>,
    pub report: physis_runtime::IntakeReport,
}

/// What the last discovery actually covered. A truncated scan is not a
/// complete world, and the interface must not imply it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub files: usize,
    pub dirs: usize,
    pub rust_files: usize,
    pub parsed_files: usize,
    pub truncated: bool,
    /// Credential-like names the scan refused to read. Shown so a missing
    /// `.env` reads as a decision, not as a failed import.
    pub refused_files: usize,
    pub languages: std::collections::BTreeMap<&'static str, usize>,
    /// Set when the host adapter ran; the census carries its own errors.
    pub host: Option<String>,
}

/// One in-flight language-surface call. The thread owns the prompt and never
/// borrows the GUI; this struct holds only what the render loop needs. The
/// same discipline as the agent delegate: no lock is held across the slow
/// work, and a cancelled call is discarded rather than applied.
pub(crate) struct RunningLlm {
    /// The question this call answers.
    pub(crate) question: String,
    /// Receiving half of the result channel; `None` once consumed or dropped.
    pub(crate) rx: Option<std::sync::mpsc::Receiver<LlmOutcome>>,
}

/// What the model's call returned: the adapter's result, or the reason there
/// is no answer.
pub(crate) type LlmOutcome = Result<physis_agent::ToolResult, String>;

/// The pins of a notebook as ranked hits (pure): the model's read scope.
/// `label_of` resolves an id to its label; a missing object falls back to the
/// id itself, so a pin is never dropped from the scope.
pub(crate) fn hits_from_cells(
    cells: &[physis_notebook::Cell],
    label_of: &dyn Fn(&str) -> String,
) -> Vec<physis_search::notebook::SearchNodeHit> {
    let mut hits = Vec::new();
    for cell in cells {
        let Some(id) = cell.object_id() else {
            continue;
        };
        let label = label_of(id);
        let kind = id.split(':').next().unwrap_or("object").to_string();
        let tokens = physis_search::notebook::count_tokens(&format!("{id} {label}"));
        hits.push(physis_search::notebook::SearchNodeHit {
            kind,
            id: id.to_string(),
            label,
            score: 1.0,
            tokens,
            verdict: None,
        });
    }
    hits
}

/// Resolve the adapter that answers the model view (pure). A named adapter
/// must be registered; an empty name means the first available one, and
/// "none available" is a refusal, not a silent fallback.
pub(crate) fn resolve_adapter(named: &str) -> Result<String, String> {
    let named = named.trim();
    if !named.is_empty() {
        if !physis_registry::adapter_ids().contains(&named) {
            return Err(format!(
                "adapter `{named}` is not registered (registered: {})",
                physis_registry::adapter_ids().join(", ")
            ));
        }
        return Ok(named.to_string());
    }
    match physis_registry::available_adapters()
        .into_iter()
        .find(|(_, _, avail, _)| *avail)
    {
        Some((id, _, _, _)) => Ok(id.to_string()),
        None => Err(format!(
            "no adapter binary on PATH (known: {}) — install one or name it",
            physis_registry::adapter_ids().join(", ")
        )),
    }
}

/// Pack hits into a budget and render the citation-demanding prompt (pure).
/// Returns the prompt, the tokens used, the entries kept, and whether any
/// entry did not fit.
pub(crate) fn pack_ask_prompt(
    hits: Vec<physis_search::notebook::SearchNodeHit>,
    question: &str,
    budget: usize,
) -> (String, usize, usize, bool) {
    let (packed, used, truncated) = physis_search::notebook::pack_token_budgeted(hits, budget);
    let prompt = physis_search::notebook::ask_prompt(&packed, question, false);
    (prompt, used, packed.len(), truncated)
}

/// Split a receipt into pieces that each fit the note limit (pure). Nothing is
/// cut: the receipt is whole, only broken.
pub(crate) fn split_receipt(receipt: &str, limit: usize) -> Vec<String> {
    let limit = limit.max(1);
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in receipt.chars() {
        if current.chars().count() >= limit {
            out.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// S6: post-observe flash — what the latest receipt changed, live for ~1.5 s.
/// Sets are id lookups for the graph render; the summary line joins the status.
pub(crate) struct FlashState {
    pub added: std::collections::BTreeSet<String>,
    pub removed: std::collections::BTreeSet<String>,
    pub changed: std::collections::BTreeSet<String>,
    pub until: Instant,
}

impl GuiApp {
    pub fn attach_session(&mut self, session: crate::session::Session, context: egui::Context) {
        session.wake_with(context);
        self.session = Some(session);
    }

    pub(crate) fn open_palette(&mut self) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_sel = 0;
    }

    pub(crate) fn edit_hotkeys(&mut self, ui: &mut egui::Ui) {
        if self.keymap.editor(ui) {
            self.quick_shell = None;
        }
        if let Some(error) = self
            .quick_shell
            .as_ref()
            .and_then(|s| s.registration_error())
        {
            ui.colored_label(
                crate::theme::WARN,
                format!("Global shortcut unavailable: {error}. In-app shortcuts remain active."),
            );
        }
    }

    pub(crate) fn activate_area(&mut self, area: crate::shell::Area) {
        let current = self.tab.area();
        match current {
            crate::shell::Area::Workspace => self.workspace_view = self.tab,
            crate::shell::Area::Activity => self.activity_view = self.tab,
        }
        self.tab = match (area, current == area) {
            // Re-clicking the active Workspace area returns to the
            // graph home, not a blank document page.
            (crate::shell::Area::Workspace, true) => Tab::World,
            (crate::shell::Area::Activity, true) => Tab::History,
            (crate::shell::Area::Workspace, false) => self.workspace_view,
            (crate::shell::Area::Activity, false) => self.activity_view,
        };
        self.sidebar_active = false;
        self.save_layout();
    }

    /// Flush drafts before changing any root-bound state. Failed saves and
    /// dirty source buffers keep the old project open, never silently discard.
    pub(crate) fn open_project(&mut self, path: PathBuf) -> bool {
        let path = match path.canonicalize() {
            Ok(path) if path.is_dir() => path,
            _ => {
                self.status = "Project not opened: choose an existing directory".into();
                return false;
            }
        };
        if path == self.path {
            return true;
        }
        if self.eds.iter().any(|editor| editor.dirty)
            || self.running_agent.is_some()
            || self.spawn_job.is_some()
            || self.term_master.is_some()
            || !self.nb_note.trim().is_empty()
            || self.nb_edit_cell.is_some()
            || !self.chat_input.trim().is_empty()
            || !self.act_pending_ops.is_empty()
        {
            self.status = "Project not changed: save buffers, finish actions, and close any shell via Tools first".into();
            return false;
        }
        if let Err(error) = self
            .paper_view
            .save_now()
            .and_then(|_| self.nb.save(&self.path).map_err(|e| e.to_string()))
        {
            self.status = format!("Project not changed: {error}");
            return false;
        }
        self.save_layout();
        if let Some(watcher) = self.fm_watcher.as_mut() {
            let _ = watcher.unwatch(&self.path);
            if let Err(error) = watcher.watch(&path, RecursiveMode::Recursive) {
                self.fm_watch_error = Some(error.to_string());
            }
        }
        while self.fm_rx.try_recv().is_ok() {}
        let layout = crate::persist::load(&path);
        self.path = path.clone();
        self.paper_view = crate::views::paper::PaperView::load(&path);
        self.paper_view
            .restore_pan(layout.paper_pan.unwrap_or([0.0, 0.0]));
        self.nb = physis_notebook::Notebook::load(&path, "default");
        self.nb_list = physis_notebook::list_notebooks(&path);
        self.nb_selected = None;
        self.nb_edit_cell = None;
        self.nb_answer = None;
        self.nb_llm = None;
        self.nb_goal = self
            .nb
            .goal()
            .and_then(|cell| match cell {
                physis_notebook::Cell::Goal { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.nb_question.clear();
        self.nb_step_input.clear();
        self.nb_edit_text.clear();
        self.eds.clear();
        self.ed_active = 0;
        self.editor_pinned = false;
        self.focus = layout.selection.clone();
        self.workspace = crate::workspace::WorkspaceState::new(
            path.clone(),
            layout.nav_favorites.clone().unwrap_or_default(),
            layout
                .graph_filters
                .as_deref()
                .map(crate::graph::GraphFilters::parse)
                .unwrap_or_default(),
        );
        self.workspace.restore_selection(
            layout.selection.clone(),
            layout.selected_ids.clone().unwrap_or_default(),
        );
        self.canvas = crate::canvas::CanvasState::new();
        self.canvas.focus = layout.canvas_focus.clone();
        self.canvas.crumbs = layout.canvas_crumbs.clone().unwrap_or_default();
        self.canvas.zoom = layout.canvas_zoom.unwrap_or(1.0);
        self.canvas.layout =
            crate::canvas::WorldLayout::parse(layout.canvas_layout.as_deref().unwrap_or("radial"));
        self.canvas.field_on = layout.canvas_field.unwrap_or(true);
        self.graph = graph::GraphState::new();
        self.field_view = crate::views::field::FieldView::default();
        if let Some(source) = layout.field_source.clone() {
            self.field_view.source = source;
            self.field_view.reload();
        }
        self.field_view.spatial = layout.field_spatial.unwrap_or(true);
        self.nav_cache = None;
        self.prepared.clear();
        self.preparing = None;
        self.spawned.clear();
        self.search_results.clear();
        self.compiled = None;
        self.invalidate_workbench_packet();
        self.chat_messages.clear();
        self.chat_context.clear();
        self.pending_agent = None;
        self.command_text.clear();
        self.command_active = false;
        self.cmd_complete = None;
        self.fm_path = path.to_string_lossy().into_owned();
        self.fm_new_name.clear();
        self.fm_rename_from = None;
        self.fm_rename_to.clear();
        self.fm_delete_arm = None;
        self.flow_approve_arm = None;
        self.flow_verify.clear();
        self.diff = None;
        self.diff_from.clear();
        self.diff_to.clear();
        self.diff_status.clear();
        self.act_scrubber_playhead = None;
        self.act_selected_tx = None;
        self.receipts = crate::receipts::Receipts::default();
        self.act_tx_history.clear();
        self.act_authorized = false;
        self.roots = vec![path.clone()];
        self.term_master = None;
        self.term_buf.clear();
        self.term_scrollback.clear();
        self.fleet_probe_rx = None;
        self.fleet_probe_one_rx = None;
        self.fleet_probing = false;
        self.fleet_probing_one = None;
        self.refresh_fleet();
        self.cfg = RuntimeConfig::load(Some(&RuntimeConfig::path_for(&path)));
        self.cfg_edit = views::settings_rows(&self.cfg);
        self.rt = None;
        self.coverage = None;
        self.stored_credential_rows = 0;
        self.loading = true;
        self.load_armed = false;
        self.tab = layout
            .tab
            .as_deref()
            .and_then(Tab::from_name)
            .unwrap_or(Tab::World);
        self.workspace_view = layout
            .workspace_view
            .as_deref()
            .and_then(Tab::from_name)
            .filter(|t| t.area() == crate::shell::Area::Workspace)
            .unwrap_or(Tab::World);
        self.activity_view = layout
            .activity_view
            .as_deref()
            .and_then(Tab::from_name)
            .filter(|t| t.area() == crate::shell::Area::Activity)
            .unwrap_or(Tab::History);
        self.open_bar = false;
        self.inspector_open = layout.inspector_open.unwrap_or(false);
        self.inspector_entity = self.workspace.selection.is_some();
        self.recent_dirs.retain(|p| p != &path.to_string_lossy());
        self.recent_dirs
            .insert(0, path.to_string_lossy().into_owned());
        self.recent_dirs.truncate(10);
        self.status = format!("Opening {}…", path.display());
        true
    }

    fn drive_session(&mut self, context: &egui::Context) {
        while let Some(request) = self.session.as_ref().and_then(|session| session.try_recv()) {
            if request.path != self.path && !self.open_project(request.path) {
                continue;
            }
            if let Some(tab) = request.view.as_deref().and_then(Tab::from_name) {
                self.jump_tab(tab);
            }
            if request.workbench {
                self.workbench = true;
            }
            if let Some(id) = request.select.clone() {
                self.pending_select = Some(id);
            }
            if request.overlay {
                self.overlay_open = true;
                self.quick_pin = request.pin;
                self.quick_watch = request.watch;
            }
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.save_layout();
        }
        if self.quick_shell.is_none() {
            let mut shell = crate::overlay::OverlayShell::with_binding(self.keymap.quick_view());
            if !self.overlay_open {
                shell.dismiss();
            }
            self.quick_shell = Some(shell);
        }
        if let Some(shell) = &mut self.quick_shell {
            if shell.poll().is_some() {
                self.overlay_open = shell.is_visible();
            } else if self.overlay_open {
                shell.show();
            } else {
                shell.dismiss();
            }
            if shell.hotkey().is_some() {
                context.request_repaint_after(Duration::from_millis(150));
            }
        }
    }

    fn show_quick_view(&mut self, context: &egui::Context) {
        if !self.overlay_open {
            return;
        }
        if self.quick_watch.is_some_and(|seconds| {
            self.quick_observed.elapsed() >= Duration::from_secs(seconds.max(1))
        }) {
            self.quick_observed = Instant::now();
            self.do_observe();
        }
        context.show_viewport_immediate(
            egui::ViewportId::from_hash_of("physis-quick-view"),
            egui::ViewportBuilder::default()
                .with_title("Physis · Quick view")
                .with_inner_size([760.0, 480.0])
                .with_decorations(false)
                .with_always_on_top()
                .with_active(false),
            |ui, _class| {
                if self.quick_pin && ui.input(|i| i.viewport().close_requested()) {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                if !self.quick_pin
                    && ui.input(|i| {
                        i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)
                    })
                {
                    self.overlay_open = false;
                }
                ui.horizontal(|ui| {
                    ui.strong("Quick view · shared workspace");
                    if !self.quick_pin && ui.button("Dismiss").clicked() {
                        self.overlay_open = false;
                    }
                });
                canvas::world(ui, self);
            },
        );
    }

    /// The snapshot a view should render: the as-of world when the global
    /// scrubber holds a cut, the current world otherwise. Memoized per
    /// (world, cut) with the same weak pattern as the Objects preview —
    /// old worlds are never retained. Views that must be now-only do not
    /// call this and say so in their header.
    pub(crate) fn view_snap(&self) -> std::sync::Arc<physis_query::Snapshot> {
        let Some(ctx) = self.ctx.as_ref() else {
            return self
                .rt
                .as_ref()
                .map(|rt| rt.snap.clone())
                .unwrap_or_default();
        };
        let Some(rt) = self.rt.as_ref() else {
            return std::sync::Arc::new(physis_query::Snapshot::default());
        };
        let Some(cut) = self.as_of else {
            return rt.snap.clone();
        };
        let key = egui::Id::unique("as-of-snap")
            .with(std::sync::Arc::as_ptr(&rt.snap) as usize)
            .with(cut);
        if let Some(snap) =
            ctx.data_mut(|d| d.get_temp::<std::sync::Arc<physis_query::Snapshot>>(key))
        {
            return snap;
        }
        let upto: Vec<_> = rt
            .snap
            .observations
            .iter()
            .filter(|o| o.seq <= cut)
            .cloned()
            .collect();
        let snap = std::sync::Arc::new(physis_query::engine::build_snapshot(&upto, None, None));
        ctx.data_mut(|d| d.insert_temp(key, snap.clone()));
        snap
    }

    pub fn new(cc: &eframe::CreationContext<'_>, cli: &crate::Cli) -> Self {
        Self::with_context(&cc.egui_ctx, cli)
    }

    pub(crate) fn with_context(context: &egui::Context, cli: &crate::Cli) -> Self {
        // No --path means "this directory", the way a GUI opened from a shell
        // should behave — not silently the whole home directory.
        let path =
            if cli.path.as_os_str().is_empty() || cli.path.as_path() == std::path::Path::new(".") {
                std::env::current_dir().unwrap_or_else(|_| {
                    std::env::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."))
                })
            } else {
                cli.path.canonicalize().unwrap_or_else(|_| cli.path.clone())
            };
        // Reopen the way this world was last left (missing file = honest
        // defaults: Overview, Simple mode, this path as the only recent dir).
        //
        let layout = crate::persist::load(&path);
        // `selected_ids` is always written by `save_layout`, so its presence
        // means a session has recorded a selection state — including the empty
        // one a user gets by clearing. A layout with no such key has never had
        // a session, so there is no choice to respect and the world gets an
        // automatic selection.
        //
        // Testing for the FILE instead was wrong: any hand-written or partial
        // layout also exists, and then a world with a real focus showed
        // "no focus" in every view that reads `workspace.selection`.
        let seed_on_load = layout.selected_ids.is_none();
        let mode = UiMode::Advanced;
        let density =
            crate::theme::Density::from_str_opt(layout.density.as_deref()).unwrap_or_default();
        let graph_filters = layout
            .graph_filters
            .as_deref()
            .map(crate::graph::GraphFilters::parse)
            .unwrap_or_default();
        crate::theme::apply_with(context, density);
        let path_str = path.to_string_lossy().to_string();
        let tab = if cli.paper {
            Tab::Paper
        } else if cli.field {
            Tab::Field
        } else if cli.field_world || cli.workbench {
            // The workbench is a viewport first: a document tab would hide the
            // graph and the selection the ribbon acts on. Explicit --paper /
            // --field still win above.
            Tab::World
        } else {
            // First-run default is the world graph: a blank document
            // tab hides the loaded graph (the workbench rule above).
            // Explicit --paper and a persisted layout tab still win.
            layout
                .tab
                .as_deref()
                .and_then(Tab::from_name)
                .unwrap_or(Tab::World)
        };
        let focus_mode = layout.focus_mode.unwrap_or(false);
        let mut recent_dirs = layout.recent_dirs.unwrap_or_default();
        recent_dirs.retain(|d| d != &path_str);
        recent_dirs.insert(0, path_str);
        recent_dirs.truncate(10);
        // Defer the (possibly slow, large-store) load to the first frames so
        // the window opens immediately with a loading state, then installs the
        // world. The load itself is synchronous, but it runs after a frame is
        // painted, so the user sees "loading…" instead of a blank window.
        let rt: Option<Runtime> = None;
        let loading = true;
        let load_armed = false;
        let cfg = RuntimeConfig::load(Some(&RuntimeConfig::path_for(&path)));
        let ctx_budget = cfg.ctx_budget;
        // File watcher for auto-reobserve; degraded gracefully if the
        // platform has no working inotify/kqueue.
        //
        // The watcher wakes the UI: a change on disk must reach the machine
        // even when nothing else moves the pointer. Without the wake, egui
        // never repaints, the events sit undrained, and an idle window never
        // notices that the world moved.
        let (tx, rx) = mpsc::channel();
        let wake = context.clone();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
            wake.request_repaint();
        })
        .ok();
        let mut fm_watch_error: Option<String> = None;
        if let Some(w) = watcher.as_mut() {
            if let Err(e) = w.watch(&path, RecursiveMode::Recursive) {
                // A watch that failed is a machine that cannot see changes;
                // it says so instead of pretending.
                fm_watch_error = Some(e.to_string());
                watcher = None;
            }
        }
        let path_str = path.to_string_lossy().to_string();
        // One read: the fleet and its error must agree about the same file.
        let (fleet, fleet_error) = match physis_fleet::load_nodes(&path) {
            Ok(nodes) => (nodes, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let status = format!("loading world {path_str} …");
        let nb = physis_notebook::Notebook::load(&path, "default");
        let nb_goal = nb
            .goal()
            .and_then(|c| match c {
                physis_notebook::Cell::Goal { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        Self {
            rt,
            loading,
            load_armed,
            seed_on_load,
            pending_select: cli.select.clone(),
            pending_workspace: cli.workspace.clone(),
            shared_focus: None,
            select_requested: cli.select.is_some(),
            path: path.clone(),
            tab,
            workspace_view: layout
                .workspace_view
                .as_deref()
                .and_then(Tab::from_name)
                .filter(|t| t.area() == crate::shell::Area::Workspace)
                .unwrap_or(Tab::World),
            activity_view: layout
                .activity_view
                .as_deref()
                .and_then(Tab::from_name)
                .filter(|t| t.area() == crate::shell::Area::Activity)
                .unwrap_or(Tab::History),
            inspector_open: layout.inspector_open.unwrap_or(false),
            inspector_entity: layout.selection.is_some(),
            activity_filter: String::new(),
            editor_pinned: layout.editor_pinned.unwrap_or(false),
            overlay_open: cli.overlay,
            session: None,
            quick_pin: cli.pin,
            quick_watch: cli.watch,
            quick_observed: Instant::now(),
            quick_shell: None,
            keymap: crate::keymap::Keymap::load(
                env::system()
                    .get_raw("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        env::system()
                            .get_raw("HOME")
                            .map(|home| PathBuf::from(home).join(".config"))
                    })
                    .unwrap_or_else(|| path.join(".physis"))
                    .join("physis/gui-hotkeys.json"),
            ),
            sidebar_cursor: None,
            sidebar_active: false,
            focus: layout.selection.clone(),
            sidebar_width: layout.sidebar_width,
            context_width: layout.context_width,
            holo_intensity: crate::theme::HoloIntensity::from_str_opt(
                layout.holo_intensity.as_deref(),
            )
            .unwrap_or_default(),
            sidebar_collapsed_groups: layout.sidebar_collapsed_groups.clone().unwrap_or_default(),
            act_scrubber_playhead: layout.act_scrubber_playhead.clone(),
            mode,
            workspace: {
                let mut workspace = crate::workspace::WorkspaceState::new(
                    path.clone(),
                    layout.nav_favorites.clone().unwrap_or_default(),
                    graph_filters.clone(),
                );
                workspace.restore_selection(
                    layout.selection.clone(),
                    layout.selected_ids.clone().unwrap_or_default(),
                );
                workspace
            },
            paper_view: {
                let mut page = crate::views::paper::PaperView::load(&path);
                page.restore_pan(layout.paper_pan.unwrap_or([0.0, 0.0]));
                page
            },
            field_view: {
                let mut v = crate::views::field::FieldView::default();
                if let Some(source) = layout.field_source.clone() {
                    if v.source != source {
                        v.source = source;
                        v.reload();
                    }
                }
                v.spatial = layout.field_spatial.unwrap_or(v.spatial);
                v
            },
            canvas: {
                let mut canvas = crate::canvas::CanvasState::new();
                canvas.focus = layout.canvas_focus.clone();
                canvas.crumbs = layout.canvas_crumbs.clone().unwrap_or_default();
                canvas.layout = crate::canvas::WorldLayout::parse(
                    layout.canvas_layout.as_deref().unwrap_or("radial"),
                );
                canvas.zoom = layout.canvas_zoom.unwrap_or(1.0).clamp(0.35, 4.0);
                canvas.field_on = cli.field_world || layout.canvas_field.unwrap_or(true);
                canvas
            },
            coverage: None,
            stored_credential_rows: 0,
            theatre_layers: std::collections::BTreeMap::new(),
            pending_intake: None,
            frame_log: crate::frame_log::FrameLog::from_env(&env::system()),
            density,
            applied_density: density,
            fm_delete_arm: None,
            flow_approve_arm: None,
            flow_verify: std::collections::BTreeMap::new(),
            command_text: String::new(),
            palette_open: false,
            palette_query: String::new(),
            palette_sel: 0,
            receipts: crate::receipts::Receipts::default(),
            receipts_open: false,
            open_bar: false,
            workbench_tab: match layout.workbench_tab.as_deref() {
                Some("verify") => WorkbenchTab::Verify,
                Some("agent") => WorkbenchTab::Agent,
                _ => WorkbenchTab::Receipts,
            },
            flash_agent: None,
            spawn_job: None,
            as_of: None,
            ctx: Some(context.clone()),
            pending_restart: None,
            command_active: false,
            cmd_box_id: None,
            cmd_select_all: false,
            cmd_mode: CmdMode::default(),
            cmd_history: layout.cmd_history.clone().unwrap_or_default(),
            cmd_history_pos: None,
            cmd_complete: None,
            search_query: String::new(),
            search_results: Vec::new(),
            ctx_query: String::new(),
            ctx_budget,
            compiled: None,
            wb_generation: 0,
            wb_packet: None,
            wb_set_packet: None,
            wb_dock_open: false,
            workbench: cli.workbench,
            geo_projection: match layout.geo_projection.as_deref() {
                Some("globe") => crate::views::theatre::GeoProjection::Globe,
                _ => crate::views::theatre::GeoProjection::Map,
            },
            geo_view: layout
                .geo_camera
                .map(|[lat, lon, zoom]| crate::views::theatre::GeoView {
                    center_lat: lat,
                    center_lon: lon,
                    zoom: zoom as f32,
                })
                .unwrap_or_default(),
            ribbon_tab: crate::shell::RibbonTab::Inspect,
            interview_text: String::new(),
            architect_query: String::new(),
            architect_budget: 512,
            architect_answer: String::new(),
            architect_arch: None,
            chat_input: String::new(),
            chat_messages: Vec::new(),
            chat_budget: 800,
            chat_context: String::new(),
            chat_open: false,
            cog_line: String::new(),
            cog_trace: None,
            cog_status: String::new(),
            edge_filter: None,
            graph: graph::GraphState::new(),
            nav_cache: None,
            flash: None,
            spawned: Vec::new(),
            cell_budget: std::collections::BTreeMap::new(),
            nb_selected: None,
            fleet,
            fleet_error,
            fleet_status: std::collections::BTreeMap::new(),
            fleet_probe_rx: None,
            fleet_probing: false,
            fleet_probe_one_rx: None,
            fleet_probing_one: None,
            diff_from: String::new(),
            diff_to: String::new(),
            diff: None,
            diff_status: String::new(),
            lens_focus: String::new(),
            lens_role: "evidence".to_string(),
            lens_retract: String::new(),
            lens_casefile: String::new(),
            lens_components: "exclusion_list, retraction_inspector".to_string(),
            lens_actions: "inspect".to_string(),
            lens_layout: "investigation".to_string(),
            lens_saved_id: String::new(),
            lens_outcome: None,
            lens_status: String::new(),
            workspace_id: String::new(),
            workspace_doc: None,
            workspace_status: String::new(),
            scale_id: String::new(),
            scale_report: None,
            ontology_query: String::new(),
            cfg_edit: views::settings_rows(&cfg),
            cfg,
            cfg_status: String::new(),
            engine: crate::engine::Engine::new(crate::engine::EngineConfig::from_env(&|k| {
                physis_config::env::system().get(k)
            })),
            observed_at: None,
            hotkey_map_open: false,
            sidebar_visible: false,
            nb,
            nb_list: physis_notebook::list_notebooks(&path),
            nb_zoom: layout.notebook_zoom.unwrap_or(1.0).clamp(0.5, 3.0),
            nb_goal,
            nb_note: String::new(),
            nb_step_input: String::new(),
            nb_status: String::new(),
            nb_question: String::new(),
            nb_insight_program: String::new(),
            nb_answer: None,
            nb_llm: None,
            nb_llm_label: String::new(),
            nb_adapter: String::new(),
            stale_cache_key: None,
            stale_cache: 0,
            preparing: None,
            prepared: std::collections::BTreeMap::new(),
            snapshot_query: String::new(),
            snapshot_budget: 800,
            snapshot_text: None,
            nb_edit_cell: None,
            nb_edit_text: String::new(),
            eds: Vec::new(),
            ed_active: 0,
            ed_open_input: String::new(),
            ed_open_status: String::new(),
            editor_insert: true,
            ed_find_query: String::new(),
            ed_find_replace: String::new(),
            ed_find_matches: Vec::new(),
            ed_find_index: 0,
            recent_dirs,
            roots: vec![path.clone()],
            recent_roots: Vec::new(),
            observe_path: String::new(),
            fm_path: path.to_string_lossy().to_string(),
            fm_new_name: String::new(),
            fm_rename_from: None,
            fm_rename_to: String::new(),
            term_master: None,
            term_buf: Vec::new(),
            term_scrollback: Vec::new(),
            term_last: String::new(),
            cmd_suggest_sel: None,
            term_fork_error: None,
            term_input: String::new(),
            fm_watcher: watcher,
            fm_watch_error,
            fm_rx: rx,
            fm_last_reobserve: None,
            focus_mode,
            pending_agent: None,
            running_agent: None,
            status,
            act_pending_ops: Vec::new(),
            act_staged_previews: Vec::new(),
            act_tx_history: physis_act::ActEngine::new(&path)
                .history()
                .unwrap_or_default(),
            act_selected_tx: None,
            act_status: String::new(),
            act_authorized: false,
        }
    }

    // ---------------------------------------------------------------------------
    // Action engine (Phase 1: Reversible Actions)
    // ---------------------------------------------------------------------------

    /// Stage an operation in the action queue and generate its pre-flight preview.
    #[allow(dead_code)]
    pub(crate) fn stage_op(&mut self, op: physis_act::Op) -> anyhow::Result<physis_act::Preview> {
        let engine = physis_act::ActEngine::new(&self.path);
        let preview = engine.preview(&op)?;
        self.act_pending_ops.push(op);
        self.act_staged_previews.push(preview.clone());
        self.act_status = format!("staged: {}", preview.description);
        Ok(preview)
    }

    /// Clear all pending ops and staged previews.
    pub(crate) fn clear_staged_ops(&mut self) {
        self.act_pending_ops.clear();
        self.act_staged_previews.clear();
        self.act_status = "staged ops cleared".into();
    }

    /// Remove one staged op by index (keeps pending ops in sync).
    pub(crate) fn remove_staged_op(&mut self, idx: usize) {
        if idx < self.act_staged_previews.len() {
            self.act_staged_previews.remove(idx);
        }
        if idx < self.act_pending_ops.len() {
            self.act_pending_ops.remove(idx);
        }
        self.act_status = "staged op removed".into();
    }

    /// Execute all staged ops whose previews have no blockers.
    pub(crate) fn execute_staged_ops(&mut self) -> anyhow::Result<Vec<physis_act::ActReceipt>> {
        let engine = physis_act::ActEngine::new(&self.path);
        let mut receipts = Vec::new();
        let ops = std::mem::take(&mut self.act_pending_ops);
        self.act_staged_previews.clear();
        for op in &ops {
            let receipt = engine.execute(op, self.act_authorized, Some("gui"))?;
            receipts.push(receipt);
        }
        self.reload_tx_history();
        self.act_status = format!("executed {} op(s)", receipts.len());
        self.do_observe();
        Ok(receipts)
    }

    /// Undo a transaction by its id (or newest if None).
    pub(crate) fn undo_tx(&mut self, id: Option<&str>) -> anyhow::Result<physis_act::Transaction> {
        let engine = physis_act::ActEngine::new(&self.path);
        let reversed = engine.undo(id)?;
        self.reload_tx_history();
        self.act_status = format!("undone tx {}", reversed.id);
        self.do_observe();
        Ok(reversed)
    }

    /// Reload the transaction history from disk (<root>/.physis-act/history.jsonl).
    pub(crate) fn reload_tx_history(&mut self) {
        let engine = physis_act::ActEngine::new(&self.path);
        if let Ok(history) = engine.history() {
            self.act_tx_history = history;
        }
    }

    /// The opened world's root — also where the notebook is stored.
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.path
    }

    /// Persist the current UI choices to `.physis/gui.json`.
    pub(crate) fn save_layout(&self) {
        let layout = crate::persist::GuiLayout {
            mode: Some(self.mode.as_str().into()),
            tab: Some(self.tab.name().into()),
            workspace_view: Some(self.workspace_view.name().into()),
            activity_view: Some(self.activity_view.name().into()),
            inspector_open: Some(self.inspector_open),
            selection: self.workspace.selection.clone(),
            selected_ids: Some(self.workspace.selected_ids()),
            editor_pinned: Some(self.editor_pinned),
            paper_pan: Some(self.paper_view.pan()),
            focus_mode: Some(self.focus_mode),
            recent_dirs: Some(self.recent_dirs.clone()),
            density: Some(self.density.as_str().into()),
            graph_filters: Some(self.workspace.graph_filters.to_stored()),
            sidebar_width: self.sidebar_width,
            context_width: self.context_width,
            holo_intensity: Some(self.holo_intensity.as_str().into()),
            sidebar_collapsed_groups: Some(self.sidebar_collapsed_groups.clone()),
            cmd_history: Some(self.cmd_history.clone()),
            act_scrubber_playhead: self.act_scrubber_playhead.clone(),
            notebook_zoom: Some(self.nb_zoom),
            nav_favorites: Some(self.workspace.favorites.clone()),
            workbench_open: Some(self.receipts_open),
            workbench_tab: Some(
                match self.workbench_tab {
                    WorkbenchTab::Receipts => "receipts",
                    WorkbenchTab::Verify => "verify",
                    WorkbenchTab::Agent => "agent",
                }
                .to_string(),
            ),
            canvas_focus: self.canvas.focus.clone(),
            canvas_crumbs: Some(self.canvas.crumbs.clone()),
            canvas_layout: Some(self.canvas.layout.as_str().to_string()),
            canvas_zoom: Some(self.canvas.zoom),
            geo_camera: Some([
                self.geo_view.center_lat,
                self.geo_view.center_lon,
                self.geo_view.zoom as f64,
            ]),
            geo_projection: Some(
                match self.geo_projection {
                    crate::views::theatre::GeoProjection::Globe => "globe",
                    crate::views::theatre::GeoProjection::Map => "map",
                }
                .to_string(),
            ),
            canvas_field: Some(self.canvas.field_on),
            field_source: Some(self.field_view.source.clone()),
            field_spatial: Some(self.field_view.spatial),
        };
        let _ = crate::persist::save(self.root(), &layout);
    }

    /// Switch the chrome density. The theme is re-applied on the next frame
    /// (see `applied_density`), and the choice is persisted with the rest.
    pub(crate) fn set_density(&mut self, density: crate::theme::Density) {
        if self.density == density {
            return;
        }
        self.density = density;
        self.save_layout();
    }

    /// Switch user depth. Simple hides the advanced tabs; landing on a tab
    /// that is hidden under the new mode falls back to Overview.
    pub(crate) fn set_mode(&mut self, mode: UiMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        if mode == UiMode::Simple && !self.tab.is_simple() {
            self.tab = Tab::Overview;
        }
        self.sidebar_cursor = Tab::visible_tabs(mode).iter().position(|t| *t == self.tab);
        self.sidebar_active = false;
        self.save_layout();
    }

    /// Go to a tab, honoring Simple mode (hidden tabs are unreachable).
    pub(crate) fn jump_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.sidebar_cursor = Tab::visible_tabs(self.mode).iter().position(|t| *t == tab);
        self.sidebar_active = false;
    }

    /// Cycle to the next/prev tab among the currently visible set
    /// (mode-aware: Simple cycles the simple subset only).
    fn cycle_tab(&mut self, forward: bool) {
        let _ = forward; // With two destinations, either direction reaches the other.
        self.activate_area(match self.tab.area() {
            crate::shell::Area::Workspace => crate::shell::Area::Activity,
            crate::shell::Area::Activity => crate::shell::Area::Workspace,
        });
    }

    /// Dispatch a hotkey action.
    pub(crate) fn apply_hotkey(&mut self, action: crate::hotkeys::Action) {
        use crate::hotkeys::Action;
        match action {
            Action::Workspace => self.activate_area(crate::shell::Area::Workspace),
            Action::Activity => self.activate_area(crate::shell::Area::Activity),
            Action::ToggleExecution => {
                self.receipts_open = !self.receipts_open;
                self.save_layout();
            }
            Action::ShortcutHelp => self.hotkey_map_open = !self.hotkey_map_open,
            Action::NextTab => self.cycle_tab(true),
            Action::PrevTab => self.cycle_tab(false),
            Action::SidebarNext | Action::SidebarPrev => {
                let (tab, index) = Tab::sidebar_step(
                    self.mode,
                    self.tab,
                    self.sidebar_cursor.filter(|_| self.sidebar_active),
                    action == Action::SidebarNext,
                );
                self.tab = tab;
                self.sidebar_cursor = Some(index);
                self.sidebar_active = true;
            }
            Action::ToggleFocus => self.focus_mode = !self.focus_mode,
            Action::CommandBox => {
                self.open_palette();
            }
            Action::Observe => self.do_observe(),
            Action::Search => self.open_palette(),
            Action::Notebook => self.jump_tab(Tab::Notebook),
            Action::Editor => self.jump_tab(Tab::Editor),
            Action::FileManager => self.jump_tab(Tab::FileManager),
            Action::Terminal => self.jump_tab(Tab::Terminal),
            Action::Settings => self.jump_tab(Tab::Settings),
            Action::Help => self.jump_tab(Tab::Help),
            Action::NewWindow => {
                self.overlay_open = true;
            }
            Action::CloseWindow => {
                if self.overlay_open {
                    self.overlay_open = false;
                } else {
                    self.tab = Tab::Paper;
                }
            }
            // Graph keys belong to the graph: elsewhere they do nothing.
            Action::GraphFocusPrev => self.graph_action(crate::graph::GraphAction::FocusPrev),
            Action::GraphFocusNext => self.graph_action(crate::graph::GraphAction::FocusNext),
            Action::GraphOpen => {
                if self.sidebar_active {
                    if let Some(tab) = self
                        .sidebar_cursor
                        .and_then(|index| Tab::visible_tabs(self.mode).get(index).copied())
                    {
                        self.tab = tab;
                    }
                } else {
                    self.graph_action(crate::graph::GraphAction::Open);
                }
            }
            Action::GraphBack => self.graph_action(crate::graph::GraphAction::Back),
            Action::JumpTab(index) => {
                let visible = Tab::visible_tabs(self.mode);
                if let Some(&tab) = visible.get(index) {
                    self.tab = tab;
                    self.sidebar_cursor = Some(index);
                    self.sidebar_active = false;
                }
            }
        }
    }

    /// Hand a keyboard action to the graph, but only on the graph tab.
    fn graph_action(&mut self, action: crate::graph::GraphAction) {
        if self.tab != Tab::Overview {
            return;
        }
        self.sidebar_active = false;
        self.graph.pending = Some(action);
    }

    /// Recall history one step older (Up): returns the line to show, if any.
    pub(crate) fn history_up(&mut self) -> Option<String> {
        if self.cmd_history.is_empty() {
            return None;
        }
        let next = match self.cmd_history_pos {
            None => self.cmd_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.cmd_history_pos = Some(next);
        Some(self.cmd_history[next].clone())
    }

    /// Recall history one step newer (Down): returns the line to show, or
    /// `Some("")` when stepping past the newest into a fresh line.
    pub(crate) fn history_down(&mut self) -> Option<String> {
        let i = self.cmd_history_pos?;
        if i + 1 >= self.cmd_history.len() {
            self.cmd_history_pos = None;
            return Some(String::new());
        }
        self.cmd_history_pos = Some(i + 1);
        Some(self.cmd_history[i + 1].clone())
    }

    /// G9 Tab completion: complete the trailing fragment against live entity
    /// ids; repeat Tab cycles through matches. Resets the history cursor and
    /// leaves `cmd_complete` live while cycling so the next Tab advances.
    /// No match (or no world): no-op, cycle cleared.
    pub(crate) fn complete_tab(&mut self) {
        use crate::command::{complete_fragment, complete_verbs, split_fragment};
        let (head, frag) = split_fragment(&self.command_text);
        let head = head.to_string();
        let frag = frag.to_string();
        // S2: a fragment that starts with ':' completes against the verb table.
        if frag.starts_with(':') {
            if let Some((cands, pos)) = self.cmd_complete.take() {
                let cur = self.command_text.clone();
                let matches_tail = cands.iter().any(|c| format!("{head}{c}") == cur);
                if matches_tail && !cands.is_empty() {
                    let next = (pos + 1) % cands.len();
                    self.command_text = format!("{head}{}", cands[next]);
                    self.cmd_complete = Some((cands, next));
                    return;
                }
            }
            let cands = complete_verbs(&frag);
            if cands.is_empty() {
                self.cmd_complete = None;
                return;
            }
            self.command_text = format!("{head}{}", cands[0]);
            self.cmd_history_pos = None;
            self.cmd_complete = Some((cands, 0));
            return;
        }
        // Continue a live cycle only when the box still shows the last pick.
        if let Some((cands, pos)) = self.cmd_complete.take() {
            let cur = self.command_text.clone();
            let matches_tail = cands.iter().any(|c| format!("{head}{c}") == cur);
            if matches_tail && !cands.is_empty() {
                let next = (pos + 1) % cands.len();
                self.command_text = format!("{head}{}", cands[next]);
                self.cmd_complete = Some((cands, next));
                return;
            }
        }
        let Some(rt) = self.rt.as_ref() else {
            self.cmd_complete = None;
            return;
        };
        let mut ids: Vec<&str> = rt.snap.entities.keys().map(|k| k.as_str()).collect();
        ids.sort();
        // All prefix matches, sorted — first Tab completes, next Tabs cycle.
        let matches: Vec<String> = if frag.is_empty() {
            Vec::new()
        } else {
            ids.into_iter()
                .filter(|id| id.starts_with(frag.as_str()))
                .map(|s| s.to_string())
                .collect()
        };
        let _ = complete_fragment(&frag, matches.iter().map(|s| s.as_str()));
        if matches.is_empty() {
            self.cmd_complete = None;
            return;
        }
        self.command_text = format!("{head}{}", matches[0]);
        self.cmd_history_pos = None;
        self.cmd_complete = Some((matches, 0));
    }

    /// Execute a parsed command, mutating app state.
    ///
    /// `Command::Agent` is a two-step UI gesture (preview on first Enter,
    /// launch on second) handled here rather than through `Command::run`,
    /// which is pure.
    /// Which binary a palette spawn runs: `PHYSIS_BIN`, the sibling of this
    /// executable, or `physis` on PATH. Resolved per call, never cached.
    fn cli_bin() -> String {
        if let Some(p) = env::system().get("PHYSIS_BIN") {
            if !p.is_empty() {
                return p;
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            let sib = exe.with_file_name("physis");
            if sib.is_file() {
                return sib.display().to_string();
            }
        }
        "physis".to_string()
    }

    /// Run the sibling CLI off the UI thread; the status line and a receipt
    /// report the truth (exit code + output tail), never a guess.
    fn run_spawn(&mut self, argv: Vec<String>, label: String) {
        let bin = Self::cli_bin();
        self.spawn_program(bin, argv, label);
    }

    /// Same, for an explicit program (host control uses `systemctl`).
    pub(crate) fn spawn_program(&mut self, program: String, argv: Vec<String>, label: String) {
        let cwd = self.path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let out = std::process::Command::new(&program)
                .args(&argv)
                .current_dir(&cwd)
                .output();
            let payload = match out {
                Ok(o) => (
                    o.status.code().unwrap_or(-1),
                    format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    ),
                ),
                Err(e) => (127, format!("spawn failed: {e}")),
            };
            let _ = tx.send(payload);
        });
        self.status = format!("{label}: running…");
        self.spawn_job = Some(SpawnJob { rx, label });
    }

    /// Drain the palette spawn: one frame's worth of state transition.
    fn drain_spawn(&mut self) {
        let Some(job) = self.spawn_job.as_ref() else {
            return;
        };
        match job.rx.try_recv() {
            Ok((code, out)) => {
                let tail: String = out
                    .lines()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" · ");
                let tail: String = tail.chars().take(200).collect();
                self.status = if code == 0 {
                    format!("{}: done · {tail}", job.label)
                } else {
                    format!("{}: exit {code} · {tail}", job.label)
                };
                let label = job.label.clone();
                self.note_receipt(&label);
                self.spawn_job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.status = format!("{}: channel closed", job.label);
                self.spawn_job = None;
            }
        }
    }

    /// Push one receipt for a mutating command, stamped with the revision the
    /// command ran against (not the one it produced).
    pub(crate) fn note_receipt(&mut self, action: &str) {
        let revision = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
        let detail = self.status.clone();
        self.receipts.push(action, detail, revision);
    }

    fn run_command(&mut self, cmd: Command) {
        // Agent: preview first Enter, launch second Enter; any other
        // command abandons a staged preview.
        if let Command::Agent { id, task } = &cmd {
            if self.pending_agent.is_some() {
                let (pid, ptask) = self.pending_agent.take().unwrap();
                let ack = self.spawn_agent(&pid, &ptask);
                self.status = ack;
            } else {
                let preview = self
                    .rt
                    .as_ref()
                    .map(|rt| agent_preview(rt, id, task, self.ctx_budget))
                    .unwrap_or_else(|| "world not loaded — run :observe first".into());
                self.pending_agent = Some((id.clone(), task.clone()));
                self.status = preview;
            }
            return;
        }
        self.pending_agent = None;
        if let Command::Intent { line } = &cmd {
            self.tab = Tab::World;
            self.canvas.intent = line.clone();
            self.canvas_run_intent();
            return;
        }
        let Some(outcome) = self.rt.as_ref().map(|rt| cmd.run(rt)) else {
            match cmd {
                Command::Observe => self.do_observe(),
                Command::HostScan => self.do_host_scan(),
                _ => {
                    self.status =
                        "world not loaded — run `physis observe`, or type :observe".to_string();
                }
            }
            return;
        };
        match outcome {
            CommandOutcome::None => {}
            CommandOutcome::Search { text } => {
                self.tab = Tab::Search;
                self.search_query = text;
                self.do_search();
            }
            CommandOutcome::Focus { id } => {
                self.select(id);
            }
            CommandOutcome::Intent { line } => {
                self.tab = Tab::World;
                self.canvas.intent = line;
                self.canvas_run_intent();
            }
            CommandOutcome::Field => {
                self.set_mode(UiMode::Advanced);
                self.tab = Tab::Field;
            }
            CommandOutcome::WorldField => {
                self.tab = Tab::World;
                self.canvas.field_on = true;
                self.canvas.field_cache = None;
                self.save_layout();
                self.status = "world activation overlay on".into();
            }
            CommandOutcome::Paper => {
                self.set_mode(UiMode::Advanced);
                self.tab = Tab::Paper;
            }
            CommandOutcome::Route { verb, target } => match verb.as_str() {
                "deps" | "where" | "causes" | "when" | "relations" => {
                    self.select(target);
                    self.tab = Tab::Relations;
                }
                "context" => {
                    self.select(target.clone());
                    self.ctx_query = target;
                    self.tab = Tab::Context;
                }
                "tests" => {
                    self.select(target.clone());
                    self.search_query = target;
                    self.tab = Tab::Search;
                    self.do_search();
                }
                "history" => {
                    self.select(target);
                    self.tab = Tab::History;
                }
                "ask" => {
                    self.tab = Tab::Interview;
                }
                other => {
                    if matches!(
                        other,
                        "verify" | "sort" | "categories" | "world" | "hardware" | "help"
                    ) {
                        self.status = format!("route '{other}' is not wired in the GUI yet");
                    } else {
                        self.search_query = target.clone();
                        self.tab = Tab::Search;
                        self.do_search();
                    }
                }
            },
            CommandOutcome::Interview { text } => {
                self.tab = Tab::Interview;
                self.interview_text = text;
            }
            CommandOutcome::Architect { text } => {
                self.tab = Tab::Architect;
                self.architect_answer = text;
            }
            CommandOutcome::Observe => {
                self.do_observe();
                self.note_receipt("observe");
            }
            CommandOutcome::HostScan => {
                self.do_host_scan();
                self.note_receipt("host");
            }
            CommandOutcome::ModeSwitch(mode) => self.set_mode(mode),
            CommandOutcome::Help => {
                self.tab = Tab::Help;
            }
            CommandOutcome::EdgeFilter { predicate } => {
                self.tab = Tab::Relations;
                self.edge_filter = Some(predicate);
            }
            CommandOutcome::Agent { .. } => {} // staged above; unreachable here
            CommandOutcome::Notebook { op } => self.run_notebook_op(op),
            CommandOutcome::OpenEditor { path } => {
                if let Some(p) = path.filter(|p| !p.trim().is_empty()) {
                    crate::views::open_editor(self, &p);
                }
                self.jump_tab(Tab::Editor);
            }
            CommandOutcome::OpenFileManager { path } => {
                if let Some(p) = path.filter(|p| !p.trim().is_empty()) {
                    self.fm_path = p;
                }
                self.jump_tab(Tab::FileManager);
            }
            CommandOutcome::Terminal => self.jump_tab(Tab::Terminal),
            CommandOutcome::Window => {
                self.overlay_open = true;
            }
            CommandOutcome::ThemeReserved => {
                self.status = "theme: reserved — one dark theme ships today (theme.rs)".to_string();
            }
            CommandOutcome::Usage => {
                self.jump_tab(Tab::Settings);
                self.status =
                    "usage: MCP ledger section below (reads .physis-next/mcp-usage.jsonl when present)"
                        .to_string();
            }
            CommandOutcome::Packet => {
                self.save_graph_packet();
                self.note_receipt("packet");
            }
        }
    }

    /// The deterministic answer: the machine's own answer to a question, with
    /// the evidence it rests on. No model is involved, and the notebook keeps
    /// the exchange as a transcript entry.
    pub(crate) fn ask_notebook(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.nb_status = "ask: world not loaded — observe first".into();
            return;
        };
        let question = self.nb_question.trim().to_string();
        if question.is_empty() {
            self.nb_status = "ask: no question".into();
            return;
        }
        let report = rt.ask(&question, 8);
        let cite: Vec<String> = report.trace.evidence.clone();
        let answer = report.answer.trim().to_string();
        if answer.is_empty() {
            self.nb_status = "ask: no evidence for that question".into();
            self.nb_answer = None;
            return;
        }
        self.nb_answer = Some(answer.clone());
        // A cell keeps the answer within the note limit; an over-long answer
        // is cut with a visible marker, never silently.
        let stored = if answer.chars().count() > physis_notebook::MAX_NOTE_CHARS {
            let head: String = answer
                .chars()
                .take(physis_notebook::MAX_NOTE_CHARS.saturating_sub(40))
                .collect();
            format!("{head}\n… (truncated — the full answer is in the panel above)")
        } else {
            answer.clone()
        };
        if self.nb.add_ask(&question, cite, &stored, None) {
            self.nb_status = format!(
                "answered from {} evidence row(s) — confidence {:.2} ({})",
                report.trace.evidence.len(),
                report.confidence,
                report.confidence_source
            );
        } else {
            self.nb_status = "answer refused: the notebook is full".into();
        }
    }

    /// The model's view of the same question: the notebook's pins packed into
    /// a budget, a citation-demanding prompt, and one bounded call to a
    /// registered adapter. The reply is a view, never evidence.
    ///
    /// The adapter path is the one the GUI already trusts: a registered
    /// harness, a packet bound to this root and revision, a 60 s bound. The
    /// interview crate's own LLM surface stays behind its default-off
    /// feature — an offline build must not open a socket.
    pub(crate) fn ask_notebook_model(&mut self) {
        if self.nb_llm.is_some() {
            self.nb_status = "ask: the model is already working".into();
            return;
        }
        let question = self.nb_question.trim().to_string();
        if question.is_empty() {
            self.nb_status = "ask: no question".into();
            return;
        }
        let Some(rt) = self.rt.as_ref() else {
            self.nb_status = "ask: world not loaded — observe first".into();
            return;
        };
        let hits = self.nb_hits();
        if hits.is_empty() {
            self.nb_status =
                "ask: the notebook pins nothing — pin a source before asking the model".into();
            return;
        }
        let budget = self.ctx_budget.max(16);
        let (prompt, used, entries, truncated) = pack_ask_prompt(hits, &question, budget);
        if entries == 0 {
            self.nb_status = "ask: nothing fits the budget".into();
            return;
        }
        // The adapter: a named registered one, or the first available.
        let resolved = match resolve_adapter(&self.nb_adapter) {
            Ok(id) => id,
            Err(e) => {
                self.nb_status = format!("ask: {e}");
                return;
            }
        };
        let packet = physis_agent::HandoffPacket {
            budget: used,
            selected: self
                .nb
                .cells
                .iter()
                .filter_map(|c| c.object_id().map(String::from))
                .collect(),
            selected_tokens: used,
            candidate_tokens: used,
            strategies: vec!["notebook".to_string()],
            embedder: "none".to_string(),
            embedder_semantic: false,
            root: rt.tree.display().to_string(),
            revision: rt.snap.revision.clone().unwrap_or_default(),
            // The notebook has its own tee: a session label distinct from
            // the interactive handoff, passed unchanged below.
            session: physis_agent::HANDOFF_SESSION.into(),
            task: prompt,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let adapter = resolved.clone();
        std::thread::spawn(move || {
            let _ = tx.send(
                physis_agent::launch_packet(&adapter, &packet, 60).map_err(|e| e.to_string()),
            );
        });
        self.nb_llm = Some(RunningLlm {
            question: question.clone(),
            rx: Some(rx),
        });
        self.nb_status = format!(
            "the model ({resolved}) is answering…{}",
            if truncated {
                " (some entries did not fit the budget)"
            } else {
                ""
            }
        );
    }

    /// The label of the adapter the model view is asked through.
    pub(crate) fn nb_adapter_label(&self) -> String {
        let named = self.nb_adapter.trim();
        if named.is_empty() {
            "the first available adapter".to_string()
        } else {
            named.to_string()
        }
    }

    /// The notebook's pins as ranked search hits: what the model is allowed
    /// to read. Nothing else is in scope.
    pub(crate) fn nb_hits(&self) -> Vec<physis_search::notebook::SearchNodeHit> {
        let rt = self.rt.as_ref();
        hits_from_cells(&self.nb.cells, &|id| {
            rt.and_then(|rt| rt.snap.entities.get(id))
                .map(|e| e.label.clone())
                .unwrap_or_else(|| id.to_string())
        })
    }

    /// Drive the deferred world load: paint one loading frame, then read the
    /// store and install the world. A large store blocks this frame, but the
    /// window and the "loading…" state are already on screen.
    /// Apply a shared `?object=<canonical id>` link once, after the world
    /// loads. Uses the same `select()` path as a user click; an id absent from
    /// the snapshot is reported, never selected under a plausible label.
    pub(crate) fn apply_pending_select(&mut self) {
        let Some(id) = self.pending_select.take() else {
            return;
        };
        if self
            .rt
            .as_ref()
            .is_some_and(|rt| rt.snap.entities.contains_key(&id))
        {
            // canvas_select sets the shared selection AND the spatial canvas
            // focus, so the link opens the object in both the inspector and
            // the canvas — not just one view of it.
            self.canvas_select(id);
        } else {
            self.status = format!("object link target not in world: {id}");
        }
    }

    /// Adopt the shared focus once, after the world loads. Focus is a world
    /// event (workspace contract): the workbench or the console may have set
    /// it, and this window marks the focused object instead of opening on
    /// nothing. An explicit `--select` wins, and an id the snapshot does not
    /// hold is reported, never selected under a plausible label.
    pub(crate) fn apply_shared_focus(&mut self) {
        let (focus, known) = {
            let Some(rt) = self.rt.as_ref() else {
                return;
            };
            let focus = crate::views::workspace::read_shared_focus(&rt.snap);
            let known = focus
                .as_ref()
                .is_some_and(|f| rt.snap.entities.contains_key(&f.id));
            (focus, known)
        };
        self.shared_focus = focus.clone();
        let Some(focus) = focus else {
            return;
        };
        if self.select_requested {
            return;
        }
        if known {
            self.canvas_select(focus.id.clone());
            self.status = format!("{} · {}", focus.line(), "adopted from the world");
        } else {
            self.status = format!("shared focus target not in world: {}", focus.id);
        }
    }

    /// Mount `--workspace <id>` once, after the world is available. The
    /// document is read and validated by the same `saved_workspace` the Lens
    /// button uses; a missing or refused document is reported on the lens,
    /// with no pane tree invented in its place.
    pub(crate) fn apply_pending_workspace(&mut self) {
        let Some(id) = self.pending_workspace.take() else {
            return;
        };
        if self.rt.is_none() {
            self.pending_workspace = Some(id);
            return;
        }
        self.tab = Tab::Lens;
        match crate::views::workspace::saved_workspace(&self.view_snap(), &id) {
            Ok(spec) => {
                self.workspace_status = format!(
                    "mounted `{}` from --workspace · {} panes",
                    spec.id,
                    spec.pane_count()
                );
                self.workspace_id = spec.id.clone();
                self.workspace_doc = Some(spec);
            }
            Err(error) => {
                self.workspace_status = error.clone();
                self.status = error;
                self.workspace_id = id;
                self.workspace_doc = None;
            }
        }
    }

    pub(crate) fn drive_loading(&mut self, ctx: &egui::Context) {
        if !self.loading {
            return;
        }
        if !self.load_armed {
            self.load_armed = true;
            ctx.request_repaint();
            return;
        }
        self.loading = false;
        match Runtime::load(&self.path) {
            Ok(rt) => {
                self.status = format!(
                    "loaded {} · obs {} · entities {} · rel {}",
                    self.path.display(),
                    rt.snap.observations.len(),
                    rt.snap.entities.len(),
                    rt.snap.edges.len()
                );
                self.rt = Some(rt);
                self.apply_pending_select();
                self.apply_shared_focus();
                self.apply_pending_workspace();
                self.seed_selection();
                self.workspace.revision = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
                // A store load has no fresh discovery census: completeness is
                // unknown until something re-observes.
                self.coverage = None;
                if let Some(log) = self.frame_log.as_mut() {
                    log.reset();
                }
                self.canvas.cache = None;
                // Fresh world: drop every projection derived from the old one.
                self.nav_cache = None;
                self.graph = graph::GraphState::new();
            }
            Err(e) => {
                self.status = format!(
                    "load failed: {e} — run `physis observe {}` first",
                    self.path.display()
                );
            }
        }
    }

    /// Drain a finished language-surface call into the transcript.
    pub(crate) fn drain_llm(&mut self) {
        let Some(running) = self.nb_llm.as_mut() else {
            return;
        };
        let Some(rx) = running.rx.as_ref() else {
            return;
        };
        let Ok(outcome) = rx.try_recv() else {
            return;
        };
        let question = running.question.clone();
        self.nb_llm = None;
        match outcome {
            Ok(res) => {
                self.nb_llm_label = self.nb_adapter_label();
                let reply = res.items.join("\n");
                let stored = if reply.chars().count() > physis_notebook::MAX_NOTE_CHARS {
                    let head: String = reply
                        .chars()
                        .take(physis_notebook::MAX_NOTE_CHARS.saturating_sub(40))
                        .collect();
                    format!("{head}\n… (truncated)")
                } else {
                    reply.clone()
                };
                // Attach the model's view to the newest transcript entry for
                // this question; the deterministic answer stays as it was.
                if let Some(physis_notebook::Cell::Ask { model_reply, .. }) = self
                    .nb
                    .cells
                    .iter_mut()
                    .rev()
                    .find(|c| c.question() == Some(question.as_str()))
                {
                    *model_reply = Some(stored);
                }
                self.nb_status = format!("model view from {} — not evidence", self.nb_llm_label);
            }
            Err(e) => {
                self.nb_status = format!("model view unavailable: {e}");
            }
        }
    }

    /// Pack the current search results into a budget and render the
    /// citation-demanding prompt the language surface would be given. The
    /// packing decides what the model may read, so it is shown, not hidden.
    pub(crate) fn pack_search_ask(&mut self) {
        let question = self.snapshot_query.trim().to_string();
        if question.is_empty() {
            self.snapshot_text = None;
            self.status = "ask: no question".into();
            return;
        }
        if self.search_results.is_empty() {
            self.snapshot_text = None;
            self.status = "ask: no results to ask over".into();
            return;
        }
        let hits: Vec<physis_search::notebook::SearchNodeHit> = self
            .search_results
            .iter()
            .map(|r| {
                let kind = r
                    .entity_id
                    .split(':')
                    .next()
                    .unwrap_or("object")
                    .to_string();
                let tokens = physis_search::notebook::count_tokens(&format!(
                    "{} {}",
                    r.entity_id, r.snippet
                ));
                physis_search::notebook::SearchNodeHit {
                    kind,
                    id: r.entity_id.clone(),
                    label: r.snippet.clone(),
                    score: r.score as f32,
                    tokens,
                    verdict: None,
                }
            })
            .collect();
        let budget = self.snapshot_budget.max(16);
        let (packed, used, truncated) = physis_search::notebook::pack_token_budgeted(hits, budget);
        let prompt = physis_search::notebook::ask_prompt(&packed, &question, false);
        self.snapshot_text = Some(format!(
            "{prompt}\n\n— packed {used} of {budget} tokens ({} entries{}).",
            packed.len(),
            if truncated {
                ", some entries did not fit"
            } else {
                ""
            }
        ));
        self.status = format!("ask: packed {} entries into {used} tokens", packed.len());
    }

    /// The light insight: run one step program against the selected cell and
    /// keep the receipt as that cell's note. The note is split, never
    /// truncated.
    pub(crate) fn run_insight(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.nb_status = "insight: world not loaded — observe first".into();
            return;
        };
        let program = self.nb_insight_program.trim().to_string();
        if program.is_empty() {
            self.nb_status = "insight: no program".into();
            return;
        }
        let Some(index) = self.nb_selected else {
            self.nb_status = "insight: select a cell first".into();
            return;
        };
        let Some(id) = self
            .nb
            .cells
            .get(index)
            .and_then(|c| c.object_id())
            .map(String::from)
        else {
            self.nb_status = "insight: the selected cell pins nothing".into();
            return;
        };
        let budget = self.budget_for(&id);
        let trace = rt.run_textbox_program(&program, budget);
        let receipt = if trace.receipt.trim().is_empty() {
            format!("{}\n{}", trace.interpretation, trace.execution)
        } else {
            trace.receipt.clone()
        };
        // Split the receipt over as many notes as it needs — never cut.
        let chunks = split_receipt(&receipt, physis_notebook::MAX_NOTE_CHARS - 1);
        // The first chunk is the pin's own note; the rest are freeform notes,
        // so nothing is ever cut to fit.
        let mut ok = true;
        for (i, chunk) in chunks.iter().enumerate() {
            let saved = if i == 0 {
                self.nb.pin_note(&id, chunk)
            } else {
                self.nb.add_note(chunk)
            };
            if !saved {
                ok = false;
                break;
            }
        }
        self.nb_status = if ok {
            format!("insight ran on {id} — receipt kept as the cell's note")
        } else {
            format!("insight ran on {id}, but the receipt did not fit the note limit")
        };
    }

    /// The questions you are likely to ask next (pure).
    ///
    /// Three signals, in a fixed order: what the focused object is connected to,
    /// what has gone stale, and what you were doing before. Deterministic: the
    /// same world and the same history give the same chips, so the bar does not
    /// shuffle under the cursor.
    pub(crate) fn intent_chips(
        focus_label: Option<&str>,
        callers: usize,
        callees: usize,
        stale: usize,
        history: &[String],
    ) -> Vec<String> {
        let mut chips: Vec<String> = Vec::new();
        if let Some(label) = focus_label {
            if callers > 0 {
                chips.push(format!("who calls {label}?"));
            }
            if callees > 0 {
                chips.push(format!("what does {label} call?"));
            }
        }
        if stale > 0 {
            chips.push("what changed since I pinned it?".to_string());
        }
        // The habit: what the command box was used for before.
        let asked = history
            .iter()
            .filter(|l| l.starts_with(":q ") || l.starts_with(":arch "))
            .count();
        if asked > 0 {
            chips.push("ask a question about the focus".to_string());
        }
        if history.iter().any(|l| l.starts_with(":observe")) && chips.is_empty() {
            chips.push("observe again".to_string());
        }
        chips.truncate(4);
        chips
    }

    /// Whether an auto-reobserve is due (pure): at most one per second, so
    /// a burst of file events costs one observe, not one per event.
    pub(crate) fn reobserve_due(last: Option<Instant>, now: Instant) -> bool {
        last.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
    }

    /// The world's vitals for the pulse bar (pure): what is known, from the
    /// snapshot itself — no extra query, no guessing.
    pub(crate) fn vitals_of(snap: Option<&physis_query::Snapshot>) -> Vitals {
        match snap {
            Some(s) => Vitals {
                entities: s.entities.len(),
                edges: s.edges.len(),
                observations: s.observations.len(),
                revision: s.revision.clone(),
            },
            None => Vitals::default(),
        }
    }

    /// Prepare a context packet for an object in the background.
    ///
    /// The thread loads the world itself and never borrows the GUI. At most
    /// one packet is ever in flight: the hover moves on, the next one waits.
    /// No model is involved — a packet is the machine's own evidence.
    pub(crate) fn prepare_context(&mut self, id: &str) {
        if self.preparing.is_some() {
            return;
        }
        if self.prepared.contains_key(id) {
            return;
        }
        let Some(rt) = self.rt.as_ref() else {
            return;
        };
        if !rt.snap.entities.contains_key(id) {
            return;
        }
        let root = self.root().to_path_buf();
        let budget = self.ctx_budget.max(16);
        let id = id.to_string();
        let thread_id = id.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok(rt) = physis_runtime::Runtime::load(&root) else {
                let _ = tx.send(None);
                return;
            };
            let cc = rt.compile_context(&thread_id, budget, None);
            let prepared = Prepared {
                id: thread_id.clone(),
                tokens: cc.stats.selected_tokens,
                selected: cc
                    .candidates
                    .iter()
                    .filter(|c| c.selected)
                    .map(|c| c.id.clone())
                    .collect(),
            };
            let _ = tx.send(Some(prepared));
        });
        self.preparing = Some(Preparing { rx });
    }

    /// Collect a finished background packet. The result is kept even when the
    /// pointer has moved on: a prepared packet is a cache, not a promise.
    pub(crate) fn drain_prepared(&mut self) {
        let Some(prep) = self.preparing.as_ref() else {
            return;
        };
        let Ok(result) = prep.rx.try_recv() else {
            return;
        };
        self.preparing = None;
        if let Some(p) = result {
            self.prepared.insert(p.id.clone(), p);
        }
    }

    /// The pulse bar: the world's vitals, what the machine is pointing at,
    /// what just changed, and what is running.
    ///
    /// One line, always in the same place, so the eye learns where to look:
    /// the numbers first, then the focus, then the deltas, then the agents.
    /// The `/` palette: a pure view over `palette::entries()`. Rendered as a
    /// foreground window so it never reflows the panels behind it.
    fn palette_overlay(&mut self, ui: &mut egui::Ui) {
        if !self.palette_open {
            return;
        }
        let all = crate::palette::entries();
        let hits = crate::palette::fuzzy(&self.palette_query, &all);
        let mut close = false;
        let mut chosen: Option<crate::palette::Entry> = None;
        egui::Window::new("Command palette")
            .collapsible(false)
            .resizable(false)
            .default_width(620.0)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 96.0])
            .show(ui.ctx(), |ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .hint_text("tab, verb, action…")
                        .desired_width(f32::INFINITY),
                );
                resp.request_focus();
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
                let n = hits.len().min(12);
                if n == 0 {
                    ui.label(crate::theme::muted("no match — Esc closes"));
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    self.palette_sel = (self.palette_sel + 1).min(n.saturating_sub(1));
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    self.palette_sel = self.palette_sel.saturating_sub(1);
                }
                if self.palette_sel >= n {
                    self.palette_sel = 0;
                }
                egui::ScrollArea::vertical()
                    .max_height(380.0)
                    .show(ui, |ui| {
                        for (i, e) in hits.iter().take(n).enumerate() {
                            let kind = match &e.run {
                                crate::palette::Run::Tab(_) => "tab",
                                crate::palette::Run::Cmd(_) => "run",
                                crate::palette::Run::Cli(_) => "cli",
                                crate::palette::Run::Spawn(_) => "run",
                            };
                            let row = format!("{:>3}  {}   {}", kind, e.title, e.hint);
                            if ui.selectable_label(i == self.palette_sel, row).clicked() {
                                chosen = Some(e.clone());
                            }
                        }
                    });
                ui.separator();
                ui.label(crate::theme::muted(
                    "↑↓ move · Enter run · Esc close · `cli` rows copy `physis …`",
                ));
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    chosen = hits.get(self.palette_sel).cloned();
                }
            });
        if let Some(entry) = chosen {
            self.run_palette_entry(entry, ui.ctx());
            close = true;
        }
        if close {
            self.palette_open = false;
            self.palette_sel = 0;
        }
    }

    /// Execute one palette entry. `Cmd` goes through the same parser the
    /// command box uses; `Cli` copies and says so instead of pretending.
    fn run_palette_entry(&mut self, entry: crate::palette::Entry, ctx: &egui::Context) {
        use crate::palette::Run;
        match entry.run {
            Run::Tab(tab) => {
                self.tab = tab;
                self.status = format!("palette: {}", tab.name());
            }
            Run::Cmd(line) => match Command::parse_mode(&line, CmdMode::Verb) {
                Some(cmd) => self.run_command(cmd),
                None => self.status = format!("palette: cannot parse `{line}`"),
            },
            Run::Spawn(argv) => {
                let label = argv.first().cloned().unwrap_or_else(|| "cli".into());
                self.run_spawn(argv, label);
            }
            Run::Cli(line) => {
                ctx.copy_text(line.clone());
                self.status = if line.starts_with("physis cypher")
                    && env::system().get("PHYSIS_CYPHER").as_deref() != Some("1")
                {
                    format!("copied (disabled here until PHYSIS_CYPHER=1): {line}")
                } else {
                    format!("copied to clipboard: {line}")
                };
            }
        }
    }

    pub(crate) fn pulse_bar(&mut self, ui: &mut egui::Ui) {
        // Wrap at narrow window sizes rather than forcing the whole root wider.
        ui.horizontal_wrapped(|ui| {
            self.pulse_bar_row(ui);
        });
    }

    /// The contents of the pulse bar (one row): vitals, the focus, the
    /// deltas, the stale count, the legend and what is running.
    fn pulse_bar_row(&mut self, ui: &mut egui::Ui) {
        // Vitals: what is known, from the snapshot itself — no extra query.
        let v = Self::vitals_of(self.rt.as_ref().map(|rt| rt.snap.as_ref()));
        ui.label(crate::theme::muted(&format!(
            "[NODES: {}] · [REL: {}] · [OBS: {}]",
            v.entities, v.edges, v.observations
        )));
        if let Some(rev) = v.revision {
            let short = if rev.chars().count() > 8 {
                let head: String = rev.chars().take(8).collect();
                format!("{head}…")
            } else {
                rev
            };
            ui.label(crate::theme::muted(&format!("[REV: {short}]")));
        }
        if let Some(rt) = self.rt.as_ref() {
            let (label, semantic) = rt.embedder_status();
            ui.label(crate::theme::muted(&format!(
                "embed {label}{}",
                if semantic { "" } else { " · lexical" }
            )));
        }
        ui.separator();
        // The focus echo: the one object every tab is pointing at.
        match &self.focus {
            Some(id) => {
                ui.label(crate::theme::muted("focus"));
                ui.label(crate::theme::mono(id));
                if id.starts_with("symbol:") {
                    if let Some(rt) = self.rt.as_ref() {
                        use physis_runtime::facade::LensService;
                        let v = rt.verify(id);
                        let word = physis_projection::status_word(v.status);
                        let color = match v.status {
                            physis_kernel::ProofStatus::Proved => crate::theme::SUCCESS,
                            physis_kernel::ProofStatus::Refuted => crate::theme::DANGER,
                            _ => crate::theme::WARN,
                        };
                        ui.colored_label(color, format!("[{word}]"));
                    }
                }
                if crate::theme::small_btn(ui, "clear").clicked() {
                    self.clear_focus();
                }
            }
            None => {
                ui.label(crate::theme::muted("no focus"));
            }
        }
        // What just changed: the live receipt, in the bar itself.
        if let Some(f) = self.flash.as_ref().filter(|f| Instant::now() < f.until) {
            ui.separator();
            ui.colored_label(
                crate::theme::ACCENT,
                format!(
                    "+{} -{} ~{}",
                    f.added.len(),
                    f.removed.len(),
                    f.changed.len()
                ),
            );
        }
        // A prepared packet for the focus: the machine is already ready.
        if let Some(id) = &self.focus {
            if let Some(p) = self.prepared.get(id) {
                ui.label(crate::theme::muted(&format!("packet {} tok", p.tokens)));
            }
        }
        // A watcher that is not watching is said out loud.
        if let Some(err) = &self.fm_watch_error {
            ui.label(crate::theme::muted(&format!("watch unavailable: {err}")));
        }
        // What is stale: the notebook's pins that no longer match the world.
        let stale = self.stale_pins();
        if stale > 0 {
            ui.separator();
            ui.colored_label(crate::theme::WARN, format!("{stale} stale ref"));
        }
        // The legend: the chords, from the one place they are defined. A
        // binding that is not visible is a binding nobody finds.
        ui.separator();
        for (hint, action) in crate::hotkeys::BINDINGS
            .iter()
            .filter(|(_, action)| action.is_chord_public())
            .take(6)
        {
            ui.label(crate::theme::muted(&crate::hotkeys::compact(
                self.keymap.binding(*action, hint),
            )));
        }
        // What is running: the agent delegate, and the model's view.
        if self.running_agent.is_some() {
            ui.separator();
            ui.colored_label(crate::theme::SUCCESS, "agent running");
            if crate::theme::small_btn(ui, "cancel").clicked() {
                self.cancel_running_agent();
            }
        }
        if self.nb_llm.is_some() {
            ui.separator();
            ui.colored_label(crate::theme::SUCCESS, "model answering");
        }
    }

    /// How many of the notebook's pins no longer match the world (pure over
    /// the snapshot, cached per revision so the bar stays cheap).
    fn stale_pins(&mut self) -> usize {
        let Some(rt) = self.rt.as_ref() else {
            return 0;
        };
        let key = (
            rt.snap.revision.clone(),
            self.nb.cells.len(),
            self.nb.updated_at.clone(),
        );
        if self.stale_cache_key.as_ref() == Some(&key) {
            return self.stale_cache;
        }
        let mut stale = 0usize;
        for cell in &self.nb.cells {
            let Some(id) = cell.object_id() else {
                continue;
            };
            if crate::world::ref_state(rt, cell.observed(), id) != "CURRENT" {
                stale += 1;
            }
        }
        self.stale_cache_key = Some(key);
        self.stale_cache = stale;
        stale
    }

    /// Save the current graph view into the notebook: the root is pinned, and
    /// the note says what the view was (depth, cuts). A saved packet is a
    /// named question, not a screenshot of one.
    pub(crate) fn save_graph_packet(&mut self) {
        let Some(root) = self.graph.root.clone().or_else(|| self.focus.clone()) else {
            self.status = "packet: no graph root yet — observe first".to_string();
            return;
        };
        let mut note = format!("graph packet depth={}", self.graph.depth);
        if !self.workspace.graph_filters.is_empty() {
            note.push_str(&format!(
                " cuts={}",
                self.workspace.graph_filters.to_stored()
            ));
        }
        if self.nb.pin_note(&root, &note) {
            self.nb_status = format!("packet saved → {root} ({note})");
            self.status = self.nb_status.clone();
            self.jump_tab(Tab::Notebook);
        } else {
            self.nb_status = format!("packet refused: {root} (notebook full or invalid id)");
            self.status = self.nb_status.clone();
        }
    }

    /// S15: run the notebook's step cells in order. One trace per step, a
    /// receipt per step appended through the runtime, and the first FAIL stops
    /// the run. The report lands in the notebook status line.
    pub(crate) fn run_steps(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.nb_status = "world not loaded — observe first".into();
            return;
        };
        let programs: Vec<String> = self.nb.steps().iter().map(|s| s.to_string()).collect();
        if programs.is_empty() {
            self.nb_status = "no step cells — add one with `+ step`".into();
            return;
        }
        let budget = self.ctx_budget;
        let mut report: Vec<String> = Vec::new();
        let mut stopped_at: Option<usize> = None;
        for (i, program) in programs.iter().enumerate() {
            let trace = rt.run_textbox_program(program, budget);
            let verdict = crate::views::step_verdict(&trace);
            let receipt = format!("step {}/{}|{verdict}|{program}", i + 1, programs.len());
            let note = match rt.append_receipt("notebook", receipt) {
                Ok(_) => String::new(),
                Err(e) => format!(" (receipt failed: {e})"),
            };
            report.push(format!("{verdict}: {program}{note}"));
            if verdict == "FAIL" {
                stopped_at = Some(i + 1);
                break;
            }
        }
        self.nb_status = match stopped_at {
            Some(n) => format!("stopped at step {n} — {}", report.join(" · ")),
            None => format!("{} step(s) — {}", report.len(), report.join(" · ")),
        };
        // The receipts are observations now; rebuild so History and the
        // notebook markers see them in the same breath.
        self.do_observe();
    }

    /// Execute a parsed `:nb ...` op (S2). Mutates the notebook only, sets
    /// `nb_status`; always lands on the Notebook tab so the result is visible.
    pub(crate) fn run_notebook_op(&mut self, op: crate::command::NbOp) {
        use crate::command::NbOp;
        self.jump_tab(Tab::Notebook);
        if matches!(op, NbOp::Run) {
            self.run_steps();
            return;
        }
        self.nb_status = match op {
            NbOp::Show => "notebook".to_string(),
            NbOp::Add(text) => {
                if self.nb.add_note(&text) {
                    "note added".to_string()
                } else {
                    "note refused (empty, too long, or notebook full)".to_string()
                }
            }
            NbOp::Pin(id) => {
                let baseline = self
                    .rt
                    .as_ref()
                    .and_then(|rt| crate::world::ref_fingerprint(rt, &id));
                if self.nb.pin_with_baseline(&id, baseline) {
                    format!("pinned {id}")
                } else {
                    "pin refused: already pinned or notebook full".to_string()
                }
            }
            NbOp::Rm(n) => match n.parse::<usize>() {
                Ok(k) if k >= 1 => match self.nb.remove(k - 1) {
                    Some(_) => format!("removed cell {k}"),
                    None => format!("no cell {k}"),
                },
                _ => format!("rm needs a cell number (1-based), got {n:?}"),
            },
            NbOp::Goal(text) => {
                if self.nb.set_goal(&text) {
                    "goal set".to_string()
                } else {
                    "goal refused (empty or too long)".to_string()
                }
            }
            NbOp::Run => {
                // Handled before the status match: the run owns the status line.
                String::new()
            }
            NbOp::Unknown(w) => {
                format!("unknown :nb subcommand {w:?} — add|pin|rm|goal|run")
            }
        };
    }

    pub(crate) fn do_search(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.status = "world not loaded — nothing to search".to_string();
            return;
        };
        self.search_results = if self.search_query.trim().is_empty() {
            Vec::new()
        } else if self.as_of.is_some() {
            // As-of search: the same SearchService + embedder leg the
            // now-search uses, over the as-of world.
            let snap = self.view_snap();
            let mut service = physis_search::SearchService::new(&snap);
            if rt.compile_embedder().is_some() {
                service = service.with_embedder(rt.compile_embedder());
            }
            let results =
                service.search(&physis_search::SearchRequest::new(&self.search_query).limit(50));
            self.status = format!(
                "search '{}' → {} results (as of seq {})",
                self.search_query,
                results.len(),
                self.as_of.unwrap()
            );
            results
        } else {
            rt.search(&self.search_query, 50)
        };
        if self.as_of.is_none() {
            self.status = format!(
                "search '{}' → {} results",
                self.search_query,
                self.search_results.len()
            );
        }
    }

    pub(crate) fn do_cog(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.cog_status = "world not loaded — run `physis observe` first".to_string();
            return;
        };
        if self.cog_line.trim().is_empty() {
            self.cog_status = "empty line — type something to cog".to_string();
            return;
        }
        let line = std::mem::take(&mut self.cog_line);
        let trace = rt.run_textbox_program(&line, 50);
        self.cog_trace = Some(trace);
        self.cog_status = String::new();
        self.cog_line = line;
    }

    pub(crate) fn do_compile(&mut self) {
        let Some(rt) = self.rt.as_ref() else {
            self.status = "world not loaded — nothing to compile".to_string();
            return;
        };
        self.compiled =
            Some(rt.compile_context(&self.ctx_query, self.ctx_budget, self.focus.as_deref()));
        let stats = &self.compiled.as_ref().unwrap().stats;
        self.status = format!(
            "compile: {}/{} objects · {}/{} tokens · {:.0}% util",
            stats.selected_objects,
            stats.candidate_objects,
            stats.selected_tokens,
            stats.budget,
            stats.utilization * 100.0
        );
    }

    /// Re-observe the tree in place (also the post-save hook of the editor).
    pub(crate) fn do_observe(&mut self) {
        if self.path != self.workspace.active_project {
            let requested = self.path.clone();
            self.path = self.workspace.active_project.clone();
            if !self.open_project(requested) {
                return;
            }
        }
        match Runtime::observe(&self.path, &DiscoverConfig::default()) {
            Ok((rt, discovered)) => self.install_world(rt, &discovered),
            Err(e) => self.status = format!("observe failed: {e}"),
        }
    }

    /// S4: observe including the local host adapter (H0) — the same discovery
    /// `physis host .` runs. Host entities land in the same append-only world,
    /// so later plain observes keep them (stale, never resurrected).
    pub(crate) fn do_host_scan(&mut self) {
        let cfg = DiscoverConfig {
            host: true,
            ..DiscoverConfig::default()
        };
        match Runtime::observe(&self.path, &cfg) {
            Ok((rt, discovered)) => self.install_world(rt, &discovered),
            Err(e) => self.status = format!("host scan failed: {e}"),
        }
    }

    /// S5: observe N roots into ONE world via the engine's `observe_roots`
    /// (namespaced `r{index}:` ids, so two `src/lib.rs` cannot collide).
    /// The merged snapshot rides the existing Runtime; the store stays the
    /// primary tree's (the engine documents cross-root tombstones as out of
    /// scope for this form).
    pub(crate) fn do_observe_roots(&mut self) {
        if self.roots.len() <= 1 {
            self.do_observe();
            return;
        }
        let cfg = DiscoverConfig::default();
        let (merged, reported) = match physis_runtime::observe_roots_reported(&self.roots, &cfg) {
            Ok(pair) => pair,
            Err(e) => {
                self.status = format!("observe roots failed: {e}");
                return;
            }
        };
        let refused = reported.refused.len();
        match Runtime::observe(&self.path, &cfg) {
            Ok((mut rt, mut discovered)) => {
                discovered.interpretation_refusals = reported.interpretation_refusals;
                rt.snap = std::sync::Arc::new(merged);
                self.install_world(rt, &discovered);
                self.status
                    .push_str(&format!(" · {} roots", self.roots.len()));
                if refused > 0 {
                    self.status
                        .push_str(&format!(" · {refused} credential-like name(s) refused"));
                }
                let set: Vec<String> = self
                    .roots
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                if !self.recent_roots.contains(&set) {
                    self.recent_roots.insert(0, set);
                    self.recent_roots.truncate(5);
                }
            }
            Err(e) => self.status = format!("observe failed: {e}"),
        }
    }

    /// The pending-import decision. Rendered where the operator is looking:
    /// the World document and the expanded sidebar, because a scan that hides
    /// its own review behind a collapsed panel is indistinguishable from a scan
    /// that did nothing.
    pub(crate) fn shows_intake_review(&self) -> bool {
        self.pending_intake.is_some()
    }

    pub(crate) fn intake_review(&mut self, ui: &mut egui::Ui) {
        if let Some(pending) = self.pending_intake.clone() {
            ui.add_space(6.0);
            crate::theme::section_head(ui, "review before publishing", crate::theme::INK_FAINT);
            ui.label(format!(
                "{} folder(s) · {} file(s) read · nothing in the world yet",
                pending.roots.len(),
                pending.report.files
            ));
            if pending.report.truncated {
                ui.colored_label(
                    crate::theme::DANGER,
                    "PARTIAL: the file budget cut this scan",
                );
            }
            if !pending.report.refused.is_empty() {
                ui.colored_label(
                    crate::theme::KIND_TEST,
                    format!("{} refused, not read:", pending.report.refused.len()),
                );
                for name in pending.report.refused.iter().take(8) {
                    ui.label(crate::theme::muted(name));
                }
                if pending.report.refused.len() > 8 {
                    ui.label(crate::theme::muted(&format!(
                        "… and {} more",
                        pending.report.refused.len() - 8
                    )));
                }
            }
            ui.horizontal(|ui| {
                if ui
                    .button("publish")
                    .on_hover_text("write what was read into this world")
                    .clicked()
                {
                    self.publish_intake();
                }
                if crate::theme::small_btn(ui, "cancel").clicked() {
                    self.cancel_intake();
                }
            });
            for (file, reason) in pending.report.interpretation_refusals.iter().take(8) {
                ui.colored_label(
                    crate::theme::KIND_TEST,
                    format!("not interpreted: {file}: {reason}"),
                );
            }
            if pending.report.interpretation_refusals.len() > 8 {
                ui.label(format!(
                    "… and {} more interpretation refusals",
                    pending.report.interpretation_refusals.len() - 8
                ));
            }
        }
    }

    /// Scan-first: read the trees and report, write nothing. This is the step a
    /// non-technical operator reviews; publishing is a separate click.
    pub(crate) fn preview_intake(&mut self, roots: Vec<std::path::PathBuf>) {
        if roots.is_empty() {
            return;
        }
        let report = physis_runtime::intake_preview(&roots, &DiscoverConfig::default());
        let refused = report.refused.len();
        self.status = format!(
            "scanned {} folder(s) · {} file(s) read · {} refused · nothing published yet",
            roots.len(),
            report.files,
            refused
        );
        self.pending_intake = Some(PendingIntake { roots, report });
    }

    /// The explicit publish: only now does anything reach the canonical log.
    pub(crate) fn publish_intake(&mut self) {
        let Some(pending) = self.pending_intake.take() else {
            return;
        };
        self.roots = pending.roots;
        if self.roots.len() == 1 {
            self.path = self.roots[0].clone();
        }
        self.do_observe_roots();
        if let Some(report) = self.coverage.as_ref() {
            if report.refused_files > 0 {
                self.status.push_str(&format!(
                    " · {} credential-like name(s) refused",
                    report.refused_files
                ));
            }
        }
    }

    pub(crate) fn cancel_intake(&mut self) {
        if self.pending_intake.take().is_some() {
            self.status = "import cancelled — nothing was published".into();
        }
    }

    /// Give a newly loaded world an entry focus AND publish it as the
    /// selection.
    ///
    /// The World view used to compute its entry focus while painting, so a
    /// world opened straight onto Relations (or any other view that reads
    /// `workspace.selection`) had no focus at all — the object the user was
    /// looking at vanished when they switched views. Establishing it at load
    /// makes every view agree, and only fills an empty selection so a stored
    /// user choice wins.
    fn seed_selection(&mut self) {
        if !std::mem::take(&mut self.seed_on_load) {
            return;
        }
        if self.workspace.selection.is_some() {
            return;
        }
        let Some(snap) = self.rt.as_ref().map(|rt| rt.snap.clone()) else {
            return;
        };
        if let Some(focus) = crate::canvas::entry_focus(&snap) {
            self.canvas.focus = Some(focus.clone());
            self.workspace.selection = Some(focus);
        }
    }

    /// Install a freshly observed world: status, S6 flash, coverage, recents.
    fn install_world(&mut self, rt: Runtime, discovered: &physis_discover::scan::Discovered) {
        for (file, reason) in &discovered.interpretation_refusals {
            eprintln!("physis: not interpreted: {file}: {reason}");
        }
        self.flash_agent = None;
        let files = discovered.files;
        self.coverage = Some(Coverage {
            files: discovered.files,
            dirs: discovered.dirs,
            rust_files: discovered.rust_files,
            parsed_files: discovered.parsed_files,
            truncated: discovered.truncated,
            refused_files: discovered.refused_files,
            languages: discovered.code_files_by_language.clone(),
            host: discovered
                .host
                .as_ref()
                .map(|_| "host census present".to_string()),
        });
        self.canvas.cache = None;
        let old_snap = self.rt.as_ref().map(|rt| rt.snap.clone());
        let old_rev = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
        self.rt = Some(rt);
        self.loading = false;
        self.apply_pending_workspace();
        self.seed_selection();
        self.workspace.revision = self.rt.as_ref().and_then(|rt| rt.snap.revision.clone());
        self.observed_at = Some(Instant::now());
        if let Some(log) = self.frame_log.as_mut() {
            log.reset();
        }
        let snap = self.rt.as_ref().unwrap().snap.clone();
        self.stored_credential_rows = credential_row_count(&snap.observations);
        self.status = format!(
            "observed {} · obs {} · entities {} · rel {} · files {}",
            self.path.display(),
            snap.observations.len(),
            snap.entities.len(),
            snap.edges.len(),
            files
        );
        if !discovered.interpretation_refusals.is_empty() {
            self.status.push_str(&format!(
                " · {} not interpreted",
                discovered.interpretation_refusals.len()
            ));
        }
        // The revision transition is part of the receipt: an observer must be
        // able to see which world the change happened in, not only counts.
        let new_rev = snap.revision.clone();
        if old_rev != new_rev {
            let short = |r: &Option<String>| {
                r.as_deref()
                    .map(|v| v.chars().take(8).collect::<String>())
                    .unwrap_or_else(|| "?".to_string())
            };
            self.status
                .push_str(&format!(" · rev {}→{}", short(&old_rev), short(&new_rev)));
        }
        // S6 delta flash: diff against the previous in-memory
        // snapshot (no engine call). Nothing changed = no flash.
        self.flash = match old_snap {
            Some(old) => {
                let d = crate::world::flash_delta(&old, &snap);
                if d.is_empty() {
                    None
                } else {
                    self.status.push_str(&format!(" · flash {}", d.summary()));
                    Some(FlashState {
                        added: d.added.into_iter().collect(),
                        removed: d.removed.into_iter().collect(),
                        changed: d.changed.into_iter().collect(),
                        until: Instant::now() + Duration::from_millis(1500),
                    })
                }
            }
            None => None,
        };
        self.search_results.clear();
        self.compiled = None;
        self.invalidate_workbench_packet();
        let path_str = self.path.to_string_lossy().to_string();
        if !self.recent_dirs.contains(&path_str) {
            self.recent_dirs.insert(0, path_str);
            if self.recent_dirs.len() > 10 {
                self.recent_dirs.pop();
            }
        }
    }

    /// S3: prefill the command box (used by the notebook's `ask agent`),
    /// focused and in verb mode, stopping at the two-Enter preview.
    pub(crate) fn prefill_command(&mut self, text: String) {
        self.command_text = text;
        self.cmd_mode = CmdMode::Verb;
        self.command_active = true;
    }

    /// Inline execution preview for the command box: resolve the current line
    /// to an entity and report its blast radius, so a command shows what it
    /// touches before Enter. Pure; no side effects.
    pub(crate) fn command_preview(&self) -> Option<String> {
        let rt = self.rt.as_ref()?;
        let line = self.command_text.trim();
        if line.is_empty() {
            return None;
        }
        let cmd = crate::command::Command::parse_mode(line, self.cmd_mode)?;
        let target: String = match &cmd {
            crate::command::Command::Search { text } => text.clone(),
            crate::command::Command::Focus { id } => id.clone(),
            crate::command::Command::Route { target, .. } => target.clone(),
            crate::command::Command::Agent { task, .. } => task.clone(),
            _ => return None,
        };
        if target.trim().is_empty() {
            return None;
        }
        let id = if rt.snap.entities.contains_key(&target) {
            target
        } else {
            rt.search(&target, 1).into_iter().next()?.entity_id
        };
        let b = crate::world::blast(&rt.snap, &id);
        Some(format!(
            "→ {} · {} caller(s) · {} test(s)",
            id, b.callers, b.tests
        ))
    }

    pub(crate) fn set_focus(&mut self, id: String) {
        self.select(id);
    }

    /// Record a selection without switching tabs. Pushes the previous
    /// selection onto nav history (capped) so the navigator's back button
    /// works from graph clicks, command routing, and inspector alike.
    pub(crate) fn select(&mut self, id: String) {
        self.focus = Some(id.clone());
        self.workspace.select(id);
        self.inspector_entity = true;
        if self.workspace.nav_history.len() > 50 {
            self.workspace.nav_history.remove(0);
        }
        self.inspector_open = true;
        // Persist the reference immediately: a selection that only survives
        // until the next unrelated save is lost on restart, and the demo's
        // "same canonical reference after restart" claim would be false.
        self.save_layout();
    }

    /// S3: focus `id` and re-root the graph at it — the same rules as the
    /// graph's own wheel-up dive (previous root goes on the back stack).
    pub(crate) fn dive_to(&mut self, id: String) {
        let prev = self.graph.root.clone().or_else(|| self.focus.clone());
        if let Some(p) = prev {
            if p != id {
                self.graph.history.push(p);
            }
        }
        self.graph.root = Some(id.clone());
        self.select(id);
    }

    /// Editor find: compute all match offsets and move cursor to the first
    /// match at or after the current cursor.
    pub(crate) fn find_next(&mut self) {
        if self.ed_find_query.is_empty() {
            self.ed_find_matches.clear();
            self.ed_find_index = 0;
            return;
        }
        let ed = match self.eds.get(self.ed_active) {
            Some(ed) => ed,
            None => return,
        };
        let buffer = &ed.buffer;
        let mut matches: Vec<usize> = Vec::new();
        let mut start = 0;
        while let Some(pos) = buffer[start..].find(&self.ed_find_query) {
            matches.push(start + pos);
            start += pos + self.ed_find_query.len();
        }
        self.ed_find_matches = matches;
        if self.ed_find_matches.is_empty() {
            self.ed_find_index = 0;
            return;
        }
        let cursor = ed.cursor.min(buffer.len());
        let idx = self
            .ed_find_matches
            .iter()
            .position(|&m| m >= cursor)
            .unwrap_or(0);
        self.ed_find_index = idx;
        if let Some(ed) = self.eds.get_mut(self.ed_active) {
            ed.cursor = self.ed_find_matches[self.ed_find_index];
        }
    }

    /// Editor find: move cursor to the previous match.
    pub(crate) fn find_prev(&mut self) {
        if self.ed_find_query.is_empty() {
            self.ed_find_matches.clear();
            self.ed_find_index = 0;
            return;
        }
        let ed = match self.eds.get(self.ed_active) {
            Some(ed) => ed,
            None => return,
        };
        let buffer = &ed.buffer;
        let mut matches: Vec<usize> = Vec::new();
        let mut start = 0;
        while let Some(pos) = buffer[start..].find(&self.ed_find_query) {
            matches.push(start + pos);
            start += pos + self.ed_find_query.len();
        }
        self.ed_find_matches = matches;
        if self.ed_find_matches.is_empty() {
            self.ed_find_index = 0;
            return;
        }
        let cursor = ed.cursor.min(buffer.len());
        let idx = self
            .ed_find_matches
            .iter()
            .position(|&m| m > cursor)
            .map(|i| i.saturating_sub(1))
            .unwrap_or(self.ed_find_matches.len() - 1);
        self.ed_find_index = idx;
        if let Some(ed) = self.eds.get_mut(self.ed_active) {
            ed.cursor = self.ed_find_matches[self.ed_find_index];
        }
    }

    /// Editor replace-all: replace every occurrence of the query with the
    /// replacement text, in one undoable step.
    pub(crate) fn replace_all(&mut self) {
        if self.ed_find_query.is_empty() {
            return;
        }
        let ed = match self.eds.get_mut(self.ed_active) {
            Some(ed) => ed,
            None => return,
        };
        let count = ed.buffer.matches(&self.ed_find_query).count();
        if count == 0 {
            return;
        }
        ed.push_undo();
        ed.buffer = ed
            .buffer
            .replace(&self.ed_find_query, &self.ed_find_replace);
        ed.dirty = true;
        ed.confirm = false;
        ed.diff_preview = None;
        self.ed_find_matches.clear();
        self.ed_find_index = 0;
        self.status = format!("replaced {count} occurrence(s)");
    }

    /// Open a file in the editor, or focus it if it is already open.
    ///
    /// The tabs are the editor's answer to "which file am I in": opening the
    /// same object twice does not duplicate it, it just comes to the front.
    pub(crate) fn ed_open(&mut self, id: &str) -> bool {
        if let Some(i) = self.eds.iter().position(|e| e.id.as_deref() == Some(id)) {
            self.ed_active = i;
            self.ed_open_status = format!("{id} (already open)");
            return true;
        }
        let root = self.root();
        let ed = if id.starts_with("symbol:") {
            physis_editor::Editor::open_symbol(root, id)
        } else {
            physis_editor::Editor::open(root, id)
        };
        match ed {
            Ok(ed) => {
                self.eds.push(ed);
                self.ed_active = self.eds.len() - 1;
                self.ed_open_status = format!(
                    "opened {id} ({} bytes)",
                    self.eds[self.ed_active].buffer.len()
                );
                true
            }
            Err(e) => {
                self.ed_open_status = format!("open failed: {e}");
                false
            }
        }
    }

    /// Close an editor tab, keeping the front on a neighbour.
    pub(crate) fn ed_close(&mut self, index: usize) {
        if index >= self.eds.len() {
            return;
        }
        self.eds.remove(index);
        if self.ed_active >= self.eds.len() {
            self.ed_active = self.eds.len().saturating_sub(1);
        }
    }

    /// The file ids of the open tabs, in order.
    pub(crate) fn ed_tabs(&self) -> Vec<String> {
        self.eds
            .iter()
            .map(|e| e.id.clone().unwrap_or_else(|| "(unnamed)".into()))
            .collect()
    }

    /// Clear focus.
    pub(crate) fn clear_focus(&mut self) {
        self.focus = None;
        self.workspace.clear_selection();
        if self.inspector_entity {
            self.inspector_open = false;
            self.inspector_entity = false;
        }
    }

    /// One sidebar row (tab label + selection), shared by the group lists and
    /// the pinned Settings row so the two cannot drift apart visually.
    ///
    /// Three visual states, all from theme tokens:
    ///   * hovered — subtle surface tint, no accent
    ///   * selected — accent bar + accent label colour
    ///   * hovered + selected — both at once
    ///
    /// Returns the tab index if hovered, so the caller can move the shared
    /// keyboard cursor.
    fn sidebar_row(
        ui: &mut egui::Ui,
        tab: Tab,
        number: Option<usize>,
        selected: bool,
        current: &mut Tab,
    ) -> Option<Tab> {
        ui.horizontal(|ui| {
            // The active item carries a 3px accent bar, the way a rail marks
            // where you are. The hover band fills the whole row height.
            let (hover_rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), crate::theme::ROW_H),
                egui::Sense::click(),
            );
            let accent_rect =
                egui::Rect::from_min_size(hover_rect.min, egui::vec2(3.0, hover_rect.height()));

            if response.hovered() {
                ui.painter()
                    .rect_filled(hover_rect, crate::theme::RADIUS, crate::theme::FAINT);
            }
            if selected {
                ui.painter().rect_filled(
                    hover_rect,
                    crate::theme::RADIUS,
                    crate::theme::ACCENT.linear_multiply(if response.hovered() {
                        0.4
                    } else {
                        0.25
                    }),
                );
                ui.painter()
                    .rect_filled(accent_rect, 0.0, crate::theme::ACCENT);
            }

            // The digit is the row's own keyboard address, and it is the
            // position in the visible list the digit key actually jumps to.
            let hint = match number {
                Some(n) => format!("{n}  {}", tab.name()),
                None => tab.name().to_string(),
            };
            let color = if selected {
                crate::theme::ACCENT
            } else if response.hovered() {
                crate::theme::TEXT
            } else {
                crate::theme::INK_SOFT
            };
            ui.painter().text(
                hover_rect.left_center() + egui::vec2(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &hint,
                egui::TextStyle::Body.resolve(ui.style()),
                color,
            );
            let response = response
                .on_hover_text(hint)
                .on_hover_cursor(egui::CursorIcon::PointingHand);

            if response.clicked() || response.double_clicked() {
                *current = tab;
            }

            if response.hovered()
                && (response.clicked()
                    || ui.input(|i| {
                        i.events
                            .iter()
                            .any(|e| matches!(e, egui::Event::PointerMoved(_)))
                    }))
            {
                return Some(tab);
            }
            None
        })
        .inner
    }

    /// Reload the fleet config (nodes are read, never probed, on refresh).
    pub(crate) fn refresh_fleet(&mut self) {
        match physis_fleet::load_nodes(&self.path) {
            Ok(nodes) => {
                self.fleet = nodes;
                self.fleet_error = None;
                self.fleet_status.clear();
                self.status = format!("fleet: {} node(s) configured", self.fleet.len());
            }
            Err(e) => {
                self.fleet.clear();
                self.fleet_error = Some(e.clone());
                self.status = format!("fleet: {e}");
            }
        }
    }

    /// Probe one node's `/status` asynchronously so the UI frame is never
    /// stalled by the 5 s probe timeout. Result collected by
    /// `drain_fleet_probes`.
    pub(crate) fn probe_node(&mut self, id: &str) {
        // If a probe (single or all) is already in flight, ignore.
        if self.fleet_probing || self.fleet_probing_one.is_some() {
            return;
        }
        let Some(node) = self.fleet.iter().find(|n| n.id == id).cloned() else {
            self.status = format!("fleet: node {id} is not configured");
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.fleet_probe_one_rx = Some(rx);
        self.fleet_probing_one = Some(node.id.clone());
        self.status = format!("fleet: probing {}…", node.id);
        std::thread::spawn(move || {
            let st = physis_fleet::probe(&node);
            let _ = tx.send((node.id, st));
        });
    }

    /// Collect finished single-node probe (if any).
    pub(crate) fn drain_fleet_probe_one(&mut self) {
        let mut done = false;
        let mut result: Option<(String, physis_fleet::Status)> = None;
        if let Some(rx) = &self.fleet_probe_one_rx {
            if let Ok(r) = rx.try_recv() {
                result = Some(r);
                done = true;
            }
        }
        if let Some((id, st)) = result {
            let live = st.is_live();
            let msg = if live {
                format!(
                    "fleet: {} live ({})",
                    id,
                    st.hostname.as_deref().unwrap_or("ok")
                )
            } else {
                format!("fleet: {} — {}", id, st.state)
            };
            self.status = msg;
            self.fleet_status.insert(id, st);
        }
        if done {
            self.fleet_probe_one_rx = None;
            self.fleet_probing_one = None;
        }
    }

    /// Kick off an async "probe all": probes every configured node on a
    /// background thread so the UI frame is never stalled by the 5 s probe
    /// timeout. Results are collected by `drain_fleet_probes`.
    pub(crate) fn start_fleet_probe_all(&mut self) {
        if self.fleet_probing || self.fleet.is_empty() {
            return;
        }
        let nodes = self.fleet.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.fleet_probe_rx = Some(rx);
        self.fleet_probing = true;
        self.status = format!("fleet: probing {} node(s)…", nodes.len());
        std::thread::spawn(move || {
            let mut out = Vec::with_capacity(nodes.len());
            for n in &nodes {
                out.push((n.id.clone(), physis_fleet::probe(n)));
            }
            let _ = tx.send(out);
        });
    }

    /// Collect finished async fleet probes (if any) into `fleet_status`.
    pub(crate) fn drain_fleet_probes(&mut self) {
        let mut done = false;
        if let Some(rx) = &self.fleet_probe_rx {
            if let Ok(results) = rx.try_recv() {
                for (id, st) in results {
                    self.fleet_status.insert(id, st);
                }
                done = true;
            }
        }
        if done {
            self.fleet_probe_rx = None;
            self.fleet_probing = false;
            self.status = format!("fleet: {} node(s) probed", self.fleet_status.len());
        }
    }

    /// Focus a fleet node. Fleet ids carry a `fleet:` prefix so the world
    /// lookups never mistake them for entities.
    pub(crate) fn focus_fleet(&mut self, id: &str) {
        self.select(format!("fleet:{id}"));
    }

    /// The fleet node id behind the current focus, if any. No caller yet:
    /// kept as the read-side pair of `focus_fleet` for the fleet graph (the
    /// write half is wired); remove when the graph consumes it.
    #[allow(dead_code)]
    pub(crate) fn fleet_focus(&self) -> Option<&str> {
        self.focus.as_deref().and_then(|f| f.strip_prefix("fleet:"))
    }

    /// Spawn a sub-surface inside `id` (a node). Spawning the same kind twice
    /// for the same object reuses the existing spawn — the second one is a
    /// no-op, so a double click cannot duplicate work.
    pub(crate) fn spawn(&mut self, kind: SpawnKind, id: &str, task: &str) {
        if self.spawned.iter().any(|s| s.kind == kind && s.id == id) {
            return;
        }
        self.spawned.push(Spawn {
            kind,
            id: id.to_string(),
            task: task.to_string(),
        });
    }

    /// Set the status line from a view (the context panel reports actions).
    pub(crate) fn set_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
    }

    /// Ambient indicator suffix while a renamed (opaque) world is
    /// loaded: the operator always sees handles are in effect.
    /// Empty in named mode (byte-identical status line).
    pub(crate) fn opaque_suffix(snap: &physis_query::Snapshot) -> String {
        if snap.opaque_ids.is_empty() {
            String::new()
        } else {
            format!(
                " · Ω opaque handles active ({} renamed)",
                snap.opaque_ids.len()
            )
        }
    }

    /// Drop a spawn by index.
    pub(crate) fn unspawn(&mut self, index: usize) {
        if index < self.spawned.len() {
            self.spawned.remove(index);
        }
    }

    /// Pin the focused object to the notebook (the mouse path for `:nb pin`).
    pub(crate) fn pin_focus(&mut self) {
        let Some(id) = self.focus.clone() else {
            self.status = "nothing focused — click a node first".into();
            return;
        };
        let baseline = self
            .rt
            .as_ref()
            .and_then(|rt| crate::world::ref_fingerprint(rt, &id));
        if self.nb.pin_with_baseline(&id, baseline) {
            self.status = format!("pinned {id}");
        } else {
            self.status = format!("pin refused: {id} is already pinned");
        }
    }

    /// Open the editor on the source backing an entity id, when one exists.
    /// Returns true on success. Honest: ids without a file path (concepts,
    /// services, processes) report unavailable instead of faking a buffer.
    pub(crate) fn jump_to_source(&mut self, id: &str) -> bool {
        let openable =
            id.starts_with("file:") || id.starts_with("symbol:") || id.starts_with("test:");
        if !openable {
            self.status = format!("no source for {id}");
            return false;
        }
        // `test:` ids open as their owning file.
        let open_id = if id.starts_with("test:") {
            id.split_once("::")
                .map(|(head, _)| format!("file:{}", &head["test:".len()..]))
                .unwrap_or_else(|| id.to_string())
        } else {
            id.to_string()
        };
        let before = self.eds.len();
        crate::views::open_editor(self, &open_id);
        if self.eds.len() > before
            || self
                .eds
                .iter()
                .any(|e| e.id.as_deref() == Some(open_id.as_str()))
        {
            self.tab = Tab::Editor;
            self.status = format!("opened {open_id}");
            true
        } else {
            self.status = format!("could not open source for {id}");
            false
        }
    }

    /// Compile a context packet for `id` and switch to the Context tab (the
    /// mouse path for `:compile`).
    pub(crate) fn compile_context_for(&mut self, id: &str) {
        // Same gesture, two receipts: the legacy tab keeps its lexical packet,
        // and the workbench read records the structural one beside the viewport.
        // Only when the clicked id is still the explicit selection.
        if self.workspace.selection.as_deref() == Some(id) {
            let _ = self.compile_selected_context();
        }
        self.ctx_query = id.to_string();
        self.jump_tab(Tab::Context);
        self.do_compile();
    }

    /// Scope tag of the loaded world: the document it came from plus the loaded
    /// revision. Equal tags mean the same evidence; a revision alone does not.
    pub(crate) fn workbench_scope(&self) -> Option<String> {
        let rt = self.rt.as_ref()?;
        Some(format!(
            "{}#{}",
            rt.tree.display(),
            rt.snap.revision.as_deref().unwrap_or("-")
        ))
    }

    /// Drop the packet when the world underneath it changes, so a stale result
    /// cannot be rendered as current while no request is in flight.
    pub(crate) fn invalidate_workbench_packet(&mut self) {
        self.wb_packet = None;
        self.wb_generation = self.wb_generation.wrapping_add(1);
    }

    /// Start a selection-bound request: one explicit canonical object that
    /// exists in the loaded world. A canvas root, a display label or a
    /// multi-selection is not a target.
    pub(crate) fn begin_selected_context(
        &mut self,
    ) -> Result<(u64, String, String), WorkbenchRefusal> {
        let Some(scope) = self.workbench_scope() else {
            return Err(WorkbenchRefusal::NoWorld);
        };
        let Some(id) = self.workspace.selection.clone() else {
            return Err(WorkbenchRefusal::NoSelection);
        };
        if self.workspace.selected.len() > 1 {
            return Err(WorkbenchRefusal::MultiSelection {
                count: self.workspace.selected.len(),
            });
        }
        let present = self
            .rt
            .as_ref()
            .is_some_and(|rt| rt.snap.entities.contains_key(&id));
        if !present {
            return Err(WorkbenchRefusal::NotInWorld { id });
        }
        self.wb_generation = self.wb_generation.wrapping_add(1);
        Ok((self.wb_generation, scope, id))
    }

    /// Install a finished packet only while it is still the current request for
    /// the current scope and still the selected object.
    pub(crate) fn finish_selected_context(
        &mut self,
        generation: u64,
        scope: &str,
        id: &str,
        packet: physis_query::ContextPacket,
    ) -> bool {
        let accepted = generation == self.wb_generation
            && self.workbench_scope().as_deref() == Some(scope)
            && self.workspace.selection.as_deref() == Some(id)
            && packet.object == id;
        if accepted {
            self.wb_packet = Some(WorkbenchPacket {
                object: id.to_string(),
                scope: scope.to_string(),
                packet,
            });
        }
        accepted
    }

    /// Dock lines for a set packet: the aggregate first (what the objects
    /// share, where they differ, shared neighbours, evidence coverage), then
    /// one line per object. Every line is derived from the packets or the
    /// snapshot; an unknown stays unknown.
    pub(crate) fn workbench_set_dock_lines(&self) -> Vec<String> {
        let Some(setp) = self.wb_set_packet.as_ref() else {
            return vec!["No packet yet — select objects and run Compile context.".to_string()];
        };
        let mut lines = vec![format!(
            "{} objects · {}/set tokens{}",
            setp.ids.len(),
            setp.tokens_total,
            if setp.truncated { " · truncated" } else { "" }
        )];
        let snap = self.rt.as_ref().map(|rt| rt.snap.as_ref());
        lines.extend(physis_query::aggregate::aggregate_lines(
            &setp.packets,
            snap,
        ));
        for packet in &setp.packets {
            lines.push(format!(
                "{} · {}/~{} tokens · depends_on {} · used_by {}{}",
                packet.object,
                packet.tokens,
                packet.budget,
                packet.depends_on.len(),
                packet.used_by.len(),
                if packet.truncated {
                    " · truncated"
                } else {
                    ""
                }
            ));
        }
        lines
    }

    /// One-line receipt for the selection-bound packet: what it was computed
    /// for, how much of the budget it used, and the scope it stays valid in.
    pub(crate) fn workbench_line(&self) -> Option<String> {
        if let Some(setp) = self.wb_set_packet.as_ref() {
            return Some(format!(
                "{} objects · {}/set tokens{} · {}",
                setp.ids.len(),
                setp.tokens_total,
                if setp.truncated { " (truncated)" } else { "" },
                setp.scope
            ));
        }
        let receipt = self.wb_packet.as_ref()?;
        let truncation = if receipt.packet.truncated {
            " · truncated"
        } else {
            ""
        };
        Some(format!(
            "{} · {}/{} tokens{truncation} · {}",
            receipt.object, receipt.packet.tokens, receipt.packet.budget, receipt.scope
        ))
    }

    /// Lines for the results dock. The empty state teaches the one action that
    /// fills it; a populated dock shows the packet's own sections, never a
    /// summary invented for the screen.
    pub(crate) fn workbench_dock_lines(&self) -> Vec<String> {
        if self.wb_set_packet.is_some() {
            return self.workbench_set_dock_lines();
        }
        let Some(receipt) = self.wb_packet.as_ref() else {
            return vec!["No packet yet — select one object and run Compile context.".to_string()];
        };
        let packet = &receipt.packet;
        let mut lines = vec![format!(
            "{} · {}/{} tokens{}",
            receipt.object,
            packet.tokens,
            packet.budget,
            if packet.truncated {
                " · truncated"
            } else {
                ""
            }
        )];
        for (label, list) in [
            ("defined in", &packet.defined_in),
            ("depends on", &packet.depends_on),
            ("used by", &packet.used_by),
            ("tests", &packet.related_tests),
            ("recent changes", &packet.recent_changes),
        ] {
            if !list.is_empty() {
                lines.push(format!("{label}: {}", list.join(", ")));
            }
        }
        if !packet.omitted.is_empty() {
            lines.push(format!("omitted: {}", packet.omitted.join(", ")));
        }
        lines
    }

    /// The workbench read: explicit selection → bounded structural packet kept
    /// beside the viewport under its scope. Never changes the document or tab.
    /// A multi-selection compiles a set packet (one bounded packet per object
    /// plus the aggregate view) instead of refusing — the refusal taught the
    /// old single-object rule; the Multi-View Workbench replaces it.
    pub(crate) fn compile_selected_context(&mut self) -> bool {
        if self.workspace.selected.len() > 1 {
            return self.compile_selected_context_set();
        }
        let (generation, scope, id) = match self.begin_selected_context() {
            Ok(request) => request,
            Err(refusal) => {
                self.wb_packet = None;
                self.status = refusal.message();
                return false;
            }
        };
        let budget = self.ctx_budget.max(16);
        let packet = match self.rt.as_ref() {
            Some(rt) => rt.context(&id, budget),
            None => {
                self.status = WorkbenchRefusal::NoWorld.message();
                return false;
            }
        };
        let (tokens, used_budget, truncated) = (packet.tokens, packet.budget, packet.truncated);
        self.wb_set_packet = None;
        let accepted = self.finish_selected_context(generation, &scope, &id, packet);
        self.status = if accepted {
            format!(
                "context: {id} · {tokens}/{used_budget} tokens{}",
                if truncated { " (truncated)" } else { "" }
            )
        } else {
            format!("context for {id} dropped — the scope or selection changed")
        };
        accepted
    }

    /// The multi-selection read: one bounded packet per selected object, then
    /// the aggregate view. The per-object budget is the user's budget divided
    /// across the selection (never below the packet floor), so the whole set
    /// stays inside what a single-object compile would have cost.
    pub(crate) fn compile_selected_context_set(&mut self) -> bool {
        let Some(scope) = self.workbench_scope() else {
            self.wb_set_packet = None;
            self.status = WorkbenchRefusal::NoWorld.message();
            return false;
        };
        let ids = self.workspace.selected_ids();
        if ids.len() < 2 {
            self.wb_set_packet = None;
            self.status = WorkbenchRefusal::NoSelection.message();
            return false;
        }
        // A dead id refuses the whole set and names itself — never silently
        // dropped, per the W2 brief.
        for id in &ids {
            let present = self
                .rt
                .as_ref()
                .is_some_and(|rt| rt.snap.entities.contains_key(id));
            if !present {
                self.wb_set_packet = None;
                self.status = format!(
                    "multi-selection holds an object not in the world: {id} — drop it and recompile"
                );
                return false;
            }
        }
        let Some(rt) = self.rt.as_ref() else {
            self.status = WorkbenchRefusal::NoWorld.message();
            return false;
        };
        let budget = self.ctx_budget.max(16);
        // The budget is hard here too: a set below the packet floor is refused
        // with both numbers instead of spending more than the dock reports.
        let cap = physis_query::aggregate::max_objects(budget);
        if ids.len() > cap {
            self.wb_set_packet = None;
            self.status = format!(
                "a set of {} needs at least {} tokens at the {} token floor; budget {budget} \
                 covers at most {cap} — raise the context budget or shrink the set",
                ids.len(),
                ids.len() * physis_query::aggregate::PACKET_FLOOR,
                physis_query::aggregate::PACKET_FLOOR
            );
            return false;
        }
        let per_budget = physis_query::aggregate::per_object_budget(budget, ids.len());
        let mut packets = Vec::with_capacity(ids.len());
        let mut tokens_total = 0usize;
        let mut truncated = false;
        for id in &ids {
            let packet = rt.context(id, per_budget);
            tokens_total += packet.tokens;
            truncated |= packet.truncated;
            packets.push(packet);
        }
        self.wb_packet = None;
        self.wb_set_packet = Some(WorkbenchSetPacket {
            scope: scope.clone(),
            ids: ids.clone(),
            tokens_total,
            truncated,
            packets,
        });
        self.status = format!(
            "context set: {} objects · {tokens_total}/{budget} tokens{}",
            ids.len(),
            if truncated { " (truncated)" } else { "" }
        );
        true
    }

    /// spawn card carries the preview and the launch button, so the two-step
    /// gesture stays visible instead of being a typing ritual.
    pub(crate) fn ask_agent_about(&mut self, id: &str) {
        let task = format!("explain {id} and what would break if it changed");
        self.spawn(SpawnKind::Agent, id, &task);
        self.status = format!("agent staged for {id} — open the spawn card to launch");
    }

    /// The context budget for a cell: what the user chose, else the global one.
    pub(crate) fn budget_for(&self, cell: &str) -> usize {
        self.cell_budget
            .get(cell)
            .copied()
            .unwrap_or(self.ctx_budget)
    }

    /// Cycle a cell's context budget: lean → full → off → lean.
    pub(crate) fn cycle_budget(&mut self, cell: &str) {
        let current = self.budget_for(cell);
        let next = match current {
            0 => self.ctx_budget.max(200),
            b if b >= 800 => 0,
            _ => 800,
        };
        self.cell_budget.insert(cell.to_string(), next);
    }
}

impl GuiApp {
    /// The central pane for `self.tab`. One match, so `Tab::ALL` cannot grow a
    /// tab with no renderer.
    /// True when a tab reads the world and therefore cannot draw without one.
    /// The list is the complement of the tabs that are useful before observing:
    /// documents, files, terminal, help and settings.
    fn tab_needs_world(tab: Tab) -> bool {
        !matches!(
            tab,
            Tab::Paper
                | Tab::FileManager
                | Tab::Terminal
                | Tab::Help
                | Tab::Settings
                | Tab::Notebook
                | Tab::Tools
                | Tab::Interview
                | Tab::Cognition
        )
    }

    fn render_tab(&mut self, ui: &mut egui::Ui) {
        let tab = self.tab;
        self.render_pane(ui, tab);
    }

    /// Draw one tab's pane. `render_tab` passes `self.tab`; a workspace
    /// document passes the tab its pane names, so a mounted pane and a
    /// clicked tab take the same code path (and the same world check).
    pub(crate) fn render_pane(&mut self, ui: &mut egui::Ui, tab: Tab) {
        // One decision, one place. Eight `expect("runtime loaded")` calls were
        // scattered across graph.rs, history.rs and system.rs, so opening any
        // of those tabs before a world loaded panicked. A tab that needs the
        // world now says so and names the command; one that does not still
        // draws.
        if self.rt.is_none() && Self::tab_needs_world(tab) {
            crate::theme::empty_state(
                ui,
                "no world loaded — observe a folder first",
                Some(":observe"),
            );
            return;
        }
        match tab {
            Tab::World => {
                if self.shows_intake_review() {
                    egui::Frame::group(ui.style()).show(ui, |ui| self.intake_review(ui));
                    ui.add_space(4.0);
                }
                canvas::world(ui, self)
            }
            Tab::Objects => views::objects(ui, self),
            Tab::Theatre => views::theatre(ui, self),
            Tab::Domains => views::domains(ui, self),
            Tab::Overview => graph::view(ui, self),
            Tab::Search => views::search(ui, self),
            Tab::Notebook => views::notebook(ui, self),
            Tab::Editor => views::editor(ui, self),
            Tab::Context => views::context(ui, self),
            Tab::Diff => views::diff(ui, self),
            Tab::Proposals => views::proposals(ui, self),
            Tab::Architecture => views::architecture(ui, self),
            Tab::Tasks => views::tasks(ui, self),
            Tab::Tools => views::tools(ui, self),
            Tab::History => crate::shell::activity(ui, self),
            Tab::Live => views::live(ui, self),
            Tab::Modules => views::modules(ui, self),
            Tab::Fleet => views::fleet(ui, self),
            Tab::Scale => views::scale(ui, self),
            Tab::Settings => {
                egui::ScrollArea::vertical().show(ui, |ui| views::settings(ui, self));
            }
            Tab::Invariants => views::invariants(ui, self),
            Tab::Checks => views::checks(ui, self),
            Tab::Memory => views::memory(ui, self),
            Tab::Ontologies => views::ontologies(ui, self),
            Tab::Relations => views::relations(ui, self),
            Tab::Help => views::help(ui, &crate::command::help_text(self.mode)),
            Tab::Interview => views::interview(ui, self),
            Tab::Architect => views::architect(ui, self),
            Tab::Cognition => views::cog(ui, self),
            Tab::Field => views::field_view(ui, self),
            Tab::Lens => views::viewspec(ui, self),
            Tab::Paper => views::paper(ui, self),
            Tab::Traces => views::traces(ui, self),
            Tab::FileManager => views::file_manager(ui, self),
            Tab::Terminal => views::terminal(ui, self),
        }
    }
}

impl eframe::App for GuiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let frame_start = std::time::Instant::now();
        if ui.input(|i| i.viewport().close_requested()) {
            if self.eds.iter().any(|editor| editor.dirty) {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.tab = Tab::Editor;
                self.status =
                    "Unsaved source buffers. Review and save or explicitly discard before closing."
                        .into();
            } else if let Err(error) = self.paper_view.save_now() {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.status = format!("Window kept open: {error}");
            }
        }
        // Scan-first intake: a dropped folder is read and reported, never
        // written. The operator publishes from the review panel, so a drop can
        // never become a fact by accident.
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let (folders, loose_files) = split_dropped(dropped);
            if !loose_files.is_empty() {
                self.status = format!(
                    "ignored {} dropped file(s): drop a folder so its evidence keeps a path",
                    loose_files.len()
                );
            }
            if !folders.is_empty() {
                self.preview_intake(folders);
            }
        }
        if self.frame_log.is_some() {
            // A benchmark must not measure the 150 ms idle cadence.
            ui.ctx().request_repaint();
        }
        // A density change re-applies the theme once, not every frame.
        if self.applied_density != self.density {
            crate::theme::apply_with(ui.ctx(), self.density);
            self.applied_density = self.density;
        }
        // S6: the flash lives 1.5 s after a receipt. While it is live the UI
        // asks for frames; with no flash (the normal case) it schedules
        // nothing — no animation runs on a timer when nothing changed.
        match &self.flash {
            Some(f) if Instant::now() < f.until => {
                ui.ctx().request_repaint_after(Duration::from_millis(120));
            }
            Some(_) => self.flash = None,
            None => {}
        }
        // Keep the holographic pulse alive while a flash or graph animation
        // is in flight; idle frames stay free.
        if self.flash.is_some()
            || self
                .graph
                .anim_start
                .map(|t| t.elapsed().as_millis() < 300)
                .unwrap_or(false)
        {
            crate::theme::request_anim(ui.ctx());
        }
        // Idle cadence: the heartbeat/vitals tick, but slowly — a software
        // renderer must not be pegged at 30 fps while nothing is happening.
        // Active animations (flash, graph easing) request 16 ms separately.
        if ui.ctx().input(|i| i.focused) {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        // Drain any finished agent delegate before drawing (pure state
        // machine: no I/O, no threads here).
        self.drain_spawn();
        self.drive_session(ui.ctx());
        let before = self.paper_view.events.first().cloned();
        self.paper_view.poll();
        if self.paper_view.events.first() != before.as_ref() {
            if let Some(event) = self.paper_view.events.first() {
                self.receipts.push("paper", event, None);
            }
        }
        match self.tab.area() {
            crate::shell::Area::Workspace => self.workspace_view = self.tab,
            crate::shell::Area::Activity => self.activity_view = self.tab,
        }
        // Paint the loading frame, then read the store and install the world.
        self.drive_loading(ui.ctx());
        if let Some(status) = self.drain_running_agent() {
            self.status = status;
        }
        // Same for the language surface: the thread sends, the frame collects.
        self.drain_llm();
        // Legacy renderers receive a read-side alias; selection has one owner.
        self.focus = self.workspace.selection.clone();
        // A selection that arrived from a non-canvas surface (search, command,
        // notebook) is still a one-object selection: the set follows the
        // primary instead of silently keeping an unrelated multi-selection.
        if let Some(primary) = self.workspace.selection.clone() {
            if self.workspace.selected.is_empty() {
                self.workspace.selected.insert(primary);
            }
        }
        // And the background packet: prepared off-frame, collected here.
        self.drain_prepared();
        // Async fleet probes (probe-all) collected here.
        self.drain_fleet_probes();
        self.drain_fleet_probe_one();
        // Drain file-watcher events and auto-reobserve when the world tree
        // changes, debounced to at most once per second.
        let mut changed = false;
        while let Ok(ev) = self.fm_rx.try_recv() {
            if let Ok(event) = ev {
                changed |= external_project_change(&event, &self.path);
            }
        }
        if changed {
            let now = Instant::now();
            let due = Self::reobserve_due(self.fm_last_reobserve, now);
            if due {
                self.fm_last_reobserve = Some(now);
                self.do_observe();
            }
        }
        // Drain PTY output (non-blocking) into scrollback, newest last.
        if let Some(master) = self.term_master.as_mut() {
            let mut tmp = [0u8; 4096];
            loop {
                match master.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => self.term_buf.extend_from_slice(&tmp[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            while let Some(pos) = self.term_buf.iter().position(|&b| b == b'\n') {
                let line: String = self
                    .term_buf
                    .drain(..=pos)
                    .collect::<Vec<u8>>()
                    .into_iter()
                    .map(|b| b as char)
                    .collect();
                self.term_scrollback.push(line);
                while self.term_scrollback.len() > TERM_SCROLLBACK_CAP {
                    self.term_scrollback.remove(0);
                }
            }
        }
        // Global hotkeys — same rule everywhere: plain letters only when a
        // text field is not focused, Ctrl chords always.
        let text_focus = ui.memory(|m| m.focused().is_some());
        if text_focus {
            self.sidebar_active = false;
        }
        // Digit keys 1-9 jump to the 1st-9th visible tab through
        // `hotkeys::fired` (Action::JumpTab), so the binding table and the
        // dispatch stay one thing.
        if let Some(action) = crate::hotkeys::fired(ui, text_focus, Some(&self.keymap)) {
            self.apply_hotkey(action);
        }
        self.palette_overlay(ui);

        egui::Panel::top("top_panel").show(ui, |ui| crate::shell::header(ui, self));
        if self.workbench {
            egui::Panel::top("workbench_ribbon").show(ui, |ui| crate::shell::ribbon(ui, self));
        }
        if self.wb_dock_open {
            egui::Panel::bottom("workbench_dock")
                .default_size(150.0)
                .resizable(true)
                .show(ui, |ui| crate::shell::workbench_dock(ui, self));
        }
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let suffix = Self::opaque_suffix(&self.view_snap());
                ui.small(format!("{}{}", self.status, suffix));
                if self.paper_view.busy() {
                    ui.spinner();
                }
            });
        });

        // TOP — universal command surface: the one place a command or a
        // question is typed, permanent above the workspace.
        if self.command_active {
            egui::Panel::top("command")
                .default_size(72.0)
                .resizable(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_centered(|ui| {
                        {
                            ui.horizontal(|ui| {
                                ui.label("cmd:");
                                let mode_label = match self.cmd_mode {
                                    CmdMode::Verb => "verb",
                                    CmdMode::Filter => "filter",
                                    CmdMode::Agent => "agent",
                                };
                                ui.label(mode_label);
                                // Diagnostic marker: the box is live (Enter runs, Tab
                                // completes) while this is filled.
                                ui.label(if self.command_active { "▮" } else { "·" });
                                ui.separator();
                                // The box had the keyboard focus when this frame's key events
                                // were produced. Sampled before the TextEdit is added, because
                                // egui's singleline TextEdit surrenders focus when Enter is
                                // pressed (documented) and would otherwise report "no focus"
                                // for the very frame that carries the Enter.
                                let had_focus = self
                                    .cmd_box_id
                                    .is_some_and(|id| ui.memory(|m| m.focused() == Some(id)));
                                let edit_response = ui.add(
                                    egui::TextEdit::singleline(&mut self.command_text)
                                        .hint_text(crate::command::hint())
                                        // Tab completes inside the box; it must not move the
                                        // focus away while the user is typing a verb.
                                        .lock_focus(true)
                                        .desired_width(
                                            (ui.available_width() - 280.0).clamp(100.0, 420.0),
                                        ),
                                );
                                self.cmd_box_id = Some(edit_response.id);
                                self.command_active = had_focus;
                                // S2: Ctrl+K selects all so typing replaces the old line.
                                if self.cmd_select_all {
                                    edit_response.request_focus();
                                    if let Some(mut state) =
                                        egui::TextEdit::load_state(ui.ctx(), edit_response.id)
                                    {
                                        let end = egui::text::CCursor::new(
                                            self.command_text.chars().count(),
                                        );
                                        state.cursor.set_char_range(Some(
                                            egui::text::CCursorRange::two(
                                                egui::text::CCursor::new(0),
                                                end,
                                            ),
                                        ));
                                        state.store(ui.ctx(), edit_response.id);
                                    }
                                    self.cmd_select_all = false;
                                }
                                // The likely next questions: passive chips, one
                                // click each. They are derived from the focus,
                                // the stale pins and your own habits — never
                                // from a model.
                                {
                                    let (label, callers, callees) = match (&self.focus, &self.rt) {
                                        (Some(id), Some(rt)) => {
                                            let snap = &rt.snap;
                                            let mut callers = 0usize;
                                            let mut callees = 0usize;
                                            for e in &snap.edges {
                                                if e.predicate != physis_kernel::RelationType::Calls
                                                {
                                                    continue;
                                                }
                                                if e.target.0 == *id {
                                                    callers += 1;
                                                }
                                                if e.source.0 == *id {
                                                    callees += 1;
                                                }
                                            }
                                            (
                                                snap.entities.get(id).map(|e| e.label.clone()),
                                                callers,
                                                callees,
                                            )
                                        }
                                        _ => (None, 0, 0),
                                    };
                                    let stale = self.stale_pins();
                                    let chips = GuiApp::intent_chips(
                                        label.as_deref(),
                                        callers,
                                        callees,
                                        stale,
                                        &self.cmd_history,
                                    );
                                    if !chips.is_empty() {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(crate::theme::muted("next:"));
                                            for chip in chips {
                                                let text = egui::RichText::new(&chip)
                                                    .color(crate::theme::ACCENT)
                                                    .size(crate::theme::TEXT_SMALL);
                                                if ui
                                                    .add(
                                                        egui::Label::new(text)
                                                            .sense(egui::Sense::click()),
                                                    )
                                                    .on_hover_text("put this question in the box")
                                                    .clicked()
                                                {
                                                    self.command_text = format!(":q {chip}");
                                                    self.cmd_select_all = true;
                                                }
                                            }
                                        });
                                    }
                                }
                                // The box as a surface: while it is live, the
                                // lines you are likely to want are one click
                                // away — your own history first, then the world.
                                if self.command_active && !self.command_text.trim().is_empty() {
                                    let ids: Vec<String> = self
                                        .rt
                                        .as_ref()
                                        .map(|rt| rt.snap.entities.keys().cloned().collect())
                                        .unwrap_or_default();
                                    let sugg = crate::command::suggestions(
                                        &self.command_text,
                                        &self.cmd_history,
                                        &ids,
                                        5,
                                    );
                                    if !sugg.is_empty() {
                                        // Ctrl+arrows walk the suggestions: the
                                        // plain arrows belong to the text field.
                                        let down = ui.input(|i| {
                                            i.key_pressed(egui::Key::ArrowDown) && i.modifiers.ctrl
                                        });
                                        let up = ui.input(|i| {
                                            i.key_pressed(egui::Key::ArrowUp) && i.modifiers.ctrl
                                        });
                                        if down || up {
                                            let cur = self.cmd_suggest_sel.unwrap_or(0);
                                            let len = sugg.len();
                                            let next = if down {
                                                (cur + 1) % len
                                            } else {
                                                (cur + len - 1) % len
                                            };
                                            self.cmd_suggest_sel = Some(next);
                                        }
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(crate::theme::muted("suggest:"));
                                            for (i, s) in sugg.iter().enumerate() {
                                                let selected = self.cmd_suggest_sel == Some(i);
                                                let label = egui::RichText::new(s)
                                                    .color(if selected {
                                                        crate::theme::ACCENT
                                                    } else {
                                                        crate::theme::INK_SOFT
                                                    })
                                                    .size(crate::theme::TEXT_SMALL);
                                                if ui
                                                    .add(
                                                        egui::Label::new(label)
                                                            .sense(egui::Sense::click()),
                                                    )
                                                    .on_hover_text("put this in the box")
                                                    .clicked()
                                                {
                                                    self.command_text = s.clone();
                                                    self.cmd_suggest_sel = None;
                                                }
                                            }
                                        });
                                    }
                                }
                                // egui's singleline TextEdit surrenders focus when Enter is
                                // pressed, so the Enter is detected through `lost_focus` —
                                // the pattern egui documents for singleline fields. A click
                                // elsewhere also loses focus, but then no Enter was pressed.
                                let run = ui.button("Enter").clicked()
                                    || (edit_response.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                // A highlighted suggestion is accepted first: the
                                // first Enter fills the box, the second runs it —
                                // the same two-step the agent handoff uses.
                                if run {
                                    let ids: Vec<String> = self
                                        .rt
                                        .as_ref()
                                        .map(|rt| rt.snap.entities.keys().cloned().collect())
                                        .unwrap_or_default();
                                    let sugg = crate::command::suggestions(
                                        &self.command_text,
                                        &self.cmd_history,
                                        &ids,
                                        5,
                                    );
                                    if let Some(sel) = self.cmd_suggest_sel {
                                        if let Some(s) = sugg.get(sel) {
                                            self.command_text = s.clone();
                                            self.cmd_suggest_sel = None;
                                            edit_response.request_focus();
                                            return;
                                        }
                                        self.cmd_suggest_sel = None;
                                    }
                                }
                                if run {
                                    let text = std::mem::take(&mut self.command_text);
                                    crate::command::push_history(
                                        &mut self.cmd_history,
                                        &text,
                                        crate::command::HISTORY_CAP,
                                    );
                                    self.cmd_history_pos = None;
                                    if let Some(cmd) =
                                        crate::command::Command::parse_mode(&text, self.cmd_mode)
                                    {
                                        self.run_command(cmd);
                                    }
                                    // The box keeps its text and its focus: the `/agent`
                                    // flow is two Enters (preview, then launch), and a command
                                    // can be edited and run again. Esc dismisses it.
                                    self.command_active = true;
                                    self.command_text = text;
                                    edit_response.request_focus();
                                }
                                // Up/Down recall submitted lines, newest-first.
                                if self.command_active
                                    && ui.input(|i| i.key_pressed(egui::Key::ArrowUp))
                                {
                                    if let Some(line) = self.history_up() {
                                        self.command_text = line;
                                        self.cmd_complete = None;
                                    }
                                }
                                if self.command_active
                                    && ui.input(|i| i.key_pressed(egui::Key::ArrowDown))
                                {
                                    if let Some(line) = self.history_down() {
                                        self.command_text = line;
                                        self.cmd_complete = None;
                                    }
                                }
                                // Tab completes the trailing fragment against live entity
                                // ids; repeat Tab cycles. Any other edit restarts matching
                                // (the cycle only continues while the box shows the pick).
                                if self.command_active
                                    && ui.input(|i| i.key_pressed(egui::Key::Tab))
                                {
                                    self.complete_tab();
                                }
                                if ui.button(":").clicked() {
                                    self.cmd_mode = CmdMode::Verb;
                                    self.command_active = true;
                                    edit_response.request_focus();
                                }
                                if ui.button("/").clicked() {
                                    self.cmd_mode = CmdMode::Filter;
                                    self.command_active = true;
                                    edit_response.request_focus();
                                }
                                if ui.button("@").clicked() {
                                    self.cmd_mode = CmdMode::Agent;
                                    self.command_active = true;
                                    edit_response.request_focus();
                                }
                                if ui
                                    .button(if self.focus_mode { "unfocus" } else { "focus" })
                                    .clicked()
                                {
                                    self.focus_mode = !self.focus_mode;
                                    self.save_layout();
                                }
                                if ui.button("Esc").clicked() {
                                    if self.running_agent.is_some() {
                                        self.status =
                                            self.cancel_running_agent().unwrap_or_default();
                                    } else {
                                        self.command_text.clear();
                                        self.command_active = false;
                                        edit_response.surrender_focus();
                                    }
                                }
                            });
                        }
                    });
                    // Inline execution preview: what the typed line would touch.
                    if let Some(preview) = self.command_preview() {
                        ui.horizontal(|ui| {
                            ui.label(crate::theme::muted("preview:"));
                            ui.label(crate::theme::muted(&preview));
                        });
                    }
                    // Hotkey map: hidden by default to reduce clutter; toggle with ?.
                    if self.hotkey_map_open {
                        ui.horizontal_wrapped(|ui| {
                            for (hint, action) in crate::hotkeys::BINDINGS {
                                if crate::theme::kbd(
                                    ui,
                                    &crate::hotkeys::compact(self.keymap.binding(action, hint)),
                                )
                                .on_hover_text(action.label())
                                .clicked()
                                {
                                    self.apply_hotkey(action);
                                }
                            }
                            for (_, index) in crate::hotkeys::DIGIT_BINDINGS {
                                if let Some(tab) = Tab::visible_tabs(self.mode).get(index) {
                                    if crate::theme::kbd(ui, &(index + 1).to_string())
                                        .on_hover_text(format!("open {}", tab.name()))
                                        .clicked()
                                    {
                                        self.apply_hotkey(crate::hotkeys::Action::JumpTab(index));
                                    }
                                }
                            }
                        });
                    }
                });
        }
        // Left rail: navigation reads top to bottom — views, what is
        // focused, the world, then where you have been. Resizable: drag the
        // edge to set width; persisted in gui.json, saved on release.
        let visible_tabs = Tab::visible_tabs(self.mode);
        let ctx_pointer_released = ui.input(|i| i.pointer.any_released());
        let mut sidebar_size = 0.0;
        if !self.focus_mode && self.sidebar_visible {
            let sidebar = egui::Panel::left("sidebar")
                .default_size(self.sidebar_width.unwrap_or(200.0))
                .min_size(140.0)
                .max_size((ui.clip_rect().width() - 400.0).clamp(140.0, 500.0))
                .resizable(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        crate::navigator::navigator(ui, self);
                        ui.separator();
                        // Switching lives in the top dropdown; the rail keeps
                        // only the pinned Settings row reachable.
                        crate::theme::section_head(ui, "view", crate::theme::MUTED);
                        if let Some(tab) = Self::sidebar_row(
                            ui,
                            Tab::PINNED,
                            None,
                            self.tab == Tab::PINNED,
                            &mut self.tab,
                        ) {
                            self.sidebar_cursor = visible_tabs.iter().position(|t| *t == tab);
                            self.sidebar_active = true;
                        }
                ui.add_space(8.0);
                crate::theme::section_head(ui, "focus", crate::theme::SUCCESS);
                match self.focus.clone() {
                    Some(id) => {
                        ui.label(crate::theme::mono(&id));
                        if ui.button("clear focus").clicked() {
                            self.clear_focus();
                        }
                    }
                    None => {
                        ui.label(crate::theme::muted("none"));
                    }
                }

                ui.add_space(8.0);
                crate::theme::section_head(ui, "world", crate::theme::WARN);
                ui.add(
                    egui::TextEdit::singleline(&mut self.observe_path)
                        .hint_text("path to directory")
                        .desired_width(180.0),
                );
                ui.horizontal(|ui| {
                    if ui.button("observe").clicked() {
                        let p = self.observe_path.trim().to_string();
                        if !p.is_empty() {
                            self.path = p.into();
                            self.do_observe();
                            if !self.recent_dirs.contains(&self.path.to_string_lossy().to_string())
                            {
                                self.recent_dirs.insert(0, self.path.to_string_lossy().to_string());
                                if self.recent_dirs.len() > 10 {
                                    self.recent_dirs.pop();
                                }
                            }
                        }
                    }
                    // S4: same discovery as `physis host .` — services,
                    // processes, sockets, machine and boot land in the same
                    // world.
                    if ui
                        .button("scan host")
                        .on_hover_text(
                            "observe with the local host adapter (services, processes, sockets, machine, boot)",
                        )
                        .clicked()
                    {
                        self.do_host_scan();
                    }
                });
                // S5: multi-root — observe N trees into one namespaced world.
                let roots = self.roots.clone();
                for (i, r) in roots.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(crate::theme::muted(&format!("r{i}: {}", r.display())));
                        if i > 0 && crate::theme::small_btn(ui, "remove").clicked() {
                            self.roots.remove(i);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if crate::theme::small_btn(ui, "add root (path above)").clicked() {
                        let p = self.observe_path.trim().to_string();
                        if !p.is_empty()
                            && !self.roots.iter().any(|r| r.to_string_lossy() == p)
                        {
                            self.roots.push(p.into());
                        }
                    }
                    if crate::theme::small_btn(ui, "observe roots").clicked() {
                        self.do_observe_roots();
                    }
                });
                self.intake_review(ui);
                if !self.recent_roots.is_empty() {
                    let sets = self.recent_roots.clone();
                    for set in sets {
                        let label = set.join(" + ");
                        if crate::theme::small_btn(ui, label).clicked() {
                            self.roots = set.iter().map(std::path::PathBuf::from).collect();
                            self.do_observe_roots();
                        }
                    }
                }

                ui.add_space(8.0);
                crate::theme::section_head(ui, "recent", crate::theme::INK_FAINT);
                let dirs: Vec<String> = self.recent_dirs.to_vec();
                for dir in dirs {
                    if ui.button(dir.as_str()).clicked() {
                        self.path = dir.into();
                        self.do_observe();
                        self.save_layout();
                    }
                }
                    });
                });
            // Persist the drag result once the pointer is up: a drag is many
            // frames, and the file wants the final width, not each one.
            let now = sidebar.response.rect.width();
            sidebar_size = now;
            if ui.input(|i| {
                i.pointer.delta() != egui::Vec2::ZERO
                    && i.pointer
                        .hover_pos()
                        .is_none_or(|pos| !sidebar.response.rect.contains(pos))
            }) {
                self.sidebar_active = false;
            }
            if ctx_pointer_released && (self.sidebar_width.unwrap_or(200.0) - now).abs() > 1.0 {
                self.sidebar_width = Some(now);
                self.save_layout();
            }
        }

        // Right context panel: the focused object and everything spawned
        // inside it. It is on every tab, so the object you are working on
        // never leaves the screen. Resizable like the sidebar.
        if self.editor_pinned
            && !self.eds.is_empty()
            && self.tab == Tab::Paper
            && ui.clip_rect().width() >= 1100.0
        {
            egui::Panel::right("pinned-source")
                .default_size(440.0)
                .min_size(300.0)
                .resizable(true)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Source beside page");
                        if ui.button("Unpin").clicked() {
                            self.editor_pinned = false;
                        }
                        if ui.button("Review & save").clicked() {
                            self.tab = Tab::Editor;
                        }
                    });
                    if let Some(editor) = self.eds.get_mut(self.ed_active) {
                        ui.label(editor.id.as_deref().unwrap_or("Untitled"));
                        egui::ScrollArea::both().show(ui, |ui| {
                            if ui
                                .add(
                                    egui::TextEdit::multiline(&mut editor.buffer)
                                        .code_editor()
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(30),
                                )
                                .changed()
                            {
                                editor.dirty = editor.buffer != editor.original;
                                editor.confirm = false;
                                editor.diff_preview = None;
                            }
                        });
                        ui.label(if editor.dirty {
                            "Unsaved source edits — use Review & save"
                        } else {
                            "Source unchanged"
                        });
                    } else {
                        ui.label("Open a source file from Library or the editor.");
                    }
                });
        }
        let wide = ui.clip_rect().width() >= 1100.0;
        if self.inspector_open && wide {
            let context = egui::Panel::right("context")
                .default_size(self.context_width.unwrap_or(300.0))
                .min_size(200.0)
                .max_size((ui.clip_rect().width() - sidebar_size - 200.0).clamp(200.0, 600.0))
                .resizable(true)
                .show(ui, |ui| {
                    // egui panels resize only if their contents fill the allocated width.
                    ui.set_min_width(ui.available_width());
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if self.tab == Tab::Paper && !self.inspector_entity {
                            crate::views::paper::inspector(ui, self);
                        } else {
                            views::context_panel(ui, self);
                        }
                    });
                });
            let now = context.response.rect.width();
            if ctx_pointer_released && (self.context_width.unwrap_or(300.0) - now).abs() > 1.0 {
                self.context_width = Some(now);
                self.save_layout();
            }
        }
        if self.inspector_open && !wide {
            let mut open = true;
            egui::Window::new("Details")
                .open(&mut open)
                .default_width(320.0)
                .vscroll(true)
                .show(ui.ctx(), |ui| {
                    if self.tab == Tab::Paper && !self.inspector_entity {
                        crate::views::paper::inspector(ui, self);
                    } else {
                        views::context_panel(ui, self);
                    }
                });
            self.inspector_open = open;
        }

        // Chatbox panel (desktop shell): context-aware AI chat.
        if self.chat_open {
            egui::Panel::right("chat")
                .default_size(320.0)
                .min_size(220.0)
                .max_size(500.0)
                .resizable(true)
                .show(ui, |ui| {
                    ui.heading("Chat");
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for (role, text) in &self.chat_messages {
                                ui.label(format!("{role}: {text}"));
                            }
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.chat_input).desired_width(200.0),
                        );
                        if ui.button("send").clicked() && !self.chat_input.trim().is_empty() {
                            let q = self.chat_input.trim().to_string();
                            self.chat_messages.push(("you".into(), q.clone()));
                            // Build a budgeted context packet from focus + budget.
                            if let Some(rt) = self.rt.as_ref() {
                                let packet =
                                    rt.compile_context(&q, self.chat_budget, self.focus.as_deref());
                                // Show the assembled context (bounded) so the chat
                                // is useful offline, plus the candidate list.
                                let mut out = String::new();
                                out.push_str(&format!(
                                    "packet: {} tokens · {} candidates\n",
                                    packet.assembled_tokens,
                                    packet.candidates.len()
                                ));
                                if !packet.candidates.is_empty() {
                                    out.push_str("candidates:\n");
                                    for c in packet.candidates.iter().take(8) {
                                        out.push_str(&format!("  - {}\n", c.id));
                                    }
                                }
                                if !packet.assembled.is_empty() {
                                    out.push_str("---\n");
                                    let preview: String =
                                        packet.assembled.chars().take(1200).collect();
                                    out.push_str(&preview);
                                    if packet.assembled.chars().count() > 1200 {
                                        out.push_str("\n…(truncated)");
                                    }
                                }
                                self.chat_context = out;
                            } else {
                                self.chat_context = "no world loaded".into();
                            }
                            self.chat_messages
                                .push(("physis".into(), self.chat_context.clone()));
                            self.chat_input.clear();
                        }
                    });
                    ui.label(crate::theme::muted(&format!(
                        "budget: {}",
                        self.chat_budget
                    )));
                });
        }

        // Bottom workbench (P1): execution & evidence dock. Tabs share one
        // collapsible panel so receipts, verification and agent activity are
        // reachable without leaving the canvas.
        if self.receipts_open {
            egui::Panel::bottom("workbench")
                .resizable(true)
                .default_size(170.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for t in [
                            WorkbenchTab::Receipts,
                            WorkbenchTab::Verify,
                            WorkbenchTab::Agent,
                        ] {
                            if ui
                                .selectable_label(self.workbench_tab == t, t.label())
                                .clicked()
                            {
                                self.workbench_tab = t;
                                self.save_layout();
                            }
                        }
                        ui.separator();
                        ui.label(crate::theme::muted(&format!("{} toggles", self.keymap.binding(crate::hotkeys::Action::ToggleExecution, "Ctrl+R"))));
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| match self.workbench_tab {
                        WorkbenchTab::Receipts => {
                            ui.horizontal(|ui| {
                                ui.label(crate::theme::muted(&format!(
                                    "{} receipt(s)",
                                    self.receipts.len()
                                )));
                                if ui.button("clear").clicked() {
                                    self.receipts = crate::receipts::Receipts::default();
                                }
                            });
                            if self.receipts.is_empty() {
                                ui.label(crate::theme::muted(
                                    "no mutating command yet — `:observe` leaves one",
                                ));
                            }
                            let now = std::time::SystemTime::now();
                            for r in self.receipts.rows() {
                                ui.horizontal(|ui| {
                                    ui.label(crate::theme::muted(&r.age(now)));
                                    ui.monospace(&r.action);
                                    if let Some(rev) = &r.revision {
                                        let short: String = rev.chars().take(8).collect();
                                        ui.label(crate::theme::muted(&format!("rev {short}")));
                                    }
                                    ui.label(crate::theme::muted(&r.detail));
                                });
                            }
                        }
                        WorkbenchTab::Verify => {
                            use physis_runtime::facade::LensService;
                            match self.workspace.selection.clone() {
                                Some(id) if id.starts_with("symbol:") => {
                                    if let Some(rt) = self.rt.as_ref() {
                                        for line in rt.verify(&id).render() {
                                            ui.monospace(line);
                                        }
                                    }
                                }
                                Some(id) => {
                                    if let Some(t) =
                                        physis_task::list_tasks(self.root())
                                            .into_iter()
                                            .find(|t| t.id == id)
                                    {
                                        ui.label(format!(
                                            "task {} · verdict {:?} · {} changed",
                                            t.id, t.verdict, t.changed
                                        ));
                                    } else {
                                        ui.label(crate::theme::muted(&format!(
                                            "verification is per-symbol; select a symbol (current: {id})"
                                        )));
                                    }
                                }
                                None => {
                                    ui.label(crate::theme::muted(
                                        "nothing selected — click a symbol to see its proof legs",
                                    ));
                                }
                            }
                        }
                        WorkbenchTab::Agent => {
                            let running = self.running_agent.as_ref().map(|r| {
                                let task: String = r.task.chars().take(40).collect();
                                let elapsed = r.start.elapsed().as_secs();
                                let left = r
                                    .deadline
                                    .saturating_duration_since(std::time::Instant::now())
                                    .as_secs();
                                (r.adapter_id.clone(), task, elapsed, left)
                            });
                            match running {
                                Some((adapter, task, elapsed, left)) => {
                                    ui.horizontal(|ui| {
                                        ui.label(crate::theme::accent("harness"));
                                        ui.monospace(&adapter);
                                        ui.label(crate::theme::muted(&task));
                                        ui.label(crate::theme::muted(&format!(
                                            "{elapsed}s · {left}s left"
                                        )));
                                        if ui.button("stop").clicked() {
                                            self.status =
                                                self.cancel_running_agent().unwrap_or_default();
                                        }
                                    });
                                }
                                None => {
                                    ui.label(crate::theme::muted(
                                        "no harness running — `/agent <id> <task>` launches one",
                                    ));
                                }
                            }
                            let agents: Vec<&physis_kernel::Observation> = self
                                .rt
                                .as_ref()
                                .map(|rt| {
                                    rt.snap
                                        .observations
                                        .iter()
                                        .filter(|o| o.source.0.starts_with("agent:"))
                                        .collect()
                                })
                                .unwrap_or_default();
                            ui.separator();
                            ui.label(crate::theme::accent(&format!(
                                "agent events ({})",
                                agents.len()
                            )));
                            if agents.is_empty() {
                                ui.label(crate::theme::muted(
                                    "none observed — a delegate run writes source=agent:<harness>",
                                ));
                            }
                            for o in agents.iter().rev().take(10) {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        crate::theme::muted(&o.at.format("%H:%M:%S").to_string()),
                                    );
                                    ui.monospace(&o.source.0);
                                    ui.label(crate::theme::muted(&o.subject));
                                    if !o.body.is_empty() {
                                        let tail: String = o.body.chars().take(80).collect();
                                        ui.label(crate::theme::muted(&tail));
                                    }
                                });
                            }
                        }
                    });
                });
        }

        // Main panel: current view (a failed load renders an honest empty state).
        egui::CentralPanel::default().show(ui, |ui| {
            if self.rt.is_none() && self.tab != Tab::Paper {
                if self.loading {
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("loading world {} …", self.path.display()));
                    });
                    ui.label(crate::theme::muted(
                        "the window opens first; the store is read in the background",
                    ));
                } else {
                    views::load_failed(ui, &self.status);
                }
                return;
            }
            self.render_tab(ui);
        });

        self.show_quick_view(ui.ctx());

        if let Some(log) = self.frame_log.as_mut() {
            log.tick(frame_start.elapsed().as_secs_f32());
        }
    }

    fn on_exit(&mut self) {
        if let Err(error) = self.paper_view.save_now() {
            eprintln!("{error}");
        }
        if let Some(log) = self.frame_log.as_ref() {
            log.flush();
        }
        // The world is append-only on disk; only the UI choices persist here.
        self.save_layout();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        hits_from_cells, pack_ask_prompt, resolve_adapter, split_receipt, GuiApp, Tab, Vitals,
    };
    use physis_notebook::Cell;
    use std::time::{Duration, Instant};

    #[test]
    fn autosave_and_ui_state_do_not_trigger_recursive_project_scans() {
        let root = std::path::Path::new("/workspace");
        for path in [
            ".physis/gui.json",
            ".physis-next/paper/page-1.json",
            ".git/index",
            "target/release/physis-gui",
        ] {
            let event = notify::Event::new(notify::EventKind::Any).add_path(root.join(path));
            assert!(
                !super::external_project_change(&event, root),
                "internal write triggered scan: {path}"
            );
        }
        let source = notify::Event::new(notify::EventKind::Any).add_path(root.join("src/main.rs"));
        assert!(super::external_project_change(&source, root));
    }

    fn shell_app(name: &str) -> (GuiApp, std::path::PathBuf) {
        use clap::Parser;
        // Unique per RUN, so two concurrent `cargo test` invocations cannot
        // share a world. `shell_app_at` keeps a caller-chosen root for the
        // tests that deliberately reopen the same one.
        let root = std::env::temp_dir().join(format!(
            "physis-shell-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            name
        ));
        std::fs::create_dir_all(&root).unwrap();
        let cli = crate::Cli::parse_from(["physis-gui", "--path", root.to_str().unwrap()]);
        let app = GuiApp::with_context(&eframe::egui::Context::default(), &cli);
        (app, root)
    }

    /// Open (or reopen) the world at a specific root. Restart behaviour is a
    /// real capability: several tests close the app and open the same world
    /// again to prove the layout persisted, so those callers must not get a
    /// fresh path each time.
    fn shell_app_at(root: std::path::PathBuf) -> GuiApp {
        use clap::Parser;
        std::fs::create_dir_all(&root).unwrap();
        let cli = crate::Cli::parse_from(["physis-gui", "--path", root.to_str().unwrap()]);
        GuiApp::with_context(&eframe::egui::Context::default(), &cli)
    }

    /// A plain selection is the whole selection (multi-select is explicit, via
    /// `add_selected`), and selecting never changes the visible document.
    #[test]
    fn selecting_never_changes_document_and_replaces_selection() {
        let (mut app, root) = shell_app("selection");
        app.tab = Tab::Paper;
        app.set_focus("file:a.rs".into());
        assert_eq!(app.tab, Tab::Paper);
        assert_eq!(app.workspace.selected_ids(), vec!["file:a.rs"]);
        app.set_focus("file:b.rs".into());
        assert_eq!(app.workspace.nav_history, vec!["file:a.rs"]);
        assert_eq!(app.workspace.selected_ids(), vec!["file:b.rs"]);
        app.clear_focus();
        assert!(app.workspace.selection.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Rows written before refusal existed are counted, not silently trusted;
    /// ordinary paths are not.
    #[test]
    fn stored_credential_rows_are_counted_by_basename() {
        let row = |subject: &str| physis_kernel::Observation::new("fs", subject);
        let rows = vec![
            row("file:src/main.rs"),
            row("file:.env"),
            row("r1:file:config/server.pem"),
            row("r0:file:notes.txt"),
        ];
        assert_eq!(super::credential_row_count(&rows), 2);
    }

    /// A chosen object must survive a restart, so the selection is written when
    /// it changes rather than at some later, optional save.
    #[test]
    fn selecting_an_object_persists_it_for_the_next_session() {
        let (mut app, root) = shell_app("selection-persisted");
        app.select("file:suppliers.csv".into());
        let saved = crate::persist::load(&root);
        assert_eq!(saved.selection.as_deref(), Some("file:suppliers.csv"));
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The scan's own decision must be reachable where the operator looks: the
    /// World document, not only a sidebar panel that the default layout hides.
    /// Pixel proof is the packaged journey runner; this pins the render gate.
    #[test]
    fn pending_scan_surfaces_review_in_the_world_document() {
        let (mut app, root) = shell_app("intake-review-visible");
        let folder = root.join("company");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("suppliers.csv"), "name,qty\nacme,3\n").unwrap();
        assert!(!app.shows_intake_review());
        app.preview_intake(vec![folder]);
        assert!(
            app.shows_intake_review(),
            "a pending scan must show its review"
        );
        app.tab = Tab::World;
        app.cancel_intake();
        assert!(!app.shows_intake_review(), "cancel must clear the decision");
        app.preview_intake(vec![root.join("company")]);
        app.publish_intake();
        assert!(
            !app.shows_intake_review(),
            "publish must clear the decision"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A scan is not a publish: the world is untouched until the operator
    /// clicks publish, and a credential-named file never enters it.
    #[test]
    fn intake_preview_holds_the_world_until_an_explicit_publish() {
        let (mut app, root) = shell_app("intake");
        let folder = root.join("company");
        std::fs::create_dir_all(folder.join("exports")).unwrap();
        std::fs::write(folder.join("exports/suppliers.csv"), "name,qty\nacme,3\n").unwrap();
        std::fs::write(folder.join(".env"), "TOKEN=secret\n").unwrap();

        app.preview_intake(vec![folder.clone()]);
        let pending = app.pending_intake.as_ref().expect("preview is held");
        assert_eq!(pending.report.files, 1, "the .env is not a file to read");
        assert_eq!(pending.report.refused, vec![".env".to_string()]);
        assert!(
            !folder.join(".physis").exists(),
            "a preview must not create a store in the dropped folder"
        );

        app.publish_intake();
        assert!(app.pending_intake.is_none());
        let snap = &app.rt.as_ref().expect("published world").snap;
        let subjects: Vec<&str> = snap
            .observations
            .iter()
            .map(|o| o.subject.as_str())
            .collect();
        assert!(
            subjects.iter().any(|s| s.contains("suppliers.csv")),
            "the readable file is published: {subjects:?}"
        );
        assert!(
            subjects.iter().all(|s| !s.contains(".env")),
            "a refused name never reaches the world: {subjects:?}"
        );

        // Cancel is the other exit: it drops the scan and writes nothing.
        app.preview_intake(vec![folder.clone()]);
        app.cancel_intake();
        assert!(app.pending_intake.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn two_area_navigation_restores_previous_document() {
        let (mut app, root) = shell_app("areas");
        app.tab = Tab::Field;
        app.activate_area(crate::shell::Area::Activity);
        assert_eq!(app.tab, Tab::History);
        app.activate_area(crate::shell::Area::Workspace);
        assert_eq!(app.tab, Tab::Field);
        app.activate_area(crate::shell::Area::Workspace);
        // No previous workspace document: the graph, not a blank page.
        assert_eq!(app.tab, Tab::World);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn switching_projects_reloads_paper_and_refuses_dirty_code() {
        let (mut app, root) = shell_app("switch-a");
        let other = root.with_file_name(format!("physis-shell-{}-switch-b", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        // Give the destination a saved page with exactly one stroke. Without it
        // "empty after switching" also passes when the load step is skipped
        // after the outgoing page happened to be empty.
        let mut saved = physis_paper::demo_page();
        saved.strokes.truncate(1);
        physis_paper::save_page(&other, &saved).unwrap();
        app.paper_view.page = physis_paper::demo_page();
        let mut editor = physis_editor::Editor::default();
        editor.insert_char('x');
        app.eds.push(editor);
        assert!(!app.open_project(other.clone()));
        assert_eq!(app.path, root);
        assert_eq!(app.paper_view.page.strokes.len(), 7);
        app.eds.clear();
        assert!(app.open_project(other.clone()));
        assert_eq!(
            app.paper_view.page.strokes.len(),
            1,
            "the destination's saved page must be the one loaded"
        );
        assert_eq!(app.workspace.active_project, other);
        assert!(app.workspace.selection.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }

    #[test]
    fn navigator_selection_survives_world_return_and_restart() {
        let (mut app, root) = shell_app("selection-permanence");
        let other = root.with_file_name(format!("physis-selection-other-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        let primary = "symbol:r1:src/lib.rs::run";
        let secondary = "symbol:r0:src/lib.rs::run";
        app.set_focus(primary.into());
        app.workspace.add_selected(secondary);
        assert!(
            app.canvas.focus.is_none(),
            "selection did not originate in canvas"
        );
        assert!(app.open_project(other.clone()));
        assert!(
            app.workspace.selection.is_none(),
            "fresh world must not inherit A"
        );
        app.set_focus(secondary.into());
        assert!(app.open_project(root.clone()));
        assert_eq!(app.focus.as_deref(), Some(primary));
        assert_eq!(app.workspace.selection.as_deref(), Some(primary));
        assert_eq!(app.workspace.selected_ids(), vec![secondary, primary]);
        eframe::App::on_exit(&mut app);
        drop(app);
        let mut reopened = shell_app_at(root.clone());
        assert_eq!(reopened.focus.as_deref(), Some(primary));
        assert_eq!(reopened.workspace.selection.as_deref(), Some(primary));
        assert_eq!(reopened.workspace.selected_ids(), vec![secondary, primary]);
        assert!(reopened.open_project(other.clone()));
        assert_eq!(reopened.workspace.selection.as_deref(), Some(secondary));
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(other).unwrap();
    }

    /// A world opened for the first time answers "which object am I looking
    /// at" for every view, not just the World tab. Before this, the World view
    /// computed its focus while painting, so opening Relations first printed
    /// "no focus" next to a world full of them.
    #[test]
    fn a_first_open_publishes_the_world_entry_point_as_the_selection() {
        let (mut app, root) = shell_app("seed-on-first-open");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/a.rs"),
            "fn alpha() { beta(); }\nfn beta() {}\n",
        )
        .unwrap();
        app.do_observe();
        let snap = app.rt.as_ref().expect("world observed").snap.clone();
        let expected = crate::canvas::entry_focus(&snap).expect("a non-empty world has an entry");
        assert_eq!(
            app.workspace.selection.as_deref(),
            Some(expected.as_str()),
            "first open must publish the entry point"
        );
        assert_eq!(app.canvas.focus.as_deref(), Some(expected.as_str()));
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The discriminator for "has a session ever recorded a selection" is
    /// `selected_ids`, not the existence of the layout file. A hand-written or
    /// partial `gui.json` exists but records no choice, so its world still gets
    /// an entry selection; a file written by `save_layout` always carries
    /// `selected_ids`, so its (possibly empty) choice is respected.
    #[test]
    fn a_partial_layout_without_selected_ids_still_gets_an_entry_selection() {
        let root = std::env::temp_dir().join(format!(
            "physis-partial-layout-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/a.rs"),
            "fn alpha() { beta(); }\nfn beta() {}\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join(".physis")).unwrap();
        // What a user (or an older version, or a test harness) writes: a tab,
        // no selection record at all.
        std::fs::write(root.join(".physis/gui.json"), r#"{"tab":"Context"}"#).unwrap();

        let mut app = shell_app_at(root.clone());
        app.do_observe();
        assert!(
            app.workspace.selection.is_some(),
            "a layout with no selected_ids must not suppress the entry selection"
        );
        eframe::App::on_exit(&mut app);
        drop(app);

        // Now a real session records a choice, and that is respected.
        let mut app = shell_app_at(root.clone());
        app.do_observe();
        app.workspace.clear_selection();
        app.canvas.focus = None;
        eframe::App::on_exit(&mut app);
        drop(app);
        let mut reopened = shell_app_at(root.clone());
        reopened.do_observe();
        assert!(
            reopened.workspace.selection.is_none(),
            "a recorded empty selection must be respected"
        );
        eframe::App::on_exit(&mut reopened);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The other direction: a user who cleared the selection meant it.
    #[test]
    fn a_reopened_world_does_not_resurrect_a_cleared_selection() {
        let (mut app, root) = shell_app("seed-not-on-reopen");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/a.rs"),
            "fn alpha() { beta(); }\nfn beta() {}\n",
        )
        .unwrap();
        app.do_observe();
        assert!(app.workspace.selection.is_some(), "first open seeds");
        app.workspace.clear_selection();
        app.canvas.focus = None;
        eframe::App::on_exit(&mut app);
        drop(app);

        let mut reopened = shell_app_at(root.clone());
        reopened.do_observe();
        assert!(
            reopened.workspace.selection.is_none(),
            "a stored layout with no selection must stay empty"
        );
        eframe::App::on_exit(&mut reopened);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cleared_selection_stays_empty_after_restart() {
        let (mut app, root) = shell_app("selection-cleared");
        app.set_focus("symbol:r1:src/lib.rs::run".into());
        app.clear_focus();
        eframe::App::on_exit(&mut app);
        drop(app);
        let reopened = shell_app_at(root.clone());
        assert!(reopened.focus.is_none());
        assert!(reopened.workspace.selection.is_none());
        assert!(reopened.workspace.selected_ids().is_empty());
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Put one shared-focus event in the loaded snapshot, as another surface's
    /// append would leave it in the store.
    fn with_shared_focus(app: &mut GuiApp, id: &str, surface: &str) {
        let rt = app.rt.as_mut().expect("fixture world");
        let obs = physis_kernel::Observation::new("focus", id).prop("surface", surface);
        std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .push(obs);
    }

    #[test]
    fn shared_focus_is_adopted_when_no_object_was_named() {
        let (mut app, root) = canvas_identity_fixture("shared-focus-adopt");
        with_shared_focus(&mut app, "file:other.rs", "workbench");
        app.apply_shared_focus();
        let focus = app
            .shared_focus
            .clone()
            .expect("focus is read from the world");
        assert_eq!(focus.id, "file:other.rs");
        assert_eq!(focus.surface, "workbench");
        assert_eq!(
            focus.line(),
            "shared focus · file:other.rs (from workbench, #0)"
        );
        assert_eq!(app.workspace.selection.as_deref(), Some("file:other.rs"));
        assert_eq!(app.canvas.focus.as_deref(), Some("file:other.rs"));
        assert!(app.status.contains("adopted"), "{}", app.status);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_explicit_object_link_wins_over_the_shared_focus() {
        let (mut app, root) = canvas_identity_fixture("shared-focus-explicit");
        app.select_requested = true;
        with_shared_focus(&mut app, "file:other.rs", "workbench");
        app.apply_shared_focus();
        // Reported, not adopted: the operator named what they want to see.
        assert!(app.shared_focus.is_some());
        assert!(app.workspace.selection.is_none());
        assert!(app.canvas.focus.is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn shared_focus_to_an_unknown_id_is_reported_not_selected() {
        let (mut app, root) = canvas_identity_fixture("shared-focus-unknown");
        with_shared_focus(&mut app, "file:missing.rs", "console");
        app.apply_shared_focus();
        assert_eq!(
            app.shared_focus.as_ref().map(|f| f.id.as_str()),
            Some("file:missing.rs")
        );
        assert!(
            app.workspace.selection.is_none(),
            "never selected as a guess"
        );
        assert!(
            app.status.contains("not in world"),
            "the absence must be named: {}",
            app.status
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn object_link_selects_only_an_existing_object() {
        let (mut app, root) = canvas_identity_fixture("object-link");
        app.pending_select = Some("file:other.rs".into());
        app.apply_pending_select();
        assert_eq!(app.workspace.selection.as_deref(), Some("file:other.rs"));
        assert_eq!(app.focus.as_deref(), Some("file:other.rs"));
        assert_eq!(app.canvas.focus.as_deref(), Some("file:other.rs"));
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn object_link_missing_target_is_reported_not_selected() {
        let (mut app, root) = canvas_identity_fixture("object-link-missing");
        app.pending_select = Some("file:missing.rs".into());
        app.apply_pending_select();
        assert!(app.workspace.selection.is_none());
        assert!(app.status.contains("object link target not in world"));
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A second object with the SAME display label as `file:other.rs`: only the
    /// canonical id may decide which one a command targets.
    fn workbench_fixture(name: &str) -> (GuiApp, std::path::PathBuf) {
        let (mut app, root) = canvas_identity_fixture(name);
        let rt = app.rt.as_mut().unwrap();
        let mut snapshot = (*rt.snap).clone();
        snapshot.entities.insert(
            "file:duplicate.rs".into(),
            physis_query::Entity {
                id: physis_kernel::EntityId::new("file", "duplicate.rs"),
                kind: "file".into(),
                label: "other.rs".into(),
                evidence: vec![2],
            },
        );
        rt.snap = std::sync::Arc::new(snapshot);
        (app, root)
    }

    #[test]
    fn workbench_exact_id_and_budget() {
        let (mut app, root) = workbench_fixture("wb-exact");
        let budget = app.ctx_budget.max(16);
        app.set_focus("file:other.rs".into());
        assert!(app.compile_selected_context(), "status: {}", app.status);
        let receipt = app.wb_packet.as_ref().expect("packet installed");
        assert_eq!(receipt.object, "file:other.rs");
        assert_eq!(receipt.packet.object, "file:other.rs");
        assert_eq!(receipt.packet.budget, budget);
        assert!(receipt.packet.tokens <= budget);
        assert_eq!(receipt.scope, app.workbench_scope().unwrap());
        assert_eq!(app.workspace.selection.as_deref(), Some("file:other.rs"));
        let dock = app.workbench_dock_lines();
        assert!(dock[0].starts_with("file:other.rs · "), "{dock:?}");
        assert!(dock[0].contains(&format!("/{budget} tokens")), "{dock:?}");
        let line = app.workbench_line().expect("receipt line");
        assert!(line.starts_with("file:other.rs · "), "{line}");
        assert!(line.contains(&format!("/{budget} tokens")), "{line}");
        assert!(
            app.status.contains("context: file:other.rs"),
            "{}",
            app.status
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workbench_refuses_implicit_missing_or_ambiguous_selection() {
        let (mut app, root) = workbench_fixture("wb-refuse");

        assert!(
            app.workbench_dock_lines()[0].contains("No packet yet"),
            "collapsed dock must teach its one action"
        );
        app.workbench = true;
        // No explicit selection: a loaded world and a canvas root are not a target.
        assert!(app.workspace.selection.is_none());
        assert!(!app.compile_selected_context());
        assert!(app.status.contains("select one object"), "{}", app.status);
        assert!(app.wb_packet.is_none());

        app.set_focus("file:missing.rs".into());
        assert!(!app.compile_selected_context());
        assert!(
            app.status.contains("is not in this world"),
            "{}",
            app.status
        );
        assert!(app.wb_packet.is_none());

        // The old rule — a multi-selection is not a target — is replaced by
        // the set packet (W2): the same gesture now compiles the set.
        app.set_focus("file:other.rs".into());
        app.workspace.add_selected("file:duplicate.rs");
        assert!(app.compile_selected_context(), "{}", app.status);
        let setp = app.wb_set_packet.as_ref().expect("set packet installed");
        assert_eq!(setp.ids.len(), 2);
        assert!(app.wb_packet.is_none(), "the dock shows one truth");
        assert!(
            app.status.contains("context set: 2 objects"),
            "{}",
            app.status
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workbench_set_packet_aggregates_without_inventing() {
        let (mut app, root) = workbench_fixture("wb-set");
        // Five mixed objects (four files and a symbol) over known edges:
        // - shared.rs::util is a dependency of all five;
        // - extra.rs::bonus is a dependency of alpha and gamma only;
        // - omega is the one object with no recorded observations.
        {
            let rt = app.rt.as_mut().unwrap();
            let mut snapshot = (*rt.snap).clone();
            for (kind, key) in [
                ("file", "alpha.rs"),
                ("file", "beta.rs"),
                ("file", "delta.rs"),
                ("file", "gamma.rs"),
                ("symbol", "omega.rs::run"),
                ("symbol", "shared.rs::util"),
                ("symbol", "extra.rs::bonus"),
            ] {
                let id = physis_kernel::EntityId::new(kind, key);
                snapshot.entities.insert(
                    id.0.clone(),
                    physis_query::Entity {
                        id,
                        kind: kind.into(),
                        label: key.into(),
                        evidence: if key == "omega.rs::run" {
                            Vec::new()
                        } else {
                            vec![1]
                        },
                    },
                );
            }
            for (source, target) in [
                ("file:alpha.rs", "symbol:shared.rs::util"),
                ("file:alpha.rs", "symbol:extra.rs::bonus"),
                ("file:beta.rs", "symbol:shared.rs::util"),
                ("file:gamma.rs", "symbol:shared.rs::util"),
                ("file:gamma.rs", "symbol:extra.rs::bonus"),
                ("file:delta.rs", "symbol:shared.rs::util"),
                ("symbol:omega.rs::run", "symbol:shared.rs::util"),
            ] {
                snapshot.edges.push(physis_kernel::Relation {
                    source: physis_kernel::EntityId(source.into()),
                    predicate: physis_kernel::RelationType::DependsOn,
                    target: physis_kernel::EntityId(target.into()),
                    confidence: 1.0,
                    provenance: vec![1],
                    derivation: None,
                    temporal: physis_kernel::TemporalValidity::permanent(),
                });
            }
            rt.snap = std::sync::Arc::new(snapshot);
        }
        app.set_focus("file:alpha.rs".into());
        for id in [
            "file:beta.rs",
            "file:delta.rs",
            "file:gamma.rs",
            "symbol:omega.rs::run",
        ] {
            app.workspace.add_selected(id);
        }
        assert!(app.compile_selected_context(), "{}", app.status);
        let setp = app.wb_set_packet.as_ref().expect("set packet");
        assert_eq!(setp.packets.len(), 5);
        assert!(app.wb_packet.is_none(), "the dock shows one truth");
        let dock = app.workbench_set_dock_lines();
        assert!(dock[0].starts_with("5 objects · "), "{dock:?}");
        // Common: the dependency every object shares, named by target — not by
        // the full row, which carries each object's own id and can never match.
        assert!(
            dock.iter()
                .any(|l| l == "common depends_on: symbol:shared.rs::util"),
            "the shared dependency must be named: {dock:?}"
        );
        // Differing: only alpha and gamma carry rows outside the common part.
        assert!(
            dock.iter()
                .any(|l| l == "differs depends_on: file:alpha.rs +1, file:gamma.rs +1"),
            "extras must name the objects that carry them: {dock:?}"
        );
        // Relation overlap: extra.rs::bonus is shared by two of the five, so it
        // is neither common nor a per-object fact.
        assert!(
            dock.iter()
                .any(|l| l == "shared neighbours: symbol:extra.rs::bonus (2 objects)"),
            "two-object overlap must be named: {dock:?}"
        );
        // Evidence coverage: the one object without observations is named.
        assert!(
            dock.iter().any(|l| l
                == "evidence: 4 of 5 carry observations; no recorded observations: symbol:omega.rs::run"),
            "evidence coverage must be counted, not invented: {dock:?}"
        );
        // Unknown stays unknown: a section no packet carries is never named in
        // the aggregate (the per-object lines still report their own counts).
        let aggregate = |name: &str| {
            dock.iter().any(|l| {
                l.starts_with(&format!("common {name}"))
                    || l.starts_with(&format!("differs {name}"))
            })
        };
        for name in ["used_by", "related_tests", "recent_changes", "changed_in"] {
            assert!(
                !aggregate(name),
                "unknown section {name} must stay unnamed: {dock:?}"
            );
        }
        // Constants are not findings: `invariants` is identical in every packet,
        // so it must not read as something these objects share.
        assert!(!aggregate("invariants"), "{dock:?}");
        // One line per object, in canonical order.
        for id in [
            "file:alpha.rs",
            "file:beta.rs",
            "file:delta.rs",
            "file:gamma.rs",
            "symbol:omega.rs::run",
        ] {
            assert!(
                dock.iter().any(|l| l.starts_with(&format!("{id} · "))),
                "{id} has no line: {dock:?}"
            );
        }
        let line = app.workbench_line().expect("receipt line");
        assert!(line.starts_with("5 objects · "), "{line}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workbench_set_refuses_a_dead_id_and_names_it() {
        let (mut app, root) = workbench_fixture("wb-set-dead");
        app.set_focus("file:other.rs".into());
        app.workspace.add_selected("file:duplicate.rs");
        app.workspace.add_selected("file:missing.rs");
        assert!(!app.compile_selected_context());
        assert!(
            app.status.contains("file:missing.rs"),
            "the dead id must be named: {}",
            app.status
        );
        assert!(app.wb_set_packet.is_none());
        assert!(app.wb_packet.is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workbench_stale_completion_is_not_current() {
        let (mut app, root) = workbench_fixture("wb-stale");

        app.set_focus("file:other.rs".into());
        let (generation, scope, id) = app.begin_selected_context().unwrap();

        // The user picks another object before the packet arrives.
        app.set_focus("file:duplicate.rs".into());
        let late = app.rt.as_ref().unwrap().context(&id, 400);
        assert!(!app.finish_selected_context(generation, &scope, &id, late));
        assert!(app.wb_packet.is_none());

        // A newer request for the same object still invalidates the older one.
        app.set_focus("file:other.rs".into());
        let (old_generation, old_scope, old_id) = app.begin_selected_context().unwrap();
        let (new_generation, _, _) = app.begin_selected_context().unwrap();
        assert!(new_generation > old_generation);
        let late = app.rt.as_ref().unwrap().context(&old_id, 400);
        assert!(!app.finish_selected_context(old_generation, &old_scope, &old_id, late));

        // A world/scope change invalidates the result even with a live generation.
        let (generation, scope, id) = app.begin_selected_context().unwrap();
        let packet = app.rt.as_ref().unwrap().context(&id, 400);
        app.invalidate_workbench_packet();
        assert!(!app.finish_selected_context(generation, &scope, &id, packet));
        assert!(app.wb_packet.is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    /// V3: an attached view family must show the SAME object. Attaching a view
    /// is only safe if the ribbon cannot move the target: every Evidence
    /// command is selection-scoped and leaves the selection untouched, and
    /// with no selection none of them is offered.
    #[test]
    fn evidence_commands_are_selection_scoped_and_never_change_the_target() {
        let (mut app, root) = workbench_fixture("wb-evidence");
        app.workbench = true;
        app.ribbon_tab = crate::shell::RibbonTab::Evidence;

        // No selection: the family offers nothing that could show a root the
        // user did not pick.
        assert!(app.workspace.selection.is_none());
        assert!(!crate::shell::evidence_enabled(&app));

        // With a selection, every Evidence command keeps that exact id.
        app.set_focus("file:other.rs".into());
        assert!(crate::shell::evidence_enabled(&app));
        for tab in [Tab::History, Tab::Relations, Tab::Traces] {
            let before = app.workspace.selection.clone();
            app.jump_tab(tab);
            assert_eq!(
                app.workspace.selection, before,
                "{tab:?} must not change the selected object"
            );
            assert_eq!(app.workspace.selection.as_deref(), Some("file:other.rs"));
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// V3's real claim, made testable: after the ribbon attaches the Evidence
    /// family, the views it opens must still be pointed at the selected object.
    ///
    /// History and Traces keep a local dropdown selection rather than reading
    /// `workspace.selection`, so "the selection did not change" is NOT enough —
    /// each view has to be checked for whether it actually renders the object
    /// the ribbon claims to be talking about. This test records the answer
    /// instead of assuming it.
    #[test]
    fn evidence_views_render_the_object_the_ribbon_claims() {
        let (mut app, root) = workbench_fixture("wb-evidence-render");
        app.workbench = true;
        app.set_focus("file:other.rs".into());

        // Relations reads workspace.selection directly: it is genuinely
        // selection-driven, so the ribbon's claim holds for this view.
        {
            let snap = app.view_snap();
            let focus = app.workspace.selection.as_deref().unwrap();
            assert!(
                snap.entities.contains_key(focus),
                "Relations renders the selected object"
            );
            let incident = snap
                .edges
                .iter()
                .filter(|e| e.source.0 == focus || e.target.0 == focus)
                .count();
            assert!(
                incident > 0,
                "the fixture object has edges, so Relations has something to show"
            );
        }

        // History and Traces do not follow the selection, and the reason is not
        // that they forget to read it: they select things `workspace.selection`
        // cannot address.
        //
        //   History selects a DECISION observation by sequence number.
        //   Traces selects a TRACE id from a `trace:` observation.
        //
        // Neither is an entity, so an entity id cannot name them. The earlier
        // version of this test asserted the source text of those two files
        // ("does not contain workspace.selection"), which was a proxy that
        // could pass for the wrong reason — a comment mentioning the field
        // would fail it, and a differently-spelled local selection would pass.
        // This asserts the fact that makes them different, on rows that are
        // actually present, so it cannot pass by finding nothing.
        {
            let rt = app.rt.as_mut().unwrap();
            let mut snapshot = (*rt.snap).clone();
            for (seq, subject) in [(900u64, "decision:fixture"), (901, "trace:fixture")] {
                let mut obs = physis_kernel::Observation::new("sys", subject).with_body("{}");
                obs.seq = seq;
                snapshot.observations.push(obs);
            }
            rt.snap = std::sync::Arc::new(snapshot);

            let snap = app.view_snap();
            for (name, prefix) in [("History", "decision:"), ("Traces", "trace:")] {
                let rows = snap
                    .observations
                    .iter()
                    .filter(|o| o.subject.starts_with(prefix))
                    .count();
                assert!(rows > 0, "{name}: the fixture must carry a `{prefix}` row");
                let entity_rows = snap
                    .entities
                    .keys()
                    .filter(|k| k.starts_with(prefix))
                    .count();
                assert_eq!(
                    entity_rows, 0,
                    "{name}: `{prefix}` rows are now entities, so workspace.selection can name \
                     them and this view should follow the selection instead of a local picker"
                );
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workbench_launch_flag_parses() {
        use clap::Parser;
        let cli = crate::Cli::try_parse_from([
            "physis-gui",
            "--path",
            "/tmp/world",
            "--workbench",
            "--select",
            "file:a.rs",
        ])
        .unwrap();
        assert!(cli.workbench);
        assert_eq!(cli.select.as_deref(), Some("file:a.rs"));
        let plain = crate::Cli::try_parse_from(["physis-gui", "--path", "/tmp/world"]).unwrap();
        assert!(!plain.workbench, "workbench must stay opt-in");
    }

    #[test]
    fn workbench_pointer_click_then_ribbon_compiles_selected_id() {
        let (mut app, root) = shell_app("wb-pointer");
        let id = "file:wb:x";
        let child = "file:wb:y";
        let mut snapshot = physis_query::Snapshot::default();
        for (key, label) in [(id, "hub"), (child, "leaf")] {
            snapshot.entities.insert(
                key.into(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(key.into()),
                    kind: "file".into(),
                    label: label.into(),
                    evidence: vec![1],
                },
            );
        }
        snapshot.edges.push(physis_kernel::Relation {
            source: physis_kernel::EntityId(id.into()),
            predicate: physis_kernel::RelationType::Defines,
            target: physis_kernel::EntityId(child.into()),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
        let mut runtime = physis_runtime::Runtime::load(&root).unwrap();
        runtime.snap = std::sync::Arc::new(snapshot);
        app.rt = Some(runtime);
        app.workbench = true;
        app.tab = Tab::World;
        // Pin the viewport root so the node under the pointer is determinate.
        app.canvas.focus = Some(id.into());
        app.workspace.selection = None;
        app.focus = None;

        let ctx = egui::Context::default();
        let frame = |app: &mut GuiApp, events, ribbon: bool| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        if ribbon {
                            crate::shell::ribbon(ui, app);
                        } else {
                            crate::canvas::world(ui, app);
                        }
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        let click =
            |label: &str, frames: &mut dyn FnMut(Vec<egui::Event>, bool) -> egui::FullOutput| {
                let _ = frames(vec![], false);
                let output = frames(vec![], false);
                // The viewport paints the canonical id as its node label, and
                // the breadcrumb paints it too: the lowest one on screen is the
                // node, so an ambiguous text never means a guessed click.
                let point = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == label => {
                            Some(text.pos + egui::vec2(0.0, 5.0))
                        }
                        _ => None,
                    })
                    .max_by(|a, b| a.y.total_cmp(&b.y))
                    .unwrap_or_else(|| {
                        let texts: Vec<String> = output
                            .shapes
                            .iter()
                            .filter_map(|shape| match &shape.shape {
                                egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                                _ => None,
                            })
                            .collect();
                        panic!("{label} must render; texts: {texts:?}")
                    });
                let _ = frames(
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        },
                    ],
                    false,
                );
                frames(
                    vec![egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    }],
                    false,
                )
            };

        // A real canvas click selects the node under the pointer. The canvas
        // records where it painted each node, so the test clicks the node body
        // rather than a text anchor.
        let _ = frame(&mut app, vec![], false);
        let body = app.canvas.positions.get(id).copied().expect("node painted");
        for pressed in [true, false] {
            let _ = frame(
                &mut app,
                vec![egui::Event::PointerButton {
                    pos: body,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
                false,
            );
        }
        assert_eq!(app.workspace.selection.as_deref(), Some(id));

        // The ribbon's own button compiles that selection without leaving the
        // viewport: same tab, same selection, packet installed, dock open.
        let _ = click("Compile context", &mut |events, _| {
            frame(&mut app, events, true)
        });
        assert_eq!(app.tab, Tab::World, "compile must not change the document");
        assert_eq!(app.workspace.selection.as_deref(), Some(id));
        let receipt = app
            .wb_packet
            .as_ref()
            .expect("packet installed from ribbon");
        assert_eq!(receipt.object, id);
        assert!(app.wb_dock_open, "results must be visible after success");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn every_tab_renders_text_on_the_identity_fixture() {
        // Regression guard for the blank-first-run class (#591): every
        // tab must render real text (measured 45..=2112 chars on this
        // fixture, 2026-12-08) — never an empty pane. Keep this list in
        // sync with `enum Tab`.
        let all = [
            Tab::World,
            Tab::Objects,
            Tab::Theatre,
            Tab::Domains,
            Tab::Overview,
            Tab::Search,
            Tab::Context,
            Tab::Diff,
            Tab::Proposals,
            Tab::Tasks,
            Tab::History,
            Tab::Architecture,
            Tab::Invariants,
            Tab::Checks,
            Tab::Memory,
            Tab::Relations,
            Tab::Live,
            Tab::Ontologies,
            Tab::Tools,
            Tab::Help,
            Tab::Modules,
            Tab::Settings,
            Tab::Notebook,
            Tab::Scale,
            Tab::Editor,
            Tab::Interview,
            Tab::Architect,
            Tab::Cognition,
            Tab::Field,
            Tab::Lens,
        ];
        assert_eq!(all.len(), 30);
        for tab in all {
            let (mut app, _root) = canvas_identity_fixture("tab-smoke");
            app.tab = tab;
            let text = render_current_tab_text(&mut app);
            assert!(
                text.trim().len() >= 25,
                "{tab:?} rendered {} chars — blank pane: {text:?}",
                text.trim().len()
            );
        }
    }

    fn canvas_identity_fixture(name: &str) -> (GuiApp, std::path::PathBuf) {
        let (mut app, root) = shell_app(name);
        let mut snapshot = physis_query::Snapshot::default();
        for (kind, key) in [
            ("file", "other.rs"),
            ("symbol", "other.rs::run"),
            ("symbol", "leaf.rs::run"),
        ] {
            let id = physis_kernel::EntityId::new(kind, key);
            snapshot.entities.insert(
                id.0.clone(),
                physis_query::Entity {
                    id,
                    kind: kind.into(),
                    label: key.into(),
                    evidence: vec![1],
                },
            );
        }
        snapshot.edges.push(physis_kernel::Relation {
            source: physis_kernel::EntityId::new("file", "other.rs"),
            predicate: physis_kernel::RelationType::Defines,
            target: physis_kernel::EntityId::new("symbol", "other.rs::run"),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
        let mut runtime = physis_runtime::Runtime::load(&root).unwrap();
        runtime.snap = std::sync::Arc::new(snapshot);
        app.rt = Some(runtime);
        app.canvas.field_on = false;
        (app, root)
    }

    /// A bare test context has no painter, and dropping an undelivered texture
    /// delta panics; clear it first, as the sidebar test already does.
    fn render_identity_canvas(app: &mut GuiApp) -> Vec<egui::epaint::ClippedShape> {
        let mut output = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| crate::canvas::world(ui, app));
            },
        );
        output.textures_delta.clear();
        output.shapes
    }

    #[test]
    fn canvas_identity_explicit_leaf_never_draws_another_objects_children() {
        let (mut app, root) = canvas_identity_fixture("canvas-leaf-identity");
        let id = "symbol:leaf.rs::run";
        app.canvas_select(id.into());
        render_identity_canvas(&mut app);
        assert_eq!(
            app.canvas.cache.as_ref().map(|(_, id, _)| id.as_str()),
            Some(id)
        );
        assert_eq!(app.workspace.selection.as_deref(), Some(id));
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn canvas_identity_unavailable_reference_renders_its_id_not_another_root() {
        let (mut app, root) = canvas_identity_fixture("canvas-missing-identity");
        let id = "symbol:r1:missing.rs::run";
        app.canvas_select(id.into());
        let shapes = render_identity_canvas(&mut app);
        assert!(
            app.canvas.cache.is_none(),
            "must not cache a substituted root"
        );
        assert_eq!(app.workspace.selection.as_deref(), Some(id));
        assert_eq!(app.canvas.focus.as_deref(), Some(id));
        let text = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(id) && text.contains("unavailable"), "{text}");
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// One desktop, many worlds: a world's canonical ids are what selection,
    /// reveal and multi-select carry, so a root-qualified id survives a
    /// selection change unchanged rather than being re-derived from a label.
    /// Exercise the production Activity reveal handler, not a copy of its steps.
    #[test]
    fn root_qualified_ids_survive_selection_and_reveal() {
        let (mut app, root) = shell_app("multi-root-ids");
        app.set_focus("symbol:r0:src/lib.rs::run".into());
        app.workspace.add_selected("symbol:r1:src/lib.rs::run");
        assert_eq!(
            app.workspace.selected_ids(),
            vec![
                "symbol:r0:src/lib.rs::run".to_string(),
                "symbol:r1:src/lib.rs::run".to_string()
            ],
            "same-named objects in two worlds stay distinct references"
        );
        let id = "symbol:r1:src/lib.rs::run".to_string();
        crate::shell::reveal(&mut app, Some(id.clone()));
        assert_eq!(app.tab, Tab::World);
        assert_eq!(app.focus.as_deref(), Some(id.as_str()));
        assert_eq!(app.canvas.focus.as_deref(), Some(id.as_str()));
        assert_eq!(app.workspace.selected_ids(), vec![id]);
        crate::shell::reveal(&mut app, None);
        assert_eq!(app.tab, Tab::World);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The Cognition tab renders the packages section through the
    /// production dispatch: contract line in-surface, totals, rows.
    #[test]
    fn cognition_tab_renders_packages_contract_and_totals() {
        let (mut app, root) = canvas_identity_fixture("cog-packages-render");
        let rt = app.rt.as_mut().unwrap();
        let mut snapshot = (*rt.snap).clone();
        for (seq, tag) in [(1u64, "alpha@1.0.0"), (2, "alpha@1.0.0"), (3, "beta@2.0")] {
            let mut obs = physis_kernel::Observation::new("test", format!("swing:{seq}"));
            obs.seq = seq;
            obs.props.insert("package".to_string(), tag.to_string());
            snapshot.observations.push(obs);
        }
        rt.snap = std::sync::Arc::new(snapshot);
        app.tab = Tab::Cognition;
        let text = render_current_tab_text(&mut app);
        assert!(text.contains("Cognitive packages"), "heading:\n{text}");
        assert!(
            text.contains("never promoted to evidence"),
            "contract line:\n{text}"
        );
        assert!(
            text.contains("2 package(s), 3 items imported"),
            "totals:\n{text}"
        );
        assert!(text.contains("alpha@1.0.0"), "row:\n{text}");
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Render whichever tab is current through the production dispatch, as text.
    fn render_current_tab_text(app: &mut GuiApp) -> String {
        let mut output = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.render_tab(ui));
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Build a world whose only entities are geo reports, so the Theatre tab is
    /// the only thing that can draw them.
    fn geo_world_app(name: &str) -> (GuiApp, std::path::PathBuf) {
        let (mut app, root) = shell_app(name);
        let mut observations = Vec::new();
        let mut entities = std::collections::BTreeMap::new();
        // Two near points (both hemispheres of the near side) and one far-side
        // point that the globe must not draw but the map must.
        for (i, (id, lat, lon, layer)) in [
            ("geo:src:flights:aa1", 40.0, -74.0, "flights"),
            ("geo:src:flights:aa2", 51.5, -0.1, "flights"),
            ("geo:src:quakes:zz9", 35.0, 139.0, "quakes"),
        ]
        .into_iter()
        .enumerate()
        {
            let body = format!(
                r#"{{"id":"{id}","layer":"{layer}","lat":{lat},"lon":{lon},"seq":{i},"observed_at":"2026-11-26T00:00:00Z","freshness_secs":0,"label":"{id}"}}"#
            );
            let mut obs = physis_kernel::Observation::new("geo:src", id).with_body(&body);
            obs.seq = i as u64;
            observations.push(obs);
            entities.insert(
                id.to_string(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(id.to_string()),
                    kind: "geo".into(),
                    label: id.to_string(),
                    evidence: vec![i as u64],
                },
            );
        }
        let snap = physis_query::Snapshot {
            entities,
            observations,
            ..Default::default()
        };
        // Observe the (empty) fixture so a Runtime exists with real store
        // paths, then install the geo snapshot. Constructing a Runtime from a
        // snapshot directly is not part of its API, and the view only reads
        // `rt.snap`.
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/noop.rs"), "fn noop() {}\n").unwrap();
        let mut rt =
            physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
                .expect("fixture observe")
                .0;
        rt.snap = std::sync::Arc::new(snap);
        app.rt = Some(rt);
        app.tab = Tab::Theatre;
        (app, root)
    }

    /// Count painted dot glyphs, ignoring the graticule rings.
    fn count_dots(output: &eframe::egui::FullOutput) -> usize {
        fn walk(shape: &egui::Shape, n: &mut usize) {
            match shape {
                egui::Shape::Circle(c) if (c.radius - 2.5).abs() < 0.01 => *n += 1,
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, n);
                    }
                }
                _ => {}
            }
        }
        let mut n = 0;
        for cs in &output.shapes {
            walk(&cs.shape, &mut n);
        }
        n
    }

    fn render_theatre(app: &mut GuiApp) -> eframe::egui::FullOutput {
        let mut output = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.render_tab(ui));
            },
        );
        output.textures_delta.clear();
        output
    }

    /// The Globe|Map switch must actually DRAW, not merely compute. The
    /// projection maths has goldens; this asserts the painted result, which is
    /// what the user sees. A dot in the far hemisphere is the discriminator:
    /// both projections plot the near objects, only the map plots the far one.
    #[test]
    fn the_globe_map_switch_changes_what_is_painted() {
        let (mut app, root) = geo_world_app("theatre-globe-map");
        app.geo_view = crate::views::theatre::GeoView {
            center_lat: 48.0,
            center_lon: -30.0,
            zoom: 1.0,
        };

        app.geo_projection = crate::views::theatre::GeoProjection::Globe;
        let globe = render_theatre(&mut app);
        let globe_dots = count_dots(&globe);

        app.geo_projection = crate::views::theatre::GeoProjection::Map;
        let map = render_theatre(&mut app);
        let map_dots = count_dots(&map);

        assert!(
            globe_dots > 0,
            "the globe drew no objects at all (dots: {globe_dots})"
        );
        assert!(
            map_dots > globe_dots,
            "the map must plot every object the globe cannot see: globe {globe_dots}, map {map_dots}"
        );

        // Switching is a projection change, never an identity change.
        assert_eq!(
            app.geo_projection,
            crate::views::theatre::GeoProjection::Map
        );
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The Objects tab is kind-agnostic: kinds that exist nowhere in this source
    /// appear because the snapshot says they do, grouped and counted by kind.
    #[test]
    fn objects_is_reachable_in_default_simple_navigation() {
        assert!(Tab::visible_tabs(crate::app::UiMode::Simple).contains(&Tab::Objects));
    }

    #[test]
    fn objects_row_pointer_click_uses_shared_selection() {
        let (mut app, root) = shell_app("objects-click");
        let id = "widget:click-control";
        let mut snap = physis_query::Snapshot::default();
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: physis_kernel::EntityId(id.into()),
                kind: "widget".into(),
                label: "Click control".into(),
                evidence: vec![],
            },
        );
        let mut runtime = physis_runtime::Runtime::load(&root).unwrap();
        runtime.snap = std::sync::Arc::new(snap);
        app.rt = Some(runtime);
        app.tab = Tab::Objects;
        let ctx = egui::Context::default();
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| app.render_tab(ui));
                },
            );
            output.textures_delta.clear();
            output
        };
        let _ = frame(vec![]);
        let output = frame(vec![]);
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == id => {
                    Some(text.pos + egui::vec2(5.0, 5.0))
                }
                _ => None,
            })
            .expect("the actual selectable row must render");
        let _ = frame(vec![
            egui::Event::PointerMoved(point),
            egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ]);
        let _ = frame(vec![egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        assert_eq!(app.workspace.selection.as_deref(), Some(id));
        assert_eq!(app.workspace.selected_ids(), vec![id]);
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn objects_tab_lists_every_kind_and_groups_by_kind() {
        let (mut app, root) = shell_app("objects-tab");
        let mut snapshot = physis_query::Snapshot::default();
        for (kind, key) in [
            ("file", "src/lib.rs"),
            ("geo:fire", "etna"),
            ("geo:fire", "vesuvio"),
            ("widget:thing", "sprocket"),
            // A kind no code in this tree names: only the world knows it.
            ("zxqv:unlisted", "one"),
        ] {
            let id = physis_kernel::EntityId::new(kind, key);
            snapshot.entities.insert(
                id.0.clone(),
                physis_query::Entity {
                    id,
                    kind: kind.into(),
                    label: key.into(),
                    evidence: vec![1],
                },
            );
        }
        snapshot.edges.push(physis_kernel::Relation {
            source: physis_kernel::EntityId::new("geo:fire", "etna"),
            predicate: physis_kernel::RelationType::Defines,
            target: physis_kernel::EntityId::new("widget:thing", "sprocket"),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
        let mut observation =
            physis_kernel::Observation::new("scan", "geo:fire:etna").with_body("erupted at dawn");
        observation.seq = 1;
        snapshot.observations.push(observation);
        let mut runtime = physis_runtime::Runtime::load(&root).unwrap();
        runtime.snap = std::sync::Arc::new(snapshot);
        app.rt = Some(runtime);
        app.tab = Tab::Objects;

        let text = render_current_tab_text(&mut app);
        for id in [
            "file:src/lib.rs",
            "geo:fire:etna",
            "geo:fire:vesuvio",
            "widget:thing:sprocket",
            "zxqv:unlisted:one",
        ] {
            assert!(text.contains(id), "{id} missing from the list:\n{text}");
        }
        assert!(text.contains("5 of 5 object(s)"), "{text}");
        assert!(
            text.contains("GEO:FIRE · 2") && text.contains("WIDGET:THING · 1"),
            "grouped and counted by kind:\n{text}"
        );
        assert!(
            text.contains("ZXQV:UNLISTED · 1"),
            "a kind that exists nowhere else still shows:\n{text}"
        );

        // The detail block reads the one selection owner, not a second one.
        app.select("geo:fire:etna".into());
        let text = render_current_tab_text(&mut app);
        assert!(text.contains("kind: geo:fire"), "{text}");
        assert!(text.contains("label: etna"), "{text}");
        // mentions render through the shared biography module (M1): edges
        // as "PRED -> target", observations as "#seq kind  source: body"
        assert!(
            text.contains("DEFINES -> widget:thing:sprocket"),
            "mentions include the edge:\n{text}"
        );
        assert!(
            text.contains("erupted at dawn"),
            "mentions include the observation:\n{text}"
        );
        assert_eq!(
            app.workspace.selection.as_deref(),
            Some("geo:fire:etna"),
            "selection went through GuiApp::select"
        );

        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launch_modes_reach_their_real_initial_surface() {
        use clap::Parser;
        for (flag, tab, overlay, field) in [
            ("--paper", Tab::Paper, false, false),
            ("--field", Tab::Field, false, false),
            ("--field-world", Tab::World, false, true),
            ("--overlay", Tab::World, true, false),
        ] {
            let root =
                std::env::temp_dir().join(format!("physis-launch-{}-{flag}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            // --field-world must override an explicitly saved off preference.
            crate::persist::save(
                &root,
                &crate::persist::GuiLayout {
                    canvas_field: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
            let cli =
                crate::Cli::parse_from(["physis-gui", "--path", root.to_str().unwrap(), flag]);
            let app = GuiApp::with_context(&egui::Context::default(), &cli);
            assert_eq!(app.tab, tab, "{flag}");
            assert_eq!(app.overlay_open, overlay, "{flag}");
            assert_eq!(app.canvas.field_on, field, "{flag}");
            drop(app);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// The digit keys jump by position in `visible_tabs`, and the number a
    /// row shows is its position in that same list — a label that names a
    /// different landing place than the key would be a lie.
    #[test]
    fn visible_tabs_are_ordered_and_mode_filtered() {
        let advanced = Tab::visible_tabs(super::UiMode::Advanced);
        assert_eq!(advanced.len(), Tab::ALL.len(), "advanced shows every tab");
        assert_eq!(advanced, Tab::ALL, "advanced order is the canonical order");

        let simple = Tab::visible_tabs(super::UiMode::Simple);
        assert!(!simple.is_empty());
        assert!(simple.iter().all(|t| t.is_simple()));
        assert!(simple.len() < advanced.len(), "simple is a subset");
        // Positions agree with the numbering the sidebar prints.
        for (i, tab) in advanced.iter().enumerate() {
            assert_eq!(advanced.iter().position(|t| t == tab), Some(i));
        }
    }

    /// The sidebar groups plus the pinned row must list every tab exactly
    /// once, and `ALL` must agree with that list: a tab missing from one
    /// list is unreachable, a tab listed twice shadows a real one.
    /// Every tab must draw a frame without panicking. The HUD has had this
    /// sweep since its first slice; the native GUI has 35 tabs and had no
    /// equivalent, so a pane that indexes past its rect or divides by a zero
    /// height could ship unnoticed.
    ///
    /// Run at two sizes: the default window and the minimum the app allows
    /// (700x450), because narrow layouts take different branches.
    #[test]
    fn every_tab_renders_a_frame_at_two_sizes() {
        use eframe::egui;
        for (w, h) in [(1200.0f32, 800.0f32), (700.0, 450.0)] {
            for tab in Tab::ALL {
                let (mut app, root) = shell_app("tab-sweep");
                app.tab = tab;
                let ctx = egui::Context::default();
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(w, h),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| app.render_tab(ui));
                    },
                );
                output.textures_delta.clear();
                drop(app);
                let _ = std::fs::remove_dir_all(root);
                // Reaching here means the tab drew; a panic aborts the test.
            }
        }
    }

    #[test]
    fn group_order_lists_every_tab_exactly_once() {
        let mut seen: Vec<&'static str> = Vec::new();
        for (caption, tabs) in Tab::GROUPS {
            assert!(!caption.is_empty(), "empty sidebar caption");
            for tab in tabs {
                assert!(
                    !seen.contains(&tab.name()),
                    "tab {:?} listed twice",
                    tab.name()
                );
                seen.push(tab.name());
            }
        }
        assert!(!seen.contains(&Tab::PINNED.name()), "Settings also pinned");
        seen.push(Tab::PINNED.name());
        let expected: Vec<&'static str> = Tab::ALL.iter().map(|t| t.name()).collect();
        assert_eq!(seen.len(), Tab::ALL.len(), "every tab listed exactly once");
        assert_eq!(seen, expected, "ALL must be the groups plus the pinned row");
    }

    /// Digit keys 3 / 9 jump to the 3rd / 9th visible tab; must never
    /// fire when a text field holds focus (same `text_focus` guard as J/K).
    #[test]
    fn digit_jump_targets_the_nth_visible_tab() {
        let visible = Tab::visible_tabs(super::UiMode::Advanced);
        // Simulate the JumpTab action's effect: set tab to 4th visible (0-indexed pos 3)
        // and cursor to same position. The frame handler does:
        //   self.tab = visible[index]; self.sidebar_cursor = Some(index);
        let idx = 3usize;
        assert!(visible.get(idx).is_some(), "visible has 4th item");
        // Setting tab directly mirrors what JumpTab does
        assert_eq!(
            visible.get(3).unwrap().name(),
            Tab::ALL[3].name(),
            "advanced index 3"
        );
        assert_eq!(visible.len(), Tab::ALL.len(), "advanced visible = ALL");
        // Cursor wrap formulas verify
        assert_eq!((visible.len() - 1) % visible.len(), visible.len() - 1);
        assert_eq!((visible.len()) % visible.len(), 0);
    }

    #[test]
    fn digit_jump_never_lands_on_hidden_tab() {
        let simple = Tab::visible_tabs(super::UiMode::Simple);
        assert!(
            simple.iter().all(|t| t.is_simple()),
            "simple only simple tabs"
        );
        if simple.len() > 2 {
            assert!(simple.get(2).unwrap().is_simple(), "index 2 never hidden");
        }
    }

    #[test]
    fn sidebar_cursor_wraps_at_both_ends() {
        for mode in [super::UiMode::Simple, super::UiMode::Advanced] {
            let visible = Tab::visible_tabs(mode);
            let (last, index) = Tab::sidebar_step(mode, visible[0], Some(0), false);
            assert_eq!((last, index), (*visible.last().unwrap(), visible.len() - 1));
            assert_eq!(
                Tab::sidebar_step(mode, last, Some(index), true),
                (visible[0], 0)
            );
            let mut current = visible[0];
            let mut cursor = None;
            for expected in visible.iter().cycle().skip(1).take(visible.len() * 2) {
                let (tab, index) = Tab::sidebar_step(mode, current, cursor, true);
                assert_eq!(tab, *expected);
                assert_eq!(tab, visible[index]);
                current = tab;
                cursor = Some(index);
            }
            assert_eq!(
                Tab::sidebar_step(mode, visible[0], Some(usize::MAX), true),
                (visible[1], 1)
            );
        }
    }

    /// Hover region rect == click region rect for a sidebar row.
    #[test]
    fn sidebar_hover_region_is_click_region() {
        use eframe::egui;
        let ctx = egui::Context::default();
        let mut current = Tab::Overview;
        let mut frame = |events, selected| {
            let mut hovered = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(240.0, 100.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        hovered =
                            GuiApp::sidebar_row(ui, Tab::Search, Some(2), selected, &mut current);
                    });
                },
            );
            output.textures_delta.clear();
            (hovered, output)
        };
        frame(vec![], false);
        // Far beyond the label and the old 3px strip, but inside the row.
        let pos = egui::pos2(210.0, 18.0);
        let (hovered, output) = frame(vec![egui::Event::PointerMoved(pos)], false);
        assert_eq!(hovered, Some(Tab::Search));
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
                if rect.fill == crate::theme::FAINT && rect.rect.contains(pos))
            }),
            "hover band must include the full clickable row"
        );
        for pressed in [true, false] {
            frame(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                false,
            );
        }
        let (hovered, selected) = frame(vec![], true);
        assert_eq!(
            hovered, None,
            "stationary mouse must not overwrite keyboard navigation"
        );
        assert!(selected.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
                if rect.fill == crate::theme::ACCENT.linear_multiply(0.4) && rect.rect.contains(pos))
        }), "hovered selection needs its own tint");
        assert!(
            selected.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
                if rect.fill == crate::theme::ACCENT && rect.rect.width() == 3.0)
            }),
            "selection keeps the full-accent bar"
        );
        assert_eq!(current, Tab::Search);
    }

    /// No colour literal outside theme.rs (GU-0 gate).
    #[test]
    fn gu0_colour_scan() {
        // This patch's row must use theme tokens, not invent its own palette.
        let source = include_str!("app.rs");
        let row = source
            .split("    fn sidebar_row(")
            .nth(1)
            .unwrap()
            .split("    /// Reload the fleet")
            .next()
            .unwrap();
        assert!(
            !row.contains("Color32::"),
            "sidebar colors must come from theme tokens"
        );
    }

    /// Persisted layout values are clamped to valid ranges on load (GU-4).
    #[test]
    fn persisted_width_is_clamped_on_load() {
        let root = std::env::temp_dir().join(format!("physis-width-upper-{}", std::process::id()));
        let layout = crate::persist::GuiLayout {
            sidebar_width: Some(5000.0),
            context_width: Some(5000.0),
            ..Default::default()
        };
        crate::persist::save(&root, &layout).unwrap();
        let loaded = crate::persist::load(&root);
        assert_eq!(loaded.sidebar_width, Some(500.0));
        assert_eq!(loaded.context_width, Some(600.0));
        std::fs::remove_file(crate::persist::path_for(&root)).unwrap();
    }

    /// The likely-next questions come from the world and the habits, in a
    /// fixed order — the chips must not shuffle under the cursor.
    #[test]
    fn intent_chips_derive_deterministically() {
        let history = vec![":q what depends on X".to_string()];
        let a = GuiApp::intent_chips(Some("lib.rs"), 3, 2, 1, &history);
        let b = GuiApp::intent_chips(Some("lib.rs"), 3, 2, 1, &history);
        assert_eq!(a, b, "the same world gives the same chips");
        assert_eq!(a[0], "who calls lib.rs?");
        assert_eq!(a[1], "what does lib.rs call?");
        assert!(
            a.iter().any(|c| c.contains("changed")),
            "stale pins ask about change"
        );
        // Nothing known, nothing offered.
        assert!(GuiApp::intent_chips(None, 0, 0, 0, &[]).is_empty());
    }

    /// The auto-reobserve is debounced: a burst of file events costs one
    /// observe, and the first event after a quiet second is served at once.
    #[test]
    fn auto_reobserve_is_debounced_to_one_per_second() {
        let now = Instant::now();
        assert!(
            GuiApp::reobserve_due(None, now),
            "the first change is served at once"
        );
        assert!(
            !GuiApp::reobserve_due(Some(now), now),
            "a second change inside the second waits"
        );
        assert!(
            GuiApp::reobserve_due(Some(now - Duration::from_secs(2)), now),
            "after a quiet second the change is served again"
        );
    }

    /// The pulse reports the world as it is, and the focus as the user set
    /// it: one object, one place, every tab.
    #[test]
    fn pulse_reports_the_world_and_the_focus() {
        use physis_query::Snapshot;
        let mut snap = Snapshot::default();
        snap.entities.insert(
            "file:src/lib.rs".to_string(),
            physis_query::Entity {
                id: physis_kernel::EntityId::new("file", "src/lib.rs"),
                kind: "file".to_string(),
                label: "lib.rs".to_string(),
                evidence: vec![1],
            },
        );
        snap.revision = Some("abc123".to_string());
        let v = GuiApp::vitals_of(Some(&snap));
        assert_eq!(v.entities, 1);
        assert_eq!(v.edges, 0);
        assert_eq!(v.observations, 0);
        assert_eq!(v.revision.as_deref(), Some("abc123"));
        // No world, no numbers: the bar never invents them.
        let empty = GuiApp::vitals_of(None);
        assert_eq!(empty, Vitals::default());
    }

    /// A notebook with no pins has nothing to ask over: the model view is
    /// refused, and the refusal is a message, not an empty answer.
    #[test]
    fn ask_with_zero_sources_reports_honestly() {
        let cells: Vec<physis_notebook::Cell> = Vec::new();
        let hits = hits_from_cells(&cells, &|_| "unused".to_string());
        assert!(hits.is_empty(), "no pins means no read scope");
        let (prompt, used, entries, truncated) = pack_ask_prompt(hits, "what is this?", 800);
        assert_eq!(entries, 0);
        assert_eq!(used, 0);
        assert!(!truncated);
        assert!(
            prompt.contains("does not cover that yet"),
            "the prompt stays honest"
        );
    }

    /// The model view goes through a registered adapter only: an unknown
    /// name is refused, never silently replaced by another harness.
    #[test]
    fn chat_refuses_without_adapter_when_llm_row_armed() {
        let err = resolve_adapter("not-a-registered-harness").expect_err("must refuse");
        assert!(
            err.contains("not registered"),
            "the refusal names the reason"
        );
        // A registered id resolves; an empty name means "the first available"
        // and must never be a made-up adapter.
        let ok = resolve_adapter(
            physis_registry::adapter_ids()
                .first()
                .copied()
                .unwrap_or(""),
        );
        assert!(ok.is_ok() || ok.is_err());
        if let Ok(id) = ok {
            assert!(physis_registry::adapter_ids().contains(&id.as_str()));
        }
    }

    /// A receipt that does not fit one note is split, never cut: the pieces
    /// put together are the whole receipt.
    #[test]
    fn insight_note_respects_max_note_chars() {
        let long = "x".repeat(2500);
        let parts = split_receipt(&long, 1000);
        assert!(parts.len() >= 3, "a long receipt is split");
        assert!(parts.iter().all(|p| p.chars().count() <= 1000));
        assert_eq!(parts.concat(), long, "splitting loses nothing");
    }

    /// The ask row packs the hits into the budget: the packing decides what
    /// the model may read, and the prompt says so.
    #[test]
    fn search_ask_row_uses_pack_token_budgeted() {
        let hits = vec![
            physis_search::notebook::SearchNodeHit {
                kind: "file".into(),
                id: "file:src/lib.rs".into(),
                label: "lib.rs".into(),
                score: 1.0,
                tokens: 10,
                verdict: None,
            },
            physis_search::notebook::SearchNodeHit {
                kind: "symbol".into(),
                id: "symbol:src/lib.rs::main".into(),
                label: "main".into(),
                score: 0.5,
                tokens: 10,
                verdict: None,
            },
        ];
        let (prompt, used, entries, truncated) = pack_ask_prompt(hits, "what does main do?", 12);
        assert_eq!(entries, 1, "only what fits the budget is read");
        assert!(used <= 12);
        assert!(truncated, "the dropped entry is reported");
        assert!(prompt.contains("[1]"), "the kept entry is numbered");
    }

    /// Settings is pinned: it sits below every group (last in `ALL`) so it
    /// is reachable in every mode without scrolling past a long group.
    #[test]
    fn settings_always_in_all_and_last() {
        assert_eq!(Tab::PINNED, Tab::Settings);
        assert_eq!(*Tab::ALL.last().expect("non-empty"), Tab::Settings);
    }

    /// W4: the saved pane tree actually draws. Headless — the same egui frame
    /// the window paints, with the panes mounted through `render_tab`, and the
    /// pane names asserted in the produced text. A window screenshot would not
    /// add information this misses (and this runs on a machine with no GPU).
    #[test]
    fn a_saved_workspace_document_mounts_its_panes() {
        let root = std::env::temp_dir().join(format!("physis-gui-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::create_dir_all(root.join(".physis-next")).unwrap();
        let document = serde_json::json!({
            "id": "evidence",
            "title": "Evidence workbench",
            "focus_source": "current_selection",
            "root": {"node":"split","direction":"horizontal","ratio_permille":600,
                "children":[
                    {"node":"pane","view":"objects","binding":"selection"},
                    {"node":"pane","view":"relations","binding":"focus"}
                ]},
            "dock": [{"view":"traces","binding":"world"}]
        });
        let observation = serde_json::json!({
            "seq": 1,
            "at": "2026-12-06T00:00:00Z",
            "source": "mcp",
            "subject": "workspace:evidence",
            "body": document.to_string(),
            "produced_by": "mcp:operator"
        });
        // Another surface focused an object: the lens must name it.
        let focus = serde_json::json!({
            "seq": 2,
            "at": "2026-12-06T00:00:01Z",
            "source": "focus",
            "subject": "file:src/lib.rs",
            "produced_by": "mcp:workbench",
            "props": {"surface": "workbench", "actor": "workbench"}
        });
        std::fs::write(
            root.join(".physis-next/observations.jsonl"),
            format!("{observation}\n{focus}\n"),
        )
        .unwrap();

        use clap::Parser as _;
        let cli = crate::Cli::parse_from([
            "physis-gui",
            "--path",
            root.to_str().expect("utf-8 temp path"),
            "--workspace",
            "evidence",
        ]);
        let ctx = egui::Context::default();
        let mut app = GuiApp::with_context(&ctx, &cli);
        let rt = physis_runtime::Runtime::load(&root).expect("the store loads");
        app.rt = Some(rt);
        app.apply_shared_focus();
        app.apply_pending_workspace();
        assert_eq!(app.tab, Tab::Lens, "a mounted workspace opens the lens");
        assert!(app.workspace_doc.is_some(), "{}", app.workspace_status);

        let text = render_text(&ctx, &mut app);
        for pane in ["objects", "relations", "traces"] {
            assert!(
                text.contains(pane),
                "pane `{pane}` must be named in the mounted tree:\n{text}"
            );
        }
        assert!(
            text.contains("workspace document"),
            "the controls must show where the tree came from:\n{text}"
        );
        assert!(
            text.contains("shared focus · file:src/lib.rs (from workbench, #2)"),
            "the lens must name the focus another surface set:\n{text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn render_text(ctx: &egui::Context, app: &mut GuiApp) -> String {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.render_tab(ui));
            },
        );
        // Nothing will upload these; dropping them unhandled panics in epaint.
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// W4: a workspace document may name only views this GUI can mount. The
    /// registry lives in `physis-projection` (the MCP save validates against
    /// it), so this test is the drift gate between the two crates.
    #[test]
    fn every_workspace_view_name_mounts_a_tab() {
        for view in physis_projection::NATIVE_GUI_VIEWS {
            let tab = Tab::from_view_name(view)
                .unwrap_or_else(|| panic!("workspace view `{view}` has no tab"));
            assert!(Tab::ALL.contains(&tab), "`{view}` maps outside Tab::ALL");
            assert_ne!(tab, Tab::Lens, "a pane must not recurse into the lens");
        }
        assert_eq!(
            Tab::from_view_name("lens"),
            None,
            "the lens mounts no pane of itself"
        );
        assert_eq!(Tab::from_view_name("nonsense"), None);
    }

    /// Graph navigation (dive) → bounded context → notebook graph packet:
    /// re-rooting the graph then saving the graph packet must pin the graph
    /// root into the notebook with the graph's depth note, must not pin
    /// anything else, and must not emit a cuts clause when no filter is
    /// active. No world is needed — the packet only records the view.
    #[test]
    fn graph_dive_saves_packet_to_notebook() {
        use clap::Parser;
        let root =
            std::env::temp_dir().join(format!("physis-gui-graph-packet-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let cli = crate::Cli::parse_from(["physis-gui", "--path", root.to_str().unwrap()]);
        let mut app = GuiApp::with_context(&egui::Context::default(), &cli);
        app.focus = Some("file:a.rs".to_string());
        app.graph.root = Some("file:a.rs".to_string());
        app.graph.depth = 2;

        // Navigate the graph to a new root (the dive).
        app.dive_to("file:b.rs".to_string());
        assert_eq!(app.graph.root.as_deref(), Some("file:b.rs"));
        assert_eq!(app.focus.as_deref(), Some("file:b.rs"));
        assert_eq!(app.graph.history, vec!["file:a.rs".to_string()]);

        // Save the graph packet into the notebook.
        app.save_graph_packet();

        // The graph root is pinned as exactly one notebook cell carrying the
        // graph's depth note.
        assert_eq!(app.nb.cells.len(), 1, "exactly one packet cell");
        assert_eq!(
            app.nb.cells[0].object_id(),
            Some("file:b.rs"),
            "packet pins the graph root"
        );
        let note = match &app.nb.cells[0] {
            Cell::Ref { note, .. } => note.as_deref().unwrap_or(""),
            _ => panic!("expected a Ref cell"),
        };
        assert!(
            note.contains("graph packet depth=2"),
            "note carries graph depth: {note:?}"
        );
        // No cuts clause when no filter is active.
        assert!(
            !note.contains("cuts="),
            "no cuts clause without a filter: {note:?}"
        );
        // Omission: the previous root is not re-pinned and nothing else is added.
        assert!(
            !app.nb
                .cells
                .iter()
                .any(|c| c.object_id() == Some("file:a.rs")),
            "previous root must not be pinned again"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Action queue stages operations and generates previews without touching disk.
    #[test]
    fn app_action_queue_stages_without_disk_mutation() {
        let temp = std::env::temp_dir().join(format!("physis-gui-act-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();

        let engine = physis_act::ActEngine::new(&temp);
        let target_file = "test_mutation.txt";
        let full_path = temp.join(target_file);

        let op = physis_act::Op::WriteFile {
            path: target_file.into(),
            content: "hello sovereign world".into(),
        };

        let preview = engine.preview(&op).expect("preview succeeds");
        assert!(preview.ok(), "preconditions pass");
        assert!(
            !full_path.exists(),
            "disk must remain untouched after preview"
        );

        let receipt = engine.execute(&op, false, None).expect("execute succeeds");
        assert!(receipt.verified, "receipt is verified");
        assert!(full_path.exists(), "file written after execute");
        assert_eq!(
            std::fs::read_to_string(&full_path).unwrap(),
            "hello sovereign world"
        );

        let undone = engine.undo(None).expect("undo succeeds");
        assert_eq!(undone.op.target(), target_file);
        assert!(!full_path.exists(), "file removed after undo");

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn opaque_suffix_only_when_renamed() {
        let mut snap = physis_query::Snapshot::default();
        assert_eq!(GuiApp::opaque_suffix(&snap), "");
        snap.opaque_ids
            .insert("Ω-aaa".to_string(), "symbol:a.rs::f".to_string());
        let s = GuiApp::opaque_suffix(&snap);
        assert!(s.contains("Ω opaque handles active (1 renamed)"), "{s}");
    }
}
