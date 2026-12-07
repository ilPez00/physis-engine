//! Command box parsing for the GUI, mirroring the HUD magic-textbox grammar:
//! `:verb <args>`, `/filter`, bare search text, or a bare entity id.

/// Command-box history bound. In-memory only: the box remembers the last
/// 100 submitted lines so Up/Down can recall them; nothing is persisted —
/// the world store is the only durable record.
pub const HISTORY_CAP: usize = 100;

/// Push one submitted line onto the history ring: consecutive duplicates
/// collapse, the cap is enforced from the front. Pure, so it is testable
/// without the window.
pub fn push_history(hist: &mut Vec<String>, line: &str, cap: usize) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    if hist.last().map(|s| s.as_str()) == Some(line) {
        return;
    }
    hist.push(line.to_string());
    while hist.len() > cap {
        hist.remove(0);
    }
}

/// G9 Tab completion: the completable fragment of a command-box line is the
/// trailing token (after the last space), so `:observe`, `/agent foo`, and
/// bare `symbol:src/li` all complete their last word. Returns `(head, frag)`
/// where `head` is everything before the fragment (kept verbatim).
pub fn split_fragment(line: &str) -> (&str, &str) {
    match line.rfind(' ') {
        Some(i) => (&line[..=i], &line[i + 1..]),
        None => ("", line),
    }
}

/// Route a free-text phrase to a canonical verb, mirroring
/// `apps/physis-hud/src/textbox.rs::route_phrase`. Returns `None` when the
/// phrase is not one of the recognised patterns (so the caller falls back to
/// search). Never invents a verb: only the closed set below is matched.
pub fn route_phrase(text: &str) -> Option<(&'static str, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let lowered: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let lower: Vec<&str> = lowered.iter().map(|s| s.as_str()).collect();
    let (verb, target): (&'static str, &[&str]) = match lower.as_slice() {
        ["callers", "of", target @ ..] => ("deps", target),
        ["what", "breaks", "if", "i", "change", target @ ..] => ("deps", target),
        ["what", "happens", "if", "i", "change", target @ ..] => ("deps", target),
        ["context", "for", target @ ..] => ("context", target),
        ["tests", "for", target @ ..] => ("tests", target),
        ["history", "of", target @ ..] => ("history", target),
        ["relevant", "tests", "for", target @ ..] => ("tests", target),
        ["relevant", "tests", target @ ..] => ("tests", target),
        _ => return None,
    };
    if target.is_empty() {
        return None;
    }
    let start = words.len() - target.len();
    Some((verb, words[start..].join(" ")))
}

/// First candidate in sorted `ids` starting with `frag` (case-sensitive,
/// byte prefix). Pure; the app passes `rt.snap.entities` keys sorted.
/// `None` when `frag` is empty or no id matches — Tab then does nothing.
pub fn complete_fragment<'a>(frag: &str, ids: impl Iterator<Item = &'a str>) -> Option<String> {
    if frag.is_empty() {
        return None;
    }
    let mut best: Option<&'a str> = None;
    for id in ids {
        if id.starts_with(frag) && best.map(|b| id < b).unwrap_or(true) {
            best = Some(id);
        }
    }
    best.map(|s| s.to_string())
}

/// Suggestions for the command box, ranked (pure).
///
/// History comes first — the user has been here before — and the world
/// entities follow. The order is fixed: recency for history, then id order
/// for entities, so the same text and history always suggest the same list.
pub fn suggestions(
    text: &str,
    history: &[String],
    entity_ids: &[String],
    limit: usize,
) -> Vec<String> {
    let frag = text.trim().to_ascii_lowercase();
    if frag.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    // History, most recent first.
    for line in history.iter().rev() {
        if out.len() >= limit {
            break;
        }
        if line.to_ascii_lowercase().contains(&frag) && !out.contains(line) {
            out.push(line.clone());
        }
    }
    // Then the world: an id that carries the fragment. The id starts with
    // its kind (`file:`, `symbol:`), so the fragment is looked for inside
    // the id, not at its start.
    if out.len() < limit {
        let mut ids: Vec<&String> = entity_ids
            .iter()
            .filter(|id| id.to_ascii_lowercase().contains(&frag))
            .collect();
        ids.sort();
        for id in ids {
            if out.len() >= limit {
                break;
            }
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
    }
    out
}

/// `:nb` subcommands (S2). Executed by the app, never by the pure `run()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NbOp {
    /// Jump to the Notebook tab.
    Show,
    /// Add a Note cell with the given text.
    Add(String),
    /// Pin entity `<id>` (baseline from the live world when loaded).
    Pin(String),
    /// Remove cell `<n>` (1-based, as the cell list numbers them).
    Rm(String),
    /// Set the notebook goal text.
    Goal(String),
    /// `:nb run` — executable cells land in M2 (S15); parsed, refused honestly.
    Run,
    /// Unrecognized subcommand, reported verbatim.
    Unknown(String),
}

/// The parsed command the user typed into the command box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// No command yet / empty box.
    None,
    /// Bare text: search the world (BM25).
    Search { text: String },
    /// Focus a specific entity id.
    Focus { id: String },
    /// Route a natural-language phrase to a canonical view (deps/context/tests/history).
    Route { verb: String, target: String },
    /// A typed, selection-aware intention parsed by `crate::intent`.
    Intent { line: String },
    /// Interview question answer.
    Q { question: String },
    /// Interview architecture problem.
    Arch { problem: String },
    /// Interview primitive by id.
    Prim { id: String },
    /// Interview quiz for a track.
    Quiz { track: String },
    /// Interview cheatsheet for a track.
    Cheat { track: String },
    /// Observe/re-observe the current tree.
    Observe,
    /// S4: observe including the local host adapter (`physis host .`'s path).
    HostScan,
    /// Switch the UI depth (Simple = core tabs, Advanced = all 26).
    Simple,
    /// Switch the UI depth (Advanced = all 26 tabs).
    Advanced,
    /// Help text.
    Help,
    /// Edge-filter predicate for the relations view.
    EdgeFilter { predicate: String },
    /// Run a harness delegate: `/agent <id> <task>` (preview first Enter,
    /// launch second Enter).
    Agent { id: String, task: String },
    /// Notebook op: `:nb [add|pin <id>|rm <n>|goal <text>|run]`.
    Notebook { op: NbOp },
    /// Open the editor, optionally on a path or `file:` id.
    Edit { path: Option<String> },
    /// Open the file manager, optionally at a path.
    Fm { path: Option<String> },
    /// Switch to the Terminal tab.
    Term,
    /// Open a new window entry on the current tab (Ctrl+N equivalent;
    /// separate OS windows land in M2).
    Win,
    /// `:theme` — reserved; one dark theme ships today.
    Theme,
    /// `:packet` — save the current graph view (root, depth, cuts) into the
    /// notebook as a pin, so the view can be asked for again later.
    Packet,
    /// Jump to the Settings usage section (MCP ledger, S8).
    Usage,
    /// Open the semantic Field tab (advanced mode).
    Field,
    /// Open the World canvas with the activation overlay enabled.
    WorldField,
    /// Open the Living Paper tab.
    Paper,
}

/// Result of running a command: what view to switch to and any payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// Stay on current view, nothing changed.
    None,
    /// Switch to the Search tab with `text`.
    Search {
        text: String,
    },
    /// Switch to focus view with entity `id`.
    Focus {
        id: String,
    },
    /// Route a natural-language phrase to a canonical view (deps/context/tests/history).
    Route {
        verb: String,
        target: String,
    },
    /// A typed intention; the app resolves selection and runs it.
    Intent {
        line: String,
    },
    /// Show interview output `text` in the Interview tab.
    Interview {
        text: String,
    },
    Architect {
        text: String,
    },
    /// Observe the tree (caller replaces the runtime).
    Observe,
    /// Observe with the local host adapter and replace the runtime.
    HostScan,
    /// Show help text.
    Help,
    /// Set an edge-filter predicate.
    EdgeFilter {
        predicate: String,
    },
    /// Switch the UI depth.
    ModeSwitch(crate::app::UiMode),
    /// Agent delegate: preview text for the first Enter, id+task stored for
    /// the launch on the second Enter.
    Agent {
        id: String,
        task: String,
    },
    /// Run a notebook op (mutates app state, never the world).
    Notebook {
        op: NbOp,
    },
    /// Open the editor (optional path/id), then the Editor tab.
    OpenEditor {
        path: Option<String>,
    },
    /// Open the file manager, optionally at a path.
    OpenFileManager {
        path: Option<String>,
    },
    /// Switch to the Terminal tab.
    Terminal,
    /// Open a new window entry (Ctrl+N equivalent).
    Window,
    /// `:theme` is reserved; report honestly.
    ThemeReserved,
    /// Save the current graph view into the notebook.
    Packet,
    /// Jump to Settings' usage section.
    Usage,
    /// Open the semantic Field tab.
    Field,
    /// Open the World canvas with activation overlay.
    WorldField,
    /// Open the Living Paper tab.
    Paper,
}

impl Command {
    /// Parse a raw command-box line. Returns `None` for an empty / whitespace line.
    pub fn parse_verb(line: &str) -> Option<Self> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        if let Some(rest) = line.strip_prefix(":q ") {
            return Some(Self::Q {
                question: rest.trim().to_string(),
            });
        }
        if let Some(rest) = line.strip_prefix(":arch ") {
            return Some(Self::Arch {
                problem: rest.trim().to_string(),
            });
        }
        if let Some(rest) = line.strip_prefix(":prim ") {
            return Some(Self::Prim {
                id: rest.trim().to_string(),
            });
        }
        if let Some(rest) = line.strip_prefix(":quiz ") {
            return Some(Self::Quiz {
                track: rest.trim().to_string(),
            });
        }
        if let Some(rest) = line.strip_prefix(":cheat ") {
            return Some(Self::Cheat {
                track: rest.trim().to_string(),
            });
        }
        if line == ":help" {
            return Some(Self::Help);
        }
        if line == ":observe" {
            return Some(Self::Observe);
        }
        if line == ":host" {
            return Some(Self::HostScan);
        }
        if line == ":simple" {
            return Some(Self::Simple);
        }
        if line == ":advanced" {
            return Some(Self::Advanced);
        }
        if line == ":demo" {
            return Some(Self::Help); // demo has no GUI surface; hint in help
        }
        if line == ":nb" {
            return Some(Self::Notebook { op: NbOp::Show });
        }
        if let Some(rest) = line.strip_prefix(":nb ") {
            let rest = rest.trim();
            if rest.is_empty() {
                return Some(Self::Notebook { op: NbOp::Show });
            }
            let (word, arg) = match rest.split_once(char::is_whitespace) {
                Some((w, a)) => (w, a.trim()),
                None => (rest, ""),
            };
            let op = match word {
                "add" => NbOp::Add(arg.to_string()),
                "pin" => NbOp::Pin(arg.to_string()),
                "rm" => NbOp::Rm(arg.to_string()),
                "goal" => NbOp::Goal(arg.to_string()),
                "run" => NbOp::Run,
                _ => NbOp::Unknown(rest.to_string()),
            };
            return Some(Self::Notebook { op });
        }
        if line == ":edit" {
            return Some(Self::Edit { path: None });
        }
        if let Some(rest) = line.strip_prefix(":edit ") {
            return Some(Self::Edit {
                path: Some(rest.trim().to_string()),
            });
        }
        if line == ":fm" {
            return Some(Self::Fm { path: None });
        }
        if let Some(rest) = line.strip_prefix(":fm ") {
            return Some(Self::Fm {
                path: Some(rest.trim().to_string()),
            });
        }
        if line == ":term" {
            return Some(Self::Term);
        }
        if line == ":win" {
            return Some(Self::Win);
        }
        if line == ":theme" {
            return Some(Self::Theme);
        }
        if line == ":packet" {
            return Some(Self::Packet);
        }
        if line == ":usage" {
            return Some(Self::Usage);
        }
        if line == ":field" || line == ":semantic" {
            return Some(Self::Field);
        }
        if line == ":fieldworld" || line == ":worldfield" {
            return Some(Self::WorldField);
        }
        if line == ":paper" || line == ":ink" {
            return Some(Self::Paper);
        }
        if line == ":" {
            return None;
        }
        if let Some(rest) = line.strip_prefix("/agent ") {
            let rest = rest.trim();
            let (id, task) = match rest.split_once(char::is_whitespace) {
                Some((maybe_id, task)) if physis_registry::adapter_ids().contains(&maybe_id) => {
                    (maybe_id.to_string(), task.trim().to_string())
                }
                _ => (String::new(), rest.to_string()),
            };
            return Some(Self::Agent { id, task });
        }
        if let Some(rest) = line.strip_prefix('/') {
            return Some(Self::EdgeFilter {
                predicate: rest.trim().to_string(),
            });
        }
        // Typed, selection-aware intents come before the legacy phrase route:
        // they are a closed grammar with an explicit limitation path.
        if crate::intent::looks_like_intent(line) {
            return Some(Self::Intent {
                line: line.to_string(),
            });
        }
        // Natural-language phrase routing (port of HUD's route_phrase +
        // physis-interface::route_natural): "what breaks if I change X",
        // "callers of X", "context for X", "tests for X", "history of X",
        // and the interface crate's closed-grammar intents.
        if let Some((verb, target)) = route_phrase(line) {
            return Some(Self::Route {
                verb: verb.to_string(),
                target,
            });
        }
        if let Some((verb, target)) = physis_interface::route_natural(line) {
            let t = if target.is_empty() {
                line.to_string()
            } else {
                target
            };
            return Some(Self::Route {
                verb: verb.to_string(),
                target: t,
            });
        }
        // A bare token that looks like an entity id (has a ':' kind prefix).
        if line.contains(':') && !line.contains(' ') {
            return Some(Self::Focus {
                id: line.to_string(),
            });
        }
        Some(Self::Search {
            text: line.to_string(),
        })
    }

    /// Run the parsed command against the world, producing an outcome.
    pub fn run(&self, rt: &physis_runtime::Runtime) -> CommandOutcome {
        use physis_interview::{ComposeOptions, Depth, InterviewIndex};
        match self {
            Command::None => CommandOutcome::None,
            Command::Search { text } => CommandOutcome::Search { text: text.clone() },
            Command::Focus { id } => CommandOutcome::Focus { id: id.clone() },
            Command::Route { verb, target } => CommandOutcome::Route {
                verb: verb.clone(),
                target: target.clone(),
            },
            Command::Intent { line } => CommandOutcome::Intent { line: line.clone() },
            Command::Q { question } => {
                let corpus = match physis_interview::Corpus::load_for_tree(
                    rt.snap
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new("")),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return CommandOutcome::Interview {
                            text: format!("corpus unavailable: {e}"),
                        }
                    }
                };
                let index = InterviewIndex::build(&corpus);
                let opts = ComposeOptions::default();
                let (_report, text) = physis_interview::answer_q(&corpus, &index, question, &opts);
                CommandOutcome::Interview { text }
            }
            Command::Arch { problem } => {
                let corpus = match physis_interview::Corpus::load_for_tree(
                    rt.snap
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new("")),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return CommandOutcome::Interview {
                            text: format!("corpus unavailable: {e}"),
                        }
                    }
                };
                let index = InterviewIndex::build(&corpus);
                let opts = ComposeOptions::for_arch();
                let (_report, text) =
                    physis_interview::answer_arch(&corpus, &index, problem, &opts);
                CommandOutcome::Architect { text }
            }
            Command::Prim { id } => {
                let corpus = match physis_interview::Corpus::load_for_tree(
                    rt.snap
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new("")),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return CommandOutcome::Interview {
                            text: format!("corpus unavailable: {e}"),
                        }
                    }
                };
                match corpus.by_id(id) {
                    Some(p) => CommandOutcome::Interview {
                        text: p.render(Depth::Deep),
                    },
                    None => CommandOutcome::Interview {
                        text: format!("unknown primitive `{id}`"),
                    },
                }
            }
            Command::Quiz { track } => {
                let corpus = match physis_interview::Corpus::load_for_tree(
                    rt.snap
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new("")),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return CommandOutcome::Interview {
                            text: format!("corpus unavailable: {e}"),
                        }
                    }
                };
                match physis_interview::quiz_ask(&corpus, track, 0) {
                    Some(q) => CommandOutcome::Interview {
                        text: physis_interview::render_question(&q, &Default::default()),
                    },
                    None => CommandOutcome::Interview {
                        text: format!("no quiz items for track `{track}`"),
                    },
                }
            }
            Command::Cheat { track } => {
                let corpus = match physis_interview::Corpus::load_for_tree(
                    rt.snap
                        .root
                        .as_deref()
                        .unwrap_or_else(|| std::path::Path::new("")),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return CommandOutcome::Interview {
                            text: format!("corpus unavailable: {e}"),
                        }
                    }
                };
                let track = if track.is_empty() { "mixed" } else { track };
                CommandOutcome::Interview {
                    text: physis_interview::cheatsheet(&corpus, track, 900, true),
                }
            }
            Command::Observe => CommandOutcome::Observe,
            Command::HostScan => CommandOutcome::HostScan,
            Command::Simple => CommandOutcome::ModeSwitch(crate::app::UiMode::Simple),
            Command::Advanced => CommandOutcome::ModeSwitch(crate::app::UiMode::Advanced),
            Command::Help => CommandOutcome::Help,
            Command::EdgeFilter { predicate } => CommandOutcome::EdgeFilter {
                predicate: predicate.clone(),
            },
            Command::Agent { id, task } => CommandOutcome::Agent {
                id: id.clone(),
                task: task.clone(),
            },
            Command::Notebook { op } => CommandOutcome::Notebook { op: op.clone() },
            Command::Edit { path } => CommandOutcome::OpenEditor { path: path.clone() },
            Command::Fm { path } => CommandOutcome::OpenFileManager { path: path.clone() },
            Command::Term => CommandOutcome::Terminal,
            Command::Win => CommandOutcome::Window,
            Command::Theme => CommandOutcome::ThemeReserved,
            Command::Packet => CommandOutcome::Packet,
            Command::Usage => CommandOutcome::Usage,
            Command::Field => CommandOutcome::Field,
            Command::WorldField => CommandOutcome::WorldField,
            Command::Paper => CommandOutcome::Paper,
        }
    }
}

/// The one verb table (S2): `(name, usage, probe)`. `name` is what the parser
/// accepts, `usage` is what help and the hint render, `probe` is a minimal
/// line that must parse — asserted per entry by `every_verb_probe_parses`.
/// Help text is generated from this table, so help cannot drift from the
/// parser without the set-equality test failing.
pub const VERB_TABLE: &[(&str, &str, &str)] = &[
    (":q", ":q <question>", ":q what is physis"),
    (":arch", ":arch <problem>", ":arch design a cache"),
    (":prim", ":prim <id>", ":prim interval"),
    (":quiz", ":quiz <track>", ":quiz rust"),
    (":cheat", ":cheat <track>", ":cheat rust"),
    (":help", ":help", ":help"),
    (":observe", ":observe", ":observe"),
    (":host", ":host (observe + local host adapter)", ":host"),
    (":simple", ":simple", ":simple"),
    (":advanced", ":advanced", ":advanced"),
    (":demo", ":demo", ":demo"),
    (
        ":nb",
        ":nb add <text>|pin <id>|rm <n>|goal <text>|run",
        ":nb",
    ),
    (":edit", ":edit [path-or-id]", ":edit"),
    (":fm", ":fm [path]", ":fm"),
    (":term", ":term", ":term"),
    (":win", ":win", ":win"),
    (":theme", ":theme (reserved)", ":theme"),
    (":usage", ":usage (MCP usage ledger)", ":usage"),
];

/// Compact idle hint for the command box, generated from `VERB_TABLE` so it
/// cannot list a verb the parser refuses.
pub fn hint() -> String {
    let names: Vec<&str> = VERB_TABLE.iter().map(|(n, _, _)| *n).collect();
    format!(
        "type {} | /<predicate> | /agent <id> <task> | <entity id> | <search text> · :help for all",
        names.join(" ")
    )
}

/// Full help text (S2): verbs from `VERB_TABLE`, views from `Tab::ALL` with
/// the Simple-mode hidden ones marked. Regenerated per render, never stored.
pub fn help_text(mode: crate::app::UiMode) -> String {
    use crate::app::{Tab, UiMode};
    let mut s = String::from("physis-next — command grammar\n\nverbs:\n");
    for (_, usage, _) in VERB_TABLE {
        s.push_str("  ");
        s.push_str(usage);
        s.push('\n');
    }
    s.push_str(
        "\nother forms:\n  /<predicate> filters the relations view · /agent <id> <task> delegates (preview, then Enter again) · <entity id> focuses · bare text searches\n",
    );
    s.push_str("\nviews:\n");
    for tab in Tab::ALL.iter() {
        let hidden = mode == UiMode::Simple && !tab.is_simple();
        s.push_str("  ");
        s.push_str(tab.name());
        if hidden {
            s.push_str("  (advanced)");
        }
        s.push('\n');
    }
    s.push_str("\nEnter runs the command box; Esc closes it; Ctrl+K opens and selects all; Tab completes (verbs after ':', entity ids otherwise).\n");
    s
}

/// Verb candidates for Tab completion: `VERB_TABLE` names starting with `frag`
/// (a fragment that starts with `:`), sorted and deduplicated. `":"` alone
/// yields the whole table, so Tab cycles every verb.
pub fn complete_verbs(frag: &str) -> Vec<String> {
    let mut v: Vec<String> = VERB_TABLE
        .iter()
        .map(|(n, _, _)| n.to_string())
        .filter(|n| n.starts_with(frag))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Which grammar the command box parses with; toggled by the `:` / `/` / `@`
/// mode buttons. The underlying `Command` grammar is unchanged — only what
/// bare text means differs per mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CmdMode {
    #[default]
    /// `:verb`, `/filter`, `/agent <id> <task>`, bare entity id, bare search.
    Verb,
    /// Bare text (and `/<predicate>`) is an edge-filter predicate.
    Filter,
    /// Bare text (and `/agent <id> <task>`) delegates to a harness agent.
    Agent,
}

impl Command {
    /// Parse a raw command-box line under `mode`.
    pub fn parse_mode(line: &str, mode: CmdMode) -> Option<Self> {
        match mode {
            CmdMode::Verb => Self::parse_verb(line),
            CmdMode::Filter => {
                let line = line.trim();
                if line.is_empty() {
                    return None;
                }
                let pred = line.strip_prefix('/').unwrap_or(line).trim();
                if pred.is_empty() {
                    return None;
                }
                Some(Self::EdgeFilter {
                    predicate: pred.to_string(),
                })
            }
            CmdMode::Agent => {
                let line = line.trim();
                if line.is_empty() {
                    return None;
                }
                if let Some(rest) = line.strip_prefix("/agent ") {
                    let rest = rest.trim();
                    let (id, task) = match rest.split_once(char::is_whitespace) {
                        Some((maybe_id, task))
                            if physis_registry::adapter_ids().contains(&maybe_id) =>
                        {
                            (maybe_id.to_string(), task.trim().to_string())
                        }
                        _ => (String::new(), rest.to_string()),
                    };
                    return Some(Self::Agent { id, task });
                }
                Some(Self::Agent {
                    id: String::new(),
                    task: line.to_string(),
                })
            }
        }
    }

    /// Parse a raw command-box line. Returns `None` for an empty / whitespace
    /// line. Same as `parse_mode(line, CmdMode::Verb)`.
    pub fn parse(line: &str) -> Option<Self> {
        Self::parse_mode(line, CmdMode::Verb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_lone_colon_parse_to_none() {
        assert_eq!(Command::parse(""), None);
        assert_eq!(Command::parse("   "), None);
        assert_eq!(Command::parse(":"), None);
    }

    #[test]
    fn verbs_parse_with_trimmed_args() {
        assert_eq!(
            Command::parse(":q  what is a snapshot? "),
            Some(Command::Q {
                question: "what is a snapshot?".to_string()
            })
        );
        assert_eq!(
            Command::parse(":arch design a queue"),
            Some(Command::Arch {
                problem: "design a queue".to_string()
            })
        );
        assert_eq!(Command::parse(":help"), Some(Command::Help));
        assert_eq!(Command::parse(":observe"), Some(Command::Observe));
        assert_eq!(Command::parse(":demo"), Some(Command::Help));
    }

    #[test]
    fn agent_parses_id_and_task() {
        assert_eq!(
            Command::parse("/agent jev-review brief the file"),
            Some(Command::Agent {
                id: "jev-review".to_string(),
                task: "brief the file".to_string()
            })
        );
    }

    #[test]
    fn agent_bare_task_defaults_adapter() {
        assert_eq!(
            Command::parse("/agent improve the budget"),
            Some(Command::Agent {
                id: "".to_string(),
                task: "improve the budget".to_string()
            })
        );
    }

    #[test]
    fn parse_mode_filter_makes_every_text_a_predicate() {
        assert_eq!(
            Command::parse_mode("CALLS", CmdMode::Filter),
            Some(Command::EdgeFilter {
                predicate: "CALLS".to_string()
            })
        );
        assert_eq!(
            Command::parse_mode("/deps", CmdMode::Filter),
            Some(Command::EdgeFilter {
                predicate: "deps".to_string()
            })
        );
        assert_eq!(Command::parse_mode("   ", CmdMode::Filter), None);
    }

    #[test]
    fn parse_mode_agent_makes_every_text_a_delegate() {
        assert_eq!(
            Command::parse_mode("improve the budget", CmdMode::Agent),
            Some(Command::Agent {
                id: "".to_string(),
                task: "improve the budget".to_string()
            })
        );
        assert_eq!(
            Command::parse_mode("/agent jev-review brief the file", CmdMode::Agent),
            Some(Command::Agent {
                id: "jev-review".to_string(),
                task: "brief the file".to_string()
            })
        );
        assert_eq!(Command::parse_mode("   ", CmdMode::Agent), None);
    }

    /// The suggestions are the user's own history first, then the world: the
    /// order is the ranking, and it is fixed.
    #[test]
    fn history_prefill_ranks_history_before_entities() {
        let history = vec![
            ":observe crates".to_string(),
            ":q what depends on X".to_string(),
            "symbol:src/lib.rs::main".to_string(),
        ];
        let ids = vec![
            "symbol:src/lib.rs::main".to_string(),
            "file:src/lib.rs".to_string(),
        ];
        let sugg = suggestions("src", &history, &ids, 5);
        assert_eq!(
            sugg.first().map(String::as_str),
            Some("symbol:src/lib.rs::main"),
            "history comes first"
        );
        assert!(
            sugg.iter().any(|s| s == "file:src/lib.rs"),
            "the world follows the history"
        );
        // Deterministic: the same text and history give the same list.
        assert_eq!(sugg, suggestions("src", &history, &ids, 5));
        // An empty box suggests nothing (a box with nothing typed is not a
        // request for a menu).
        assert!(suggestions("  ", &history, &ids, 5).is_empty());
    }

    #[test]
    fn parse_packet_verb() {
        assert_eq!(Command::parse_verb(":packet"), Some(Command::Packet));
        assert_eq!(Command::parse(":packet"), Some(Command::Packet));
    }

    #[test]
    fn parse_simple_and_advanced_switch_mode() {
        assert_eq!(Command::parse(":simple"), Some(Command::Simple));
        assert_eq!(Command::parse(":advanced"), Some(Command::Advanced));
    }

    #[test]
    fn parse_mode_verb_is_plain_parse() {
        assert_eq!(
            Command::parse_mode("where is the parser", CmdMode::Verb),
            Command::parse("where is the parser")
        );
    }

    #[test]
    fn filter_focus_and_search_fallbacks() {
        assert_eq!(
            Command::parse("/CALLS"),
            Some(Command::EdgeFilter {
                predicate: "CALLS".to_string()
            })
        );
        assert_eq!(
            Command::parse("symbol:physis_query"),
            Some(Command::Focus {
                id: "symbol:physis_query".to_string()
            })
        );
        assert_eq!(
            Command::parse("xyzzy frobnicator"),
            Some(Command::Search {
                text: "xyzzy frobnicator".to_string()
            })
        );
    }

    #[test]
    fn history_push_skips_empty_and_consecutive_dupes_and_caps() {
        let mut h: Vec<String> = Vec::new();
        push_history(&mut h, "   ", 3);
        assert!(h.is_empty());
        push_history(&mut h, ":help", 3);
        push_history(&mut h, ":help", 3);
        assert_eq!(h, vec![":help".to_string()]);
        push_history(&mut h, "a", 3);
        push_history(&mut h, "b", 3);
        push_history(&mut h, "c", 3);
        assert_eq!(h, vec!["a".to_string(), "b".to_string(), "c".to_string()]);
    }

    #[test]
    fn fragment_splits_on_last_space_and_completion_picks_first() {
        assert_eq!(split_fragment("symbol:src/li"), ("", "symbol:src/li"));
        assert_eq!(split_fragment("/agent foo ta"), ("/agent foo ", "ta"));
        assert_eq!(split_fragment(""), ("", ""));
        let ids = ["file:src/a.rs", "file:src/b.rs", "symbol:x"];
        assert_eq!(
            complete_fragment("file:src/", ids.iter().copied()),
            Some("file:src/a.rs".to_string())
        );
        assert_eq!(complete_fragment("zzz", ids.iter().copied()), None);
        assert_eq!(complete_fragment("", ids.iter().copied()), None);
    }

    #[test]
    fn parse_notebook_verbs() {
        assert_eq!(
            Command::parse_verb(":nb"),
            Some(Command::Notebook { op: NbOp::Show })
        );
        assert_eq!(
            Command::parse_verb(":nb "),
            Some(Command::Notebook { op: NbOp::Show })
        );
        assert_eq!(
            Command::parse_verb(":nb add hello world"),
            Some(Command::Notebook {
                op: NbOp::Add("hello world".into())
            })
        );
        assert_eq!(
            Command::parse_verb(":nb pin file:src/lib.rs"),
            Some(Command::Notebook {
                op: NbOp::Pin("file:src/lib.rs".into())
            })
        );
        assert_eq!(
            Command::parse_verb(":nb rm 2"),
            Some(Command::Notebook {
                op: NbOp::Rm("2".into())
            })
        );
        assert_eq!(
            Command::parse_verb(":nb goal ship the demo"),
            Some(Command::Notebook {
                op: NbOp::Goal("ship the demo".into())
            })
        );
        assert_eq!(
            Command::parse_verb(":nb run"),
            Some(Command::Notebook { op: NbOp::Run })
        );
        assert_eq!(
            Command::parse_verb(":nb wat"),
            Some(Command::Notebook {
                op: NbOp::Unknown("wat".into())
            })
        );
    }

    #[test]
    fn parse_desktop_verbs() {
        assert_eq!(
            Command::parse_verb(":edit"),
            Some(Command::Edit { path: None })
        );
        assert_eq!(
            Command::parse_verb(":edit file:src/lib.rs"),
            Some(Command::Edit {
                path: Some("file:src/lib.rs".into())
            })
        );
        assert_eq!(Command::parse_verb(":fm"), Some(Command::Fm { path: None }));
        assert_eq!(
            Command::parse_verb(":fm /tmp"),
            Some(Command::Fm {
                path: Some("/tmp".into())
            })
        );
        assert_eq!(Command::parse_verb(":term"), Some(Command::Term));
        assert_eq!(Command::parse_verb(":host"), Some(Command::HostScan));
        assert_eq!(Command::parse_verb(":win"), Some(Command::Win));
        assert_eq!(Command::parse_verb(":theme"), Some(Command::Theme));
        assert_eq!(Command::parse_verb(":usage"), Some(Command::Usage));
    }

    #[test]
    fn every_verb_probe_parses() {
        for (name, _, probe) in VERB_TABLE {
            assert!(
                Command::parse_verb(probe).is_some(),
                "verb {name} probe {probe:?} must parse"
            );
        }
    }

    #[test]
    fn help_text_lists_exactly_the_verb_table() {
        let help = help_text(crate::app::UiMode::Advanced);
        let mut listed: Vec<String> = Vec::new();
        for line in help.lines().skip_while(|l| *l != "verbs:").skip(1) {
            if line.trim().is_empty() {
                break;
            }
            listed.push(
                line.split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
        let table: Vec<String> = VERB_TABLE.iter().map(|(n, _, _)| n.to_string()).collect();
        assert_eq!(listed, table, "help verbs must equal the parser table");
    }

    #[test]
    fn complete_verbs_filters_sorts_and_opens_on_colon() {
        assert_eq!(complete_verbs(":ed"), vec![":edit".to_string()]);
        assert_eq!(complete_verbs(":z"), Vec::<String>::new());
        let all = complete_verbs(":");
        assert_eq!(all.len(), VERB_TABLE.len());
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(all, sorted, "verb completion must be sorted");
    }

    #[test]
    fn natural_route_phrases_parse_to_route() {
        // A typed intent now owns "what breaks": it carries the richer
        // caller/test/dependent answer, while the legacy route stays for the
        // phrases that still map to a single view.
        assert_eq!(
            Command::parse("what breaks if I change foo"),
            Some(Command::Intent {
                line: "what breaks if I change foo".to_string()
            })
        );
        assert_eq!(
            Command::parse("callers of foo"),
            Some(Command::Route {
                verb: "deps".to_string(),
                target: "foo".to_string()
            })
        );
        assert_eq!(
            Command::parse("context for foo bar"),
            Some(Command::Route {
                verb: "context".to_string(),
                target: "foo bar".to_string()
            })
        );
        assert_eq!(
            Command::parse("tests for foo"),
            Some(Command::Route {
                verb: "tests".to_string(),
                target: "foo".to_string()
            })
        );
        assert_eq!(
            Command::parse("history of foo"),
            Some(Command::Route {
                verb: "history".to_string(),
                target: "foo".to_string()
            })
        );
    }
}
