//! A typed ViewSpec: what to show, from which lens, and what the caller may do
//! with it — compiled from the canonical world, then validated against a
//! declared component registry.
//!
//! The contract is `gui2.md:274`: `World + Focus + Time + Lens + Intent +
//! Permissions -> ViewSpec -> Renderer`. This module owns the arrow — it
//! *composes* a spec from a snapshot and it *refuses* one whose components or
//! actions no registry entry backs. It never invents a fact, never re-derives
//! a relation, and never authorizes an operation.
//!
//! Four properties, because they are what a spec can lie about:
//! 1. Every field is a reference (an id, a role label, a component kind) or a
//!    count `ConceptLens` already computed. No derived value is stored here.
//! 2. A component the registry does not declare refuses the WHOLE spec. A spec
//!    that silently drops a pane is a lie about what the caller asked for.
//! 3. An action outside the declared set is refused, so a spec cannot offer
//!    `execute` because a renderer guessed it should.
//! 4. Validation is NOT authorization (`gui2.md:180`): hiding a button is never
//!    a security boundary. The engine authorizes every operation independently.
//!
//! This is a view over `Snapshot` + a `RetractionAnalysis` the caller supplies.
//! It has no store, no cache, and no state of its own.

use physis_kernel::EntityId;
use physis_query::tms::RetractionAnalysis;
use physis_query::Snapshot;
use serde::{Deserialize, Serialize};

use crate::lens::{focus_id, UseRole};

/// A component a renderer can draw. Deliberately a closed set: a renderer that
/// grew a component without a registry entry would be a renderer deciding what
/// the world means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    /// The focused object and its role-partitioned rows.
    DependencyGraph,
    /// Observations behind the shown rows, in seq order.
    ObservationTimeline,
    /// Exclusions with their reasons — the account of what was set aside.
    ExclusionList,
    /// A claim's fate under a retraction, with the premise seqs that held it.
    RetractionInspector,
}

impl ComponentKind {
    pub const ALL: [ComponentKind; 4] = [
        ComponentKind::DependencyGraph,
        ComponentKind::ObservationTimeline,
        ComponentKind::ExclusionList,
        ComponentKind::RetractionInspector,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ComponentKind::DependencyGraph => "dependency_graph",
            ComponentKind::ObservationTimeline => "observation_timeline",
            ComponentKind::ExclusionList => "exclusion_list",
            ComponentKind::RetractionInspector => "retraction_inspector",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        ComponentKind::ALL.into_iter().find(|c| c.label() == s)
    }

    /// The roles this component can actually read. A `RetractionInspector` over
    /// a `behaviour` lens would be a claim graded by the wrong use, so it is
    /// not declared rather than silently reinterpreted.
    pub fn roles(self) -> &'static [UseRole] {
        match self {
            ComponentKind::DependencyGraph => &[
                UseRole::Structure,
                UseRole::Dataflow,
                UseRole::History,
                UseRole::Evidence,
                UseRole::Behaviour,
            ],
            ComponentKind::ObservationTimeline => &[UseRole::History, UseRole::Evidence],
            ComponentKind::ExclusionList => UseRole::ALL.as_slice(),
            ComponentKind::RetractionInspector => &[UseRole::Evidence],
        }
    }
}

/// An operation a spec may offer. The set is closed and small on purpose: each
/// entry is a thing a surface already exposes, not a plan for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Inspect,
    Propose,
    Verify,
}

impl Action {
    pub const ALL: [Action; 3] = [Action::Inspect, Action::Propose, Action::Verify];

    pub fn label(self) -> &'static str {
        match self {
            Action::Inspect => "inspect",
            Action::Propose => "propose",
            Action::Verify => "verify",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Action::ALL.into_iter().find(|a| a.label() == s)
    }
}

/// The declared registry: one row per component kind, naming the roles it may
/// read and the actions it may offer. A table, not a heuristic, for the same
/// reason `UseRole::predicates` is a table (`lens.rs:63-66`) — a wrong entry is
/// a visible refusal, and a hidden rule is not.
pub struct ComponentRegistry;

impl ComponentRegistry {
    /// Roles `kind` is declared to read, or `None` when the kind is unknown.
    pub fn roles(kind: ComponentKind) -> &'static [UseRole] {
        kind.roles()
    }

    /// Actions a spec containing `kind` may offer. Every declared component can
    /// be inspected; only the ones with a write-shaped surface can propose, and
    /// only the ones with a checker behind them can verify.
    pub fn actions(kind: ComponentKind) -> &'static [Action] {
        match kind {
            ComponentKind::DependencyGraph => &[Action::Inspect, Action::Propose],
            ComponentKind::ObservationTimeline => &[Action::Inspect],
            ComponentKind::ExclusionList => &[Action::Inspect],
            ComponentKind::RetractionInspector => &[Action::Inspect, Action::Verify],
        }
    }

    pub fn declares(kind: ComponentKind) -> bool {
        ComponentKind::ALL.contains(&kind)
    }
}

/// Why a spec was refused. Typed and named so a caller fixes the spec instead
/// of guessing which pane vanished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum Refusal {
    /// A component kind no registry row backs.
    UnknownComponent { component: String },
    /// An action outside the union of the components' declared action sets.
    UnpermittedAction { action: String },
    /// A component asked to read a role it does not declare.
    RoleNotDeclared { component: String, role: String },
    /// No focus: a spec about nothing is not a view.
    NoFocus,
}

impl Refusal {
    pub fn label(&self) -> String {
        match self {
            Refusal::UnknownComponent { component } => {
                format!("unknown component `{component}`: no registry row backs it")
            }
            Refusal::UnpermittedAction { action } => {
                format!("unpermitted action `{action}`: no declared component offers it")
            }
            Refusal::RoleNotDeclared { component, role } => {
                format!("component `{component}` cannot read role `{role}`")
            }
            Refusal::NoFocus => "no focus: a spec about nothing is not a view".to_string(),
        }
    }
}

/// One claim's fate, carrying the premise seqs — the evidence chain the lens
/// exists to show. A row here is a *reference* to a classification the TMS
/// produced; nothing is graded here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimRow {
    /// `lost`, `weakened`, or `survived_as_asserted`.
    pub fate: String,
    pub source: String,
    pub predicate: String,
    pub target: String,
    /// Every premise seq the claim cited. The retraction walk fails its gate if
    /// this is empty: a claim shown LOST without its premise is unfalsifiable.
    pub justification: Vec<u64>,
}

/// The typed view. Field order is the contract order of `gui2.md:274`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewSpec {
    pub focus: String,
    pub role: String,
    pub layout: String,
    pub components: Vec<String>,
    pub actions: Vec<String>,
    /// `shown + excluded == incident`, carried from the lens so a renderer
    /// cannot present a filtered view as a complete one.
    pub shown: usize,
    pub excluded: usize,
    pub incident: usize,
    /// True when the focus id collapses more than one definition.
    pub ambiguous_focus: bool,
    /// Claims under the retraction, ordered as the TMS reported them.
    pub claims: Vec<ClaimRow>,
}

impl ViewSpec {
    /// Compose and validate in one step: the caller cannot hold an unvalidated
    /// spec, because the only constructor validates.
    pub fn compile(
        snap: &Snapshot,
        analysis: &RetractionAnalysis,
        focus: &str,
        role: UseRole,
        components: &[ComponentKind],
        actions: &[Action],
    ) -> Result<Self, Vec<Refusal>> {
        let spec = ViewSpec {
            focus: focus.to_string(),
            role: role.label().to_string(),
            layout: "investigation".to_string(),
            components: components.iter().map(|c| c.label().to_string()).collect(),
            actions: actions.iter().map(|a| a.label().to_string()).collect(),
            shown: 0,
            excluded: 0,
            incident: 0,
            ambiguous_focus: false,
            claims: Vec::new(),
        };
        // Validate before reading the world: a refused spec must not depend on
        // a snapshot being present or absent.
        spec.validate()?;
        Ok(spec.fill_from(snap, analysis, focus, role))
    }

    fn fill_from(
        mut self,
        snap: &Snapshot,
        analysis: &RetractionAnalysis,
        focus: &str,
        role: UseRole,
    ) -> Self {
        let lens = focus_id(snap, focus, role, 0);
        self.shown = lens.counts.shown;
        self.excluded = lens.counts.excluded;
        self.incident = lens.counts.incident;
        self.ambiguous_focus = lens.ambiguous_center;
        // Only read the retraction analysis when a component asked for it.
        if self
            .components
            .iter()
            .any(|c| c == ComponentKind::RetractionInspector.label())
        {
            self.claims = claim_rows(analysis, focus);
        }
        self
    }

    /// Refuse an unknown component, an unpermitted action, or a role the
    /// components cannot read — reading the spec's OWN fields, never a parallel
    /// list, so a caller cannot validate a spec against components or actions it
    /// does not carry. Collects EVERY refusal rather than the first, so a caller
    /// fixing a spec sees all of it.
    pub fn validate(&self) -> Result<(), Vec<Refusal>> {
        let mut refusals = Vec::new();
        if self.focus.trim().is_empty() {
            refusals.push(Refusal::NoFocus);
        }
        let role = UseRole::parse(&self.role);
        if role.is_none() {
            refusals.push(Refusal::RoleNotDeclared {
                component: self.components.join(", "),
                role: self.role.clone(),
            });
        }
        let mut permitted: Vec<Action> = Vec::new();
        for name in &self.components {
            let kind = match ComponentKind::parse(name) {
                Some(kind) => kind,
                None => {
                    refusals.push(Refusal::UnknownComponent {
                        component: name.trim().to_string(),
                    });
                    continue;
                }
            };
            if let Some(role) = role {
                if !ComponentRegistry::roles(kind).contains(&role) {
                    refusals.push(Refusal::RoleNotDeclared {
                        component: kind.label().to_string(),
                        role: role.label().to_string(),
                    });
                }
            }
            for a in ComponentRegistry::actions(kind) {
                if !permitted.contains(a) {
                    permitted.push(*a);
                }
            }
        }
        for name in &self.actions {
            match Action::parse(name) {
                Some(action) if permitted.contains(&action) => {}
                Some(action) => refusals.push(Refusal::UnpermittedAction {
                    action: action.label().to_string(),
                }),
                // A name no action parses to is as unpermitted as one that
                // parses but no declared component offers.
                None => refusals.push(Refusal::UnpermittedAction {
                    action: name.trim().to_string(),
                }),
            }
        }
        if refusals.is_empty() {
            Ok(())
        } else {
            Err(refusals)
        }
    }

    /// The human/CLI walkthrough: the spec header, then every claim with the
    /// premise seqs that held it. A claim line never omits its justification.
    pub fn render(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "focus={} · lens={} · layout={} · {} shown / {} excluded / {} incident · ambiguous={}",
            self.focus,
            self.role,
            self.layout,
            self.shown,
            self.excluded,
            self.incident,
            self.ambiguous_focus
        )];
        if !self.components.is_empty() {
            lines.push(format!("components: {}", self.components.join(", ")));
        }
        if !self.actions.is_empty() {
            lines.push(format!("actions: {}", self.actions.join(", ")));
        }
        for claim in &self.claims {
            let premises = claim
                .justification
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!(
                "{} {} -[{}]-> {} justified by [{}]",
                claim.fate.to_uppercase(),
                claim.source,
                claim.predicate,
                claim.target,
                premises
            ));
        }
        lines
    }
}

/// Flat rows from the TMS classification, in the report's own order. Reads the
/// report it is handed; it never re-evaluates a retraction, which would be a
/// second semantic path.
fn claim_rows(analysis: &RetractionAnalysis, focus: &str) -> Vec<ClaimRow> {
    let mentions_focus =
        |row_id: &str| focus.trim().is_empty() || row_id == focus || row_id.contains(focus.trim());
    let mut rows = Vec::new();
    for lost in &analysis.lost {
        if mentions_focus(&lost.source) || mentions_focus(&lost.target) {
            rows.push(ClaimRow {
                fate: "lost".to_string(),
                source: lost.source.clone(),
                predicate: lost.predicate.clone(),
                target: lost.target.clone(),
                justification: lost.justification.clone(),
            });
        }
    }
    for weak in &analysis.weakened {
        if mentions_focus(&weak.source) || mentions_focus(&weak.target) {
            rows.push(ClaimRow {
                fate: "weakened".to_string(),
                source: weak.source.clone(),
                predicate: weak.predicate.clone(),
                target: weak.target.clone(),
                justification: weak.justification_before.clone(),
            });
        }
    }
    for survived in &analysis.survived_as_asserted {
        if mentions_focus(&survived.source) || mentions_focus(&survived.target) {
            rows.push(ClaimRow {
                fate: "survived_as_asserted".to_string(),
                source: survived.source.clone(),
                predicate: survived.predicate.clone(),
                target: survived.target.clone(),
                justification: survived.justification_before.clone(),
            });
        }
    }
    rows
}

/// Compile a spec by component name, for surfaces that receive labels. An
/// unparseable name becomes an `UnknownComponent` refusal naming it, so the
/// caller sees what it typed rather than a dropped pane.
pub fn compile_named(
    snap: &Snapshot,
    analysis: &RetractionAnalysis,
    focus: &str,
    role: UseRole,
    components: &[&str],
    actions: &[&str],
) -> Result<ViewSpec, Vec<Refusal>> {
    compile_named_with_layout(
        snap,
        analysis,
        focus,
        role,
        components,
        actions,
        "investigation",
    )
}

/// W4: the compiled spec can carry an edited layout instead of the fixed
/// default, so a persisted edit is visible when the spec is recompiled from
/// the world. Validation still reads the spec's own fields.
pub fn compile_named_with_layout(
    snap: &Snapshot,
    analysis: &RetractionAnalysis,
    focus: &str,
    role: UseRole,
    components: &[&str],
    actions: &[&str],
    layout: &str,
) -> Result<ViewSpec, Vec<Refusal>> {
    // The labels go into the spec verbatim; `validate()` parses them against the
    // registry, so an unknown name refuses the whole spec instead of being
    // dropped before validation could see it.
    let layout = if layout.trim().is_empty() {
        "investigation"
    } else {
        layout.trim()
    };
    let mut spec = ViewSpec {
        focus: focus.to_string(),
        role: role.label().to_string(),
        layout: layout.to_string(),
        components: components.iter().map(|c| c.trim().to_string()).collect(),
        actions: actions.iter().map(|a| a.trim().to_string()).collect(),
        shown: 0,
        excluded: 0,
        incident: 0,
        ambiguous_focus: false,
        claims: Vec::new(),
    };
    spec.validate()?;
    spec = spec.fill_from(snap, analysis, focus, role);
    Ok(spec)
}

/// The evidence entity ids a claim row points at, for a renderer that needs to
/// link them. Kept out of `ViewSpec` so the spec stays a set of references and
/// counts, with no second copy of the world.
pub fn row_endpoints(row: &ClaimRow) -> (EntityId, EntityId) {
    (EntityId(row.source.clone()), EntityId(row.target.clone()))
}

// ——————————————————————————————————————
// WorkspaceSpec (chat-25): how validated views are arranged.
// ViewSpec says what one view shows and may do; WorkspaceSpec says
// how several validated views compose into one workspace. Layout is
// presentation state, never truth, and validation here is not
// authorization — the engine still authorizes every operation.
// ——————————————————————————————————————

/// Split direction for a [`PaneNode::Split`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneDirection {
    Horizontal,
    Vertical,
}

impl PaneDirection {
    pub fn label(self) -> &'static str {
        match self {
            PaneDirection::Horizontal => "horizontal",
            PaneDirection::Vertical => "vertical",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "horizontal" => Some(PaneDirection::Horizontal),
            "vertical" => Some(PaneDirection::Vertical),
            _ => None,
        }
    }
}

/// How a pane binds to the shared interaction context (chat-29 §3):
/// follow the live selection, stay pinned to a fixed reference, run
/// its own query, or compare two scopes. The behaviour is part of the
/// pane's identity — switching it never changes the world.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneBehaviour {
    #[default]
    Follow,
    Pinned,
    Independent,
    Compare,
}

impl PaneBehaviour {
    pub fn label(self) -> &'static str {
        match self {
            PaneBehaviour::Follow => "follow",
            PaneBehaviour::Pinned => "pinned",
            PaneBehaviour::Independent => "independent",
            PaneBehaviour::Compare => "compare",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "follow" => Some(PaneBehaviour::Follow),
            "pinned" => Some(PaneBehaviour::Pinned),
            "independent" => Some(PaneBehaviour::Independent),
            "compare" => Some(PaneBehaviour::Compare),
            _ => None,
        }
    }
}

/// One pane: a registered view bound to a selection expression
/// (`focus`, `focus.location`, `current_selection`, …). The binding is
/// resolved by the surface at render time; here it is data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneBinding {
    pub view: String,
    pub binding: String,
    /// How this pane follows the shared context. Defaults to `Follow`
    /// — the common case — so existing specs read unchanged.
    #[serde(default)]
    pub behaviour: PaneBehaviour,
}

/// The pane tree: leaves are panes, internal nodes split their area
/// by `ratio_permille` (1..=999) along a direction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum PaneNode {
    Pane(PaneBinding),
    Split {
        direction: PaneDirection,
        ratio_permille: u32,
        children: Vec<PaneNode>,
    },
}

/// A versioned workspace arrangement over validated views. `validate`
/// checks the arrangement against the caller's known-view registry —
/// a spec naming a view nobody registered refuses whole, never drops
/// the pane silently (the same law as [`ViewSpec`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSpec {
    pub id: String,
    pub title: String,
    pub focus_source: String,
    pub root: PaneNode,
    pub dock: Vec<PaneBinding>,
}

/// Why a workspace spec was refused. Typed so a composer (human or
/// model) fixes the spec instead of guessing which pane vanished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum WorkspaceRefusal {
    EmptyWorkspaceId,
    EmptyFocusSource,
    UnknownPaneView { view: String },
    EmptyBinding { view: String },
    UnknownBinding { view: String, binding: String },
    InvalidSplitRatio { permille: u32 },
    EmptySplit,
}

/// The subscription vocabulary (mirrors the physis-tui `workspace.py`
/// contract slice): what shared context a pane binding may name. `focus`
/// renders the focused object; `focus.<facet>` renders one facet of it;
/// `selection` renders the whole selection; `world` renders world-level
/// state unattached to a selection. Anything else is a refusal, never a
/// silently-wrong render — the same law as the view registry.
pub const BINDING_VOCABULARY_PREFIX: &str = "focus.";
pub const BINDING_VOCABULARY: [&str; 3] = ["focus", "selection", "world"];

/// True when the binding expression is inside the vocabulary. A bare
/// `focus.` names no facet and binds to nothing.
pub fn binding_is_known(binding: &str) -> bool {
    let b = binding.trim();
    if BINDING_VOCABULARY.contains(&b) {
        return true;
    }
    match b.strip_prefix(BINDING_VOCABULARY_PREFIX) {
        Some(facet) => !facet.trim().is_empty(),
        None => false,
    }
}

/// The view names a native-GUI workspace may mount. These are renderer
/// names, not world facts: each one is a pane the GUI already knows how to
/// draw (`apps/physis-gui` maps every name here to a tab and a test keeps
/// the two lists equal). `lens` is deliberately absent — a pane that mounts
/// the lens view would recurse into the surface that is drawing the tree.
/// A workspace naming anything else is refused whole, never drawn with a
/// blank pane.
pub const NATIVE_GUI_VIEWS: [&str; 30] = [
    "world",
    "objects",
    "theatre",
    "domains",
    "overview",
    "search",
    "context",
    "diff",
    "proposals",
    "tasks",
    "history",
    "architecture",
    "invariants",
    "checks",
    "memory",
    "relations",
    "live",
    "ontologies",
    "tools",
    "modules",
    "notebook",
    "scale",
    "editor",
    "architect",
    "cognition",
    "field",
    "paper",
    "traces",
    "fleet",
    "filemanager",
];

/// True when the name is a pane the native GUI can mount. Validation uses
/// this; the GUI's tab map must answer for every name it accepts.
pub fn is_native_gui_view(view: &str) -> bool {
    NATIVE_GUI_VIEWS.contains(&view.trim())
}

impl WorkspaceRefusal {
    pub fn label(&self) -> String {
        match self {
            WorkspaceRefusal::EmptyWorkspaceId => {
                "empty workspace id: a workspace must be addressable".to_string()
            }
            WorkspaceRefusal::EmptyFocusSource => {
                "empty focus source: panes bind to nothing".to_string()
            }
            WorkspaceRefusal::UnknownPaneView { view } => {
                format!("unknown pane view `{view}`: no registry row backs it")
            }
            WorkspaceRefusal::EmptyBinding { view } => {
                format!("pane `{view}` has an empty binding")
            }
            WorkspaceRefusal::UnknownBinding { view, binding } => format!(
                "pane `{view}` binds to `{binding}`: outside the subscription \
                 vocabulary (focus, selection, world or focus.<facet>)"
            ),
            WorkspaceRefusal::InvalidSplitRatio { permille } => {
                format!("split ratio {permille} permille is outside 1..=999")
            }
            WorkspaceRefusal::EmptySplit => "split with fewer than two children".to_string(),
        }
    }
}

impl WorkspaceSpec {
    /// Validate the arrangement against the known-view registry,
    /// collecting EVERY refusal so a composer fixing a spec sees all
    /// of it at once.
    pub fn validate(&self, known_views: &[&str]) -> Result<(), Vec<WorkspaceRefusal>> {
        let mut refusals = Vec::new();
        if self.id.trim().is_empty() {
            refusals.push(WorkspaceRefusal::EmptyWorkspaceId);
        }
        if self.focus_source.trim().is_empty() {
            refusals.push(WorkspaceRefusal::EmptyFocusSource);
        }
        fn walk(
            node: &PaneNode,
            known_views: &[&str],
            refusals: &mut Vec<WorkspaceRefusal>,
            views: &mut Vec<String>,
        ) {
            match node {
                PaneNode::Pane(pane) => {
                    check_pane(pane, known_views, refusals, views);
                }
                PaneNode::Split {
                    ratio_permille,
                    children,
                    ..
                } => {
                    if *ratio_permille == 0 || *ratio_permille >= 1000 {
                        refusals.push(WorkspaceRefusal::InvalidSplitRatio {
                            permille: *ratio_permille,
                        });
                    }
                    if children.len() < 2 {
                        refusals.push(WorkspaceRefusal::EmptySplit);
                    }
                    for child in children {
                        walk(child, known_views, refusals, views);
                    }
                }
            }
        }
        fn check_pane(
            pane: &PaneBinding,
            known_views: &[&str],
            refusals: &mut Vec<WorkspaceRefusal>,
            views: &mut Vec<String>,
        ) {
            if !known_views.contains(&pane.view.as_str()) {
                refusals.push(WorkspaceRefusal::UnknownPaneView {
                    view: pane.view.clone(),
                });
            }
            if pane.binding.trim().is_empty() {
                refusals.push(WorkspaceRefusal::EmptyBinding {
                    view: pane.view.clone(),
                });
            } else if !binding_is_known(&pane.binding) {
                refusals.push(WorkspaceRefusal::UnknownBinding {
                    view: pane.view.clone(),
                    binding: pane.binding.clone(),
                });
            }
            views.push(pane.view.clone());
        }
        let mut views = Vec::new();
        walk(&self.root, known_views, &mut refusals, &mut views);
        for pane in &self.dock {
            check_pane(pane, known_views, &mut refusals, &mut views);
        }
        if refusals.is_empty() {
            Ok(())
        } else {
            Err(refusals)
        }
    }

    /// Read a workspace document (the JSON a workbench editor saves). A
    /// parse failure is named with the offending byte offset, never a
    /// half-built spec: the caller gets one spec or one error.
    pub fn parse(json: &str) -> Result<Self, String> {
        serde_json::from_str(json)
            .map_err(|e| format!("workspace document is not a valid WorkspaceSpec: {e}"))
    }

    /// The canonical JSON for this spec — what gets stored as the world
    /// object, so a saved document is byte-comparable to its source.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Total panes (tree leaves plus dock) — a count a renderer can
    /// report without walking the tree again.
    pub fn pane_count(&self) -> usize {
        fn leaves(node: &PaneNode) -> usize {
            match node {
                PaneNode::Pane(_) => 1,
                PaneNode::Split { children, .. } => children.iter().map(leaves).sum(),
            }
        }
        leaves(&self.root) + self.dock.len()
    }

    /// Pane views in tree order, dock last — the order a renderer
    /// mounts them.
    pub fn pane_views(&self) -> Vec<String> {
        fn collect(node: &PaneNode, out: &mut Vec<String>) {
            match node {
                PaneNode::Pane(pane) => out.push(pane.view.clone()),
                PaneNode::Split { children, .. } => {
                    for child in children {
                        collect(child, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        collect(&self.root, &mut out);
        out.extend(self.dock.iter().map(|p| p.view.clone()));
        out
    }
}

/// The live side of a workspace: spec id plus the selection, focused
/// pane and world revision a surface restores on reopen. Saved
/// presentation state — restoring it never invents navigation events
/// or world facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceInstance {
    pub spec_id: String,
    pub selection: Vec<String>,
    pub focused_pane: Option<String>,
    pub world_revision: Option<String>,
}

impl WorkspaceInstance {
    pub fn restore(
        spec: &WorkspaceSpec,
        selection: Vec<String>,
        focused_pane: Option<String>,
        world_revision: Option<String>,
    ) -> Self {
        WorkspaceInstance {
            spec_id: spec.id.clone(),
            selection,
            focused_pane,
            world_revision,
        }
    }

    /// Derive the focus id from the selection, per the spec's
    /// `focus_source`. The contract (mirrors the physis-tui slice): focus
    /// is the FIRST selection element when focus_source is
    /// `current_selection` (the only source defined so far). An empty
    /// selection has no focus and an unknown source names itself — the
    /// honest answer, never a fabricated id and never a silent
    /// wrong pane.
    pub fn resolve_focus(&self, spec: &WorkspaceSpec) -> FocusResolution {
        if spec.focus_source != "current_selection" {
            return FocusResolution::UnknownFocusSource {
                source: spec.focus_source.clone(),
            };
        }
        match self.selection.first() {
            Some(id) => FocusResolution::Focus { id: id.clone() },
            None => FocusResolution::NoSelection,
        }
    }
}

/// Why `resolve_focus` did not return an id. Typed so the surface can
/// render the reason instead of inventing an object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "focus_resolution", rename_all = "snake_case")]
pub enum FocusResolution {
    /// Struct variants, not newtypes: an internally tagged enum cannot carry
    /// a newtype around a string, so `Focus("id")` would fail to serialize.
    Focus {
        id: String,
    },
    NoSelection,
    UnknownFocusSource {
        source: String,
    },
}

impl FocusResolution {
    pub fn label(&self) -> String {
        match self {
            FocusResolution::Focus { id } => id.clone(),
            FocusResolution::NoSelection => {
                "UNVERIFIABLE (no selection: focus binds to nothing)".to_string()
            }
            FocusResolution::UnknownFocusSource { source } => {
                format!("UNVERIFIABLE (unknown focus_source {:?})", source)
            }
        }
    }
}

/// The shared interaction context (chat-29 §3, the W1 contract): one
/// world cut, one focus, one selection set, one navigation history —
/// shared by every pane and surface so a mode switch changes the
/// view, never secretly what is being looked at. Focus and selection
/// are distinct: focus is the one object under attention, selection
/// may hold many. This type is presentation state, not truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InteractionContext {
    pub world: String,
    pub revision: String,
    pub selection: Vec<String>,
    pub focus: Option<String>,
    pub time_cursor: Option<String>,
    pub navigation: Vec<String>,
}

impl InteractionContext {
    pub fn new(world: &str, revision: &str, selection: Vec<String>, focus: Option<String>) -> Self {
        InteractionContext {
            world: world.to_string(),
            revision: revision.to_string(),
            selection,
            focus,
            time_cursor: None,
            navigation: Vec::new(),
        }
    }

    /// Move focus to `id`, recording the previous focus in navigation
    /// history. Focus never silently replaces an existing selection;
    /// with an empty selection, the focused object becomes it.
    pub fn focus_object(&mut self, id: &str) {
        if self.focus.as_deref() != Some(id) {
            if let Some(previous) = self.focus.take() {
                self.navigation.push(previous);
            }
            self.focus = Some(id.to_string());
        }
        if self.selection.is_empty() {
            self.selection.push(id.to_string());
        }
    }

    /// Replace the whole selection (a plain click). A focus outside
    /// the new selection is dropped, not silently kept.
    pub fn select(&mut self, ids: Vec<String>) {
        self.selection = ids;
        if let Some(focus) = &self.focus {
            if !self.selection.contains(focus) {
                self.focus = None;
            }
        }
    }

    /// Toggle one id in the selection. Removing the focused object
    /// promotes the first remaining selected id to focus.
    pub fn toggle_selected(&mut self, id: &str) {
        if let Some(pos) = self.selection.iter().position(|s| s == id) {
            self.selection.remove(pos);
            if self.focus.as_deref() == Some(id) {
                self.focus = self.selection.first().cloned();
            }
        } else {
            self.selection.push(id.to_string());
        }
    }
}

/// The six navigation dimensions (chat-29 §4): ways to move through
/// one canonical world. Switching dimension changes the available
/// operations and projections, never the world cut underneath.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationDimension {
    Spatial,
    Relational,
    Structural,
    Temporal,
    Causal,
    Mechanistic,
}

impl NavigationDimension {
    pub fn label(self) -> &'static str {
        match self {
            NavigationDimension::Spatial => "spatial",
            NavigationDimension::Relational => "relational",
            NavigationDimension::Structural => "structural",
            NavigationDimension::Temporal => "temporal",
            NavigationDimension::Causal => "causal",
            NavigationDimension::Mechanistic => "mechanistic",
        }
    }
}

/// Renderer capability levels (chat-29 §1): probed at startup, then
/// the best available renderer serves the same workspace. Braille
/// *graphics* (level 1) are not Braille *accessibility* — a semantic
/// output layer is a separate concern this enum does not claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RendererLevel {
    Text,
    Braille,
    InlineGraphics,
    NativeGui,
}

impl RendererLevel {
    pub fn level(self) -> u8 {
        match self {
            RendererLevel::Text => 0,
            RendererLevel::Braille => 1,
            RendererLevel::InlineGraphics => 2,
            RendererLevel::NativeGui => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RendererLevel::Text => "text",
            RendererLevel::Braille => "braille",
            RendererLevel::InlineGraphics => "inline_graphics",
            RendererLevel::NativeGui => "native_gui",
        }
    }

    /// Map a probed capability name to its level; unknown or absent
    /// caps degrade to text, which works almost everywhere.
    pub fn for_capability(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "braille" | "half-block" | "half_block" | "sextant" => RendererLevel::Braille,
            "kitty" | "iterm2" | "inline-graphics" | "inline_graphics" => {
                RendererLevel::InlineGraphics
            }
            "gui" | "native" | "native_gui" => RendererLevel::NativeGui,
            _ => RendererLevel::Text,
        }
    }
}

#[cfg(test)]
mod workspace_spec_tests {
    use super::*;

    fn pane(view: &str, binding: &str) -> PaneNode {
        PaneNode::Pane(PaneBinding {
            view: view.into(),
            binding: binding.into(),
            behaviour: PaneBehaviour::Follow,
        })
    }

    fn known() -> [&'static str; 5] {
        [
            "geography",
            "machine.inspector",
            "machine.dependencies",
            "evidence.timeline",
            "operations.available",
        ]
    }

    fn machine_workspace() -> WorkspaceSpec {
        WorkspaceSpec {
            id: "machine-investigation".into(),
            title: "Machine investigation".into(),
            focus_source: "current_selection".into(),
            root: PaneNode::Split {
                direction: PaneDirection::Horizontal,
                ratio_permille: 580,
                children: vec![
                    pane("geography", "focus.location"),
                    PaneNode::Split {
                        direction: PaneDirection::Vertical,
                        ratio_permille: 500,
                        children: vec![
                            pane("machine.inspector", "focus"),
                            pane("machine.dependencies", "focus"),
                        ],
                    },
                ],
            },
            dock: vec![
                PaneBinding {
                    view: "evidence.timeline".into(),
                    binding: "focus".into(),
                    behaviour: PaneBehaviour::Follow,
                },
                PaneBinding {
                    view: "operations.available".into(),
                    binding: "focus".into(),
                    behaviour: PaneBehaviour::Follow,
                },
            ],
        }
    }

    #[test]
    fn machine_workspace_validates_and_lists_panes_in_order() {
        let spec = machine_workspace();
        assert!(spec.validate(&known()).is_ok());
        assert_eq!(
            spec.pane_views(),
            vec![
                "geography",
                "machine.inspector",
                "machine.dependencies",
                "evidence.timeline",
                "operations.available"
            ]
        );
        let instance = WorkspaceInstance::restore(
            &spec,
            vec!["machine:omo".into()],
            Some("machine.inspector".into()),
            Some("rev-42".into()),
        );
        assert_eq!(instance.spec_id, "machine-investigation");
        assert_eq!(instance.selection, vec!["machine:omo"]);
    }

    #[test]
    fn workspace_refusals_name_every_offender() {
        let mut spec = machine_workspace();
        spec.id = "  ".into();
        if let PaneNode::Split { children, .. } = &mut spec.root {
            children[0] = pane("mindmeld", "focus");
        }
        let refusals = spec.validate(&known()).expect_err("must refuse");
        assert!(refusals.contains(&WorkspaceRefusal::EmptyWorkspaceId));
        assert!(refusals.contains(&WorkspaceRefusal::UnknownPaneView {
            view: "mindmeld".into()
        }));

        let mut thin = machine_workspace();
        thin.root = PaneNode::Split {
            direction: PaneDirection::Vertical,
            ratio_permille: 0,
            children: vec![pane("geography", "focus")],
        };
        let refusals = thin.validate(&known()).expect_err("must refuse");
        assert!(refusals.contains(&WorkspaceRefusal::InvalidSplitRatio { permille: 0 }));
        assert!(refusals.contains(&WorkspaceRefusal::EmptySplit));
    }

    #[test]
    fn interaction_context_keeps_focus_and_selection_distinct() {
        let mut ctx = InteractionContext::new(
            "physis-next",
            "rev-42",
            vec!["institution:verona-a".into(), "institution:verona-b".into()],
            Some("institution:verona-a".into()),
        );
        // Focusing a sixth object neither drops the five-selection nor
        // loses where attention came from.
        ctx.focus_object("machine:pansa");
        assert_eq!(ctx.focus.as_deref(), Some("machine:pansa"));
        assert_eq!(ctx.selection.len(), 2);
        assert_eq!(ctx.navigation, vec!["institution:verona-a"]);
        // Toggling the focused object out promotes the first remaining
        // selected id (toggle in first, then back out).
        ctx.toggle_selected("machine:pansa");
        ctx.toggle_selected("machine:pansa");
        assert_eq!(ctx.focus.as_deref(), Some("institution:verona-a"));
        // Replacing the selection drops a focus outside it.
        ctx.select(vec!["machine:omo".into()]);
        assert_eq!(ctx.focus, None);
        // Empty selection: focus becomes the selection.
        let mut fresh = InteractionContext::new("w", "r", vec![], None);
        fresh.focus_object("machine:pansa");
        assert_eq!(fresh.selection, vec!["machine:pansa"]);

        assert_eq!(NavigationDimension::Mechanistic.label(), "mechanistic");
        assert_eq!(
            RendererLevel::for_capability("kitty"),
            RendererLevel::InlineGraphics
        );
        assert_eq!(
            RendererLevel::for_capability("unknown"),
            RendererLevel::Text
        );
        assert!(RendererLevel::Braille > RendererLevel::Text);
        assert_eq!(PaneBehaviour::parse("pinned"), Some(PaneBehaviour::Pinned));
    }

    // --- the workspace-contract slice: vocabulary, behaviour, focus ---

    #[test]
    fn canonical_bindings_all_sit_inside_the_vocabulary() {
        let spec = machine_workspace();
        // the canonical spec must keep validating after the vocabulary landed
        assert!(spec.validate(&known()).is_ok());
    }

    #[test]
    fn unknown_binding_is_a_named_refusal_not_a_silent_render() {
        let spec = machine_workspace();
        let broken = WorkspaceSpec {
            id: spec.id.clone(),
            title: spec.title.clone(),
            focus_source: spec.focus_source.clone(),
            root: pane("geography", "focsu"),
            dock: vec![],
        };
        let err = broken.validate(&known()).expect_err("must refuse");
        assert_eq!(err.len(), 1, "{err:?}");
        assert!(
            err[0].label().contains("binds to `focsu`"),
            "{}",
            err[0].label()
        );
        assert!(err[0].label().contains("subscription vocabulary"));
    }

    #[test]
    fn focus_dot_alone_binds_to_nothing() {
        assert!(!binding_is_known("focus."));
        assert!(binding_is_known("focus.location"));
        assert!(binding_is_known("focus"));
        assert!(binding_is_known("selection"));
        assert!(binding_is_known("world"));
        assert!(!binding_is_known(""));
        assert!(!binding_is_known(" vibes "));
    }

    #[test]
    fn focus_is_the_first_selection_element_and_refuses_honestly() {
        let spec = machine_workspace();
        let inst = WorkspaceInstance::restore(
            &spec,
            vec!["machine:air".into(), "machine:omo".into()],
            None,
            None,
        );
        assert_eq!(
            inst.resolve_focus(&spec),
            FocusResolution::Focus {
                id: "machine:air".into()
            }
        );
        // empty selection: no focus, and the reason is typed
        let empty = WorkspaceInstance::restore(&spec, vec![], None, None);
        assert_eq!(empty.resolve_focus(&spec), FocusResolution::NoSelection);
        assert!(empty.resolve_focus(&spec).label().contains("UNVERIFIABLE"));
        // unknown focus source names itself
        let odd = WorkspaceSpec {
            id: spec.id.clone(),
            title: spec.title.clone(),
            focus_source: "vibes".into(),
            root: spec.root.clone(),
            dock: spec.dock.clone(),
        };
        let inst2 = WorkspaceInstance::restore(&odd, vec!["machine:air".into()], None, None);
        assert_eq!(
            inst2.resolve_focus(&odd),
            FocusResolution::UnknownFocusSource {
                source: "vibes".into()
            }
        );
        assert!(inst2.resolve_focus(&odd).label().contains("vibes"));
    }

    /// A focus resolution crosses the wire (MCP, saved workspaces), so it must
    /// serialize with its id: the internally tagged newtype form used to fail
    /// here, and no test reached it until the workspace document did.
    #[test]
    fn focus_resolution_serializes_with_its_id() {
        let focus = serde_json::to_value(FocusResolution::Focus {
            id: "machine:air".into(),
        })
        .expect("a resolved focus must serialize");
        assert_eq!(
            focus,
            serde_json::json!({"focus_resolution":"focus","id":"machine:air"})
        );
        let none = serde_json::to_value(FocusResolution::NoSelection).expect("serializes");
        assert_eq!(none, serde_json::json!({"focus_resolution":"no_selection"}));
        let odd = serde_json::to_value(FocusResolution::UnknownFocusSource {
            source: "vibes".into(),
        })
        .expect("serializes");
        assert_eq!(
            odd,
            serde_json::json!({"focus_resolution":"unknown_focus_source","source":"vibes"})
        );
    }

    #[test]
    fn a_workspace_document_round_trips_through_its_own_json() {
        let spec = machine_workspace();
        let again = WorkspaceSpec::parse(&spec.to_json()).expect("its own JSON must parse");
        assert_eq!(again, spec, "a saved document reloads byte-identical");
        assert_eq!(again.pane_count(), 5);
    }

    #[test]
    fn a_document_naming_a_view_the_gui_cannot_mount_refuses_whole() {
        let json = r#"{"id":"w","title":"t","focus_source":"current_selection",
            "root":{"node":"pane","view":"bogus","binding":"focus"},"dock":[]}"#;
        let spec = WorkspaceSpec::parse(json).expect("the shape parses");
        let err = spec
            .validate(&NATIVE_GUI_VIEWS)
            .expect_err("an unknown view must refuse");
        assert_eq!(
            err,
            vec![WorkspaceRefusal::UnknownPaneView {
                view: "bogus".into()
            }]
        );
    }

    #[test]
    fn a_native_gui_document_validates_and_malformed_json_is_named() {
        let json = r#"{"id":"evidence","title":"Evidence",
            "focus_source":"current_selection",
            "root":{"node":"split","direction":"horizontal","ratio_permille":600,
                "children":[
                    {"node":"pane","view":"objects","binding":"selection"},
                    {"node":"pane","view":"relations","binding":"focus"}
                ]},
            "dock":[{"node":"pane","view":"traces","binding":"world"}]}"#;
        // The dock is a list of bindings, not nodes — a node there must be said.
        assert!(WorkspaceSpec::parse(json).is_err());
        let dock_ok = json.replace(
            "{\"node\":\"pane\",\"view\":\"traces\",\"binding\":\"world\"}",
            "{\"view\":\"traces\",\"binding\":\"world\"}",
        );
        let spec = WorkspaceSpec::parse(&dock_ok).expect("a dock of bindings parses");
        assert!(spec.validate(&NATIVE_GUI_VIEWS).is_ok(), "{spec:?}");
        assert_eq!(spec.pane_views(), vec!["objects", "relations", "traces"]);
        let err = WorkspaceSpec::parse("{").expect_err("truncated JSON must be refused");
        assert!(err.contains("not a valid WorkspaceSpec"), "{err}");
    }
}
