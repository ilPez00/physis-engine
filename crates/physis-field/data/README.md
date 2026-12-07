# Commonsense data

Two separate, attributed sources are bundled as small subsets:

| Directory | Source | Licence | Role |
|---|---|---|---|
| `nextkb/` | NextKB (QRG, Northwestern) | CC BY 4.0 | curated ontology (30 facts) and optional `nextkb-extended.jsonl` (10,000 facts from the full archive) |
| `conceptnet/` | ConceptNet 5.7 | CC BY-SA 4.0 | properties, parts, use, causes, capability |

The two datasets are **not merged into a single redistributed database**. The
field can load either or both at runtime; every assertion keeps its `source`
and `license` fields, so the provenance is inspectable. If a combined graph is
redistributed, treat the combined data as CC BY-SA 4.0 (the more restrictive
licence); the code remains Apache-2.0.

Regenerate:

```sh
python3 scripts/build-nextkb-subset.py /path/to/nextkb/fire/flat-files/nextkb
python3 scripts/build-nextkb-extended.py /path/to/nextkb/fire/flat-files/nextkb 10000
python3 scripts/build-conceptnet-subset.py /path/to/conceptnet-assertions-5.7.0.csv.gz
```
