# Physis release identity

Canonical version is `[workspace.package].version` in `Cargo.toml` — never
restated in prose; derive it with `just versions`.
All root members inherit it. Isolated commercial and adapter manifests mirror
it explicitly; their workspace boundaries stay unchanged. `just versions`
derives owned manifests and fails on drift. External `physis-core`, demos,
fixtures, MCP protocol and license entitlement major versions have separate
contracts. Historical reports retain their original versions.

## Version bump checklist (do all of it, or the release seal will fail)

1. `Cargo.toml` → `[workspace.package].version`.
2. Every isolated manifest: `adapters/*/Cargo.toml`,
   `commercial/physis-context-mcp/Cargo.toml`.
3. **Every separate-workspace `Cargo.lock`** that embeds the product version
   (the commercial product and the adapter workspaces with their own locks).
   A missed lock is rewritten mid-build and trips the release source seal
   ("release source inputs changed during build").
4. Version strings staged into the giveaway tree: `physis-computer/README.md`,
   `docs/TOUR.md`, install/demo text, and the archive filename used in docs.
5. `physis-computer/docs/CHANGELOG.md`: move `[Unreleased]` to `[X.Y.Z]` and
   add the release date.
6. Commit the bump; releases are built from a **clean committed checkout**
   (untracked scratch is ignored by `staged_state`, committed changes are not).

## Build and validate

Run the open workspace gates, commercial acceptance/boundary and isolated
adapter checks before preparing a release. Observe this checkout before HUD
and real-repository tests. `UNVERIFIABLE` remains a separate result; it is
never folded into a pass.

```bash
just versions
python3 scripts/check-versions.py
python3 scripts/test-check-versions.py
python3 scripts/test-publish-release.py
just ci                      # includes clippy -D warnings; see host note below
bash scripts/commercial-acceptance.sh
bash scripts/check-commercial-boundary.sh
bash scripts/research-loop.sh --gate
```

**Which machine builds the bytes you publish.** The glibc floor of an archive is
the glibc of the machine that compiled it, not a property of the source. A build
on a newer host produced a `physis-gui` needing `GLIBC_2.43`, and it was staged
into the public giveaway: Debian 12 (2.36), Ubuntu 22.04 (2.35), RHEL 9 (2.34)
and Fedora 40 (2.39) could not start it, and every local gate was green because
the machine that built it was the machine that tested it.

Build release bytes in the pinned builder image — the same base the CI
`release-build` job uses — and treat the container as disposable:

Both archives are built in the container, **paid first**, because the free
archive's outer checksum covers the paid one and a host-built paid binary
inherits the host's glibc floor (measured 2026-11-11: a host build demanded
GLIBC_2.39 against the 2.35 promise, so it would not start on Debian 12, Ubuntu
22.04 or RHEL 9):

```bash
bash scripts/build-commercial-container.sh        # paid, glibc-checked
bash scripts/build-release-container.sh           # free, covers the paid archive
python3 scripts/check-glibc-floor.py dist/physis-1.9.1-linux-x86_64.tar.gz
```

`commercial-release.sh` on the host is still the right command for a **local**
gate (it runs fmt/check/clippy/licence/boundary/secret scan), but its archive is
not the one to publish: check it with `check-glibc-floor.py` and rebuild in the
container if it fails.

`open-release.sh` still works on the host for development and for
`verify-shock-pack.py`. What must not happen is *publishing* host-built bytes:

- generate artifacts in a clean worktree or clone at the tested commit — a dirty
  tracked path (even another agent's) makes `BUILD.txt` say `dirty` and
  `publish-release.py` refuses it, correctly;
- `stage-physis-computer.sh` measures the staged binaries and refuses to stage
  them above `GLIBC_MAX` (default `2.35`), because those bytes are the public
  download;
- feature branches do not need container builds. Their gate is
  `cargo test`/`clippy` on the development host; only bytes that can be
  published carry a compatibility promise.

**Toolchain note (2026-10-21):** the distro cargo on this box ships without
clippy/rustfmt. A rustup-managed pinned toolchain now lives at
`~/.cargo/bin` (matches `rust-toolchain.toml`; installed with
`--no-modify-path`, so shell profiles and other agents' PATH are untouched).
Run the gates through it explicitly:

```bash
~/.cargo/bin/rustup run 1.98.1 cargo clippy --workspace --all-targets \
  --exclude physis-license -- -D warnings
~/.cargo/bin/rustup run 1.98.1 cargo fmt --all --check
```

`scripts/commercial-release.sh` internally runs `cargo clippy … -D warnings`
through the cargo it is invoked with; invoke it with the rustup-managed cargo
(or with `PATH` prefixed) so the licensed archive builds against the pinned
toolchain. `scripts/open-release.sh` (the free archive) does not require
clippy.

On a clean committed checkout, the operator public verification key is read from
the repository root, so no per-machine setup is needed:

```bash
just unified-release                     # uses ./SIGNING-PUBKEY.hex
PHYSIS_SIGNING_PUBKEY_HEX=<64 hex> just unified-release   # explicit override
```

`SIGNING-PUBKEY.hex` is the **public** verification key a buyer's binary uses to
check a licence — one line, 64 hex characters, prefix `1ad4ec09`. It is
deliberately committed: it makes a release reproducible on any machine, and it
cannot sign anything. The environment still wins when set, which is how a
rotation is rolled out without editing the file first.

Where it came from (measured 2026-11-11): `verification_pubkey_hex=1ad4ec09…`
recorded in the previous release receipt
`physis-jarvis-20261009/tasks/handoffs/MCP-RELEASE-20261004/BUILD.txt`, matching
the truncated value in `research/product/tokensave/TOKENSAVERS.md`. If the key is
ever rotated, replace this file and say so in the release notes; a binary built
with the old key cannot validate licences issued under the new one.

No private issuer key is required. Builders seal source hashes before/after
build, target Linux x86_64 explicitly and record source SHA/version/state.
Outputs at checkout root, with `V=$(just versions | head -1)` semantics:

- `dist/physis-$V-linux-x86_64.tar.gz`: open CLI, HUD and GUI.
- `dist/physis-context-$V-linux-x86_64.tar.gz`: licensed context MCP.
- `dist/SHA256SUMS.txt`: both archives, then per-file checksums inside each.

The internal license issuer is built/version-checked locally and never included
in either customer archive. Existing licenses retain their v1.x major contract.

## Publish verified bytes

Use the full hexadecimal commit tested and recorded in both archives:

```bash
bash scripts/publish-release.sh 1.4.0 --sha FULL_TESTED_COMMIT
# Local provenance validation and command preview; no network or publication.
bash scripts/publish-release.sh --go 1.4.0 --sha FULL_TESTED_COMMIT
```

Publication requires clean source and matching archive metadata/checksums. New
releases target that explicit commit. Existing tags must resolve to it; existing
assets must match byte-for-byte. Changed assets require a new version. Missing
assets may be added only after every existing asset passes comparison.

## Install and roll back

Verify outer checksums before extraction, then inner checksums:

```bash
sha256sum --ignore-missing -c SHA256SUMS.txt
tar -xzf physis-$V-linux-x86_64.tar.gz
cd physis-$V-linux-x86_64
sha256sum -c SHA256SUMS.txt
./install.sh
physis --version
physis-hud --version
```

Each installer retains an existing executable as `.backup-<sha256>` before
replacement. To roll back, restore that preserved file. Preserve MCP host
registrations, use absolute executable/root paths, and restart the particular
host after switching executable files: a running process retains its old build.
Confirm actual `initialize.serverInfo.version` and repository root, not just
configuration text. Commercial license/host setup is in its packaged docs.

## Model periphery (impossibLLM) — release statement

The optional model roles (Tier-3 scorer, exact tokenizer accounting, role
registry) are default-OFF: the default build opens no socket and the offline
claim still holds (`strace -f -e trace=network … | grep -c connect` = 0).
The scorer is selection-only (`lang_backend=tiny`, feature `llm`, resolved
provider) and abstains on unparsable output. Do not translate this into
"learns", savings, or router claims; measurement arms L4 are unrun. See
`docs/plans/2026-10-20-impossibllm-rescope.md`.

Consolidation evidence and frozen branch dispositions:
`tasks/branch-version-progress.md`, `tasks/branch-version-content-audit.json`.
Backup plan/checklist/evidence remain in `tasks/backups/2026-10-05-branch-version/`;
complete pre-integration refs are retained in the original checkout's
`target/branch-version-backups/all-refs-before-integration.bundle`.
