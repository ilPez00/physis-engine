# physis-language

**Bounded, evidence-bearing language normalization and checked Horn inference.**

Supported meaning is a *controlled fragment*, never arbitrary natural language.
This crate is published standalone because a language layer that cannot show
its premises is a language layer you cannot trust.

## What it does

| Operation | Function | What it returns |
|---|---|---|
| Parse | `inspect(source, language)` | An `Analysis`: formulas, spans, diagnostics, explicit semantic gaps |
| Linearize | `linearize(formula, target_language)` | The formula realized in English, Italian or formal syntax |
| Infer | `infer(analysis, step_limit)` | A bounded `Inference` with replay-checkable premise/rule/substitution evidence |
| Verify | `verify_proof(analysis, earlier, proof)` | Whether a proof holds against the premises it claims |
| Compare | `compare(a, b)` | A `Comparison` under a declared mapping — not arbitrary semantic equivalence |

Supported languages: `SourceLanguage::En`, `SourceLanguage::It`,
`SourceLanguage::Formal`.

## Target, and where this stands

**Target (operator directive, 2026-11-03): Physis should understand all natural
English** — any sentence a person would type in English, parsed into meaning the
engine can check and cite.

This crate is currently the opposite end of that road. Measured, 2026-11-03:

| | Now |
|---|---|
| English statement shapes | 4: `X is P`, `X is not P`, `all P are Q`, `no P are Q` |
| English predicate words | 4: `human`, `humans`, `mortal`, `mortals` |
| Italian | the same 4 shapes over `uomo`/`umano`/`mortale` (+ plurals) |
| Formal | unary atoms and `forall x: P(x) -> Q(x)` |
| Anything else | `complete: false` + a diagnostic span; no meaning is invented |

Probe (the receipt, reproducible):

```sh
physis language inspect --language en "Socrates is human"                        # COMPLETE true
physis language inspect --language en "All humans are mortal"                    # COMPLETE true
physis language inspect --language en "The build failed because the token expired"   # COMPLETE false
```

On 2026-11-03 that probe parsed 2 of 5 ordinary English sentences; the other 3
were refused as `unsupported_statement`. That ratio is the distance to the
target — printed so nobody has to infer it.

Widening the grammar is a decision that arrives with a measurement, not a
tuning knob. There is deliberately no model fallback and no `unwrap_or`-style
recovery here: an unsupported sentence must stay unsupported, or the premise of
the whole crate (a meaning you can replay) stops being true.

## The rule

**Conclusions are conditional, not independently grounded.** An inference
carries the premises, the rule and the substitution that produced it, so a
reader can replay it. A partial parse stays incomplete — it is never rounded
up into a meaning the source did not state.

This is what makes the crate useful in a larger system: an agent can be told
"this follows from these three premises", or nothing.

## Use it

```rust
use physis_language::{inspect, infer, SourceLanguage};

fn main() -> Result<(), String> {
    let analysis = inspect(
        "Human(socrates); forall x: Human(x) -> Mortal(x)",
        SourceLanguage::Formal,
    )?;
    assert!(analysis.complete);
    let inference = infer(&analysis, 8)?;
    println!("{}", inference.render());
    Ok(())
}
```

An incomplete parse is refused rather than guessed at: `infer` returns
`Err("partial analysis cannot license inference")`. A source that does not
parse completely is a source whose meaning is not established.

## Dependencies

Three: `serde`, `serde_json`, `sha2`. No IO, no model, no network, no second
store. The `sha2` dependency is for content identity, not cryptography.

## License

Apache-2.0. See [LICENSE](https://github.com/ilPez00/physis-next/blob/main/LICENSE).
