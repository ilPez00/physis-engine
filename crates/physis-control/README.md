# physis-control

Deterministic, read-only projection over autonomous agent work: the loop queue,
gate receipts, experiment findings, Agent-of-Empires sessions, AOS orchestrator
state and Physis causal records. No model calls, no writes, no daemon.

The CLI and the HUD read this crate, so they cannot disagree about the ledgers.

## Guarantees

- **Read-only.** Nothing here starts, stops or sends to a session, runs a gate
  or writes to a ledger.
- **Zero model calls.** The same ledgers give the same answer.
- **Three-valued honesty.** Queue `done` is not evidence `PASS`;
  `UNVERIFIABLE` is counted on its own and never folded into pass.
- **Absence is a state.** Missing / unreadable / empty are reported separately,
  never as zero rows of success.
- **Exact binding.** A causal record is attributed to a session only when its
  `session_id` matches (`AOE_INSTANCE_ID`); to a goal only when `goal_id`
  matches (`AOS_GOAL_ID`). Otherwise it is listed as unbound.

## Use

```rust
use physis_control::{build_status, build_fleet};

let status = build_status(std::path::Path::new("."), 12);
println!("{} PASS / {} FAIL / {} UNVERIFIABLE",
    status.verdicts.pass, status.verdicts.fail, status.verdicts.unverifiable);

let fleet = build_fleet(std::path::Path::new("."));
for row in fleet.rows.iter().take(5) {
    println!("{} {} {}", row.id, row.kind, row.status);
}
```

Adapters: `aoe` (sessions/processes via `aoe list|ps --json`), `aos` (AOS-1
`goals/…`, `verdicts/…`), `lab` (experiment queue + findings). All bounded;
external commands use a 3 s budget.

## Part of PHYSIS CONTROL

The `physis control` verbs and the HUD Control tab are renderers over this
crate. Roadmap, market and packaging: `docs/plans/2026-11-22-physis-control-roadmap.md`.
User docs: `docs/PHYSIS_CONTROL.md`.

## License

Apache-2.0, matching the workspace.
