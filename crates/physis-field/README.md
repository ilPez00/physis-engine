# physis-field

Sparse relational cognition for Physis: a deterministic activation field and a
structural mapper over a typed concept graph.

```rust
use physis_field::{demo, Field, map_structure};

let mut field = Field::new(demo::yellow_cap());
let report = field.activate_text(
    "A small, round, yellow plastic bottle cap.",
    &[],
    12,
);
for a in &report.active {
    println!("{} {:.2} {:?}", a.id, a.strength, a.support.first().map(|p| p.summary()));
}

field.inhibit("sun", 2.0);              // suppressed, not deleted
let during = field.activate_text("A small, round, yellow plastic bottle cap.", &[], 12);
assert!(during.find("sun").is_none());
field.release("sun");
assert!(field.activate_text("A small, round, yellow plastic bottle cap.", &[], 12).find("sun").is_some());

let m = map_structure(&demo::cell_solar(), "atom", "solar", 2, 24);
println!("{} {:.2}", m.kind.as_str(), m.score);
```

## What it is

- `ConceptGraph`: typed nodes and assertions with `Origin`
  (`Observed`/`Imported`/`Inferred`/`User`), confidence, source and evidence.
- `Field`: bounded recurrent spreading activation, declared decay/spread,
  degree damping, normalised mass, hard step/top-k budget, reversible
  inhibition, support paths, history, snapshots, incremental deltas and text
  resolution.
- `map_structure`: relational correspondence, systematicity, supported-pair
  accounting, candidate inferences, mismatch/opposed-scale reporting, and
  `AnalogyKind` (geometric/functional/causal/structural/mixed/none).
- `bench`: five arms on one fixture, including an opaque structural control
  where labels are disjoint.

No model, no network, no LLM. The crate is a projection; it does not mutate the
canonical observation log.

## Commonsense and spatial

```sh
cargo run -p physis-field-cli -- commonsense "a round yellow tennis ball" --source both
cargo run -p physis-field-cli -- commonsense "the solar system" --source nextkb
cargo run -p physis-field-cli -- bench
```

NextKB (CC BY 4.0) supplies the ontology; ConceptNet (CC BY-SA 4.0) supplies
properties. The default uses a curated 30-fact ontology; `--source nextkb-full`
loads a 10,000-fact subset generated from the full archive. Both are bundled as small attributed subsets under `data/`; every
assertion keeps `source`, `license`, `origin` and evidence. A tiny
`rule:qualitative-shape` layer adds inferred morphology, never observed facts.
The GUI **Field** tab renders the active field spatially (radial by hop, typed
edges, support path, click-to-inhibit) and can build from the current canonical
`Snapshot`.

## CLI

```sh
cargo run -p physis-field-cli -- cap
cargo run -p physis-field-cli -- cap --inhibit sun
cargo run -p physis-field-cli -- map atom solar
cargo run -p physis-field-cli -- two-stream
cargo run -p physis-field-cli -- bench
```

## Licence / provenance

Project Apache-2.0. Ideas from SME4 (BSD-2-Clause) and Nengo SPA (GPLv2), no
source copied. Model2Vec/NextKB/ConceptNet/MobileCLIP were evaluated for reuse;
see `docs/SEMANTIC_FIELD.md` for the extraction table and verdicts. Demo data is
hand-authored CC0-1.0 and carries an explicit source id.
