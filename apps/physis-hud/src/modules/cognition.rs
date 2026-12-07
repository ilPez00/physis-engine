//! Cognition module: execution traces, not hidden reasoning.
//!
//! Selecting a primitive opens its program; `e` edits via the editor path;
//! rerun compares old/new behavior. Snapshot views: `cognition` (telemetry +
//! how-to), `cognition:<line>` (full trace), `cognition:<line>:json` (machine
//! form), plus section shortcuts `cognition:candidates` / `cognition:evidence`
//! over the demo goal.
//!
//! The structured `CognitionTrace` (goal / selected / confidence / backend /
//! escalations / steps) is rendered field-by-field with ratatui styling —
//! confidence bands, red escalation, a green/red SELECTED — rather than as a flat
//! text dump. The data is the same the text renderer prints; only the casing
//! differs, so nothing is hidden.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::app::Hud;
use physis_hud_module::HudModule;
use physis_runtime::cognition::CognitionTrace;

/// Snapshot: telemetry + how to run a trace.
pub fn cognition_snapshot(hud: &Hud) -> String {
    let t = hud.rt.cognition_snapshot();
    let mut o = String::new();
    o.push_str("◈ cognition — execution traces, not hidden reasoning\n\n");
    o.push_str(&physis_runtime::cognition::render_cognition_telemetry(&t));
    o.push_str("\nRun one trace:\n  --snapshot --view='cognition:<textbox line>'\n");
    o.push_str(
        "Sections: --view='cognition:<line>:json' · cognition:candidates · cognition:evidence\n",
    );
    o.push_str("Verbs: callers X · state [of] X · cause A B · compare A B · check X · choose a,b · run X · remember X\n");
    o
}

/// Snapshot: full primitive execution trace for one view spec.
///
/// `arg` is the part after `cognition:` and accepts:
/// - `<line>` — the full text trace (unchanged behaviour);
/// - `<line>:json` — the trace as pretty JSON;
/// - `candidates` / `evidence` — one section of the trace for the demo goal
///   `change timeout handling without breaking callers`, for cheap CI checks.
pub fn cognition_trace_snapshot(rt: &physis_runtime::Runtime, arg: &str) -> String {
    const DEFAULT_LINE: &str = "change timeout handling without breaking callers";
    let (line, want): (&str, &str) = match arg {
        "candidates" | "evidence" => (DEFAULT_LINE, arg),
        other => match other.rsplit_once(':') {
            Some((l, fmt)) if matches!(fmt, "json" | "candidates" | "evidence") => (l, fmt),
            _ => (arg, "full"),
        },
    };
    let trace = rt.run_textbox_program(line, 10);
    match want {
        "json" => {
            serde_json::to_string_pretty(&trace).unwrap_or_else(|e| format!("json error: {e}"))
        }
        "candidates" => render_section("CANDIDATES", &trace.candidates, &trace.evidence),
        "evidence" => render_section("EVIDENCE", &[], &trace.evidence),
        _ => physis_runtime::cognition::render_primitive_trace(&trace),
    }
}

/// Render a section as plain text for `--snapshot` (CI-friendly, no colour).
fn render_section(title: &str, candidates: &[(String, f32)], evidence: &[String]) -> String {
    let mut o = String::new();
    o.push_str(&format!("{title}\n"));
    if title == "CANDIDATES" {
        if candidates.is_empty() {
            o.push_str("  (none)\n");
        } else {
            for (id, p) in candidates {
                o.push_str(&format!("  {id} — p={p:.3}\n"));
            }
        }
    } else if candidates.is_empty() && evidence.is_empty() {
        o.push_str("  (none)\n");
    } else {
        for e in evidence {
            o.push_str(&format!("  {e}\n"));
        }
    }
    o
}

/// Snapshot: one versioned primitive (`primitive:<id>`).
/// Reads the canonical store (`Runtime::primitive` over builtin defs +
/// `primitives.jsonl` edits); history via `primitive_history`.
pub fn primitive_snapshot(hud: &Hud, name: &str) -> String {
    match hud.rt.primitive(name) {
        Some(def) => {
            let hist = hud.rt.primitive_history(name);
            let mut o = format!(
                "◈ primitive:{name} edits={}\n\n{}\n",
                hist.len(),
                serde_json::to_string_pretty(&def).unwrap_or_default()
            );
            o.push_str("HISTORY (seq · at · actor · note)\n");
            if hist.is_empty() {
                o.push_str("  (builtin, unedited)\n");
            } else {
                for (seq, at, actor, note, _) in &hist {
                    o.push_str(&format!("  {seq} · {at} · {actor} · {note}\n"));
                }
            }
            o.push_str(&format!(
                "USED_BY\n  {}\n",
                hud.rt.primitive_used_by(name).join(", ")
            ));
            o
        }
        None => format!("◈ primitive:{name}\n\n  (unknown id — try a builtin from `:cog` list)\n"),
    }
}

/// Interactive cognition module: runs traces, reruns compare old/new.
///
/// Selecting a primitive (`:cog <line>`) runs it; `r` reruns the same line
/// and shows the SELECTED diff old→new; `e` enters an edit buffer over the
/// current line — type the revised intent and Enter reruns it (edit-before-
/// exec on the `InterpretationCard`, so uncertain lines can be corrected
/// before touching the cascade). Primitive documents version via
/// `Runtime::save_primitive_edit` / `rollback_primitive` in `primitives.rs`
/// (one store, not two).
///
/// `structured` holds the last `CognitionTrace`; when present, `render` draws
/// it field-by-field with ratatui styling. `trace` keeps the plain-text form so
/// the snapshot path and `rerun_diff` stay byte-identical to the pre-styled
/// behaviour (and the snapshot is colour-free for CI).
pub struct CognitionModule {
    pub line: String,
    pub prev_trace: Option<String>,
    pub trace: String,
    /// The structured trace behind `trace`, for styled rendering. `None` until a
    /// run populates it; `render` falls back to the text form while it is.
    pub structured: Option<CognitionTrace>,
    /// Edit-before-exec buffer. `None` = view mode; `Some` = editing the
    /// current `:cog` line (Enter reruns the edited intent).
    pub edit_buffer: Option<String>,
}

impl CognitionModule {
    pub fn new() -> Self {
        Self {
            line: String::new(),
            prev_trace: None,
            trace: "◈ cognition — type `:cog <line>` or press a trace key\n".to_string(),
            structured: None,
            edit_buffer: None,
        }
    }

    /// Run a line, keeping the previous trace for old/new comparison.
    pub fn run(&mut self, rt: &physis_runtime::Runtime, line: &str) {
        self.line = line.to_string();
        self.edit_buffer = None;
        self.prev_trace = Some(self.trace.clone());
        let traced = rt.run_textbox_program(line, 10);
        self.trace = physis_runtime::cognition::render_primitive_trace(&traced);
        self.structured = Some(traced);
    }

    /// Enter edit mode over the current line. Returns the prior trace so the
    /// caller can show it in status.
    pub fn begin_edit(&mut self) -> String {
        let current = if self.edit_buffer.is_some() {
            self.edit_buffer.take().unwrap()
        } else if self.line.is_empty() {
            String::new()
        } else {
            self.line.clone()
        };
        self.edit_buffer = Some(current);
        self.prev_trace.clone().unwrap_or_default()
    }

    /// Feed one keystroke in edit mode. Esc cancels (returns `cancel` flag);
    /// Enter commits + returns the edited line to rerun; otherwise `None`.
    pub fn edit_key(&mut self, c: char) -> Option<String> {
        match c {
            '\u{1b}' => {
                self.edit_buffer = None;
                Some("cancelled".to_string())
            }
            '\r' | '\n' => self.edit_buffer.take(),
            _ => {
                if let Some(buf) = &mut self.edit_buffer {
                    buf.push(c);
                }
                None
            }
        }
    }

    /// Old-vs-new SELECTED diff between the last two runs.
    pub fn rerun_diff(&self) -> String {
        match &self.prev_trace {
            None => "(no previous run)".to_string(),
            Some(prev) => {
                let old_sel = selected_of(prev);
                let new_sel = selected_of(&self.trace);
                if old_sel == new_sel {
                    format!("(unchanged: selected={old_sel})")
                } else {
                    format!("(changed: selected {old_sel} → {new_sel})")
                }
            }
        }
    }
}

impl Default for CognitionModule {
    fn default() -> Self {
        Self::new()
    }
}

/// Extract the SELECTED value from a rendered trace.
fn selected_of(trace: &str) -> String {
    let mut lines = trace.lines();
    while let Some(l) = lines.next() {
        if l.trim() == "SELECTED" {
            return lines.next().unwrap_or("(none)").trim().to_string();
        }
    }
    "(none)".to_string()
}

/// Confidence band → colour. Bare confidence is theatre; the band only colours
/// a number that is already provenance-tagged in `confidence_source`.
fn confidence_color(c: f32) -> Style {
    if c >= 0.8 {
        Style::new().fg(Color::Green)
    } else if c >= 0.5 {
        Style::new().fg(Color::Yellow)
    } else {
        Style::new().fg(Color::Red)
    }
}

/// Render a `CognitionTrace` as styled ratatui lines.
fn styled_trace(t: &CognitionTrace) -> Vec<Line<'static>> {
    let cyan = Style::new().fg(Color::Cyan);
    let yellow = Style::new().fg(Color::Yellow);
    let magenta = Style::new().fg(Color::Magenta);
    let red = Style::new().fg(Color::Red);
    let dim = Style::new().fg(Color::DarkGray);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut out: Vec<Line<'static>> = Vec::new();

    out.push(Line::from(vec![
        Span::styled("GOAL", bold),
        Span::raw(format!("  {}", t.goal)),
    ]));
    out.push(Line::from(vec![
        Span::styled("INTERPRETATION", dim),
        Span::raw(format!("  {}", t.interpretation)),
    ]));
    out.push(Line::from(Span::styled("EVIDENCE", yellow)));
    if t.evidence.is_empty() {
        out.push(Line::from(Span::raw("  (none)")));
    } else {
        for e in &t.evidence {
            out.push(Line::from(Span::raw(format!("  {e}"))));
        }
    }
    out.push(Line::from(Span::styled("CANDIDATES", yellow)));
    if t.candidates.is_empty() {
        out.push(Line::from(Span::raw("  (none)")));
    } else {
        for (id, p) in &t.candidates {
            out.push(Line::from(Span::raw(format!("  {id} — p={p:.3}"))));
        }
    }
    out.push(Line::from(vec![
        Span::styled("BACKEND", magenta),
        Span::raw(format!("  {}", t.backend)),
    ]));
    out.push(Line::from(Span::styled(
        "ESCALATIONS",
        if t.escalations.is_empty() { dim } else { red },
    )));
    if t.escalations.is_empty() {
        out.push(Line::from(Span::raw("  (none)")));
    } else {
        for e in &t.escalations {
            out.push(Line::from(Span::raw(format!("  {e}"))));
        }
    }
    let sel_style = if t.selected.is_some() {
        Style::new().fg(Color::Green)
    } else {
        red
    };
    let sel = t.selected.as_deref().unwrap_or("(none)");
    out.push(Line::from(vec![
        Span::styled("SELECTED", sel_style),
        Span::raw(format!("  {sel}")),
    ]));
    out.push(Line::from(vec![
        Span::styled("EXECUTION", dim),
        Span::raw(format!("  {}", t.execution)),
    ]));
    out.push(Line::from(vec![
        Span::styled("RECEIPT", dim),
        Span::raw(format!("  {}", t.receipt)),
    ]));
    out.push(Line::from(vec![
        Span::styled("LATENCY/COST", dim),
        Span::raw(format!("  {} ms · {}", t.latency_ms, t.cost_note)),
    ]));
    out.push(Line::from(vec![
        Span::styled("CONFIDENCE", confidence_color(t.confidence)),
        Span::raw(format!(
            "  {:.3} (source: {})",
            t.confidence, t.confidence_source
        )),
    ]));
    out.push(Line::from(Span::styled("STEPS", cyan)));
    if t.steps.is_empty() {
        out.push(Line::from(Span::raw("  (none)")));
    } else {
        for s in &t.steps {
            out.push(Line::from(Span::raw(format!(
                "  {} in=[{}] out=[{}] {}ms cost={} conf {:.2}→{:.2} backend={}{}",
                s.primitive,
                s.inputs.join(","),
                s.outputs.join(","),
                s.duration_ms,
                s.cost_class,
                s.confidence_before,
                s.confidence_after,
                s.backend,
                s.fallback
                    .as_deref()
                    .map(|f| format!(" fallback={f}"))
                    .unwrap_or_default(),
            ))));
        }
    }
    out
}

impl HudModule<crate::app::Hud> for CognitionModule {
    fn id(&self) -> &str {
        "cognition"
    }
    fn title(&self) -> &str {
        "Cognition"
    }
    fn render(&self, hud: &Hud, area: Rect, f: &mut Frame) {
        let mut body: Vec<Line> = Vec::new();
        if let Some(t) = &self.structured {
            for l in styled_trace(t)
                .into_iter()
                .take((area.height as usize).saturating_sub(4))
            {
                body.push(l);
            }
        } else {
            for l in self
                .trace
                .lines()
                .take((area.height as usize).saturating_sub(4))
            {
                body.push(Line::from(l.to_string()));
            }
        }
        if hud.tab == 19 {
            let tiers = hud.rt.cascade_tier_status();
            body.push(Line::from(Span::styled(
                format!("cascade: {} · r rerun+diff · e edit · :cog <line> run · versioning via save/rollback", tiers),
                Style::new().fg(Color::DarkGray),
            )));
        } else {
            body.push(Line::from(Span::styled(
                "r rerun + diff · :cog <line> run · primitives version via save/rollback",
                Style::new().fg(Color::DarkGray),
            )));
        }
        f.render_widget(
            Paragraph::new(body).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!("cognition · {}", self.line)),
            ),
            area,
        );
    }
    fn snapshot(&self, _hud: &Hud) -> Option<String> {
        Some(format!("{}\nRERUN\n  {}\n", self.trace, self.rerun_diff()))
    }
    fn handle_key(&mut self, _k: KeyEvent) -> bool {
        matches!(_k.code, KeyCode::Char('r'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_runtime::cognition::StepTrace;

    /// Minimal `CognitionTrace` constructor for tests; fields are otherwise
    /// verbose to assemble.
    fn sample_trace() -> CognitionTrace {
        CognitionTrace {
            goal: "change timeout handling without breaking callers".into(),
            interpretation: "GoalFinding query=search".into(),
            program: physis_runtime::cognition::PrimitiveProgram {
                goal: "change timeout handling without breaking callers".into(),
                steps: vec![],
            },
            evidence: vec!["entity:client.rs::request".into()],
            candidates: vec![("state:deadline".into(), 0.42)],
            backend: "deterministic:none".into(),
            escalations: vec![],
            selected: Some("state:deadline".into()),
            execution: "no-action".into(),
            receipt: "run_textbox_program items=1".into(),
            latency_ms: 1,
            cost_note: "tier-0 free".into(),
            steps: vec![StepTrace {
                primitive: "interpret.compile".into(),
                inputs: vec!["change timeout handling".into()],
                outputs: vec!["steps=1".into()],
                duration_ms: 0,
                cost_class: 0,
                confidence_before: 0.0,
                confidence_after: 0.9,
                evidence_consumed: vec![],
                evidence_produced: vec![],
                backend: "deterministic:interpret".into(),
                fallback: None,
            }],
            confidence: 0.9,
            confidence_source: "none:no-decision".into(),
        }
    }

    fn text_of(trace: &CognitionTrace) -> String {
        let mut s = String::new();
        for l in styled_trace(trace) {
            for span in &l.spans {
                s.push_str(span.content.as_ref());
            }
        }
        s
    }

    #[test]
    fn rerun_diff_reports_change_and_stability() {
        let mut m = CognitionModule::new();
        m.trace = "GOAL\n  a\nSELECTED\n  x\n".to_string();
        m.prev_trace = Some("GOAL\n  a\nSELECTED\n  x\n".to_string());
        assert!(m.rerun_diff().contains("unchanged"));
        m.prev_trace = Some("GOAL\n  a\nSELECTED\n  y\n".to_string());
        assert!(m.rerun_diff().contains("changed"));
    }

    #[test]
    fn edit_buffer_enters_and_commits() {
        let mut m = CognitionModule::new();
        m.line = "callers Runtime".to_string();
        let _ = m.begin_edit();
        assert!(m.edit_buffer.is_some());
        assert!(m.edit_key('x').is_none());
        assert_eq!(m.edit_buffer.as_deref().unwrap(), "callers Runtimex");
        // Esc cancels.
        let _ = m.begin_edit();
        assert_eq!(m.edit_key('\u{1b}'), Some("cancelled".to_string()));
        assert!(m.edit_buffer.is_none());
    }

    #[test]
    fn styled_render_reads_trace_fields_not_text() {
        let t = sample_trace();
        let s = text_of(&t);
        assert!(s.contains("GOAL"), "{s:?}");
        assert!(s.contains("SELECTED"), "{s:?}");
        assert!(s.contains("state:deadline"), "{s:?}");
        assert!(s.contains("CONFIDENCE"), "{s:?}");
        assert!(s.contains("0.900"), "{s:?}");
        assert!(s.contains("source: none:no-decision"), "{s:?}");
        assert!(s.contains("interpret.compile"), "{s:?}");
    }

    #[test]
    fn snapshot_view_dispatches_json_and_sections() {
        // Mirrors `cognition_trace_snapshot`'s arg parse (no Runtime needed).
        fn split(arg: &str) -> (String, String) {
            const D: &str = "change timeout handling without breaking callers";
            match arg {
                "candidates" | "evidence" => (D.to_string(), arg.to_string()),
                other => match other.rsplit_once(':') {
                    Some((l, fmt)) if matches!(fmt, "json" | "candidates" | "evidence") => {
                        (l.to_string(), fmt.to_string())
                    }
                    _ => (arg.to_string(), "full".to_string()),
                },
            }
        }
        let (l, w) = split("change timeout handling without breaking callers:json");
        assert_eq!(l, "change timeout handling without breaking callers");
        assert_eq!(w, "json");
        let (l, w) = split("candidates");
        assert_eq!(l, "change timeout handling without breaking callers");
        assert_eq!(w, "candidates");
        let (_l, w) = split("callers Runtime");
        assert_eq!(w, "full");
    }
}
