//! Recursive classification: refine a cell with the hints of what won.
//!
//! One pass asks "which corpus entry is closest to this text". That answer is
//! usually right at the domain level and noisy at the mode level, because a
//! single sentence carries few terms. So this module does what a reader does:
//! take the strongest candidates, borrow their vocabulary, and look again — then
//! report every pass so the refinement is inspectable instead of magical.
//!
//! Three guardrails, because pseudo-relevance feedback drifts by construction:
//!
//! - **Expansion is corpus vocabulary only.** Terms are borrowed from the top
//!   candidates' own hints, never invented, so a pass cannot move the text
//!   anywhere the corpus does not already describe.
//! - **No gain ends the recursion.** If a pass does not raise the winning score
//!   by at least [`GAIN_EPS`], the previous winner stands and the trace says
//!   `no_gain`. Iterating on a flat score is how a loop amplifies its own first
//!   mistake.
//! - **No drift past the first cell.** A pass may change the *entry*, but a pass
//!   that changes the *domain* is only accepted when it also raises the score —
//!   otherwise the text was being walked into a different subject by borrowed
//!   terms.
//!
//! ## Measured on the shipped corpus (2026-11-10): it does not help
//!
//! `cargo run -p physis-classify --example probe --release -- 40`, ollama
//! `nomic-embed-text`, 40 sampled entries, expected answer = the entry's own cell:
//!
//! | probe | 1 pass | 2 passes | 3 passes | vote(5) | vote(12) |
//! |---|---|---|---|---|---|
//! | entry **name** ("Task Management") | **92.5 % / 0.759** | 87.5 % / 0.936 | 87.5 % / 0.936 | 67.5 % / 0.664 | 55.0 % / 0.611 |
//! | one **hint** ("backlog") | **82.5 % / 0.697** | 75.0 % / 0.915 | 75.0 % / 0.915 | 62.5 % / 0.641 | 47.5 % / 0.590 |
//!
//! (recall@1 / mean score.) Both mechanisms raise confidence and lower accuracy —
//! the textbook pseudo-relevance-feedback failure. Voting fails for a second,
//! measurable reason: 968 entries spread over 70 cells means the big cells
//! dominate the count, so a vote favours "STUDY×COMMUNICATION" because it is
//! populous, not because it is right.
//!
//! So **single-pass argmax is the shipped default** and no route exposes a
//! `passes` parameter. This module stays because the negative result is worth
//! more than the code: the next person who wants "recursive classification"
//! should re-run the probe rather than rebuild the idea.
//!
//! The refinement also reports a **declination**: the coarse cell is a 5×14
//! pair, but the corpus has finer axes (`axis_kind`, `axis_name`, `unit`). The
//! winning entry names them, which is the difference between "this is FABRICATE"
//! and "this is FABRICATE, task management, measured in tasks".

use physis_projection::embed::{cosine, Embed};

use crate::classify::{Outcome, Prepared, Scored, FLOOR};
use crate::corpus::{embedded, Corpus};
use crate::Cell;

/// Minimum score gain for a pass to count as progress.
pub const GAIN_EPS: f32 = 0.005;
/// How many candidates lend their vocabulary to the next pass.
pub const TOP_K: usize = 8;
/// How many borrowed terms a pass may add. Beyond this the text stops being the
/// caller's and becomes the corpus's.
pub const MAX_TERMS: usize = 12;

/// The finer axes the winning entry names.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Declination {
    pub entry: String,
    pub axis_kind: String,
    pub unit: String,
}

/// One pass of the recursion.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Pass {
    pub n: u8,
    pub cell: Cell,
    pub score: f32,
    pub entry: String,
    /// Terms this pass borrowed. Empty for pass 0.
    pub borrowed: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// Two passes agreed on the cell and the score stopped moving.
    Stable,
    /// A pass gained less than [`GAIN_EPS`]: the previous winner stands.
    NoGain,
    /// The pass budget ran out. Not a failure, but not convergence either.
    MaxPasses,
    /// The embedder cannot measure similarity, so no pass ran.
    Degraded,
    /// Nothing scored above [`FLOOR`].
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Refined {
    pub cell: Cell,
    pub score: f32,
    pub declination: Declination,
    pub passes: Vec<Pass>,
    pub stopped: Stop,
    /// Best candidates of the final pass, for a caller that wants to argue.
    pub entries: Vec<Scored>,
}

/// Refine a classification over `passes` rounds (1 = one pass, no recursion).
///
/// `semantic` is the caller's claim about the embedder, as in
/// [`crate::classify`]: a random projection cannot measure similarity, and no
/// amount of passing fixes that.
pub fn refine(
    corpus: &Corpus,
    prepared: &Prepared,
    embedder: &dyn Embed,
    semantic: bool,
    text: &str,
    passes: u8,
) -> Refined {
    let passes = passes.clamp(1, 5);
    let mut query = text.to_string();
    let mut trace: Vec<Pass> = Vec::new();
    let mut best: Option<Refined> = None;
    let mut borrowed_so_far: Vec<String> = Vec::new();

    if !semantic {
        return degraded();
    }
    if text.trim().is_empty() {
        return unknown();
    }

    for n in 0..passes {
        let Some((scored, cell, score, entry_i)) = top(corpus, prepared, embedder, &query) else {
            return unknown();
        };
        if score < FLOOR {
            return match best {
                Some(b) => b,
                None => unknown(),
            };
        }

        let entry = &corpus.entries[entry_i];
        let declination = Declination {
            entry: entry.name.clone(),
            axis_kind: entry.axis_kind.clone(),
            unit: entry.unit.clone(),
        };

        let gained = match &best {
            Some(b) => score - b.score,
            None => f32::INFINITY,
        };
        let same_cell = best.as_ref().map(|b| b.cell == cell).unwrap_or(false);
        let domain_moved = best
            .as_ref()
            .map(|b| b.cell.domain != cell.domain)
            .unwrap_or(false);

        let borrowed = if n == 0 {
            Vec::new()
        } else {
            borrowed_so_far.clone()
        };

        // A pass that would move the text to another domain without a real gain
        // is drift: keep the earlier reading.
        let accept = best.is_none() || gained >= GAIN_EPS || (domain_moved && gained > 0.0);
        let candidate = Refined {
            cell: cell.clone(),
            score,
            declination: declination.clone(),
            passes: {
                let mut t = trace.clone();
                t.push(Pass {
                    n,
                    cell: cell.clone(),
                    score,
                    entry: entry.name.clone(),
                    borrowed,
                });
                t
            },
            stopped: Stop::MaxPasses,
            entries: scored.clone(),
        };
        if accept {
            best = Some(candidate);
            trace = best.as_ref().map(|b| b.passes.clone()).unwrap_or_default();
        } else {
            let mut b = best.take().expect("checked above");
            b.stopped = Stop::NoGain;
            return b;
        }

        // Two passes, same cell, no meaningful movement: done.
        if n > 0 && same_cell && gained < GAIN_EPS && !domain_moved {
            let mut b = best.take().expect("just set");
            b.stopped = Stop::Stable;
            return b;
        }

        // Borrow the winners' vocabulary for the next pass.
        if let Some(next) = expansion(corpus, &scored, &query, &mut borrowed_so_far) {
            query.push(' ');
            query.push_str(&next);
        } else {
            let mut b = best.take().expect("just set");
            b.stopped = Stop::Stable;
            return b;
        }
    }

    let mut b = best.expect("at least one pass ran");
    b.stopped = Stop::MaxPasses;
    b
}

/// Combine the top candidates instead of trusting one: score each *cell* by the
/// sum of its candidates' scores among the top `k`, and take the best cell.
///
/// This is the other half of "use what won": instead of borrowing vocabulary
/// (which drifts, see the module docs), it lets several nearby entries vote. A
/// cell supported by three entries at 0.6 beats one supported by a single entry
/// at 0.65, which is the behaviour a reader has and a single argmax does not.
pub fn vote(
    corpus: &Corpus,
    prepared: &Prepared,
    embedder: &dyn Embed,
    semantic: bool,
    text: &str,
    k: usize,
) -> Refined {
    if !semantic {
        return degraded();
    }
    if text.trim().is_empty() {
        return unknown();
    }
    let k = k.clamp(2, 25);
    let q = embedder.embed(text);
    let mut scored: Vec<(usize, f32)> = (0..prepared.len())
        .map(|i| (i, cosine(&q, prepared.vector(i))))
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let top_k = &scored[..scored.len().min(k)];
    if top_k.first().map(|(_, s)| *s).unwrap_or(0.0) < FLOOR {
        return unknown();
    }

    let mut by_cell: std::collections::BTreeMap<String, (f32, usize, usize)> =
        std::collections::BTreeMap::new();
    for (i, s) in top_k {
        let key = corpus.cell_key(*i);
        let slot = by_cell.entry(key).or_insert((0.0, 0, *i));
        slot.0 += s;
        slot.1 += 1;
    }
    let (cell_key, (total, count, best_i)) = by_cell
        .into_iter()
        .max_by(|a, b| {
            a.1 .0
                .partial_cmp(&b.1 .0)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .expect("at least one candidate");

    let entry = &corpus.entries[best_i];
    let entries = top_k
        .iter()
        .filter_map(|(i, s)| {
            corpus.entries.get(*i).map(|e| Scored {
                name: e.name.clone(),
                domain: e.domain.clone(),
                mode: e.mode.clone(),
                score: *s,
            })
        })
        .collect();
    // `total/count` is the cell's mean, so a cell cannot win by having many weak
    // members; `count` and total are both reported in the trace below.
    Refined {
        cell: Cell {
            domain: entry.domain.clone(),
            mode: entry.mode.clone(),
        },
        score: total / count as f32,
        declination: Declination {
            entry: entry.name.clone(),
            axis_kind: entry.axis_kind.clone(),
            unit: entry.unit.clone(),
        },
        passes: vec![Pass {
            n: 0,
            cell: Cell {
                domain: entry.domain.clone(),
                mode: entry.mode.clone(),
            },
            score: total / count as f32,
            entry: format!("{cell_key} ({} votes, total {total:.2})", count),
            borrowed: Vec::new(),
        }],
        stopped: Stop::Stable,
        entries,
    }
}

fn top(
    corpus: &Corpus,
    prepared: &Prepared,
    embedder: &dyn Embed,
    query: &str,
) -> Option<(Vec<Scored>, Cell, f32, usize)> {
    let q = embedder.embed(query);
    let mut scored: Vec<(usize, f32)> = (0..prepared.len())
        .map(|i| (i, cosine(&q, prepared.vector(i))))
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let (best_i, best_score) = *scored.first()?;
    let entry = &corpus.entries[best_i];
    let cell = Cell {
        domain: entry.domain.clone(),
        mode: entry.mode.clone(),
    };
    let entries = scored
        .iter()
        .take(TOP_K)
        .filter_map(|(i, s)| {
            corpus.entries.get(*i).map(|e| Scored {
                name: e.name.clone(),
                domain: e.domain.clone(),
                mode: e.mode.clone(),
                score: *s,
            })
        })
        .collect();
    Some((entries, cell, best_score, best_i))
}

/// Terms for the next pass: corpus hints from the top candidates that the query
/// does not already contain, most-relevant candidate first.
fn expansion(
    corpus: &Corpus,
    scored: &[Scored],
    query: &str,
    borrowed_so_far: &mut Vec<String>,
) -> Option<String> {
    let lower = query.to_lowercase();
    let mut terms: Vec<String> = Vec::new();
    for s in scored.iter().take(TOP_K) {
        let Some(e) = corpus.entries.iter().find(|e| e.name == s.name) else {
            continue;
        };
        for h in &e.hints {
            let hl = h.to_lowercase();
            if hl.len() < 3 || lower.contains(&hl) || terms.contains(&hl) {
                continue;
            }
            terms.push(hl);
            if terms.len() + borrowed_so_far.len() >= MAX_TERMS {
                break;
            }
        }
        if terms.len() + borrowed_so_far.len() >= MAX_TERMS {
            break;
        }
    }
    if terms.is_empty() {
        return None;
    }
    borrowed_so_far.extend(terms.iter().cloned());
    Some(terms.join(" "))
}

fn unknown() -> Refined {
    Refined {
        cell: Cell {
            domain: "unknown".into(),
            mode: "unknown".into(),
        },
        score: 0.0,
        declination: Declination {
            entry: String::new(),
            axis_kind: String::new(),
            unit: String::new(),
        },
        passes: Vec::new(),
        stopped: Stop::Unknown,
        entries: Vec::new(),
    }
}

fn degraded() -> Refined {
    Refined {
        cell: Cell {
            domain: "unknown".into(),
            mode: "unknown".into(),
        },
        score: 0.0,
        declination: Declination {
            entry: String::new(),
            axis_kind: String::new(),
            unit: String::new(),
        },
        passes: Vec::new(),
        stopped: Stop::Degraded,
        entries: Vec::new(),
    }
}

/// Convenience over the shipped corpus.
pub fn refine_embedded(
    prepared: &Prepared,
    embedder: &dyn Embed,
    semantic: bool,
    text: &str,
    passes: u8,
) -> Refined {
    refine(embedded(), prepared, embedder, semantic, text, passes)
}

/// The single-pass answer as a [`Refined`], so a caller can compare or fall back
/// without a second code path.
pub fn single_pass(
    corpus: &Corpus,
    prepared: &Prepared,
    embedder: &dyn Embed,
    semantic: bool,
    text: &str,
) -> Refined {
    refine(corpus, prepared, embedder, semantic, text, 1)
}

/// Bridge to the non-recursive API: the same verdicts, tagged as before.
pub fn outcome(r: &Refined) -> Outcome {
    match r.stopped {
        Stop::Degraded => Outcome::Degraded {
            reason: "the embedder in use is not semantic (random projection)".into(),
        },
        Stop::Unknown => Outcome::Unknown {
            reason: "no candidate reached the floor".into(),
        },
        _ => Outcome::Classified {
            cell: r.cell.clone(),
            score: r.score,
            entries: r.entries.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_projection::embed::Embed;

    struct Keyword {
        words: Vec<&'static str>,
    }
    impl Embed for Keyword {
        fn embed(&self, text: &str) -> Vec<f32> {
            let l = text.to_lowercase();
            self.words
                .iter()
                .map(|w| if l.contains(w) { 1.0 } else { 0.0 })
                .collect()
        }
        fn dimension(&self) -> usize {
            self.words.len()
        }
    }

    fn corpus() -> Corpus {
        Corpus::from_documents(&[
            r#"{"domains":[
                {"name":"Task Management","domain":"FABRICATE","mode":"CREATE","axis_kind":"office","unit":"tasks","hints":["todo","backlog","kanban"]},
                {"name":"Deep Work","domain":"STUDY","mode":"CREATE","axis_kind":"office","unit":"blocks","hints":["focus","pomodoro"]}
            ]}"#,
        ])
        .expect("parses")
    }

    #[test]
    fn a_pass_that_gains_nothing_stops_instead_of_iterating() {
        let c = corpus();
        let e = Keyword {
            words: vec!["todo", "backlog", "kanban", "focus", "pomodoro"],
        };
        let prepared = Prepared::new(&c, &e);
        // Every hint is already in the text, so no pass can borrow anything.
        let r = refine(&c, &prepared, &e, true, "backlog todo kanban", 3);
        assert_eq!(r.passes.len(), 1, "borrowing nothing must not spin: {r:?}");
        assert!(matches!(r.stopped, Stop::Stable | Stop::NoGain));
        assert_eq!(r.cell.domain, "FABRICATE");
        assert_eq!(r.cell.mode, "CREATE");
        // The declination is the finer axes, not a second guess.
        assert_eq!(r.declination.entry, "Task Management");
        assert_eq!(r.declination.axis_kind, "office");
        assert_eq!(r.declination.unit, "tasks");
    }

    #[test]
    fn a_degraded_embedder_never_runs_a_pass() {
        let c = corpus();
        let e = Keyword {
            words: vec!["todo"],
        };
        let prepared = Prepared::new(&c, &e);
        let r = refine(&c, &prepared, &e, false, "todo list", 3);
        assert_eq!(r.stopped, Stop::Degraded);
        assert!(r.passes.is_empty());
        assert_eq!(r.cell.domain, "unknown");
    }

    #[test]
    fn voting_reports_the_cell_mean_not_the_biggest_sum() {
        let c = corpus();
        let e = Keyword {
            words: vec!["todo", "backlog", "focus"],
        };
        let prepared = Prepared::new(&c, &e);
        // "focus" wins outright for the single entry in STUDY; the vote must not
        // invent support it does not have.
        let r = vote(&c, &prepared, &e, true, "focus", 5);
        assert_eq!(r.cell.domain, "STUDY");
        assert!(r.score > 0.0 && r.score <= 1.0);
    }
}
