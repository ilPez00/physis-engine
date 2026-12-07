#!/usr/bin/env python3
"""Headless interaction gate for the W3 panes lens: pin/pinned, compare,
independent. Prints one line per check and exits non-zero on any failure."""
import asyncio, json, subprocess, sys, time, urllib.request

import websockets

M = "machine:bccc90976fed437a83fdb578a91c0e10"
S = "service:bccc90976fed437a83fdb578a91c0e10:accounts-daemon.service"
I = "iface:bccc90976fed437a83fdb578a91c0e10:wlp3s0"
URL = f"http://127.0.0.1:8123/workbench/#lens=panes&sel={M},{S},{I}"
PORT = 9333

failures = []

def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + ((" :: " + detail) if detail and not ok else ""))
    if not ok:
        failures.append(name)

class CDP:
    def __init__(self, ws):
        self.ws = ws
        self.n = 0
        self.events = []

    async def call(self, method, params=None):
        self.n += 1
        ident = self.n
        await self.ws.send(json.dumps({"id": ident, "method": method, "params": params or {}}))
        while True:
            raw = await asyncio.wait_for(self.ws.recv(), timeout=30)
            msg = json.loads(raw)
            if msg.get("id") == ident:
                if "error" in msg:
                    raise RuntimeError(f"{method}: {msg['error']}")
                return msg.get("result", {})
            self.events.append(msg)

    async def js(self, expr):
        r = await self.call("Runtime.evaluate", {"expression": expr, "returnByValue": True, "awaitPromise": True})
        return r.get("result", {}).get("value")

async def main():
    chrome = subprocess.Popen([
        "chromium", "--headless=new", "--disable-gpu", "--no-sandbox",
        f"--remote-debugging-port={PORT}", "--user-data-dir=/tmp/cg-cdp",
        "--window-size=1600,1200", "about:blank",
    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        target = None
        for _ in range(80):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/json", timeout=1) as r:
                    rows = json.load(r)
                target = next((t for t in rows if t.get("type") == "page"), None)
                if target:
                    break
            except Exception:
                pass
            time.sleep(0.25)
        assert target, "devtools endpoint unavailable"

        async with websockets.connect(target["webSocketDebuggerUrl"], max_size=64 * 1024 * 1024) as ws:
            cdp = CDP(ws)
            await cdp.call("Runtime.enable")
            await cdp.call("Page.enable")
            await cdp.call("Page.navigate", {"url": URL})
            await asyncio.sleep(4)

            # a classified world (actors.json) needs the bearer token in the
            # page's key field before any /mcp call succeeds
            import os
            tok = os.environ.get("PHYSIS_TOKEN", "")
            if tok:
                await cdp.js("(() => { const t=document.querySelector('#token');"
                             "t.value=" + json.dumps(tok) + ";"
                             "t.dispatchEvent(new Event('change')); return !!t; })()")
                await asyncio.sleep(1)

            errors = [e for e in cdp.events
                      if e.get("method") == "Runtime.exceptionThrown"]
            check("no uncaught exceptions", not errors,
                  json.dumps(errors[:2]) if errors else "")

            bodies = await cdp.js(
                "[...document.querySelectorAll('[data-body]')].map(b => b.innerText.slice(0,80))")
            check("three panes render", isinstance(bodies, list) and len(bodies) == 3, repr(bodies))
            legend = await cdp.js("!!document.querySelector('[data-body=\"0\"] .legend')")
            check("graph pane drew nodes", legend is True, repr(bodies))
            check("table pane named objects", M in (bodies or ["", ""])[1], repr(bodies))
            check("text pane carried a packet", "OBJECT" in (bodies or ["", "", ""])[2], repr(bodies))
            revs = await cdp.js(
                "[...document.querySelectorAll('[data-rev]')].map(e => e.textContent)")
            check("all panes revision-pinned", isinstance(revs, list) and len(set(revs)) == 1
                  and revs[0].startswith("rev "), repr(revs))

            # pinned without a pin explains itself instead of inventing a pane
            await cdp.js("""(() => { const s=document.querySelector('[data-mode="0"]');
                s.value='pinned'; s.dispatchEvent(new Event('change')); return true; })()""")
            await asyncio.sleep(1.5)
            pinned = await cdp.js("document.querySelector('[data-body=\"0\"]').innerText")
            check("pinned refuses before a pin", "Pin a selection" in (pinned or ""), repr(pinned))

            # Pin the shared set, then the pinned pane renders that set
            await cdp.js("document.querySelector('[data-pin=\"0\"]').click(); true")
            await asyncio.sleep(3)
            pinned = await cdp.js("document.querySelector('[data-body=\"0\"]').innerText")
            pinned_legend = await cdp.js("!!document.querySelector('[data-body=\"0\"] .legend')")
            check("pinned renders the captured set", pinned_legend is True, repr(pinned))

            # compare shows both sides (same set right now: both present)
            await cdp.js("""(() => { const s=document.querySelector('[data-mode="0"]');
                s.value='compare'; s.dispatchEvent(new Event('change')); return true; })()""")
            await asyncio.sleep(3)
            sides = await cdp.js(
                "[...document.querySelectorAll('[data-body=\"0\"] [data-side]')].map(e => e.innerText.slice(0,40))")
            check("compare renders pinned and live", isinstance(sides, list) and len(sides) == 2,
                  repr(sides))

            # independent pane uses its own id, not the shared selection
            await cdp.js("""(() => { const s=document.querySelector('[data-mode="1"]');
                s.value='independent'; s.dispatchEvent(new Event('change')); return true; })()""")
            await asyncio.sleep(1)
            await cdp.js(f"""(() => {{ const i=document.querySelector('[data-own="1"]');
                i.value='{I}'; i.dispatchEvent(new Event('change')); return true; }})()""")
            await asyncio.sleep(2.5)
            indep = await cdp.js("document.querySelector('[data-body=\"1\"]').innerText")
            check("independent pane renders its own id",
                  I in (indep or "") and S not in (indep or ""), repr(indep))

            # cross-highlighting: clicking the table row moves the primary
            await cdp.js("""(() => { const s=document.querySelector('[data-mode="1"]');
                s.value='follow'; s.dispatchEvent(new Event('change')); return true; })()""")
            await asyncio.sleep(2.5)
            await cdp.js("""(() => { const row=document.querySelector('[data-body="1"] tr[data-subject]');
                row.click(); return true; })()""")
            await asyncio.sleep(2)
            primary = await cdp.js("document.querySelector('#status').innerText")
            hashv = await cdp.js("location.hash")
            check("row click sets the shared primary",
                  isinstance(hashv, str) and "subject=" in hashv, repr(hashv))

            errors = [e for e in cdp.events if e.get("method") == "Runtime.exceptionThrown"]
            check("still no uncaught exceptions", not errors,
                  json.dumps(errors[:2]) if errors else "")
    finally:
        chrome.terminate()
        try:
            chrome.wait(timeout=5)
        except Exception:
            chrome.kill()

    if failures:
        print("FAILURES:", ", ".join(failures))
        sys.exit(1)
    print("all pane-mode checks passed")

asyncio.run(main())
