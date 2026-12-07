//! Candidate conflicts between remembered notes.
//!
//! This is a **report-only heuristic**, not an NLI judgement and not a truth
//! claim. Two notes are compared only when they share rare subject words —
//! `worker`, `buffer` and `uses` are everywhere; `hazel`, `estuary` and
//! `sweep` name one thing — and a pair is raised only on a concrete signal: a
//! differing number, a differing unit, a negation asymmetry, a differing
//! modality, or an antonym. A look-alike with none of those is not raised.
//!
//! Negation and modality are read **per clause, and only from a clause that
//! shares a rare subject word with the other note**. A note's later sentences
//! often carry context ("figures were collected in staging, not in a controlled
//! harness") without being about the subject at all; letting a negation there
//! pair two notes that otherwise agree is how a queue drowns its reader. The
//! same applies to modality, which is reduced to *required* vs *permitted* so
//! that `must` and `should` — both obligations — do not look like a conflict.
//!
//! The gate is deliberately not whole-text similarity: a real contradiction is
//! often a short correction beside a long original, and Jaccard would reject it
//! for being short.
//!
//! The alternative — "these notes look similar, ask a person" — is noise. The
//! queue says which signal fired so the reader can reject the pair quickly.

use std::collections::{BTreeSet, HashMap};

/// Bound the scan so a huge note log cannot make one tool call unbounded.
pub const MAX_NOTES: usize = 10_000;
/// Default number of pairs returned.
pub const DEFAULT_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NoteConflict {
    pub a: u64,
    pub b: u64,
    /// `value`, `unit`, `negation`, `modality` or `antonym`.
    pub hint: &'static str,
    /// The concrete difference, e.g. `"3" vs "5"` or `"day" vs "hour"`.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NoteConflictReport {
    pub scanned: usize,
    pub truncated: bool,
    pub pairs: Vec<NoteConflict>,
}

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "for", "from", "has", "have",
    "if", "in", "is", "it", "its", "of", "on", "or", "that", "the", "their", "then", "there",
    "these", "they", "this", "to", "was", "were", "will", "with", "you", "your", "we", "our", "i",
    "he", "she", "them", "than", "so", "do", "does", "did", "which", "who", "when", "where",
    "what", "why", "how",
];

const NEGATIONS: &[&str] = &[
    "not",
    "no",
    "never",
    "cannot",
    "cant",
    "nothing",
    "neither",
    "nor",
    "forbidden",
    "prohibited",
    "disallowed",
    "wrong",
    "stopped",
];

const UNITS: &[&str] = &[
    "second", "seconds", "minute", "minutes", "hour", "hours", "day", "days", "week", "weeks",
    "month", "months", "year", "years", "ms", "kb", "mb", "gb", "bytes", "percent",
];

const ANTONYMS: &[(&str, &str)] = &[
    ("resolved", "open"),
    ("fixed", "open"),
    ("closed", "open"),
    ("increase", "decrease"),
    ("allow", "deny"),
    ("allow", "forbid"),
    ("permitted", "forbidden"),
    ("enable", "disable"),
    ("enabled", "disabled"),
    ("valid", "invalid"),
    ("before", "after"),
    ("accept", "reject"),
    ("required", "optional"),
    ("include", "exclude"),
    ("public", "private"),
    ("add", "remove"),
];

struct Signature {
    seq: u64,
    words: Vec<String>,
    numbers: Vec<String>,
    units: BTreeSet<String>,
    /// Words of each clause that carries a negation. A negated clause is only
    /// a signal when it also shares a rare subject word with the other note.
    negated_clauses: Vec<Vec<String>>,
    /// Words and obligation strength (`required` / `permitted`) of each clause
    /// that carries a modal verb.
    modal_clauses: Vec<(Vec<String>, BTreeSet<&'static str>)>,
}

fn tokenize(body: &str) -> Vec<String> {
    body.to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
        .map(|t| t.trim_matches('.'))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn number(token: &str) -> Option<String> {
    // Keep dotted versions out of the number comparison: `1.9.1` is a version,
    // not a value, and treating its pieces as three numbers invents conflicts.
    if token.matches('.').count() > 1 {
        return None;
    }
    let value: f64 = token.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(format!("{value}"))
}

/// Split a note into clauses on sentence punctuation and line breaks.
///
/// A `.` only ends a clause when whitespace or the end of the text follows it,
/// so `config.rs` and `1.9.1` stay whole.
fn clauses(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = body.char_indices().peekable();
    while let Some((idx, c)) = chars.next() {
        let boundary = match c {
            '\n' | '!' | '?' | '\u{2014}' => true,
            '.' => chars
                .peek()
                .map(|(_, next)| next.is_whitespace())
                .unwrap_or(true),
            _ => false,
        };
        if boundary {
            out.push(&body[start..idx]);
            start = idx + c.len_utf8();
        }
    }
    if start < body.len() {
        out.push(&body[start..]);
    }
    out
}

/// `must`/`shall`/`should` state an obligation; `may`/`can`/`could`/`might`
/// state a permission. A differing word inside one strength band is wording,
/// not a conflict.
fn modality_strength(token: &str) -> Option<&'static str> {
    match token {
        "must" | "shall" | "should" => Some("required"),
        "may" | "can" | "could" | "might" => Some("permitted"),
        _ => None,
    }
}

fn signature(seq: u64, body: &str) -> Signature {
    let mut words = BTreeSet::new();
    let mut numbers = BTreeSet::new();
    let mut units = BTreeSet::new();
    let mut negated_clauses = Vec::new();
    let mut modal_clauses = Vec::new();
    for clause in clauses(body) {
        let mut clause_words = BTreeSet::new();
        let mut negated = false;
        let mut strengths = BTreeSet::new();
        for token in tokenize(clause) {
            if let Some(n) = number(&token) {
                numbers.insert(n);
                continue;
            }
            if NEGATIONS.contains(&token.as_str()) {
                negated = true;
            }
            if let Some(strength) = modality_strength(&token) {
                strengths.insert(strength);
            }
            if UNITS.contains(&token.as_str()) {
                units.insert(token.clone());
            }
            if !STOP.contains(&token.as_str()) {
                words.insert(token.clone());
                clause_words.insert(token);
            }
        }
        if negated && !clause_words.is_empty() {
            negated_clauses.push(clause_words.iter().cloned().collect());
        }
        if !strengths.is_empty() {
            modal_clauses.push((clause_words.into_iter().collect(), strengths));
        }
    }
    Signature {
        seq,
        words: words.into_iter().collect(),
        numbers: numbers.into_iter().collect(),
        units,
        negated_clauses,
        modal_clauses,
    }
}

/// Whether a clause mentions one of the subject words the two notes share.
fn touches(words: &[String], rare: &[&String]) -> bool {
    rare.iter().any(|word| words.binary_search(*word).is_ok())
}

fn modal_strengths(signature: &Signature, rare: &[&String]) -> BTreeSet<&'static str> {
    let mut out = BTreeSet::new();
    for (words, strengths) in &signature.modal_clauses {
        if touches(words, rare) {
            out.extend(strengths.iter().copied());
        }
    }
    out
}

fn shared_words(a: &[String], b: &[String]) -> usize {
    let (mut i, mut j, mut shared) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared
}

fn antonym(a: &Signature, b: &Signature) -> Option<(&'static str, &'static str)> {
    for (left, right) in ANTONYMS {
        let has = |s: &Signature, w: &str| {
            s.words
                .binary_search_by(|word| word.as_str().cmp(w))
                .is_ok()
        };
        if (has(a, left) && has(b, right)) || (has(a, right) && has(b, left)) {
            return Some((left, right));
        }
    }
    None
}

fn same_chain(a: u64, b: u64, lineage: &HashMap<u64, u64>) -> bool {
    let mut cur = a;
    let mut steps = 0;
    while let Some(prev) = lineage.get(&cur) {
        if *prev == b {
            return true;
        }
        cur = *prev;
        steps += 1;
        if steps > 1_000 {
            break;
        }
    }
    false
}

/// A word is a subject word when at most this many notes contain it. On the
/// benchmark's 500-fact world the invented subject words sit at 4–6 and the
/// template words (`worker`, `buffer`, `uses`) at hundreds.
const RARE_DF: usize = 10;

fn conflicts_between(
    a: &Signature,
    b: &Signature,
    df: &HashMap<String, usize>,
) -> Option<NoteConflict> {
    let shared = shared_words(&a.words, &b.words);
    if shared < 3 {
        return None;
    }
    let rare: Vec<&String> = a
        .words
        .iter()
        .filter(|word| b.words.binary_search(*word).is_ok())
        .filter(|word| {
            df.get(*word)
                .map(|count| *count <= RARE_DF)
                .unwrap_or(false)
        })
        .collect();
    // Two shared subject words: the notes are about the same thing. One is a
    // coincidence, and zero is the template.
    if rare.len() < 2 {
        return None;
    }
    let shorter = a.words.len().min(b.words.len());
    if shorter == 0 || shared * 10 < shorter * 4 {
        return None;
    }

    if !a.numbers.is_empty() && !b.numbers.is_empty() && a.numbers != b.numbers {
        return Some(NoteConflict {
            a: a.seq,
            b: b.seq,
            hint: "value",
            detail: format!("{} vs {}", a.numbers.join(","), b.numbers.join(",")),
        });
    }
    if !a.units.is_empty() && !b.units.is_empty() && a.units != b.units && a.numbers == b.numbers {
        return Some(NoteConflict {
            a: a.seq,
            b: b.seq,
            hint: "unit",
            detail: format!(
                "{} vs {}",
                a.units.iter().cloned().collect::<Vec<_>>().join(","),
                b.units.iter().cloned().collect::<Vec<_>>().join(",")
            ),
        });
    }
    let a_negated = a.negated_clauses.iter().any(|words| touches(words, &rare));
    let b_negated = b.negated_clauses.iter().any(|words| touches(words, &rare));
    if a_negated != b_negated {
        return Some(NoteConflict {
            a: a.seq,
            b: b.seq,
            hint: "negation",
            detail: "one note negates the claim about the subject, the other does not".into(),
        });
    }
    let a_strengths = modal_strengths(a, &rare);
    let b_strengths = modal_strengths(b, &rare);
    if !a_strengths.is_empty() && !b_strengths.is_empty() && a_strengths != b_strengths {
        return Some(NoteConflict {
            a: a.seq,
            b: b.seq,
            hint: "modality",
            detail: format!(
                "{} vs {}",
                a_strengths.iter().copied().collect::<Vec<_>>().join(","),
                b_strengths.iter().copied().collect::<Vec<_>>().join(",")
            ),
        });
    }
    if let Some((left, right)) = antonym(a, b) {
        return Some(NoteConflict {
            a: a.seq,
            b: b.seq,
            hint: "antonym",
            detail: format!("{left} vs {right}"),
        });
    }
    None
}

/// Compare up to [`MAX_NOTES`] notes and return candidate conflicts.
///
/// `lineage` maps a note seq to the note it supersedes. Pairs in the same
/// chain are revisions, not conflicts, and are skipped. The result is capped
/// at `limit`; `truncated` says whether more existed.
pub fn detect_note_conflicts(
    notes: &[(u64, &str)],
    lineage: &HashMap<u64, u64>,
    limit: usize,
) -> NoteConflictReport {
    let scanned = notes.len().min(MAX_NOTES);
    let signatures: Vec<Signature> = notes
        .iter()
        .take(scanned)
        .map(|(seq, body)| signature(*seq, body))
        .collect();
    let mut df: HashMap<String, usize> = HashMap::new();
    for signature in &signatures {
        for word in &signature.words {
            *df.entry(word.clone()).or_insert(0) += 1;
        }
    }
    let mut pairs = Vec::new();
    let mut truncated = scanned < notes.len();
    'outer: for i in 0..signatures.len() {
        for j in (i + 1)..signatures.len() {
            let a = &signatures[i];
            let b = &signatures[j];
            if same_chain(a.seq, b.seq, lineage) || same_chain(b.seq, a.seq, lineage) {
                continue;
            }
            if let Some(pair) = conflicts_between(a, b, &df) {
                pairs.push(pair);
                // One past the cap: that is what proves `truncated`, without
                // claiming a total the scan did not compute.
                if pairs.len() > limit {
                    pairs.truncate(limit);
                    truncated = true;
                    break 'outer;
                }
            }
        }
    }
    NoteConflictReport {
        scanned,
        truncated,
        pairs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(notes: &[(u64, &str)]) -> Vec<NoteConflict> {
        detect_note_conflicts(notes, &HashMap::new(), 100).pairs
    }

    #[test]
    fn a_differing_value_is_a_conflict() {
        let found = pairs(&[
            (1, "the retry budget is 3 attempts per request"),
            (2, "the retry budget is 5 attempts per request"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "value");
        assert!(found[0].detail.contains('3') && found[0].detail.contains('5'));
    }

    #[test]
    fn a_differing_unit_with_the_same_number_is_a_unit_conflict() {
        let found = pairs(&[
            (1, "the cache expires after 30 days of idle use"),
            (2, "the cache expires after 30 hours of idle use"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "unit");
        assert!(found[0].detail.contains("day") && found[0].detail.contains("hour"));
    }

    #[test]
    fn a_negation_asymmetry_is_a_conflict() {
        let found = pairs(&[
            (1, "the deploy may proceed without a second approval"),
            (2, "the deploy may not proceed without a second approval"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "negation");
    }

    #[test]
    fn a_differing_modality_is_a_conflict() {
        let found = pairs(&[
            (1, "the migration must run before the release is tagged"),
            (2, "the migration may run before the release is tagged"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "modality");
    }

    #[test]
    fn an_antonym_is_a_conflict() {
        let found = pairs(&[
            (1, "the export feature is enabled for every workspace"),
            (2, "the export feature is disabled for every workspace"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "antonym");
    }

    #[test]
    fn a_short_correction_beside_a_long_original_is_a_value_conflict() {
        let found = pairs(&[
            (
                1,
                "hazel estuary sweep worker uses a drain deadline of 3 seconds — recorded only after three separate sightings",
            ),
            (2, "hazel estuary sweep worker is configured with 21 seconds"),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "value");
    }

    #[test]
    fn a_short_negated_correction_beside_a_long_original_is_a_conflict() {
        let found = pairs(&[
            (
                1,
                "onyx cliff replay buffer mislabels its vials when a poison message recirculates and it survived review",
            ),
            (
                2,
                "It is not the case that the onyx cliff replay buffer mislabels its vials",
            ),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].hint, "negation");
    }

    #[test]
    fn a_look_alike_with_no_signal_is_not_raised() {
        let found = pairs(&[
            (1, "the retry budget is 3 attempts per request"),
            (2, "the payment budget is 3 attempts per request"),
        ]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_revision_chain_is_not_a_conflict() {
        let notes = [
            (1, "the retry budget is 3 attempts per request"),
            (2, "the retry budget is 5 attempts per request"),
        ];
        let mut lineage = HashMap::new();
        lineage.insert(2, 1);
        let report = detect_note_conflicts(&notes, &lineage, 100);
        assert!(report.pairs.is_empty(), "{report:?}");
    }

    #[test]
    fn the_limit_is_reported_as_a_truncation() {
        let notes: Vec<(u64, &str)> = vec![
            (1, "the retry budget is 3 attempts per request"),
            (2, "the retry budget is 5 attempts per request"),
            (3, "the retry budget is 7 attempts per request"),
        ];
        let report = detect_note_conflicts(&notes, &HashMap::new(), 1);
        assert_eq!(report.pairs.len(), 1, "{report:?}");
        assert!(report.truncated, "{report:?}");
    }
}
