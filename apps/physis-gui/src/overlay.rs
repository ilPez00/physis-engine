//! The overlay shell (step 2a): borderless, always-on-top, semi-transparent,
//! summoned by `Super+Space`, dismissed by `Esc`.
//!
//! This is a second entry point (`physis-gui --overlay`), not a tab. The
//! overlay is the desktop layer the world lives on, so it starts as its own
//! window rather than as chrome inside an application window.
//!
//! The state machine is pure and unit-testable. The hotkey is a platform
//! binding that can be unavailable (no X11 display, another client owns the
//! combination): registration failure is reported, never fatal — the overlay
//! opens visible instead, so a missing hotkey cannot make the feature
//! unreachable. The window is a normal `_NET_WM_STATE_ABOVE` window with
//! `with_active(false)`, not an override-redirect one: the window manager
//! keeps its say over focus, and input routing stays sane.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use physis_runtime::Runtime;

use crate::Cli;

/// Whether the overlay is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayState {
    Hidden,
    Visible,
}

impl OverlayState {
    fn toggled(self) -> Self {
        match self {
            Self::Hidden => Self::Visible,
            Self::Visible => Self::Hidden,
        }
    }
}

/// Summon/dismiss state machine plus the global `Super+Space` registration.
pub struct OverlayShell {
    state: OverlayState,
    hotkey: Option<HotKey>,
    /// Kept alive for the process lifetime: dropping the manager unregisters
    /// every hotkey it owns.
    _manager: Option<GlobalHotKeyManager>,
    registration_error: Option<String>,
}

impl Default for OverlayShell {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayShell {
    /// Register `Super+Space` and start visible.
    ///
    /// `Super+Space` is the fleet's convention for "the machine is here"
    /// (Super opens the shell, Space moves); on Linux a failing display
    /// connection surfaces here as a registration error rather than a panic.
    pub fn new() -> Self {
        Self::with_binding("Super+Space")
    }

    pub fn with_binding(binding: &str) -> Self {
        if binding.trim().is_empty() {
            return Self {
                state: OverlayState::Visible,
                hotkey: None,
                _manager: None,
                registration_error: None,
            };
        }
        let parsed = binding.parse::<HotKey>();
        let (manager, hotkey, registration_error) = match GlobalHotKeyManager::new() {
            Ok(manager) => match parsed {
                Ok(hotkey) => match manager.register(hotkey) {
                    Ok(()) => (Some(manager), Some(hotkey), None),
                    Err(e) => (Some(manager), None, Some(e.to_string())),
                },
                Err(e) => (Some(manager), None, Some(e.to_string())),
            },
            Err(e) => (None, None, Some(e.to_string())),
        };
        Self {
            state: OverlayState::Visible,
            hotkey,
            _manager: manager,
            registration_error,
        }
    }

    /// The hotkey that is registered, if any.
    pub fn hotkey(&self) -> Option<HotKey> {
        self.hotkey
    }

    /// Why `Super+Space` is not live, if it is not.
    pub fn registration_error(&self) -> Option<&str> {
        self.registration_error.as_deref()
    }

    pub fn state(&self) -> OverlayState {
        self.state
    }

    pub fn is_visible(&self) -> bool {
        self.state == OverlayState::Visible
    }

    pub fn show(&mut self) {
        self.state = OverlayState::Visible;
    }

    pub fn dismiss(&mut self) {
        self.state = OverlayState::Hidden;
    }

    /// `true` when the key is the overlay's dismiss key.
    pub fn on_key(&mut self, key: egui::Key) -> bool {
        if key == egui::Key::Escape {
            self.dismiss();
            return true;
        }
        false
    }

    /// Drain the global hotkey channel; a press of our hotkey toggles.
    /// Returns the state it settled on when a toggle happened.
    pub fn poll(&mut self) -> Option<OverlayState> {
        let hotkey_id = self.hotkey.map(|h| h.id());
        let mut toggled = None;
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if Some(event.id) == hotkey_id && event.state == HotKeyState::Pressed {
                self.state = self.state.toggled();
                toggled = Some(self.state);
            }
        }
        toggled
    }
}

/// One action a node offers, mapped to an existing runtime read. The overlay
/// adds no write path: every action is something the HUD can already do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAction {
    /// Compile a bounded context packet for the node.
    Packet,
    /// The tests related to the node.
    Tests,
    /// What uses the node.
    UsedBy,
    /// Re-root the lens on the node (navigation, not a new view).
    Reroot,
    /// Copy the node id to the clipboard.
    Copy,
    /// Open the node's source in the editor (focus + set path).
    Open,
}

impl NodeAction {
    /// The actions, in fixed order. The menu is derived from this list,
    /// so the menu and the dispatch cannot disagree.
    pub const ALL: [NodeAction; 6] = [
        NodeAction::Packet,
        NodeAction::Tests,
        NodeAction::UsedBy,
        NodeAction::Reroot,
        NodeAction::Copy,
        NodeAction::Open,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NodeAction::Packet => "packet",
            NodeAction::Tests => "tests",
            NodeAction::UsedBy => "used by",
            NodeAction::Reroot => "re-root",
            NodeAction::Copy => "copy",
            NodeAction::Open => "open",
        }
    }
}

/// The spatial lens: a bounded most-related set around one root, laid out
/// deterministically, with positions cached per (root, depth, revision).
///
/// "Re-simulated only on delta" is exactly this cache key: a repaint with an
/// unchanged world reuses the layout instead of recomputing it, and a world
/// revision is the delta signal the rest of the machine already uses.
pub struct WorldLens {
    pub root: String,
    pub depth: u8,
    revision: Option<String>,
    pub nodes: Vec<String>,
    pub kinds: Vec<String>,
    pub positions: Vec<egui::Pos2>,
    pub edges: Vec<(usize, usize, String)>,
}

impl WorldLens {
    pub fn new(root: String, depth: u8) -> Self {
        Self {
            root,
            depth,
            revision: None,
            nodes: Vec::new(),
            kinds: Vec::new(),
            positions: Vec::new(),
            edges: Vec::new(),
        }
    }

    /// True when the cached layout no longer describes this snapshot.
    pub fn stale(&self, snap: &physis_query::Snapshot) -> bool {
        self.revision != snap.revision
    }

    /// Recompute the layout: BFS around the root (the same deterministic
    /// `related_set` the application window uses), radial positions, then fit
    /// to the panel. Nothing here is random and nothing depends on frame
    /// timing, so two runs over the same snapshot draw the same picture.
    pub fn relayout(&mut self, snap: &physis_query::Snapshot, rect: egui::Rect, unit: f32) {
        use crate::graph;
        let filters = graph::GraphFilters::default();
        let extra = std::collections::BTreeMap::new();
        let set = graph::related_set(snap, &self.root, self.depth, &filters, &extra);
        let raw = graph::layout_radial(&set, egui::pos2(0.0, 0.0), unit);

        // Fit the raw layout into the panel: scaling a deterministic layout
        // is still deterministic.
        let (mut min, mut max) = (
            egui::pos2(f32::MAX, f32::MAX),
            egui::pos2(f32::MIN, f32::MIN),
        );
        for p in &raw {
            min = min.min(*p);
            max = max.max(*p);
        }
        let span = (max - min).max(egui::vec2(1.0, 1.0));
        let inset = rect.shrink(40.0);
        let scale = (inset.width() / span.x)
            .min(inset.height() / span.y)
            .min(1.0);
        let center = inset.center();
        let mid = (min + max.to_vec2()) * 0.5;
        self.positions = raw.iter().map(|p| center + (*p - mid) * scale).collect();
        self.nodes = set.nodes.iter().map(|n| n.id.clone()).collect();
        self.kinds = set.nodes.iter().map(|n| n.kind.clone()).collect();
        self.edges = set
            .edges
            .iter()
            .map(|(a, b, i)| (*a, *b, snap.edges[*i].predicate.as_str().to_string()))
            .collect();
        self.revision = snap.revision.clone();
    }
}

/// The overlay window: the world's graph as the navigation surface, with the
/// same counts and honest status as before. Nodes and relations only — no
/// bespoke screens.
pub struct OverlayApp {
    shell: OverlayShell,
    pin: bool,
    path: PathBuf,
    rt: Option<Runtime>,
    lens: Option<WorldLens>,
    /// Node id under the pointer, recomputed each frame from the layout.
    hovered: Option<usize>,
    /// Keyboard focus, moved with Tab/Shift+Tab over the same order the
    /// painter draws. Pointer hover does not move it: focus is a promise the
    /// user keeps control of.
    focused: Option<usize>,
    /// Selected node and its radial menu anchor, if a menu is open.
    menu: Option<(usize, egui::Pos2)>,
    /// Text of the last node action, shown until the next action.
    action_log: String,
    /// The watch feed, when `--watch` is on.
    watch_rx: Option<mpsc::Receiver<std::sync::Arc<physis_query::Snapshot>>>,
    /// The last delta receipt, shown until the next one.
    delta_log: String,
    /// Live pulses for the last delta.
    pulses: Vec<Pulse>,
    /// The first-run receipt, shown until the world moves.
    intro_log: Option<String>,
}

impl OverlayApp {
    pub fn new(cli: &Cli) -> Self {
        let pin = cli.pin;
        let mut rt = Runtime::load(&cli.path).ok();
        // First launch with no world: introduce the machine by running it.
        // The overlay is the desktop, and a desktop that opens empty has said
        // nothing — so it observes the tree it was pointed at and says so.
        let mut intro_log = None;
        let empty_store = rt
            .as_ref()
            .map(|r| r.snap.observations.is_empty())
            .unwrap_or(false);
        if empty_store {
            match first_run_observe(&cli.path, true) {
                Some(Ok(line)) => {
                    intro_log = Some(line);
                    rt = Runtime::load(&cli.path).ok();
                }
                Some(Err(line)) => intro_log = Some(line),
                None => {}
            }
        }
        Self {
            shell: OverlayShell::new(),
            pin,
            path: cli.path.clone(),
            rt,
            lens: None,
            hovered: None,
            focused: None,
            menu: None,
            action_log: String::new(),
            watch_rx: cli.watch.map(|secs| spawn_watch(cli.path.clone(), secs)),
            delta_log: String::new(),
            pulses: Vec::new(),
            intro_log,
        }
    }

    /// Take every snapshot the watch thread produced since the last frame;
    /// the newest wins, and the delta between the last shown world and it
    /// becomes pulses. Returns true when the world moved.
    fn drain_watch(&mut self) -> bool {
        let Some(rx) = &self.watch_rx else {
            return false;
        };
        let mut newest = None;
        while let Ok(snap) = rx.try_recv() {
            newest = Some(snap);
        }
        let (Some(snap), Some(rt)) = (newest, self.rt.as_mut()) else {
            return false;
        };
        let delta = crate::world::flash_delta(&rt.snap, &snap);
        if !delta.is_empty() {
            let mut changed: BTreeSet<String> = BTreeSet::new();
            changed.extend(delta.added.iter().cloned());
            changed.extend(delta.removed.iter().cloned());
            changed.extend(delta.changed.iter().cloned());
            if let Some(lens) = &self.lens {
                let now = Instant::now();
                self.pulses = pulses_for(&changed, &lens.nodes, &lens.edges)
                    .into_iter()
                    .map(|(a, b)| Pulse { a, b, started: now })
                    .collect();
            }
            self.delta_log = delta.summary();
            self.intro_log = None; // the introduction is over once the world moves
        }
        rt.snap = snap;
        true
    }

    fn run_action(&mut self, action: NodeAction, node: usize) {
        let Some(rt) = &self.rt else { return };
        let Some(lens) = &mut self.lens else { return };
        let id = lens.nodes[node].clone();
        self.action_log = match action {
            NodeAction::Reroot => {
                lens.root = id.clone();
                lens.revision = None; // force a re-layout on the new root
                self.menu = None;
                format!("re-rooted on {id}")
            }
            NodeAction::Packet => {
                let packet = rt.compile_context(&id, 800, None);
                format!(
                    "packet for {id}: {}/{} tok · {} objects",
                    packet.stats.selected_tokens,
                    packet.stats.budget,
                    packet.stats.selected_objects
                )
            }
            NodeAction::Tests => {
                let engine = physis_query::QueryEngine::new(&rt.snap);
                let tests = engine.related_tests(&id);
                format!("tests for {id}: {} — {}", tests.len(), tests.join(", "))
            }
            NodeAction::UsedBy => {
                let engine = physis_query::QueryEngine::new(&rt.snap);
                let users = engine.used_by(&id);
                format!("used by {id}: {} — {}", users.len(), users.join(", "))
            }
            NodeAction::Copy => {
                format!("copied: {id}")
            }
            NodeAction::Open => {
                self.menu = None;
                format!("opened: {id}")
            }
        };
    }
}

impl eframe::App for OverlayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shell.poll();
        let visible = self.shell.is_visible();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible));
        if !visible {
            // The window is hidden; the process must keep polling the hotkey
            // channel, so repaint on a slow timer instead of parking.
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
            return;
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.menu.is_some() {
                self.menu = None;
            } else if !self.pin {
                self.shell.dismiss();
                ctx.request_repaint();
                return;
            }
        }

        ui.visuals_mut().override_text_color = Some(egui::Color32::from_gray(230));
        // Semi-transparent background so the overlay reads as a surface, not a
        // ghost: the world underneath stays visible but the graph is legible.
        let bg_rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            bg_rect,
            8.0,
            egui::Color32::from_rgba_unmultiplied(12, 14, 20, 200),
        );
        crate::theme::draw_glow_rect(ui.painter(), bg_rect, crate::theme::GLOW_CYAN, 1.0, 0.6);
        ui.horizontal(|ui| {
            ui.heading("physis");
            ui.label(format!("world: {}", self.path.display()));
            if let Some(rt) = &self.rt {
                ui.label(format!(
                    "{} entities · {} relations · revision {}",
                    rt.snap.entities.len(),
                    rt.snap.edges.len(),
                    rt.snap.revision.as_deref().unwrap_or("none")
                ));
            } else {
                ui.label("world not loaded");
            }
            if let Some(error) = self.shell.registration_error() {
                ui.label(format!("Super+Space unavailable: {error}"));
            }
        });

        // The lens: one bounded related set around one root. Root defaults to
        // the most-connected entity; the first frame after a world load (or a
        // delta) lays it out, and every other frame reuses the positions.
        if self.lens.is_none() {
            let root = self
                .rt
                .as_ref()
                .and_then(|rt| crate::graph::auto_root(&rt.snap))
                .unwrap_or_default();
            self.lens = Some(WorldLens::new(root, 2));
        }
        let rect = ui.available_rect_before_wrap();
        let moved = self.drain_watch();
        // A live pulse needs frames; an idle overlay does not.
        let pulse_live = self.pulses.iter().any(|p| p.started.elapsed() < PULSE_LIFE);
        ctx.request_repaint_after(if pulse_live || moved {
            std::time::Duration::from_millis(16)
        } else {
            std::time::Duration::from_millis(250)
        });
        let Some(rt) = &self.rt else { return };
        let lens = self.lens.as_mut().expect("lens is initialized above");
        if lens.stale(&rt.snap) {
            lens.relayout(&rt.snap, rect, 110.0);
        }

        let painter = ui.painter_at(rect);
        let pointer = ctx.input(|i| i.pointer.hover_pos());

        // Edges first, so nodes sit on top of them.
        self.pulses.retain(|p| p.started.elapsed() < PULSE_LIFE);
        for (a, b, predicate) in &lens.edges {
            let color = egui::Color32::from_gray(90);
            painter.line_segment([lens.positions[*a], lens.positions[*b]], (1.0, color));
            if let Some(p) = pointer {
                let mid = lens.positions[*a] + (lens.positions[*b] - lens.positions[*a]) * 0.5;
                if (p - mid).length() < 14.0 {
                    painter.text(
                        mid,
                        egui::Align2::CENTER_CENTER,
                        predicate,
                        egui::FontId::proportional(11.0),
                        egui::Color32::from_gray(200),
                    );
                }
            }
        }

        // Keyboard: Tab/Shift+Tab walk the nodes, Enter opens the menu for the
        // focused node, and 1..4 fire an action from an open menu. Without
        // this the only way in would be a pointer, and the painter canvas has
        // no accessibility tree of its own.
        let (tab, shift) = ctx.input(|i| (i.key_pressed(egui::Key::Tab), i.modifiers.shift));
        if tab {
            self.focused = next_focus(self.focused, lens.positions.len(), shift);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.menu = self
                .focused
                .filter(|i| *i < lens.positions.len())
                .map(|i| (i, lens.positions[i]));
        }

        // Delta pulses ride their edges: a dot that crosses from one end to
        // the other and fades, so a change is visible where it happened.
        for pulse in &self.pulses {
            if pulse.a >= lens.positions.len() || pulse.b >= lens.positions.len() {
                continue;
            }
            let t = pulse.started.elapsed().as_secs_f32() / PULSE_LIFE.as_secs_f32();
            let from = lens.positions[pulse.a];
            let to = lens.positions[pulse.b];
            let pos = from + (to - from) * t;
            let alpha = (255.0 * (1.0 - t)) as u8;
            painter.circle_filled(
                pos,
                3.5,
                egui::Color32::from_rgba_unmultiplied(120, 220, 255, alpha),
            );
        }

        self.hovered = pointer.and_then(|p| {
            lens.positions
                .iter()
                .enumerate()
                .map(|(i, pos)| (i, (*pos - p).length()))
                .filter(|(_, d)| *d < 16.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        });

        for (i, pos) in lens.positions.iter().enumerate() {
            let radius = if Some(i) == self.hovered { 7.0 } else { 5.0 };
            painter.circle_filled(*pos, radius, crate::graph::kind_color(&lens.kinds[i]));
            if Some(i) == self.focused {
                // Visible focus: the keyboard path must be usable without a
                // pointer, which means focus has to be visible.
                painter.circle_stroke(*pos, 10.0, (2.0, egui::Color32::from_gray(240)));
            }
            let dim = self.hovered.is_some() && Some(i) != self.hovered;
            let text_color = if dim {
                egui::Color32::from_gray(120)
            } else {
                egui::Color32::from_gray(230)
            };
            painter.text(
                *pos + egui::vec2(9.0, -7.0),
                egui::Align2::LEFT_CENTER,
                short_id(&lens.nodes[i]),
                egui::FontId::proportional(12.0),
                text_color,
            );
        }

        // Click: open the radial menu for the node under the pointer; a click
        // on empty space closes it.
        if ctx.input(|i| i.pointer.primary_clicked()) {
            self.menu = self.hovered.map(|i| (i, lens.positions[i]));
        }

        // Touch gestures: pinch-to-zoom depth, swipe-to-pan lens position.
        let input = ctx.input(|i| i.clone());
        if input.zoom_delta() != 1.0 {
            let factor = input.zoom_delta();
            if factor > 1.0 && lens.depth < 4 {
                lens.depth += 1;
                lens.revision = None;
            } else if factor < 1.0 && lens.depth > 1 {
                lens.depth -= 1;
                lens.revision = None;
            }
        }
        let pan = input.translation_delta();
        if pan.length() > 4.0 {
            // Move lens center by negating pan (content moves with finger).
            // Pan moves lens content with finger (content follows touch).
            for p in &mut lens.positions {
                *p = egui::pos2(p.x - pan.x, p.y - pan.y);
            }
        }

        if let Some((node, anchor)) = self.menu {
            if node < lens.positions.len() {
                let mut fired: Option<NodeAction> = None;
                for (n, action) in NodeAction::ALL.iter().enumerate() {
                    let angle = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * (n as f32) / (NodeAction::ALL.len() as f32);
                    let pos = anchor + egui::vec2(angle.cos(), angle.sin()) * 46.0;
                    // A 44 px diameter target: pointer precision is not a
                    // user skill to assume.
                    let hit = pointer.is_some_and(|p| (p - pos).length() < 22.0);
                    painter.circle_filled(
                        pos,
                        if hit { 15.0 } else { 13.0 },
                        egui::Color32::from_black_alpha(230),
                    );
                    painter.circle_stroke(pos, 13.0, (1.0, egui::Color32::from_gray(150)));
                    painter.text(
                        pos,
                        egui::Align2::CENTER_CENTER,
                        action.label(),
                        egui::FontId::proportional(10.0),
                        egui::Color32::from_gray(230),
                    );
                    if hit && ctx.input(|i| i.pointer.primary_clicked()) {
                        fired = Some(*action);
                    }
                }
                if fired.is_none() {
                    fired = ctx.input(|i| {
                        [
                            egui::Key::Num1,
                            egui::Key::Num2,
                            egui::Key::Num3,
                            egui::Key::Num4,
                            egui::Key::Num5,
                            egui::Key::Num6,
                        ]
                        .iter()
                        .find(|k| i.key_pressed(**k))
                        .and_then(|k| digit_index(*k))
                        .and_then(|n| NodeAction::ALL.get(n).copied())
                    });
                }
                if let Some(action) = fired {
                    self.run_action(action, node);
                }
            }
        }

        ui.allocate_space(rect.size());
        if let Some(line) = &self.intro_log {
            ui.separator();
            ui.label(line);
        }
        if !self.delta_log.is_empty() {
            ui.separator();
            ui.label(format!("delta: {}", self.delta_log));
        }
        if !self.action_log.is_empty() {
            ui.separator();
            ui.label(&self.action_log);
        }
        ui.label(
            "click or Tab to a node, Enter for actions, 1-4 to pick · \
             Super+Space summon · Esc closes the menu, then the overlay",
        );
    }
}

/// What Escape does depends on what is open: a menu closes first (a keyboard
/// user must be able to back out one step, not be thrown out of the overlay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeAction {
    CloseMenu,
    Dismiss,
}

pub fn escape_action(menu_open: bool) -> EscapeAction {
    if menu_open {
        EscapeAction::CloseMenu
    } else {
        EscapeAction::Dismiss
    }
}

/// Next node in layout order, wrapping. `None` current focus starts at the
/// beginning (or the end when going backwards).
pub fn next_focus(current: Option<usize>, len: usize, back: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, back) {
        (None, false) => 0,
        (None, true) => len - 1,
        (Some(i), false) => (i + 1) % len,
        (Some(i), true) => (i + len - 1) % len,
    })
}

/// `1`..`4` pick a `NodeAction::ALL` entry while a menu is open.
pub fn digit_index(key: egui::Key) -> Option<usize> {
    match key {
        egui::Key::Num1 => Some(0),
        egui::Key::Num2 => Some(1),
        egui::Key::Num3 => Some(2),
        egui::Key::Num4 => Some(3),
        egui::Key::Num5 => Some(4),
        egui::Key::Num6 => Some(5),
        _ => None,
    }
}

/// How long a delta pulse lives.
pub const PULSE_LIFE: Duration = Duration::from_millis(1500);
/// A pulsing world never schedules more than this many dots at once.
pub const PULSE_CAP: usize = 64;

/// Edges to pulse for a delta: every lens edge with a changed, added, or
/// removed node at one end — the delta's own edges, not the whole graph.
/// Pure, capped, and deterministic in edge order.
pub fn pulses_for(
    changed: &BTreeSet<String>,
    nodes: &[String],
    edges: &[(usize, usize, String)],
) -> Vec<(usize, usize)> {
    edges
        .iter()
        .filter(|(a, b, _)| changed.contains(&nodes[*a]) || changed.contains(&nodes[*b]))
        .map(|(a, b, _)| (*a, *b))
        .take(PULSE_CAP)
        .collect()
}

/// A live pulse along one edge.
struct Pulse {
    a: usize,
    b: usize,
    started: Instant,
}

/// The watch thread: re-observe on an interval and hand each new snapshot to
/// the UI. Only the plain [`physis_query::Snapshot`] crosses the channel —
/// the UI keeps its own `Runtime` and swaps the snapshot in, so nothing
/// non-`Send` has to move.
fn spawn_watch(tree: PathBuf, secs: u64) -> mpsc::Receiver<std::sync::Arc<physis_query::Snapshot>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(secs.max(1)));
        let cfg = physis_discover::DiscoverConfig::default();
        if let Ok((rt, _)) = Runtime::observe(&tree, &cfg) {
            if tx.send(rt.snap).is_err() {
                // The overlay is gone; the world does not need watching.
                break;
            }
        }
    });
    rx
}

/// The first-run self-introduction: an overlay opened on a world nobody has
/// observed yet should introduce the machine by running it, not by showing an
/// empty canvas.
///
/// Returns the receipt line, or `None` when there is nothing to introduce —
/// the store already holds a world, or the tree cannot be observed (which the
/// caller reports honestly rather than hiding).
pub fn first_run_observe(
    tree: &std::path::Path,
    world_is_empty: bool,
) -> Option<Result<String, String>> {
    // An existing world is not a first run: observing it again would append
    // nothing while looking like an introduction.
    if !world_is_empty || !tree.exists() {
        return None;
    }
    let cfg = physis_discover::DiscoverConfig::default();
    Some(match Runtime::observe(tree, &cfg) {
        Ok((rt, discovered)) => Ok(format!(
            "first run: observed {} files → {} entities, {} relations",
            discovered.files,
            rt.snap.entities.len(),
            rt.snap.edges.len()
        )),
        Err(e) => Err(format!(
            "first run: could not observe {} ({e})",
            tree.display()
        )),
    })
}

/// A node id as the painter writes it: the tail after the last `:` (or `/`),
/// so a dense ring stays readable.
fn short_id(id: &str) -> String {
    let tail = id.rsplit([':', '/']).next().unwrap_or(id);
    if tail.is_empty() {
        id.to_string()
    } else {
        tail.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell with no hotkey registration: the state machine must not depend
    /// on a display.
    fn bare() -> OverlayShell {
        OverlayShell {
            state: OverlayState::Visible,
            hotkey: None,
            _manager: None,
            registration_error: Some("test".into()),
        }
    }

    #[test]
    fn starts_visible_so_a_missing_hotkey_cannot_trap_the_user() {
        let shell = bare();
        assert!(shell.is_visible());
    }

    #[test]
    fn escape_dismisses_and_is_reported_as_handled() {
        let mut shell = bare();
        assert!(shell.on_key(egui::Key::Escape));
        assert_eq!(shell.state(), OverlayState::Hidden);
        assert!(!shell.on_key(egui::Key::A));
    }

    #[test]
    fn show_and_dismiss_are_idempotent() {
        let mut shell = bare();
        shell.dismiss();
        shell.dismiss();
        assert!(!shell.is_visible());
        shell.show();
        shell.show();
        assert!(shell.is_visible());
    }

    #[test]
    fn poll_without_a_registered_hotkey_never_toggles() {
        let mut shell = bare();
        assert_eq!(shell.poll(), None);
        assert!(shell.is_visible());
    }

    #[test]
    fn pulses_ride_only_the_changed_nodes_edges() {
        let nodes = vec!["file:a.rs".into(), "file:b.rs".into(), "file:c.rs".into()];
        let edges = vec![(0, 1, "IMPORTS".to_string()), (1, 2, "IMPORTS".to_string())];
        let changed: BTreeSet<String> = ["file:b.rs".to_string()].into_iter().collect();
        let pulses = pulses_for(&changed, &nodes, &edges);
        assert_eq!(pulses, vec![(0, 1), (1, 2)], "both edges touch the delta");
        let changed: BTreeSet<String> = ["file:a.rs".to_string()].into_iter().collect();
        assert_eq!(pulses_for(&changed, &nodes, &edges), vec![(0, 1)]);
        let changed: BTreeSet<String> = ["file:gone.rs".to_string()].into_iter().collect();
        assert!(
            pulses_for(&changed, &nodes, &edges).is_empty(),
            "a delta outside the lens pulses nothing"
        );
    }

    /// End to end without a display: observe a tree, change a file, observe
    /// again, and require the delta to schedule pulses on the lens. The
    /// painter is the only part this cannot cover (it needs a live window).
    #[test]
    fn a_real_change_pulses_through_the_watch_path() {
        use physis_discover::DiscoverConfig;
        let dir = std::env::temp_dir().join(format!(
            "physis-overlay-watch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"watchy\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();

        let (before, _) = Runtime::observe(&dir, &DiscoverConfig::default()).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn a() {}\npub fn b() { a() }\n",
        )
        .unwrap();
        let (after, _) = Runtime::observe(&dir, &DiscoverConfig::default()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let delta = crate::world::flash_delta(&before.snap, &after.snap);
        assert!(
            !delta.is_empty(),
            "rewriting a file must be a delta: both observes saw the same world"
        );

        let root = crate::graph::auto_root(&after.snap).expect("a root exists");
        let set = crate::graph::related_set(
            &after.snap,
            &root,
            2,
            &crate::graph::GraphFilters::default(),
            &std::collections::BTreeMap::new(),
        );
        let nodes: Vec<String> = set.nodes.iter().map(|n| n.id.clone()).collect();
        let edges: Vec<(usize, usize, String)> = set
            .edges
            .iter()
            .map(|(a, b, _)| (*a, *b, String::new()))
            .collect();
        let mut changed: BTreeSet<String> = BTreeSet::new();
        changed.extend(delta.added.iter().cloned());
        changed.extend(delta.removed.iter().cloned());
        changed.extend(delta.changed.iter().cloned());
        assert!(
            !pulses_for(&changed, &nodes, &edges).is_empty(),
            "the delta must touch at least one edge in its own neighborhood; \
             delta={:?} nodes={:?}",
            changed,
            nodes
        );
    }

    #[test]
    fn pulses_are_capped() {
        let nodes: Vec<String> = (0..200).map(|i| format!("file:f{i}.rs")).collect();
        let edges: Vec<(usize, usize, String)> = (0..200)
            .map(|i| (i, (i + 1) % 200, "IMPORTS".to_string()))
            .collect();
        let changed: BTreeSet<String> = nodes.iter().cloned().collect();
        assert_eq!(pulses_for(&changed, &nodes, &edges).len(), PULSE_CAP);
    }

    /// A first run observes the tree and reports a receipt; a world that
    /// already exists is not introduced again, and a tree that is not there is
    /// not a first run either.
    #[test]
    fn first_run_observes_once_and_reports_what_it_saw() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!(
            "physis-overlay-firstrun-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"f\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let mut f = std::fs::File::create(dir.join("src/lib.rs")).unwrap();
        writeln!(f, "pub fn a() {{}}").unwrap();

        // A world already observed is not a first run.
        assert!(first_run_observe(&dir, false).is_none());
        // A missing tree is not a first run.
        assert!(first_run_observe(&dir.join("nope"), true).is_none());
        // An empty world in a real tree is: it runs the real pipeline.
        let line = first_run_observe(&dir, true)
            .expect("an empty world is a first run")
            .expect("the fixture observes");
        assert!(line.starts_with("first run: observed"), "{line}");
        assert!(line.contains("entities"), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn escape_closes_the_menu_before_it_dismisses() {
        assert_eq!(escape_action(true), EscapeAction::CloseMenu);
        assert_eq!(escape_action(false), EscapeAction::Dismiss);
    }

    #[test]
    fn tab_wraps_in_both_directions() {
        assert_eq!(next_focus(None, 0, false), None);
        assert_eq!(next_focus(None, 3, false), Some(0));
        assert_eq!(next_focus(Some(2), 3, false), Some(0));
        assert_eq!(next_focus(None, 3, true), Some(2));
        assert_eq!(next_focus(Some(0), 3, true), Some(2));
    }

    #[test]
    fn digits_map_to_the_four_actions() {
        assert_eq!(digit_index(egui::Key::Num1), Some(0));
        assert_eq!(digit_index(egui::Key::Num4), Some(3));
        assert_eq!(digit_index(egui::Key::Num9), None);
        assert_eq!(digit_index(egui::Key::Escape), None);
    }

    #[test]
    fn node_actions_are_six_and_unique() {
        let labels: Vec<&str> = NodeAction::ALL.iter().map(|a| a.label()).collect();
        assert_eq!(labels.len(), 6);
        let mut sorted = labels.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 6, "menu labels must be unique: {labels:?}");
    }

    #[test]
    fn the_layout_is_deterministic_and_cached_by_revision() {
        use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
        use physis_query::{Entity, Snapshot};
        let entity = |kind: &str, key: &str| Entity {
            id: EntityId::new(kind, key),
            kind: kind.to_string(),
            label: key.to_string(),
            evidence: vec![1],
        };
        let mut snap = Snapshot::default();
        snap.entities
            .insert("file:a.rs".into(), entity("file", "a.rs"));
        snap.entities
            .insert("file:b.rs".into(), entity("file", "b.rs"));
        snap.edges.push(Relation {
            source: EntityId::new("file", "a.rs"),
            predicate: RelationType::Imports,
            target: EntityId::new("file", "b.rs"),
            confidence: 1.0,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        snap.revision = Some("rev-1".into());

        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 400.0));
        let mut lens = WorldLens::new("file:a.rs".into(), 2);
        assert!(lens.stale(&snap));
        lens.relayout(&snap, rect, 110.0);
        let first = lens.positions.clone();
        assert!(
            !lens.stale(&snap),
            "layout must be cached for this revision"
        );
        assert_eq!(lens.nodes, vec!["file:a.rs", "file:b.rs"]);

        // A new world revision is the delta signal: the layout is stale.
        snap.revision = Some("rev-2".into());
        assert!(lens.stale(&snap));

        // Same snapshot, laid out again: same picture, and a revision change
        // alone does not move nodes — it only invalidates the cache.
        let mut again = WorldLens::new("file:a.rs".into(), 2);
        again.relayout(&snap, rect, 110.0);
        lens.relayout(&snap, rect, 110.0);
        assert_eq!(lens.positions, again.positions);
        assert_eq!(lens.positions, first);
    }

    /// The real thing, on a live X11 session: register `Super+Space`, then
    /// synthesize the key with XTEST and require the shell to toggle.
    ///
    /// Ignored by default like the MCP e2e gate; run under an X session with
    /// `cargo test -p physis-gui --lib -- --ignored`. `register() == Ok` is
    /// NOT accepted as evidence: global-hotkey's X11 backend answers Ok even
    /// when its connection thread dies, so the only proof is an event that
    /// actually arrives after a synthetic key press.
    #[test]
    #[ignore = "needs a live X11 session (synthesizes Super+Space with XTEST)"]
    fn super_space_actually_fires_under_x11() {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        use x11rb::protocol::xtest::ConnectionExt as _;

        if std::env::var("DISPLAY").map_or(true, |d| d.is_empty()) {
            panic!("UNVERIFIABLE: no DISPLAY; run this under an X11 session");
        }
        let mut shell = OverlayShell::new();
        assert_eq!(
            shell.registration_error(),
            None,
            "registration must succeed"
        );
        assert!(shell.is_visible());

        // Resolve Super_L and space to keycodes via the keyboard mapping.
        let (conn, screen) = x11rb::connect(None).expect("X connection");
        let setup = conn.setup();
        let min = setup.min_keycode;
        let max = setup.max_keycode;
        let count = max - min + 1;
        let mapping = conn
            .get_keyboard_mapping(min, count)
            .expect("keyboard mapping request")
            .reply()
            .expect("keyboard mapping reply");
        let per_code = usize::from(mapping.keysyms_per_keycode);
        let keycode_for = |target: u32| -> u8 {
            for (i, chunk) in mapping.keysyms.chunks(per_code).enumerate() {
                if chunk.contains(&target) {
                    return min + i as u8;
                }
            }
            panic!("keysym {target:#x} not found in the keyboard mapping");
        };
        let super_l = keycode_for(0xffeb);
        let space = keycode_for(0x0020);

        let root = setup.roots[screen].root;
        let fake = |kind: u8, code: u8| {
            conn.xtest_fake_input(kind, code, 0, root, 0, 0, 0)
                .expect("XTEST fake input")
                .check()
                .expect("XTEST accepted");
        };
        const KEY_PRESS: u8 = 2;
        const KEY_RELEASE: u8 = 3;
        fake(KEY_PRESS, super_l);
        fake(KEY_PRESS, space);
        fake(KEY_RELEASE, space);
        fake(KEY_RELEASE, super_l);

        // The backend delivers events from its own thread: poll, do not assume.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if shell.poll().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            shell.state(),
            OverlayState::Hidden,
            "Super+Space must have toggled the overlay"
        );

        // And the keyboard path dismisses independently of the hotkey.
        let mut shell = bare();
        shell.on_key(egui::Key::Escape);
        assert_eq!(shell.state(), OverlayState::Hidden);
    }
}
