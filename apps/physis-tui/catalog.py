"""what-can-I-do-here catalog — pure data, no widget code.

Shared surface: the TUI renders this, and the GUI workbench is meant to
consume the same functions. Every value is either engine-answered or
UNVERIFIABLE — nothing is invented here.
"""

from __future__ import annotations

import json
import os
import sys
import time
import urllib.request

UNVERIFIABLE = "UNVERIFIABLE"

# The documented loopback port for `physis serve --http` (docs/MCP_SURFACE.md,
# exercised end to end on 2026-12-05). 19876 is the retired-engine REST proxy:
# it has no /mcp and a different world, so it must never be the default.
DEFAULT_BASE = "http://127.0.0.1:18977"


def resolve_base(argv=None, env=None):
    """Where the TUI's MCP HTTP client points.

    Precedence: explicit `--http URL` argument, then the PHYSIS_TUI_HTTP
    environment variable, then DEFAULT_BASE. A value of 19876 is honoured
    only when asked for explicitly — the default never points there, because
    that service has no /mcp and reads a different world.
    """
    argv = list(sys.argv if argv is None else argv)
    env = dict(os.environ if env is None else env)
    for i, a in enumerate(argv):
        if a == "--http" and i + 1 < len(argv):
            return argv[i + 1]
        if a.startswith("--http="):
            val = a[len("--http="):] if isinstance(a, str) else ""
            if val:
                return val
            continue  # an empty --http= is absent, not a value
    explicit = env.get("PHYSIS_TUI_HTTP")
    if explicit:
        return explicit
    return DEFAULT_BASE


def parse_ndjson(text):
    """Parse one HTTP MCP reply: NDJSON (the JSON-RPC reply plus any queued
    notification rows), or a single JSON object — pretty-printed or one-line.
    Returns the reply object that carries a result or an error;
    notification-only lines (a bare `method`) are skipped. None when nothing
    parseable is found."""
    text = text or ""
    # A single pretty-printed object spans lines; the whole-body parse must be
    # tried before the per-line walk or it would be lost.
    try:
        whole = json.loads(text)
        if isinstance(whole, dict) and ("result" in whole or "error" in whole
                                        or "method" in whole):
            if "result" in whole or "error" in whole:
                return whole
    except json.JSONDecodeError:
        pass
    reply = None
    for line in text.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(obj, dict):
            continue
        if "result" in obj or "error" in obj:
            return obj
        if "method" in obj and "id" not in obj:
            continue  # a notification: keep looking for the real reply
    return reply


def auth_headers(env=None):
    """Authorization headers for a classified world.

    `<world>/.physis-next/actors.json` maps bearer tokens to actors; a world
    that holds classified observations refuses HTTP without one. The token
    arrives via PHYSIS_TOKEN; without it the headers are empty and the
    engine's refusal comes back as an honest error, never a blank.
    """
    token = (dict(os.environ if env is None else env)).get("PHYSIS_TOKEN", "").strip()
    return {"Authorization": f"Bearer {token}"} if token else {}


def probe_tools_list(base: str, timeout: float = 10.0, env=None, attempts: int = 3):
    """World identity check: one tools/list against an MCP HTTP endpoint.

    Returns (True, live-tool-count) when an MCP engine answers, else
    (False, detail). Used at TUI startup so a wrong port fails fast with the
    exact serve command instead of a silent UNVERIFIABLE wall.

    A fresh server classifies before its socket listens (≈60 s measured), so
    a connection-refused is retried briefly with a named 'starting' detail;
    a wrong port still ends in the serve command, not a hang.
    """
    detail = "no attempt made"
    for attempt in range(attempts):
        ok, detail = _probe_once(base, timeout, env)
        if ok:
            return True, detail
        if "Connection refused" not in detail:
            return False, detail  # a real answer (401, bad reply): report it
        if attempt < attempts - 1:
            time.sleep(5)
    return False, f"engine not listening yet (still classifying?) — {detail}"


def _probe_once(base: str, timeout: float, env=None):
    """World identity check: one tools/list against an MCP HTTP endpoint.

    Returns (True, live-tool-count) when an MCP engine answers, else
    (False, detail). Used at TUI startup so a wrong port fails fast with the
    exact serve command instead of a silent UNVERIFIABLE wall.
    """
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
                       "params": {}}).encode()
    req = urllib.request.Request(base + "/mcp", data=body,
                                 headers={"Content-Type": "application/json",
                                          **auth_headers(env)})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            out = parse_ndjson(r.read().decode())
    except Exception as exc:
        return False, f"{type(exc).__name__}: {exc}"[:120]
    if out is None:
        return False, "no JSON-RPC reply in response body"
    if "error" in out:
        return False, str(out["error"])[:120]
    tools = (out.get("result") or {}).get("tools") or []
    return True, len(tools)


def _mcp(base: str, tool: str, args: dict | None = None, timeout: float = 8.0):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": tool, "arguments": args or {}}}).encode()
    req = urllib.request.Request(base + "/mcp", data=body,
                                 headers={"Content-Type": "application/json",
                                          **auth_headers()})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            out = parse_ndjson(r.read().decode())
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


def catalog(base: str = "http://127.0.0.1:19876") -> dict:
    """The honest answer to 'what can I do here?': the engine's own registry
    rows grouped by category, plus the live tool count. Read-only."""
    tools = _mcp(base, "physis.tools.list", {})
    if "error" in tools:
        return {"error": UNVERIFIABLE, "detail": tools.get("detail", ""),
                "categories": []}
    rows = tools.get("rows") or []
    categories: dict[str, list[dict]] = {}
    for row in rows:
        cat = row.get("category") or UNVERIFIABLE
        categories.setdefault(cat, []).append({
            "id": row.get("id"),
            "name": row.get("name"),
            "status": row.get("status"),
            "capabilities": row.get("capabilities") or [],
            "actions": row.get("actions") or [],
        })
    return {
        "live_tools": tools.get("live_tools"),
        "registry_rows": tools.get("count"),
        "note": tools.get("note"),
        "categories": [{"category": k, "entries": v}
                       for k, v in sorted(categories.items())],
    }
