"""Headless gate: run the TUI against the live engine, export a screenshot,
and assert the M1–M4 surfaces rendered real data. Exit 0 = gate green.

The engine is real; the SSH transport is injected and named as a stub. The gate
checks that the explicit action resolves a recorded host, calls the runner once,
and records the session with `physis.remember` — it never claims a connection
was opened.

All read-only surfaces are checked before the single write: `serve` is
single-threaded, and a `physis.remember` can block it while the new row is
indexed, which would turn later reads into spurious timeouts.

    /tmp/tui-venv/bin/python apps/physis-tui/gate.py [--http URL]
"""

from __future__ import annotations

import asyncio
import json
import sys
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import tui  # noqa: E402
import workspace  # noqa: E402
import catalog  # noqa: E402
from textual.widgets import RichLog, Static, TabbedContent, Tree  # noqa: E402

PANE_IDS = [
    "pane-geography",
    "pane-machine-inspector",
    "pane-machine-dependencies",
    "pane-evidence-timeline",
    "pane-operations-available",
]


def engine_up() -> bool:
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": "physis.history", "arguments": {"limit": 1}}}).encode()
    req = urllib.request.Request(tui.BASE + "/mcp", data=body,
                                 headers={"Content-Type": "application/json",
                                          **catalog.auth_headers()})
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            out = catalog.parse_ndjson(r.read().decode())
        if out is None:
            return False
        # MCP: an absent isError means success; only an explicit true is a
        # tool error. The old `.get("isError", True)` read every clean reply
        # as a failure.
        return (out.get("result") or {}).get("isError") is not True
    except Exception:
        return False


async def main() -> int:
    if not engine_up():
        print("GATE RED: engine not answering at", tui.BASE)
        return 1

    ssh_calls: list[str] = []

    def stub_ssh(host: str) -> int:
        ssh_calls.append(host)
        return 0

    app = tui.PhysisTui(ssh_runner=stub_ssh)
    async with app.run_test(size=(120, 36)) as pilot:
        await pilot.pause()
        app.refresh_all()
        await pilot.pause()
        await pilot.pause()
        checks: dict[str, bool] = {}
        tabs = app.query_one(TabbedContent)

        async def read_tab(tab_id: str, widget_id: str) -> str:
            tabs.active = tab_id
            await pilot.pause()
            await pilot.pause()
            w = app.query_one(widget_id, RichLog)
            return "\n".join(getattr(strip, "text", str(strip)) for strip in w.lines)

        # --- M1: world tree ------------------------------------------------
        world = app.query_one("#world-tree", Tree)
        lines = [str(line.label) for line in world.root.children]
        checks["world tree has a log summary"] = any("observations:" in l for l in lines)
        checks["world tree kinds node present"] = any("entity kinds" in l for l in lines)
        checks["no UNVERIFIABLE in world tree"] = not any("UNVERIFIABLE" in l for l in lines)

        # --- M1: observations ----------------------------------------------
        obs_text = await read_tab("obs", "#obs-log")
        checks["observations pane has rows"] = bool(obs_text.strip()) and "UNVERIFIABLE" not in obs_text

        # --- M2: boot timeline ---------------------------------------------
        tabs.active = "boots"
        await pilot.pause()
        await pilot.pause()
        boot_tree = app.query_one("#boot-tree", Tree)
        boot_labels = [str(n.label) for n in boot_tree.root.children]
        checks["timeline shows boot rows"] = any("seq=" in l and "boot" in l for l in boot_labels)
        gone_label = app.boot_label({"subject": "gone:boot:abc", "seq": 1,
                                     "at": "2026-12-04T00:00:00Z", "body": "x"})
        checks["gone: row renders as ended"] = gone_label.startswith("ended")
        # only genuine boot rows: this world also holds doc rows whose bodies
        # merely mention boots, and a doc row has no machine fields to show
        boot_nodes = [n for n in boot_tree.root.children
                      if isinstance(n.data, dict)
                      and str(n.data.get("subject", "")).startswith(("boot:", "gone:boot:"))]
        if boot_nodes:
            # a programmatic .expand() does not fire NodeExpanded in textual
            # 8; drive the loader directly and wait for the two engine calls
            app.expand_boot_node(boot_nodes[0], boot_nodes[0].data)
            for _ in range(10):
                await pilot.pause()
                if boot_nodes[0].children:
                    break
            await pilot.pause()
            kid_labels = [str(k.label) for k in boot_nodes[0].children]
            checks["boot node expands to provenance"] = any("provenance" in l for l in kid_labels)
            checks["boot node shows machine fields"] = any("host=" in l for l in kid_labels)
        else:
            checks["boot node expands to provenance"] = False
            checks["boot node shows machine fields"] = False

        # --- M3: registry --------------------------------------------------
        tabs.active = "help"
        await pilot.pause()
        await pilot.pause()
        help_tree = app.query_one("#help-tree", Tree)
        help_lines = [str(n.label) for n in help_tree.root.children]
        checks["help pane lists live tool count"] = any("live MCP tools:" in l for l in help_lines)
        checks["help pane has categories"] = len(help_lines) >= 2

        # --- M4: workspace -------------------------------------------------
        tabs.active = "workspace"
        await pilot.pause()
        await pilot.pause()
        checks["workspace mounts all five panes"] = all(
            app.query(f"#{pane}") for pane in PANE_IDS)
        checks["workspace spec validates"] = workspace.machine_investigation().validate() == []
        geo = str(app.query_one("#pane-geography", Static).content)
        checks["geography names machine rows"] = "machines:" in geo
        checks["gate world has a machine row"] = len(app._machines) > 0
        checks["geography selects a machine"] = app._selected in app._machines

        real_machine = app._machines[0] if app._machines else None
        host = app.selected_host()
        checks["selected machine resolves a recorded host"] = bool(host)
        inspector = str(app.query_one("#pane-machine-inspector", Static).content)
        checks["inspector shows the resolved host"] = bool(host) and f"host: {host}" in inspector
        operations = str(app.query_one("#pane-operations-available", Static).content)
        checks["operations offers SSH for a resolved host"] = "ssh: available" in operations

        # --- M4: globe -----------------------------------------------------
        tabs.active = "globe"
        await pilot.pause()
        await pilot.pause()
        g = str(app.query_one("#globe-view", Static).content)
        checks["globe renders a projection or honest table"] = (
            "PHYSIS / GEOGRAPHY" in g or "geography table" in g)
        checks["globe reports mapped/total honestly"] = "mapped " in g
        checks["globe lists a selection or none"] = "selected:" in g

        # --- round trip (before the write, which can stall the server) ------
        tabs.active = "world"
        await pilot.pause()
        await pilot.pause()
        lines = [str(line.label) for line in world.root.children]
        checks["world tree still populated after tab round-trip"] = (
            any("observations:" in l for l in lines))

        # --- SSH: the only write, checked last -----------------------------
        if real_machine:
            opened = app.confirm_ssh(True)
            await pilot.pause()
            checks["confirmed SSH action runs"] = opened is True
            checks["SSH runner called exactly once"] = ssh_calls == [host]
            checks["SSH session exit recorded"] = (
                app._last_session is not None
                and app._last_session.get("exit") == 0
                and app._last_session.get("host") == host)
            checks["SSH session receipt recorded"] = bool(
                app._last_session and app._last_session.get("receipt"))
        else:
            checks["confirmed SSH action runs"] = False
            checks["SSH runner called exactly once"] = False
            checks["SSH session exit recorded"] = False
            checks["SSH session receipt recorded"] = False

        app.select_machine("machine:not-in-this-store")
        await pilot.pause()
        refused = app.confirm_ssh(True)
        checks["SSH without a host opens nothing"] = refused is False and len(ssh_calls) == 1
        if real_machine:
            app.select_machine(real_machine)
            await pilot.pause()

        # --- W4-lite: the editable round-trip (second and last write) ------
        # The edit must not live in widget state: physis.remember appends it
        # with provenance, and what the pane shows is read back from the
        # engine. This also exercises the serve-reload fix: a read right
        # after a write must be answered from the cache, not a rebuild.
        if real_machine:
            note = f"gate check {int(time.time())}: selected machine inspected from physis-tui"
            result = app.submit_note(note)
            await pilot.pause()
            checks["note records with a receipt seq"] = bool(result.get("seq"))
            checks["note read back from the world"] = result.get("found") is True
            ops_after = str(app.query_one("#pane-operations-available", Static).content)
            checks["operations pane shows the world's answer"] = (
                "read back from world: yes" in ops_after)
            # the inspector counts corrections from the world, not locally.
            # A fresh gate world ends with exactly TWO correction rows on the
            # selected machine: the SSH receipt note (confirm_ssh records with
            # subject since 89df5bb52) and the note below. The count must come
            # from the engine's read side; "1 recorded" went stale when the
            # receipt started carrying the subject ref.
            app.render_workspace()
            await pilot.pause()
            inspector_after = str(app.query_one("#pane-machine-inspector", Static).content)
            checks["inspector counts corrections from the world"] = (
                "corrections: 2 recorded" in inspector_after
                and "gate check" in inspector_after)
        else:
            checks["note records with a receipt seq"] = False
            checks["note read back from the world"] = False
            checks["operations pane shows the world's answer"] = False
            checks["inspector counts corrections from the world"] = False

        path = Path(__file__).resolve().with_name("gate-screenshot.svg")
        path.write_text(app.export_screenshot())

        ok = True
        for name, passed in checks.items():
            print(("PASS " if passed else "FAIL "), name)
            ok = ok and passed
        print("ssh transport: stub runner (no connection opened)")
        print("screenshot:", path)
        print("GATE", "GREEN" if ok else "RED")
        return 0 if ok else 1


if __name__ == "__main__":
    tui.BASE = catalog.resolve_base(sys.argv)
    sys.exit(asyncio.run(main()))
