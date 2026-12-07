#!/usr/bin/env python3
"""Dev server for apps/physis-ui: static files + /mcp reverse-proxied to a
running engine. Exists because the workbench calls MCP at location.origin,
and the engine embeds the UI at build time (include_str!), so editing HTML
needs a rebuild before the engine will serve it. With this proxy you edit
and reload — no cargo build.

    python3 apps/physis-ui/dev-serve.py [--port 8123] [--engine http://127.0.0.1:19876]

Then open http://127.0.0.1:<port>/<slug>/ e.g. /workbench/#catalog.
"""

from __future__ import annotations

import argparse
import urllib.error
import urllib.request
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent
# The retired-engine REST proxy on 19876 has no /mcp and a different world
# (docs/MCP_SURFACE.md); the default is the documented `physis serve --http`
# loopback port. Override with --engine when the engine lives elsewhere.
ENGINE = "http://127.0.0.1:18977"


class Handler(SimpleHTTPRequestHandler):
    engine = ENGINE

    def __init__(self, *a, **kw):
        super().__init__(*a, directory=str(ROOT), **kw)

    def do_POST(self):
        if not self.path.startswith("/mcp"):
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length)
        headers = {"Content-Type": self.headers.get("Content-Type",
                                                      "application/json")}
        # Authorization must be forwarded: a classified world refuses HTTP
        # without the actor token, and silently dropping it turned every call
        # into a 401 the page could not explain.
        auth = self.headers.get("Authorization")
        if auth:
            headers["Authorization"] = auth
        req = urllib.request.Request(
            self.engine + "/mcp", data=body, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                payload, status = r.read(), r.status
                ctype = r.headers.get("Content-Type", "application/json")
        except urllib.error.HTTPError as e:
            payload, status = e.read(), e.code
            ctype = e.headers.get("Content-Type", "text/plain")
        except Exception as e:
            payload = str(e).encode()
            status, ctype = 502, "text/plain"
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_OPTIONS(self):
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type, Authorization")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, fmt, *args):
        pass


def main():
    global ENGINE
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8123)
    ap.add_argument("--engine", default=ENGINE)
    args = ap.parse_args()
    ENGINE = args.engine.rstrip("/")
    Handler.engine = ENGINE
    ThreadingHTTPServer(("127.0.0.1", args.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
