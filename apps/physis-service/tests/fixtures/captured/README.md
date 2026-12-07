# Captured wire fixtures

These are **recorded responses**, not expectations written from a spec. Each file
is the body `physis-pro-web` actually returned on 2026-11-10, captured before the
process was retired so the replacement surface can be diffed against the real
contract instead of against somebody's memory of it.

Provenance:

| field | value |
|---|---|
| response origin | `http://127.0.0.1:19876`, `physis-pro-web` pid 9780, pansa |
| engine | `physis-pro` 0.1.21 ("bge-base" embedder, dim 768) |
| captured | 2026-11-10, before the unit was disabled |
| auth | bearer token sent; **no header or token is stored in these files** |
| machine inputs | the engine's own `schema()` examples, so every replay is valid input |

Files:

- `routes.json` — `health`, `api/v1/embedder`, `api/v1/stats`, `api/v1/machines`,
  `api/v1/semiotic/grid`.
- `machine-<name>.json` — `{input, output}` for the 18 machines the engine
  dispatched. `apodeixis` is included and shows the honest failure mode when the
  verifier is absent (`engine: "unavailable"`, `verdict: "unverified"`).

How to use them:

- **A fixture is evidence about shape, not about correctness.** Matching it means
  the replacement parses into the same fields; it does not mean the replacement
  reasons the same way.
- A field-by-field diff against a live replacement is a test, not a code review.
  Where a field is intentionally absent (e.g. the engine-side `reduce` half, which
  needs the coherence graph) the diff must say so and name the plan that adds it.
- Regenerating these is impossible once the retired process is gone. Treat them
  as archive.
