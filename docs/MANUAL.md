# Physis — usage manual

Everything below is a command that runs, not a promise. Version line:
`physis --version`. The engine is one binary; the worlds are plain directories;
the log is append-only JSONL.

## 1. Concepts in ninety seconds

- **Observation** — one row in `<world>/.physis-next/observations.jsonl`:
  `seq`, `at`, `source`, `subject`, `body`, `props`. `seq` is the address every
  claim cites; history is never rewritten.
- **World** — a directory. `--path <world>` names it; `.physis-next/` holds the
  store and cache.
- **Entity** — a folded view over observations (`store:s003`, `file:src/lib.rs`).
  The fold is per source; an unknown shape stays a row, not an entity.
- **Derivation** — deterministic code over the snapshot (`physis cost`,
  `physis route`, logistics relations). Nothing is inferred by a model.
- **Abstention** — a missing fact yields `INCONCLUSIVE` / `UNVERIFIABLE`,
  never a zero.
- **Containment** — `class:` prop (`public|internal|restricted|secret`) plus a
  caller clearance; withheld rows are counted, not silently dropped.

## 2. First contact with a codebase

```bash
physis observe .                       # incremental; safe to re-run
physis query "what depends on compile_context?"
physis context crates/physis-search/src/context.rs --budget 800
physis compile "clearance filter" --path . --budget 800
physis diff HEAD~1
physis architecture
```

`physis compile` prints per-candidate strategy/score/reason and budget accounting.
The default budget measures heuristic assembled-content units, not complete MCP
responses, provider tokens or API bills. Use a command's `--help` to check its
machine-readable output options.

## 2.1 Dependency support and its limits

Run `physis observe .` first, then connect an MCP client to
`physis serve --stdio --path .`. These examples are MCP `tools/call` parameters,
not new CLI verbs. They assume an observed `src/lib.rs` containing functions `a`
and `c`; replace the IDs with entities from your own world. Unknown sources are
refused.

Read-only dependency inspection:

```json
{
  "name": "physis.semantic.transitive_closure",
  "arguments": {
    "predicate": "CALLS",
    "source": "symbol:src/lib.rs::a",
    "target": "symbol:src/lib.rs::c",
    "limit": 50
  }
}
```

Source-scoped inference accepts only `CALLS` and `DEPENDS_ON`; it does not make
support, contradiction or similarity transitive. The response separates observed
edges from derived dependency assertions and cites premise observation sequences.
Even when traversing `CALLS`, the derived assertion predicate is `DEPENDS_ON`;
the response's `predicate` and `rule` identify the traversed relation. This is
dependency-path evidence, not proof of a direct call or actual runtime execution.

Node, depth, row and proof limits are explicit in the response. More than 4096
current edges of the traversed predicate is refused, not silently truncated.
The count covers that predicate across the snapshot, not only reachable edges.
Inspect `truncated`,
`limits` and per-explanation truncation before treating a packet as complete.
Omitting both `source` and `target` selects a different global pair-sample mode
without per-pair justifications; an explicitly empty source is not that mode.
That legacy mode computes mechanical reachability for any parsed predicate;
the source-scoped `CALLS`/`DEPENDS_ON` restriction does not apply there. Its pairs
are not evidence that an arbitrary relation is logically transitive. Use the
source-scoped interface for declared dependency inspection.

Persisted query tracking **writes a checkpoint** to the observation log:

```json
{
  "name": "physis.semantic.track",
  "arguments": {
    "source": "symbol:src/lib.rs::a",
    "predicate": "CALLS",
    "limit": 50
  }
}
```

The checkpoint is a computational receipt, not an observation of an inferred
fact. Returned tracking fields distinguish reused computation, changed edges,
retractions and unknown prior state. Previous checkpoints are revalidated against
their observation prefix; a changed log requires reloading before tracking.
An invalid prior checkpoint must not turn absence into a reported retraction.

The in-memory `TruthMaintenance` mechanism preserves alternative support: losing
one premise need not invalidate a conclusion; losing its last support propagates
to dependents, and reassertion can restore the chain. `Retracted`/`Unknown` are
not `Refuted`. This is distinct from runtime tracking, which conservatively
recomputes an affected source query rather than maintaining every conclusion
incrementally. In-memory support history retains at most 256 changes; it is not
an unlimited immutable audit trail or a complete ATMS.

From the repository root, `bash scripts/demo-tms-support.sh` runs the reasoning
suite and both runtime semantic integration targets. See the
[regression fixture](../crates/physis-reasoning/tests/semantic_regressions.rs),
[tracking tests](../crates/physis-runtime/tests/semantic_tracking.rs) and
[receipt board](../research/loops/results/reference-harvest/README.md).
Neither provenance nor a passing fixture establishes causal validity, regulatory
compliance or physical safety.

## 3. Domain data: distribution (EGLO-style)

Fixture-driven adapter, read-only, out-of-workspace crate:

```bash
cargo build --manifest-path adapters/distribution/Cargo.toml
physis-distribution fixture.json  # output of generate_eglo.py --path /tmp/eglo
# appended 147 observations (64 stores, 5 reps, 57 visits, 12 skus, 8 field gaps)
```

`--strict` exits 2 when any store row misses a declared field. Gaps are still
recorded as `gap:<store>:<field>` observations — an absent field is evidence
about the export, not a zero.

Other adapters follow the same shape: `modbus`, `logistics`, `flights`,
`vessels`, `satellites`, `quakes`, `fires`, `cameras`, `sanctions`, `cyber`,
`moonraker`. A multi-source world is just several ingest commands into one
`--path`.

## 4. Asking operational questions

```bash
physis query   --path <world> "store"                 # entities
physis route   --path <world> --rep r1 --max-stops 6  # proposal, HEURISTIC
#   v2: --day-start 08:00 --day-end 18:00 --service-min 30
#   respects store opening windows, waits for opening, flags LATE,
#   reports stops that do not fit the day as "unplaced".
physis cost    --path <world> --tariff 0.25           # abstains without meter/tariff
physis forecast --path <world> --tariff 0.25 --horizon-hours 24 \
  --verify-against <after-state-world>                # rung ladder + recorded verdict
```

Over MCP (`physis serve --stdio --path <world>` or `--http host:port`):

| tool | answers |
|---|---|
| `physis.pipelines` | what sources fed the world, how much, when last |
| `physis.changes` | rows since seq, `until_seq` as-of, `clearance`, `include_props`, `ref`, `supersedes` |
| `physis.route` | proposed day for one rep |
| `physis.context_stats` | bounded context packet, budget + clearance |
| `physis.release` | Airlock release (append-only, actor + reason) |
| `physis.remember` | append a correction note (optional `subject`, `supersedes`) |
| `physis.pipeline.expect` | record the cadence + owner a source is held to; pipelines derives STALE |
| `physis.subject` (CLI `physis subject`) | provenance chain for one id: rows, corrections, superseded-by |

## 4.1 Typed corrections and effective values

A correction can set declared fields; the row stays, the value moves.

```bash
# over MCP
tools/call physis.remember { text: "recount", actor: "field-demo",
  outcome: "success", subject: "store:s003", supersedes: 19,
  fields: { sales_90d: 6100, last_visit_days: 0 } }

physis values store:s003 --path <world>            # effective values + provenance
physis values store:s003 --until-seq 100            # value as of an earlier seq
```

`physis values` merges the latest base observation with `set:<field>` props
from corrections newer than it, in log order. The UI does the same against
the timeline slider, so "what was true at T" and "what is true now" differ by
rows, not by edits.

## 4.2 Provenance chain and audit packets

```bash
physis subject store:s003 --path /srv/eglo          # rows + corrections + SUPERSEDED by
physis packet --path /srv/eglo --out /tmp/pkt      # observations window + manifest (sha256)
physis packet-verify /tmp/pkt                       # re-hash, parse every row, exit 1 on mismatch
```

A packet answers "what was recorded, when, by which source"; the hash fixes
the bytes, not the interpretation. Hand it to a reviewer with
`packet-verify` and they can check it offline.

## 4.3 CSV imports (real exports)

```bash
physis-distribution --csv export.csv --map columns.json --path /srv/eglo --strict
```

`columns.json` names the columns (`store_id`, `name`, `city`, `lat`, `lon`,
optional `rep`, `sales_90d`, `potential_90d`, `last_visit_days`,
`outdoor_led_pct`, `class`, `delimiter`). Numbers accept Italian style
(`16.000,00`); ambiguous grouping (`5.200`) abstains and becomes a `gap:`
receipt instead of a guess. Sample: `adapters/distribution/fixtures/eglo-export-sample.csv`
+ `eglo-export-map.json`.

## 4.4 Identity, read audit and contract enforcement

`<world>/.physis-next/actors.json` (mode 600) maps bearer tokens to actors:

```json
{ "tok-alice": { "actor": "alice", "clearance": "restricted" },
  "tok-bob":   { "actor": "bob",   "clearance": "public" } }
```

When the file exists, every MCP POST needs a matching token and the caller's
`clearance` argument is capped to the actor's level (a request for more is
rewritten down, never up). `PHYSIS_AUDIT=1` makes a query that withheld rows
append a `read:<clearance>` observation carrying `actor`, `actor_rank`,
`source`, window and withheld count.

`physis.pipeline.enforce` turns a broken ingestion contract into work: one
open task per late source (`stale-<source>`), idempotent, closed with
`physis.task.plan status=done`.

The HTTP server caches the loaded world between requests and invalidates on
the store's length/mtime, so read bursts are cheap and a write is visible on
the next request.

## 4.5 Pipeline expectations (engine-side staleness)

```bash
tools/call physis.pipeline.expect { source: "distribution", cadence_h: 24, owner: "ops-eglo" }
tools/call physis.pipelines {}
# → rows carry age_h, expected_cadence_h, owner, stale (derived)
```

The expectation is an observation; the verdict is derived. A UI cannot
disagree with the engine about whether a source is late.

## 4.6 Editable graph, ontology surgery and the agent box

- `/ui/graph` promotes asserted links: `physis.ontology.promote` refuses unless
  both endpoint kinds are declared, then writes the relation and records an
  `ontology-change` observation. **Proposals** (`physis.ontology.proposals`)
  group repeated asserted labels by (verb, kinds) and show a schema diff; once
  the same claim repeats (default 2×), the graph offers `accept`, which writes
  the relation and records the evidence seqs. Vocabulary grows from usage, and
  the growth is a receipt.
- `physis.ontology.edit {op:"add_entity"|"add_relation", …}` edits
  `<world>/.physis/ontology.json`; the schema is validated first and refused if
  it fails its own checks. This governs checks/export, not folded edge
  derivation (the kernel's typed vocabulary stays closed by design).
- **Agent box** (ops header): writes when the line is a command —
  `set <subject> field=value …`, `visit <store>`, `price <sku> <€> [disc%]`,
  `fuel <€/l>`, `link <from> <to> [label]`, `task <text> [#store] [@assignee]`,
  `note <text>`, `proposals`, `promote <label>` — otherwise it is a
  deterministic `physis.query`. Every write is an appended observation with its
  seq in the answer.

## 4.7 Series, goals and scoring

```bash
tools/call physis.series.put { subject:"store:s001", period:"2026-W01",
                               kpi:"units", value:110, at:"2026-01-01" }
physis series store:s001 --path <world> --window 13   # values + step deltas
tools/call physis.series { subject:"store:s001" }
```

A series is one observation per (subject, period); `at` can be backdated while
`seq` stays append order. Below 8 periods the answer is
`insufficient-history`, never a scaled estimate. The Plan GUI draws the bars
with per-step deltas.

## 4.8 Events and attribution

```bash
tools/call physis.event.put { subject:"store:s001", kind:"price-change",
                              text:"street price up 7%", at:"2026-01-10" }
tools/call physis.attribution { subject:"store:s001", lag_days:30 }
physis attribute store:s001 --path <world> [--lag-days 30]
```

Events carry their real `at`. Attribution explains a series drop only by dated
events on the same subject inside the window ± lag; with no event the verdict
is **unattributed**, never a guessed cause. Other verdicts: `no-drop`,
`insufficient-history`.

## 4.9 Goals and scoring

```bash
tools/call physis.goal.set { subject:"store:s001", kpi:"sales_90d",
                             target:10350, floor:9000 }
tools/call physis.score {}
```

Goals are `goal:<kpi>:<subject>` observations (append-only; a changed target is
a new row). `physis.score` derives `met | at-risk | missed | unknown`; actuals
come from effective values, so corrections count. A missing actual is
`unknown`, never `missed`. The Plan GUI renders the same table.

## 4.10 Plan receipts and verification

```bash
physis route <world> --rep r1 --record            # writes plan:<ms> (objective,
                                                  # constraints, expected visits,
                                                  # expected opportunity, hash)
physis act-verify <plan-id> --from <plan-world> --path <after-world>
# met | under | over | unverifiable (missing values are unverifiable, not under)
```

The verdict is appended as `plan-verdict:<plan-id>` with expected/actual and the
tolerance, so calibration is queryable later. The Plan GUI lists recorded plans.

## 4.11 Operators — declared feasibility

```bash
tools/call physis.operator.put { name:"reallocate_stock", subject:"store:s001",
  preconditions:["sales_90d >= 1000", "stock_units >= 10"],
  cost_eur:42.5, lead_days:3, authority:"sales-lead", reversible:true }
tools/call physis.operator.preview { name:"reallocate_stock" }
```

Preconditions are `field op value` (`>= <= > < ==`), evaluated against
effective values (corrections count). Verdicts: `feasible | blocked |
unverifiable`; a missing field is unverifiable, never a pass. The preview
returns cost, lead time, authority and reversibility with any blocker named.
The Plan GUI lists declared operators and runs a preview per operator.

## 4.12 Calibration

```bash
physis accuracy --path <world> [--since-seq N]
tools/call physis.accuracy {}
```

Aggregates recorded `plan-verdict:` rows: met / under / over counts,
unverifiable counted separately, met rate over scored verdicts. `INCONCLUSIVE`
when nothing has been scored — a planner that is never scored stays bad
invisibly, so this number is the point.

## 4.13 Number quality

```bash
tools/call physis.confidence { subject:"store:s001" }
# method=reported precision=exact as_of=2026-09-30 tier=medium
```

Rows that carry numbers declare `as_of` (when the fact was true), `method`
(measured|reported|modelled|negotiated|estimate) and `precision`
(exact|band|rounded). `physis.confidence` reports the worst declared tier for a
subject; missing props are `unknown`, never assumed exact. The catalogue shows
the chip per SKU; the Plan page has a quality check.

## 4.14 Cache economics

```bash
tools/call physis.context_stats { query:"…", record_receipt:true }
tools/call physis.cache_economics {}
```

Receipts (W1) carry selected/saved token estimates and hit flags; the
economics tool aggregates runs, cache hits, hit rate, saved tokens and
invalidations. Numbers are heuristic estimates, labelled as such — never
provider billing. Settings shows the same card.

## 4.15 Bitemporal questions and actor tokens

```bash
physis as-of "store" /srv/eglo --until-seq 120     # world as it stood then
```

`physis.as_of` rebuilds the snapshot from the log prefix (entities, edges,
answers), then restores the live snapshot — a time-argument read, not a fork.
`physis values <id> [--until-seq N]` (CLI) and `physis.values` (MCP) give the
effective declared fields for **any** subject — stores, SKUs, staff,
parameters — with the seq that supplied each value. The People and Catalogue
consoles apply the same corrections to what they display.
`physis packet --query "…"` records the question a packet answers.

Actors (tokens → identity + clearance) are managed without hand-editing:
`physis.actor.manage {op:"list"|"add"|"rotate"|"remove"}` writes
`.physis-next/actors.json` (mode 600) and returns a new token exactly once.
The Settings UI exposes the same add/list flow.

## 4.8 Editable graph and in-engine terminal

- `/ui/graph`: editable knowledge graph. Solid edges are derived (rep→store,
  store→sku, store→staff); dashed yellow edges are user-asserted links
  (`physis.link.assert`) — labelled as assertions, never folded into typed
  relations. Open gaps (declared fields missing) are listed with a `fill`
  action that opens the node editor; edits append corrections.
- `/ui/code`: harness probe (`physis.harness.list`) + terminal
  (`physis.terminal.run`). The terminal is argv-only, bubblewrap-confined by the
  same sandbox as `physis terminal --execute` (refusal without it — no
  unconfined fallback), needs `PHYSIS_ALLOW_TERMINAL=1`, and logs every command
  as `run:<argv>` with its exit code (output never enters the log). Confinement
  makes "root shell on the box" no longer the right description: the process
  runs in a namespace without host network, but treat the opt-in gate as the
  trust boundary.

## 5. UIs (thin clients over the engine)

```bash
physis serve --http 127.0.0.1:8911 --path <world>
# then
http://127.0.0.1:8911/ui/ops            # industrial · management · logistics console
http://127.0.0.1:8911/ui/distribution   # god's-eye store map
http://127.0.0.1:8911/ui/industrial     # machine world
http://127.0.0.1:8911/ui/osint          # flights/vessels/satellites/quakes/fires/cameras
http://127.0.0.1:8911/ui/compliance     # sanctions
http://127.0.0.1:8911/ui/cyber          # hosts/ports/CVEs
http://127.0.0.1:8911/ui/health         # Phase-4 scaffold (partner-gated)
```

Pages are disk-first: edit `apps/physis-ui/<domain>/index.html`, refresh, no
rebuild; the binary keeps an embedded copy for worlds without a UI tree.
The ops console uses real OpenStreetMap tiles via MapLibre and falls back to a
canvas schematic offline, labelled as such.

## 6. Containment and releases

```bash
physis compile "src/lib.rs" --path <world> --budget 800 --clearance public
# CANDIDATES: 0 ...  withheld
physis release file:src/lib.rs --reason "public demo" --to public --path <world>
physis compile "src/lib.rs" --path <world> --budget 800 --clearance public
# CANDIDATES: 1
```

`physis.changes --clearance internal` returns withheld counts per query; a
restricted store disappears at public clearance and the count says how many.
This is a filter with receipts, not authentication — see the plan's P2.

## 7. Timeline and corrections (append-only)

- `physis.changes --until_seq N` replays the log up to `N`: what was known then.
- Corrections are new rows. Never edits:

```bash
# over MCP
tools/call physis.remember { text: "recount: 12 fixtures on shelf",
  actor: "field-demo", outcome: "success", subject: "store:s003", supersedes: 19 }
```

The old row stays; `supersedes` points at it; the UI shows both. Recall is a
fold over that pointer, not a rewrite:

- `physis.recall` (and `physis memory`) returns **current state** by default. A
  note that a later note names in `supersedes` is history and is withheld; the
  response counts it in `superseded_hidden`.
- `history: true` (MCP) / `--history` (CLI) returns the full lineage, with
  `superseded_by` naming the successors.
- Two successors of the same predecessor are **both** returned and each carries
  `conflicts_with`. The fold never resolves that by recency: a later append is
  not automatically the truth.
- The write path refuses a `supersedes` that does not name a recorded note, and
  reports `supersedes_conflict` when the predecessor already had a successor.
- `as_of: N` (MCP) / `--as-of N` (CLI) reads the same fold at a transaction-time
  cut: observations after `N`, including successor pointers, are invisible. The
  response echoes `as_of` and `head_seq`, so a cut beyond the head is visible as
  such rather than silently clamped. This is what recall returned then, not what
  was true then — validity lives on relations, not notes.
- `physis.note_conflicts` (MCP) scans free-text notes and returns **candidate**
  pairs for a person to judge, report-only. A pair needs shared rare subject
  words plus a concrete signal: a differing number, a differing unit with the
  same number, a negation asymmetry, a differing modality, or an antonym.
  Revision chains are skipped, because a revision is not a conflict. This is not
  `physis.contradictions` (stored hypotheses) and it does not extract structured
  claims; `truncated` means the cap was reached, not that no more exist.

The remaining gap is an explicit adjudication record (who resolved a conflict,
under which policy, citing what); recall can show the conflict and the lineage,
but it does not yet record a resolution.

## 8. Workflows

### 8.1 EGLO weekly operations loop

```bash
# 1. Export from ERP/CRM to the fixture schema (or use the sample generator)
python3 adapters/distribution/fixtures/generate_eglo.py > /tmp/q3.json

# 2. Ingest into the ops world; strict stops on malformed rows
physis-distribution /tmp/q3.json --path /srv/eglo --strict

# 3. Serve the console and work the day
physis serve --http 127.0.0.1:8911 --path /srv/eglo

# 4. In the console: check Integrity gaps, raise tasks for stale sources,
#    plan a route, then append corrections after visits.
# 5. Export the audit packet (plan P2) and hand it up the chain.
```

### 8.2 Agent context on a codebase

```bash
physis observe .
physis compile "the clearance filter" --path . --budget 800     # packet + receipts
physis.context_stats over MCP for tools/agents; same numbers as CLI/HUD
```

### 8.3 Provenance of a number

```bash
physis query --path <world> "store"            # entity ids
# then, in the UI or changes: seq of the row that produced the value
# reproducibility: run the same command twice; no new seq, no new number
```

### 8.4 Energy forecast with verification

```bash
physis forecast /world --tariff 0.25 --horizon-hours 24
# later, with a measured after-state world:
physis forecast /world --tariff 0.25 --horizon-hours 24 --verify-against /after
# VERIFIED / REFUTED / UNVERIFIABLE, rungs printed, verdict appended to the log
```

### 8.5 Air-gapped containment

```bash
physis serve --http 127.0.0.1:8911 --path /srv/secret-world
# every row carries class; lower-clearance callers get counts, not content
```

### 8.6 Terminal surfaces against a classified world (physis-tui / gate)

The TUI and its headless gate speak MCP over HTTP and honour the actor
mechanism: put one token from `<world>/.physis-next/actors.json` in
`PHYSIS_TOKEN` and every call carries `Authorization: Bearer` (clearance is
capped to the actor's level, never raised):

```bash
PHYSIS_TOKEN=tok-gate python3 apps/physis-tui/tui.py --http http://127.0.0.1:18977
PHYSIS_TOKEN=tok-gate python3 apps/physis-tui/gate.py --http http://127.0.0.1:18977
```

Without the variable the calls go unsigned and a classified world answers
with the honest 401 — never a blank pane. First start is slow: the engine
classifies before the socket listens (≈60 s measured), so the TUI's startup
probe retries instead of failing fast on a warming server.

## 9. Remote access

```bash
physis-web my-machine            # tunnel + browser (engine auto-started)
physis-remote my-machine         # X11 egui window (needs sshd X11Forwarding)
```

Details: `docs/REMOTE_GUI.md`.

## 10. Gates and evidence

```bash
cargo fmt --all -- --check
cargo test
bash scripts/research-loop.sh          # PASS/FAIL/UNVERIFIABLE per machine card
```

Receipts land in `research/loops/results/`. The loop never folds
UNVERIFIABLE into PASS.

## 11. Troubleshooting

- `401 physis: bearer token required or wrong` from `/mcp`: the engine runs
  with `PHYSIS_TOKEN` set. Put the token in the UI header field (ops console)
  or send `Authorization: Bearer <token>`; page loads stay open, MCP calls do
  not. One token, one gate — not RBAC.
- `values` prints `none` for a field: the export said `none` (abstention), not zero.
- `snapshot cache not written` on an empty world: harmless; observe first.
- `unknown tool` from MCP: declared-but-unrouted tool is a server bug; check
  the area module's `handles()`.
- `/ui/*` 404: the binary predates the page or the world has no UI tree; the
  embedded copy ships in the binary since 1.8.8.
- Route says `skipped (no coords)`: the export lacks latitude/longitude; it is
  counted, not guessed.
- Port 8799 is taken on some hosts (memd); the UIs default to 8911.
