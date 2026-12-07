"""physis-tui — a terminal surface over the existing engine contract.

World tree, observations tail, boot logbook, a split-pane machine investigation
workspace and a Braille globe. Reads go through MCP over HTTP at `/mcp` of a
real `physis serve --http` endpoint (NDJSON: the reply plus queued
notifications). 19876 is the retired-engine REST proxy — no `/mcp`, a
different world — and is never the default. Every unavailable value renders
as UNVERIFIABLE, never blank.

The one write is explicit: `s` asks before opening SSH to the selected machine,
runs the real ssh binary with the terminal suspended, then records the session
with `physis.remember`.

Run:
    python3 apps/physis-tui/tui.py [--http URL]
    # or: PHYSIS_TUI_HTTP=http://127.0.0.1:18977 python3 apps/physis-tui/tui.py
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import urllib.request

import catalog
import globe
import workspace
from textual.app import App, ComposeResult
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import (Button, Footer, Header, Input, Label, RichLog,
                             Static, TabbedContent, TabPane, Tree)

BASE = catalog.resolve_base()
UNVERIFIABLE = "UNVERIFIABLE"


def startup_probe(timeout: float = 10.0):
    """World identity check at startup — delegates to catalog.probe_tools_list
    so the TUI and the GUI share one probe implementation."""
    return catalog.probe_tools_list(BASE, timeout=timeout)



def mcp(tool: str, args: dict | None = None, timeout: float = 8.0):
    """One tools/call against the engine. Returns the structured payload or
    an {"error": UNVERIFIABLE, "detail": …} dict — never raises, never blanks."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": tool, "arguments": args or {}}}).encode()
    req = urllib.request.Request(BASE + "/mcp", data=body,
                                 headers={"Content-Type": "application/json",
                                          **catalog.auth_headers()})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            out = catalog.parse_ndjson(r.read().decode())
    except Exception as exc:
        return {"error": UNVERIFIABLE, "detail": f"{type(exc).__name__}: {exc}"[:120]}
    if out is None:
        return {"error": UNVERIFIABLE, "detail": "no JSON-RPC reply in response body"}
    result = out.get("result") or {}
    if result.get("isError"):
        structured = result.get("structuredContent") or {}
        return {"error": UNVERIFIABLE,
                "detail": str(structured.get("error") or result.get("content"))[:160]}
    structured = result.get("structuredContent")
    if structured is not None:
        return structured
    content = result.get("content") or []
    text = "".join(c.get("text", "") for c in content)
    if text.strip().startswith(("{", "[")):
        try:
            return json.loads(text)
        except json.JSONDecodeError:
            pass
    return {"raw": text[:400]}


def fetch(path: str, timeout: float = 5.0):
    """Legacy path shim: the only 'endpoint' that ever existed is /ui/world,
    backed by physis.observe."""
    if path == "/ui/world":
        return mcp("physis.observe", {})
    return {"error": UNVERIFIABLE, "detail": f"no json api at {path}"}


def fmt(v) -> str:
    return UNVERIFIABLE if v is None else str(v)


class SSHConfirm(ModalScreen[bool]):
    """The only path to a connection: a human says yes to a named host."""
    def __init__(self, host: str) -> None:
        super().__init__()
        self.host = host

    def compose(self) -> ComposeResult:
        yield Vertical(
            Label(f"Open SSH to {self.host}?", id="ssh-question"),
            Label("The terminal is suspended while ssh runs; the session is "
                  "recorded afterwards.", id="ssh-note"),
            Horizontal(
                Button("Cancel", id="ssh-no", variant="default"),
                Button("Open", id="ssh-yes", variant="primary"),
                id="ssh-buttons",
            ),
            id="ssh-dialog",
        )

    def on_button_pressed(self, event: Button.Pressed) -> None:
        self.dismiss(event.button.id == "ssh-yes")


class NoteEditor(ModalScreen[str]):
    """Edit a correction note for the selected object.

    The W4 thesis in miniature: the edit is not widget state. It is appended
    to the world with provenance, and what the surface shows afterwards is
    re-read from the engine, never from the local field.
    """

    def __init__(self, subject: str) -> None:
        super().__init__()
        self.subject = subject

    def compose(self) -> ComposeResult:
        yield Vertical(
            Label(f"Correction note for {self.subject}", id="note-question"),
            Label("Recorded with physis.remember; the pane re-reads the world "
                  "afterwards.", id="note-hint"),
            Input(placeholder="what is actually true, and how do you know",
                  id="note-input"),
            Horizontal(
                Button("Cancel", id="note-no", variant="default"),
                Button("Record", id="note-yes", variant="primary"),
                id="note-buttons",
            ),
            id="note-dialog",
        )

    def on_input_submitted(self, event) -> None:
        self.dismiss(event.value.strip() or None)

    def on_button_pressed(self, event: Button.Pressed) -> None:
        if event.button.id == "note-yes":
            inp = self.query_one("#note-input")
            self.dismiss(inp.value.strip() or None)
        else:
            self.dismiss(None)


class PhysisTui(App):
    TITLE = "physis-tui — world surface"
    BINDINGS = [
        ("q", "quit", "Quit"),
        ("r", "refresh", "Refresh"),
        ("b", "show_workspace", "Workspace"),
        ("g", "show_globe", "Globe"),
        ("n", "select_next", "Next machine"),
        ("p", "select_prev", "Prev machine"),
        ("s", "open_ssh", "SSH"),
        ("e", "edit_note", "Edit note"),
        ("a", "globe_left", "Rotate left"),
        ("d", "globe_right", "Rotate right"),
        ("w", "globe_up", "Tilt up"),
        ("x", "globe_down", "Tilt down"),
        ("c", "globe_reset", "Reset globe"),
    ]
    CSS = """
    #workspace-root { height: 3fr; }
    #workspace-dock { height: 1fr; }
    .split { height: 1fr; width: 1fr; }
    .pane { border: round $primary; padding: 0 1; height: 1fr; width: 1fr; overflow: auto; }
    #globe-view { height: 1fr; padding: 0 1; }
    #ssh-dialog { width: 64; height: auto; padding: 1 2; background: $surface; border: thick $primary; }
    #note-dialog { width: 72; height: auto; padding: 1 2; background: $surface; border: thick $accent; }
    #note-input { margin-top: 1; }
    #note-buttons, #ssh-buttons { height: auto; align-horizontal: right; }
    #note-buttons Button, #ssh-buttons Button { margin-left: 2; }
    """

    def __init__(self, ssh_runner=None, **kwargs) -> None:
        super().__init__(**kwargs)
        self.ssh_runner = ssh_runner
        self._features: list[globe.Feature] = []
        self._unmapped = 0
        self._machines: list[str] = []
        self._selected: str | None = None
        self._last_session: dict | None = None
        self.yaw = 0.0
        self.pitch = 0.0

    def compose(self) -> ComposeResult:
        spec = workspace.machine_investigation()
        yield Header()
        with TabbedContent(initial="world"):
            with TabPane("World", id="world"):
                yield Tree("physis world", id="world-tree")
            with TabPane("Workspace", id="workspace"):
                with Horizontal(id="workspace-root"):
                    yield self._workspace_node(spec.root)
                with Horizontal(id="workspace-dock"):
                    for pane in spec.dock:
                        yield self._pane(pane.view)
            with TabPane("Globe", id="globe"):
                yield Static("geography: waiting for engine", id="globe-view", markup=False)
            with TabPane("Observations", id="obs"):
                yield RichLog(id="obs-log", markup=False, wrap=True)
            with TabPane("Boot timeline", id="boots"):
                yield Tree("boots of this machine", id="boot-tree")
            with TabPane("What can I do here?", id="help"):
                yield Tree("capabilities from the engine registry", id="help-tree")
        yield Footer()

    # --- Workspace composition (the arrangement is the Rust contract)

    @staticmethod
    def _pane(view: str) -> Static:
        return Static(f"{view}: …", id=f"pane-{view.replace('.', '-')}",
                      classes="pane", markup=False)

    def _workspace_node(self, node: workspace.Node):
        if isinstance(node, workspace.Pane):
            return self._pane(node.view)
        children = [self._workspace_node(child) for child in node.children]
        cls = Horizontal if node.direction == "horizontal" else Vertical
        return cls(*children, classes="split")

    def on_mount(self) -> None:
        # RichLog drops writes made before the first layout — defer one frame.
        self.call_after_refresh(self.refresh_all)

    def on_tabbed_content_tab_activated(
            self, event: TabbedContent.TabActivated) -> None:
        # Inactive tabs are unsized; render fresh data when a pane becomes
        # visible instead of writing into the void.
        pane = event.pane.id if event.pane else None
        if pane == "world":
            self.render_world()
        elif pane == "workspace":
            self.render_workspace()
        elif pane == "globe":
            self.render_globe()
        elif pane == "obs":
            self.render_observations()
        elif pane == "boots":
            self.render_boots()
        elif pane == "help":
            self.render_help()

    def action_refresh(self) -> None:
        self.refresh_all()

    def refresh_all(self) -> None:
        self.render_world()
        self.render_workspace()
        self.render_globe()
        self.render_observations()
        self.render_boots()
        self.render_help()

    # --- Machine investigation workspace (M4). The layout is
    # workspace.machine_investigation(), a mirror of the Rust contract; these
    # methods only fill the five registered panes with engine answers.

    @staticmethod
    def _row_line(row) -> str:
        if isinstance(row, dict):
            parts = [str(row[k]) for k in
                     ("subject", "predicate", "target", "depth", "kind")
                     if row.get(k) not in (None, "")]
            return " ".join(parts) or json.dumps(row)[:120]
        return str(row)

    def _set_pane(self, view: str, text: str) -> None:
        self.query_one(f"#pane-{view.replace('.', '-')}", Static).update(text)

    def _load_features(self) -> None:
        # Host rows are class=internal; the tool's default clearance is
        # `public`, which would hide every machine and look like an empty
        # world. This local surface asks for internal explicitly.
        data = mcp("physis.globe.project", {"limit": 1000, "clearance": "internal"})
        if "error" in data:
            self._features, self._unmapped, self._machines = [], 0, []
            self._selected = None
            return
        self._features, self._unmapped = globe.features_from_project(data)
        # The projector caps at 1000 newest subjects, so an old machine row can
        # fall outside it. Machine rows are the workspace's spine: read them
        # from the log window directly instead of hoping they made the page.
        changes = mcp("physis.changes", {
            "since_seq": 0, "limit": 5000, "include_props": True,
            "clearance": "internal"})
        seen = {f.subject for f in self._features}
        for row in (changes.get("rows") or []) if "error" not in changes else []:
            subject = str(row.get("subject", ""))
            if not subject.startswith("machine:") or subject in seen:
                continue
            props = row.get("props") or {}
            extra, _ = globe.features_from_project({"features": [{
                "subject": subject, "kind": "machine",
                "lat": props.get("latitude", props.get("lat")),
                "lon": props.get("longitude", props.get("lon")),
            }]})
            self._features.extend(extra)
            self._unmapped += 0 if (extra and extra[0].placed) else 1
            seen.add(subject)
        self._machines = sorted(f.subject for f in self._features if f.kind == "machine")
        # An explicit selection is respected even when unknown: the panes
        # render UNVERIFIABLE for it, which is the honest answer. Only an
        # absent selection auto-picks the first machine.
        if self._selected is None:
            self._selected = self._machines[0] if self._machines else None

    def _machine_fields(self, subject: str) -> dict[str, str]:
        data = mcp("physis.values", {"subject": subject})
        out: dict[str, str] = {}
        for field in data.get("fields") or []:
            if isinstance(field, dict) and field.get("field"):
                value = field.get("value")
                if value not in (None, "", "-"):
                    out[str(field["field"])] = str(value)
        return out

    def machine_host(self, subject: str | None) -> str | None:
        """Resolve the SSH target from recorded fields, then from the body.

        A machine with no hostname is a real gap: return None, never a guess.
        """
        if not subject:
            return None
        fields = self._machine_fields(subject)
        for key in ("host", "hostname"):
            if fields.get(key):
                return fields[key]
        rows = mcp("physis.subject", {"subject": subject, "limit": 5})
        for row in rows.get("rows") or []:
            match = re.search(r"\bhost:(\S+)", str(row.get("body", "")))
            if match and match.group(1) not in ("-", "unknown"):
                return match.group(1)
        return None

    def selected_host(self) -> str | None:
        return self.machine_host(self._selected)

    def select_machine(self, subject: str | None) -> None:
        self._selected = subject
        self.render_workspace()

    def render_workspace(self) -> None:
        self._load_features()
        selected = self._selected
        placed = sum(1 for f in self._features if f.kind == "machine" and f.placed)
        geo = [f"machines: {len(self._machines)}  geo-mapped: {placed}  "
               f"unmapped: {self._unmapped}"]
        for subject in self._machines[:8]:
            marker = ">" if subject == selected else " "
            geo.append(f"{marker} {subject}")
        if not self._machines:
            geo.append("no machine rows — run `physis host <root>`")
        geo.append("\nn/p select · s opens SSH")
        self._set_pane("geography", "\n".join(geo))

        if not selected:
            self._set_pane("machine.inspector",
                           "machine.inspector\n\nno machine selected — UNVERIFIABLE")
        else:
            fields = self._machine_fields(selected)
            host = self.selected_host()
            lines = [f"machine.inspector\n\n{selected}",
                     f"host: {host or UNVERIFIABLE}"]
            if fields:
                lines += [f"{k}={v}" for k, v in sorted(fields.items()) if k != "host"]
            else:
                lines.append(f"fields: {UNVERIFIABLE} (physis.values answered, 0 rows)")
            lines.append("classification: host observation — reported, not certified")
            # W4-lite read side: corrections live in the world, so the
            # inspector counts them from physis.subject, never from local
            # state. The newest note is quoted verbatim from the engine.
            chain = mcp("physis.subject", {"subject": selected, "limit": 25})
            if "error" in chain:
                lines.append(f"corrections: {UNVERIFIABLE} ({chain.get('detail', '')})")
            else:
                rows = chain.get("rows") or []
                # physis.remember marks a correction with kind=correction and
                # ref=<subject>; physis.subject flattens props onto the row,
                # so read `kind` from the row itself (props as fallback). The
                # outcome category lives in the note's own subject
                # (note:<actor>:<outcome>), not in props.
                notes = [r for r in rows
                         if r.get("kind") == "correction"
                         or (r.get("props") or {}).get("kind") == "correction"]
                if notes:
                    latest = notes[-1]
                    lines.append(f"corrections: {len(notes)} recorded "
                                 f"(newest #{latest.get('seq')}: "
                                 f"{str(latest.get('body', ''))[:70]})")
                else:
                    lines.append("corrections: 0 recorded")
            self._set_pane("machine.inspector", "\n".join(lines))

        if not selected:
            self._set_pane("machine.dependencies",
                           "machine.dependencies\n\nno machine selected — UNVERIFIABLE")
        else:
            data = mcp("physis.impact", {"subject": selected, "depth": 5})
            if "error" in data:
                body = f"{UNVERIFIABLE} ({data.get('detail', '')})"
            else:
                rows = data.get("rows") or data.get("impacts") or []
                body = "\n".join(self._row_line(r) for r in rows[:12]) or \
                    "downstream: none recorded (empty is an honest answer)"
            self._set_pane("machine.dependencies", f"machine.dependencies\n\n{body}")

        if not selected:
            self._set_pane("evidence.timeline",
                           "evidence.timeline\n\nno machine selected — UNVERIFIABLE")
        else:
            data = mcp("physis.subject", {"subject": selected, "limit": 12})
            if "error" in data:
                body = f"{UNVERIFIABLE} ({data.get('detail', '')})"
            else:
                rows = data.get("rows") or []
                body = "\n".join(f"seq={r.get('seq')} {str(r.get('body', ''))[:80]}"
                                 for r in rows[:10]) or "(no rows for this subject)"
            self._set_pane("evidence.timeline", f"evidence.timeline\n\n{body}")

        host = self.selected_host()
        last = self._last_session
        lines = ["operations.available"]
        lines.append(f"ssh: {'available' if host else 'UNVERIFIABLE — no host field'}"
                     + (f" ({host})" if host else ""))
        lines.append("press s to open (explicit confirmation, real ssh)")
        if last:
            receipt = last.get("receipt")
            lines.append(f"last session: {last.get('host')} exit {last.get('exit')} "
                         f"receipt {('#' + str(receipt)) if receipt else UNVERIFIABLE}")
        self._set_pane("operations.available", "\n".join(lines))

    # --- Globe tab (M4): physis.globe.project features, rotated locally.

    def render_globe(self) -> None:
        view = self.query_one("#globe-view", Static)
        self._load_features()
        width = view.size.width or 80
        height = view.size.height or 24
        text = globe.render_globe(
            self._features, self._unmapped,
            width=max(20, width - 2), height=max(8, height - 1),
            yaw=self.yaw, pitch=self.pitch, selected=self._selected)
        view.update(text)

    def action_globe_left(self) -> None:
        self.yaw = (self.yaw - 15) % 360
        self.render_globe()

    def action_globe_right(self) -> None:
        self.yaw = (self.yaw + 15) % 360
        self.render_globe()

    def action_globe_up(self) -> None:
        self.pitch = max(-80.0, self.pitch - 10)
        self.render_globe()

    def action_globe_down(self) -> None:
        self.pitch = min(80.0, self.pitch + 10)
        self.render_globe()

    def action_globe_reset(self) -> None:
        self.yaw, self.pitch = 0.0, 0.0
        self.render_globe()

    # --- Machine selection and the explicit SSH action.

    def action_select_next(self) -> None:
        if not self._machines:
            self._load_features()
        if not self._machines:
            return
        index = self._machines.index(self._selected) if self._selected in self._machines else -1
        self.select_machine(self._machines[(index + 1) % len(self._machines)])

    def action_select_prev(self) -> None:
        if not self._machines:
            self._load_features()
        if not self._machines:
            return
        index = self._machines.index(self._selected) if self._selected in self._machines else 0
        self.select_machine(self._machines[(index - 1) % len(self._machines)])

    def action_show_workspace(self) -> None:
        self.query_one(TabbedContent).active = "workspace"

    def action_show_globe(self) -> None:
        self.query_one(TabbedContent).active = "globe"

    def action_open_ssh(self) -> None:
        host = self.selected_host()
        if not host:
            self.notify("UNVERIFIABLE: selected machine has no host field",
                        severity="warning")
            return
        self.push_screen(SSHConfirm(host), self._ssh_decision)

    def _ssh_decision(self, confirmed: bool | None) -> None:
        self.confirm_ssh(bool(confirmed))

    def _run_ssh(self, host: str) -> int:
        """Run the real ssh binary with the terminal suspended.

        The gate injects `ssh_runner`; the live path hands the terminal to
        OpenSSH and comes back with its exit code.
        """
        if self.ssh_runner is not None:
            return int(self.ssh_runner(host))
        binary = os.environ.get("PHYSIS_TUI_SSH_BIN", "ssh")
        try:
            with self.suspend():
                return subprocess.run([binary, host]).returncode
        except OSError as exc:
            self.notify(f"ssh could not start: {exc}", severity="error")
            return 127

    # --- W4-lite: the editable round-trip. An edit is world data, not widget
    # state: it is appended with provenance via physis.remember, and the pane
    # is repainted from a fresh engine read (physis.subject), never from the
    # text the user typed.

    def submit_note(self, text: str) -> dict:
        """Record a correction note for the selected machine and read it back
        from the world. Returns {seq, world_text, found, error?}. Callable by
        the gate without the modal."""
        if not self._selected:
            return {"error": "no machine selected"}
        if not text or not text.strip():
            return {"error": "empty note refused"}
        receipt = mcp("physis.remember", {
            "text": text.strip(),
            "actor": "physis-tui",
            "subject": self._selected,
            # a correction note is reported evidence, not a certified outcome;
            # the engine refuses invented outcome categories
            "outcome": "unverified",
        })
        seq = receipt.get("seq") if "error" not in receipt else None
        if seq is None:
            return {"error": receipt.get("detail", UNVERIFIABLE)}
        # The round-trip: what the surface shows comes from the engine.
        chain = mcp("physis.subject", {"subject": self._selected, "limit": 25})
        found_text, found_seq = None, None
        if "error" not in chain:
            rows = chain.get("rows") or chain.get("observations") or []
            for row in rows:
                body = str(row.get("body", ""))
                if text.strip()[:60] in body or str(row.get("seq")) == str(seq):
                    found_text, found_seq = body, row.get("seq")
                    break
        world = bool(found_text or found_seq)
        self._set_pane(
            "operations.available",
            "operations.available\n\n"
            f"note recorded: {'#' + str(seq) if seq else UNVERIFIABLE}\n"
            f"read back from world: {'yes (' + str(found_seq) + ')' if world else 'NOT YET VISIBLE — ' + UNVERIFIABLE}\n"
            "the pane shows the world's answer, not the typed text")
        return {"seq": seq, "found": world, "world_text": found_text,
                "row_seq": found_seq}

    def action_edit_note(self) -> None:
        if not self._selected:
            self.notify("select a machine first (n/p)", severity="warning")
            return
        self.push_screen(NoteEditor(self._selected), self._note_submitted)

    def _note_submitted(self, text: str | None) -> None:
        if not text:
            return
        result = self.submit_note(text)
        if "error" in result:
            self.notify(f"note refused: {result['error']}", severity="error")
        else:
            self.notify("note " + (f"#{result['seq']} recorded and read back"
                                   if result["found"]
                                   else f"#{result['seq']} recorded; world read {UNVERIFIABLE}"))

    def confirm_ssh(self, confirmed: bool) -> bool:
        """The confirmed half of the SSH action, kept callable by the gate."""
        if not confirmed:
            return False
        host = self.selected_host()
        if not host:
            self.notify("UNVERIFIABLE: selected machine has no host field",
                        severity="warning")
            return False
        code = self._run_ssh(host)
        outcome = "success" if code == 0 else "failure"
        receipt = mcp("physis.remember", {
            "text": f"opened ssh session to {host} from physis-tui; exit {code}",
            "actor": "physis-tui",
            "subject": self._selected,
            "outcome": outcome,
        })
        seq = receipt.get("seq") if "error" not in receipt else None
        self._last_session = {"host": host, "exit": code, "receipt": seq,
                              "error": receipt.get("detail") if not seq else None}
        self.notify(f"ssh {host} exited {code}; receipt "
                    + (f"#{seq}" if seq else UNVERIFIABLE))
        # Do not re-read the whole workspace here: recording a note can block
        # a single-threaded serve while it indexes, and six pending reads would
        # paint UNVERIFIABLE over panes that were fine a moment ago. Show the
        # outcome we hold; `r` refreshes when the engine is ready.
        self._set_pane("operations.available",
                       f"operations.available\n\nssh: {host} exit {code}\n"
                       f"receipt: {('#' + str(seq)) if seq else UNVERIFIABLE}\n"
                       "press r to refresh when the engine is ready")
        return True

    # --- World pane: observe summary + entity kinds from the relate projection

    def render_world(self) -> None:
        tree = self.query_one("#world-tree", Tree)
        tree.clear()
        tree.root.expand()
        root = tree.root
        # `physis.observe` is a mutating scan; a read-only surface must not
        # trigger it (and a single-threaded serve blocks other reads behind
        # it). Pipelines is the read-only summary of the same log.
        data = mcp("physis.pipelines", {})
        if "error" in data:
            root.add_leaf(f"engine: {UNVERIFIABLE} ({data.get('detail', '')})")
            self.sub_title = UNVERIFIABLE
        else:
            root.add_leaf(f"observations: {fmt(data.get('observations'))}")
            root.add_leaf(f"sources: {fmt(data.get('sources'))} · "
                          f"highest_seq: {fmt(data.get('highest_seq'))}")
            for row in (data.get("rows") or [])[:5]:
                root.add_leaf(f"{row.get('source')}: {fmt(row.get('observations'))} obs · "
                              f"last {str(row.get('last_at', ''))[:19]}")
            # Which world, which engine — the trap that cost earlier sessions
            # hours: units and docs addressing a checkout nobody was in.
            self.sub_title = f"{data.get('path') or 'store'} @ {BASE}"
        kinds = mcp("physis.relate_query", {
            "query": 'MATCH (n) RETURN n.name AS name LIMIT 1000'})
        node = root.add("entity kinds (relate projection)", expand=True)
        if "error" in kinds:
            node.add_leaf(f"{UNVERIFIABLE} ({kinds.get('detail', '')})")
        else:
            rows = kinds.get("rows") or []
            if not rows:
                node.add_leaf(f"{UNVERIFIABLE} (empty projection — run export-relate --serve)")
            # kinds are not a node property; the id prefix is the real signal
            counts: dict[str, int] = {}
            for row in rows:
                name = row[0] if row else None
                if isinstance(name, str) and ":" in name:
                    counts[name.split(":", 1)[0]] = counts.get(name.split(":", 1)[0], 0) + 1
            for kind, n in sorted(counts.items(), key=lambda kv: -kv[1])[:12]:
                node.add_leaf(f"{kind}: {n}")
            total = (kinds.get("projection") or {}).get("nodes")
            if total is not None and len(rows) < total:
                node.add_leaf(f"(sample: {len(rows)} of {total} nodes — engine query_limit)")

    # --- Observations pane: the newest rows of the log

    def render_observations(self) -> None:
        log = self.query_one("#obs-log", RichLog)
        log.clear()
        data = mcp("physis.history", {"limit": 40})
        if "error" in data:
            log.write(f"history: {UNVERIFIABLE} ({data.get('detail', '')})")
            return
        rows = data.get("observations") or []
        if not rows:
            log.write(f"observations: {UNVERIFIABLE} (history answered, 0 rows)")
            return
        for r in rows[:40]:
            log.write(f"{r.get('seq')} {r.get('at', '')[:19]} {r.get('subject', '')} "
                      f":: {str(r.get('body', ''))[:120]}")

    # --- Boot timeline (M2): boots newest-first; a node expands into its
    # physis.subject provenance chain plus the machine's physis.values.
    # `gone:boot:<id>` rows render as ended — the log keeps them, nothing is
    # ever deleted.

    @staticmethod
    def boot_label(row: dict) -> str:
        subject = str(row.get("subject", ""))
        ended = subject.startswith("gone:boot:")
        mark = "ended" if ended else "boot"
        return (f"{mark}  seq={row.get('seq')} {str(row.get('at', ''))[:19]} "
                f"{subject[:44]}::{str(row.get('body', ''))[:60]}")

    def render_boots(self) -> None:
        tree = self.query_one("#boot-tree", Tree)
        tree.clear()
        tree.root.expand()
        data = mcp("physis.history", {"query": "boot of machine", "limit": 50})
        if "error" in data:
            tree.root.add_leaf(f"boot rows: {UNVERIFIABLE} ({data.get('detail', '')})")
            return
        rows = data.get("observations") or []
        if not rows:
            tree.root.add_leaf("boot rows: none recorded yet (run `physis host <root>`); "
                               "engine reachable, not UNVERIFIABLE")
            return
        tree.root.add_leaf(f"boot rows: {len(rows)} (newest first)")
        for r in rows:
            tree.root.add(self.boot_label(r), data=r)

    def expand_boot_node(self, node, row) -> None:
        """Load one boot row's provenance into the tree. Split from the event
        handler so the headless gate can drive it directly (a programmatic
        .expand() does not fire NodeExpanded in textual 8)."""
        event_node = node
        subject = str(row.get("subject", ""))
        boot_id = subject[5:] if subject.startswith("gone:") else subject
        chain = mcp("physis.subject", {"subject": boot_id, "limit": 20})
        if "error" in chain:
            event_node.add_leaf(f"provenance: {UNVERIFIABLE} ({chain.get('detail', '')})")
        else:
            rows = chain.get("rows") or []
            sub = event_node.add(f"provenance ({len(rows)} row{'s' if len(rows) != 1 else ''})", expand=True)
            for cr in rows[:10]:
                sub.add_leaf(f"seq={cr.get('seq')} {str(cr.get('body', ''))[:90]}")
            if not rows:
                sub.add_leaf("(no rows — subject not in this store)")
        body = str(row.get("body", ""))
        if "machine:" in body:
            machine = body.split("machine:", 1)[1].split()[0]
            vals = mcp("physis.values", {"subject": f"machine:{machine}"})
            if "error" in vals:
                event_node.add_leaf(f"machine fields: {UNVERIFIABLE} ({vals.get('detail', '')})")
            else:
                fields = ", ".join(f"{f.get('field')}={fmt(f.get('value'))}"
                                   for f in vals.get("fields", [])) or UNVERIFIABLE
                event_node.add_leaf(f"machine:{machine[:16]}… {fields}")

    def on_tree_node_expanded(self, event: Tree.NodeExpanded) -> None:
        row = event.node.data
        if not isinstance(row, dict):
            return
        self.expand_boot_node(event.node, row)

    # --- What can I do here? (M3): the engine's registry, grouped. The data
    # comes from catalog.py — widget-free, so the GUI workbench shares it.

    def render_help(self) -> None:
        tree = self.query_one("#help-tree", Tree)
        tree.clear()
        tree.root.expand()
        data = catalog.catalog(BASE)
        if "error" in data:
            tree.root.add_leaf(f"registry: {UNVERIFIABLE} ({data.get('detail', '')})")
            return
        tree.root.add_leaf(f"live MCP tools: {fmt(data.get('live_tools'))} · "
                           f"registry rows: {fmt(data.get('registry_rows'))}")
        if not data.get("categories"):
            tree.root.add_leaf(f"categories: {UNVERIFIABLE} (registry answered, 0 rows)")
            return
        for cat in data["categories"]:
            node = tree.root.add(f"{cat['category']} ({len(cat['entries'])})", expand=True)
            for entry in cat["entries"]:
                caps = ",".join((entry.get("capabilities") or [])[:3]) or "—"
                status = fmt(entry.get("status"))
                mark = "! " if status not in ("available", "experimental") else ""
                node.add_leaf(f"{mark}{fmt(entry.get('name'))} [{status}] caps: {caps}")


if __name__ == "__main__":
    BASE = catalog.resolve_base(sys.argv)
    ok, detail = startup_probe()
    if not ok:
        print(f"physis-tui: no MCP engine at {BASE} ({detail})", file=sys.stderr)
        print("start one:  physis serve --http 127.0.0.1:18977 --path <world>",
              file=sys.stderr)
        print("then rerun:  python3 apps/physis-tui/tui.py --http http://127.0.0.1:18977",
              file=sys.stderr)
        sys.exit(2)
    PhysisTui().run()
