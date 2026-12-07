//! Magic textbox: one deterministic input surface for search, navigation,
//! commands, agent invocation and filters.
//!
//! Grammar (deterministic, total, no model required):
//!   `text`              → Focus (search + focus best hit),
//!                         unless it is a routed phrase (below)
//!   `phrase target`     → Verb, when the phrase unambiguously
//!                         names a route the dispatcher already
//!                         executes: `callers of X` and
//!                         `what breaks if I change X` → deps,
//!                         `context for X` → context,
//!                         `tests for X` and `relevant tests
//!                         [for] X` → tests, `history of X` →
//!                         history. A phrase with no target is
//!                         not a route; it stays a search.
//!   `:verb [target]`    → Verb (read-only commands; mutating verbs require
//!                         explicit confirmation at the call site)
//!   `/agent [id] task…` → Agent (bounded handoff preview, then delegate)
//!   `/text`             → Filter (relations/edge filter). Whitespace-separated
//!                         tokens, AND-ed: a relation verb (`CALLS`),
//!                         `lang:<ext>` and `crate:<name>`, the last two
//!                         matching when either endpoint qualifies.
//!   `$cmd`              → Shell — NOT executed by the parser; the caller
//!                         decides whether shell is enabled at all.
//!
//! Parsing never panics and never trims meaning: an empty input is `Empty`,
//! not an error. Distinguishing nav/read/mutation is the caller's job; the
//! parser just labels intent.

/// Parsed intent of one textbox line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Empty input (palette state).
    Empty,
    /// Bare text: search the world, focus the best hit.
    Focus(String),
    /// `:verb [target]` — deterministic command.
    Verb {
        verb: String,
        target: Option<String>,
    },
    /// `/agent [id] task…` — agent invocation.
    Agent { id: String, task: String },
    /// `/text` — filter (relations, lists).
    Filter(String),
    /// `$cmd` — shell escape. The parser only labels it; execution policy
    /// (disabled by default) lives at the call site.
    Shell(String),
}

/// Known verbs with a real supported path, split by risk. Data, not scattered
/// strings — the palette and the confirmation policy both read these.
///
/// `open`/`show` are gone: the dispatcher never handled them, so suggesting
/// them was a lie. Unsupported mutating verbs live in
/// [`UNSUPPORTED_VERBS`]: typed by hand they must refuse explicitly, and they
/// are never suggested.
pub const READ_VERBS: &[&str] = &[
    "language",
    "deps",
    "history",
    "context",
    "tests",
    "zoom",
    "module",
    "cog",
    "verify",
    "sort",
    "categories",
    "ask",
    "world",
    "hardware",
    "listen",
    "where",
    "causes",
    "when",
    "relations",
    "graph",
    "ops",
];
/// Mutating verbs that execute a supported bounded path in the HUD
/// (`:edit` opens the focused file in the editor module).
pub const MUTATING_VERBS: &[&str] = &["edit", "assert"];
/// Look mutating, have no executor in the HUD. Never suggested; the
/// dispatcher refuses them by name so a second Enter cannot pretend.
pub const UNSUPPORTED_VERBS: &[&str] = &["run", "write", "delete", "execute"];

/// Interview verbs. The first five are the palette actions the spec names; the
/// rest are the traversal/inspection verbs the corpus needs.
pub const INTERVIEW_VERBS: &[&str] = &[
    "q",
    "arch",
    "quiz",
    "prim",
    "related",
    "explain",
    "cheat",
    "interview",
];

/// Palette entries: human name → verb template. Data, so the palette and the
/// docs cannot drift apart, and so a test can assert every entry has a live
/// verb behind it.
pub const PALETTE: &[(&str, &str)] = &[
    ("Interview: Search Primitive", ":prim "),
    ("Interview: Explain Selection", ":explain"),
    ("Interview: Build Architecture", ":arch "),
    ("Interview: Quiz Me", ":quiz "),
    ("Interview: Related Concepts", ":related"),
    ("Interview: Cheat Sheet", ":cheat "),
    ("Interview: Corpus Status", ":interview"),
    ("Graph: Focus Neighbours", ":graph neighbors"),
    ("Graph: Entity Kinds", ":graph kinds"),
    ("Graph: Hubs", ":graph hubs"),
    ("Graph: Cross-Crate Edges", ":graph crates"),
    ("Graph: Timeline", ":graph timeline"),
    ("Graph: Isolated Entities", ":graph isolated"),
    ("Graph: Path Between IDs", ":graph path "),
    ("Graph: Jump To Exact ID", ":graph jump "),
    ("Graph: Braille Minimap On", ":graph minimap on"),
    ("Graph: Braille Minimap Off", ":graph minimap off"),
    ("Ops: Braille Constellation On", ":ops map on"),
    ("Ops: Braille Constellation Off", ":ops map off"),
    ("Ops: All Operations Index", ":ops index"),
    ("Graph: Live Edges", ":graph reset"),
];

/// Registered harness adapters (mirrors `physis_registry::adapter_ids`;
/// kept as a const here so the parser stays dependency-free).
pub const KNOWN_AGENTS: &[&str] = &["opencode", "hermes", "jev-review", "pansa-hermes"];

pub fn is_mutating(verb: &str) -> bool {
    MUTATING_VERBS.contains(&verb)
}

/// Split `/agent …` / legacy `@…` rest into (id, task): a leading known
/// adapter id names the harness, otherwise the whole rest is the task.
fn split_agent(rest: &str) -> (String, String) {
    match rest.split_once(char::is_whitespace) {
        Some((maybe_id, task)) if KNOWN_AGENTS.contains(&maybe_id) => {
            (maybe_id.to_string(), task.trim().to_string())
        }
        _ => (String::new(), rest.to_string()),
    }
}

/// Natural-language phrases that route to a verb the dispatcher
/// already executes. Words are matched case-insensitively; the
/// target keeps the case the user typed.
///
/// `None` — including every phrase with no target — leaves the
/// text a plain search, so a bare identifier still focuses and
/// no target is ever guessed. Every verb returned here has a
/// live executor in `event.rs` (`deps`, `context`, `tests`,
/// `history` are all in [`READ_VERBS`]); the `open`/`show` lie
/// is the precedent for routing nothing that has no executor.
fn route_phrase(text: &str) -> Option<(&'static str, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let lowered: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let lower: Vec<&str> = lowered.iter().map(|s| s.as_str()).collect();
    let (verb, target): (&'static str, &[&str]) = match lower.as_slice() {
        ["callers", "of", target @ ..] => ("deps", target),
        ["what", "breaks", "if", "i", "change", target @ ..] => ("deps", target),
        ["context", "for", target @ ..] => ("context", target),
        ["tests", "for", target @ ..] => ("tests", target),
        ["history", "of", target @ ..] => ("history", target),
        // `relevant tests for X` and `relevant tests X` are
        // the same ask; the preposition is optional in this
        // one phrase.
        ["relevant", "tests", "for", target @ ..] => ("tests", target),
        ["relevant", "tests", target @ ..] => ("tests", target),
        _ => return None,
    };
    // A phrase with no target (`callers of`, `relevant tests`)
    // is not a route: it stays a search.
    if target.is_empty() {
        return None;
    }
    // Recover the typed-case target: `lower` has one entry per
    // word, so the target starts at the same offset in `words`.
    let start = words.len() - target.len();
    Some((verb, words[start..].join(" ")))
}

/// Parse one line. Total: never panics, never returns an error.
pub fn parse(input: &str) -> Command {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Command::Empty;
    }
    let (first, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((f, r)) => (f, r.trim()),
        None => (trimmed, ""),
    };
    match first {
        ":" => Command::Verb {
            verb: rest.to_string(),
            target: None,
        }, // ":" alone
        "$" => Command::Shell(rest.to_string()),
        "/" => Command::Filter(rest.to_string()),
        _ if first.starts_with(':') => {
            let verb = &first[1..];
            Command::Verb {
                verb: verb.to_string(),
                target: if rest.is_empty() {
                    None
                } else {
                    Some(rest.to_string())
                },
            }
        }
        _ if first.starts_with('/') => {
            let body = trimmed[1..].trim();
            // `/agent …` is the agent form; everything else stays a filter.
            if body == "agent" {
                Command::Agent {
                    id: String::new(),
                    task: String::new(),
                }
            } else if let Some(tail) = body
                .strip_prefix("agent")
                .and_then(|t| t.strip_prefix(char::is_whitespace))
            {
                let (id, task) = split_agent(tail.trim());
                Command::Agent { id, task }
            } else {
                Command::Filter(body.to_string())
            }
        }
        _ if first.starts_with('$') => Command::Shell(trimmed[1..].trim().to_string()),
        // Bare text: an unambiguous routed phrase becomes the verb
        // that already executes it (`callers of X` → `:deps X`).
        // Everything else — including legacy `@…`, verb words like
        // `open x.rs`, and every phrase without a target — stays
        // search text; input is never lost.
        _ => match route_phrase(trimmed) {
            Some((verb, target)) => Command::Verb {
                verb: verb.to_string(),
                target: Some(target),
            },
            None => match physis_interface::route_natural(trimmed) {
                Some((verb, target)) => Command::Verb {
                    verb: verb.to_string(),
                    target: if target.is_empty() {
                        None
                    } else {
                        Some(target)
                    },
                },
                None => Command::Focus(trimmed.to_string()),
            },
        },
    }
}

/// Suggestion list for the palette: verb completions for the current prefix.
/// Deterministic; derived from the verb tables above plus `/agent`.
pub fn suggestions(prefix: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if let Some(p) = prefix.strip_prefix(':') {
        for v in READ_VERBS
            .iter()
            .chain(MUTATING_VERBS.iter())
            .chain(INTERVIEW_VERBS.iter())
        {
            if v.starts_with(p) {
                push(format!(":{v}"));
            }
        }
        for (_, template) in PALETTE {
            let verb = template
                .trim_start_matches(':')
                .split_whitespace()
                .next()
                .unwrap_or("");
            if !verb.is_empty() && verb.starts_with(p) {
                push(format!(":{}", template.trim_start_matches(':').trim_end()));
            }
        }
    } else if let Some(p) = prefix.strip_prefix('/') {
        if "agent".starts_with(p) {
            out.push("/agent ".to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_table() {
        assert_eq!(parse(""), Command::Empty);
        assert_eq!(parse("   "), Command::Empty);
        assert_eq!(
            parse("ContextPacket"),
            Command::Focus("ContextPacket".into())
        );
        assert_eq!(
            parse(":deps physis-query"),
            Command::Verb {
                verb: "deps".into(),
                target: Some("physis-query".into())
            }
        );
        assert_eq!(
            parse(":show"),
            Command::Verb {
                verb: "show".into(),
                target: None
            }
        );
        assert_eq!(
            parse("/agent opencode improve the budget"),
            Command::Agent {
                id: "opencode".into(),
                task: "improve the budget".into()
            }
        );
        assert_eq!(
            parse("/agent review the diff"),
            Command::Agent {
                id: String::new(),
                task: "review the diff".into()
            }
        );
        assert_eq!(
            parse("/agent"),
            Command::Agent {
                id: String::new(),
                task: String::new()
            }
        );
        // Legacy @-form is gone: @-input is plain search text, never lost.
        assert_eq!(parse("@opencode hi"), Command::Focus("@opencode hi".into()));
        assert_eq!(parse("@ task"), Command::Focus("@ task".into()));
        assert_eq!(parse("/DEPENDS_ON"), Command::Filter("DEPENDS_ON".into()));
        assert_eq!(parse("$ls -la"), Command::Shell("ls -la".into()));
        // `:module <id>` navigates to the tab that hosts the named module.
        assert_eq!(
            parse(":module physis-search"),
            Command::Verb {
                verb: "module".into(),
                target: Some("physis-search".into())
            }
        );
        assert_eq!(
            parse(":module"),
            Command::Verb {
                verb: "module".into(),
                target: None
            }
        );
    }

    #[test]
    fn callers_of_phrase_routes_to_deps() {
        assert_eq!(
            parse("callers of physis-query"),
            Command::Verb {
                verb: "deps".into(),
                target: Some("physis-query".into())
            }
        );
        // Words match case-insensitively; the target keeps its case.
        assert_eq!(
            parse("Callers of MyStruct"),
            Command::Verb {
                verb: "deps".into(),
                target: Some("MyStruct".into())
            }
        );
    }

    #[test]
    fn what_breaks_if_i_change_phrase_routes_to_deps() {
        assert_eq!(
            parse("What breaks if I change physis-query"),
            Command::Verb {
                verb: "deps".into(),
                target: Some("physis-query".into())
            }
        );
    }

    #[test]
    fn context_for_phrase_routes_to_context() {
        assert_eq!(
            parse("context for file:src/main.rs"),
            Command::Verb {
                verb: "context".into(),
                target: Some("file:src/main.rs".into())
            }
        );
    }

    #[test]
    fn tests_for_phrase_routes_to_tests() {
        assert_eq!(
            parse("tests for symbol:config.rs::save"),
            Command::Verb {
                verb: "tests".into(),
                target: Some("symbol:config.rs::save".into())
            }
        );
    }

    #[test]
    fn relevant_tests_phrase_routes_to_tests() {
        assert_eq!(
            parse("relevant tests for physis-search"),
            Command::Verb {
                verb: "tests".into(),
                target: Some("physis-search".into())
            }
        );
        // The preposition is optional in this one phrase.
        assert_eq!(
            parse("relevant tests physis-search"),
            Command::Verb {
                verb: "tests".into(),
                target: Some("physis-search".into())
            }
        );
    }

    #[test]
    fn history_of_phrase_routes_to_history() {
        assert_eq!(
            parse("history of crates/physis-hud/src/textbox.rs"),
            Command::Verb {
                verb: "history".into(),
                target: Some("crates/physis-hud/src/textbox.rs".into())
            }
        );
    }

    /// A phrase with no target is not a route: no target may be
    /// guessed, so the text stays a plain search (current behaviour).
    #[test]
    fn phrase_without_a_target_stays_a_search() {
        for bare in [
            "callers of",
            "what breaks if I change",
            "context for",
            "tests for",
            "relevant tests",
            "relevant tests for",
            "history of",
        ] {
            assert_eq!(parse(bare), Command::Focus(bare.into()), "{bare:?}");
        }
    }

    /// The regression this routing could otherwise introduce: a bare
    /// identifier is a focus, never a phrase route.
    #[test]
    fn bare_identifiers_still_focus() {
        assert_eq!(parse("foo"), Command::Focus("foo".into()));
        assert_eq!(
            parse("symbol:config.rs::save"),
            Command::Focus("symbol:config.rs::save".into())
        );
        assert_eq!(
            parse("file:src/main.rs"),
            Command::Focus("file:src/main.rs".into())
        );
    }

    #[test]
    fn parser_never_panics_on_hostile_input() {
        for hostile in [
            ":", "@", "$", "/", "::::", "@@@@", "  :  ", "\t", "\n", ":  ", "@  ",
        ] {
            let _ = parse(hostile); // must not panic; result shape asserted below
        }
        assert_eq!(
            parse("::::"),
            Command::Verb {
                verb: ":::".into(),
                target: None
            }
        );
        assert_eq!(
            parse("  :  "),
            Command::Verb {
                verb: "".into(),
                target: None
            }
        );
    }

    #[test]
    fn mutation_classification() {
        assert!(is_mutating("edit"), "edit has a real editor path");
        // Unsupported verbs are not "mutating with a confirmation path" —
        // they have no path at all and must not be advertised as one.
        for v in UNSUPPORTED_VERBS {
            assert!(
                !is_mutating(v),
                "{v} is unsupported, not mutating-with-path"
            );
        }
        assert!(!is_mutating("show"));
        assert!(!is_mutating("deps"));
    }

    #[test]
    fn unsupported_verbs_are_never_suggested() {
        for prefix in [":r", ":w", ":d", ":e", ":ru", ":wr", ":de", ":ex"] {
            for s in suggestions(prefix) {
                assert!(
                    !UNSUPPORTED_VERBS.iter().any(|v| s == format!(":{v}")),
                    "suggestion `{s}` for prefix `{prefix}` advertises an unsupported verb"
                );
            }
        }
        // The one supported mutating verb still completes.
        assert!(suggestions(":e").contains(&":edit".to_string()));
        assert!(!suggestions(":ed").iter().any(|s| s == ":execute"));
    }

    #[test]
    fn unhandled_read_verbs_are_not_suggested() {
        // `open`/`show` used to sit in READ_VERBS while dispatch fell through
        // to `unknown verb`. Removal from suggestions is the honest fix.
        assert!(!suggestions(":o").iter().any(|s| s == ":open"));
        assert!(!suggestions(":s").iter().any(|s| s == ":show"));
    }

    #[test]
    fn suggestions_are_deterministic_and_prefix_filtered() {
        let a = suggestions(":d");
        let b = suggestions(":d");
        assert_eq!(a, b);
        assert!(a.contains(&":deps".to_string()));
        assert!(suggestions(":m").contains(&":module".to_string()));
        // Interview verbs complete in the palette like any other read verb.
        assert!(suggestions(":q").contains(&":q".to_string()));
        assert!(suggestions(":ar").contains(&":arch".to_string()));
        assert!(!suggestions(":zzz")
            .iter()
            .any(|s| s == &":deps".to_string()));
        assert!(suggestions("/a").contains(&"/agent ".to_string()));
        assert!(suggestions("/z").is_empty());
        assert!(suggestions("plain").is_empty());
    }
    #[test]
    fn every_palette_entry_names_a_live_verb() {
        for (label, template) in PALETTE {
            let body = template.trim().trim_start_matches(':');
            let (verb, target) = match body.split_once(char::is_whitespace) {
                Some((v, t)) if !t.trim().is_empty() => (v, Some(t.trim().to_string())),
                _ => (body, None),
            };
            assert!(
                INTERVIEW_VERBS.contains(&verb) || READ_VERBS.contains(&verb),
                "palette entry `{label}` points at `{verb}`, which has no live verb"
            );
            // And the palette action must be reachable through the parser,
            // with its argument intact (`:graph kinds` must not lose `kinds`).
            assert_eq!(
                parse(template.trim()),
                Command::Verb {
                    verb: verb.to_string(),
                    target
                },
                "{label}"
            );
        }
        for v in INTERVIEW_VERBS {
            assert!(
                PALETTE
                    .iter()
                    .any(|(_, t)| t.trim_start_matches(':').starts_with(*v)),
                "verb `{v}` is not in the palette"
            );
        }
    }
}
