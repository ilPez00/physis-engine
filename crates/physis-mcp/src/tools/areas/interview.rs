//! The curated technical-primitive corpus.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;

use super::super::{interview_prim, interview_q, interview_quiz, investigation_outcome, s};
use crate::schema::ToolOutcome;

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.provider.list" => {
            investigation_outcome(physis_runtime::investigation::providers(root))
        }
        "physis.assistant.ask" => investigation_outcome(physis_runtime::investigation::ask(
            root,
            &rt.snap.observations,
            args,
            crate::transport::current_actor().map(|(_, rank)| rank),
        )),
        "physis.interview" => {
            let verb = s(args, "verb");
            let root = root.to_path_buf();
            let corpus = match physis_interview::Corpus::load_for_tree(&root) {
                Ok(c) => c,
                Err(e) => return ToolOutcome::err(format!("interview corpus unavailable: {e}")),
            };
            let index = physis_interview::InterviewIndex::build(&corpus);
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            let track = args.get("track").and_then(|v| v.as_str()).unwrap_or("");
            let budget = args.get("budget").and_then(|v| v.as_u64());
            let depth = physis_interview::Depth::parse(
                args.get("depth").and_then(|v| v.as_str()).unwrap_or("30s"),
            )
            .unwrap_or(physis_interview::DEFAULT_DEPTH);
            let use_llm = args.get("llm").and_then(|v| v.as_bool()).unwrap_or(false);
            let (structured, text) = match verb.as_str() {
                "q" => {
                    let opts = physis_interview::ComposeOptions::default().depth(depth).budget(
                        budget.unwrap_or(physis_interview::DEFAULT_Q_BUDGET as u64) as usize,
                    );
                    let (ans, text) = interview_q(&corpus, &index, target, &opts, use_llm, &root);
                    (
                        json!({
                            "verb": "q", "question": ans.question, "cache": ans.cache.label(),
                            "tokens": ans.tokens,
                            "primitives": ans.primitives.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
                            "recipes": ans.recipes,
                        }),
                        text,
                    )
                }
                "arch" => {
                    let opts = physis_interview::ComposeOptions::for_arch().budget(
                        budget.unwrap_or(physis_interview::DEFAULT_ARCH_BUDGET as u64) as usize,
                    );
                    let (ans, text) = physis_interview::answer_arch(&corpus, &index, target, &opts);
                    (
                        json!({
                            "verb": "arch", "problem": ans.problem, "recipe": ans.recipe,
                            "steps": ans.steps, "properties": ans.properties, "note": ans.note,
                            "tokens": ans.tokens,
                        }),
                        text,
                    )
                }
                "quiz" => interview_quiz(&corpus, track, args, use_llm, &root),
                "prim" => interview_prim(&corpus, &index, target, depth),
                "related" => (json!({"verb": "related", "id": target}), corpus.render_tree(target, 1)),
                "cheat" => {
                    let t = if track.is_empty() { "mixed" } else { track };
                    (
                        json!({"verb": "cheat", "track": t}),
                        physis_interview::cheatsheet(
                            &corpus,
                            t,
                            budget.unwrap_or(physis_interview::DEFAULT_CHEAT_BUDGET as u64) as usize,
                            false,
                        ),
                    )
                }
                "interview" => {
                    let s = corpus.stats();
                    (
                        json!({
                            "verb": "interview", "fingerprint": corpus.fingerprint(),
                            "primitives": s.primitives, "recipes": s.recipes, "quiz_items": s.quiz_items,
                            "default_tokens": s.default_tokens, "deep_tokens": s.deep_tokens,
                        }),
                        format!(
                            "corpus {} objects · {} primitives · {} recipes · {} quiz · fingerprint {}",
                            corpus.len(), s.primitives, s.recipes, s.quiz_items, corpus.fingerprint()
                        ),
                    )
                }
                other => (
                    json!({"verb": other, "error": "unknown verb"}),
                    format!("unknown interview verb `{other}` (q|arch|quiz|prim|related|cheat|interview)"),
                ),
            };
            ToolOutcome::ok(structured, text)
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(name, "physis.interview")
}
