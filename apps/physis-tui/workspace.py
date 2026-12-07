"""The workspace contract, mirrored from `crates/physis-projection`.

`WorkspaceSpec` says *how* validated views are arranged; `ViewSpec` says what
one view may show and do. This module is deliberately widget-free so the
layout can be tested without a terminal, and so the GUI/web surfaces can import
the same JSON shape later.

Layout is presentation state, never truth. Validation refuses a spec whole:
a pane naming an unregistered view is not silently dropped.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Union

# The views the machine-investigation workspace is allowed to mount. These are
# the same five names the Rust fixture registers; a view not in this list is a
# refusal, not an empty pane.
MACHINE_VIEWS = (
    "geography",
    "machine.inspector",
    "machine.dependencies",
    "evidence.timeline",
    "operations.available",
)


@dataclass(frozen=True)
class PaneBinding:
    view: str
    binding: str
    # How this pane follows the shared context. Defaults to "follow" — the
    # common case — so existing specs read unchanged. Mirrors Rust
    # PaneBehaviour (physis-projection viewspec.rs).
    behaviour: str = "follow"


# How a pane may follow the shared context. A behaviour outside this set is
# a refusal, not a silent default: a composer who typos "folow" must see it.
PANE_BEHAVIOURS = ("follow", "pinned", "independent", "compare")

# The subscription vocabulary. A pane binding says what shared context the
# pane renders against; anything outside this set is a refusal, never a
# silently-wrong render. `focus` renders the focused object; `focus.<facet>`
# renders one facet of it (e.g. focus.location); `selection` renders the
# whole selection; `world` renders world-level state unattached to a
# selection.
BINDING_VOCABULARY_PREFIX = "focus."
BINDING_VOCABULARY = ("focus", "selection", "world")


def binding_is_known(binding: str) -> bool:
    """True when the binding expression is inside the vocabulary."""
    b = binding.strip()
    if b in BINDING_VOCABULARY:
        return True
    if b.startswith(BINDING_VOCABULARY_PREFIX):
        facet = b[len(BINDING_VOCABULARY_PREFIX):]
        # a facet must be named: "focus." alone binds to nothing
        return bool(facet.strip())
    return False


@dataclass(frozen=True)
class Pane:
    """A leaf: one registered view bound to a selection expression."""

    view: str
    binding: str
    behaviour: str = "follow"


@dataclass(frozen=True)
class Split:
    """An internal node: two or more children split by `ratio_permille`."""

    direction: str
    ratio_permille: int
    children: tuple["Node", ...]


Node = Union[Pane, Split]


@dataclass(frozen=True)
class WorkspaceSpec:
    id: str
    title: str
    focus_source: str
    root: Node
    dock: tuple[PaneBinding, ...] = field(default_factory=tuple)

    # --- validation -------------------------------------------------------

    def validate(self, known_views: tuple[str, ...] = MACHINE_VIEWS) -> list[str]:
        """Return every refusal by label; empty means the spec is mountable."""
        refusals: list[str] = []
        if not self.id.strip():
            refusals.append("empty workspace id: a workspace must be addressable")
        if not self.focus_source.strip():
            refusals.append("empty focus source: panes bind to nothing")

        def walk(node: Node) -> None:
            if isinstance(node, Pane):
                check_pane(node)
                return
            if node.ratio_permille <= 0 or node.ratio_permille >= 1000:
                refusals.append(
                    f"split ratio {node.ratio_permille} permille is outside 1..=999"
                )
            if len(node.children) < 2:
                refusals.append("split with fewer than two children")
            for child in node.children:
                walk(child)

        def check_pane(pane: Pane | PaneBinding) -> None:
            if pane.view not in known_views:
                refusals.append(
                    f"unknown pane view `{pane.view}`: no registry row backs it"
                )
            if not pane.binding.strip():
                refusals.append(f"pane `{pane.view}` has an empty binding")
            elif not binding_is_known(pane.binding):
                refusals.append(
                    f"pane `{pane.view}` binds to `{pane.binding}`: "
                    "outside the subscription vocabulary "
                    f"({', '.join(BINDING_VOCABULARY)} or focus.<facet>)"
                )
            if pane.behaviour not in PANE_BEHAVIOURS:
                refusals.append(
                    f"pane `{pane.view}` behaviour `{pane.behaviour}`: "
                    f"not one of {', '.join(PANE_BEHAVIOURS)}"
                )

        walk(self.root)
        for pane in self.dock:
            check_pane(pane)
        return refusals

    def pane_views(self) -> list[str]:
        """Pane views in tree order, dock last — the order a renderer mounts."""
        out: list[str] = []

        def collect(node: Node) -> None:
            if isinstance(node, Pane):
                out.append(node.view)
                return
            for child in node.children:
                collect(child)

        collect(self.root)
        out.extend(p.view for p in self.dock)
        return out

    # --- JSON -------------------------------------------------------------

    def to_json(self) -> dict:
        return {
            "id": self.id,
            "title": self.title,
            "focus_source": self.focus_source,
            "root": _node_to_json(self.root),
            "dock": [
                {
                    "view": p.view,
                    "binding": p.binding,
                    "behaviour": p.behaviour,
                }
                for p in self.dock
            ],
        }

    @classmethod
    def from_json(cls, data: dict) -> "WorkspaceSpec":
        return cls(
            id=str(data.get("id", "")),
            title=str(data.get("title", "")),
            focus_source=str(data.get("focus_source", "")),
            root=_node_from_json(data.get("root") or {}),
            dock=tuple(
                PaneBinding(
                    view=str(p.get("view", "")),
                    binding=str(p.get("binding", "")),
                    behaviour=str(p.get("behaviour", "follow")),
                )
                for p in (data.get("dock") or [])
            ),
        )


@dataclass(frozen=True)
class WorkspaceInstance:
    """Saved presentation state: selection, focus, world revision."""

    spec_id: str
    selection: tuple[str, ...]
    focused_pane: str | None = None
    world_revision: str | None = None

    @classmethod
    def restore(
        cls,
        spec: WorkspaceSpec,
        selection: list[str],
        focused_pane: str | None = None,
        world_revision: str | None = None,
    ) -> "WorkspaceInstance":
        if focused_pane is not None and focused_pane not in spec.pane_views():
            focused_pane = None
        return cls(
            spec_id=spec.id,
            selection=tuple(selection),
            focused_pane=focused_pane,
            world_revision=world_revision,
        )

    def resolve_focus(self, spec: WorkspaceSpec) -> str:
        """Derive the focus id from the selection, per the spec's focus_source.

        The contract: focus is the FIRST selection element when focus_source is
        `current_selection` (the only source defined so far). An empty
        selection has no focus — the honest answer is UNVERIFIABLE, never a
        fabricated id and never a silently-wrong pane.
        """
        if spec.focus_source != "current_selection":
            return f"UNVERIFIABLE (unknown focus_source {spec.focus_source!r})"
        if not self.selection:
            return "UNVERIFIABLE (no selection: focus binds to nothing)"
        return self.selection[0]

    def to_json(self) -> dict:
        return {
            "spec_id": self.spec_id,
            "selection": list(self.selection),
            "focused_pane": self.focused_pane,
            "world_revision": self.world_revision,
        }

    @classmethod
    def from_json(cls, data: dict) -> "WorkspaceInstance":
        return cls(
            spec_id=str(data.get("spec_id", "")),
            selection=tuple(str(s) for s in (data.get("selection") or [])),
            focused_pane=data.get("focused_pane") or None,
            world_revision=data.get("world_revision") or None,
        )


def _node_to_json(node: Node) -> dict:
    if isinstance(node, Pane):
        return {"node": "pane", "view": node.view, "binding": node.binding}
    return {
        "node": "split",
        "direction": node.direction,
        "ratio_permille": node.ratio_permille,
        "children": [_node_to_json(c) for c in node.children],
    }


def _node_from_json(data: dict) -> Node:
    if data.get("node") == "split":
        children = tuple(_node_from_json(c) for c in (data.get("children") or []))
        return Split(
            direction=str(data.get("direction", "horizontal")),
            ratio_permille=int(data.get("ratio_permille", 0)),
            children=children,
        )
    return Pane(view=str(data.get("view", "")), binding=str(data.get("binding", "")))


def machine_investigation() -> WorkspaceSpec:
    """The canonical workspace; mirrors the Rust test fixture byte-for-byte."""
    return WorkspaceSpec(
        id="machine-investigation",
        title="Machine investigation",
        focus_source="current_selection",
        root=Split(
            direction="horizontal",
            ratio_permille=580,
            children=(
                Pane(view="geography", binding="focus.location"),
                Split(
                    direction="vertical",
                    ratio_permille=500,
                    children=(
                        Pane(view="machine.inspector", binding="focus"),
                        Pane(view="machine.dependencies", binding="focus"),
                    ),
                ),
            ),
        ),
        dock=(
            PaneBinding(view="evidence.timeline", binding="focus"),
            PaneBinding(view="operations.available", binding="focus"),
        ),
    )


def load_spec(path: str | Path) -> WorkspaceSpec:
    return WorkspaceSpec.from_json(json.loads(Path(path).read_text()))


def save_instance(path: str | Path, instance: WorkspaceInstance) -> None:
    Path(path).write_text(json.dumps(instance.to_json(), indent=2) + "\n")
