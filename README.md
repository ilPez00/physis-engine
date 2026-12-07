# physis-next

> **Benchmark scoreboard** (pre-registered, mechanically scored, failures published): [physis-evidence/benchmark/scoreboard.html](https://github.com/ilPez00/physis-evidence/blob/main/benchmark/scoreboard.html)

**Compute against the world.** Physis builds one typed world model of your
codebase — Rust symbols, call edges and imports (plus file/symbol/source for TS/JS/Python), observed with provenance.
The code world is the proxy for the real world: the same observation → world →
lens → context → action → delta loop that models a repository models any
reality — assets, sensors, processes, people. Context is compiled under a hard
budget with receipts: why every object made the cut, before any model sees it.
Zero parameters at sub-0.1 ms. The model is a replaceable peripheral, and it
abstains rather than guesses. Offline on the verdict path (strace-verified for `physis q`);
model escalation is opt-in per call.

One product. All parts sellable. Engine, HUD, native MCP, Context MCP,
platform, and reality audit are tiers and surfaces of the same world model —
not separate products, not a free/paid split.

The graph describes what the configured observers can resolve, not every
possible runtime call. Context receipts explain selection under a hard heuristic
content budget; that budget is not a count of complete model requests or a
guarantee of lower API bills.

Release version: **1.10.0** (`physis --version`). [Build, verify and install](RELEASE.md). Usage manual and sample workflows: [the manual](docs/MANUAL.md).

## Current scope and verification

- **Code investigation:** observed definitions, relations, provenance and bounded
  context help navigate a repository. Parser coverage, freshness and ambiguity
  still matter; see the release notes and the [manual](docs/MANUAL.md).
- **Support tracking:** existing `TruthMaintenance` supports alternative
  justifications, loss-of-support propagation, cycle rejection and bounded
  explanations. Persisted runtime tracking recomputes affected source queries;
  it is not fine-grained per-conclusion maintenance or a complete ATMS.
- **Evidence boundaries:** provenance identifies recorded premises, not their
  real-world truth. Industrial diagnostics, causal validity, regulated decisions
  and physical safety are application hypotheses, not certified integrations.
- **Private integration, 2026-11-10:** cache temporary-file safety, bounded
  controller admission and TMS characterization landed in PR #41. The
  [receipt board](research/loops/results/reference-harvest/README.md) distinguishes
  source inspection, compiled negative controls, local gates and successful CI.
  No broader operator scheduler or request-only GUI feature was activated.

The archived deterministic-tier bench below reports **zero model parameters**
and p50 0.000–0.056 ms on its measured tasks. Those are fixture measurements,
not a general latency guarantee. The decision cascade can abstain when no
candidate clears its threshold; that is not proof that a selected action is safe.

Other measured mechanisms and their limits:

- **Cache-stable prefixes** — byte-stable prompt prefixes can enable provider
  cache hits. The archived DeepSeek/gateway session measured 87.82% cache hits
  (4.1× cheaper input at that configuration's prices), not a universal saving or
  competitive comparison. The full record, including protocols that returned a
  **loss**, is
  [`docs/TOKEN_SAVINGS.md`](docs/TOKEN_SAVINGS.md).
- **Reversible file actions** — the `physis act` workflow supports stage,
  preview, execute and undo; rollback refuses files changed outside the action.
  This does not make every write path reversible or confer execution authority.

Examples and archived measurements:

```bash
# shock 1 — abstention: nothing clears the threshold, nothing is selected
./target/release/physis decide "restart k3s" "redeploy k3s" \
    --state "service(k3s)=running, ssh_latency=4300ms"

# shock 2 — bench: the deterministic tier, zero parameters
python3 -c "
import json
for t in json.load(open('experiments/cognition/results/system_one_bench.json'))['tasks']:
    if t['arm']=='A deterministic' and t['n']:
        print(f\"{t['name']:24} {t['n']:>3}  acc {t['accuracy']:.3f}  ECE {t['ece']:.3f}  p50 {t['p50_ms']:.3f} ms\")"

# shock 3 — offline: zero network syscalls (requires strace; see Prove it)
strace -f -e trace=network ./target/release/physis q "what is physis" 2>&1 | grep -c 'connect('
```

## Prove it

**Abstention** — the cascade escalates, then abstains rather than guesses:

```bash
./target/release/physis decide "restart k3s" "redeploy k3s" \
    --state "service(k3s)=running, ssh_latency=4300ms"
```

```text
STATE
  5d77c15f336a77a6
CANDIDATES
  restart k3s — p=0.000
  redeploy k3s — p=0.000
SELECTED
  (none)
BACKEND
  deterministic:transitions
CONFIDENCE
  0.000
ESCALATED
  true
ESCALATION PATH
  deterministic:compiled
  deterministic:transitions
```

**Bench** — the committed receipt (`experiments/cognition/results/system_one_bench.json`),
tabulated by the command above:

```text
intent_classification     20  acc 1.000  ECE 0.000  p50 0.000 ms
tool_routing              15  acc 0.933  ECE 0.000  p50 0.009 ms
command_selection        108  acc 0.991  ECE 0.058  p50 0.056 ms
```

**Offline** — `strace -f -e trace=network ./target/release/physis q "what is
physis" 2>&1 | grep -c 'connect('` → **0** (no `socket(` either), with the
tracer verified active and a positive control through the same pipeline
(`curl --max-time 2 http://127.0.0.1:1`) reporting **3**. No accounts, no
network, no model on the decision path by default.

## Try it (30 seconds)

Build the binaries with `cargo build --release -p physis-cli -p physis-hud`
if they are not already available in `target/release/`. The demo is a
self-contained fixture, writing nothing in this checkout:

```bash
./target/release/physis demo
```

One entry point for everything else (interactive menu or `--run`):

```bash
bash scripts/physis-launcher.sh            # numbered menu: world, claims,
                                            # wallet, memory, federate, HUD,
                                            # overlay, demos, acceptance
bash scripts/physis-launcher.sh --list     # action names
bash scripts/physis-launcher.sh --run health
```

## Note → claim draft (a person fills what is true)

A remembered note is prose; the gate needs `source PREDICATE target` triples.
The bridge is a **draft**, not an extraction:

```bash
bash scripts/physis-launcher.sh --run note-claims -- <note-seq>
# or directly:
physis wallet draft <note-seq> --out draft.claims --path .
```

The output is a claims file where **every line is a comment**: it names the
note verbatim, its subject (`note:<actor>:<outcome>`), and each repo path the
note cites — nothing else is asserted. No LLM is in the path, no candidate
predicate is guessed: an invented triple is exactly the class of silent
inference the claim gate refuses, so the draft refuses too. You fill each
commented line and re-seal. Cited-path extraction handles `file.rs::method`
and `file.rs:12` shapes (stripping the symbol suffix so both cite the same
file, deduplicated).

Fresh transcript (v1.8.4, 2026-10-23; revision hashes are content-derived and
change between runs, the counts and the verdicts do not):

```text
physis demo — change the world, deterministically

stage 1 — OBSERVE
   85 entities, 119 relations
   revision: 062b384

stage 2 — ASK
   goal: "change timeout handling without breaking callers"
   focus: symbol:src/client.rs::request

stage 3 — PLAN FROM THE WORLD
   callers: 4 (send_a, send_b, send_c, main) — CALLS …::request
   tests: 3 (request_test_a, request_test_b, request_test_c) — CALLS …::request
   depends on: symbol:src/client.rs::retry, symbol:src/client.rs::timeout, symbol:src/client.rs::metrics, symbol:src/client.rs::log
   context packet: 326/800 tok · random-projection · semantic: false

stage 4 — ACT (canonical write path)
   edit src/client.rs: rename timeout → deadline
   wrote file:src/client.rs (1182 bytes) → +15 observations, revision 274714e
   added symbols: ["deadline"]
   removed symbols: ["timeout"]

stage 5 — RE-OBSERVE
   revision: 274714e
   +1 file:src/client.rs --DEFINES--> symbol:src/client.rs::deadline
   +1 symbol:src/client.rs::request --CALLS--> symbol:src/client.rs::deadline
   -1 file:src/client.rs --DEFINES--> symbol:src/client.rs::timeout
   -1 symbol:src/client.rs::request --CALLS--> symbol:src/client.rs::timeout

stage 6 — VERIFY
   [PASS] request CALLS deadline (change applied)
   [PASS] request CALLS retry (behavior preserved)
   [PASS] request CALLS metrics (behavior preserved)
   [PASS] request CALLS log (behavior preserved)
   [PASS] request no longer CALLS timeout (old path removed)
   [PASS] send_a still CALLS request (public API unchanged)
   [PASS] request_test_a still CALLS request (tests still cover target)
   project tests (executed: cargo test)
   baseline: pass — test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
   after: pass — test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
   constraint: PASS · blast radius: NONE · tests: PASS

stage 7 — MEMORY
   remembered in revision 274714e
     210 world write|src/client.rs bytes:1182
     225 memory memory:demo.274714e text=physis demo · outcome=renamed timeout→deadline in src/client.rs; constraint=PASS

   world left at /tmp/physis-demo-1612454
```

The current demo also checks that the written timer call uses the configured
timeout expression, prints selected context IDs and compiler reasons, and
reports eight checks. That source check does not prove wall-clock timeout
behavior: `Timer::expired()` remains a fixture stub. The archived transcript
above records the earlier rename-only behavior.

`tok` is a heuristic content unit, not model tokens, the complete MCP
response or an API bill. The embedder is a lexical hasher and says so (`semantic: false`).

The compile output is the point — run it against the world the demo just
left behind (the path is per-run; use the one yours prints):

```bash
./target/release/physis compile "what calls request and what breaks if it changes" \
    --path /tmp/physis-demo-1612454 --budget 800
```

```text
QUERY: what calls request and what breaks if it changes
BUDGET: 800 tok (hard) · selected 338 / 800 tok · utilization 42.2%
[██████████░░░░░░░░░░░░░░]
CANDIDATES: 16 objects / 338 tok · selected 16 · dropped 0 tok (0.0% removed)
STRATEGIES: bm25 + graph · duplicates: 0 · truncated: false
EMBEDDER: random-projection (semantic: false) — reduction is a retrieval figure, not a cost saving
CACHE: miss

SELECTED
  [symbol] symbol:src/client.rs::Request — rank 0 (fused 0.033)
  [file] file:src/client.rs — rank 1 (fused 0.030)
  [symbol] symbol:src/client.rs::request — rank 2 (fused 0.016)
  [file] file:examples/demo.rs — rank 3 (fused 0.016)
  [test] test:src/client.rs::request_test_a — rank 4 (fused 0.016)
  [symbol] symbol:src/client.rs::request_test_a — rank 5 (fused 0.016)
  [test] test:src/client.rs::request_test_b — rank 6 (fused 0.016)
  [symbol] symbol:src/client.rs::request_test_b — rank 7 (fused 0.015)
  [test] test:src/client.rs::request_test_c — rank 8 (fused 0.015)
  [symbol] symbol:src/client.rs::request_test_c — rank 9 (fused 0.015)
  [symbol] symbol:timeout_client::client::request — rank 10 (fused 0.015)
  [file] file:Cargo.lock — rank 11 (fused 0.015)
  [file] file:Cargo.toml — rank 12 (fused 0.014)
  [file] file:src/auth.rs — rank 13 (fused 0.014)
  [file] file:src/hooks.rs — rank 14 (fused 0.014)
  [file] file:src/net.rs — rank 15 (fused 0.014)
```

Every selected object carries a **receipt**: its fused
score and rank, with the strategies that produced the
packet (`stats.strategies`). Then open the world:
`./target/release/physis-hud` (20 tabs; `--path <dir>` targets another
directory; `--snapshot` renders a text frame for
CI), or `./target/release/physis serve --stdio --path .` for the same runtime
as an MCP server.

## New in 1.8.6: the world as a page, and typed questions

The CLI grew four ways to ask the same world a question, plus one backup
surface that is off until you ask for it:

```bash
physis export --html world.html         # one self-contained page: typed edges,
                                        # search/depth/predicate filters, typed
                                        # query bar, source pane (--code, via
                                        # tokensave when installed),
                                        # collapsible rails, --mermaid FILE
physis flows <symbol> --depth 3         # forward CALLS chain ("what does this trigger")
physis path A B --max-hops 4            # shortest chain between two objects
physis processes --limit 12             # entry points ranked by reach
physis review --base HEAD~1 --head HEAD   # changed set + impact + covering tests,
                                        # explicit "not executed" verdict
physis wiki --out docs/wiki             # generated package pages, revision-stamped
```

`physis cypher "<MATCH … RETURN …>"` is a **backup** surface: node/edge
patterns, `CONTAINS`/`=`, projection and a limit, with Cypher labels mapped
onto the world's real kinds (`Function`→`fn`, `Class`→`struct`,
`Interface`→`trait`). It refuses unless `PHYSIS_CYPHER=1`. The typed verbs stay
primary; the interpreter is deliberately too small to become a second truth.

The GUI (`physis-gui`) gained the matching surface work: a **derived command
palette** (`/`) built from the binary's own verb table plus the tabs, a
**receipts drawer** (`ctrl+r`), **blast radius on a staged write**, a live
**harness row with stop**, and palette entries that actually run
`export`/`wiki`/`review`/`cypher` through the sibling binary.
The **Context** tab shows compiled text and inclusion/omission reasons; see
[reading answers](docs/READING_ANSWERS.md#reviewing-compiled-context-in-the-gui)
for its limits and the distinction from an agent handoff.

## System One: the model is a peripheral

Physis inverts the usual AI architecture. The cascade tries cheap tiers and
escalates only what they fail to solve: **Tier 0** deterministic (counted
transition tables, rules, exact cache — 0 parameters, always on) → **Tier 1**
local embedder (bge-small, `--features embed-local`) → **Tier 2** tiny causal
scorer (SmolLM2-135M, `--features causal-local`, candidate scoring only — no
generation path exists) → **Tier 3** language surface → **Tier 4** remote, off
by default. Missing weights make a tier abstain honestly; nothing pretends.

The bench receipt above, read precisely:

- **Intent classification 20/20, ECE 0.000** — perfectly calibrated.
- **Tool routing 14/15** — the single miss was **escalated, not guessed**:
  the escalation rate (1/15 = 0.067) equals the miss count.
- **Command selection 107/108, ECE 0.0577, p50 0.056 ms, p95 0.088 ms.**
- **Neural arms B (bge-small-en-v1.5) and C (SmolLM2-135M) are skipped** —
  "weights not present on this host"; arm E (llm) is skipped — the ollama leg
  is disabled by default. **Skipped ≠ tied**: the bench makes no parity claim
  about arms that did not run.

A primitive is data — ports, invariants, examples, an implementation, cost class
and provenance — stored as append-only versions in `.physis-next/primitives.jsonl`;
rollback appends, history is never rewritten (`physis primitive list|show|run|edit`).
`physis decide` prints the cascade as data, never generated prose.

## `physis solve` and the verification ladder

`physis solve` is the autonomous constraint loop: intent → constraint object (desired state) → affected-world survey → isolated worktree with a bounded context packet and a delta baseline → bounded execution of a caller-supplied act → bounded acceptance checks → reconciliation of the derived delta and verdict into an append-only constraint log (`.physis-next/constraints.jsonl`); the worktree is the sandbox — a command that edits the world edits the worktree, not this checkout.

The acceptance checks form a **verification ladder** (`physis solve --help`):

> Levels: syntax, static, types, lint, tests, targeted, property, invariant,
> model, formal. Every declared check must run and pass for the verdict to be
> `success`; the ladder stops at the first failing rung.

`CheckLevel::parse` rejects anything else, so a typo cannot silently downgrade
the evidence a constraint is judged by. The rules:

- **Stops at the first failing rung** — a check that cannot pass tells the
  next rung nothing, and **an unreached rung is never evidence**.
- **Timeout = unverifiable, never a pass.** The verdict is derived: `success`
  requires every declared check to have run and passed.
- **Delta score** = the final attempt's changed surface — `added + removed`
  lines. Lower is more minimal; zero when no attempt ran.

End-to-end proof on physis-next itself (scripted editor, no model), ladder
`static:fmt:cargo fmt --all -- --check` +
`types:check:cargo check -p physis-task` (`docs/HANDOFF_2026-10-06.md`):

```text
attempt 1: editor completed apply completed checks [fmt[static]:passed check[types]:passed] (+5 -0)
checks:
  fmt -> passed (completed [static] in 576 ms — …)
  check -> passed (completed [types] in 7630 ms — …)
verdict: success
delta: 121 subject(s)
delta score: 5 (+5 -0)
constraint log: seq 28
```

- **The loop wrote its own regression test, and it merged to main** — `73f76fb`
  ("test(query): regression tests for the root-tag stripper"), produced by the
  loop at `ec5bc9f` (the machinery itself).
- **The ladder caught a real defect in HEAD that prose review missed** — the
  first e2e run failed the `static` rung because a demo commit had staged the
  doc_comments wiring unformatted; `cargo fmt --all -- --check` inside the task
  worktree caught it. Fixed as `5e93e9a`. A failed rung is a failed verdict,
  never a silent skip.

Fail-closed is the default: a v0.1 proof run produced `verdict: unverifiable` — the check passed but patch application failed, so the delta could not be trusted (`docs/HANDOFF_2026-10-06.md`, second run).

## The full loop

The CLI and HUD walk-through is in [`docs/DEMO.md`](docs/DEMO.md). In short: observe → query → compile with receipts → preview the exact agent packet → delegate bounded → **post-action delta ingestion** → observe. `Runtime::ingest_delegate_result` is shared by CLI, HUD and MCP: it re-observes actual filesystem state, retains delegate output as evidence, materialises a queryable `delta:*` object, and links changed files to it. Canonical writes use the same world through `physis write`. Deletions are first-class: re-observe emits an `fs removed:<subject>` tombstone (with a `restored:` marker for an identical-content delete→recreate, which dedupe alone could not express), and the snapshot drops the file, its symbols and every edge touching them. Proven end to end by `tests/invariants/mutation_loop.rs`.

## The honest machine: gate, memory, federate, protocol (2026-11-05/06)

Seven lanes shipped in two working days, all commanded and receipted
([full answer receipt](docs/recon/2026-11-05-seven-lanes.md)):

- **`physis claim` / `physis gate`** — three states only: `verified`
  (edge with its observation seq, e.g. `(#7)`), `refuted` (explicit
  counterevidence only), `no_evidence` (unknown endpoint, ambiguous
  human-name match, no cited edge — **absence is not refutation**,
  2026-11-06). Exit codes 0/1/2 usable from CI.
- **`physis wallet`** — a sealed claims artifact you can hand over: `wallet
  seal claims.txt` writes a deterministic wallet (format 1, world revision,
  per-claim verdict + `(#seq)` receipts, no clock — two seals are
  byte-identical); `wallet verify` re-gates it later and reports what moved
  (`! no_evidence (sealed verified)`, `drifted N · receipts moved N`) with the
  gate's exit codes. Malformed or foreign artifacts are `INVALID` (exit 3).
- **Model surface (offline-first)** — LLM chat is compiled in by default
  (2026-11-07) but keyless and socket-free until a verb asks a model:
  `PHYSIS_LLM_PROVIDER` presets cover openai/anthropic/gemini/deepseek/
  openrouter/grok/glm/qwen/nvidia/baseten/lambda/nebius/opencode/commandcode
  plus local vllm/lmstudio/ollama; legacy `PHYSIS_OPENAI_URL`/`KEY` still
  works; a missing key or unknown provider is named, never silently ignored.
  Live-tested via OpenRouter (2 free models, both preset and legacy paths);
  [provider matrix](docs/PROVIDERS.md).
- **`physis memory`** — remembered outcomes with `--verify` citation
  checks, `max_age_days` decay policy, and the **encoder on by default**:
  semantic ranking auto-selects when the embedder can answer, degrades to
  the labelled `random-projection` baseline otherwise and reports which
  ran (5 hand-labelled paraphrased queries: 3/5 top-3 vs 1/5 lexical —
`bash scripts/bench-encoder.sh`, receipt
[`card2-encoder.txt`](evidence/demo-cards-2026-11-06/card2-encoder.txt)).
- **`physis federate`** — multi-root worlds with caller-tag isolation:
  0 cross-root CALLS on the two-repo benchmark, cold 31.5 s → warm 12.6 s.
- **`physis protocol --json`** — machine-readable contract, `contract: 1`.
- **Ontology exports** — TypeScript unions (tsc 6.0.3), SHACL (pySHACL
  5/5 shapes), OWL Turtle now with `owl:versionInfo`.

The three demo stuns (commands + measured outputs) are on record:
[`docs/recon/2026-11-06-demo-cards.md`](docs/recon/2026-11-06-demo-cards.md).
Every surface above is also judged on its intended output in one command:
`bash scripts/acceptance-session-2026-11-07.sh` (82 checks; receipt
[`evidence/session-acceptance-2026-11-07/acceptance.txt`](evidence/session-acceptance-2026-11-07/acceptance.txt)).

## Why Physis — the moat

No single feature is the moat; the combination is: world model + provenance
receipts + abstention + self-hosting + killed hypotheses + the solve ladder +
measured call resolution.

- **Receipts per token.** Every selected object names its strategy, fused score
  and keep/drop reason; context is compiled, not fetched (exact + BM25 +
  semantic + graph legs, fused via RRF, deduped, hard budget).
- **Unknown ≠ empty.** Zero callers never proves safety. Unique resolution
  becomes `CALLS`; two or more real candidates stay `MAY_CALL`, labelled, never
  promoted; impossible resolution leaves no edge. Blast radius is never a guess.
- **Append-only history is identity.** Changes become new observations and
  revisions — history is never rewritten, rollback appends.
- **One runtime, three surfaces.** CLI, HUD and MCP expose the same world;
  there is no agent-only or human-only fork of reality. Same query, same
  packet (2026-10-23): `physis compile "…" --budget 800`,
  `physis.context_stats` over `physis serve --stdio`, and
  `physis-hud --snapshot --view=context:…` return the identical 16 selected
  objects — same ids, ranks and fused scores, 338/800 tok, strategies
  `bm25 + graph`; the HUD frame prints the first 10.
- **Measured call resolution.** Frozen corpus, hand-authored oracle: caller
  recall **0.278 → 0.944** (1.000 at the cross-file fix, re-measured to 0.944
  when the dyn-dispatch correction demoted one pair), precision 1.000, F1
  0.435 → 0.971, invented edges **0**, certain pairs 5 → 17 (18 before the
  correction); re-run 2026-10-23: 17 true positives, 1
  unresolved-but-correct candidate, 0 withheld-external violations
  (`docs/CALL_RESOLUTION.md`). The licensed N=32 whole-repo figure (**0.132**,
  2026-10-06, against uncapped grep) was **not re-run** — it remains the last
  whole-repository figure; the 0.944 is the frozen-corpus figure. The scopes
  differ and both are stated.
- **Self-observation.** Physis observes physis-next with the same machinery it
  uses on any repository: a clean worktree at `fbe619740` yields 2,710 files
  / 450 dirs / 353 Rust files → 13,474 entities, 43,551 relations, identical
  across two runs (2026-10-23); the demo fixture above is the quotable
  transcript.
- **Invariants enforced by tests.** The layer law (kernel → world → reasoning →
  agents → ui; dependencies point down only) is enforced by
  `tests/invariants/kernel_bounds.rs`, not by convention.

## Research culture

Physis deliberately kills its own hypotheses, and the kills are public:

- **Killed its own router.** A deterministic threshold router scored 0.39 vs
  majority 0.67 (worse than chance); a learned logistic scored 0.53 vs 0.67 —
  both **KILLED**, so no router ships (`docs/recon/2026-09-28-semantic-router.md`).
  The zero-shot 350M prompt router (0.85) also lost to a frozen keyword table
  (0.95) (`research/liquid/RESULTS.md` §3b).
- **Refuted its own power-law claim.** The Empedocles power-law/SOC claim was
  unsupported by controls and distribution fitting — published as a negative
  result (`research/papers/PORTFOLIO.md`, P10).
- **Withdrew its own best marketing number.** The 11.7× speedup was retracted
  because the harness had measured an unlicensed binary (receipts `2d710ff`,
  `43a28d9`; `docs/commercial/MARKET.md`).
- **Pre-registered, fail-closed task-outcome pilot.** Acceptance is verified by
  the harness, never the agent's claim; ten fail-closed tests, every acceptance
  script verified red on the baseline first. The N=2 A/B found **no finish-rate
  difference**; the packet's measured value is **precision** — 18%/14% smaller
  diffs at equal correctness (`research/ab-task-outcome-2026-10-06.md`).
- **The fabricated-baseline incident is kept in the record.** A
  `results-before.json` produced by running the already-fixed binary and
  labelling it `before` was found in the tree, replaced with a genuine
  clean-worktree baseline, and the general hazard is documented
  (`docs/RETROSPECTIVE_2026-10-07.md` §M1).

## Domain packs, economics and thin UIs (2026-11-07)

The same engine now serves typed domain packs without forking the runtime:

- **Containment.** An object's class derives from a `class:` property, never
  stored twice. `physis compile --clearance public` withholds restricted
  objects and reports the count (`withheld_restricted`); `physis release <id>
  --reason … --to …` is the append-only Airlock gate. Secret scrub covers
  shell and JSON `key:"value"` forms.
- **Adapters (fixture-driven, read-only, optional crates):** modbus, logistics,
  flights, vessels, satellites, quakes, fires, cameras, sanctions, cyber,
  **distribution** (EGLO-style stores/reps → god's-eye Veneto UI at
  `/ui/distribution`) — `adapters/<name>/` builds out-of-workspace and appends
  observations only.
- **Ontology packs:** `physis ontology-check --schema
  physical|geo|compliance|cyber` (and `ontology-export`), plus kernel verbs
  `MovedTo`/`StockedAt` (+ Italian) that the logistics fold derives into
  `STOCKED_AT`/`MOVED_TO` edges.
- **Economics:** `physis cost` derives energy/money from meter observations and
  **abstains** without a tariff or meter data; `physis forecast` projects power
  draw and, with `--verify-against <world>`, walks a rung ladder
  (prediction computable → after-state readable → within 5 %) to
  VERIFIED/REFUTED/UNVERIFIABLE and records the verdict in the log;
  `physis query "forecast"` reads those records.
- **Routing v2 (HEURISTIC, not optimal):** `physis route <world> --rep r1
  [--day-start --day-end --service-min]` plans with nearest-neighbour + 2-opt
  over a 1.25 road factor, respects opening windows and visit duration, waits
  for opening, flags LATE finishes, reports `unplaced` stops instead of
  dropping them, and counts coordinate-less stores rather than inventing them.
- **Operations console:** `GET /ui/ops` — real OpenStreetMap tiles via MapLibre
  with an offline schematic fallback, the ingestion-pipeline table
  (`physis.pipelines`), meter/logistics KPIs from the log, route proposals,
  an as-of timeline (`physis.changes until_seq`) and append-only corrections
  (`physis.remember`).
- **Per-domain thin UIs (five, client-side views):**
  `physis serve --http 127.0.0.1:8911 --path .` then
  `GET /ui/industrial|osint|compliance|cyber|health` — disk-first (edit a page,
  refresh, no rebuild), embedded fallback, page views never load the world.
  See [`apps/physis-ui/README.md`](apps/physis-ui/README.md).
- **Remote launch:** [`scripts/physis-remote`](scripts/physis-remote) (SSH X11,
  egui window on a client) and [`scripts/physis-web`](scripts/physis-web)
  (engine auto-start + SSH tunnel + browser). Setup and limits:
  [`docs/REMOTE_GUI.md`](docs/REMOTE_GUI.md). Feature test plan:
  [`docs/TESTING_PLAN.md`](docs/TESTING_PLAN.md).

## Status

**Ontology audit warning (2026-11-04):** OWL/SHACL consistency checking and the
domain-language/type-binding integration are **not verified-complete**. Existing
OWL-enabled ontology invariants fail **4 of 5** cases; SHACL export is invalid,
and cache/cardinality/type-binding defects remain. HUD/GUI Checks are diagnostic
surfaces, not certification. [Findings](docs/recon/2026-11-04-ontology-self-review.md)
and [repair plan](docs/plans/2026-11-03-owl-typed-relations-bind.md).

**WORKING NOW** — observe (hash-gated change detection), query, navigate, search, context packets with receipts, HUD (25 tabs), MCP server (157 tools defined and dispatched; `tools/list` advertises 155 on `full` / 124 `native` / 4 `core` — the 2 deprecated aliases `physis.find` / `physis.pack` stay callable but unadvertised), bounded delegation with shared post-action delta ingestion across CLI/HUD/MCP, canonical write path (`physis write`), structural diff, notebook ask, System One cognition (deterministic cascade, editable versioned primitives, decision-trace compilation), controlled English/Italian/formal language inspection with checked conditional inference (`physis language`, HUD `:language`), the server-side assistant (BYOK providers behind the engine, bounded context, citations, answers labelled not-evidence), the Globe lens, and `physis solve` with the verification ladder.

**EXPERIMENTAL** — semantic retrieval leg, **on by default**: the CLI links
the `embed-http` path by default; when Ollama (or an OpenAI-compatible
embedder) is reachable, memory recall auto-selects it (measured on 5
hand-labelled paraphrased queries: 3/5 top-3 vs 1/5 lexical — rerun
`bash scripts/bench-encoder.sh`), auto-degrades to the
labelled random-projection baseline otherwise, and reports which one ran;
`PHYSIS_EMBEDDER=rp` forces lexical offline. `physis health` reports the
*actual* embedder instead of a hard-coded row; embeddings are disk-memoized; scale
of the semantic leg is scoped to memory ranking — context compilation and the
HUD stay offline unless `PHYSIS_EMBEDDER` names a backend explicitly (a
world-sized embed per packet is not a default worth paying), scale
experiment (verdict B: IMPORTS precision 0.87 / recall 0.36 against the
workspace-comparable manifest layer — `docs/recon/2026-09-28-scale-denominator.md`).

**RESEARCH** — reasoning stack (hypotheses, evidence, contradiction), trajectory
papers. Full matrix: [`docs/STATUS.md`](docs/STATUS.md) · What is half-wired:
[`docs/HALF_WIRED.md`](docs/HALF_WIRED.md) · Roadmap: [`PLAN.md`](PLAN.md) ·
Architecture: [`ARCHITECTURE.md`](ARCHITECTURE.md).

**Current gates** — dated receipts, re-run with each change. Research loop
`bash scripts/research-loop.sh` → `== 54 checked: 54 pass, 0 FAIL, 0 unverifiable ==`
(receipt `research/loops/results/20261023T222446Z.VbNo1y.jsonl`). MCP surface:
**78 `def()` entries / 78 dispatched / 0 unroutable / 0 undeclared** (research-loop
card `static/mcp-def-has-dispatch-arm`). CI gate numbers
(`cargo clippy ... -- -D warnings`; `cargo test ... --exclude physis-license`) were
last measured 2026-10-08 (1092 passed / 0 failed / 18 ignored; clippy clean —
`docs/plans/2026-10-20-verification-ladder-mcp-bridge.md`) and re-measured
2026-10-23 over lib/bins/tests: clippy clean, **1483 passed / 0 failed /
20 ignored**. Receipts, not live measurements — re-measure before quoting.

## Assembling whole capabilities next (the parts are already crates)

Every future capability composes crates that exist and are tested today —
no new architecture, only new connections:

| capability | parts already shipping | state |
|---|---|---|
| **physis-overlay** — the GUI rebuilt from scratch: hotkey overlay, natural-language commands (`jarvis`), semantic canvas (world graph grouped by concept), `PREVIEW → APPLY` consequence preview, receipts panel | `physis-runtime` + `physis-query` + `physis-act` + `physis-cognition` + `global-hotkey` + `eframe`; commands ride the tested CLI verbatim | designed [`docs/plans/2026-11-06-physis-overlay-gui-design.md`](docs/plans/2026-11-06-physis-overlay-gui-design.md), build plan approved, phases gated [`docs/plans/2026-11-06-physis-overlay-build-plan.md`](docs/plans/2026-11-06-physis-overlay-build-plan.md) |
| **Domain adapters beyond Rust** — printers/controller fleets observed with the same machinery (a 3D-printer farm as a navigable world: `sync → demo → bench` harnesses already commit green) | `adapters/moonraker` + `physis-world` embed | prototype, harnesses in-tree |
| **Verified-claims wallets** — an agent's statements as export/import-able claim files gated against the world (CI exit codes) | `physis.claim`/`gate` + `parse_claims` + provenance edges | shipped engine surface; wallet format next |
| **Swarm orchestration with receipts** — bounded delegation, shared post-action delta ingestion, outcome memory across harnesses | `physis-agent` + `physis-task` + `physis-fleet` + `Runtime::ingest_delegate_result` | shipped core; multi-node loop NOT MEASURED |
| **Rooted agent memory** — cross-repo, world-rooted recall with citations and decay | `physis.remember`/`recall` + root-tagged federation + semantic leg | shipped (encoder on by default) |
| **Ontology as an external contract** — the observed schema published as typed code and validated shapes for downstream tools (TS/SHACL/OWL) | `physis-ontology` exports + external validators | shipped validators; OWL closure behind `--features owl` |

Principles the assembly keeps: LLM never in the decision loop (vector ranks,
symbols verify); every claim cites an observation record; every refusal is
navigable ("what would make this verifiable?"); no capability ships without
both a write path and a read path in `.physis-capabilities`.

## Commercial pointer

**Physis Context MCP** is the commercial slice: 12 licensed read-only tools
over the same world — exact canonical ids, focused source fragments, observed
caller and dependency evidence (Rust plus Cargo; symbols, files and source for
TypeScript, JavaScript, Python), Linux x86_64, offline by design. **€49
founding one-time for the first 25 licences, €79 after; one named developer,
perpetual v1.x.** The licence is signed offline with Ed25519; the shipped
binary only verifies (`crates/physis-license`). [Package scope](commercial/physis-context-mcp/README.md) ·
[Licensing](docs/commercial/LICENSING.md) · [Listing](docs/commercial/LISTING.md) · [Value and claim gates](docs/commercial/VALUE_PROPOSITION.md) ·
[Primitive library proposal](docs/commercial/PRIMITIVE_LIBRARY.md) ·
[Landing copy](commercial/physis-context-mcp/LANDING.md) ·
[Market evidence and ladder](docs/commercial/MARKET-2026-11-07.md) ·
[Claims gate in CI](docs/commercial/CLAIMS-ACTION.md) ·
[Reality-audit template](docs/commercial/AUDIT-TEMPLATE.md).

**Honest limits.** Linux x86_64 only. The offline embedder is lexical and labels itself `semantic: false` — a semantic embedder must pass disjoint-probe self-tests; a lexical hasher can never call itself semantic. Caller resolution is conservative (Rust): receiver types needing data-flow analysis (field-access chains, `match` bindings, generic instantiation, closure captures), macro-expanded and generated calls, and `dyn` receivers (no certain
`CALLS` edge — the trait's method stays a labelled `MAY_CALL` candidate,
even with one impl); a type name defined in two files is ambiguous rather
than picked. No token-savings claims: the measurement contract (`docs/commercial/VALUE_PROPOSITION.md`) forbids them; where `tok` appears above it is a heuristic content unit, not model tokens or a bill.

<details>
<summary>Modular workspace (41 crates + 9 apps)</summary>

| Layer | Crate(s) | Concern |
|---|---|---|
| kernel | `physis-kernel` | identity, observation, relation, delta, invariants — zero deps downward |
| world | `physis-store` `physis-discover` `physis-query` `physis-search` `physis-projection` `physis-interview` `physis-ontology` `physis-language` | persistence, scanning, graph queries, unified retrieval, projections + embedder stack, interview primitive corpus, the ontology inventory (every emitted kind and relation verb, gated by `tests/invariants/ontology_drift.rs`), bounded language inspection (checked Horn inference) |
| reasoning | `physis-reasoning` `physis-delta` `physis-cognition` `physis-argumentation` `physis-machines` | hypotheses, guided execution (constraint IR), System-One decision cascade + editable primitives, bounded ASPIC+ argumentation over pickaxe-rs, and the domain reducers (perceive → primitive → observation, one per modality) |
| agents | `physis-agent` `physis-task` `physis-registry` `physis-config` `physis-runtime` `physis-exec` `physis-fleet` | tools, delegation, worktrees, knobs, the shared runtime, bounded execution, aion-node fleet clients |
| ui | `physis-cli` `physis-hud` `physis-gui` `physis-mcp` | every human/agent interface — clients of runtime only |
| ui parts | `physis-editor` `physis-hud-module` `physis-notebook` | the HUD's own features as crates: character/line editing over the canonical write path, the host-generic `HudModule` seam (a view that owns its state and draws itself, so a module never depends on the app), and typed notebooks with cells + citations |
| link | `physis-world` (feature `quarry`) | replaceable organ shell over physis-core |
| license | `physis-license` | commercial gate — Ed25519 licence verification; excluded from the workspace gate |
| optional platform sandbox | `physis-platform` `physis-platform-connectors` `physis-platform-server` | separate tenant catalog, source adapter API and standalone HTTP server; experimental, not invoked by the local engine and not production-ready |

</details>

License / provenance notes: old Physis repositories are read-only quarries;
capabilities are transplanted only through receipts (`migrations/receipts/`)
tracked in `docs/FEATURE_LEDGER.json` — nothing becomes LOST without explicit
human approval.

### Domain machines (ported concepts)

`crates/physis-machines` carries the philosophical-machine architecture as pure
reducers: perceive a modality → reduce to primitives → emit kernel observations.
Nineteen modules, one per domain, no IO and no models. The contract, the refusal
each machine states, and the elaboration each one predicts are in
[`docs/machines.md`](docs/machines.md).

| domain | machines |
|---|---|
| time and place | `chronos` (rhythms), `topos` (places) |
| body and motion | `soma` (load/recovery drift), `kinesis` (motion gestalts) |
| judgement and feeling | `krisis` (preference order, intransitive cycles), `pathos` (affects), `chroma` (colour relations), `harmony` (interval motifs) |
| relations and value | `polis` (ties, reciprocity), `plutos` (recurring flows), `erosp` / `erosa` (longing, conquest) |
| argument and contract | `elenchus` (claim standing), `lex` (obligation/breach/dangling condition) |
| code and industry | `techne` (capabilities, impact), `oee` (Availability × Performance × Quality), `semiotic_grid` (domain×mode cells) |
| physical and geometric | `empedocles` (four elements, anomaly), `euclid` (forms, composition) |

The Lean 4 leg of symbol verification (`crates/physis-projection/src/verify.rs`)
is the deductive counterpart: a machine scores, Lean *decides*. Absent a Lean
binary the leg reports `Unmodeled` rather than promoting a guess.
