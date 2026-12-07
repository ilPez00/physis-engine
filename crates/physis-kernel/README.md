# physis-kernel

The smallest thing Physis cannot lose: **identity, observation, facts,
relations, deltas, events, revisions, invariants**.

No IO. No models. No UI. Everything else is a projection built above.

This crate is the substrate of [physis-next](https://github.com/ilPez00/physis-next),
an evidence layer for coding agents — a machine that shows its work. It is
published standalone because a kernel you cannot read is a kernel you cannot
check.

## What is in here

| Module | What it holds |
|---|---|
| `ids` | `EntityId`, `EventId`, `ObservationId`, and `stable_id` — deterministic identity |
| `observation` | `Observation`: what happened or was seen. Never a claim of truth |
| `fact` | `Fact`: a statement with its provenance and validity |
| `relation` | `Relation` and `RelationType`: typed edges, plus `TemporalValidity` |
| `delta` | `Delta` and `Mutation`: what changed, as a first-class value |
| `event` | `Event`, `Provenance`, `Revision`, `RevisionId`, `ActorId` |
| `receipt` | `ActionReceipt`, `Verdict`, `Verification`: what an action did, proven |
| `evidence` | `Evidence` with bounded lines and characters |
| `capability` | `Capability`, `ExecutorSelection`, `RouteDecision`: what may be run, and where |
| `invariant` | `Invariant` and `evaluate_invariants`: the layer law, checked |

## The three rules the types encode

1. **An observation records what happened. It never claims its interpretation
   is true.** `Observation` has a `body` and a `subject`, not a `truth` field.
2. **History is never rewritten.** A change is a new observation and a new
   revision; rollback appends. `Revision` is a hash over the canonical event
   prefix, so replay is deterministic.
3. **A wrong edge is worse than a missing one.** `RelationType::MayCall` is a
   labelled candidate. It is never promoted to `Calls` silently, because a
   wrong call edge is reported to an agent as fact.

## Use it

```rust
use physis_kernel::{Observation, RelationType};

let observation = Observation::new("fs", "src/main.rs").with_body("read");
assert_eq!(observation.source.0, "fs");
```

The types are `serde`-serializable, so an observation log written by one
process is readable by another.

## Layer law

The kernel has **no dependencies downward** — no UI, no models, no network.
`physis-next` enforces this with a test (`tests/invariants/kernel_bounds.rs`),
so a crate that reaches below the kernel breaks the build rather than the
architecture.

## License

Apache-2.0. See [LICENSE](https://github.com/ilPez00/physis-next/blob/main/LICENSE).
