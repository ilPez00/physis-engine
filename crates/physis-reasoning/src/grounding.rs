//! The grounding gate: a produced claim either quotes its source or is dropped.
//!
//! This is the trust primitive for anything generated that claims provenance —
//! a decision, a rationale, a review finding. A field whose tokens are not all
//! present in the source text it cites is *cleared*, not softened; a candidate
//! whose every gated field fails is rejected and never returned. Fluent but
//! invented content must not become a stored claim.
//!
//! It works on plain data so any producer can call it without a module cycle,
//! and it is deliberately crude: token containment, order-free, punctuation and
//! case folded. Crude is the point — a check whose failure mode an author can
//! predict is a check authors write for.

/// One produced claim awaiting verification.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// The action or choice being claimed.
    pub decision: String,
    /// Why — must be grounded in the source.
    pub rationale: String,
    /// Verbatim span allegedly from `source_text`.
    pub source_quote: String,
    /// The source the candidate claims to come from.
    pub source_text: String,
    /// Stamped by [`apply`]; meaningless before that.
    pub verification: Verdict,
}

impl Candidate {
    pub fn new(
        decision: impl Into<String>,
        rationale: impl Into<String>,
        source_quote: impl Into<String>,
        source_text: impl Into<String>,
    ) -> Self {
        Self {
            decision: decision.into(),
            rationale: rationale.into(),
            source_quote: source_quote.into(),
            source_text: source_text.into(),
            verification: Verdict::Unverified,
        }
    }
}

/// Strongest surviving verdict across the gated fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// All gated fields matched the source.
    Grounded,
    /// Some did; the rest were cleared.
    Partial,
    /// None did — the candidate is rejected and never returned.
    Unverified,
}

impl Verdict {
    /// Stable tag for logs and provenance records.
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Grounded => "grounded",
            Verdict::Partial => "partial",
            Verdict::Unverified => "unverified",
        }
    }
}

/// The gated fields, all enforced equally: `decision`, `rationale`,
/// `source_quote`.
pub const GATED_FIELDS: usize = 3;

/// Normalize into comparable tokens: lowercase, split on non-alphanumeric.
/// Shared with [`crate::ngram`] on purpose — a span the gate accepts is a span
/// the fluency floor scored, so the two numbers never disagree.
pub(crate) fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

/// Every token of `needle` appears somewhere in `haystack`.
fn token_match(needle: &str, haystack: &[String]) -> bool {
    let n = tokens(needle);
    !n.is_empty() && !haystack.is_empty() && n.iter().all(|t| haystack.contains(t))
}

/// Clear ungrounded fields, reject candidates with no surviving evidence.
///
/// Returns the kept candidates (verification stamped, best first) and how many
/// were rejected. An empty `source_text` rejects unconditionally: nothing can
/// be grounded against nothing.
pub fn apply(candidates: Vec<Candidate>) -> (Vec<Candidate>, usize) {
    let mut kept = Vec::with_capacity(candidates.len());
    let mut rejected = 0;

    for mut c in candidates {
        if c.source_text.trim().is_empty() {
            rejected += 1;
            continue;
        }
        let hay = tokens(&c.source_text);
        let fields = [
            token_match(&c.decision, &hay),
            token_match(&c.rationale, &hay),
            token_match(&c.source_quote, &hay),
        ];
        let grounded = fields.iter().filter(|ok| **ok).count();

        c.verification = match grounded {
            n if n == GATED_FIELDS => Verdict::Grounded,
            0 => {
                rejected += 1;
                continue;
            }
            _ => Verdict::Partial,
        };
        if !fields[0] {
            c.decision.clear();
        }
        if !fields[1] {
            c.rationale.clear();
        }
        if !fields[2] {
            c.source_quote.clear();
        }
        kept.push(c);
    }

    kept.sort_by_key(|c| c.verification.as_str() != "grounded");
    (kept, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "Supplier ACME SpA invoiced 120 EUR on 2026-01-31 for goods.";

    #[test]
    fn a_fully_quoted_candidate_is_grounded() {
        let c = Candidate::new(
            "acme invoiced 120 eur",
            "goods for 120 eur",
            "ACME SpA invoiced 120 EUR",
            SOURCE,
        );
        let (kept, rejected) = apply(vec![c]);
        assert_eq!(rejected, 0);
        assert_eq!(kept[0].verification, Verdict::Grounded);
    }

    #[test]
    fn an_invented_field_is_cleared_not_softened() {
        let c = Candidate::new(
            "acme invoiced",
            "because the manager approved a discount",
            "ACME SpA invoiced",
            SOURCE,
        );
        let (kept, _) = apply(vec![c]);
        assert_eq!(kept[0].verification, Verdict::Partial);
        assert_eq!(kept[0].rationale, "");
    }

    #[test]
    fn a_wholly_invented_candidate_is_rejected() {
        let c = Candidate::new(
            "the board approved a merger",
            "synergy",
            "signed in Zurich",
            SOURCE,
        );
        let (kept, rejected) = apply(vec![c]);
        assert!(kept.is_empty());
        assert_eq!(rejected, 1);
    }

    #[test]
    fn nothing_grounds_against_empty_source() {
        let c = Candidate::new("acme", "goods", "ACME", "");
        let (kept, rejected) = apply(vec![c]);
        assert!(kept.is_empty());
        assert_eq!(rejected, 1);
    }

    #[test]
    fn matching_ignores_case_and_punctuation_but_not_words() {
        let c = Candidate::new("ACME, invoiced!", "goods", "120 EUR", SOURCE);
        let (kept, _) = apply(vec![c]);
        assert_eq!(kept[0].verification, Verdict::Grounded);

        let c = Candidate::new("ACME refunded", "goods", "120 EUR", SOURCE);
        let (kept, _) = apply(vec![c]);
        assert_eq!(kept[0].verification, Verdict::Partial);
    }
}
