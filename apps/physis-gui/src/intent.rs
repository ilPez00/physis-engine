//! Typed intentions for the magic textbox.
//!
//! The parser is deterministic and total: a line either becomes a typed
//! [`Intent`] or an explicit [`Parsed::Unsupported`]. It never invents a target
//! and never pretends a capability exists. Pronouns (`this`, `these`, `it`,
//! `selection`) are kept as target tokens; the caller resolves them against the
//! live selection, so the parser stays a pure function of the text.

/// One supported operation, derived from a line plus the ambient selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// What does this object depend on / what are its callers?
    DependsOn { targets: Vec<String> },
    /// What breaks if this changes: callers, tests, transitive dependents.
    WhatBreaks { targets: Vec<String> },
    /// Shortest observed dependency path between two objects.
    ShortestPath {
        from: Option<String>,
        to: Option<String>,
    },
    /// Why does a relation exist? (the edge and its provenance)
    WhyRelation {
        a: Option<String>,
        b: Option<String>,
    },
    /// Compile a bounded context packet for the selection.
    CompileContext { targets: Vec<String> },
    /// What moved in this world: revision, recent observations, delta.
    WhatChanged { target: Option<String> },
    /// Look for an observed contradiction. Never invents a counterexample.
    Counterexample { targets: Vec<String> },
    /// Show the evidence and verification legs for an object.
    Evidence { targets: Vec<String> },
    /// Compare two objects across the world's observed properties.
    Compare {
        a: Option<String>,
        b: Option<String>,
    },
    /// Stage a bounded repair in the action panel; never writes by itself.
    StageRepair { targets: Vec<String> },
    /// Read one object through the structure lens.
    Explain { targets: Vec<String> },
}

impl Intent {
    pub fn label(&self) -> &'static str {
        match self {
            Intent::DependsOn { .. } => "depends-on",
            Intent::WhatBreaks { .. } => "what-breaks",
            Intent::ShortestPath { .. } => "shortest-path",
            Intent::WhyRelation { .. } => "why-relation",
            Intent::CompileContext { .. } => "compile-context",
            Intent::WhatChanged { .. } => "what-changed",
            Intent::Counterexample { .. } => "counterexample",
            Intent::Evidence { .. } => "evidence",
            Intent::Compare { .. } => "compare",
            Intent::StageRepair { .. } => "stage-repair",
            Intent::Explain { .. } => "explain",
        }
    }
}

/// Parse outcome. `Unsupported` is a first-class answer, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Intent(Intent),
    Unsupported {
        line: String,
        reason: String,
        nearest: Option<&'static str>,
    },
}

/// Tokens that carry no target: articles, prepositions, decoration.
const NOISE: &[&str] = &[
    "of",
    "for",
    "on",
    "to",
    "from",
    "and",
    "with",
    "vs",
    "the",
    "a",
    "an",
    "across",
    "documents",
    "concepts",
    "please",
    "show",
    "me",
    "would",
    "does",
    "do",
    "in",
    "supporting",
];

fn clean(token: &str) -> String {
    token
        .trim_matches(|c: char| {
            matches!(
                c,
                '`' | '"' | '\'' | ',' | ';' | '?' | '!' | '.' | '(' | ')' | '[' | ']' | '{' | '}'
            )
        })
        .to_string()
}

fn split_words(line: &str) -> (Vec<&str>, Vec<String>) {
    let raw: Vec<&str> = line.split_whitespace().collect();
    let lower: Vec<String> = raw.iter().map(|w| clean(w).to_ascii_lowercase()).collect();
    (raw, lower)
}

fn targets(raw: &[&str], from: usize) -> Vec<String> {
    raw.get(from..)
        .unwrap_or(&[])
        .iter()
        .map(|w| clean(w))
        .filter(|w| !w.is_empty() && !NOISE.contains(&w.to_ascii_lowercase().as_str()))
        .collect()
}

/// Builds an intent from cleaned target tokens.
type Build = fn(Vec<String>) -> Intent;
/// A matched prefix length plus the intent builder.
type PrefixMatch = (usize, Build);

/// First matching prefix length and the built intent.
fn match_prefix(lower: &[String]) -> Option<PrefixMatch> {
    let starts = |pat: &[&str]| {
        lower.len() >= pat.len() && pat.iter().zip(lower.iter()).all(|(p, w)| p == w)
    };
    if starts(&["show", "what", "depends", "on"]) {
        return Some((4, |t| Intent::DependsOn { targets: t }));
    }
    if starts(&["what", "depends", "on"]) {
        return Some((3, |t| Intent::DependsOn { targets: t }));
    }
    if starts(&["dependents", "of"]) {
        return Some((2, |t| Intent::DependsOn { targets: t }));
    }
    if starts(&["depends", "on"]) {
        return Some((2, |t| Intent::DependsOn { targets: t }));
    }
    if starts(&["what", "would", "break", "if", "i", "change"]) {
        return Some((6, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["what", "breaks", "if", "i", "change"]) {
        return Some((5, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["what", "happens", "if", "i", "change"]) {
        return Some((5, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["show", "what", "would", "break"]) {
        return Some((4, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["what", "uses"]) {
        return Some((2, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["impact", "of"]) {
        return Some((2, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["what", "breaks"]) {
        return Some((2, |t| Intent::WhatBreaks { targets: t }));
    }
    if starts(&["show", "the", "shortest", "dependency", "path"]) {
        return Some((5, |t| Intent::ShortestPath {
            from: t.first().cloned(),
            to: t.last().cloned(),
        }));
    }
    if starts(&["show", "the", "shortest", "path"]) {
        return Some((4, |t| Intent::ShortestPath {
            from: t.first().cloned(),
            to: t.last().cloned(),
        }));
    }
    if starts(&["shortest", "dependency", "path"]) {
        return Some((3, |t| Intent::ShortestPath {
            from: t.first().cloned(),
            to: t.last().cloned(),
        }));
    }
    if starts(&["shortest", "path"]) {
        return Some((2, |t| Intent::ShortestPath {
            from: t.first().cloned(),
            to: t.last().cloned(),
        }));
    }
    if starts(&["path", "from"]) {
        return Some((2, |t| Intent::ShortestPath {
            from: t.first().cloned(),
            to: t.last().cloned(),
        }));
    }
    if starts(&["explain", "why"]) {
        return Some((2, |t| Intent::WhyRelation {
            a: t.first().cloned(),
            b: t.last().cloned(),
        }));
    }
    if starts(&["why", "does"]) || starts(&["why", "is"]) {
        return Some((2, |t| Intent::WhyRelation {
            a: t.first().cloned(),
            b: t.last().cloned(),
        }));
    }
    if starts(&["compile", "context", "for"]) {
        return Some((3, |t| Intent::CompileContext { targets: t }));
    }
    if starts(&["compile", "context"]) {
        return Some((2, |t| Intent::CompileContext { targets: t }));
    }
    if starts(&["what", "changed"]) {
        return Some((2, |t| Intent::WhatChanged {
            target: t.first().cloned(),
        }));
    }
    if starts(&["what", "has", "changed"]) {
        return Some((3, |t| Intent::WhatChanged {
            target: t.first().cloned(),
        }));
    }
    if starts(&["find", "a", "counterexample"]) {
        return Some((3, |t| Intent::Counterexample { targets: t }));
    }
    if starts(&["counterexample", "for"]) {
        return Some((2, |t| Intent::Counterexample { targets: t }));
    }
    if starts(&["counterexample"]) {
        return Some((1, |t| Intent::Counterexample { targets: t }));
    }
    if starts(&["show", "the", "evidence"]) {
        return Some((3, |t| Intent::Evidence { targets: t }));
    }
    if starts(&["evidence", "for"]) {
        return Some((2, |t| Intent::Evidence { targets: t }));
    }
    if starts(&["evidence", "supporting"]) {
        return Some((2, |t| Intent::Evidence { targets: t }));
    }
    if starts(&["compare"]) {
        return Some((1, |t| Intent::Compare {
            a: t.first().cloned(),
            b: t.last().cloned(),
        }));
    }
    if starts(&["stage", "a", "repair"]) {
        return Some((3, |t| Intent::StageRepair { targets: t }));
    }
    if starts(&["stage", "repair"]) {
        return Some((2, |t| Intent::StageRepair { targets: t }));
    }
    if starts(&["repair", "for"]) {
        return Some((2, |t| Intent::StageRepair { targets: t }));
    }
    if starts(&["explain"]) {
        return Some((1, |t| Intent::Explain { targets: t }));
    }
    None
}

/// Parse one line. `Unsupported` is returned for a recognised family with no
/// usable target, and for lines that are plainly not an intent.
pub fn parse(line: &str) -> Parsed {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Parsed::Unsupported {
            line: String::new(),
            reason: "empty line".into(),
            nearest: None,
        };
    }
    let (raw, lower) = split_words(trimmed);
    let Some((used, build)) = match_prefix(&lower) else {
        return Parsed::Unsupported {
            line: trimmed.to_string(),
            reason: "not a recognised intent; use one of the documented phrases".into(),
            nearest: None,
        };
    };
    let mut rest = targets(&raw, used);
    // `path from A to B` / `shortest path from A to B`: drop the `from`.
    if matches!(lower.first().map(String::as_str), Some("path")) {
        rest.retain(|t| !t.eq_ignore_ascii_case("from"));
    }
    // A pair intent with one target is incomplete, not a one-sided guess.
    let intent = build(rest.clone());
    match &intent {
        Intent::ShortestPath { from, to } if from.is_none() || to.is_none() => {
            Parsed::Unsupported {
                line: trimmed.to_string(),
                reason: "name two objects: `shortest path from <a> to <b>`".into(),
                nearest: Some("depends-on"),
            }
        }
        Intent::ShortestPath {
            from: Some(_),
            to: Some(_),
        } if rest.len() < 2 || from_equals_to(&rest) => Parsed::Unsupported {
            line: trimmed.to_string(),
            reason: "name two objects: `shortest path from <a> to <b>`".into(),
            nearest: Some("depends-on"),
        },
        Intent::WhyRelation { a, b } if a.is_none() || b.is_none() => Parsed::Unsupported {
            line: trimmed.to_string(),
            reason: "name a relation: `explain why <a> calls <b>`".into(),
            nearest: Some("depends-on"),
        },
        Intent::WhyRelation {
            a: Some(_),
            b: Some(_),
        } if rest.len() < 2 => Parsed::Unsupported {
            line: trimmed.to_string(),
            reason: "name a relation: `explain why <a> calls <b>`".into(),
            nearest: Some("depends-on"),
        },
        _ => Parsed::Intent(intent),
    }
}

fn from_equals_to(rest: &[String]) -> bool {
    rest.len() >= 2 && rest.first() == rest.last()
}

/// True when the line looks like an intent even if it is malformed. The
/// command box uses this to answer with a limitation instead of falling
/// through to a search that would look like an answer.
pub fn looks_like_intent(line: &str) -> bool {
    let (_, lower) = split_words(line);
    let starts = |pat: &[&str]| {
        lower.len() >= pat.len() && pat.iter().zip(lower.iter()).all(|(p, w)| p == w)
    };
    [
        &["show", "what", "depends", "on"][..],
        &["what", "depends", "on"],
        &["dependents", "of"],
        &["depends", "on"],
        &["what", "would", "break"],
        &["what", "breaks"],
        &["what", "happens", "if"],
        &["what", "uses"],
        &["impact", "of"],
        &["show", "the", "shortest"],
        &["shortest", "path"],
        &["shortest", "dependency", "path"],
        &["path", "from"],
        &["explain", "why"],
        &["why", "does"],
        &["why", "is"],
        &["compile", "context"],
        &["what", "changed"],
        &["what", "has", "changed"],
        &["find", "a", "counterexample"],
        &["counterexample"],
        &["show", "the", "evidence"],
        &["evidence", "for"],
        &["evidence", "supporting"],
        &["compare"],
        &["stage", "a", "repair"],
        &["stage", "repair"],
        &["repair", "for"],
        &["explain"],
    ]
    .iter()
    .any(|p| starts(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intent(line: &str) -> Intent {
        match parse(line) {
            Parsed::Intent(i) => i,
            Parsed::Unsupported { reason, .. } => panic!("{line:?} was unsupported: {reason}"),
        }
    }

    #[test]
    fn selection_pronouns_are_kept_for_the_caller_to_resolve() {
        assert_eq!(
            intent("show what depends on this"),
            Intent::DependsOn {
                targets: vec!["this".into()]
            }
        );
        assert_eq!(
            intent("compile context for these"),
            Intent::CompileContext {
                targets: vec!["these".into()]
            }
        );
    }

    #[test]
    fn breakage_phrases_are_one_intent() {
        for line in [
            "what would break if I change symbol:a",
            "what breaks if I change symbol:a",
            "what happens if I change symbol:a",
            "impact of symbol:a",
        ] {
            assert_eq!(
                intent(line),
                Intent::WhatBreaks {
                    targets: vec!["symbol:a".into()]
                },
                "{line}"
            );
        }
    }

    #[test]
    fn path_phrases_keep_both_endpoints() {
        assert_eq!(
            intent("show the shortest dependency path from symbol:a to symbol:b"),
            Intent::ShortestPath {
                from: Some("symbol:a".into()),
                to: Some("symbol:b".into())
            }
        );
        assert_eq!(
            intent("shortest path symbol:a symbol:b"),
            Intent::ShortestPath {
                from: Some("symbol:a".into()),
                to: Some("symbol:b".into())
            }
        );
    }

    #[test]
    fn why_extracts_the_two_ends() {
        assert_eq!(
            intent("explain why symbol:a calls symbol:b"),
            Intent::WhyRelation {
                a: Some("symbol:a".into()),
                b: Some("symbol:b".into())
            }
        );
    }

    #[test]
    fn compare_strips_the_concept_filler() {
        assert_eq!(
            intent("compare these concepts across documents"),
            Intent::Compare {
                a: Some("these".into()),
                b: Some("these".into())
            }
        );
        assert_eq!(
            intent("compare claim:a and claim:b"),
            Intent::Compare {
                a: Some("claim:a".into()),
                b: Some("claim:b".into())
            }
        );
    }

    #[test]
    fn changed_counterexample_evidence_repair_explain() {
        assert_eq!(intent("what changed"), Intent::WhatChanged { target: None });
        assert_eq!(
            intent("find a counterexample for claim:x"),
            Intent::Counterexample {
                targets: vec!["claim:x".into()]
            }
        );
        assert_eq!(
            intent("show the evidence supporting claim:x"),
            Intent::Evidence {
                targets: vec!["claim:x".into()]
            }
        );
        assert_eq!(
            intent("stage a repair for symbol:x"),
            Intent::StageRepair {
                targets: vec!["symbol:x".into()]
            }
        );
        assert_eq!(
            intent("explain symbol:x"),
            Intent::Explain {
                targets: vec!["symbol:x".into()]
            }
        );
    }

    #[test]
    fn malformed_intents_say_so_instead_of_searching() {
        assert!(looks_like_intent("shortest path"));
        match parse("shortest path symbol:a") {
            Parsed::Unsupported { reason, .. } => assert!(reason.contains("name two objects")),
            other => panic!("expected unsupported, got {other:?}"),
        }
        match parse("explain why") {
            Parsed::Unsupported { reason, .. } => assert!(reason.contains("name a relation")),
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    #[test]
    fn plain_search_is_not_an_intent() {
        assert!(!looks_like_intent("find all functions named alpha"));
        assert!(matches!(
            parse("find all functions named alpha"),
            Parsed::Unsupported { .. }
        ));
    }
}
