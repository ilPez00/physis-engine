//! `physis chat` — the model-free dialogue surface.
//!
//! One runtime, one session, one turn per line. `--once` runs a single
//! utterance and exits (scripts, tests); without it the command is a REPL.
//!
//! The turn contract lives in `physis_runtime::dialogue`; this file only reads
//! input and prints. Nothing here writes canonical state.
//!
//! `PHYSIS_CHAT_REWRITER` adds an optional rewriter that is asked *only* when
//! the deterministic parse refuses:
//!
//! - `linear` — the in-process hashed-char-ngram classifier
//!   (`physis_runtime::linear_rewriter`): labels the sentence, the noun comes
//!   from the world's entity index, no socket, ~131 KB of `f32`, trained at
//!   startup from an in-code corpus;
//! - anything else except `off` — a chat provider from `PHYSIS_LLM_*`, whose
//!   reply is parsed by `parse_rewrite` and must name an entity the world
//!   holds.
//!
//! Default off: the command is byte-identical without it, and a requested
//! provider that does not resolve degrades to off rather than failing.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use physis_runtime::dialogue::{ChatSession, ChatTurn, Classifier, Rewriter};
use physis_runtime::linear_rewriter::LinearRewriter;

use crate::render::emit;
use physis_config::env::Env;

pub fn cmd_chat(path: PathBuf, once: Option<String>, json: bool) -> anyhow::Result<()> {
    let root = std::fs::canonicalize(&path).unwrap_or(path);
    let mut rt = physis_runtime::Runtime::load(&root)?;
    let mut session = ChatSession::default();
    let rewriter = rewriter_from_env(&root);

    if let Some(utterance) = once {
        let turn = turn(&mut rt, &mut session, &utterance, rewriter.as_ref());
        return print_turn(&turn, json);
    }

    if let Some(rewriter) = &rewriter {
        eprintln!("rewriter: {}", rewriter.label());
    }

    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    loop {
        print!("you> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let turn = turn(&mut rt, &mut session, &line, rewriter.as_ref());
        let exit = turn.kind == "exit";
        print_turn(&turn, json)?;
        if exit {
            break;
        }
    }
    Ok(())
}

/// The two rewriter kinds answered different contracts (text reply vs label),
/// so the caller dispatches on the variant instead of pretending one trait.
enum Rewriting {
    Llm(Box<dyn Rewriter>),
    Linear(LinearRewriter),
}

impl Rewriting {
    fn label(&self) -> &str {
        match self {
            Self::Llm(rewriter) => rewriter.label(),
            Self::Linear(model) => model.label(),
        }
    }

    fn turn(
        &self,
        rt: &mut physis_runtime::Runtime,
        session: &mut ChatSession,
        utterance: &str,
    ) -> ChatTurn {
        match self {
            Self::Llm(rewriter) => rt.chat_turn_rewritten(session, utterance, rewriter.as_ref()),
            Self::Linear(model) => rt.chat_turn_classified(session, utterance, model),
        }
    }
}

fn turn(
    rt: &mut physis_runtime::Runtime,
    session: &mut ChatSession,
    utterance: &str,
    rewriter: Option<&Rewriting>,
) -> ChatTurn {
    match rewriter {
        Some(rewriter) => rewriter.turn(rt, session, utterance),
        None => rt.chat_turn(session, utterance),
    }
}

fn rewriter_mode() -> String {
    physis_config::env::system()
        .get("PHYSIS_CHAT_REWRITER")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn rewriter_from_env(root: &std::path::Path) -> Option<Rewriting> {
    match rewriter_mode().as_str() {
        "" | "off" | "0" | "none" | "false" => None,
        "linear" => Some(Rewriting::Linear(LinearRewriter::new())),
        _ => {
            #[cfg(feature = "llm")]
            {
                let (chat, label) = physis_interview::resolve_chat_provider(&|key: &str| {
                    physis_config::env::system().get(key)
                });
                chat.map(|chat| {
                    Rewriting::Llm(Box::new(LlmRewriter {
                        chat,
                        label,
                        root: root.to_path_buf(),
                    }))
                })
            }
            #[cfg(not(feature = "llm"))]
            {
                eprintln!(
                    "rewriter: this build has no `llm` feature; using the deterministic parse"
                );
                None
            }
        }
    }
}

/// One bounded chat round-trip per refused turn. The prompt carries the
/// utterance and the entities the session already named — never repository
/// text — and the reply is parsed by the runtime, not trusted.
#[cfg(feature = "llm")]
struct LlmRewriter {
    chat: physis_projection::embed::http::HttpChat,
    label: String,
    /// Where the trace row for each round-trip is written.
    root: std::path::PathBuf,
}

#[cfg(feature = "llm")]
impl Rewriter for LlmRewriter {
    fn label(&self) -> &str {
        &self.label
    }

    fn rewrite(&self, utterance: &str) -> Option<String> {
        let prompt = physis_runtime::dialogue::rewriter_user(utterance, &[]);
        let started = std::time::Instant::now();
        let reply = self
            .chat
            .chat(physis_runtime::dialogue::REWRITER_SYSTEM, &prompt);
        // The trace holds the digest of what was sent and the redacted reply;
        // whether the reply parsed is re-derived on read, never stored as if
        // the model had meant it.
        let _ = physis_runtime::llm_trace::record_for_root(
            &self.root,
            "chat",
            &self.label,
            &prompt,
            reply.as_deref().ok(),
            started.elapsed().as_millis() as u64,
        );
        reply.ok()
    }
}

fn print_turn(turn: &ChatTurn, json: bool) -> anyhow::Result<()> {
    if json {
        emit(true, turn, "");
    } else {
        emit(false, turn, &render_turn(turn));
    }
    Ok(())
}

/// The reply plus its citations, one evidence line each. Citations are what
/// make the sentence checkable, so they are never omitted from text output.
fn render_turn(turn: &ChatTurn) -> String {
    let mut out = turn.text.clone();
    if !turn.citations.is_empty() {
        out.push_str("\n  evidence:");
        for citation in &turn.citations {
            out.push_str(&format!("\n    {citation}"));
        }
    }
    // A zero is "no decision was scored", not "certainty of zero" — printing
    // it would read as a measurement it is not.
    if let Some(confidence) = turn.confidence {
        if turn.kind == "answer" && confidence > 0.0 {
            out.push_str(&format!("\n  confidence={confidence:.2}"));
        }
    }
    // Named so a reader can tell a model-widened reading from the fixed table.
    if let Some(backend) = &turn.backend {
        out.push_str(&format!("\n  reading by {backend}"));
    }
    out
}
