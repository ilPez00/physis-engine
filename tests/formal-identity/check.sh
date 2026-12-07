#!/usr/bin/env bash
set -euo pipefail

# This is an experiment, not a source-bound proof receipt or acceptance gate.
: "${AENEAS_ROOT:?set AENEAS_ROOT to the pinned Aeneas checkout}"
: "${LEAN_BIN:?set LEAN_BIN to the Lean 4.35.0 bin directory}"
fixture=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/physis-formal-identity.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/src"
cp "$fixture/Cargo.toml" "$work/Cargo.toml"
cp "$fixture/src/lib.rs" "$work/src/lib.rs"
manifest_hash=$(sha256sum "$work/Cargo.toml" | cut -d' ' -f1)
source_hash=$(sha256sum "$work/src/lib.rs" | cut -d' ' -f1)

charon="$AENEAS_ROOT/charon/charon/target/release/charon"
aeneas="$AENEAS_ROOT/src/_build/default/main.exe"
backend="$AENEAS_ROOT/backends/lean"
test "$(git -C "$AENEAS_ROOT" rev-parse HEAD)" = 472b3d560cf236db50f38ad421eb0a88b57a1580
test "$(git -C "$AENEAS_ROOT/charon" rev-parse HEAD)" = 40ca4ab6c10ecb7629320d6eccc0f41423fbe889
"$LEAN_BIN/lean" --version | grep -F 'version 4.35.0' >/dev/null

cd "$work"
RUSTUP_TOOLCHAIN=nightly-2026-09-17 "$charon" cargo --preset=aeneas
"$aeneas" -backend lean -warnings-as-errors -abort-on-error -emit-json physis_identity_fixture.llbc
cp PhysisIdentityFixture.lean positive.lean
cat >> positive.lean <<'EOF'
open physis_identity_fixture Aeneas Aeneas.Std
theorem preserves (x : Std.U8) : baseline x = candidate x := by
  simp [baseline, candidate, core.num.U8.wrapping_add, UScalar.wrapping_add]
#print axioms preserves
EOF
cp PhysisIdentityFixture.lean negative.lean
cat >> negative.lean <<'EOF'
open physis_identity_fixture Aeneas Aeneas.Std
theorem invalid_preserves (x : Std.U8) : baseline x = invalid x := by
  simp [baseline, invalid, core.num.U8.wrapping_add, UScalar.wrapping_add]
EOF
cd "$backend"
PATH="$LEAN_BIN:$PATH" "$LEAN_BIN/lake" env lean -E warning "$work/positive.lean"
if PATH="$LEAN_BIN:$PATH" "$LEAN_BIN/lake" env lean -E warning "$work/negative.lean" >"$work/negative.log" 2>&1; then
    echo 'ERROR: Lean accepted the invalid equivalence' >&2
    exit 1
fi
grep -F 'unsolved goals' "$work/negative.log" >/dev/null || { cat "$work/negative.log" >&2; exit 1; }
test "$(sha256sum "$fixture/Cargo.toml" | cut -d' ' -f1)" = "$manifest_hash" || { echo 'ERROR: manifest changed during checking' >&2; exit 1; }
test "$(sha256sum "$fixture/src/lib.rs" | cut -d' ' -f1)" = "$source_hash" || { echo 'ERROR: source changed during checking' >&2; exit 1; }
printf 'source sha256: %s\n' "$source_hash"
echo 'PASS: generated identity theorem checked; invalid theorem rejected'
