//! Render arms: one free function per tab, bodies moved verbatim from
//! main.rs lines 558–866. Each takes `&Hud` and renders into `area`.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::symbols::Marker;
use ratatui::text::Line;
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine, Points};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Row, Table};
use ratatui::Frame;

use physis_hud_module::HudModule;

use crate::app::{self, reason_text, Hud, DIM};
use crate::theme;
// `EntityLens` is reached through `crate::app` for the `entity:` snapshot;
// the interactive Relations pane now renders `graph_rows` instead, so that a
// visible row and a cursor-indexed row are the same row.
use crate::textbox;
use physis_notebook as notebook;

/// Loop pane (tab 22): the bitemporal loop for the focused object — effective
/// values, the rows that produced them, downstream edges, cache economics.
/// The body is `app::loop_report`, the same text `--snapshot --view=loop`
/// prints, so pane and snapshot cannot drift.
/// One line naming where the workbench is: workspace, tab, focus and lens.
/// Pure, so the line is testable without a terminal and cannot drift from what
/// the panes actually show.
pub fn ribbon_line(workspace: &str, tab: &str, focus: Option<&str>, lens: &str) -> String {
    format!(
        " {workspace}  │  {tab}  │  focus: {}  │  lens: {lens}",
        focus.unwrap_or("none")
    )
}

pub(crate) fn render_loop_pane(hud: &Hud, area: Rect, f: &mut Frame) {
    let text = app::loop_report(hud, None, None);
    let title = hud
        .focus
        .current
        .as_ref()
        .map(|id| format!("loop · {}", id.0))
        .unwrap_or_else(|| "loop · no focus".to_string());
    let body: Vec<Line> = text.lines().map(|l| Line::from(l.to_string())).collect();
    f.render_widget(
        Paragraph::new(body)
            .block(Block::default().borders(Borders::ALL).title(title))
            .wrap(ratatui::widgets::Wrap { trim: false }),
        area,
    );
}

/// Agent activity (tab 24): a bounded stream of the existing handoff
/// lifecycle. The pane renders state the lifecycle methods already
/// recorded — it never launches an agent and never writes the world.
pub fn render_agent(hud: &Hud, area: Rect, f: &mut Frame) {
    let state = hud.agent_progress().unwrap_or_else(|| "idle".to_string());
    let title = format!(
        "agent · {} line(s) · j/k scroll · g/G jump · {state}",
        hud.agent_lines.len()
    );
    let lines: Vec<Line> = hud
        .agent_lines
        .iter()
        .skip(hud.agent_scroll)
        .map(|line| Line::from(line.as_str()))
        .collect();
    f.render_widget(
        Paragraph::new(lines)
            .wrap(ratatui::widgets::Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

/// Render the world graph pane (S4 left pane, S10 navigable). Rows are the
/// focused object's incident edges (or the graph head when nothing is
/// focused); `j`/`k` move the cursor and Enter focuses the selected
/// neighbour — the pane feeds the one focus system instead of duplicating it.
pub fn render_graph(hud: &Hud, area: Rect, f: &mut Frame) {
    // `:graph <mode>` swaps in a read-only projection. It is explicit state,
    // so the default navigable list and its j/k/Enter contract stay untouched
    // until the operator asks for a different lens.
    if let Some(mode) = hud.graph_mode.as_deref() {
        let text = app::graph_view(hud, mode);
        let items: Vec<ListItem> = text
            .lines()
            .map(|line| {
                let style = if line.starts_with('→') {
                    Style::default().fg(theme::OK)
                } else if line.starts_with('←') {
                    Style::default().fg(theme::BAD)
                } else if line.starts_with('◈') {
                    Style::default().fg(theme::LINK)
                } else {
                    Style::default()
                };
                ListItem::new(line.to_string()).style(style)
            })
            .collect();
        let title = format!("graph · {mode} · read-only · :graph reset for live edges");
        f.render_widget(
            List::new(items).block(Block::default().borders(Borders::ALL).title(title)),
            area,
        );
        return;
    }
    // Shape layer, never an identity layer: Braille lines show the focused
    // neighbourhood while the text list below keeps every canonical id.
    // Gated on a real 80×24 terminal so a thin SSH pane keeps its rows.
    let room = (hud.graph_minimap || hud.ops_map)
        && f.size().width >= 80
        && f.size().height >= 24
        && area.width >= 40
        && area.height >= 14;
    let list_area = if room {
        let chunks = Layout::vertical([Constraint::Length(8), Constraint::Min(1)]).split(area);
        let ops = hud.ops_map;
        let shape = if ops {
            app::ops_shape(hud)
        } else {
            app::minimap_shape(hud)
        };
        let canvas = Canvas::default()
            .block(Block::default().borders(Borders::ALL).title(if ops {
                "ops constellation · shape only · :ops map off"
            } else {
                "minimap · shape only · :graph minimap off"
            }))
            .x_bounds([-1.0, 1.0])
            .y_bounds([-1.0, 1.0])
            .marker(Marker::Braille)
            .paint(|ctx| {
                for (x, y, outgoing) in shape.iter().skip(1) {
                    ctx.draw(&CanvasLine::new(
                        0.0,
                        0.0,
                        *x,
                        *y,
                        if *outgoing { theme::OK } else { theme::BAD },
                    ));
                }
                let coords: Vec<(f64, f64)> = shape.iter().map(|(x, y, _)| (*x, *y)).collect();
                ctx.draw(&Points {
                    coords: &coords,
                    color: theme::LINK,
                });
            });
        f.render_widget(canvas, chunks[0]);
        chunks[1]
    } else {
        area
    };
    let all = app::graph_rows(hud, 30);
    // `↑`/`↓` is advertised in the footer and every sibling pane honours
    // `hud.scroll`; the graph pane ignored it, so on the same tab the left
    // pane and the right pane scrolled independently — or not at all.
    let sel = hud.graph_sel.min(all.len().saturating_sub(1));
    let visible = all.len().min(30);
    let start = hud.scroll.min(visible.saturating_sub(1));
    let rows = &all[start..visible];
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            // Same notation the entity lens uses: a direction arrow, the
            // predicate, then the neighbour. The graph pane used `--` / `<-`
            // while the Relations lens used `→` / `←` for the same
            // neighbourhood, so the two panes of one tab disagreed.
            let arrow = if r.outgoing { "→" } else { "←" };
            let other = app::mid_trunc(&r.other, 36);
            let line = format!("{arrow}{} {} · {}", r.predicate, other, r.label);
            // Direction is semantic: green for outgoing, red for incoming,
            // with the accent reserved for the row under the cursor. The
            // report lens below uses the same three colours.
            let style = if start + i == sel && hud.tab == 8 {
                Style::default().fg(theme::ACCENT)
            } else if r.outgoing {
                Style::default().fg(theme::OK)
            } else {
                Style::default().fg(theme::BAD)
            };
            ListItem::new(line).style(style)
        })
        .collect();
    let center = hud
        .focus
        .current
        .as_ref()
        .map(|e| e.0.as_str())
        .unwrap_or("none — graph head");
    // Report the count the pane is actually showing, which is the filtered
    // count when a filter is set — not the unfiltered total.
    let shown = app::filtered_edge_count(hud);
    let filter_note = match hud.edge_filter.as_deref() {
        Some(f) => format!(" · filter {f}"),
        None => String::new(),
    };
    let title = format!(
        "graph · {center} · {shown} edges{filter_note} · {} entities{}",
        hud.rt.snap.entities.len(),
        if hud.tab == 8 { " · j/k + Enter" } else { "" },
    );
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(title)),
        list_area,
    );
}

/// Render the LEFT region: where this object came from.
///
/// Two things live here, in the order the user asks for them. The
/// *breadcrumb* is containment, read root-first — the spatial position. Then
/// the *trail* is where focus has been, most recent first — the history.
///
/// Breadcrumb components are the navigable form of the trail idea: the
/// innermost entry is the focus itself, and every earlier entry is a container
/// that `p` can reach.
pub fn render_left(hud: &Hud, area: Rect, f: &mut Frame) {
    let mut lines: Vec<ListItem> = Vec::new();
    match hud.focus.current.clone() {
        None => {
            lines.push(ListItem::new("no focus — search or select an object"));
        }
        Some(id) => {
            let chain = crate::focus::breadcrumb_trail(&hud.rt.snap, &id, 8);
            for (i, node) in chain.iter().enumerate() {
                let label = hud
                    .rt
                    .snap
                    .entities
                    .get(&node.0)
                    .map(|e| e.label.clone())
                    .unwrap_or_else(|| node.0.clone());
                let is_focus = node == &id;
                let text = if is_focus {
                    format!("● {} · {}", app::mid_trunc(&node.0, 30), label)
                } else {
                    format!("  {} · {}", app::mid_trunc(&node.0, 30), label)
                };
                lines.push(ListItem::new(text).style(if is_focus {
                    Style::default().fg(theme::ACCENT)
                } else {
                    Style::default().fg(theme::MUTED)
                }));
                let _ = i;
            }
            let trail = hud.focus.trail();
            let ahead = hud.focus.forward_stack();
            if !trail.is_empty() || !ahead.is_empty() {
                lines.push(ListItem::new("─ trail ─".to_string()));
                for node in trail.iter().rev().take(6) {
                    lines.push(ListItem::new(format!(
                        "  ← {}",
                        app::mid_trunc(&node.0, 34)
                    )));
                }
                for node in ahead.iter().take(3) {
                    lines.push(ListItem::new(format!(
                        "  → {}",
                        app::mid_trunc(&node.0, 34)
                    )));
                }
                lines.push(
                    ListItem::new(format!(
                        "  {} back · {} ahead · p parent",
                        trail.len(),
                        ahead.len()
                    ))
                    .style(Style::default().fg(theme::MUTED)),
                );
            }
        }
    }
    f.render_widget(
        List::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title("← before / where from"),
        ),
        area,
    );
}

/// Render tabs 0–15 plus graph pane routing.
pub fn render(tab: usize, hud: &Hud, area: Rect, f: &mut Frame) {
    match tab {
        0 => render_overview(hud, area, f),
        1 => render_search(hud, area, f),
        2 => render_context(hud, area, f),
        3 => render_diff(hud, area, f),
        4 => render_tasks(hud, area, f),
        5 => render_history(hud, area, f),
        6 => render_architecture(hud, area, f),
        7 => render_invariants(hud, area, f),
        8 => render_relations(hud, area, f),
        9 => render_live(hud, area, f),
        10 => render_ontologies(hud, area, f),
        11 => render_tools(hud, area, f),
        12 => render_help(hud, area, f),
        13 => render_modules(hud, area, f),
        14 => render_settings(hud, area, f),
        15 => render_notebook(hud, area, f),
        16 => render_scale(hud, area, f),
        17 => {
            // The editor is `HudModule<()>`: it owns everything it
            // draws, so it needs no application state to render.
            HudModule::<()>::render(&hud.editor, &(), area, f)
        }
        18 => render_interview(hud, area, f),
        19 => HudModule::render(&hud.cognition, hud, area, f),
        20 => render_semantic(hud, area, f),
        21 => render_checks(hud, area, f),
        22 => render_loop_pane(hud, area, f),
        23 => render_control(hud, area, f),
        24 => render_agent(hud, area, f),
        25 => crate::animalarium::render(hud, area, f),
        _ => render_help_placeholder(hud, area, f),
    }
}

/// Interview lens (tab 18): the composed output on top, the navigable concept
/// neighbourhood below. `j`/`k` move the cursor, Enter descends into the
/// selected primitive — the corpus is walked like a graph, not read like a
/// document.
fn render_interview(hud: &Hud, area: Rect, f: &mut Frame) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
        .split(area);

    let title = format!(
        "interview · {} · {} tokens of corpus{}",
        hud.interview.title,
        hud.interview.corpus_tokens(),
        if hud.interview.ready() {
            ""
        } else {
            " · corpus missing"
        }
    );
    let body: Vec<Line> = match &hud.interview.output {
        Some(text) => text.lines().map(|l| Line::from(l.to_string())).collect(),
        None => vec![Line::from(format!(
            "{} — try :q <question> · :arch <problem> · :quiz <track> · :prim <id> · :related · :cheat <track>",
            hud.interview.status
        ))],
    };
    f.render_widget(
        Paragraph::new(body)
            .block(Block::default().borders(Borders::ALL).title(title))
            .wrap(ratatui::widgets::Wrap { trim: false }),
        rows[0],
    );

    let nodes: Vec<ListItem> = hud
        .interview
        .node_rows()
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let cursor = if i == hud.interview.sel { "›" } else { " " };
            ListItem::new(format!("{cursor} {r}"))
        })
        .collect();
    let pane = format!(
        "concept graph · {} neighbours · j/k + Enter · {}",
        nodes.len(),
        hud.interview.status
    );
    f.render_widget(
        List::new(nodes).block(Block::default().borders(Borders::ALL).title(pane)),
        rows[1],
    );
}

fn render_overview(hud: &Hud, area: Rect, f: &mut Frame) {
    let lines = hud.global_overview_lines();
    f.render_widget(
        Paragraph::new(lines.join("\n"))
            .wrap(ratatui::widgets::Wrap { trim: false })
            .scroll((hud.scroll.min(u16::MAX as usize) as u16, 0))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .padding(ratatui::widgets::Padding::right(1))
                    .title("global overview"),
            ),
        area,
    );
}

fn render_search(hud: &Hud, area: Rect, f: &mut Frame) {
    let sugg = textbox::suggestions(&hud.search_query);
    // The magic box is a real input widget when the pane has room: typed text,
    // caret at the exact char position, status and a bounded suggestion line.
    // Narrow SSH panes keep the old single-pane layout with the status in the
    // title, so no results row is lost.
    let room = area.height >= 9 && area.width >= 40;
    let (input_area, list_area) = if room {
        let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).split(area);
        (Some(chunks[0]), chunks[1])
    } else {
        (None, area)
    };
    if let Some(input) = input_area {
        let chars: Vec<char> = hud.search_query.chars().collect();
        let pos = hud.input_cursor.min(chars.len());
        let before: String = chars[..pos].iter().collect();
        let after: String = chars[pos..].iter().collect();
        let caret = if hud.input_active { "█" } else { "" };
        let status: String = hud
            .magic_status
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(60)
            .collect();
        let hint = if sugg.is_empty() {
            "enter: run · esc: cancel".to_string()
        } else {
            format!(
                " · try: {}",
                sugg.iter().take(4).cloned().collect::<Vec<_>>().join(" ")
            )
        };
        f.render_widget(
            Paragraph::new(vec![
                Line::from(format!("> {before}{caret}{after}")),
                Line::from(format!("  {status}{hint}")),
            ])
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("magic input · text · :verb · /agent · /filter"),
            ),
            input,
        );
    }

    let mut items: Vec<ListItem> = Vec::new();
    if let Some(answer) = &hud.notebook_answer {
        items.push(ListItem::new(format!("ANSWER: {answer}")));
        if let Some(note) = &hud.notebook_note {
            items.push(ListItem::new(format!("note: {note}")));
        }
        items.push(ListItem::new(String::new()));
    }
    let results = hud
        .search_results
        .iter()
        .map(|r| ListItem::new(format!("{:.2} {}", r.score, r.entity_id)))
        .chain(hud.search_results.iter().map(|r| {
            ListItem::new(format!(
                "    {}...",
                r.snippet.chars().take(60).collect::<String>()
            ))
        }))
        .collect::<Vec<_>>();
    items.extend(results);
    let search_title = if room {
        "search results".to_string()
    } else {
        format!(
            "search (magic: text · :verb · /agent · /filter){}{}",
            hud.magic_status
                .as_deref()
                .map(|m| format!(" — {m}"))
                .unwrap_or_default(),
            if sugg.is_empty() {
                String::new()
            } else {
                format!(" · try: {}", sugg.join(" "))
            }
        )
    };
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(search_title)),
        list_area,
    );
}

fn render_context(hud: &Hud, area: Rect, f: &mut Frame) {
    if let Some(cc) = hud.compiled.as_ref() {
        let s = &cc.stats;
        let bar_w = 24usize;
        let filled = (s.utilization * bar_w as f32).round() as usize;
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled));
        let mut lines = Vec::new();
        let focus_label = hud
            .focus
            .current
            .as_ref()
            .map(|e| e.0.clone())
            .unwrap_or_else(|| cc.query.clone());
        lines.push(format!(
            "FOCUS: {focus_label}  (lens: {} · trail {} · +/- budget · Enter recompile)",
            hud.focus.lens.label(),
            hud.focus.trail_len()
        ));
        lines.push(format!(
            "BUDGET {} tok (hard) · selected {} / {} tok · {:.1}% used",
            s.budget,
            s.selected_tokens,
            s.budget,
            s.utilization * 100.0
        ));
        lines.push(format!("[{bar}]"));
        lines.push(format!(
            "candidates {} obj / {} tok · selected {} · dropped {} tok ({:.1}% removed)",
            s.candidate_objects,
            s.candidate_tokens,
            s.selected_objects,
            s.dropped_tokens,
            s.reduction_pct * 100.0
        ));
        lines.push(format!(
            "strategies: {} · duplicates: {} · truncated: {}",
            s.strategies.join(" + "),
            s.duplicate_objects,
            s.truncated
        ));
        if s.pattern_candidates > 0 || s.cache_hits > 0 {
            lines.push(format!(
                "patterns: {} candidates, {} certified · cache: {} hits, {} invalidated",
                s.pattern_candidates, s.pattern_certified, s.cache_hits, s.cache_invalidated
            ));
        }
        lines.push(format!(
            "embedder: {} (semantic: {}) — retrieval reduction, not cost saving",
            cc.embedder_label, cc.embedder_semantic
        ));
        lines.push(String::new());
        lines.push("SELECTED (with receipts)".to_string());
        for c in cc.candidates.iter().filter(|c| c.selected).take(12) {
            lines.push(format!("  [{}] {} — {}", c.kind, c.id, reason_text(c)));
        }
        let dropped: Vec<_> = cc
            .candidates
            .iter()
            .filter(|c| !c.selected)
            .take(6)
            .collect();
        if !dropped.is_empty() {
            lines.push("DROPPED (why excluded)".to_string());
            for c in dropped {
                lines.push(format!("  [{}] {} — {}", c.kind, c.id, reason_text(c)));
            }
        }
        f.render_widget(
            Paragraph::new(lines.join("\n")).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("context · token economy"),
            ),
            area,
        );
    } else {
        let packet: std::borrow::Cow<'_, physis_query::ContextPacket> =
            match hud.context_packet.as_ref() {
                Some(p) => std::borrow::Cow::Borrowed(p),
                None => std::borrow::Cow::Owned(physis_query::ContextPacket {
                    object: hud.context_query.clone(),
                    // The fallback is empty by construction: future packet
                    // fields must not break this initializer (audit
                    // 2026-11-19 — governing_docs and import_walk each broke
                    // it in turn while CI was dark).
                    ..Default::default()
                }),
            };
        let fmt = |items: &[String]| {
            if items.is_empty() {
                vec!["(none)".into()]
            } else {
                items.to_vec()
            }
        };
        let mut lines = Vec::new();
        lines.push(format!("OBJECT: {}", packet.object));
        lines.push(format!("PURPOSE: {}", packet.purpose));
        // The document's own text, before the structural sections: on a document
        // those sections are all empty, so this is the answer rather than a
        // pointer to one.
        if !packet.document.is_empty() {
            lines.push("DOCUMENT:".to_string());
            lines.extend(packet.document.iter().cloned());
        }
        lines.push("DEFINED IN:".to_string());
        lines.extend(
            fmt(&packet.defined_in)
                .into_iter()
                .map(|s| format!("  {s}")),
        );
        lines.push("DEPENDS ON:".to_string());
        lines.extend(
            fmt(&packet.depends_on)
                .into_iter()
                .map(|s| format!("  {s}")),
        );
        lines.push("USED BY:".to_string());
        lines.extend(fmt(&packet.used_by).into_iter().map(|s| format!("  {s}")));
        lines.push(format!(
            "BUDGET: {} tokens ({} shown, truncated: {})",
            packet.budget, packet.tokens, packet.truncated
        ));
        f.render_widget(
            Paragraph::new(lines.join("\n")).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("context packet"),
            ),
            area,
        );
    }
}

fn render_diff(hud: &Hud, area: Rect, f: &mut Frame) {
    let stat = hud
        .diff_stat_cache
        .clone()
        .unwrap_or_else(|| "(no diff)".into());
    let lines = [
        format!("FROM: {}", hud.diff_from),
        format!("TO: {}", hud.diff_to),
        format!("STAT: {stat}"),
    ];
    f.render_widget(
        Paragraph::new(lines.join("\n"))
            .block(Block::default().borders(Borders::ALL).title("diff")),
        area,
    );
}

fn render_tasks(hud: &Hud, area: Rect, f: &mut Frame) {
    let items: Vec<ListItem> = hud
        .task_list
        .iter()
        .map(|t| ListItem::new(format!("task: {}", t)))
        .collect();
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title("tasks")),
        area,
    );
}

fn render_history(hud: &Hud, area: Rect, f: &mut Frame) {
    let items: Vec<ListItem> = hud
        .rt
        .snap
        .observations
        .iter()
        .rev()
        .skip(hud.scroll)
        .take(100)
        .map(|o| {
            let line = format!("#{} [{}] {}", o.seq, o.source.0, o.subject);
            ListItem::new(wrap_cell(&line, list_width(area.width), "    "))
        })
        .collect();
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(format!(
            "history ({}) ↑/↓ scroll",
            hud.rt.snap.observations.len()
        ))),
        area,
    );
}

fn render_architecture(hud: &Hud, area: Rect, f: &mut Frame) {
    let arch = hud.architecture();
    let txt = format!(
        "packages: {}\nmodules: {}\nsymbols: {}\ntests: {}\nentities: {}\nrelations: {}\nobservations: {}",
        arch.packages.len(), arch.modules, arch.symbols, arch.tests,
        arch.entities, arch.relations, arch.observations,
    );
    f.render_widget(
        Paragraph::new(txt).block(Block::default().borders(Borders::ALL).title("architecture")),
        area,
    );
}

fn render_invariants(hud: &Hud, area: Rect, f: &mut Frame) {
    let items: Vec<ListItem> = hud
        .invariants_report
        .iter()
        .map(|i| {
            let line = format!("{} = {} — {}", i.id, i.status, i.detail);
            ListItem::new(wrap_cell(&line, list_width(area.width), "    "))
        })
        .collect();
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title("invariants")),
        area,
    );
}

fn render_relations(hud: &Hud, area: Rect, f: &mut Frame) {
    let title = if hud.focus.current.is_some() {
        "relations (focused · j/k + Enter)"
    } else {
        "relations (raw · type f+id to focus)"
    };
    if hud.focus.current.is_some() {
        // Render the *same rows the cursor indexes* rather than a second,
        // independently-derived list.
        //
        // This pane and the graph pane sit side by side on the Relations tab,
        // and `j`/`k`/Enter drive `graph_rows`. Previously it rendered
        // `EntityLens::project` instead — a different derivation with its own
        // sort, dedup and row shape — so the right pane showed rows the cursor
        // could not reach. Worse, on a narrow or fullscreen terminal the graph
        // pane is not drawn at all, leaving this as the only surface while the
        // cursor still indexed the hidden one.
        let rows = app::graph_rows(hud, 100);
        let sel = hud.graph_sel.min(rows.len().saturating_sub(1));
        let items: Vec<ListItem> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let arrow = if r.outgoing { "→" } else { "←" };
                let other = app::mid_trunc(&r.other, 36);
                let line = format!("{arrow}{} {} · {}", r.predicate, other, r.label);
                if i == sel && hud.tab == 8 {
                    ListItem::new(line).style(Style::default().fg(theme::ACCENT))
                } else {
                    ListItem::new(line)
                }
            })
            .collect();
        let body: Vec<ListItem> = if rows.is_empty() {
            vec![ListItem::new(
                "(no edges match — `/` alone clears it; tokens are a relation verb and/or lang:<ext>, e.g. `/CALLS lang:ts`)",
            )]
        } else {
            items
        };
        f.render_widget(
            List::new(body).block(Block::default().borders(Borders::ALL).title(title)),
            area,
        );
    } else {
        let filter = hud.edge_filter.as_deref();
        let rows2: Vec<Row> = hud
            .rt
            .snap
            .edges
            .iter()
            .filter(|e| match filter {
                None => true,
                Some(f) => app::edge_matches(f, e),
            })
            .skip(hud.scroll)
            .take(100)
            .map(|e| {
                Row::new(vec![
                    e.source.0.clone(),
                    e.predicate.as_str().to_string(),
                    e.target.0.clone(),
                ])
            })
            .collect();
        f.render_widget(
            Table::new(
                rows2,
                [
                    Constraint::Percentage(33),
                    Constraint::Length(14),
                    Constraint::Percentage(33),
                ],
            )
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(match &hud.edge_filter {
                        // Report the filtered count, which is what the table
                        // now actually contains — the old title showed the
                        // unfiltered total next to an unfiltered table.
                        Some(f) => {
                            format!("relations (filter {f}) ({})", app::filtered_edge_count(hud))
                        }
                        None => format!("relations ({})", hud.rt.snap.edges.len()),
                    }),
            )
            .header(
                Row::new(vec!["source", "predicate", "target"]).style(Style::default().fg(DIM)),
            ),
            area,
        );
    }
}

fn render_live(hud: &Hud, area: Rect, f: &mut Frame) {
    let age = hud
        .observed_at
        .elapsed()
        .map(|d| format!("{}.{}s", d.as_secs(), d.subsec_millis() / 100))
        .unwrap_or_else(|_| "??".into());
    let title = format!(
        "live observe (rev {}) · {}s — r to refresh",
        hud.rt.snap.revision.as_deref().unwrap_or("uncommitted"),
        age,
    );
    let items: Vec<ListItem> = hud
        .rt
        .snap
        .observations
        .iter()
        .rev()
        .skip(hud.live_scroll)
        .take(50)
        .map(|o| {
            let line = format!("#{} [{}] {}", o.seq, o.source.0, o.subject);
            ListItem::new(wrap_cell(&line, list_width(area.width), "    "))
        })
        .collect();
    let footer = crate::app::live_footer(hud);
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
    f.render_widget(
        Paragraph::new(footer)
            .style(Style::default().fg(theme::MUTED))
            .block(Block::default().borders(Borders::NONE)),
        Rect::new(
            area.x,
            area.y + area.height.saturating_sub(1),
            area.width,
            1,
        ),
    );
}

fn render_ontologies(hud: &Hud, area: Rect, f: &mut Frame) {
    if let Some((revision, report)) = &hud.language_report {
        let title = if *revision == hud.rt.snap.observations.len() {
            "language · asserted / derived / gaps · not grounded"
        } else {
            "language · historical view: world changed; rerun :language"
        };
        f.render_widget(
            Paragraph::new(report.as_str())
                .scroll((hud.scroll.min(u16::MAX as usize) as u16, 0))
                .block(Block::default().borders(Borders::ALL).title(title)),
            area,
        );
        return;
    }
    if hud.epistemic_panel.is_some() || hud.has_epistemic() {
        f.render_widget(
            Paragraph::new(ontology_snapshot(hud))
                .wrap(ratatui::widgets::Wrap { trim: false })
                .scroll((hud.scroll.min(u16::MAX as usize) as u16, 0))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("ontology / epistemology"),
                ),
            area,
        );
        return;
    }
    let onto = hud.rt.ontology();
    let short_hash: String = onto.hash.chars().take(12).collect();
    let width = list_width(area.width);
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "{} · hash {}",
        onto.name,
        if short_hash.is_empty() {
            "—"
        } else {
            &short_hash
        }
    ));
    lines.push(format!(
        "{} entities · {} relations",
        onto.entities.len(),
        onto.relations.len()
    ));
    lines.push(String::new());
    for e in onto.entities.values() {
        lines.push(format!("{:<28} {:<16} {}", e.id, e.name, e.props.join(",")));
    }
    lines.push(String::new());
    for r in onto.relations.values() {
        lines.push(format!(
            "{:<28} {} -> {}  ({})",
            r.id, r.from, r.to, r.cardinality
        ));
    }
    let body = lines
        .iter()
        .map(|l| wrap_cell(l, width, "  "))
        .collect::<Vec<_>>()
        .join("\n");
    f.render_widget(
        Paragraph::new(body.as_str())
            .scroll((hud.scroll.min(u16::MAX as usize) as u16, 0))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("ontologies inspector"),
            ),
        area,
    );
}
pub(crate) fn ontology_snapshot(hud: &Hud) -> String {
    let ontology = hud.rt.ontology();
    let mut lines = vec![
        format!("ontology: {} · hash {}", ontology.name, ontology.hash),
        format!("ARISTOTELIAN CATEGORIES: {}", physis_interface::ARISTOTELIAN_CATEGORIES.join(" / ")),
        "SUBSTANCE / RELATION / QUALITY / QUANTITY / PLACE / TIME / POSITION / STATE / ACTION / PASSION".into(),
        "Assertions are not certified truth. Evidence citations name observations.".into(),
        "".into(),
    ];
    if let Some(report) = &hud.epistemic_panel {
        lines.push(report.clone());
    } else {
        let claims = hud
            .rt
            .snap
            .observations
            .iter()
            .rev()
            .filter(|o| o.source.0 == "epistemic")
            .take(24);
        let mut count = 0;
        for obs in claims {
            if let Ok(c) = serde_json::from_str::<physis_interface::Claim>(&obs.body) {
                lines.push(format!(
                    "#{} {} [{}] via {}",
                    obs.seq,
                    c.statement(),
                    c.predicate.category(),
                    c.source
                ));
                count += 1;
            }
        }
        if count == 0 {
            lines.push("No recorded claims; physis jarvis assert A | is_a | B".into());
        }
        lines.push("HUD: :verify A | is_a | B · :sort Inbox (preview) · :edit focused file".into());
    }
    lines.join("\n")
}

fn render_tools(hud: &Hud, area: Rect, f: &mut Frame) {
    let _ = hud; // tab 11 is static
    let items: Vec<ListItem> = physis_agent::TOOLS
        .iter()
        .map(|(name, desc)| {
            let line = format!("{} — {}", name, desc);
            ListItem::new(wrap_cell(&line, list_width(area.width), "    "))
        })
        .collect();
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title("tools")),
        area,
    );
}

fn render_help(hud: &Hud, area: Rect, f: &mut Frame) {
    let _ = hud;
    f.render_widget(
        Paragraph::new(
            "HUD — physis-next diagnostic front door\n\n  NEXT   :edit file · :tests related\n         :deps/:context lens · :nb pin\n  Graph  :graph <mode> neighbors|kinds\n         predicates|hubs|crates|timeline\n         isolated|all|reset\n         :graph path <from> <to>\n         :graph jump <exact-id> (no fuzzy)\n         :graph minimap on|off · shape only\n  Ops    :ops map on|off · Braille constellation\n         :ops index · all exposed verbs\n  Keys   1-9,0 tabs · Enter act · l lens\n         f clear · q quit · Ctrl-K palette\n  Agent  /agent <id> <task> async\n         Esc cancels · bound 60s local/900s remote\n  Palette empty box: top-20 focus ids + verbs",
        )
        .block(Block::default().borders(Borders::ALL).title("help")),
        area,
    );
}

fn render_modules(hud: &Hud, area: Rect, f: &mut Frame) {
    let mods: Vec<_> = hud.rt.registry().modules().collect();
    let items: Vec<ListItem> = mods
        .iter()
        .map(|m| {
            let live = if matches!(m.status, physis_registry::ModuleStatus::Available) {
                "•"
            } else {
                "o"
            };
            let line = format!("[{live}] {} — {} ({:?})", m.name, m.id, m.status);
            ListItem::new(wrap_cell(&line, list_width(area.width), "    "))
        })
        .collect();
    f.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("modules ({})", mods.len())),
        ),
        area,
    );
}

/// Control (tab 23): the read-only loop projection. One source of truth with
/// `physis control`; this pane only draws it.
fn render_control(hud: &Hud, area: Rect, f: &mut Frame) {
    // Cached in the Hud: first draw and `r` rebuild it, a redraw does not.
    let status = hud.control_status();
    let lab = hud.lab_view();
    let mut body = format!(
        "queue: {} total · {} running · {} todo · {} done · {} blocked\n",
        status.queue.total,
        status.queue.running,
        status.queue.todo,
        status.queue.done,
        status.queue.blocked,
    );
    body.push_str(&format!(
        "gate:  {} PASS · {} FAIL · {} UNVERIFIABLE   (queue done is not evidence)\n",
        status.verdicts.pass, status.verdicts.fail, status.verdicts.unverifiable,
    ));
    for failure in status.failures.iter().take(5) {
        body.push_str(&format!("  FAIL {}: {}\n", failure.card, failure.why));
    }
    body.push_str(&format!(
        "receipt: {}\n",
        status.receipt.as_deref().unwrap_or("(none)")
    ));
    if status.blockers.is_empty() {
        body.push_str("blocked: none recorded\n");
    } else {
        body.push_str(&format!("blocked: {}\n", status.blockers.join(", ")));
    }
    let next = physis_control::brief::next_action(&status, &lab);
    body.push_str(&format!("next: {next}\n"));
    if status.events.is_empty() {
        body.push_str("events: none recorded\n");
    } else {
        body.push_str("events:\n");
        for event in &status.events {
            let tick = event.tick.map(|t| format!("t{t} ")).unwrap_or_default();
            let why = event
                .why
                .as_deref()
                .map(|w| format!("  — {w}"))
                .unwrap_or_default();
            body.push_str(&format!("  {tick}{} {}{why}\n", event.stage, event.outcome));
        }
    }
    let aoe = hud.aoe_view();
    if !aoe.installed {
        body.push_str(&format!(
            "aoe: not installed — {}\n",
            aoe.error.as_deref().unwrap_or("(no reason recorded)")
        ));
    } else if let Some(error) = &aoe.error {
        body.push_str(&format!("aoe: unreadable — {error}\n"));
    } else {
        body.push_str(&format!("aoe: {} session(s)\n", aoe.sessions.len()));
        for s in aoe.sessions.iter().take(8) {
            body.push_str(&format!(
                "  {} [{}] {} · {} · {}\n",
                s.id,
                s.tool,
                s.state,
                s.branch.as_deref().unwrap_or("-"),
                s.worktree.as_deref().unwrap_or("-"),
            ));
        }
        if aoe.sessions.len() > 8 {
            body.push_str(&format!("  … {} more\n", aoe.sessions.len() - 8));
        }
    }
    body.push_str(&format!(
        "findings: {} · {} pass · {} fail\n",
        lab.findings_total, lab.findings_pass, lab.findings_fail
    ));
    for finding in &lab.newest {
        let verdict = if finding.exit_code == 0 {
            "PASS".to_string()
        } else {
            format!("FAIL({})", finding.exit_code)
        };
        body.push_str(&format!(
            "  {} {} {} {:.1}s\n",
            finding.ts, finding.id, verdict, finding.duration_secs
        ));
    }
    let aos = hud.aos_view();
    if aos.available {
        let accepted = aos.verdicts.iter().filter(|v| v.accepted).count();
        body.push_str(&format!(
            "aos: {} goal(s) · {} accepted · {} rejected\n",
            aos.goals.len(),
            accepted,
            aos.verdicts.len() - accepted,
        ));
        for goal in aos.goals.iter().take(3) {
            body.push_str(&format!(
                "  {} {} {}/{}\n",
                goal.id, goal.status, goal.tasks_done, goal.tasks_total
            ));
        }
        for verdict in aos.verdicts.iter().take(2) {
            let reason = verdict
                .rejections
                .first()
                .map(String::as_str)
                .unwrap_or("-");
            body.push_str(&format!(
                "  {} {} · {}\n",
                verdict.id,
                if verdict.accepted {
                    "accepted"
                } else {
                    "rejected"
                },
                reason,
            ));
        }
    } else {
        body.push_str("aos: no orchestrator state\n");
    }
    f.render_widget(
        Paragraph::new(body)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("control · ↑/↓ scroll · r refresh"),
            )
            .scroll((hud.scroll.min(u16::MAX as usize) as u16, 0)),
        area,
    );
}

fn render_settings(hud: &Hud, area: Rect, f: &mut Frame) {
    let base = hud.cfg_baseline.rows();
    let editing = hud.cfg_edit.as_ref();
    let draft_rows = hud.cfg_draft.rows();
    let mut items: Vec<ListItem> = Vec::with_capacity(draft_rows.len() + 1);
    for (i, (k, kind, v, env)) in draft_rows.iter().enumerate() {
        // Section header: rows from sys1_backend onward are "Intelligence".
        if *k == "sys1_backend" {
            items.push(ListItem::new(Line::styled(
                "Intelligence",
                Style::default().fg(theme::WARN),
            )));
        }
        let dirty = v != &base[i].2;
        let cursor = if i == hud.cfg_sel { "›" } else { " " };
        let mark = if dirty { "*" } else { " " };
        let value = match editing {
            Some(buf) if i == hud.cfg_sel => format!("{buf}_"),
            _ => v.clone(),
        };
        // Inline allowed values for enum-ish string fields (WO-1 table).
        let allowed = physis_config::allowed_values(k);
        let allowed_str = if allowed.is_empty() {
            String::new()
        } else {
            format!(" [{}]", allowed.join("|"))
        };
        // The fixed columns are kept when they fit, and dropped rather than
        // truncated when they do not: at 60 columns the env var was cut to
        // "PHYSIS_CFG_QUERY_LIMI", which is the one string on this row a person
        // would copy. Measured with tests/widths.rs.
        let kind_w = kind.to_string().len();
        let compact = list_width(area.width) < k.len() + kind_w + value.len() + env.len() + 12;
        let row = if compact {
            format!("{cursor}{mark} {k} = {value}{allowed_str}")
        } else {
            format!(
                "{cursor}{mark} {:<15} {:<5} {:<12}  {}{}",
                k, kind, value, env, allowed_str
            )
        };
        items.push(ListItem::new(wrap_cell(
            &row,
            list_width(area.width),
            "      ",
        )));
    }
    // A title wider than its block draws over the border and loses the key hints.
    let mut title = format!(
        "settings · {} · [e]dit [s]ave [r]eload [d]revert  (* = unsaved)",
        hud.cfg_status
    );
    let budget = (area.width as usize).saturating_sub(2);
    if title.chars().count() > budget {
        title = title
            .chars()
            .take(budget.saturating_sub(1))
            .collect::<String>()
            + "…";
    }
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

/// Usable text width inside a bordered list: two columns of border on each side.
/// Shared so a pane cannot quietly disagree with itself about how much room it
/// has.
fn list_width(area_width: u16) -> usize {
    (area_width as usize).saturating_sub(4)
}

/// Wrap a notebook cell to the pane width, indenting continuation lines.
///
/// ratatui truncates a `ListItem` that overflows its pane instead of wrapping it,
/// so at 60 columns a goal cell lost both its text and its target mid-word —
/// measured with `tests/widths.rs`, not assumed. Targets here are canonical ids
/// and paths, which are long by construction, so the pane wraps them itself:
/// break at a space when there is one, mid-token when there is not, and never
/// past `width` columns.
fn wrap_cell(text: &str, width: usize, indent: &str) -> String {
    // The indent is written outside the line buffer, so it has to come out of the
    // budget or every continuation line overruns by exactly its own width — which
    // is how "env_bounds.rs" lost its last two characters.
    let pad = indent.chars().count();
    let width = width.max(8).saturating_sub(pad).max(4);
    let mut out = String::new();
    for (p, para) in text.split('\n').enumerate() {
        if p > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        let mut line = String::new();
        let newline = |out: &mut String, line: &mut String| {
            out.push_str(line);
            out.push('\n');
            out.push_str(indent);
            line.clear();
        };
        for word in para.split(' ') {
            let mut rest: Vec<char> = word.chars().collect();
            while rest.len() > width {
                if !line.is_empty() {
                    newline(&mut out, &mut line);
                }
                let head: String = rest.drain(..width).collect();
                out.push_str(&head);
                out.push('\n');
                out.push_str(indent);
            }
            if rest.is_empty() {
                continue;
            }
            let gap = usize::from(!line.is_empty());
            if !line.is_empty() && line.chars().count() + gap + rest.len() > width {
                newline(&mut out, &mut line);
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(rest.iter());
        }
        out.push_str(&line);
    }
    out
}

fn render_notebook(hud: &Hud, area: Rect, f: &mut Frame) {
    let mut items: Vec<ListItem> = hud
        .nb
        .cells
        .iter()
        .enumerate()
        .map(|(i, cell)| {
            let cursor = if i == hud.nb_sel { "›" } else { " " };
            let mark = if hud.nb_marks.contains(&i) { "*" } else { " " };
            let live = match cell {
                notebook::Cell::Ref { id, observed, .. } => {
                    crate::app::ref_state(hud, observed.as_deref(), id)
                }
                _ => match cell.object_id() {
                    Some(id) => {
                        if hud.rt.snap.entities.contains_key(id) {
                            "●"
                        } else {
                            "stale"
                        }
                    }
                    None => "note",
                },
            };
            let text = match cell {
                notebook::Cell::Ref { id, note, .. } => format!(
                    "{id}{}",
                    note.as_deref()
                        .map(|n| format!("  — {n}"))
                        .unwrap_or_default()
                ),
                notebook::Cell::Note { text, .. } => text.clone(),
                notebook::Cell::Ask {
                    question, answer, ..
                } => {
                    format!("Q {question}  — {answer}")
                }
                notebook::Cell::Step { program, note } => format!(
                    "▶ {program}{}",
                    note.as_deref()
                        .map(|n| format!("  — {n}"))
                        .unwrap_or_default()
                ),
                notebook::Cell::Goal {
                    text,
                    target,
                    scope,
                } => {
                    // Goal text first, its target and scope on an indented line
                    // beneath: a target is a path or an id, and a long one used to
                    // run the cell off the pane.
                    let mut detail = String::new();
                    if let Some(t) = &target {
                        detail.push_str(&format!("→ {t}"));
                    }
                    if let Some(sc) = &scope {
                        detail.push_str(&format!(" [{sc}]"));
                    }
                    if detail.is_empty() {
                        format!("GOAL {text}")
                    } else {
                        format!("GOAL {text}\n    {detail}")
                    }
                }
            };
            // The state prefix eats into the same usable width.
            let avail =
                list_width(area.width).saturating_sub(cursor.len() + mark.len() + live.len() + 3);
            ListItem::new(format!(
                "{cursor}{mark}[{live}] {}",
                wrap_cell(&text, avail, "    ")
            ))
        })
        .collect();
    // Composition report (space marks two cells, `c` composes them). Rendered
    // as plain rows after the cells; it never changes cell indices or order.
    if let Some(r) = &hud.compose_report {
        let avail = list_width(area.width);
        items.push(ListItem::new(String::new()));
        items.push(ListItem::new(format!("— {} × {} —", r.a.label, r.b.label)));
        if r.same_object {
            items.push(ListItem::new(
                "same object: selection collapses to one identity",
            ));
        }
        if !r.shared_refs.is_empty() {
            items.push(ListItem::new(format!(
                "shared refs (graph): {}",
                r.shared_refs.join(", ")
            )));
        }
        if !r.lexical.shared.is_empty() {
            items.push(ListItem::new(format!(
                "shared terms (lexical): {}",
                r.lexical.shared.join(", ")
            )));
        }
        if !r.unresolved.is_empty() {
            items.push(ListItem::new(format!(
                "unresolved ids (not in world): {}",
                r.unresolved.join(", ")
            )));
        }
        for op in &r.ops {
            items.push(ListItem::new(format!(
                "  [{}] {}{} — {}",
                op.evidence.label(),
                op.id,
                if op.mutates { " (needs confirm)" } else { "" },
                wrap_cell(&op.detail, avail.saturating_sub(28), "      ")
            )));
        }
        if let Some(action) = hud.compose_pending {
            items.push(ListItem::new(format!(
                "press {action} again to confirm {action}"
            )));
        }
    }
    // A title wider than its block draws over the border, and the status line is
    // the part that grows. Keep it, truncated, rather than letting it clip.
    let budget = (area.width as usize).saturating_sub(20);
    let mut status: String = hud.nb_status.chars().take(budget).collect();
    if status.chars().count() < hud.nb_status.chars().count() {
        status.push('…');
    }
    let title = format!("notebook · {} cells · {status}", hud.nb.cells.len());
    f.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

/// S7 Scale view: the focused (or zoomed) object's scale. Renders the same
/// report the `scale:<id>` snapshot produces, so the screen and the CI frame
/// cannot disagree.
fn render_scale(hud: &Hud, area: Rect, f: &mut Frame) {
    let target = hud
        .scale_zoom
        .clone()
        .or_else(|| hud.focus.current.as_ref().map(|e| e.0.clone()));
    let mut body = match target {
        Some(id) => app::scale_report(hud, &id, 12),
        None => {
            let hint = "scale: no focus — search or select an object, then `l` cycles to this lens or `:zoom out`";
            wrap_cell(hint, list_width(area.width), "")
        }
    };
    // `:zoom in` with several children refuses to pick one and says "pick one
    // (no silent choice)" — but the list it built was never rendered anywhere,
    // so the choice it declined to make was one the user could not make either.
    // Show the candidates, with the cursor, and let Enter take one.
    if !hud.scale_children.is_empty() {
        body.push_str("\nCHILDREN — j/k + Enter to focus one\n");
        for (i, id) in hud.scale_children.iter().enumerate() {
            let marker = if i == hud.scale_sel { "›" } else { " " };
            let label = hud
                .rt
                .snap
                .entities
                .get(id)
                .map(|e| e.label.as_str())
                .unwrap_or(id.as_str());
            body.push_str(&format!("{marker} [{i}] {label}  ({id})\n"));
        }
    }
    let title = format!(
        "scale · lens {} · zoom {} · {} children",
        hud.focus.lens.label(),
        hud.scale_zoom.as_deref().unwrap_or("none"),
        hud.scale_children.len()
    );
    f.render_widget(
        Paragraph::new(body).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

/// Semantic lens (tab 20, reached by cycling `l`): the focused object's
/// relations classified by the use the reader intends, what that use excluded
/// and why, and the strongest verification word the machine can defend.
///
/// Both counts are printed on every frame. A lens that shows four rows and
/// stays silent about the nine it set aside is a narrower world pretending to be
/// the whole one.
fn render_semantic(hud: &Hud, area: Rect, f: &mut Frame) {
    use physis_runtime::facade::LensService;
    let mut body = match hud.focus.current.as_ref() {
        Some(id) => {
            // A symbol is usually read to learn what it does; anything else is
            // read to learn what it is part of. The pane states the role it used.
            let role = if hud.rt.snap.original_id(&id.0).starts_with("symbol:") {
                "behaviour"
            } else {
                "structure"
            };
            let lens = hud.rt.lens(&id.0, role, 12);
            let mut lines = lens.render(16);
            lines.extend(hud.rt.verify(&id.0).render());
            lines.join("\n")
        }
        None => wrap_cell(
            "semantic: no focus — search or select an object, then `l` cycles to this lens",
            list_width(area.width),
            "",
        ),
    };
    if hud.focus.current.is_some() {
        body.push_str(
            "\nrole: structure|dataflow|history|evidence|behaviour · `physis lens <id> --role <r>`",
        );
    }
    let title = format!(
        "semantic · lens {} · {}",
        hud.focus.lens.label(),
        hud.focus
            .current
            .as_ref()
            .map(|e| e.0.as_str())
            .unwrap_or("none")
    );
    f.render_widget(
        Paragraph::new(body).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

/// Tab 21: the typed layer's own verdict — violations the fold found against
/// the active ontology. Report-only by design: the edges stay in the world,
/// this pane is where a human sees them.
fn render_checks(hud: &Hud, area: Rect, f: &mut Frame) {
    let violations = &hud.rt.snap.contradictions;
    let total = violations.len();
    let width = list_width(area.width);
    let items: Vec<ListItem> = violations
        .iter()
        .skip(hud.scroll)
        .take(100)
        .map(|violation| {
            // `seq 0` means the fold synthesized the row (an inference
            // diagnostic), not that an observation asserted it. Saying every
            // row is observation-backed was false for exactly those rows
            // (ONT-07).
            let mark = if violation.seq == 0 {
                "inference diagnostic · "
            } else {
                ""
            };
            let line = format!(
                "{mark}{} · {} → {} · {} (#{})",
                violation.predicate,
                violation.source,
                violation.target,
                violation.reason,
                violation.seq
            );
            ListItem::new(wrap_cell(&line, width, "    "))
        })
        .collect();
    let mode = reasoning_label();
    let body = if total == 0 {
        // Zero violations is a real verdict only when the typed fold ran;
        // the mode is stated so "no rows" is never read as "nothing checked".
        vec![ListItem::new(format!(
            "no typed-relation violations — every folded edge fits the active ontology ({mode})"
        ))]
    } else if items.is_empty() {
        // Scrolled past the last row: an empty viewport, never agreement.
        vec![ListItem::new(format!(
            "no rows in view — {total} violation(s), scrolled past the end; ↑ scrolls back"
        ))]
    } else {
        items
    };
    f.render_widget(
        List::new(body).block(Block::default().borders(Borders::ALL).title(format!(
            "checks ({total}) ↑/↓ scroll · {mode} · #0 = inference diagnostic, not observation-backed"
        ))),
        area,
    );
}

fn reasoning_label() -> &'static str {
    if physis_query::REASONING_MODE == "reasoning=owl" {
        "reasoning: owl"
    } else {
        "reasoning: typed"
    }
}

fn render_help_placeholder(hud: &Hud, area: Rect, f: &mut Frame) {
    let _ = hud;
    f.render_widget(
        Paragraph::new(
            "1-9,0 tabs · ↑/↓ scroll · Enter act · q quit\n\
             NEXT  :edit file · :tests related · :deps lens · :nb pin\n\
             Full help: tab 12. Every pixel here comes from the same runtime\n\
             APIs as `physis query` — no privileged HUD path.",
        )
        .block(Block::default().borders(Borders::ALL).title("help")),
        area,
    );
}

#[cfg(test)]
mod ribbon_tests {
    use super::ribbon_line;

    #[test]
    fn ribbon_names_workspace_tab_focus_and_lens() {
        let line = ribbon_line("Development", "Context", Some("file:a.rs"), "deps");
        for part in ["Development", "Context", "file:a.rs", "deps"] {
            assert!(line.contains(part), "{part} missing from {line}");
        }
        let empty = ribbon_line("Development", "Overview", None, "graph");
        assert!(empty.contains("focus: none"), "{empty}");
    }
}
