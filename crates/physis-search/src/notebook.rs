//! Token-fixed retrieval over coherence + goal nodes, packed into a budget,
//! with a citation-demanding synthesis prompt.
//!
//! Port of physis-pro `src/web/search.rs::ask_handler` + `src/rag.rs` +
//! `ask_prompt`: lexical BM25 is the floor, dense retrieval stays
//! `semantic: off` until an embedder is wired, never silent.

/// One ranked node hit, with a token count for budget packing.
/// Mirrors physis-pro `SearchNodeHit` (verdict folded in so a failed node can
/// be flagged without a provider round-trip).
#[derive(Debug, Clone, PartialEq)]
pub struct SearchNodeHit {
    pub kind: String,
    pub id: String,
    pub label: String,
    pub score: f32,
    pub tokens: usize,
    /// Asserted outcome in [-1,1] for coherence nodes (goals carry None).
    pub verdict: Option<f32>,
}

/// Heuristic token estimate: whitespace words + 1 per long-word spillover
/// token + 1 per punctuation/separator. Zero-dependency; mirrors BPE over-
/// tokenization. Matches physis-pro `rag::count_tokens`.
pub fn count_tokens(text: &str) -> usize {
    let mut n = 0usize;
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                n += tokenize_word(&word);
                word.clear();
            }
        } else if c.is_alphanumeric() {
            word.push(c);
        } else {
            if !word.is_empty() {
                n += tokenize_word(&word);
                word.clear();
            }
            n += 1;
        }
    }
    if !word.is_empty() {
        n += tokenize_word(&word);
    }
    n.max(1)
}

fn tokenize_word(w: &str) -> usize {
    let len = w.chars().count();
    1 + (len.saturating_sub(6)) / 4
}

/// Greedy token-packed ranker: score-descending, skip chunks that would breach
/// `budget`. Mirrors physis-pro `TokenFixedRetriever::retrieve` (no MMR in v1 —
/// MMR lands with the diversity flag). Returns `truncated` when a scored chunk
/// was dropped for budget.
pub fn pack_token_budgeted(
    hits: Vec<SearchNodeHit>,
    budget: usize,
) -> (Vec<SearchNodeHit>, usize, bool) {
    let mut scored = hits;
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out = Vec::new();
    let mut used = 0usize;
    for h in &scored {
        if used + h.tokens > budget {
            continue;
        }
        used += h.tokens;
        out.push(h.clone());
    }
    // truncated iff a non-tail hit was skipped for budget.
    let truncated = out.len() < scored.len();
    (out, used, truncated)
}

/// 300-token cap for answer synthesis — physis-pro `ASK_MAX_TOKENS`.
pub const ASK_MAX_TOKENS: u32 = 300;

/// Citation-demanding synthesis prompt. Entries numbered [n]; verdicts surfaced
/// as [WORKED]/[FAILED]/[INERT] from the hit's `verdict` field. Mirrors physis-pro
/// `ask_prompt` string-for-string so a claim's citation index is stable.
pub fn ask_prompt(hits: &[SearchNodeHit], question: &str, warn_failures: bool) -> String {
    let mut p = String::from(
        "Answer the question using ONLY the numbered graph entries below. \
         Cite entries as [n] where n is the entry number. If the entries do \
         not contain the answer, say exactly: \
         \"The graph does not cover that yet.\"\n\n",
    );
    if warn_failures {
        p.push_str(
            "WARNING: some entries below are flagged as RECORDED FAILURES \
             (the graph already shows they did not work). Do not recommend a \
             failed entry as a solution unless you explicitly warn that it has \
             failed before. Mark failed entries as [n]* in your answer.\n\n",
        );
    }
    p.push_str("QUESTION: ");
    p.push_str(question);
    p.push_str("\n\nGRAPH ENTRIES:\n");
    for (i, h) in hits.iter().enumerate() {
        let verdict = match h.verdict {
            Some(v) if v <= -0.5 => " [FAILED]",
            Some(v) if v >= 0.5 => " [WORKED]",
            Some(_) => " [INERT]",
            None => "",
        };
        p.push_str(&format!(
            "[{}] ({} {} {}{}\n",
            i + 1,
            h.kind,
            h.id,
            h.label,
            verdict
        ));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_tokens_never_zero_on_empty_and_grows_with_length() {
        assert_eq!(count_tokens(""), 1);
        assert!(count_tokens("hello world") >= count_tokens("hello"));
        assert!(count_tokens("antidisestablishmentarianism") > count_tokens("cat"));
    }

    #[test]
    fn pack_respects_budget_and_flags_truncation() {
        let mk = |id: &str, t: usize| SearchNodeHit {
            kind: "node".into(),
            id: id.into(),
            label: id.into(),
            score: 1.0,
            tokens: t,
            verdict: None,
        };
        let hits = vec![mk("a", 700), mk("b", 700), mk("c", 700)];
        let (packed, used, trunc) = pack_token_budgeted(hits, 1000);
        assert_eq!(packed.len(), 1, "only one 700-token chunk fits 1000");
        assert!(used <= 1000);
        assert!(trunc, "leftover scored chunk was budget-dropped");
    }

    #[test]
    fn ask_prompt_numbers_entries_and_demands_citations() {
        let hits = vec![
            SearchNodeHit {
                kind: "node".into(),
                id: "n1".into(),
                label: "hydraulic press tonnage drift".into(),
                score: 0.9,
                tokens: 4,
                verdict: None,
            },
            SearchNodeHit {
                kind: "goal".into(),
                id: "g1".into(),
                label: "cut scrap rate".into(),
                score: 0.7,
                tokens: 3,
                verdict: None,
            },
        ];
        let p = ask_prompt(&hits, "what do I have on presses?", false);
        assert!(
            p.contains("[1] (node n1 hydraulic press tonnage drift"),
            "{p}"
        );
        assert!(p.contains("[2] (goal g1 cut scrap rate"), "{p}");
        assert!(p.contains("Cite entries as [n]"));
        assert!(p.contains("what do I have on presses?"));
    }
}
