#!/usr/bin/env bash
# Build a scratch gate world with machine+boot rows and serve it for the
# headless gate. The /tmp world from 2026-12-05 died with the reboot; this
# makes the gate reproducible from any checkout with any physis binary.
#
# Usage:
#   apps/physis-tui/gate-world.sh [PHYSIS_BIN] [PORT]
#   PHYSIS_BIN defaults to ~/air-lab/bin/physis (or `physis` on PATH)
#   PORT defaults to 18977
#
# Prints the PHYSIS_TOKEN to use, then serves until interrupted:
#   PHYSIS_TOKEN=$(...) python3 apps/physis-tui/gate.py --http http://127.0.0.1:$PORT
set -euo pipefail

BIN="${1:-${PHYSIS_BIN:-$HOME/air-lab/bin/physis}}"
PORT="${2:-18977}"
[ -x "$BIN" ] || BIN="$(command -v physis)"
ROOT="${GATE_WORLD:-/tmp/physis-gate-world}"
STORE="$ROOT/.physis-next"

rm -rf "$ROOT"
mkdir -p "$ROOT"
export PHYSIS_STORE_DIR="$STORE"
# a small tree plus the host scan: gives the gate its machine + boot rows.
# The observed dir defaults to the caller's cwd but can be redirected with
# GATE_OBSERVE_DIR. A huge cwd (a full cargo checkout with target/) makes
# the observe take minutes and the gate report "engine not answering" while
# the serve never started — so a large tree is refused with the fix named,
# never silently slow.
OBSERVE_DIR="${GATE_OBSERVE_DIR:-$(pwd)}"
FILE_COUNT=$(find "$OBSERVE_DIR" -type f 2>/dev/null | wc -l)
if [ "$FILE_COUNT" -gt 5000 ]; then
  echo "gate-world: $OBSERVE_DIR holds $FILE_COUNT files — too big to observe" >&2
  echo "  point GATE_OBSERVE_DIR at a small tree (the gate needs only a few" >&2
  echo "  files plus the host scan for machine and boot rows)" >&2
  exit 1
fi
"$BIN" observe "$OBSERVE_DIR" >/dev/null
"$BIN" host "$OBSERVE_DIR" >/dev/null

TOK="tok-gate-$(date +%s)"
printf '{ "%s": { "actor": "gate", "clearance": "restricted" } }\n' "$TOK" \
  > "$STORE/actors.json"
chmod 600 "$STORE/actors.json"

echo "world: $ROOT"
echo "token: $TOK"
echo "run:   PHYSIS_TOKEN=$TOK python3 apps/physis-tui/gate.py --http http://127.0.0.1:$PORT"
exec "$BIN" serve --http "127.0.0.1:$PORT" --path "$ROOT"
