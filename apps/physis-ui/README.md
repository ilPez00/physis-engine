# physis-ui — per-domain UI scaffold

One thin frontend per domain, all talking to the **same** engine
(`physis serve --http <host:port>`). The engine is the product; a UI is a
view. No domain gets its own copy of the observation log, the ontology, or
the containment filter.

## Shape

```
physis serve --http 127.0.0.1:8911 --path <world>   # one engine, many UIs
open http://127.0.0.1:8911/ui/industrial            # domain view A (served by the engine)
open apps/physis-ui/osint/index.html                # domain view B (from disk, still works)
```

The UI pages ship **embedded in the engine binary** (`include_str!` in
`crates/physis-mcp/src/transport.rs`) as a fallback, but they are clients,
not part of the release loop: when a UI tree exists on disk —
`PHYSIS_UI_DIR` explicitly, or `<world>/apps/physis-ui` (i.e. serving a
world inside the physis checkout) — the disk page is served per request.
Edit a page → refresh the browser: live. No rebuild, no restart. Three
ways to launch, all client-server, all the same engine:

1. engine-served: `physis serve --http 127.0.0.1:8911 --path .` → open
   `http://127.0.0.1:8911/ui/<domain>` (same-origin, live-edit disk pages)
2. any static server / file:// (needs the engine's CORS): open the HTML
   directly, point Engine URL at the engine port
3. world without a UI tree: embedded copies keep `/ui/<domain>` working

Each UI is a static HTML page that speaks MCP JSON-RPC over HTTP to the
engine. It never reads the store directly. Clearance is passed per request
via the `physis.compile` tool's `clearance` field (see
`crates/physis-search/src/context.rs`), so a restricted object cannot leak
into a UI that lacks the clearance.

## Why not one giant UI

The HUD already has 22 tabs. A per-domain UI keeps each view small enough to
reason about and lets a shop-floor screen show only the domain it cares
about, while the engine (and its receipts) stay shared.

## Status

Seven domains: industrial, osint, compliance, cyber, health, distribution,
**ops**. The distribution view is the EGLO-style demo: a god's-eye map fed by
`adapters/distribution` (`physis-distribution <fixture> --path <world>`),
ranking store visits by evidence (open opportunity × visit recency), showing
receipts (log seq + class) per row, and hiding restricted accounts behind the
clearance the caller selects.
The **ops** view is the industrial/management/logistics console: real
OpenStreetMap tiles (MapLibre) with an offline schematic fallback, the
ingestion-pipeline table (`physis.pipelines`), meter/logistics KPIs derived
from the log, a deterministic route proposal (`physis.route`), an as-of
timeline (`physis.changes until_seq`) and append-only corrections
(`physis.remember`).
Same-origin serving + CORS both verified live; JSON-RPC errors surface in
the status line; buttons show a busy state; empty results show a
placeholder row. Next concrete work: swap in real adapter feeds when a
buyer's source is on the bench.