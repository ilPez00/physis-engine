//! Measure whether recursive refinement actually helps.
//!
//! The question the refinement must answer for itself: does a second pass with
//! borrowed vocabulary recover the right entry more often than one pass, on text
//! the corpus did not literally contain?
//!
//! Two probe sets, both drawn from the shipped corpus so the expected answer is
//! known:
//!
//! - **name** — only the entry's name ("Task Management"). Hard: one or two
//!   words, none of them a hint.
//! - **hint** — one hint the entry carries ("backlog"). Easy by construction;
//!   it exists to show the ceiling, not to flatter the method.
//!
//! Run with a real embedder:
//!
//! ```sh
//! cargo run -p physis-classify --example probe --release -- 40
//! ```
//!
//! Prints a table and nothing else. A number here is a measurement of *this*
//! corpus and *this* embedder, not a claim about classification in general.

use physis_classify::classify::Prepared;
use physis_classify::corpus::embedded;
use physis_classify::refine::{outcome, refine, vote};
use physis_projection::embed::select;

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(40);

    let corpus = embedded();
    let selected = select(768);
    if !selected.semantic {
        eprintln!(
            "not measured: the selected embedder is '{}' (random projection) and cannot \
             measure similarity. Set PHYSIS_OLLAMA_URL or PHYSIS_OPENAI_* and re-run.",
            selected.label
        );
        std::process::exit(2);
    }
    println!(
        "corpus: {} entries, embedder: {} semantic={}",
        corpus.entries.len(),
        selected.label,
        selected.semantic
    );
    let prepared = Prepared::new(corpus, &*selected.embedder);

    for (label, build) in [
        (
            "name",
            (|i: usize, c: &physis_classify::Corpus| c.entries[i].name.clone())
                as fn(usize, &physis_classify::Corpus) -> String,
        ),
        ("hint", |i: usize, c: &physis_classify::Corpus| {
            c.entries[i]
                .hints
                .first()
                .cloned()
                .unwrap_or_else(|| c.entries[i].name.clone())
        }),
    ] {
        // Deterministic sample across the corpus: every entry has a turn.
        let step = (corpus.entries.len() / n).max(1);
        let mut hits = [0usize; 5];
        let mut score = [0.0f32; 5];
        let mut counted = 0;
        for (k, i) in (0..corpus.entries.len()).step_by(step).take(n).enumerate() {
            let _ = k;
            let text = build(i, corpus);
            let expected = corpus.cell_key(i);
            for (slot, passes) in [(0usize, 1u8), (1, 2), (2, 3)] {
                let r = refine(corpus, &prepared, &*selected.embedder, true, &text, passes);
                if matches!(outcome(&r), physis_classify::Outcome::Classified { .. }) {
                    score[slot] += r.score;
                    if r.cell.key() == expected {
                        hits[slot] += 1;
                    }
                }
            }
            for slot in [3usize, 4] {
                let k = if slot == 3 { 5 } else { 12 };
                let r = vote(corpus, &prepared, &*selected.embedder, true, &text, k);
                if matches!(outcome(&r), physis_classify::Outcome::Classified { .. }) {
                    score[slot] += r.score;
                    if r.cell.key() == expected {
                        hits[slot] += 1;
                    }
                }
            }
            counted += 1;
        }
        if counted == 0 {
            println!("{label}: no probes");
            continue;
        }
        print!("{label:6} n={counted:3} ");
        for (slot, name) in [
            (0usize, "1pass"),
            (1, "2pass"),
            (2, "3pass"),
            (3, "vote5"),
            (4, "vote12"),
        ] {
            print!(
                " {name}: {:>5.1}%/{:.3}",
                100.0 * hits[slot] as f32 / counted as f32,
                score[slot] / counted as f32
            );
        }
        println!();
    }
}
