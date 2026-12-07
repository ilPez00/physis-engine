# Local Candle ZIP security patch

Source: crates.io `candle-core` 0.8.4, archive SHA-256
`06ccf5ee3532e66868516d9b315f73aec9f34ea1a37ae98514534d458915dbf1`.
The upstream license is in `LICENSE`.

The local patch changes the ZIP dependency from 1.x to 9.x and adapts the
three fallible filename APIs in `src/npy.rs` and `src/pickle.rs`. Two trailing
whitespace instances were removed and the upstream standalone lockfile was
omitted; the workspace lockfile is authoritative. ZIP 9 fixes
RUSTSEC-2025-0168 and RUSTSEC-2026-0367, -0368 and -0369. No advisory is
suppressed. The optional Cognition feature test exercises NPZ eager and lazy
reading, PTH tensor loading with and without a state-dictionary key, and
malformed input.

Replace this copy with an upstream Candle release when its complete
core/nn/transformers stack supports ZIP 9; re-run both optional feature tests,
the dependency audit, and the workspace release gates before removing it.
