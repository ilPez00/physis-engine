#!/usr/bin/env bash
# The harness that models your codebase models the world.
#
# One loop, four domains: ingest live feeds (earthquakes, currency rates,
# satellites, weather) into the same append-only provenance log the code
# world uses, read them back with their receipts, watch the pipeline
# refuse what no source covers, and export the whole thing as a
# provenance graph.
#
# Usage: ./demos/world-demo.sh [workdir]   (default: a mktemp dir)
# Everything is local: bounded fetch (byte ceiling + timeout), cache-pinned
# payloads, honest receipts. Re-ingesting an unchanged feed appends nothing.
set -euo pipefail
W="${1:-$(mktemp -d /tmp/physis-world-XXXX)}"
B="${PHYSIS_BIN:-physis}"
echo "== world: $W"
export PHYSIS_STORE_DIR="$W/.physis-next"

echo "== 1. ingest live feeds (bounded fetch, honest receipts)"
$B ingest usgs/quakes      "$W" | tail -1
$B ingest ecb-fx/fx        "$W" | tail -1
$B ingest celestrak/sats   "$W" | tail -1
$B ingest open-meteo/weather --lat 37.5 --lon 15.0 "$W" | tail -1

echo "== 2. the cadence floor is declared, and refusing to hammer a source is the default"
$B ingest ecb-fx/fx "$W" 2>&1 | tail -1 || true
echo "   (parse-and-receipt without touching the log:)"
$B ingest ecb-fx/fx --dry-run "$W" 2>&1 | tail -1 || true

echo "== 3. read a fact back with its receipt"
QUAKE=$($B graph-at --until-seq 999999999 2>/dev/null >/dev/null; true)
SUB=$($B subject --help >/dev/null 2>&1 && echo ok)
FIRST_GEO=$(grep -m1 '"subject":"geo:usgs:quakes' "$W/.physis-next/observations.jsonl" | python3 -c 'import json,sys; print(json.loads(sys.stdin.read())["subject"])' 2>/dev/null || true)
if [ -n "${FIRST_GEO:-}" ]; then
  $B subject "$FIRST_GEO" --path "$W" | head -3
fi

echo "== 3b. a natural-language question over the ingested world (kind-scoped)"
export PHYSIS_EMBEDDER="${PHYSIS_EMBEDDER:-ollama}"
export PHYSIS_EMBED_MODEL="${PHYSIS_EMBED_MODEL:-mxbai-embed-large}"
$B search "which earthquakes were recorded near california" --kind geo --limit 3 --path "$W" | head -3
$B search "what is the weather like right now" --kind ext --limit 2 --path "$W" | head -2
$B search "euro dollar exchange rate" --kind ext --limit 1 --path "$W" | head -1

echo "== 3c. projection: the latest measured value, projected — labelled PREDICTED, never silently"
$B project --subject "ext:ecb-fx:fx:EUR:USD" --prop rate --horizon-hours 24 "$W" 2>&1 | head -5 || true
echo "   and the abstention when the prop does not exist:"
$B project --subject "ext:ecb-fx:fx:EUR:USD" --prop temperature --horizon-hours 24 "$W" 2>&1 | head -2 || true

echo "== 4. the refusal: a topic no source covers"
unset PHYSIS_EMBEDDER PHYSIS_EMBED_MODEL
$B search "where is the kpop idol database implemented" --path "$W" --limit 3 || true

echo "== 5. export the multi-domain world as a provenance graph"
$B export-relate --root "$W" --out "$W/world.cypher" | tail -1
echo "== world.cypher: $W/world.cypher"
echo "== every node in that file carries evidence_seqs"
