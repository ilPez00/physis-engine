# Local Ratatui LRU soundness patch

Source: crates.io `ratatui` 0.26.3, archive SHA-256
`f44c9e68fd46eda15c646fbb85e1040b657a58cdc8c98db1d97a55930d991eef`.
The upstream license is in `LICENSE`.

The local patch changes the pinned `lru` dependency from 0.12 to 0.18. `lru`
0.18 fixes RUSTSEC-2026-0002 and RUSTSEC-2026-0253. No advisory is suppressed.
No ratatui source changed: its only direct use of the cache API compiles
against 0.18 unchanged, and the HUD layout and editor suites exercise it.
The upstream `Cargo.lock` was omitted (the workspace lockfile is authoritative)
and `CHANGELOG.md` was normalized from CRLF to LF so `git diff --check` stays
clean; both are formatting-only changes.

Replace this copy with an upstream ratatui release that no longer pins
unsound `lru` (or exposes a cache abstraction upgradeable to 0.18); re-run the
root and omarchy-adapter audits and the workspace release gates before
removing it.
