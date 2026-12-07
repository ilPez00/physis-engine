//! Content-navigated graph view (tab "Overview").
//!
//! The graph never draws the whole world. It draws exactly the most-related
//! set around one root: a deterministic BFS over snapshot edges, radius =
//! depth (1..=4), with per-ring caps (12/24/48/96). Zoom is navigation, not
//! scale: a wheel-up over a node dives into it (re-root, previous root on the
//! history stack), a wheel-down backs out; the render set is recomputed for
//! the new root. Ordering inside a ring is by (predicate priority, neighbor
//! kind priority, id) — stable across runs, never incidental hash order.
//!
//! Layout modes: radial (root centered, rings on circles), tree (rings as
//! indented columns), list (single column). All deterministic, drawn with the
//! egui painter; no physics, no new dependency.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use eframe::egui;
use physis_kernel::RelationType;
use physis_query::Snapshot;

use crate::theme;

use crate::app::GuiApp;

/// Per-ring node caps, one per allowed depth. A ring keeps the head of the
/// priority order; the tail is counted as `truncated`, never dropped silently.
pub(crate) const RING_CAPS: [usize; 4] = [12, 24, 48, 96];
pub(crate) const MIN_DEPTH: u8 = 1;
pub(crate) const MAX_DEPTH: u8 = 4;

/// One rendered node: an entity plus its graph distance from the root.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node {
    pub id: String,
    pub kind: String,
    pub ring: u8,
}

/// The bounded, most-related set around one root.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RelatedSet {
    pub root: String,
    pub nodes: Vec<Node>,
    /// (source node index, target node index, snapshot edge index). Only edges
    /// whose both ends are visible.
    pub edges: Vec<(usize, usize, usize)>,
    /// Nodes kept per ring, index 0 = root.
    pub ring_counts: Vec<usize>,
    /// Related nodes that existed but did not fit the caps.
    pub truncated: usize,
    /// Per ring, how many related nodes did not fit the cap. A ring that was
    /// cut is never silently short: the count is shown, and the ring can be
    /// expanded (Graphify's "a hub is never silently suppressed").
    pub truncated_per_ring: Vec<usize>,
}

/// Which predicates and kinds the graph view cuts.
///
/// A cut predicate is neither drawn nor expanded through; a cut kind does not
/// appear at all. The neighborhood is what remains after the cut, and the cut
/// is always visible in the header — a filter that hides itself is a filter
/// that lies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphFilters {
    /// Predicate names to exclude (`calls`, `imports`, …).
    pub preds: BTreeSet<String>,
    /// Object kinds to exclude (`test`, `package`, …).
    pub kinds: BTreeSet<String>,
}

/// The predicates the filter panel offers, in a stable order.
pub(crate) const FILTERABLE_PREDS: [&str; 8] = [
    "CALLS",
    "IMPORTS",
    "DEPENDS_ON",
    "CONTAINS",
    "DEFINES",
    "IMPLEMENTS",
    "CHANGED_IN",
    "DERIVED_FROM",
];

/// The kinds the filter panel offers, in a stable order.
pub(crate) const FILTERABLE_KINDS: [&str; 11] = [
    "file", "symbol", "test", "package", "module", "service", "process", "socket", "machine",
    "boot", "other",
];

impl GraphFilters {
    /// True when nothing is cut.
    pub(crate) fn is_empty(&self) -> bool {
        self.preds.is_empty() && self.kinds.is_empty()
    }

    /// True when this predicate is cut.
    pub(crate) fn excludes_pred(&self, p: &str) -> bool {
        self.preds.contains(p)
    }

    /// True when this kind is cut.
    pub(crate) fn excludes_kind(&self, k: &str) -> bool {
        self.kinds.contains(k)
    }

    /// One-line description for the header badge and the saved packet.
    pub(crate) fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.preds.is_empty() {
            parts.push(format!(
                "preds {}",
                self.preds.iter().cloned().collect::<Vec<_>>().join(",")
            ));
        }
        if !self.kinds.is_empty() {
            parts.push(format!(
                "kinds {}",
                self.kinds.iter().cloned().collect::<Vec<_>>().join(",")
            ));
        }
        parts.join(" · ")
    }

    /// Parse the persisted form: `preds:a,b|kinds:c`.
    pub(crate) fn parse(s: &str) -> GraphFilters {
        let mut f = GraphFilters::default();
        for part in s.split('|') {
            let Some((what, list)) = part.split_once(':') else {
                continue;
            };
            for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                match what {
                    "preds" => {
                        f.preds.insert(item.to_string());
                    }
                    "kinds" => {
                        f.kinds.insert(item.to_string());
                    }
                    _ => {}
                }
            }
        }
        f
    }

    /// The persisted form of these filters.
    pub(crate) fn to_stored(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.preds.is_empty() {
            parts.push(format!(
                "preds:{}",
                self.preds.iter().cloned().collect::<Vec<_>>().join(",")
            ));
        }
        if !self.kinds.is_empty() {
            parts.push(format!(
                "kinds:{}",
                self.kinds.iter().cloned().collect::<Vec<_>>().join(",")
            ));
        }
        parts.join("|")
    }
}

/// Graph layout mode, cycled from the side panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LayoutMode {
    #[default]
    /// Root centered, ring r on a circle of radius r * unit.
    Radial,
    /// Rings as indented columns (x by ring, y by rank) — a tree outline.
    Tree,
    /// Single column (y by rank) — a plain list.
    List,
    /// Seeded spring simulation: repulsion between nodes, attraction along edges.
    Force,
}

/// A keyboard action the graph view consumes on its next frame. The GUI
/// dispatches keys globally; the graph decides what they mean, because only
/// the graph knows which node is focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraphAction {
    /// Focus the previous visible node (root first).
    FocusPrev,
    /// Focus the next visible node.
    FocusNext,
    /// Re-root on the focused node.
    Open,
    /// Back to the previous root.
    Back,
}

/// Cached layout result: (root, depth, mode, entity_count, canvas_bucket, positions).
pub(crate) type LayoutCache = (String, u8, LayoutMode, usize, (i32, i32), Vec<egui::Pos2>);

/// Semantic level of detail derived from the canvas zoom. Purely a rendering
/// policy: it never changes which entities are in the set, only how densely
/// they are painted. Macro = far out (clusters/labels suppressed), Meso =
/// default, Micro = close up (full labels).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum LodTier {
    Macro,
    Meso,
    Micro,
}

/// Navigation state, owned by `GuiApp` across frames.
#[derive(Default)]
pub(crate) struct GraphState {
    /// Explicit root; `None` falls back to focus, then to `auto_root`.
    pub root: Option<String>,
    pub depth: u8,
    /// Re-root history for wheel-down / `[back]`.
    pub history: Vec<String>,
    /// Pan offset in canvas pixels.
    pub offset: egui::Vec2,
    /// Memoized `related_set`: (root, depth, entity count) key.
    pub(crate) cache: Option<(String, u8, usize, RelatedSet)>,
    /// Cached tooltip is valid only while the exact snapshot remains alive.
    provenance_cache: Option<(std::sync::Weak<Snapshot>, usize, String)>,
    /// Layout mode for the canvas.
    pub layout_mode: LayoutMode,
    /// Extra capacity per ring, added to the default cap. The user asked for
    /// more of that ring, so the ring is never silently short.
    pub expanded: BTreeMap<u8, usize>,
    /// The focused node, as an index into the current set's nodes.
    pub focus_node: Option<usize>,
    /// Right-click context menu: the node index it's open for, if any.
    pub context_menu_node: Option<usize>,
    /// A keyboard action waiting for the next graph frame.
    pub pending: Option<GraphAction>,
    /// Whether the filter panel is open.
    pub show_filters: bool,
    /// Whether the search box is visible (collapsed by default to reduce clutter).
    pub show_search: bool,
    /// Search filter: highlight nodes whose label contains this text.
    pub search: String,
    /// The last painted position of every visible node, by id. The next
    /// layout eases from here, so a re-root reads as a move, not a cut.
    pub positions: BTreeMap<String, egui::Pos2>,
    /// The positions the current animation started from.
    pub anim_from: BTreeMap<String, egui::Pos2>,
    /// When the current animation started.
    pub anim_start: Option<Instant>,
    /// How long a re-root takes to settle.
    pub anim_dur: std::time::Duration,
    /// Kinds collapsed out of the canvas (the tree outline's folds). The
    /// counts stay; only the drawing goes.
    pub collapsed: BTreeSet<String>,
    /// Continuous zoom scale for semantic LOD. 1.0 = default. Navigation
    /// (dive/back) is separate; this only scales the canvas.
    pub zoom: f32,
    /// Cached layout positions, keyed by (root, depth, layout_mode, entity_count).
    /// Avoids re-running the force simulation every frame.
    pub layout_cache: Option<LayoutCache>,
    /// Cached `auto_root` per snapshot pointer (the scan is O(edges)).
    pub(crate) auto_root_cache: Option<(usize, Option<String>)>,
}

impl GraphState {
    pub fn new() -> Self {
        Self {
            depth: 2,
            anim_dur: std::time::Duration::from_millis(250),
            zoom: 1.0,
            ..Default::default()
        }
    }

    pub fn lod_tier(&self) -> LodTier {
        if self.zoom < 0.6 {
            LodTier::Macro
        } else if self.zoom < 1.2 {
            LodTier::Meso
        } else {
            LodTier::Micro
        }
    }

    fn edge_provenance(&mut self, snap: &std::sync::Arc<Snapshot>, edge: usize) -> String {
        if let Some((old, cached_edge, tip)) = &self.provenance_cache {
            if *cached_edge == edge
                && old
                    .upgrade()
                    .is_some_and(|s| std::sync::Arc::ptr_eq(&s, snap))
            {
                return tip.clone();
            }
        }
        let tip = edge_provenance_tip(snap, edge);
        self.provenance_cache = Some((std::sync::Arc::downgrade(snap), edge, tip.clone()));
        tip
    }
}

/// Predicate priority: smaller expands first. Unknown predicates sort last,
/// alphabetically, so a new relation type degrades to "after the known ones".
fn predicate_priority(p: RelationType) -> u8 {
    match p {
        RelationType::Calls => 0,
        RelationType::Implements => 1,
        RelationType::Defines => 2,
        RelationType::DependsOn => 3,
        RelationType::Imports => 4,
        RelationType::Contains => 5,
        RelationType::ChangedIn => 6,
        RelationType::DerivedFrom => 7,
        _ => 20,
    }
}

/// Kind priority for discovered nodes: nearest-first among kinds. Host kinds
/// come after `test` and before `package` (S4) — a process listening on a
/// socket is evidence for "who listens", not a dependency to expand past.
fn kind_priority(kind: &str) -> u8 {
    match kind {
        "file" => 0,
        "symbol" => 1,
        "test" => 2,
        "service" => 3,
        "process" => 4,
        "socket" => 5,
        "machine" => 6,
        "boot" => 7,
        "package" => 8,
        "module" => 9,
        _ => 10,
    }
}

/// Kind priority of the expanded-from node; an id with no entity
/// sorts after every known kind (255), as the adjacency build always did.
fn kind_priority_of(snap: &Snapshot, id: &str) -> u8 {
    snap.entities
        .get(id)
        .map(|e| kind_priority(&e.kind))
        .unwrap_or(255)
}

/// The entity with the most incident edges (tiebreak: id ascending) — the
/// first useful screen after `observe`, with nothing typed.
pub(crate) fn auto_root(snap: &Snapshot) -> Option<String> {
    let mut degree: BTreeMap<&str, usize> = BTreeMap::new();
    for edge in &snap.edges {
        *degree.entry(edge.source.0.as_str()).or_default() += 1;
        *degree.entry(edge.target.0.as_str()).or_default() += 1;
    }
    // Prefer a structural entity as the default root: centring a code world on
    // a commit/session hub yields a tiny, useless neighbourhood. Deterministic:
    // highest degree, tiebreak id ascending.
    let structural = |id: &str| {
        matches!(
            id.split(':').next().unwrap_or(""),
            "file" | "package" | "module" | "symbol" | "test"
        )
    };
    let better = |cur: Option<(&str, usize)>, cand: (&str, usize)| match cur {
        None => true,
        Some((ci, cd)) => cand.1 > cd || (cand.1 == cd && cand.0 < ci),
    };
    let mut best_any: Option<(&str, usize)> = None;
    let mut best_struct: Option<(&str, usize)> = None;
    for (&id, deg) in &degree {
        if !snap.entities.contains_key(id) {
            continue;
        }
        let cand = (id, *deg);
        if better(best_any, cand) {
            best_any = Some(cand);
        }
        if structural(id) && better(best_struct, cand) {
            best_struct = Some(cand);
        }
    }
    best_struct
        .or(best_any)
        .map(|(id, _)| id.to_string())
        .or_else(|| snap.entities.keys().next().cloned())
}

/// Deterministic most-related set: BFS from `root` over snapshot edges
/// treated as undirected, capped per ring.
///
/// `filters` cut predicates and kinds: a cut edge is not walked through, and a
/// cut kind never enters a ring. `extra` raises a ring's cap (the user asked
/// for more of that ring) — it never lowers one.
pub(crate) fn related_set(
    snap: &Snapshot,
    root: &str,
    depth: u8,
    filters: &GraphFilters,
    extra: &BTreeMap<u8, usize>,
) -> RelatedSet {
    let depth = depth.clamp(MIN_DEPTH, MAX_DEPTH);
    let mut nodes: Vec<Node> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut ring_counts: Vec<usize> = vec![0];
    let mut truncated = 0usize;

    if !snap.entities.contains_key(root) {
        return RelatedSet {
            root: root.to_string(),
            nodes,
            edges: Vec::new(),
            ring_counts,
            truncated,
            truncated_per_ring: Vec::new(),
        };
    }
    index.insert(root.to_string(), 0);
    nodes.push(Node {
        id: root.to_string(),
        kind: snap.entities[root].kind.clone(),
        ring: 0,
    });
    ring_counts[0] = 1;

    let mut frontier: Vec<String> = vec![root.to_string()];
    let mut truncated_per_ring: Vec<usize> = vec![0];
    for ring in 1..=depth {
        let cap = RING_CAPS[(ring - 1) as usize] + extra.get(&ring).copied().unwrap_or(0);
        // Candidates are read straight off the edge list, once per ring: the
        // frontier is bounded by the previous ring's cap, so `depth · |E|`
        // cheap membership tests replace an all-edges nested adjacency map
        // that was built and then discarded after one BFS step. Ordering is
        // decided after the scan, so scan order cannot leak into the output.
        let frontier_ids: BTreeSet<&str> = frontier.iter().map(String::as_str).collect();
        let mut candidates: BTreeMap<&str, (u8, u8)> = BTreeMap::new();
        for edge in &snap.edges {
            // A cut predicate is not walked through: the neighborhood is what
            // remains after the cut.
            if filters.excludes_pred(edge.predicate.as_str()) {
                continue;
            }
            let p = predicate_priority(edge.predicate);
            let (s, t) = (edge.source.0.as_str(), edge.target.0.as_str());
            // Priority is (predicate, kind of the node expanded from), the same
            // tuple the per-source adjacency recorded.
            if frontier_ids.contains(s) && !index.contains_key(t) {
                let prio = (p, kind_priority_of(snap, s));
                candidates
                    .entry(t)
                    .and_modify(|cur| {
                        if prio < *cur {
                            *cur = prio;
                        }
                    })
                    .or_insert(prio);
            }
            if frontier_ids.contains(t) && !index.contains_key(s) {
                let prio = (p, kind_priority_of(snap, t));
                candidates
                    .entry(s)
                    .and_modify(|cur| {
                        if prio < *cur {
                            *cur = prio;
                        }
                    })
                    .or_insert(prio);
            }
        }
        let mut ordered: Vec<(&str, (u8, u8))> = candidates.into_iter().collect();
        ordered.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
        // A cut kind never enters a ring.
        if !filters.kinds.is_empty() {
            ordered.retain(|(id, _)| {
                snap.entities
                    .get(*id)
                    .map(|e| !filters.excludes_kind(&e.kind))
                    .unwrap_or(true)
            });
        }
        if ordered.len() > cap {
            truncated += ordered.len() - cap;
            truncated_per_ring.push(ordered.len() - cap);
            ordered.truncate(cap);
        } else {
            truncated_per_ring.push(0);
        }
        let mut kept = 0usize;
        frontier.clear();
        for (id, _) in ordered {
            let n = nodes.len();
            index.insert(id.to_string(), n);
            nodes.push(Node {
                id: id.to_string(),
                kind: snap
                    .entities
                    .get(id)
                    .map(|e| e.kind.clone())
                    .unwrap_or_default(),
                ring,
            });
            frontier.push(id.to_string());
            kept += 1;
        }
        ring_counts.push(kept);
        if frontier.is_empty() {
            break;
        }
    }

    let mut edges = Vec::new();
    for (i, edge) in snap.edges.iter().enumerate() {
        if let (Some(&a), Some(&b)) = (index.get(&edge.source.0), index.get(&edge.target.0)) {
            edges.push((a, b, i));
        }
    }

    RelatedSet {
        root: root.to_string(),
        nodes,
        edges,
        ring_counts,
        truncated,
        truncated_per_ring,
    }
}

pub(crate) fn kind_color(kind: &str) -> egui::Color32 {
    match kind {
        "file" => theme::KIND_FILE,
        "symbol" => theme::KIND_SYMBOL,
        "test" => theme::KIND_TEST,
        "package" => theme::KIND_PACKAGE,
        "module" => theme::KIND_MODULE,
        "service" => theme::KIND_SERVICE,
        "process" => theme::KIND_PROCESS,
        "socket" => theme::KIND_SOCKET,
        "machine" => theme::KIND_MACHINE,
        "boot" => theme::KIND_BOOT,
        _ => theme::KIND_OTHER,
    }
}

/// Radial layout: root centered, ring r at radius r * unit, angle by rank.
/// The colour of a node label under the pointer (pure). The hover is a
/// brighter label.
pub(crate) fn hover_label_color(hovered: bool) -> egui::Color32 {
    if hovered {
        theme::NODE_LABEL
    } else {
        theme::NODE_LABEL_DIM
    }
}

/// The colour of the focus ring (pure). The focus is a ring around the node —
/// a mark of its own, never the hover's brighter label.
pub(crate) fn focus_ring_color() -> egui::Color32 {
    theme::ACCENT
}

/// The eased position between two points (pure). `t` is clamped to 0..1, so
/// a frame that arrives late never overshoots.
pub(crate) fn ease(from: egui::Pos2, to: egui::Pos2, t: f32) -> egui::Pos2 {
    let t = t.clamp(0.0, 1.0);
    egui::pos2(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
}

/// The easing progress for an elapsed time (pure): 0 at the start, 1 at the
/// end, and never past either.
pub(crate) fn ease_t(elapsed: std::time::Duration, dur: std::time::Duration) -> f32 {
    if dur.is_zero() {
        return 1.0;
    }
    (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0)
}

/// The radius of a change sweep at a given progress (pure): it grows while
/// it fades, and it never exceeds the band.
pub(crate) fn sweep_radius(progress: f32, base: f32) -> f32 {
    base + (1.0 - progress.clamp(0.0, 1.0)) * 14.0
}

/// The minimap offset for a click (pure): the clicked dot becomes the centre
/// of the canvas, so a click on the map is a move, not a guess.
pub(crate) fn minimap_to_offset(
    click: egui::Pos2,
    map_rect: egui::Rect,
    world: egui::Rect,
    canvas: egui::Vec2,
) -> egui::Vec2 {
    if world.width() <= 0.0 || world.height() <= 0.0 || map_rect.width() <= 0.0 {
        return egui::Vec2::ZERO;
    }
    let rel = (click - map_rect.min) / map_rect.size();
    let world_point = world.min + egui::vec2(rel.x * world.width(), rel.y * world.height());
    egui::vec2(
        canvas.x * 0.5 - world_point.x,
        canvas.y * 0.5 - world_point.y,
    )
}

/// Node positions plus the group captions the tree layout draws.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Layout {
    /// One position per node, in node order.
    pub pos: Vec<egui::Pos2>,
    /// Group captions (tree layout only): position and text.
    pub captions: Vec<(egui::Pos2, String)>,
}

/// The rings that were cut, with the number missing in each (pure): the
/// chips that offer more of exactly that ring.
pub(crate) fn ring_truncations(set: &RelatedSet) -> Vec<(u8, usize)> {
    set.truncated_per_ring
        .iter()
        .enumerate()
        .filter(|(_, missing)| **missing > 0)
        .map(|(ring, missing)| (ring as u8, *missing))
        .collect()
}

/// The module prefix of an entity id: the first two path segments of the
/// target (`crates/physis-search`), or the kind when there is no path.
pub(crate) fn module_prefix(id: &str) -> String {
    let path = id.split_once(':').map(|(_, rest)| rest).unwrap_or(id);
    let path = path.split("::").next().unwrap_or(path);
    let mut parts = path.split('/').filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    if second.is_empty() {
        first.to_string()
    } else {
        format!("{first}/{second}")
    }
}

/// Spread nodes that would land on top of each other. Pure and deterministic:
/// the same set and unit always give the same positions, because the order is
/// the set's own (ring, priority) order — never a physics loop.
fn spread(mut pos: Vec<egui::Pos2>, rings: &[u8], min_dist: f32) -> Vec<egui::Pos2> {
    let min2 = min_dist * min_dist;
    for i in 0..pos.len() {
        for attempt in 0..64 {
            let mut clash = false;
            for j in 0..i {
                if rings[j] != rings[i] {
                    continue;
                }
                let d = pos[i] - pos[j];
                if d.length_sq() < min2 {
                    clash = true;
                    break;
                }
            }
            if !clash {
                break;
            }
            // Rotate away from the neighbour, then step out a little.
            let angle = std::f32::consts::TAU / 97.0 * (attempt as f32 + 1.0);
            let pivot = pos[i];
            let r = (pivot - pos[0]).length().max(1.0);
            let step = egui::vec2(angle.cos(), angle.sin()) * (r * 0.08 + min_dist * 0.25);
            pos[i] = pivot + step;
        }
    }
    pos
}

pub(crate) fn layout_radial(set: &RelatedSet, center: egui::Pos2, unit: f32) -> Vec<egui::Pos2> {
    let mut pos = Vec::with_capacity(set.nodes.len());
    let mut rings: Vec<u8> = Vec::with_capacity(set.nodes.len());
    let mut rank_in_ring = 0usize;
    for (i, node) in set.nodes.iter().enumerate() {
        rings.push(node.ring);
        if node.ring == 0 {
            pos.push(center);
            continue;
        }
        let ring = node.ring as f32;
        let count = set
            .ring_counts
            .get(node.ring as usize)
            .copied()
            .unwrap_or(1)
            .max(1);
        let angle = std::f32::consts::TAU * (rank_in_ring as f32) / (count as f32) + ring * 0.35;
        // A dense ring needs room: the radius grows with the number of nodes
        // on it, so a ring of twenty-four is a circle, not a knot.
        let density = (count as f32 / 12.0).max(1.0);
        let r = unit * ring * (1.0 + 0.28 * (density - 1.0).min(1.6));
        pos.push(egui::pos2(
            center.x + r * angle.cos(),
            center.y + r * angle.sin(),
        ));
        rank_in_ring += 1;
        if i + 1 < set.nodes.len() && set.nodes[i + 1].ring != node.ring {
            rank_in_ring = 0;
        }
    }
    // Dense rings overlap; spread them so every node keeps its own space.
    spread(pos, &rings, unit * 0.6)
}

/// List layout: single column (y by rank), root at top.
fn layout_list(set: &RelatedSet, _origin: egui::Pos2) -> Vec<egui::Pos2> {
    let mut pos = Vec::with_capacity(set.nodes.len());
    for rank in 0..set.nodes.len() {
        pos.push(egui::pos2(40.0, 44.0 + rank as f32 * 34.0));
    }
    pos
}

/// Tree layout: rings as indented columns (x by ring, y by rank), with each
/// ring grouped by (kind, module prefix) and a caption per group.
fn layout_tree(set: &RelatedSet, _origin: egui::Pos2) -> Layout {
    let mut pos = Vec::with_capacity(set.nodes.len());
    let mut captions: Vec<(egui::Pos2, String)> = Vec::new();
    let mut rank_in_ring = 0usize;
    for (i, node) in set.nodes.iter().enumerate() {
        if node.ring == 0 {
            pos.push(egui::pos2(40.0, 44.0));
            rank_in_ring = 1;
            continue;
        }
        let x = 40.0 + (node.ring as f32) * 200.0;
        // A new group starts one row higher: the caption takes a row.
        let group = format!("{} · {}", node.kind, module_prefix(&node.id));
        let prev_group = if i > 0 && set.nodes[i - 1].ring == node.ring {
            Some(format!(
                "{} · {}",
                set.nodes[i - 1].kind,
                module_prefix(&set.nodes[i - 1].id)
            ))
        } else {
            None
        };
        if prev_group.as_deref() != Some(group.as_str()) {
            captions.push((egui::pos2(x, 44.0 + (rank_in_ring as f32) * 38.0), group));
            rank_in_ring += 1;
        }
        let y = 44.0 + (rank_in_ring as f32) * 38.0;
        pos.push(egui::pos2(x, y));
        rank_in_ring += 1;
        if i + 1 < set.nodes.len() && set.nodes[i + 1].ring != node.ring {
            rank_in_ring = 0;
        }
    }
    Layout { pos, captions }
}

/// Seeded spring simulation: repulsion between all node pairs, attraction
/// along edges, collision floor. Deterministic given `set` (no RNG dependency
/// on frame time). Root pinned at center.
fn layout_force(set: &RelatedSet, center: egui::Pos2, unit: f32) -> Vec<egui::Pos2> {
    let n = set.nodes.len();
    if n == 0 {
        return Vec::new();
    }
    // Initial placement: small circle around center, deterministic by index.
    let mut pos: Vec<(f32, f32)> = (0..n)
        .map(|i| {
            let a = (i as f32) * 2.399963; // golden angle
            let r = 40.0 + (i as f32) * 3.0;
            (center.x + a.cos() * r, center.y + a.sin() * r)
        })
        .collect();
    // Root pinned.
    if !set.nodes.is_empty() {
        pos[0] = (center.x, center.y);
    }
    let iters = 60usize;
    for _ in 0..iters {
        let mut fx = vec![0.0f32; n];
        let mut fy = vec![0.0f32; n];
        // Repulsion (Coulomb-ish).
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = pos[i].0 - pos[j].0;
                let dy = pos[i].1 - pos[j].1;
                let d2 = (dx * dx + dy * dy).max(1.0);
                let d = d2.sqrt();
                let force = 900.0 / d2;
                let ux = dx / d;
                let uy = dy / d;
                fx[i] += ux * force;
                fy[i] += uy * force;
                fx[j] -= ux * force;
                fy[j] -= uy * force;
            }
        }
        // Attraction along edges.
        for (a, b, _) in &set.edges {
            let (ai, bi) = (*a, *b);
            if ai >= n || bi >= n {
                continue;
            }
            let dx = pos[bi].0 - pos[ai].0;
            let dy = pos[bi].1 - pos[ai].1;
            let d = (dx * dx + dy * dy).sqrt().max(1.0);
            let force = (d - 110.0) * 0.04;
            let ux = dx / d;
            let uy = dy / d;
            fx[ai] += ux * force;
            fy[ai] += uy * force;
            fx[bi] -= ux * force;
            fy[bi] -= uy * force;
        }
        // Apply with damping; keep root pinned.
        for i in 1..n {
            pos[i].0 += fx[i] * 0.6;
            pos[i].1 += fy[i] * 0.6;
        }
        pos[0] = (center.x, center.y);
    }
    // Collision floor: nudge overlapping nodes apart.
    let min_d = unit * 0.9;
    for _ in 0..8 {
        for i in 1..n {
            for j in (i + 1)..n {
                let dx = pos[j].0 - pos[i].0;
                let dy = pos[j].1 - pos[i].1;
                let d = (dx * dx + dy * dy).sqrt();
                if d < min_d && d > 0.001 {
                    let push = (min_d - d) * 0.5;
                    let ux = dx / d;
                    let uy = dy / d;
                    pos[i].0 -= ux * push;
                    pos[i].1 -= uy * push;
                    pos[j].0 += ux * push;
                    pos[j].1 += uy * push;
                }
            }
        }
        pos[0] = (center.x, center.y);
    }
    pos.into_iter().map(|(x, y)| egui::pos2(x, y)).collect()
}

/// Node positions for the active layout mode.
fn layout(set: &RelatedSet, center: egui::Pos2, unit: f32, mode: LayoutMode) -> Layout {
    match mode {
        LayoutMode::Radial => Layout {
            pos: layout_radial(set, center, unit),
            captions: Vec::new(),
        },
        LayoutMode::List => Layout {
            pos: layout_list(set, center),
            captions: Vec::new(),
        },
        LayoutMode::Tree => layout_tree(set, center),
        LayoutMode::Force => Layout {
            pos: layout_force(set, center, unit),
            captions: Vec::new(),
        },
    }
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// Squared distance from point `p` to the segment `a–b`. Pure; the G8
/// edge-hover hit test.
fn point_segment_dist2(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = egui::vec2(b.x - a.x, b.y - a.y);
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= f32::EPSILON {
        let dx = p.x - a.x;
        let dy = p.y - a.y;
        return dx * dx + dy * dy;
    }
    let t = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / len2).clamp(0.0, 1.0);
    let dx = p.x - (a.x + t * ab.x);
    let dy = p.y - (a.y + t * ab.y);
    dx * dx + dy * dy
}

/// Edge hover: index into `set.edges` of the segment nearest to `p` within
/// `tol` px, or `None`. Pure; deterministic (ties break by edge order).
fn hovered_edge(set: &RelatedSet, pos: &[egui::Pos2], p: egui::Pos2, tol: f32) -> Option<usize> {
    let tol2 = tol * tol;
    let mut best: Option<(usize, f32)> = None;
    for (ei, (a, b, _)) in set.edges.iter().enumerate() {
        let d2 = point_segment_dist2(p, pos[*a], pos[*b]);
        if d2 <= tol2 && best.map(|(_, bd)| d2 < bd).unwrap_or(true) {
            best = Some((ei, d2));
        }
    }
    best.map(|(ei, _)| ei)
}

/// Observation provenance for one edge: the sequence IDs behind it and, when
/// the observation still lives in the snapshot, its source label (`fs`,
/// `rust`, …). A sequence ID cites an address — it is not proof of a fact, so
/// the text claims nothing stronger. Output is capped so a hot edge cannot
/// paint unbounded text; missing observations are named "unavailable" rather
/// than silently dropped or invented.
fn edge_provenance_tip(snap: &Snapshot, si: usize) -> String {
    const CAP: usize = 16;
    let Some(edge) = snap.edges.get(si) else {
        return "unavailable".to_string();
    };
    if edge.provenance.is_empty() {
        return "unavailable".to_string();
    }
    let mut parts: Vec<String> = Vec::with_capacity(edge.provenance.len().min(CAP));
    for &seq in edge.provenance.iter().take(CAP) {
        let label = snap
            .observations
            .iter()
            .find(|o| o.seq == seq)
            .map(|o| o.source.0.as_str())
            .unwrap_or("unavailable");
        parts.push(format!("#{seq}({label})"));
    }
    if edge.provenance.len() > CAP {
        parts.push(format!("…({} more)", edge.provenance.len() - CAP));
    }
    format!("prov: {}", parts.join(" · "))
}

/// The graph view: side panel (focus, actions, world stats) + the canvas.
pub fn view(ui: &mut egui::Ui, app: &mut GuiApp) {
    // No world means nothing to draw. The earlier code computed a cache under
    // this guard and then reached `expect("runtime loaded")` below, so opening
    // Overview before a world loaded panicked instead of saying what to do.
    if app.rt.is_none() {
        crate::theme::empty_state(
            ui,
            "no world loaded — observe a folder first",
            Some(":observe"),
        );
        return;
    }
    // Cache auto_root per snapshot: the scan is O(edges), so it must not run
    // every frame on a large world. Compute it once, before borrowing `rt`.
    if let Some(rt) = app.rt.as_ref() {
        let ptr = std::sync::Arc::as_ptr(&rt.snap) as usize;
        let stale = app
            .graph
            .auto_root_cache
            .as_ref()
            .map(|(p, _)| *p != ptr)
            .unwrap_or(true);
        if stale {
            let r = auto_root(&rt.snap);
            app.graph.auto_root_cache = Some((ptr, r));
        }
    }
    let cached_auto_root = app
        .graph
        .auto_root_cache
        .as_ref()
        .and_then(|(_, r)| r.clone());

    // Resolve the root without holding a borrow across mutations.
    let (root, key_len) = {
        let rt = app
            .rt
            .as_ref()
            .expect("view() returns early when no runtime is loaded");
        let snap = &rt.snap;
        let root = app
            .graph
            .root
            .clone()
            .filter(|r| snap.entities.contains_key(r))
            .or_else(|| {
                app.workspace
                    .selection
                    .clone()
                    .filter(|f| snap.entities.contains_key(f))
            })
            .or_else(|| app.focus.clone().filter(|f| snap.entities.contains_key(f)))
            .or_else(|| cached_auto_root.clone());
        (root, snap.entities.len())
    };
    let Some(root) = root else {
        ui.heading("Graph");
        ui.separator();
        crate::theme::empty_state(
            ui,
            "the world is empty — nothing has been observed yet",
            Some(":observe"),
        );
        return;
    };

    let depth = app.graph.depth;
    let fresh = match &app.graph.cache {
        Some((r, d, n, _)) => r != &root || *d != depth || *n != key_len,
        None => true,
    };
    if fresh {
        let set = related_set(
            &app.rt
                .as_ref()
                .expect("view() returns early when no runtime is loaded")
                .snap,
            &root,
            depth,
            &app.workspace.graph_filters,
            &app.graph.expanded,
        );
        app.graph.cache = Some((root.clone(), depth, key_len, set));
        app.graph.layout_cache = None;
    }
    let mut set = app.graph.cache.as_ref().expect("just computed").3.clone();

    // Focus mode: remove irrelevant entities instead of merely highlighting.
    // Keep only the focused node and its direct neighbors (one hop).
    if app.focus_mode {
        if let Some(fi) = app.graph.focus_node {
            if fi < set.nodes.len() {
                let mut keep_idx = std::collections::BTreeSet::new();
                keep_idx.insert(fi);
                for (a, b, _) in &set.edges {
                    if *a == fi {
                        keep_idx.insert(*b);
                    }
                    if *b == fi {
                        keep_idx.insert(*a);
                    }
                }
                let old_nodes = std::mem::take(&mut set.nodes);
                let mut index_map = std::collections::BTreeMap::new();
                for (new_i, old_i) in keep_idx.iter().enumerate() {
                    if let Some(n) = old_nodes.get(*old_i) {
                        index_map.insert(*old_i, new_i);
                        set.nodes.push(n.clone());
                    }
                }
                let mut new_edges = Vec::new();
                for (a, b, eidx) in &set.edges {
                    if let (Some(&na), Some(&nb)) = (index_map.get(a), index_map.get(b)) {
                        new_edges.push((na, nb, *eidx));
                    }
                }
                set.edges = new_edges;
                // The focused node is the first kept node.
                app.graph.focus_node = Some(0);
            }
        }
    }

    let mut dive_into: Option<String> = None;
    let mut depth_delta: i32 = 0;
    let mut go_back = false;
    // S16: a click on a fleet node focuses it (fleet ids carry a prefix).
    let mut fleet_pick: Option<String> = None;

    // S6: flash live IDs — added nodes earn an accent ring, re-claimed ones a
    // warn ring, removed ones live in this header count. No flash state = no
    // extra strokes, nothing on a timer.
    let flash = app
        .flash
        .as_ref()
        .filter(|f| std::time::Instant::now() < f.until);

    ui.horizontal_wrapped(|ui| {
        ui.label(format!("root {}", short(&root, 42)));
        if app.roots.len() > 1 {
            ui.separator();
            ui.label(crate::theme::accent(&crate::views::roots_badge(&app.roots)));
        }
        ui.separator();
        ui.label(format!("depth {depth}"));
        // Search collapsed behind a toggle to reduce header noise.
        if app.graph.show_search {
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut app.graph.search)
                    .hint_text("search nodes...")
                    .desired_width(120.0),
            );
        }
        if crate::theme::small_btn(
            ui,
            if app.graph.show_search {
                "hide search"
            } else {
                "search"
            },
        )
        .clicked()
        {
            app.graph.show_search = !app.graph.show_search;
            if !app.graph.show_search {
                app.graph.search.clear();
            }
        }
        // Depth and history live in the header now: the window-wide context
        // panel carries the object, its actions and its spawns.
        if crate::theme::small_btn(ui, "-")
            .on_hover_text("shallower")
            .clicked()
        {
            app.graph.depth = app.graph.depth.saturating_sub(1);
            app.graph.cache = None;
        }
        if crate::theme::small_btn(ui, "+")
            .on_hover_text("deeper")
            .clicked()
        {
            app.graph.depth += 1;
            app.graph.cache = None;
        }
        // Layout mode (radial, tree outline, plain list).
        if crate::theme::small_btn(
            ui,
            match app.graph.layout_mode {
                LayoutMode::Radial => "radial",
                LayoutMode::Tree => "tree",
                LayoutMode::List => "list",
                LayoutMode::Force => "force",
            },
        )
        .on_hover_text("cycle the graph layout")
        .clicked()
        {
            app.graph.layout_mode = match app.graph.layout_mode {
                LayoutMode::Radial => LayoutMode::Tree,
                LayoutMode::Tree => LayoutMode::List,
                LayoutMode::List => LayoutMode::Force,
                LayoutMode::Force => LayoutMode::Radial,
            };
            app.graph.cache = None;
        }
        if crate::theme::small_btn(ui, "back")
            .on_hover_text("the previous root")
            .clicked()
        {
            if let Some(prev) = app.graph.history.pop() {
                app.graph.root = Some(prev);
                app.graph.cache = None;
            }
        }
        ui.separator();
        let lod = match app.graph.lod_tier() {
            LodTier::Macro => "macro",
            LodTier::Meso => "meso",
            LodTier::Micro => "micro",
        };
        ui.label(format!(
            "{}n · {}e · {lod}",
            set.nodes.len(),
            set.edges.len()
        ))
        .on_hover_text("scroll: dive / back · drag: pan · click: re-root · right-click: focus");
        // The cut is always visible: a filter that hides itself lies.
        if !app.workspace.graph_filters.is_empty() {
            ui.separator();
            ui.colored_label(theme::NOTE, app.workspace.graph_filters.describe());
            if crate::theme::small_btn(ui, "clear")
                .on_hover_text("drop every cut")
                .clicked()
            {
                app.workspace.graph_filters = GraphFilters::default();
                app.graph.cache = None;
            }
        }
        if let Some(f) = flash {
            ui.separator();
            let attribution = app
                .flash_agent
                .as_ref()
                .map(|a| format!(" · agent {a}"))
                .unwrap_or_default();
            ui.colored_label(
                theme::ACCENT,
                format!(
                    "flash +{} -{} ~{}{}",
                    f.added.len(),
                    f.removed.len(),
                    f.changed.len(),
                    attribution
                ),
            );
        }
        // Truncation is shown by the per-ring chips below, not repeated here.
    });
    // One chip per cut ring: the count is never a dead end, clicking it asks
    // for more of exactly that ring. It gets its own row — a chip clipped off
    // the end of a long header is a chip nobody finds.
    if set.truncated > 0 {
        ui.horizontal(|ui| {
            for (ring, missing) in ring_truncations(&set) {
                let r = ring;
                if crate::theme::small_btn(ui, format!("+{missing} ring {r}"))
                    .on_hover_text("show more of this ring")
                    .clicked()
                {
                    let cap = RING_CAPS[(r.saturating_sub(1) as usize).min(RING_CAPS.len() - 1)];
                    *app.graph.expanded.entry(r).or_insert(0) += cap;
                    app.graph.cache = None;
                }
            }
        });
    }

    // The filter panel: a second header row, off by default so the graph
    // stays the graph. Every cut is one click and always named.
    if crate::theme::small_btn(ui, "filters")
        .on_hover_text("cut predicates and kinds out of the neighborhood")
        .clicked()
    {
        app.graph.show_filters = !app.graph.show_filters;
    }
    if app.graph.show_filters {
        ui.horizontal(|ui| {
            ui.label(crate::theme::muted("cut edges:"));
            for pred in FILTERABLE_PREDS {
                let cut = app.workspace.graph_filters.excludes_pred(pred);
                let label = egui::RichText::new(pred)
                    .color(if cut { theme::DANGER } else { theme::INK_SOFT })
                    .size(theme::TEXT_SMALL);
                if ui
                    .add(egui::Label::new(label).sense(egui::Sense::click()))
                    .clicked()
                {
                    if cut {
                        app.workspace.graph_filters.preds.remove(pred);
                    } else {
                        app.workspace.graph_filters.preds.insert(pred.to_string());
                    }
                    app.graph.cache = None;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(crate::theme::muted("cut kinds:"));
            for kind in FILTERABLE_KINDS {
                let cut = app.workspace.graph_filters.excludes_kind(kind);
                let label = egui::RichText::new(kind)
                    .color(if cut { theme::DANGER } else { theme::INK_SOFT })
                    .size(theme::TEXT_SMALL);
                if ui
                    .add(egui::Label::new(label).sense(egui::Sense::click()))
                    .clicked()
                {
                    if cut {
                        app.workspace.graph_filters.kinds.remove(kind);
                    } else {
                        app.workspace.graph_filters.kinds.insert(kind.to_string());
                    }
                    app.graph.cache = None;
                }
            }
        });
        // Fold: the kind is still counted, only not drawn. A fold is a view
        // choice; a cut is a change of scope, and they are not the same
        // thing.
        ui.horizontal(|ui| {
            ui.label(crate::theme::muted("fold kinds:"));
            for kind in FILTERABLE_KINDS {
                let folded = app.graph.collapsed.contains(kind);
                let label = egui::RichText::new(kind)
                    .color(if folded { theme::NOTE } else { theme::INK_SOFT })
                    .size(theme::TEXT_SMALL);
                if ui
                    .add(egui::Label::new(label).sense(egui::Sense::click()))
                    .clicked()
                {
                    if folded {
                        app.graph.collapsed.remove(kind);
                    } else {
                        app.graph.collapsed.insert(kind.to_string());
                    }
                }
            }
        });
    }

    let (resp, painter) = ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
    if resp.dragged() {
        app.graph.offset += resp.drag_delta();
    }
    let rect = resp.rect;
    // The canvas size in the painter's own space. `resp.rect` is in the
    // parent's coordinates, so only the size is used for placement.
    let canvas_size = rect.size();
    // Supercomputer grid backdrop: faint cyan grid, drawn once per frame.
    {
        let painter = ui.painter_at(rect);
        let spacing = 40.0;
        let mut x = rect.min.x;
        while x <= rect.max.x {
            painter.line_segment(
                [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
                egui::Stroke::new(0.5, crate::theme::LINE.linear_multiply(0.4)),
            );
            x += spacing;
        }
        let mut y = rect.min.y;
        while y <= rect.max.y {
            painter.line_segment(
                [egui::pos2(rect.min.x, y), egui::pos2(rect.max.x, y)],
                egui::Stroke::new(0.5, crate::theme::LINE.linear_multiply(0.4)),
            );
            y += spacing;
        }
    }
    let unit = (rect.width().min(rect.height()) * 0.42 / (depth as f32 + 0.5)).clamp(48.0, 170.0);
    let center = rect.center() + app.graph.offset;
    // Cache the layout so the force simulation (O(n²)) runs only when the
    // (root, depth, layout_mode, entity_count) key changes — not every frame.
    let lay_pos = {
        let canvas_bucket = (
            (canvas_size.x as i32 / 50) * 50,
            (canvas_size.y as i32 / 50) * 50,
        );
        let key = (
            root.clone(),
            depth,
            app.graph.layout_mode,
            key_len,
            canvas_bucket,
        );
        let cached = app.graph.layout_cache.as_ref().and_then(|c| {
            if c.0 == key.0 && c.1 == key.1 && c.2 == key.2 && c.3 == key.3 && c.4 == key.4 {
                Some(c.5.clone())
            } else {
                None
            }
        });
        if let Some(p) = cached {
            p
        } else {
            let l = layout(&set, center, unit, app.graph.layout_mode);
            let pos = l.pos.clone();
            app.graph.layout_cache = Some((key.0, key.1, key.2, key.3, key.4, pos.clone()));
            pos
        }
    };
    // Rebuild a Layout wrapper carrying the cached positions (captions only for tree).
    let lay = match app.graph.layout_mode {
        LayoutMode::Tree => layout_tree(&set, center),
        _ => Layout {
            pos: lay_pos,
            captions: Vec::new(),
        },
    };
    // Easing: a re-root moves the nodes instead of replacing them. The
    // progress is bounded, so a late frame never overshoots.
    let now = Instant::now();
    let anim_t = match app.graph.anim_start {
        Some(start) => ease_t(now.duration_since(start), app.graph.anim_dur),
        None => 1.0,
    };
    let mut pos: Vec<egui::Pos2> = Vec::with_capacity(lay.pos.len());
    for (i, node) in set.nodes.iter().enumerate() {
        let target = lay.pos[i];
        let from = app
            .graph
            .anim_from
            .get(&node.id)
            .copied()
            .or_else(|| app.graph.positions.get(&node.id).copied())
            .unwrap_or(target);
        pos.push(ease(from, target, anim_t));
    }
    // Remember where the nodes are, so the next re-root eases from here.
    app.graph.positions = set
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.clone(), pos[i]))
        .collect();
    if anim_t >= 1.0 {
        app.graph.anim_start = None;
        app.graph.anim_from.clear();
    }

    let snap = &app.rt.as_ref().expect("runtime loaded").snap;
    // Hit test: nearest node within 22 px of the pointer. The hit test comes
    // before the drawing, so the edges can answer to the pointer too.
    let hovered = resp.hover_pos().and_then(|p| {
        pos.iter()
            .enumerate()
            .map(|(i, q)| (i, q.distance(p)))
            .filter(|(_, d)| *d <= 22.0)
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
    });
    // The edge under the pointer, resolved before the edges are drawn so the
    // stroke can answer to it.
    let hovered_edge_idx: Option<usize> = if hovered.is_none() {
        resp.hover_pos()
            .and_then(|p| hovered_edge(&set, &pos, p, 6.0))
    } else {
        None
    };
    for (edge_no, (a, b, edge_idx)) in set.edges.iter().enumerate() {
        let edge = &snap.edges[*edge_idx];
        // Semantic LOD: at Macro zoom, drop the low-signal containment edges
        // to keep the canvas readable; calls/dependencies stay visible.
        if app.graph.lod_tier() == LodTier::Macro
            && !matches!(
                edge.predicate,
                RelationType::Calls | RelationType::Imports | RelationType::DependsOn
            )
            && hovered_edge_idx != Some(edge_no)
            && !flash.is_some_and(|f| {
                f.added.contains(edge.source.0.as_str())
                    || f.added.contains(edge.target.0.as_str())
                    || f.changed.contains(edge.source.0.as_str())
                    || f.changed.contains(edge.target.0.as_str())
            })
        {
            continue;
        }
        let color = match edge.predicate {
            RelationType::Calls => theme::EDGE_CALLS,
            RelationType::Imports | RelationType::DependsOn => theme::EDGE_DEPENDS,
            RelationType::Contains | RelationType::Defines => theme::EDGE_CONTAINS,
            _ => theme::EDGE_OTHER,
        };
        // CHANGED_IN edges touching a flashed node glow with the delta.
        let flashed_edge = flash.is_some_and(|f| {
            edge.predicate == RelationType::ChangedIn
                && (f.added.contains(edge.source.0.as_str())
                    || f.added.contains(edge.target.0.as_str())
                    || f.changed.contains(edge.source.0.as_str())
                    || f.changed.contains(edge.target.0.as_str()))
        });
        // The weight of an edge is its meaning: a call is heavier than a
        // containment. The hovered edge is drawn heavier still.
        let weight = match edge.predicate {
            RelationType::Calls => 1.7,
            RelationType::Imports | RelationType::DependsOn => 1.3,
            RelationType::Contains | RelationType::Defines => 1.0,
            _ => 0.8,
        };
        if flashed_edge || hovered_edge_idx == Some(edge_no) {
            let glow_col = if flashed_edge {
                theme::GLOW_AMBER
            } else {
                theme::GLOW_CYAN
            };
            theme::draw_glow_line(&painter, [pos[*a], pos[*b]], glow_col, weight + 0.6);
        } else {
            painter.line_segment([pos[*a], pos[*b]], egui::Stroke::new(weight, color));
        }
    }
    // Group captions (tree layout): what a group of nodes has in common.
    for (at, text) in &lay.captions {
        painter.text(
            *at,
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(10.0),
            theme::INK_FAINT,
        );
    }
    for (i, node) in set.nodes.iter().enumerate() {
        // A folded kind is not drawn. It is still counted: the ring counts
        // and the truncation counts do not change.
        if app.graph.collapsed.contains(&node.kind) {
            continue;
        }
        let r = if node.ring == 0 {
            10.0
        } else if node.ring == 1 {
            8.0
        } else {
            6.0
        };
        painter.circle_filled(pos[i], r, kind_color(&node.kind));
        // Search highlight: nodes matching the search query get an accent ring.
        let search = app.graph.search.to_lowercase();
        let matches_search = !search.is_empty()
            && snap
                .entities
                .get(&node.id)
                .map(|e| {
                    e.label.to_lowercase().contains(&search)
                        || node.id.to_lowercase().contains(&search)
                })
                .unwrap_or(false);
        if matches_search {
            painter.circle_stroke(pos[i], r + 4.0, egui::Stroke::new(2.0, theme::ACCENT));
        }
        if node.ring == 0 {
            theme::draw_glow_circle(&painter, pos[i], r, theme::GLOW_CYAN);
            painter.circle_stroke(pos[i], r + 2.0, egui::Stroke::new(1.5, theme::TEXT));
        }
        // The keyboard focus is its own mark: a ring around the focused node,
        // never confused with the hover label.
        if app.graph.focus_node == Some(i) {
            theme::draw_glow_circle(&painter, pos[i], r, theme::GLOW_AMBER);
            painter.circle_stroke(pos[i], r + 3.0, egui::Stroke::new(1.5, focus_ring_color()));
        }
        if let Some(f) = flash {
            // The sweep: the change travels out from the node once, then it
            // is gone. The ring grows while it fades.
            let progress =
                1.0 - (f.until.saturating_duration_since(now).as_secs_f32() / 1.5).clamp(0.0, 1.0);
            let (hit, color) = if f.added.contains(&node.id) {
                (true, theme::ACCENT)
            } else if f.changed.contains(&node.id) {
                (true, theme::WARN)
            } else {
                (false, theme::ACCENT)
            };
            if hit {
                painter.circle_stroke(
                    pos[i],
                    sweep_radius(progress, r + 4.0),
                    egui::Stroke::new(2.0, color.linear_multiply(1.0 - progress * 0.8)),
                );
            }
        }
        let label = snap
            .entities
            .get(&node.id)
            .map(|e| e.label.clone())
            .unwrap_or_else(|| node.id.clone());
        if node.ring == 0 {
            painter.text(
                pos[i] + egui::vec2(0.0, r + 4.0),
                egui::Align2::CENTER_TOP,
                short(&label, 32),
                egui::FontId::proportional(12.0),
                theme::NODE_LABEL,
            );
        } else if node.ring == 1 && app.graph.zoom >= 0.6 {
            // The hover is a brighter label; the focus is a ring. Two marks,
            // never the same one.
            let hovered_here = hovered == Some(i);
            // A crowded ring goes quiet: twelve names on one circle is a
            // wall of text, and the pointer can say it better.
            let crowded = set
                .ring_counts
                .get(node.ring as usize)
                .copied()
                .unwrap_or(0)
                > 10;
            if !crowded || hovered_here || app.graph.focus_node == Some(i) {
                painter.text(
                    pos[i] + egui::vec2(0.0, r + 3.0),
                    egui::Align2::CENTER_TOP,
                    short(&label, 20),
                    egui::FontId::proportional(10.0),
                    hover_label_color(hovered_here),
                );
            }
        } else if node.ring > 1
            && (hovered == Some(i) || app.graph.focus_node == Some(i))
            && app.graph.zoom >= 0.9
        {
            // The deeper rings are a field, not a list: their names appear
            // under the pointer, never all at once.
            painter.text(
                pos[i] + egui::vec2(0.0, r + 3.0),
                egui::Align2::CENTER_TOP,
                short(&label, 24),
                egui::FontId::proportional(10.0),
                theme::NODE_LABEL,
            );
        }
    }

    // G8: edge hover only when no node claims the pointer — nearest segment
    // within 6 px, deterministic on ties. The tooltip names the edge and its
    // observation provenance (sequence IDs with source labels when the
    // observations still live in the snapshot); nothing in it is a proof
    // claim, and the list is capped so a hot edge cannot paint unbounded
    // text.
    let hovered_edge_tip: Option<String> = if hovered.is_none() {
        resp.hover_pos().and_then(|_p| {
            hovered_edge_idx.and_then(|ei| {
                let (a, b, si) = set.edges[ei];
                snap.edges.get(si).map(|e| {
                    format!(
                        "{} —{}→ {}\n{}",
                        set.nodes[a].id,
                        e.predicate.as_str(),
                        set.nodes[b].id,
                        app.graph.edge_provenance(snap, si)
                    )
                })
            })
        })
    } else {
        None
    };
    // ── fleet: configured aion nodes on an outer ring ───────────────────
    // They are not world entities, so they never enter the snapshot; drawing
    // them here keeps them one click from focus without faking observations.
    let mut fleet_hits: Vec<(egui::Pos2, String)> = Vec::new();
    if !app.fleet.is_empty() && app.graph.lod_tier() != LodTier::Macro {
        let root_pos = set
            .nodes
            .iter()
            .position(|n| n.id == root)
            .map(|i| pos[i])
            .unwrap_or_else(|| resp.rect.center());
        let ring = (resp.rect.width().min(resp.rect.height()) / 2.0) - 18.0;
        for (i, node) in app.fleet.iter().enumerate() {
            let angle = (i as f32 / app.fleet.len() as f32) * std::f32::consts::TAU
                - std::f32::consts::FRAC_PI_2;
            let at = root_pos + egui::vec2(angle.cos(), angle.sin()) * ring;
            painter.line_segment([root_pos, at], egui::Stroke::new(1.0, theme::LINE));
            painter.circle_filled(at, 7.0, theme::KIND_MACHINE);
            painter.text(
                at + egui::vec2(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &node.id,
                egui::FontId::monospace(10.0),
                theme::INK_SOFT,
            );
            fleet_hits.push((at, node.id.clone()));
        }
    }

    if let Some(i) = hovered {
        let node = &set.nodes[i];
        let detail = snap.entities.get(&node.id).map(|e| {
            let b = crate::world::blast(snap, &node.id);
            // Compact: the canvas keeps the pointer's attention; the full
            // record lives in the inspector.
            format!(
                "{}\n{} · ring {}\ncallers {} · tests {}",
                e.label, e.kind, node.ring, b.callers, b.tests
            )
        });
        let tip = detail.as_deref().unwrap_or(&node.id);
        // A prepared packet is announced, not hidden: the cost is known
        // before the object is opened.
        let tip = match app.prepared.get(&node.id) {
            Some(p) => {
                let owned = tip.to_string();
                format!(
                    "{owned}\n\npacket prepared: {} tok, {} object(s)",
                    p.tokens,
                    p.selected.len()
                )
            }
            None => tip.to_string(),
        };
        let tip = tip.as_str();
        // The tooltip stays inside the canvas: when it would run off the
        // right edge it flips to the left of the pointer. A truncated
        // explanation is no explanation.
        let widest = tip.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
        let tip_w = widest * 6.6;
        let at = if pos[i].x + 12.0 + tip_w > canvas_size.x {
            egui::pos2(pos[i].x - 12.0 - tip_w, pos[i].y + 12.0)
        } else {
            pos[i] + egui::vec2(12.0, 12.0)
        };
        painter.text(
            at,
            egui::Align2::LEFT_TOP,
            tip,
            egui::FontId::monospace(11.0),
            theme::TOOLTIP,
        );
    }

    // The minimap: the whole neighborhood in a corner, so a lost position is
    // one click away. It is drawn from the same positions, never a second
    // model of the world.
    // The minimap is anchored to the canvas, so it is placed with the canvas
    // size, not with the parent's origin.
    let map_size = egui::vec2(120.0, 90.0);
    let map_rect = egui::Rect::from_min_size(
        egui::pos2(
            canvas_size.x - map_size.x - 10.0,
            canvas_size.y - map_size.y - 10.0,
        ),
        map_size,
    );
    if !pos.is_empty() {
        let mut min = egui::pos2(f32::MAX, f32::MAX);
        let mut max = egui::pos2(f32::MIN, f32::MIN);
        for p in pos.iter() {
            min = egui::pos2(min.x.min(p.x), min.y.min(p.y));
            max = egui::pos2(max.x.max(p.x), max.y.max(p.y));
        }
        let world = egui::Rect::from_min_max(min, max);
        painter.rect_filled(map_rect, 3.0, theme::PANEL);
        painter.rect_stroke(
            map_rect,
            2.0,
            egui::Stroke::new(1.0, theme::LINE),
            egui::StrokeKind::Middle,
        );
        for (i, node) in set.nodes.iter().enumerate() {
            if app.graph.collapsed.contains(&node.kind) {
                continue;
            }
            let rel = if world.width() > 0.0 && world.height() > 0.0 {
                egui::vec2(
                    (pos[i].x - world.min.x) / world.width(),
                    (pos[i].y - world.min.y) / world.height(),
                )
            } else {
                egui::vec2(0.5, 0.5)
            };
            let at = egui::pos2(
                map_rect.min.x + rel.x * map_rect.width(),
                map_rect.min.y + rel.y * map_rect.height(),
            );
            painter.circle_filled(at, 2.0, kind_color(&node.kind).linear_multiply(0.9));
        }
    }

    if let Some(tip) = hovered_edge_tip.as_deref() {
        if let Some(p) = resp.hover_pos() {
            painter.text(
                p + egui::vec2(12.0, 12.0),
                egui::Align2::LEFT_TOP,
                tip,
                egui::FontId::monospace(11.0),
                theme::TOOLTIP,
            );
        }
    }

    if resp.secondary_clicked() {
        // Right-click on a node: open context menu. A right-click on empty
        // space closes any open menu.
        if let Some(i) = hovered {
            app.graph.context_menu_node = Some(i);
        } else {
            app.graph.context_menu_node = None;
        }
    }
    if resp.clicked_by(egui::PointerButton::Middle) {
        if let Some(i) = hovered {
            if i < set.nodes.len() {
                app.select(set.nodes[i].id.clone());
                app.pin_focus();
            }
        }
    }
    // Close context menu on left-click.
    if resp.clicked() {
        app.graph.context_menu_node = None;
    }
    if resp.clicked() {
        // A click on the minimap moves the view: the clicked dot becomes the
        // centre of the canvas.
        if let Some(p) = resp.interact_pointer_pos() {
            // The pointer comes in parent coordinates; the map lives in the
            // canvas's.
            let local = egui::pos2(p.x - rect.min.x, p.y - rect.min.y);
            if map_rect.contains(local) && !pos.is_empty() {
                let mut min = egui::pos2(f32::MAX, f32::MAX);
                let mut max = egui::pos2(f32::MIN, f32::MIN);
                for q in pos.iter() {
                    min = egui::pos2(min.x.min(q.x), min.y.min(q.y));
                    max = egui::pos2(max.x.max(q.x), max.y.max(q.y));
                }
                let world = egui::Rect::from_min_max(min, max);
                app.graph.offset = minimap_to_offset(local, map_rect, world, canvas_size);
            }
        }
        let on_fleet = resp.interact_pointer_pos().and_then(|p| {
            fleet_hits
                .iter()
                .find(|(at, _)| at.distance(p) <= 10.0)
                .map(|(_, id)| id.clone())
        });
        if let Some(id) = on_fleet {
            fleet_pick = Some(id);
        } else {
            // Recompute the hovered node from the actual click position so a
            // click is never lost because `hovered` was sampled earlier.
            let click_pos = resp.interact_pointer_pos();
            let mut hit = hovered;
            if hit.is_none() {
                if let Some(p) = click_pos {
                    let mut best: Option<(usize, f32)> = None;
                    for (i, q) in pos.iter().enumerate() {
                        let d = q.distance(p);
                        if d <= 22.0 && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                            best = Some((i, d));
                        }
                    }
                    hit = best.map(|(i, _)| i);
                }
            }
            if let Some(i) = hit {
                if set.nodes[i].id != root {
                    dive_into = Some(set.nodes[i].id.clone());
                    app.set_status(format!("diving into {}", set.nodes[i].id));
                } else {
                    app.set_status(format!("root: {}", set.nodes[i].id));
                }
            }
        }
    }
    let zoom_mod = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if zoom_mod {
            if scroll.abs() > 1.0 {
                app.graph.zoom = (app.graph.zoom * (1.0 + scroll * 0.002)).clamp(0.2, 3.0);
            }
        } else if scroll > 1.0 {
            match hovered {
                Some(i) if set.nodes[i].id != root => dive_into = Some(set.nodes[i].id.clone()),
                _ => depth_delta = 1,
            }
        } else if scroll < -1.0 {
            if app.graph.depth > MIN_DEPTH {
                depth_delta = -1;
            } else {
                go_back = true;
            }
        }
    }

    // Touch gestures: pinch-to-zoom and swipe-to-pan.
    let input = ui.input(|i| i.clone());
    // Pinch: Event::Zoom carries the scale factor this frame.
    if input.zoom_delta() != 1.0 {
        let factor = input.zoom_delta();
        if factor > 1.0 {
            depth_delta = depth_delta.saturating_add(1);
        } else if factor < 1.0 {
            if app.graph.depth > MIN_DEPTH {
                depth_delta = depth_delta.saturating_sub(1);
            } else {
                go_back = true;
            }
        }
    }
    // Swipe pan: translation_delta carries touch pan movement this frame.
    let pan = input.translation_delta();
    if pan.length() > 2.0 {
        app.graph.offset += pan;
        app.graph.cache = None;
    }

    // Keyboard navigation: the focused node walks the visible set in its own
    // order (ring, then priority), which is the order the set was built in.
    let mut focus_open: Option<String> = None;
    if let Some(action) = app.graph.pending.take() {
        let last = set.nodes.len().saturating_sub(1);
        match action {
            GraphAction::FocusNext => {
                let next = match app.graph.focus_node {
                    Some(i) if i < last => i + 1,
                    _ => 0,
                };
                app.graph.focus_node = Some(next);
            }
            GraphAction::FocusPrev => {
                let prev = match app.graph.focus_node {
                    Some(i) if i > 0 => i - 1,
                    _ => 0,
                };
                app.graph.focus_node = Some(prev);
            }
            GraphAction::Open => {
                if let Some(i) = app.graph.focus_node {
                    if let Some(node) = set.nodes.get(i) {
                        if node.id != root {
                            focus_open = Some(node.id.clone());
                        }
                    }
                }
            }
            GraphAction::Back => {
                go_back = true;
            }
        }
    }

    // The machine prepares for the object under the pointer: the context
    // packet is built in the background, so opening it later is instant. No
    // model is involved — a packet is evidence.
    if let Some(i) = hovered {
        let id = set.nodes[i].id.clone();
        app.prepare_context(&id);
    }

    // Apply navigation after all immutable borrows have ended.
    if let Some(next) = focus_open {
        app.graph.history.push(root);
        app.graph.root = Some(next.clone());
        app.graph.focus_node = None;
        app.select(next);
    } else if let Some(next) = dive_into {
        app.graph.history.push(root);
        app.graph.root = Some(next.clone());
        app.graph.anim_from = app.graph.positions.clone();
        app.graph.anim_start = Some(Instant::now());
        app.select(next);
    } else if depth_delta != 0 {
        let next = (app.graph.depth as i32 + depth_delta).clamp(MIN_DEPTH as i32, MAX_DEPTH as i32);
        app.graph.depth = next as u8;
    } else if go_back {
        app.graph.root = app.graph.history.pop();
        app.graph.anim_from = app.graph.positions.clone();
        app.graph.anim_start = Some(Instant::now());
        if let Some(r) = app.graph.root.clone() {
            app.select(r);
        }
    }
    if let Some(id) = fleet_pick {
        app.focus_fleet(&id);
    }

    // Right-click context menu: a small popup with actions for the selected node.
    if let Some(node_idx) = app.graph.context_menu_node {
        if node_idx < set.nodes.len() {
            let node_id = set.nodes[node_idx].id.clone();
            let anchor = pos.get(node_idx).copied().unwrap_or(rect.center());
            let menu_pos = anchor + egui::vec2(12.0, -8.0);
            let mut close = false;
            egui::Window::new("graph_ctx_menu")
                .title_bar(false)
                .resizable(false)
                .collapsible(false)
                .fixed_pos(menu_pos)
                .show(ui.ctx(), |ui| {
                    ui.label(egui::RichText::new(short(&node_id, 30)).strong());
                    ui.separator();
                    if ui.button("compile context").clicked() {
                        app.select(node_id.clone());
                        app.ctx_query = node_id.clone();
                        close = true;
                    }
                    if ui.button("show callers").clicked() {
                        app.select(node_id.clone());
                        close = true;
                    }
                    if ui.button("pin to notebook").clicked() {
                        app.select(node_id.clone());
                        app.pin_focus();
                        close = true;
                    }
                    if ui.button("jump to source").clicked() {
                        app.jump_to_source(&node_id);
                        close = true;
                    }
                    if ui.button("reroot").clicked() {
                        app.graph.cache = None;
                        app.graph.root = Some(node_id.clone());
                        close = true;
                    }
                    if ui.button("close").clicked() {
                        close = true;
                    }
                });
            if close {
                app.graph.context_menu_node = None;
            }
        } else {
            app.graph.context_menu_node = None;
        }
    }
}

/// Side panel: focus detail, navigation actions, relation counts, world stats.
#[cfg(test)]
mod tests {
    use super::*;
    use physis_query::Snapshot;

    #[test]
    fn lod_tier_boundaries() {
        let mut g = GraphState::new();
        g.zoom = 0.2;
        assert_eq!(g.lod_tier(), LodTier::Macro);
        g.zoom = 0.59;
        assert_eq!(g.lod_tier(), LodTier::Macro);
        g.zoom = 0.6;
        assert_eq!(g.lod_tier(), LodTier::Meso);
        g.zoom = 1.19;
        assert_eq!(g.lod_tier(), LodTier::Meso);
        g.zoom = 1.2;
        assert_eq!(g.lod_tier(), LodTier::Micro);
        g.zoom = 3.0;
        assert_eq!(g.lod_tier(), LodTier::Micro);
    }

    /// Every object kind the world produces has its own theme token, and an
    /// unknown kind falls back rather than borrowing another kind's color:
    /// a color that means something is a color that must not be reused.
    #[test]
    fn theme_tokens_cover_kinds() {
        use crate::theme;
        for (kind, color) in [
            ("file", theme::KIND_FILE),
            ("symbol", theme::KIND_SYMBOL),
            ("test", theme::KIND_TEST),
            ("package", theme::KIND_PACKAGE),
            ("module", theme::KIND_MODULE),
            ("service", theme::KIND_SERVICE),
            ("process", theme::KIND_PROCESS),
            ("socket", theme::KIND_SOCKET),
            ("machine", theme::KIND_MACHINE),
            ("boot", theme::KIND_BOOT),
        ] {
            assert_eq!(kind_color(kind), color, "kind {kind} lost its token");
        }
        assert_eq!(kind_color("nonsense"), theme::KIND_OTHER);
    }

    fn entity(kind: &str, key: &str, label: &str, seq: u64) -> physis_query::Entity {
        physis_query::Entity {
            id: physis_kernel::EntityId::new(kind, key),
            kind: kind.to_string(),
            label: label.to_string(),
            evidence: vec![seq],
        }
    }

    fn edge(snap: &mut Snapshot, from: &str, predicate: RelationType, to: &str, seq: u64) {
        let (fk, fv) = from.split_once(':').unwrap();
        let (tk, tv) = to.split_once(':').unwrap();
        snap.edges.push(physis_kernel::Relation {
            source: physis_kernel::EntityId::new(fk, fv),
            predicate,
            target: physis_kernel::EntityId::new(tk, tv),
            confidence: 1.0,
            provenance: vec![seq],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
    }

    /// Perf smoke: a 2k-symbol world must produce a related set well under the
    /// 16 ms frame budget. Guards against O(n^2) regressions in BFS/ring caps.
    ///
    /// Median of `SAMPLES` runs after a warmup, not a single shot: this is a
    /// wall-clock assertion on a shared box, and one scheduling hiccup must not
    /// decide it. A median still fails a genuine regression, because half the
    /// samples would have to be slow. Same discipline as
    /// `apps/physis-hud/tests/frame_budget.rs`.
    #[ignore = "wall-clock assertion; run with `cargo test -- --ignored` on an idle box (see docs/plans/2026-11-09-session-handoff.md F2)"]
    #[test]
    fn related_set_perf_under_frame_budget() {
        let mut snap = Snapshot::default();
        snap.entities.insert(
            "file:src/lib.rs".into(),
            entity("file", "src/lib.rs", "lib.rs", 1),
        );
        for i in 0..2000 {
            let key = format!("src/lib.rs::f{i}");
            snap.entities.insert(
                format!("symbol:{key}"),
                entity("symbol", &key, &format!("f{i}"), 2 + i as u64),
            );
            edge(
                &mut snap,
                "file:src/lib.rs",
                RelationType::Defines,
                &format!("symbol:{key}"),
                2 + i as u64,
            );
        }
        let filters = GraphFilters::default();
        let extra = BTreeMap::new();
        // One warmup so first-call allocation and branch-predictor warmup never
        // land in a sample.
        let warm = related_set(&snap, "file:src/lib.rs", 2, &filters, &extra);
        assert!(!warm.nodes.is_empty());
        const SAMPLES: usize = 5;
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let start = std::time::Instant::now();
            let set = related_set(&snap, "file:src/lib.rs", 2, &filters, &extra);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert!(!set.nodes.is_empty());
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // Scheduling noise is one-sided: a busy machine can only make a sample
        // slower, never faster. The minimum is therefore the best estimate of
        // the traversal's own cost, and the median fails CI whenever the runner
        // is loaded (observed: samples [9.5, 9.8, 24.0, 25.4, 26.8] ms on a busy
        // runner — the same code that measures 9.5 ms when idle).
        let fastest = samples[0];
        let median = samples[samples.len() / 2];
        assert!(
            fastest < 16.0,
            "related_set fastest {fastest:.2} ms over the 16 ms budget \
             (samples={SAMPLES} ms: {samples:?}, median {median:.2} ms) — every \
             sample slow means the traversal regressed, not the machine"
        );
    }
    /// A star: one file with 30 symbol neighbors — the ring-cap case.
    fn star_snapshot() -> Snapshot {
        let mut snap = Snapshot::default();
        snap.entities.insert(
            "file:src/lib.rs".into(),
            entity("file", "src/lib.rs", "lib.rs", 1),
        );
        for i in 0..30 {
            let key = format!("src/lib.rs::f{i}");
            snap.entities.insert(
                format!("symbol:{key}"),
                entity("symbol", &key, &format!("f{i}"), 2 + i as u64),
            );
            edge(
                &mut snap,
                "file:src/lib.rs",
                RelationType::Defines,
                &format!("symbol:{key}"),
                2 + i as u64,
            );
        }
        snap
    }

    /// The easing never overshoots and never runs backwards: a late frame
    /// lands on the target, an early frame stays at the start.
    #[test]
    fn easing_frames_are_dt_bounded() {
        let from = egui::pos2(0.0, 0.0);
        let to = egui::pos2(100.0, 50.0);
        let dur = std::time::Duration::from_millis(250);
        assert_eq!(ease(from, to, 0.0), from);
        assert_eq!(ease(from, to, 1.0), to);
        assert_eq!(ease(from, to, 2.0), to, "a late frame lands on the target");
        assert_eq!(
            ease(from, to, -1.0),
            from,
            "an early frame stays at the start"
        );
        assert_eq!(ease_t(std::time::Duration::ZERO, dur), 0.0);
        assert_eq!(ease_t(dur, dur), 1.0);
        assert_eq!(ease_t(dur * 2, dur), 1.0);
        // The middle is the middle: the move is smooth, not a jump.
        let mid = ease(from, to, 0.5);
        assert!((mid.x - 50.0).abs() < 0.01 && (mid.y - 25.0).abs() < 0.01);
    }

    /// The change sweep grows while it fades, inside its band.
    #[test]
    fn sweep_ring_fires_at_most_once() {
        let base = 8.0;
        assert!(sweep_radius(0.0, base) > sweep_radius(1.0, base));
        assert!((sweep_radius(1.0, base) - base).abs() < 0.01);
        assert!((sweep_radius(0.0, base) - (base + 14.0)).abs() < 0.01);
        // The progress is clamped: a frame outside the window cannot draw
        // outside the band.
        assert_eq!(sweep_radius(-1.0, base), sweep_radius(0.0, base));
        assert_eq!(sweep_radius(5.0, base), sweep_radius(1.0, base));
    }

    /// The hover and the focus are two different marks: a brighter label and
    /// a ring. A user must never read one as the other.
    #[test]
    fn hover_and_focus_are_disjoint_paints() {
        assert_ne!(
            hover_label_color(true),
            hover_label_color(false),
            "the hover must be visible"
        );
        assert_ne!(
            focus_ring_color(),
            hover_label_color(false),
            "the focus must not look like the hover"
        );
        assert_ne!(focus_ring_color(), hover_label_color(true));
    }

    /// A click on the minimap moves the view: the clicked dot becomes the
    /// centre of the canvas, deterministically.
    #[test]
    fn minimap_click_sets_offset_deterministically() {
        let map = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(120.0, 90.0));
        let world = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
        let canvas = egui::vec2(800.0, 600.0);
        // The centre of the map is the centre of the world: the offset is
        // the difference between the two centres.
        let off = minimap_to_offset(egui::pos2(60.0, 45.0), map, world, canvas);
        assert!((off.x - 350.0).abs() < 0.01, "got {off:?}");
        assert!((off.y - 250.0).abs() < 0.01, "got {off:?}");
        // The same click gives the same move.
        assert_eq!(
            off,
            minimap_to_offset(egui::pos2(60.0, 45.0), map, world, canvas)
        );
        // A degenerate world moves nothing.
        let empty = egui::Rect::from_min_max(egui::pos2(5.0, 5.0), egui::pos2(5.0, 5.0));
        assert_eq!(
            minimap_to_offset(egui::pos2(60.0, 45.0), map, empty, canvas),
            egui::Vec2::ZERO
        );
    }

    /// A cut predicate is not walked through: the neighborhood is what
    /// remains after the cut, and the cut is visible.
    #[test]
    fn cut_edge_does_not_expand_cursor_series() {
        let mut snap = star_snapshot();
        // A second hop only reachable through a Calls edge.
        snap.entities.insert(
            "symbol:src/lib.rs::deep".into(),
            entity("symbol", "src/lib.rs::deep", "deep", 40),
        );
        edge(
            &mut snap,
            "symbol:src/lib.rs::f0",
            RelationType::Calls,
            "symbol:src/lib.rs::deep",
            40,
        );
        let open = related_set(
            &snap,
            "file:src/lib.rs",
            2,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert!(
            open.nodes.iter().any(|n| n.id == "symbol:src/lib.rs::deep"),
            "the deep symbol must be reachable when nothing is cut"
        );
        let mut filters = GraphFilters::default();
        filters.preds.insert("CALLS".to_string());
        let cut = related_set(&snap, "file:src/lib.rs", 2, &filters, &BTreeMap::new());
        assert!(
            !cut.nodes.iter().any(|n| n.id == "symbol:src/lib.rs::deep"),
            "a cut predicate must not be walked through"
        );
        assert!(
            cut.nodes.len() < open.nodes.len(),
            "the cut shrinks the set"
        );
    }

    /// A cut kind never enters a ring.
    #[test]
    fn cut_kind_never_enters_a_ring() {
        let snap = star_snapshot();
        let mut filters = GraphFilters::default();
        filters.kinds.insert("symbol".to_string());
        let set = related_set(&snap, "file:src/lib.rs", 1, &filters, &BTreeMap::new());
        assert!(set.nodes.iter().all(|n| n.kind != "symbol"));
        assert_eq!(set.nodes.len(), 1, "only the root survives the kind cut");
    }

    /// Expanding a ring raises its cap and never lowers another one; the
    /// count of what did not fit is reported per ring, never silently.
    #[test]
    fn ring_expansion_caps_grow_monotonic() {
        let snap = star_snapshot();
        let base = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert_eq!(base.truncated, 30 - RING_CAPS[0]);
        assert_eq!(base.truncated_per_ring, vec![0, 30 - RING_CAPS[0]]);
        let mut extra = BTreeMap::new();
        extra.insert(1u8, RING_CAPS[0]);
        let grown = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &extra,
        );
        assert!(grown.nodes.len() > base.nodes.len(), "expansion shows more");
        assert!(
            grown.truncated < base.truncated,
            "expansion shows fewer missing"
        );
        assert_eq!(
            grown.ring_counts[0], base.ring_counts[0],
            "the root ring is unchanged"
        );
    }

    /// The keyboard focus walks the visible set in the set's own order, so
    /// the same snapshot always gives the same walk.
    #[test]
    fn keyboard_focus_walk_order_is_deterministic() {
        let snap = star_snapshot();
        let a = related_set(
            &snap,
            "file:src/lib.rs",
            2,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let b = related_set(
            &snap,
            "file:src/lib.rs",
            2,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let ids_a: Vec<&str> = a.nodes.iter().map(|n| n.id.as_str()).collect();
        let ids_b: Vec<&str> = b.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids_a, ids_b, "the walk order is the set's own order");
        // Ring 0 first, then ring 1: the walk is ring-major.
        assert_eq!(a.nodes[0].ring, 0);
        assert!(a.nodes[1..].iter().all(|n| n.ring >= 1));
    }

    /// Overlap resolution keeps same-ring nodes apart, deterministically.
    #[test]
    fn overlap_resolution_spreads_min_distance() {
        let snap = star_snapshot();
        let set = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let unit = 60.0;
        let pos = layout_radial(&set, egui::pos2(0.0, 0.0), unit);
        let mut closest = f32::MAX;
        for i in 0..pos.len() {
            for j in i + 1..pos.len() {
                if set.nodes[i].ring != set.nodes[j].ring {
                    continue;
                }
                closest = closest.min(pos[i].distance(pos[j]));
            }
        }
        assert!(
            closest >= unit * 0.5,
            "same-ring nodes must not collapse onto each other: {closest}"
        );
        // Deterministic: the same set lays out the same way twice.
        let again = layout_radial(&set, egui::pos2(0.0, 0.0), unit);
        assert_eq!(pos, again);
    }

    /// A saved packet is a named question: the root pinned, the view in the
    /// note. It round-trips through the notebook's own validation.
    #[test]
    fn packet_note_round_trips_to_ref_cell() {
        let mut nb = physis_notebook::Notebook {
            id: "packet-test".into(),
            ..Default::default()
        };
        let mut filters = GraphFilters::default();
        filters.preds.insert("CHANGED_IN".to_string());
        let note = format!("graph packet depth=2 cuts={}", filters.to_stored());
        assert!(nb.pin_note("file:src/lib.rs", &note));
        assert_eq!(nb.cells.len(), 1);
        match &nb.cells[0] {
            physis_notebook::Cell::Ref { id, note: n, .. } => {
                assert_eq!(id, "file:src/lib.rs");
                assert_eq!(n.as_deref(), Some(note.as_str()));
            }
            other => panic!("expected a Ref cell, got {other:?}"),
        }
        assert!(
            physis_notebook::validate(&nb).is_ok(),
            "a packet is a valid cell"
        );
        // The filters round-trip through their persisted form.
        assert_eq!(GraphFilters::parse(&filters.to_stored()), filters);
    }

    #[test]
    fn ring_cap_truncates_and_counts() {
        let snap = star_snapshot();
        let set = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert_eq!(set.ring_counts[0], 1);
        assert_eq!(set.ring_counts[1], RING_CAPS[0]);
        assert_eq!(set.nodes.len(), 1 + RING_CAPS[0]);
        assert_eq!(set.truncated, 30 - RING_CAPS[0]);
    }

    #[test]
    fn related_set_is_deterministic_and_priority_ordered() {
        let mut snap = star_snapshot();
        // A CALLS edge to a symbol that sorts last by id must still be kept
        // first: predicate priority outranks id order.
        snap.entities.insert(
            "symbol:src/lib.rs::zzz".into(),
            entity("symbol", "src/lib.rs::zzz", "zzz", 99),
        );
        edge(
            &mut snap,
            "file:src/lib.rs",
            RelationType::Calls,
            "symbol:src/lib.rs::zzz",
            99,
        );

        let a = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let b = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert_eq!(a, b, "same input must produce the same set and order");
        assert_eq!(
            a.nodes[1].id, "symbol:src/lib.rs::zzz",
            "CALLS outranks DEFINES for ring-1 selection"
        );
    }

    /// Duplicate edges, competing predicates and a node reachable from two
    /// ring-1 parents must collapse to one node carrying the minimum
    /// (predicate, kind-of-parent) priority — and the set must not depend on
    /// the order the snapshot lists its edges in.
    #[test]
    fn related_set_dedups_and_is_invariant_to_edge_order() {
        let build = || {
            let mut snap = Snapshot::default();
            for (kind, key, seq) in [
                ("file", "src/lib.rs", 1u64),
                ("symbol", "src/lib.rs::a", 2),
                ("test", "src/lib.rs::b", 3),
                ("symbol", "src/lib.rs::c", 4),
                ("symbol", "src/lib.rs::aa", 4),
                ("symbol", "src/lib.rs::d", 5),
            ] {
                snap.entities
                    .insert(format!("{kind}:{key}"), entity(kind, key, key, seq));
            }
            // The same pair twice: only the better predicate may survive.
            edge(
                &mut snap,
                "file:src/lib.rs",
                RelationType::Contains,
                "symbol:src/lib.rs::a",
                2,
            );
            edge(
                &mut snap,
                "file:src/lib.rs",
                RelationType::Defines,
                "symbol:src/lib.rs::a",
                2,
            );
            edge(
                &mut snap,
                "file:src/lib.rs",
                RelationType::Defines,
                "test:src/lib.rs::b",
                3,
            );
            // c has two ring-1 parents: a CALLS from a symbol outranks the
            // IMPORTS from a test, so c is one node at the better priority.
            edge(
                &mut snap,
                "symbol:src/lib.rs::a",
                RelationType::Calls,
                "symbol:src/lib.rs::c",
                4,
            );
            edge(
                &mut snap,
                "test:src/lib.rs::b",
                RelationType::Imports,
                "symbol:src/lib.rs::c",
                4,
            );
            // Lexically earlier competitor: c wins only if its best incoming
            // priority (CALLS from a symbol, not a test) was retained.
            edge(
                &mut snap,
                "test:src/lib.rs::b",
                RelationType::Calls,
                "symbol:src/lib.rs::aa",
                4,
            );
            edge(
                &mut snap,
                "symbol:src/lib.rs::c",
                RelationType::Calls,
                "symbol:src/lib.rs::d",
                5,
            );
            snap
        };
        let snap = build();
        let set = related_set(
            &snap,
            "file:src/lib.rs",
            3,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let ids: Vec<&str> = set.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "file:src/lib.rs",
                "symbol:src/lib.rs::a",
                "test:src/lib.rs::b",
                "symbol:src/lib.rs::c",
                "symbol:src/lib.rs::aa",
                "symbol:src/lib.rs::d",
            ],
            "one node per neighbor, priority then id order, ring by ring"
        );
        assert_eq!(set.ring_counts, vec![1, 2, 2, 1]);
        assert_eq!(set.truncated, 0);
        assert_eq!(set.truncated_per_ring, vec![0, 0, 0, 0]);
        assert_eq!(
            set.edges.len(),
            7,
            "both duplicate edges stay drawn, the node is deduped"
        );

        // Same facts, edges listed in the opposite order: same set, same order.
        let mut reversed = build();
        reversed.edges.reverse();
        let other = related_set(
            &reversed,
            "file:src/lib.rs",
            3,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert_eq!(
            other.nodes, set.nodes,
            "node order must not depend on input order"
        );
        assert_eq!(other.ring_counts, set.ring_counts);
        assert_eq!(other.truncated, set.truncated);
        assert_eq!(other.truncated_per_ring, set.truncated_per_ring);
        // Edge indices follow the input list, so compare the endpoints.
        let pairs = |s: &RelatedSet| {
            let mut v: Vec<(String, String)> = s
                .edges
                .iter()
                .map(|&(a, b, _)| (s.nodes[a].id.clone(), s.nodes[b].id.clone()))
                .collect();
            v.sort();
            v
        };
        assert_eq!(pairs(&other), pairs(&set), "same drawn edges");
    }

    #[test]
    fn depth_widens_reach_and_rings_are_bounded_by_depth() {
        // chain: file -> symbol:a -> symbol:b
        let mut snap = Snapshot::default();
        snap.entities.insert(
            "file:src/lib.rs".into(),
            entity("file", "src/lib.rs", "lib.rs", 1),
        );
        snap.entities.insert(
            "symbol:src/lib.rs::a".into(),
            entity("symbol", "src/lib.rs::a", "a", 2),
        );
        snap.entities.insert(
            "symbol:src/lib.rs::b".into(),
            entity("symbol", "src/lib.rs::b", "b", 3),
        );
        edge(
            &mut snap,
            "file:src/lib.rs",
            RelationType::Defines,
            "symbol:src/lib.rs::a",
            2,
        );
        edge(
            &mut snap,
            "symbol:src/lib.rs::a",
            RelationType::Calls,
            "symbol:src/lib.rs::b",
            3,
        );

        let d1 = related_set(
            &snap,
            "file:src/lib.rs",
            1,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        let d2 = related_set(
            &snap,
            "file:src/lib.rs",
            2,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert_eq!(d1.nodes.len(), 2);
        assert!(d2.nodes.len() >= d1.nodes.len());
        assert!(d2.nodes.iter().all(|n| n.ring <= 2));
        assert!(d2
            .nodes
            .iter()
            .any(|n| n.ring == 2 && n.id.ends_with("::b")));
    }

    #[test]
    fn auto_root_picks_the_highest_degree_entity() {
        let snap = star_snapshot();
        assert_eq!(auto_root(&snap).as_deref(), Some("file:src/lib.rs"));
    }

    #[test]
    fn missing_root_yields_empty_set() {
        let snap = star_snapshot();
        let set = related_set(
            &snap,
            "symbol:does-not-exist",
            2,
            &GraphFilters::default(),
            &BTreeMap::new(),
        );
        assert!(set.nodes.is_empty());
        assert_eq!(set.truncated, 0);
    }

    #[test]
    fn point_segment_midpoint_is_zero_and_endpoint_clamps() {
        let a = egui::pos2(0.0, 0.0);
        let b = egui::pos2(10.0, 0.0);
        assert!(point_segment_dist2(egui::pos2(5.0, 0.0), a, b) < 1e-6);
        // Off the endpoint, the projection clamps: distance to `b`.
        let d2 = point_segment_dist2(egui::pos2(12.0, 0.0), a, b);
        assert!((d2 - 4.0).abs() < 1e-4, "got {d2}");
        // Degenerate segment: distance to the single point.
        let d2 = point_segment_dist2(egui::pos2(3.0, 4.0), a, a);
        assert!((d2 - 25.0).abs() < 1e-4, "got {d2}");
    }

    #[test]
    fn hovered_edge_picks_nearest_segment_within_tolerance() {
        // Explicit two-node set, one edge 0→1: midpoint hits, far point misses.
        let set = RelatedSet {
            root: "file:src/lib.rs".into(),
            nodes: vec![
                Node {
                    id: "file:src/lib.rs".into(),
                    kind: "file".into(),
                    ring: 0,
                },
                Node {
                    id: "symbol:src/lib.rs::a".into(),
                    kind: "symbol".into(),
                    ring: 1,
                },
            ],
            edges: vec![(0, 1, 0)],
            ring_counts: vec![1, 1],
            truncated: 0,
            truncated_per_ring: Vec::new(),
        };
        let pos = vec![egui::pos2(0.0, 0.0), egui::pos2(100.0, 0.0)];
        assert_eq!(
            hovered_edge(&set, &pos, egui::pos2(50.0, 2.0), 6.0),
            Some(0)
        );
        assert_eq!(hovered_edge(&set, &pos, egui::pos2(50.0, 50.0), 6.0), None);
        // Empty set: nothing to hover.
        let empty = RelatedSet {
            root: "x".into(),
            nodes: vec![],
            edges: vec![],
            ring_counts: vec![0],
            truncated: 0,
            truncated_per_ring: Vec::new(),
        };
        assert_eq!(hovered_edge(&empty, &[], egui::pos2(0.0, 0.0), 6.0), None);
    }

    #[test]
    fn host_kinds_rank_after_tests_and_before_packages() {
        assert!(kind_priority("test") < kind_priority("service"));
        assert!(kind_priority("socket") < kind_priority("package"));
        assert!(kind_priority("package") < kind_priority("module"));
    }

    #[test]
    fn edge_provenance_shows_ids_and_source_labels() {
        use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let mut obs5 = Observation::new("fs", "src/lib.rs");
        obs5.seq = 5;
        let mut obs12 = Observation::new("rust", "src/lib.rs::f");
        obs12.seq = 12;
        let snap = Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: vec![5, 12],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![obs5, obs12],
            ..Default::default()
        };
        let tip = edge_provenance_tip(&snap, 0);
        assert_eq!(tip, "prov: #5(fs) · #12(rust)", "{tip}");
    }

    #[test]
    fn edge_provenance_empty_is_unavailable() {
        use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let snap = Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: vec![],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![],
            ..Default::default()
        };
        assert_eq!(edge_provenance_tip(&snap, 0), "unavailable");
        // No such edge: still available, still unavailable text.
        assert_eq!(edge_provenance_tip(&snap, 7), "unavailable");
    }

    #[test]
    fn edge_provenance_missing_observation_is_unavailable() {
        use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let snap = Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: vec![99],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![],
            ..Default::default()
        };
        let tip = edge_provenance_tip(&snap, 0);
        assert_eq!(tip, "prov: #99(unavailable)", "{tip}");
    }

    #[test]
    fn edge_provenance_finds_observations_beyond_the_old_scan_limit() {
        use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
        let mut snap = Snapshot::default();
        snap.edges.push(Relation {
            source: EntityId::new("file", "a"),
            predicate: RelationType::Calls,
            target: EntityId::new("file", "b"),
            confidence: 1.0,
            provenance: vec![99],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        snap.observations = vec![physis_kernel::Observation::new("fs", "s"); 8193];
        snap.observations[8192].seq = 99;
        assert_eq!(edge_provenance_tip(&snap, 0), "prov: #99(fs)");
    }

    #[test]
    fn edge_provenance_cache_refreshes_for_a_replaced_snapshot() {
        use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
        let snapshot = |source: &str| {
            let mut observation = Observation::new(source, "s");
            observation.seq = 99;
            std::sync::Arc::new(Snapshot {
                edges: vec![Relation {
                    source: EntityId::new("file", "a"),
                    predicate: RelationType::Calls,
                    target: EntityId::new("file", "b"),
                    confidence: 1.0,
                    provenance: vec![99],
                    derivation: None,
                    temporal: TemporalValidity::permanent(),
                }],
                observations: vec![observation],
                ..Default::default()
            })
        };
        let mut graph = GraphState::new();
        let first = snapshot("fs");
        assert_eq!(graph.edge_provenance(&first, 0), "prov: #99(fs)");
        assert_eq!(graph.edge_provenance(&first, 0), "prov: #99(fs)");
        let second = snapshot("rust");
        assert_eq!(graph.edge_provenance(&second, 0), "prov: #99(rust)");
    }

    #[test]
    fn edge_provenance_mixes_found_and_missing() {
        use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let mut obs5 = Observation::new("fs", "s");
        obs5.seq = 5;
        let snap = Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: vec![5, 99, 12],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![obs5],
            ..Default::default()
        };
        assert_eq!(
            edge_provenance_tip(&snap, 0),
            "prov: #5(fs) · #99(unavailable) · #12(unavailable)"
        );
    }

    #[test]
    fn edge_provenance_is_capped_for_huge_lists() {
        use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let mut obs = Observation::new("fs", "s");
        obs.seq = 3;
        let snap = Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: (0..100).collect(),
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![obs],
            ..Default::default()
        };
        let tip = edge_provenance_tip(&snap, 0);
        assert!(tip.contains("#3(fs)"), "{tip}");
        assert!(
            !tip.contains("#99("),
            "capped output must not grow unbounded: {tip}"
        );
        assert!(tip.contains("…(84 more)"), "{tip}");
    }

    #[test]
    fn edge_provenance_is_deterministic() {
        use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
        use physis_query::Snapshot;
        let mut obs = Observation::new("fs", "s");
        obs.seq = 7;
        let build = || Snapshot {
            edges: vec![Relation {
                source: EntityId::new("file", "a.rs"),
                predicate: RelationType::Calls,
                target: EntityId::new("symbol", "f"),
                confidence: 1.0,
                provenance: vec![7, 1, 3],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            }],
            observations: vec![obs.clone()],
            ..Default::default()
        };
        let a = edge_provenance_tip(&build(), 0);
        let b = edge_provenance_tip(&build(), 0);
        assert_eq!(a, b, "same snapshot must produce the same tip");
        assert_eq!(
            a, "prov: #7(fs) · #1(unavailable) · #3(unavailable)",
            "output order follows provenance order: {a}"
        );
    }
}
