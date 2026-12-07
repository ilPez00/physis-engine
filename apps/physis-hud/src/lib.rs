//! physis-hud — the diagnostic front door.
//!
//! A client of the runtime APIs, like everything else: no privileged HUD API.
//!
//! # Layout
//!
//! This crate is a library plus a thin binary. The binary (`main.rs`) only
//! parses arguments and calls in; everything else is a module here, which
//! means the modules can be tested and reused without going through the TUI.
//!
//! - [`app`] — [`Hud`] state, the run loop, and the snapshot dispatcher.
//! - [`views`] — the render arms, one per tab.
//! - [`event`] — key dispatch.
//! - [`layout`] — frame splits.
//! - [`modules`] — the [`HudModule`](modules::HudModule) seam.
//! - [`editor`] — file-granular editing. Storage-independent: it does not read
//!   [`Hud`] state, so the canonical write path can be exercised directly.
//! - [`notebook`] — persistent cells over canonical object ids. Depends only on
//!   the store, not on the app.
//! - [`focus`], [`lens`] — focus state and entity projection.
//! - [`object`] — the generic object renderer. Any entity, any relation
//!   predicate, no bespoke pane: this is what keeps the HUD usable when the
//!   world gains types this crate has never heard of.
//! - [`interview`], [`textbox`] — the primitive corpus and the command grammar.
//!
//! # One-way dependencies
//!
//! The feature modules (`editor`, `notebook`, `focus`, `lens`, `interview`,
//! `textbox`) must not reach back into `app` state. `editor` is the one place
//! this was historically violated — it took a `&Hud` purely to satisfy the
//! `HudModule` render signature — and the fix is that `HudModule::render`
//! ignores its `hud` argument. `tests/invariants/hud_modules.rs` enforces the
//! direction so it cannot regress.
//!
//! Tabs (compatibility layer): Overview · Search · Context · Diff · Tasks ·
//! History · Architecture · Invariants · Relations · Live · Ontologies · Tools ·
//! Help · Modules · Settings · Notebook · Scale · Editor · Interview · Cognition ·
//! Semantic · Checks · Loop · Control · Agent.
//! `--snapshot` renders the same frame as text (CI/docs friendly).

pub mod animalarium;
pub mod app;
pub mod command_palette;
pub mod counterexample;
pub mod event;
pub mod focus;
pub mod interview;
pub mod layout;
pub mod lens;
pub mod modules;
pub mod object;
pub mod textbox;
pub mod theme;
pub mod views;

#[cfg(test)]
mod tests;

pub use app::{Cli, Hud};

/// Store-free interview snapshot views. `None` means "not an interview view".
pub fn interview_view(root: &std::path::Path, view: &str) -> Option<anyhow::Result<String>> {
    let corpus = || physis_interview::Corpus::load_for_tree(root);
    let text = match view {
        "interview" => match corpus() {
            Ok(c) => {
                let s = c.stats();
                format!(
                    "◈ physis-next — interview corpus\n\nDIR {}\nOBJECTS {} ({} primitives · {} recipes · {} quiz)\nKINDS {}\nTOKENS {} default-depth · {} deep (deep is on demand)\nFINGERPRINT {}\n",
                    c.dir().display(),
                    c.len(),
                    s.primitives,
                    s.recipes,
                    s.quiz_items,
                    s.kinds.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(" "),
                    s.default_tokens,
                    s.deep_tokens,
                    c.fingerprint(),
                )
            }
            Err(e) => return Some(Err(e)),
        },
        v if v.starts_with("cheat") => {
            let track = v
                .strip_prefix("cheat")
                .unwrap_or("")
                .trim_start_matches(':')
                .trim();
            let track = if track.is_empty() { "mixed" } else { track };
            match corpus() {
                Ok(c) => physis_interview::cheatsheet(&c, track, 900, true),
                Err(e) => return Some(Err(e)),
            }
        }
        v if v.starts_with("prim:") => {
            let id = v["prim:".len()..].trim();
            match corpus() {
                Ok(c) => match c.by_id(id) {
                    Some(p) => p.render(physis_interview::Depth::Deep),
                    None => format!("unknown primitive `{id}`\n"),
                },
                Err(e) => return Some(Err(e)),
            }
        }
        v if v.starts_with("q:") => {
            let question = v["q:".len()..].trim();
            match corpus() {
                Ok(c) => {
                    let index = physis_interview::InterviewIndex::build(&c);
                    let opts = physis_interview::ComposeOptions::default();
                    physis_interview::answer_q(&c, &index, question, &opts).1
                }
                Err(e) => return Some(Err(e)),
            }
        }
        v if v.starts_with("arch:") => {
            let problem = v["arch:".len()..].trim();
            match corpus() {
                Ok(c) => {
                    let index = physis_interview::InterviewIndex::build(&c);
                    let opts = physis_interview::ComposeOptions::for_arch();
                    physis_interview::answer_arch(&c, &index, problem, &opts).1
                }
                Err(e) => return Some(Err(e)),
            }
        }
        v if v.starts_with("quiz:") => {
            let track = v["quiz:".len()..].trim();
            match corpus() {
                Ok(c) => match physis_interview::quiz_ask(&c, track, 0) {
                    Some(q) => physis_interview::render_question(&q, &Default::default()),
                    None => format!("no quiz items for track `{track}`\n"),
                },
                Err(e) => return Some(Err(e)),
            }
        }
        _ => return None,
    };
    Some(Ok(text))
}
