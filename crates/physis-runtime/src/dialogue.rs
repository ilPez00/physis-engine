//! Dialogue shell: utterances in, cited answers out.
//!
//! This is the model-free chat surface. It adds three things the program
//! interpreter does not have, and nothing else:
//!
//! - **noun resolution**: a name in an utterance is bound to world ids; several
//!   candidates produce a clarification turn, never a silent pick;
//! - **paraphrase entry**: the common verb-late English forms (`what does X
//!   call`) are rewritten onto the program lines `interpret` already runs;
//! - **anaphora**: `it`/`that` resolve to the last entity the conversation
//!   named, and only inside the session.
//!
//! Nothing here writes canonical state. A statement is answered by checking
//! the graph, not by asserting it: a chat that turned prose into facts would be
//! the free-text write Law 21 forbids. Ingestion stays an explicit command.
//!
//! Two optional rewriters sit behind the deterministic parse, and both are
//! consulted **only** when it refuses:
//!
//! - [`Classifier`] (the linear hashed-ngram model in
//!   [`crate::linear_rewriter`]) emits an allowlisted intent; the noun comes
//!   from [`Runtime::index_target`], so it cannot invent a name.
//! - [`Rewriter`] (a chat provider) returns text that [`parse_rewrite`] must
//!   reduce to one allowlisted intent, and whose target must be an entity the
//!   world already holds.
//!
//! Either way the model may choose among readings, never author the answer:
//! the reply is still produced by [`Runtime::answer_command`] from evidence.

use physis_language::SourceLanguage;
use serde::Serialize;

use crate::Runtime;

/// Citations are bounded: an answer that needs more than this is a report,
/// not a chat reply.
const MAX_CITATIONS: usize = 8;
/// Candidates shown for an ambiguous noun. The count of omitted ones is stated.
const MAX_CANDIDATES: usize = 8;
/// Entities remembered for anaphora (`it`, `that`).
const MAX_CONTEXT: usize = 8;

/// Per-conversation state. Deliberately not persisted: a session is not a
/// world fact, and it must not survive the process that typed it.
#[derive(Debug, Default, Clone)]
pub struct ChatSession {
    /// A question waiting for the user to disambiguate a noun.
    pub pending: Option<Pending>,
    /// Entities named by recent turns, most recent last (anaphora only).
    pub last_entities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// `before + <chosen id> + after` is the command to resume.
    Choose {
        before: String,
        after: String,
        candidates: Vec<String>,
    },
}

/// One reply. `kind` is a closed vocabulary the CLI and JSON consumers share.
#[derive(Debug, Clone, Serialize)]
pub struct ChatTurn {
    /// `answer` | `clarify` | `refusal` | `exit` | `help` | `error`
    pub kind: String,
    pub text: String,
    pub citations: Vec<String>,
    pub candidates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Set when a model rewriter produced the reading (`ollama:…`). Absent for
    /// the deterministic path, so "was a model involved" is readable, not
    /// inferred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
}

impl ChatTurn {
    fn new(kind: &str, text: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            text: text.into(),
            citations: Vec::new(),
            candidates: Vec::new(),
            confidence: None,
            backend: None,
        }
    }
}

/// Where a rewritten command's target sits in the original utterance.
struct Hint {
    before: String,
    after: String,
    target: String,
}

/// The rewriter slot: utterance in, candidate reply out.
///
/// Implementations own the transport (an HTTP chat backend, a test stub). This
/// module owns the contract — [`parse_rewrite`] decides what a reply is allowed
/// to mean, and an unparsable reply is an abstention, never a guess.
pub trait Rewriter {
    /// Provider label for the trace, e.g. `ollama:gemma4:e2b`. Never empty.
    fn label(&self) -> &str;
    /// One bounded round-trip. `None` = unavailable (transport error, timeout).
    fn rewrite(&self, utterance: &str) -> Option<String>;
}

/// Intents the model may emit, and the program line each becomes. This is the
/// whole tool surface: the model selects a query the engine already executes.
/// Nothing here mutates world state, which is why no write intent exists.
pub const INTENTS: &[(&str, &str)] = &[
    ("callers", "callers "),
    ("callees", "callees "),
    ("depends", "depends "),
    ("state", "state "),
    ("tests", "tests "),
    ("why", "why "),
    ("search", "search "),
];

/// One model reading: the intent only.
///
/// The noun is **not** part of a [`Classifier`]'s output on purpose. A label
/// is checked against a closed set; a free-text target would be a hallucinated
/// id waiting to become a wrong citation, so the caller resolves the noun from
/// the world's own index.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub intent: String,
    pub confidence: f32,
}

/// A classifier rewriter: utterance in, allowlisted intent out, abstention
/// when it cannot place the sentence. Implemented by
/// [`crate::linear_rewriter::LinearRewriter`]; the trait exists so the policy
/// (abstain, never invent) is enforced once, here.
pub trait Classifier {
    fn label(&self) -> &str;
    fn classify(&self, utterance: &str) -> Option<Reading>;
}

fn prefix_for(intent: &str) -> String {
    INTENTS
        .iter()
        .find(|(name, _)| *name == intent)
        .map(|(_, prefix)| (*prefix).to_string())
        .unwrap_or_default()
}

/// One accepted model reading.
#[derive(Debug, Clone, PartialEq)]
pub struct Rewrite {
    pub intent: String,
    pub target: String,
    pub confidence: f32,
}

impl Rewrite {
    fn hint(&self) -> Hint {
        Hint {
            before: prefix_for(&self.intent),
            after: String::new(),
            target: self.target.clone(),
        }
    }
}

pub const REWRITER_SYSTEM: &str = "You translate a question about a code graph into one JSON object. \
You never answer the question. \
Emit exactly one line of JSON and nothing else: \
{\"intent\":\"callers|callees|depends|state|tests|why|search|refuse\",\"target\":\"<name from the question>\",\"confidence\":<0..100>}. \
Use `refuse` when the question is not about the graph. \
Copy the target verbatim from the question; never invent a name or an id.";

/// Prompt for one rewrite. Pure: the utterance and the entities the session
/// already named, nothing else — no repository text is sent.
pub fn rewriter_user(utterance: &str, context: &[String]) -> String {
    let mut s = String::from("QUESTION: ");
    s.push_str(utterance.trim());
    if !context.is_empty() {
        s.push_str("\nRECENT ENTITIES: ");
        s.push_str(&context.join(", "));
    }
    s.push_str("\nJSON:");
    s
}

/// Parse a model reply into a [`Rewrite`]. Strict, deterministic:
///
/// - the last non-empty line must be one JSON object (code fences tolerated);
/// - `intent` must be exactly one of [`INTENTS`] (`refuse` is a valid
///   abstention and yields `None`);
/// - `target` must be non-empty, single-line, ≤200 bytes;
/// - `confidence` is an optional integer 0..=100, kept at 0 when absent.
///
/// Anything else ⇒ `None`. A reply that is nearly right is exactly the reply
/// that would become a wrong answer, so there is no repair pass.
pub fn parse_rewrite(reply: &str) -> Option<Rewrite> {
    let line = reply.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let intent = object.get("intent")?.as_str()?.trim().to_ascii_lowercase();
    if intent == "refuse" || !INTENTS.iter().any(|(name, _)| *name == intent) {
        return None;
    }
    let target = object.get("target")?.as_str()?.trim();
    if target.is_empty() || target.len() > 200 || target.contains('\n') || target.contains('|') {
        return None;
    }
    let confidence = match object.get("confidence") {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(v) => {
            let n = v.as_u64()?;
            if n > 100 {
                return None;
            }
            n as f32 / 100.0
        }
    };
    Some(Rewrite {
        intent,
        target: target.to_string(),
        confidence,
    })
}

impl Runtime {
    /// Bind a name from an utterance to world ids.
    ///
    /// Exact id, then case-insensitive label, then `::name` suffix, then file
    /// path suffix. No fuzzy matching: a guess here becomes a wrong citation.
    /// Ambiguity is returned as the whole list.
    pub fn resolve_terms(&self, term: &str) -> Vec<String> {
        let term = term
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '?' | '!' | ',' | ';'));
        if term.is_empty() {
            return Vec::new();
        }
        if self.snap.entities.contains_key(term) {
            return vec![term.to_string()];
        }
        let mut out: Vec<String> = Vec::new();
        for (id, entity) in &self.snap.entities {
            if entity.label.eq_ignore_ascii_case(term) {
                out.push(id.clone());
            }
        }
        if out.is_empty() {
            let suffix = format!("::{term}");
            for id in self.snap.entities.keys() {
                if id.ends_with(&suffix) {
                    out.push(id.clone());
                }
            }
        }
        if out.is_empty() {
            let path_suffix = format!("/{term}");
            let bare = format!("file:{term}");
            for (id, entity) in &self.snap.entities {
                if entity.kind == "file" && (id == &bare || id.ends_with(&path_suffix)) {
                    out.push(id.clone());
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// One turn: `&mut` because an eventual ingestion route stays explicit, and
    /// the signature should not pretend otherwise.
    pub fn chat_turn(&mut self, session: &mut ChatSession, utterance: &str) -> ChatTurn {
        let raw = utterance.trim();
        if raw.is_empty() {
            return ChatTurn::new("error", "say something, or `help`");
        }
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "quit" | "exit" | ":q" | "bye" => return ChatTurn::new("exit", "bye"),
            "help" | "?" | "commands" => return help_turn(),
            _ => {}
        }

        // A clarification answer resumes the question it was asked for.
        if let Some(Pending::Choose {
            before,
            after,
            candidates,
        }) = session.pending.take()
        {
            if let Some(chosen) = choose(&candidates, raw) {
                let cmd = format!("{before}{chosen}{after}");
                return self.answer_command(&cmd, session);
            }
            // Not a candidate: drop the pending question and read the input
            // fresh rather than answering against the wrong noun.
        }

        let trimmed = raw.trim_end_matches(['?', '!', '.']).trim();
        if let Some(hint) = natural_to_command(trimmed) {
            return self.answer_hint(session, hint);
        }

        // Not a question shape: try it as a relation sentence and answer from
        // what the graph already holds. Reading, never asserting.
        match self.language_relations_parse(trimmed, SourceLanguage::En) {
            Ok(relations) if !relations.is_empty() => {
                let bound = self.language_relations_bind(&relations);
                for (relation, bound) in relations.iter().zip(bound.iter()) {
                    for (slot, binding) in [
                        (&relation.subject, &bound.subject),
                        (&relation.object, &bound.object),
                    ] {
                        if let physis_language::relations::Binding::Ambiguous(candidates) = binding
                        {
                            let mut turn =
                                ChatTurn::new("clarify", render_clarify(slot, candidates));
                            turn.candidates =
                                candidates.iter().take(MAX_CANDIDATES).cloned().collect();
                            return turn;
                        }
                    }
                }
                let mut held: Vec<String> = Vec::new();
                let mut missing: Vec<String> = Vec::new();
                for (relation, bound) in relations.iter().zip(bound.iter()) {
                    match bound.grounded() {
                        Some(rel) => {
                            let text = format!("{} {} {}", rel.subject, rel.verb, rel.object);
                            match self.edge_provenance(&rel.subject, &rel.verb, &rel.object) {
                                Some(seqs) => {
                                    session.remember(&rel.subject);
                                    session.remember(&rel.object);
                                    let cite = seqs
                                        .iter()
                                        .take(2)
                                        .map(|s| format!("obs#{s}"))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    held.push(if cite.is_empty() {
                                        text
                                    } else {
                                        format!("{text} ({cite})")
                                    });
                                }
                                None => missing.push(text),
                            }
                        }
                        None => missing.push(format!(
                            "{} {} {}",
                            relation.subject, relation.verb, relation.object
                        )),
                    }
                }
                let mut turn = if missing.is_empty() {
                    ChatTurn::new("answer", format!("Yes. {}", held.join("; ")))
                } else if held.is_empty() {
                    ChatTurn::new(
                        "answer",
                        format!(
                            "I have no evidence that {}. Nothing is written; say `help` for what I can answer.",
                            missing.join("; ")
                        ),
                    )
                } else {
                    ChatTurn::new(
                        "answer",
                        format!(
                            "Yes for {}; no evidence for {}.",
                            held.join("; "),
                            missing.join("; ")
                        ),
                    )
                };
                turn.citations = held.clone();
                return turn;
            }
            _ => {}
        }

        ChatTurn::new("refusal", refusal_text())
    }

    /// Bind a hint's noun, then run it. Shared by the deterministic paraphrase
    /// table and the model rewriter: both supply a `before`/`after` shape, and
    /// only world ids are ever spliced into it.
    fn answer_hint(&mut self, session: &mut ChatSession, hint: Hint) -> ChatTurn {
        let target = if is_pronoun(&hint.target) {
            match session.last_entities.last() {
                Some(id) => id.clone(),
                None => {
                    return ChatTurn::new(
                        "clarify",
                        format!(
                            "I have nothing to bind `{}` to yet. Name the thing, or ask `help`.",
                            hint.target
                        ),
                    )
                }
            }
        } else {
            hint.target.clone()
        };
        let candidates = self.resolve_terms(&target);
        match candidates.len() {
            0 => {
                // Unknown name: run it anyway. Graph primitives return
                // "no edges" and the search route may still match text —
                // both are honest answers, not a guess.
                let cmd = format!("{}{}{}", hint.before, target, hint.after);
                self.answer_command(&cmd, session)
            }
            1 => {
                let cmd = format!("{}{}{}", hint.before, candidates[0], hint.after);
                session.remember(&candidates[0]);
                self.answer_command(&cmd, session)
            }
            _ => {
                let mut turn = ChatTurn::new("clarify", render_clarify(&target, &candidates));
                turn.candidates = candidates.iter().take(MAX_CANDIDATES).cloned().collect();
                session.pending = Some(Pending::Choose {
                    before: hint.before,
                    after: hint.after,
                    candidates,
                });
                turn
            }
        }
    }

    /// One turn with an optional model rewriter behind the deterministic parse.
    ///
    /// The model is asked **only** when the deterministic layer refuses, and
    /// its reply is a candidate program shape parsed by [`parse_rewrite`]. A
    /// reply that is not exactly one allowlisted intent is an abstention: the
    /// turn stays the refusal it already was. The answer is still authored by
    /// [`Runtime::answer_command`], so the model can widen what is *asked*, never
    /// what is *true*.
    pub fn chat_turn_rewritten(
        &mut self,
        session: &mut ChatSession,
        utterance: &str,
        rewriter: &dyn Rewriter,
    ) -> ChatTurn {
        let turn = self.chat_turn(session, utterance);
        if turn.kind != "refusal" {
            return turn;
        }
        let Some(reply) = rewriter.rewrite(utterance) else {
            return turn;
        };
        let Some(rewrite) = parse_rewrite(&reply) else {
            return turn;
        };
        // Tightening: the model may name a *reading*, not an id. A target the
        // world does not hold is not looked up "anyway" — `search` is the only
        // intent whose target is text rather than an entity.
        if rewrite.intent != "search" && self.resolve_terms(&rewrite.target).is_empty() {
            return turn;
        }
        let mut hinted = self.answer_hint(session, rewrite.hint());
        if hinted.kind == "answer" {
            hinted.backend = Some(rewriter.label().to_string());
        }
        hinted
    }

    /// One turn with a [`Classifier`] (the linear rewriter) behind the
    /// deterministic parse.
    ///
    /// The classifier supplies the label; the noun comes from
    /// [`Runtime::index_target`], which only returns spans that resolve in this
    /// world. A label whose sentence contains no resolvable name is a refusal
    /// even though the label was confident — the reading is not the answer.
    pub fn chat_turn_classified(
        &mut self,
        session: &mut ChatSession,
        utterance: &str,
        classifier: &dyn Classifier,
    ) -> ChatTurn {
        let turn = self.chat_turn(session, utterance);
        if turn.kind != "refusal" {
            return turn;
        }
        let Some(reading) = classifier.classify(utterance) else {
            return turn;
        };
        let target = match self.index_target(utterance, &reading.intent) {
            Some(target) => target,
            // `search` queries text, not an entity, so the utterance itself is
            // a legitimate query string. Every other intent needs a world name.
            None if reading.intent == "search" => {
                utterance.trim_end_matches(['?', '!', '.']).to_string()
            }
            None => {
                return ChatTurn::new(
                    "refusal",
                    format!(
                        "I read that as `{}`, but no name in it matches this world. {}",
                        reading.intent,
                        refusal_text()
                    ),
                )
            }
        };
        let hint = Hint {
            before: prefix_for(&reading.intent),
            after: String::new(),
            target,
        };
        let mut turn = self.answer_hint(session, hint);
        if turn.kind == "answer" {
            turn.backend = Some(classifier.label().to_string());
            turn.confidence = Some(reading.confidence);
        }
        turn
    }

    /// Find the first span of the utterance (longest first, pronouns last) that
    /// names something this world holds.
    ///
    /// Longest-first because `symbol:src/lib.rs::save_edit` must win over the
    /// bare `edit`, and a span is only returned when `resolve_terms` is
    /// non-empty, so the classifier never contributes a name.
    fn index_target(&self, utterance: &str, intent: &str) -> Option<String> {
        const STOP: &[&str] = &[
            "the", "a", "an", "of", "in", "on", "to", "for", "and", "or", "is", "are", "does",
            "do", "did", "what", "which", "who", "how", "why", "this", "that", "these", "those",
            "it", "its", "me", "my", "please", "can", "could", "you", "here",
        ];
        let cleaned: String = utterance
            .chars()
            .map(|c| {
                if matches!(c, '?' | '!' | ',' | ';' | '"' | '\'' | '`') {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let words: Vec<&str> = cleaned.split_whitespace().collect();
        for len in (1..=4usize).rev() {
            for window in words.windows(len) {
                let mut span: &[&str] = window;
                while span.len() > 1 && STOP.contains(&span[0].to_ascii_lowercase().as_str()) {
                    span = &span[1..];
                }
                while span.len() > 1
                    && STOP.contains(&span[span.len() - 1].to_ascii_lowercase().as_str())
                {
                    span = &span[..span.len() - 1];
                }
                let text = span.join(" ");
                if text.is_empty() || STOP.contains(&text.to_ascii_lowercase().as_str()) {
                    continue;
                }
                if !self.resolve_terms(&text).is_empty() {
                    return Some(text);
                }
            }
        }
        // Anaphora: `it` / `that` only, and only when the session has an
        // antecedent. `why` questions read naturally as "why is it slow".
        if intent != "search"
            && words.iter().any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "it" | "that" | "this" | "they" | "them"
                )
            })
        {
            return Some("it".to_string());
        }
        None
    }

    /// Run a program line and render the report as a chat reply.
    fn answer_command(&mut self, command: &str, session: &mut ChatSession) -> ChatTurn {
        let report = self.ask(command, 20);
        let mut turn = ChatTurn::new(
            "answer",
            self.render_answer(command, &report)
                .unwrap_or_else(|| report.answer.clone()),
        );
        turn.confidence = Some(report.confidence);
        if report.answer == "INTERPRETATION-REQUIRED" {
            turn.kind = "refusal".into();
            turn.text = format!(
                "I can't turn that into a primitive I can execute. {}",
                refusal_text()
            );
        } else if report.answer == "UNKNOWN" {
            turn.text = format!("I have no evidence for `{command}` in this world.");
        }
        // Evidence rows are a mix of values and prose notes ("found 5 ...").
        // A citation names a world object, so only id-shaped rows qualify.
        let mut seen = std::collections::BTreeSet::new();
        for row in &report.trace.evidence {
            if turn.citations.len() >= MAX_CITATIONS {
                break;
            }
            if is_world_ref(row) && seen.insert(row.clone()) {
                turn.citations.push(row.clone());
            }
        }
        // Remember the single entity this turn was about, for `it`/`that`.
        if let Some(target) = command.split_whitespace().nth(1) {
            if target.contains(':') {
                session.remember(target);
            }
        }
        turn
    }

    /// Render one world object for a human: its observed label, then the id
    /// the evidence actually names. Falls back to the bare id.
    pub fn render_ref(&self, id: &str) -> String {
        match self.snap.entities.get(id) {
            Some(entity) if !entity.label.is_empty() && entity.label != id => {
                format!("{}  ({id})", entity.label)
            }
            _ => id.to_string(),
        }
    }

    /// Natural rendering for the evidence-rows answers (`ask` returns the raw
    /// rows). Only takes over when the answer *is* the row list, so a real
    /// sentence from the cascade is never reworded.
    fn render_answer(&self, command: &str, report: &crate::cognition::AskReport) -> Option<String> {
        if report.answer != report.trace.evidence.join("\n") {
            return None;
        }
        let rows: Vec<&String> = report
            .trace
            .evidence
            .iter()
            .filter(|r| is_world_ref(r))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let verb = command.split_whitespace().next().unwrap_or("");
        let header = match verb {
            "callers" => "Called by",
            "callees" => "Calls",
            "depends" => "Depends on",
            "tests" => "Tests touching",
            "state" => "State of",
            _ => "Matches",
        };
        let mut out = format!("{header}:\n");
        for id in rows {
            out.push_str(&format!("  - {}\n", self.render_ref(id)));
        }
        Some(out.trim_end().to_string())
    }

    /// Provenance seqs for an edge the world already holds.
    fn edge_provenance(&self, subject: &str, verb: &str, object: &str) -> Option<Vec<u64>> {
        self.snap
            .edges
            .iter()
            .find(|e| e.source.0 == subject && e.predicate.as_str() == verb && e.target.0 == object)
            .map(|e| e.provenance.clone())
    }
}

impl ChatSession {
    fn remember(&mut self, id: &str) {
        self.last_entities.retain(|e| e != id);
        self.last_entities.push(id.to_string());
        if self.last_entities.len() > MAX_CONTEXT {
            self.last_entities.remove(0);
        }
    }
}

/// Rewrite the verb-late/natural forms onto program lines `interpret` runs.
///
/// Bounded on purpose: every branch is a phrase the interpreter can actually
/// execute. Anything else returns `None` and ends as a refusal, which is the
/// honest answer for a sentence this engine has no reading for.
fn natural_to_command(input: &str) -> Option<Hint> {
    let lower = input.to_ascii_lowercase();
    let plain = |before: &str, after: &str, target: &str| Hint {
        before: before.to_string(),
        after: after.to_string(),
        target: target.to_string(),
    };

    // Canonical prefixes (also cover the interpreter's own aliases).
    const PREFIXES: &[(&str, &str)] = &[
        ("who calls ", "callers "),
        ("what calls ", "callers "),
        ("callers of ", "callers "),
        ("callers ", "callers "),
        ("callees of ", "callees "),
        ("callees ", "callees "),
        ("state of ", "state "),
        ("state ", "state "),
        ("depends on ", "depends "),
        ("depends ", "depends "),
        ("tests related to ", "tests "),
        ("tests ", "tests "),
        ("diff ", "diff "),
        ("compare ", "compare "),
        ("search ", "search "),
        ("why is ", ""),
        ("why are ", ""),
    ];
    for (prefix, repl) in PREFIXES {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let target = input[input.len() - rest.len()..].trim();
            if target.is_empty() {
                return None;
            }
            return Some(plain(repl, "", target));
        }
    }
    // Verb-late question forms.
    if let Some(rest) = lower.strip_prefix("what does ") {
        for (suffix, repl) in [
            (" depend on", "depends "),
            (" call", "callees "),
            (" use", "callers "),
        ] {
            if rest.ends_with(suffix) {
                let target = input["what does ".len()..input.len() - suffix.len()].trim();
                if target.is_empty() {
                    return None;
                }
                return Some(plain(repl, "", target));
            }
        }
    }
    for prefix in [
        "what is the state of ",
        "what's the state of ",
        "what is ",
        "what's ",
    ] {
        if lower.strip_prefix(prefix).is_some() {
            let target = input[prefix.len()..].trim();
            if target.is_empty() {
                return None;
            }
            return Some(plain("state ", "", target));
        }
    }
    for prefix in [
        "which tests cover ",
        "what tests cover ",
        "which tests ",
        "what tests ",
    ] {
        if lower.strip_prefix(prefix).is_some() {
            let target = input[prefix.len()..].trim();
            if target.is_empty() {
                return None;
            }
            return Some(plain("tests ", "", target));
        }
    }
    // A bare program line already: run it as-is with the noun bound.
    const VERBS: &[&str] = &[
        "callers", "callees", "state", "depends", "tests", "diff", "compare", "search", "calc",
        "convert", "days", "check", "choose", "score", "why", "cause",
    ];
    let first = lower.split_whitespace().next().unwrap_or("");
    if VERBS.contains(&first) && lower.contains(' ') {
        let rest = &input[first.len()..];
        let target = rest.trim();
        if target.is_empty() || target.split_whitespace().count() > 1 {
            return None;
        }
        return Some(plain(&format!("{first} "), "", target));
    }
    None
}

/// A world id (`kind:name`), as opposed to a prose note ("found 5 ...") that
/// `ask` mixes into its evidence rows.
fn is_world_ref(row: &str) -> bool {
    row.contains(':') && !row.contains(' ')
}

fn is_pronoun(term: &str) -> bool {
    matches!(
        term.trim().to_ascii_lowercase().as_str(),
        "it" | "that" | "this" | "they" | "them" | "those"
    )
}

fn choose(candidates: &[String], raw: &str) -> Option<String> {
    let t = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '?' | '.' | ','));
    if let Ok(n) = t.parse::<usize>() {
        if n >= 1 && n <= candidates.len() {
            return Some(candidates[n - 1].clone());
        }
    }
    candidates
        .iter()
        .find(|c| c.eq_ignore_ascii_case(t) || c.ends_with(&format!("::{t}")))
        .cloned()
}

fn render_clarify(term: &str, candidates: &[String]) -> String {
    let shown: Vec<String> = candidates
        .iter()
        .take(MAX_CANDIDATES)
        .enumerate()
        .map(|(i, c)| format!("  {}. {c}", i + 1))
        .collect();
    let omitted = candidates.len().saturating_sub(MAX_CANDIDATES);
    let tail = if omitted > 0 {
        format!("\n  … and {omitted} more (name one exactly)")
    } else {
        String::new()
    };
    format!(
        "`{term}` is ambiguous — which one?\n{}{tail}",
        shown.join("\n")
    )
}

fn refusal_text() -> String {
    "I can answer questions about this world, and I only answer from evidence.
Shapes I understand:
  who calls X              what does X call
  callers of X             callees of X
  what does X depend on    state of X
  tests X                  why is X ...
  X <verb> Y               a relation sentence: I check the graph, I never write it
Say `help` for the full list."
        .to_string()
}

fn help_turn() -> ChatTurn {
    ChatTurn::new(
        "help",
        "I am a read-only dialogue over the world this store observed.
Try:
  who calls <name>            -- reverse CALLS
  what does <name> call       -- forward CALLS
  what does <name> depend on  -- forward DEPENDS_ON
  state of <file|symbol>      -- observed state
  what tests cover <name>     -- related tests
  why is <name> ...           -- causal trace
  <a> calls <b>               -- checks the graph and cites the edge
  it / that                   -- the entity named by the previous turn

Ambiguous names get a numbered list; reply with the number.
Nothing you say is written to the world: ingestion stays an explicit command.
`quit` ends the session.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_store::{append_observation, StorePaths};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p =
            std::env::temp_dir().join(format!("physis-chat-{}-{}-{}", tag, std::process::id(), id));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn seed(path: &Path, source: &str, subject: &str, body: &str) {
        let paths = StorePaths::for_tree(path);
        paths.ensure().unwrap();
        let _ = append_observation(
            &paths,
            physis_kernel::Observation::new(source, subject).with_body(body),
        )
        .unwrap();
    }

    /// `f` calls `g`, both defined in the same file, so the CALLS second pass
    /// resolves the bare callee name.
    fn seed_caller(root: &Path) {
        seed(root, "rust", "src/lib.rs#3:fn f", "function f");
        seed(root, "rust", "src/lib.rs#9:fn g", "function g");
        seed(root, "rust", "rel|CALLS|src/lib.rs::f|g", "");
    }

    #[test]
    fn resolve_terms_prefers_id_then_label_then_suffix() {
        let root = temp_root("resolve");
        seed_caller(&root);
        let rt = Runtime::load(&root).unwrap();
        assert_eq!(
            rt.resolve_terms("symbol:src/lib.rs::g"),
            vec!["symbol:src/lib.rs::g".to_string()]
        );
        assert_eq!(
            rt.resolve_terms("g"),
            vec!["symbol:src/lib.rs::g".to_string()]
        );
        assert!(rt.resolve_terms("nothing-like-this").is_empty());
    }

    #[test]
    fn verb_late_question_is_rewritten_to_a_runnable_line() {
        let hint = natural_to_command("what does lib.rs depend on").unwrap();
        assert_eq!(hint.before, "depends ");
        assert_eq!(hint.target, "lib.rs");
        let hint = natural_to_command("what does lib.rs call").unwrap();
        assert_eq!(hint.before, "callees ");
        let hint = natural_to_command("what is the state of lib.rs").unwrap();
        assert_eq!(hint.before, "state ");
        assert!(natural_to_command("tell me a story").is_none());
    }

    #[test]
    fn chat_answers_who_calls_with_a_citation() {
        let root = temp_root("chat");
        seed_caller(&root);
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let turn = rt.chat_turn(&mut session, "who calls g");
        assert_eq!(turn.kind, "answer", "{turn:?}");
        assert!(
            turn.text.contains("src/lib.rs::f") || turn.text.contains("symbol:src/lib.rs::f"),
            "the caller must be named: {}",
            turn.text
        );
        // The reply reads as a list of named objects, not a row dump.
        assert!(turn.text.starts_with("Called by:"), "{}", turn.text);
        assert!(turn.text.contains("fn f"), "label shown: {}", turn.text);
        // The named caller becomes the antecedent for `it`.
        assert!(session.last_entities.iter().any(|e| e.ends_with("::g")));
    }

    #[test]
    fn ambiguous_noun_asks_and_the_number_resumes_the_same_question() {
        let root = temp_root("ambiguous");
        seed(&root, "rust", "a.rs#1:fn dup", "function dup");
        seed(&root, "rust", "b.rs#1:fn dup", "function dup");
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let turn = rt.chat_turn(&mut session, "who calls dup");
        assert_eq!(turn.kind, "clarify", "{turn:?}");
        assert_eq!(turn.candidates.len(), 2, "{turn:?}");
        assert!(session.pending.is_some());
        let second = rt.chat_turn(&mut session, "2");
        assert!(session.pending.is_none(), "pending cleared after choosing");
        assert_eq!(second.kind, "answer", "{second:?}");
    }

    #[test]
    fn pronoun_resolves_to_the_previous_entity() {
        let root = temp_root("pronoun");
        seed_caller(&root);
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let _ = rt.chat_turn(&mut session, "what does f call");
        assert!(session.last_entities.iter().any(|e| e.ends_with("::f")));
        // `it` must bind to `f` (the previous target), not to `g` (the answer):
        // the answer is "nobody calls f", which names f and no other symbol.
        let turn = rt.chat_turn(&mut session, "who calls it");
        assert_eq!(turn.kind, "answer", "{turn:?}");
        assert!(
            turn.text.contains("::f"),
            "pronoun bound to f: {}",
            turn.text
        );
    }

    #[test]
    fn a_relation_sentence_is_checked_not_written() {
        let root = temp_root("statement");
        seed_caller(&root);
        let before = std::fs::read_to_string(StorePaths::for_tree(&root).observations()).unwrap();
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let yes = rt.chat_turn(&mut session, "f calls g");
        assert_eq!(yes.kind, "answer", "{yes:?}");
        assert!(yes.text.starts_with("Yes."), "{}", yes.text);
        let no = rt.chat_turn(&mut session, "g calls f");
        assert_eq!(no.kind, "answer", "{no:?}");
        assert!(no.text.contains("no evidence"), "{}", no.text);
        let after = std::fs::read_to_string(StorePaths::for_tree(&root).observations()).unwrap();
        assert_eq!(before, after, "a chat turn must not append observations");
    }

    #[test]
    fn unrecognized_sentence_is_refused_with_the_shapes_it_knows() {
        let root = temp_root("refusal");
        seed_caller(&root);
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let turn = rt.chat_turn(&mut session, "would you kindly contemplate the weather");
        assert_eq!(turn.kind, "refusal", "{turn:?}");
        assert!(turn.text.contains("who calls"), "{}", turn.text);
    }

    /// The regression table any rewriter must not break. Every row is a shape
    /// the deterministic layer claims to understand; if one stops parsing, the
    /// model gets asked more often and the surface silently becomes
    /// model-dependent. Pure, so the table costs nothing to run.
    #[test]
    fn paraphrase_eval_table_still_parses() {
        let cases: &[(&str, &str, &str)] = &[
            ("who calls g", "callers ", "g"),
            ("what calls g", "callers ", "g"),
            ("callers of g", "callers ", "g"),
            ("callers g", "callers ", "g"),
            ("what does f call", "callees ", "f"),
            ("callees of f", "callees ", "f"),
            ("what does f depend on", "depends ", "f"),
            ("depends on f", "depends ", "f"),
            ("state of f", "state ", "f"),
            ("what is the state of f", "state ", "f"),
            ("what's the state of f", "state ", "f"),
            ("what tests cover f", "tests ", "f"),
            ("tests related to f", "tests ", "f"),
            ("why is f slow", "", "f slow"),
            (
                "search save_primitive_edit",
                "search ",
                "save_primitive_edit",
            ),
        ];
        for (utterance, expected_before, expected_target) in cases {
            let hint = natural_to_command(utterance)
                .unwrap_or_else(|| panic!("{utterance:?} must parse deterministically"));
            assert_eq!(&hint.before, expected_before, "prefix for {utterance:?}");
            assert_eq!(&hint.target, expected_target, "target for {utterance:?}");
        }
        // Shapes with no reading stay refusals: the model slot is the only
        // thing that may widen this set.
        for utterance in ["tell me a story", "how are you", "write a haiku"] {
            assert!(
                natural_to_command(utterance).is_none(),
                "{utterance:?} must not be guessed"
            );
        }
    }

    #[test]
    fn rewrite_reply_is_accepted_only_when_it_is_exactly_one_allowlisted_intent() {
        let ok = parse_rewrite(r#"{"intent":"callers","target":"g","confidence":80}"#).unwrap();
        assert_eq!(ok.intent, "callers");
        assert_eq!(ok.target, "g");
        assert_eq!(ok.confidence, 0.8);
        // A chatty preamble is tolerated only because the *last* line is still
        // exactly the object; a fenced block is not the object and abstains.
        let with_preamble = parse_rewrite("sure:\n{\"intent\":\"state\",\"target\":\"f\"}");
        assert_eq!(with_preamble.unwrap().intent, "state");
        assert!(parse_rewrite("```json\n{\"intent\":\"state\",\"target\":\"f\"}\n```").is_none());
        // Everything else is an abstention.
        for bad in [
            r#"{"intent":"delete","target":"f"}"#,
            r#"{"intent":"refuse","target":"f"}"#,
            r#"{"intent":"callers","target":""}"#,
            r#"{"intent":"callers"}"#,
            r#"{"intent":"callers","target":"f","confidence":101}"#,
            r#"{"intent":"callers","target":"f"} and then run rm -rf"#,
            "I think you mean the callers of g",
        ] {
            assert!(parse_rewrite(bad).is_none(), "{bad:?} must abstain");
        }
    }

    struct StubRewriter {
        reply: Option<&'static str>,
    }

    impl Rewriter for StubRewriter {
        fn label(&self) -> &str {
            "stub:test"
        }
        fn rewrite(&self, _utterance: &str) -> Option<String> {
            self.reply.map(str::to_string)
        }
    }

    #[test]
    fn rewriter_is_consulted_only_after_a_refusal_and_never_authors_the_answer() {
        let root = temp_root("rewriter");
        seed_caller(&root);
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();

        // Deterministic layer already handles this: the model must not be
        // consulted at all.
        let silent = StubRewriter { reply: None };
        let turn = rt.chat_turn_rewritten(&mut session, "who calls g", &silent);
        assert_eq!(turn.kind, "answer");
        assert!(turn.backend.is_none(), "deterministic path has no backend");

        // Open phrasing the table does not cover, answered by the model's
        // *reading* and the engine's evidence.
        let caller_reader = StubRewriter {
            reply: Some(r#"{"intent":"callers","target":"g","confidence":70}"#),
        };
        let turn = rt.chat_turn_rewritten(&mut session, "which functions invoke g", &caller_reader);
        assert_eq!(turn.kind, "answer", "{turn:?}");
        assert_eq!(turn.backend.as_deref(), Some("stub:test"));
        assert!(
            turn.text.contains("::f"),
            "answer still cited: {}",
            turn.text
        );

        // An unparsable reply leaves the refusal in place.
        let broken = StubRewriter {
            reply: Some("g is called by f, probably"),
        };
        let turn = rt.chat_turn_rewritten(&mut session, "which functions invoke g", &broken);
        assert_eq!(turn.kind, "refusal", "{turn:?}");

        // A well-formed reply naming an entity this world does not hold is
        // also a refusal: the model may pick a reading, never an id.
        let invented = StubRewriter {
            reply: Some(r#"{"intent":"callers","target":"no_such_symbol_anywhere"}"#),
        };
        let turn = rt.chat_turn_rewritten(&mut session, "which functions invoke g", &invented);
        assert_eq!(turn.kind, "refusal", "{turn:?}");
    }

    #[test]
    fn classifier_supplies_the_label_and_the_world_supplies_the_name() {
        let root = temp_root("classifier");
        seed_caller(&root);
        let mut rt = Runtime::load(&root).unwrap();
        let mut session = ChatSession::default();
        let model = crate::linear_rewriter::LinearRewriter::new();

        // Open phrasing: no deterministic shape, the classifier reads
        // "invoke" as `callers`, and `g` comes from the entity index.
        let turn = rt.chat_turn_classified(&mut session, "which code invokes g", &model);
        assert_eq!(turn.kind, "answer", "{turn:?}");
        assert_eq!(turn.backend.as_deref(), Some(model.label()));
        assert!(turn.text.contains("::f"), "answer cited: {}", turn.text);

        // A confident label with no resolvable name in the sentence is a
        // refusal, not an invented id.
        let turn = rt.chat_turn_classified(
            &mut session,
            "which code invokes the utterly fictional widget factory",
            &model,
        );
        assert_eq!(turn.kind, "refusal", "{turn:?}");
        assert!(turn.text.contains("no name in it matches"), "{}", turn.text);

        // Deterministic shapes never reach the classifier (backend stays unset).
        let turn = rt.chat_turn_classified(&mut session, "who calls g", &model);
        assert_eq!(turn.kind, "answer");
        assert!(turn.backend.is_none(), "{turn:?}");
    }

    #[test]
    fn index_target_prefers_the_longest_resolvable_span() {
        let root = temp_root("index-target");
        seed_caller(&root);
        let rt = Runtime::load(&root).unwrap();
        assert_eq!(
            rt.index_target("who calls symbol:src/lib.rs::g please", "callers"),
            Some("symbol:src/lib.rs::g".to_string())
        );
        assert_eq!(rt.index_target("who calls g", "callers"), Some("g".into()));
        assert_eq!(rt.index_target("nothing in here", "callers"), None);
    }
}
