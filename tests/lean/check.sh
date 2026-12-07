#!/usr/bin/env bash
set -euo pipefail

lean=${LEAN:-lean}
dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
"$lean" --version
"$lean" "$dir/BitVecIdentity.lean"
if output=$(printf '%s\n' 'theorem invalid (x : BitVec 8) : x + 1 = x := by simp' | "$lean" --stdin 2>&1); then
    printf '%s\n' 'FAIL: Lean accepted a false theorem' >&2
    exit 1
fi
if [[ $output != *"unsolved goals"* ]]; then
    printf 'FAIL: negative control did not fail as expected: %s\n' "$output" >&2
    exit 1
fi
printf '%s\n' 'PASS: model theorem accepted; false theorem rejected'
