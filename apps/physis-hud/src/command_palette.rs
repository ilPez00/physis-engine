//! Command palette (Ctrl-K): grouped, fuzzy-ranked, frecency-aware.
//!
//! The legacy `M` module palette stays untouched — its stable ordering is a
//! tested contract. This is a second, explicit surface: Ctrl-K opens a palette
//! over modules and verbs, with mode prefixes, matched-character highlights,
//! frecency tie-breaks, and disabled rows that say *why* they are disabled.
//! Nothing here executes a write verb: refused rows stay refused.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::Hud;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Route(&'static str),
    Verb(&'static str),
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub id: String,
    pub group: &'static str,
    pub prefix: &'static str,
    pub label: &'static str,
    pub action: Action,
    pub disabled: Option<&'static str>,
}

pub(crate) type Frecency = HashMap<String, (u32, u64)>;

/// One verb row: (id, group, prefix, label, action, disabled-reason).
///
/// A named alias because the tuple is six fields wide and clippy rejects the
/// inline type; the name also says what the columns mean at every use site.
type VerbRow = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Action,
    Option<&'static str>,
);

/// Stable catalogue: modules first (same order as `M`), then verb groups.
pub(crate) fn entries() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for id in crate::modules::palette_modules() {
        out.push(Entry {
            id: format!("module:{id}"),
            group: "navigate",
            prefix: "M",
            label: id,
            action: Action::Route(id),
            disabled: None,
        });
    }
    const VERBS: &[VerbRow] = &[
        (
            "graph:kinds",
            "view",
            ":",
            ":graph kinds",
            Action::Verb(":graph kinds"),
            None,
        ),
        (
            "graph:path",
            "view",
            ":",
            ":graph path <from-id> <to-id>",
            Action::Verb(":graph path "),
            None,
        ),
        (
            "graph:minimap",
            "view",
            ":",
            ":graph minimap on|off",
            Action::Verb(":graph minimap"),
            None,
        ),
        (
            "ops:map",
            "view",
            ":",
            ":ops map on|off",
            Action::Verb(":ops map"),
            None,
        ),
        (
            "ops:index",
            "view",
            ":",
            ":ops index",
            Action::Verb(":ops index"),
            None,
        ),
        (
            "graph:reset",
            "view",
            ":",
            ":graph reset",
            Action::Verb(":graph reset"),
            None,
        ),
        ("help", "view", ":", ":help", Action::Verb(":help"), None),
        (
            "agent",
            "act",
            "/",
            "/agent <task> (preview, then Enter)",
            Action::Verb("/agent "),
            None,
        ),
        (
            "filter",
            "act",
            "/",
            "/<predicate> filter graph edges",
            Action::Verb("/"),
            None,
        ),
        (
            "run",
            "refused",
            ":",
            ":run <cmd>",
            Action::Verb(":run "),
            Some("refused in HUD by design"),
        ),
        (
            "write",
            "refused",
            ":",
            ":write <id>",
            Action::Verb(":write "),
            Some("refused in HUD by design"),
        ),
        (
            "delete",
            "refused",
            ":",
            ":delete <id>",
            Action::Verb(":delete "),
            Some("refused in HUD by design"),
        ),
        (
            "execute",
            "refused",
            ":",
            ":execute <cmd>",
            Action::Verb(":execute "),
            Some("refused in HUD by design"),
        ),
    ];
    for (id, group, prefix, label, action, disabled) in VERBS {
        out.push(Entry {
            id: (*id).to_string(),
            group,
            prefix,
            label,
            action: *action,
            disabled: *disabled,
        });
    }
    out
}

/// Subsequence score. Word/prefix starts and runs score higher; `None` means
/// the query is not a subsequence, so the row is hidden. Deterministic: no
/// locale, no randomness, no store access.
pub(crate) fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.trim().to_ascii_lowercase().chars().collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let mut cursor = 0usize;
    let mut prev: Option<usize> = None;
    let mut score = 0i32;
    for (qi, ch) in q.iter().enumerate() {
        let mut hit = None;
        while cursor < t.len() {
            if t[cursor] == *ch {
                hit = Some(cursor);
                break;
            }
            cursor += 1;
        }
        let at = hit?;
        score += 1;
        if at == 0 || matches!(t.get(at.wrapping_sub(1)), Some(' ') | Some(':') | Some('/')) {
            score += 4;
        }
        if prev == Some(at.wrapping_sub(1)) {
            score += 3;
        }
        if qi == 0 && at == 0 {
            score += 5;
        }
        prev = Some(at);
        cursor = at + 1;
    }
    Some(score)
}

/// Uppercase the matched subsequence so hits are visible without adding a
/// second text style to the magic box. Non-matches keep their original case.
pub(crate) fn highlight(query: &str, text: &str) -> String {
    let q: Vec<char> = query.trim().to_ascii_lowercase().chars().collect();
    if q.is_empty() {
        return text.to_string();
    }
    let t: Vec<char> = text.chars().collect();
    let mut hit_positions = Vec::new();
    let mut cursor = 0usize;
    for ch in q {
        while cursor < t.len() && t[cursor].to_ascii_lowercase() != ch {
            cursor += 1;
        }
        if cursor >= t.len() {
            return text.to_string();
        }
        hit_positions.push(cursor);
        cursor += 1;
    }
    t.into_iter()
        .enumerate()
        .map(|(i, c)| {
            if hit_positions.contains(&i) {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

/// Ranked indices into `entries()`. Empty query keeps the stable catalogue
/// order; a non-empty query sorts by fuzzy score, then frecency (count and
/// last-use sequence), then catalogue index. That makes used commands rise
/// without making the default palette shuffle on every frame.
pub(crate) fn rank(all: &[Entry], query: &str, frecency: &Frecency) -> Vec<usize> {
    let mut scored: Vec<(i32, u32, u64, usize)> = Vec::new();
    for (i, e) in all.iter().enumerate() {
        let hay = format!("{} {} {}", e.prefix, e.group, e.label);
        if let Some(mut score) = fuzzy_score(query, &hay) {
            let (count, last) = frecency.get(&e.id).copied().unwrap_or((0, 0));
            if !query.trim().is_empty() {
                score += (count.min(9)) as i32;
            }
            scored.push((score, count, last, i));
        }
    }
    if query.trim().is_empty() {
        return scored.into_iter().map(|(_, _, _, i)| i).collect();
    }
    scored.sort_by(|a, b| (b.0, b.1, b.2).cmp(&(a.0, a.1, a.2)).then(a.3.cmp(&b.3)));
    scored.into_iter().map(|(_, _, _, i)| i).collect()
}

pub(crate) fn note_use(hud: &mut Hud, id: &str) {
    hud.cmd_use_seq = hud.cmd_use_seq.wrapping_add(1);
    let (count, _) = hud.cmd_frecency.get(id).copied().unwrap_or((0, 0));
    hud.cmd_frecency
        .insert(id.to_string(), (count.saturating_add(1), hud.cmd_use_seq));
}

/// Modal key handling for the palette. Returns true only when the key was
/// consumed, so an unhandled chord can still fall through to global bindings.
pub(crate) fn handle_key(hud: &mut Hud, k: KeyEvent) -> bool {
    if k.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    let all = entries();
    let ranked = rank(&all, &hud.cmd_palette_query, &hud.cmd_frecency);
    match k.code {
        KeyCode::Char(c) if !c.is_control() => {
            hud.cmd_palette_query.push(c);
            hud.cmd_palette_sel = 0;
            true
        }
        KeyCode::Backspace => {
            hud.cmd_palette_query.pop();
            hud.cmd_palette_sel = 0;
            true
        }
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Tab => {
            if !ranked.is_empty() {
                hud.cmd_palette_sel = (hud.cmd_palette_sel + 1).min(ranked.len() - 1);
            }
            true
        }
        KeyCode::Char('k') | KeyCode::Up | KeyCode::BackTab => {
            hud.cmd_palette_sel = hud.cmd_palette_sel.saturating_sub(1);
            true
        }
        KeyCode::Enter => {
            if let Some(&idx) = ranked.get(hud.cmd_palette_sel) {
                let e = &all[idx];
                if let Some(reason) = e.disabled {
                    hud.magic_status = Some(format!("command disabled: {reason} · Esc closes"));
                    return true;
                }
                note_use(hud, &e.id);
                match e.action {
                    Action::Route(id) => {
                        if let Some(tab) = crate::modules::module_to_tab(id) {
                            hud.tab = tab;
                            hud.scroll = 0;
                            hud.magic_status = Some(format!("switched to {id} (tab {tab})"));
                        }
                    }
                    Action::Verb(seed) => hud.open_input(seed),
                }
            }
            hud.cmd_palette = false;
            true
        }
        KeyCode::Esc => {
            hud.cmd_palette = false;
            hud.magic_status = Some("command palette closed".into());
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_keeps_the_stable_catalogue_order() {
        let all = entries();
        let ranked = rank(&all, "", &Frecency::new());
        assert_eq!(ranked.len(), all.len());
        assert_eq!(ranked.first().copied(), Some(0));
        assert_eq!(ranked.last().copied(), Some(all.len() - 1));
    }

    #[test]
    fn fuzzy_score_requires_a_subsequence_and_rewards_starts() {
        assert_eq!(fuzzy_score("gkm", "view :graph kinds"), None);
        let a = fuzzy_score("gk", "view :graph kinds").expect("subsequence");
        let b = fuzzy_score("gk", "x gk at end").expect("subsequence");
        assert!(
            a > b,
            "prefix/run hits should rank above scattered hits: {a} vs {b}"
        );
    }

    #[test]
    fn frecency_breaks_ties_for_used_commands() {
        let all = entries();
        let mut freq = Frecency::new();
        let idx = all
            .iter()
            .position(|e| e.id == "graph:reset")
            .expect("reset entry");
        freq.insert(all[idx].id.clone(), (5, 1));
        let ranked = rank(&all, ":graph reset", &freq);
        assert_eq!(ranked.first().copied(), Some(idx), "used command rises");
    }

    #[test]
    fn refused_verbs_are_present_with_a_reason_and_never_enabled() {
        let all = entries();
        for id in ["run", "write", "delete", "execute"] {
            let e = all.iter().find(|e| e.id == id).expect("refused entry");
            assert!(e.disabled.is_some(), "{id} must carry a reason");
            assert!(matches!(e.action, Action::Verb(_)));
        }
    }

    #[test]
    fn highlight_uppercases_only_matched_characters() {
        assert_eq!(highlight("gk", "graph kinds"), "Graph Kinds");
    }
}
