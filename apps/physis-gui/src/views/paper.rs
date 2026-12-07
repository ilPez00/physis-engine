//! Paper is a document, not a second world. Workers return interpretations;
//! only the UI may attach them to the matching project, page and ink revision.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui;
use physis_paper::{
    load_page, ocr, recognize, research, save_page, Bbox, Page, Point, Recognition,
    Stroke as InkStroke, Transcription, Verdict,
};

use crate::app::GuiApp;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Pen,
    Pan,
}

struct ScanResult {
    revision: u64,
    ink: Vec<InkStroke>,
    review: Recognition,
    reading: Result<Transcription, String>,
}

struct ResearchResult {
    query: String,
    result: Result<research::Research, String>,
}

pub struct PaperView {
    pub page: Page,
    root: PathBuf,
    current: Option<InkStroke>,
    pub recognition: Option<Recognition>,
    pub claim: String,
    pub citations: Vec<research::Source>,
    pub online: bool,
    pub status: String,
    pub tool: Tool,
    pan: egui::Vec2,
    selected: Option<usize>,
    undo: Vec<Page>,
    redo: Vec<Page>,
    revision: u64,
    dirty: bool,
    edited_at: Instant,
    load_error: Option<String>,
    scan: Option<Receiver<ScanResult>>,
    research: Option<Receiver<ResearchResult>>,
    pub events: Vec<String>,
    reading_edit: String,
}

impl PaperView {
    pub fn pan(&self) -> [f32; 2] {
        [self.pan.x, self.pan.y]
    }

    pub fn restore_pan(&mut self, pan: [f32; 2]) {
        if pan.iter().all(|v| v.is_finite() && v.abs() <= 1_000_000.0) {
            self.pan = egui::vec2(pan[0], pan[1]);
        }
    }

    pub fn load(root: &Path) -> Self {
        let (page, load_error) = match load_page(root, "page-1") {
            Ok(page) => (page, None),
            Err(e) if root.join(".physis-next/paper/page-1.json").exists() => (
                Page::default(),
                Some(format!("Cannot load page; original kept: {e}")),
            ),
            Err(_) => (Page::default(), None),
        };
        let recognition = (!page.strokes.is_empty()).then(|| recognize(&page.strokes));
        let (claim, citations) = page
            .claims
            .last()
            .map(|c| (c.text.clone(), c.citations.clone()))
            .unwrap_or_default();
        let (claim, citations) = match &page.draft_claim {
            Some(draft) => (draft.clone(), Vec::new()),
            None => (claim, citations),
        };
        let reading_edit = page.reading_correction.clone().unwrap_or_default();
        Self {
            page,
            root: root.to_path_buf(),
            current: None,
            recognition,
            claim,
            citations,
            online: false,
            status: load_error.clone().unwrap_or_else(|| "Ready".into()),
            tool: Tool::Select,
            pan: egui::Vec2::ZERO,
            selected: None,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            dirty: false,
            edited_at: Instant::now(),
            load_error,
            scan: None,
            research: None,
            events: Vec::new(),
            reading_edit,
        }
    }

    fn checkpoint(&mut self) {
        self.undo.push(self.page.clone());
        if self.undo.len() > 64 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.dirty = true;
        self.edited_at = Instant::now();
        self.page.transcription = None;
        self.page.reading_correction = None;
        self.reading_edit.clear();
        self.page.annotations.clear();
        self.recognition = None;
        self.status = "Unsaved changes".into();
    }

    fn restore(&mut self, redo: bool) {
        let page = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        if let Some(page) = page {
            let old = std::mem::replace(&mut self.page, page);
            if redo {
                self.undo.push(old);
            } else {
                self.redo.push(old);
            }
            self.revision += 1;
            self.dirty = true;
            self.edited_at = Instant::now();
            self.selected = None;
            self.reading_edit = self.page.reading_correction.clone().unwrap_or_default();
            self.recognition =
                (!self.page.strokes.is_empty()).then(|| recognize(&self.page.strokes));
        }
    }

    pub fn save_now(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(e) = &self.load_error {
            return Err(e.clone());
        }
        save_page(&self.root, &self.page).map_err(|e| {
            self.status = format!("Not saved — {e}. Retry Save.");
            self.status.clone()
        })?;
        self.dirty = false;
        if self.status == "Unsaved changes" || self.status.starts_with("Not saved —") {
            self.status = "Saved locally".into();
        }
        Ok(())
    }

    pub fn busy(&self) -> bool {
        self.scan.is_some() || self.research.is_some()
    }

    fn event(&mut self, message: String) {
        self.status = message.clone();
        self.events.insert(0, message);
        self.events.truncate(100);
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.scan.is_some() || self.page.strokes.is_empty() || self.load_error.is_some() {
            return;
        }
        let page = self.page.clone();
        let revision = self.revision;
        let wake = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        self.status = "Reading handwriting… you can keep working".into();
        std::thread::spawn(move || {
            let review = recognize(&page.strokes);
            let reading =
                ocr::transcribe(&page, &physis_config::env::system()).map_err(|e| e.to_string());
            let _ = tx.send(ScanResult {
                revision,
                ink: page.strokes,
                review,
                reading,
            });
            wake.request_repaint();
        });
    }

    fn start_research(&mut self, ctx: &egui::Context) {
        if self.research.is_some() || self.claim.trim().is_empty() {
            return;
        }
        let query = self.claim.trim().to_string();
        let root = self.root.clone();
        let online = self.online;
        let wake = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.research = Some(rx);
        self.citations.clear();
        self.status = if online {
            "Searching Wikipedia…"
        } else {
            "Checking cached sources…"
        }
        .into();
        std::thread::spawn(move || {
            let result = research::search(&root, &query, online).map_err(|e| e.to_string());
            let _ = tx.send(ResearchResult { query, result });
            wake.request_repaint();
        });
    }

    fn apply_scan(&mut self, result: ScanResult) {
        if self.current.is_some()
            || result.revision != self.revision
            || result.ink != self.page.strokes
        {
            self.event("Scan discarded: ink changed. Scan again when ready.".into());
            return;
        }
        self.page.annotations = result.review.annotation.clone().into_iter().collect();
        self.recognition = Some(result.review);
        match result.reading {
            Ok(t) => {
                self.page.transcription = Some(t);
                self.event("Scan complete · machine reading is unconfirmed".into());
            }
            Err(e) => self.event(format!("Review complete; OCR unavailable: {e}")),
        }
        self.dirty = true;
        let _ = self.save_now();
    }

    /// Called on every frame, including while Activity or another document is open.
    pub fn poll(&mut self) {
        if let Some(result) = self.scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.scan = None;
            self.apply_scan(result);
        }
        if let Some(result) = self.research.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.research = None;
            if result.query == self.claim.trim() {
                match result.result {
                    Ok(r) => {
                        self.citations = r.sources;
                        self.event(format!(
                            "{} related sources · not a factual verdict",
                            self.citations.len()
                        ));
                    }
                    Err(e) => self.event(format!("Research unavailable: {e}")),
                }
            }
        }
        if self.dirty
            && self.edited_at.elapsed() > Duration::from_millis(600)
            && self.save_now().is_err()
        {
            self.edited_at = Instant::now();
        }
    }

    pub fn save_label(&self) -> &'static str {
        if self.load_error.is_some() {
            "Page unavailable"
        } else if self.dirty {
            "Not saved"
        } else {
            "Saved locally"
        }
    }
}

fn rect(b: Bbox, origin: egui::Pos2) -> egui::Rect {
    egui::Rect::from_min_max(
        origin + egui::vec2(b.min_x, b.min_y),
        origin + egui::vec2(b.max_x, b.max_y),
    )
    .expand(6.0)
}

pub fn paper(ui: &mut egui::Ui, app: &mut GuiApp) {
    let v = &mut app.paper_view;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 40.0;
        ui.heading(&v.page.title);
        ui.label(crate::theme::muted(v.save_label()));
        ui.separator();
        for (tool, label) in [
            (Tool::Select, "Select"),
            (Tool::Pen, "Pen"),
            (Tool::Pan, "Pan"),
        ] {
            ui.selectable_value(&mut v.tool, tool, label);
        }
        if ui
            .add_enabled(!v.undo.is_empty(), egui::Button::new("Undo"))
            .clicked()
        {
            v.restore(false);
        }
        if ui
            .add_enabled(!v.redo.is_empty(), egui::Button::new("Redo"))
            .clicked()
        {
            v.restore(true);
        }
        if ui
            .add_enabled(
                v.scan.is_none() && !v.page.strokes.is_empty(),
                egui::Button::new("Scan").fill(crate::theme::ACCENT.linear_multiply(0.25)),
            )
            .clicked()
        {
            v.start_scan(ui.ctx());
        }
        if v.scan.is_some() {
            ui.spinner();
            if ui.button("Cancel scan").clicked() {
                v.scan = None;
                v.status = "Scan cancelled; ink unchanged".into();
            }
        }
        ui.menu_button("More", |ui| {
            if ui.button("Save now").clicked() {
                let _ = v.save_now();
                ui.close();
            }
            if ui.button("Clear page (undoable)").clicked() {
                v.checkpoint();
                v.page.strokes.clear();
                v.changed();
                v.selected = None;
                ui.close();
            }
        });
    });
    if v.status != "Ready" {
        ui.label(crate::theme::muted(&v.status));
    }
    if let Some(error) = &v.load_error {
        ui.colored_label(crate::theme::DANGER, error);
        return;
    }
    let (response, painter) = ui.allocate_painter(
        ui.available_size().max(egui::vec2(10.0, 10.0)),
        egui::Sense::click_and_drag(),
    );
    let origin = response.rect.min + v.pan;
    painter.rect_filled(response.rect, 4.0, crate::theme::RECESSED);
    if response.drag_started() {
        if let Some(pos) = response.interact_pointer_pos() {
            let p = pos - origin;
            match v.tool {
                Tool::Pen => {
                    v.checkpoint();
                    v.current = Some(InkStroke::new(vec![Point { x: p.x, y: p.y }]));
                }
                Tool::Select => {
                    v.selected = v
                        .page
                        .strokes
                        .iter()
                        .rposition(|s| rect(s.bbox(), origin).contains(pos));
                    if v.selected.is_some() {
                        v.checkpoint();
                    }
                }
                Tool::Pan => {}
            }
        }
    }
    if response.dragged() {
        match v.tool {
            Tool::Pan => v.pan += ui.input(|i| i.pointer.delta()),
            Tool::Select => {
                if let Some(index) = v.selected {
                    let delta = ui.input(|i| i.pointer.delta());
                    for p in &mut v.page.strokes[index].points {
                        p.x += delta.x;
                        p.y += delta.y;
                    }
                    v.changed();
                }
            }
            Tool::Pen => {
                if let (Some(pos), Some(stroke)) =
                    (response.interact_pointer_pos(), v.current.as_mut())
                {
                    let p = pos - origin;
                    if stroke
                        .points
                        .last()
                        .is_none_or(|last| (last.x - p.x).abs() + (last.y - p.y).abs() > 1.5)
                    {
                        stroke.points.push(Point { x: p.x, y: p.y });
                    }
                }
            }
        }
    }
    if response.drag_stopped() {
        if let Some(stroke) = v.current.take() {
            v.page.strokes.push(stroke);
            v.changed();
        }
    }
    for (index, stroke) in v.page.strokes.iter().enumerate() {
        let color = egui::Color32::from_rgba_unmultiplied(
            stroke.color[0],
            stroke.color[1],
            stroke.color[2],
            stroke.color[3],
        );
        paint_stroke(&painter, stroke, origin, color);
        if v.selected == Some(index) {
            painter.rect_stroke(
                rect(stroke.bbox(), origin),
                2.0,
                egui::Stroke::new(1.0, crate::theme::ACCENT),
                egui::StrokeKind::Middle,
            );
        }
    }
    if let Some(stroke) = &v.current {
        paint_stroke(&painter, stroke, origin, crate::theme::TEXT);
    }
    for a in &v.page.annotations {
        let color = if a.status == "CONTRADICTED" {
            crate::theme::DANGER
        } else {
            crate::theme::SUCCESS
        };
        painter.rect_stroke(
            rect(a.bbox, origin),
            3.0,
            egui::Stroke::new(1.5, color),
            egui::StrokeKind::Middle,
        );
        painter.text(
            origin + egui::vec2(a.bbox.min_x, a.bbox.max_y + 14.0),
            egui::Align2::LEFT_TOP,
            format!("Template review: {}", a.text),
            egui::FontId::proportional(13.0),
            color,
        );
    }
    if v.dirty {
        ui.ctx().request_repaint_after(Duration::from_millis(650));
    }
    if response.drag_stopped() && v.tool == Tool::Pan {
        app.save_layout();
    }
}

fn paint_stroke(
    painter: &egui::Painter,
    stroke: &InkStroke,
    origin: egui::Pos2,
    color: egui::Color32,
) {
    for pair in stroke.points.windows(2) {
        painter.line_segment(
            [
                origin + egui::vec2(pair[0].x, pair[0].y),
                origin + egui::vec2(pair[1].x, pair[1].y),
            ],
            egui::Stroke::new(stroke.width, color),
        );
    }
    if stroke.points.len() == 1 {
        let p = stroke.points[0];
        painter.circle_filled(origin + egui::vec2(p.x, p.y), stroke.width / 2.0, color);
    }
}

/// Contextual inspector: no graph-only controls, empty fleet rail or duplicated chat.
pub fn inspector(ui: &mut egui::Ui, app: &mut GuiApp) {
    let v = &mut app.paper_view;
    ui.heading("Page details");
    ui.label(format!("{} · {} strokes", v.page.id, v.page.strokes.len()));
    ui.separator();
    ui.strong("Machine reading · unconfirmed");
    if let Some(t) = &v.page.transcription {
        ui.label(&t.text);
        ui.small(&t.engine);
    } else {
        ui.label("Scan this page to propose a transcription.");
    }
    ui.label("Your correction");
    ui.text_edit_singleline(&mut v.reading_edit);
    if ui.button("Keep correction").clicked() && !v.reading_edit.trim().is_empty() {
        v.page.reading_correction = Some(v.reading_edit.trim().to_string());
        v.dirty = true;
        let _ = v.save_now();
    }
    if let Some(c) = &v.page.reading_correction {
        ui.label(format!("User reading: {c}"));
    }
    ui.separator();
    ui.strong("Arithmetic review");
    if let Some(r) = &v.recognition {
        ui.label(format!("Template reading: {}", r.expression));
        ui.label(format!(
            "{} — conditional on that reading",
            r.verdict.status()
        ));
        if let Some(a) = &r.annotation {
            ui.label(&a.text);
        }
        if let Verdict::Unknown { reason } = &r.verdict {
            ui.label(reason);
        }
    }
    ui.separator();
    ui.strong("Related sources");
    ui.label("Claim or topic");
    if ui.text_edit_multiline(&mut v.claim).changed() {
        v.citations.clear();
        v.page.draft_claim = Some(v.claim.clone());
        v.dirty = true;
        v.edited_at = Instant::now();
    }
    ui.checkbox(&mut v.online, "Allow online Wikipedia search");
    ui.small("Off: cached results only. Sources are not proof of this claim.");
    if ui
        .add_enabled(
            v.research.is_none() && !v.claim.trim().is_empty(),
            egui::Button::new("Find sources"),
        )
        .clicked()
    {
        v.start_research(ui.ctx());
    }
    if v.research.is_some() {
        ui.spinner();
        if ui.button("Cancel research").clicked() {
            v.research = None;
        }
    }
    if ui.button("Save claim with sources").clicked() && !v.claim.trim().is_empty() {
        v.page.claims.push(physis_paper::ClaimNote {
            text: v.claim.clone(),
            citations: v.citations.clone(),
        });
        v.page.draft_claim = None;
        v.dirty = true;
        let _ = v.save_now();
    }
    for source in &v.citations {
        ui.separator();
        ui.hyperlink_to(&source.title, &source.url);
        ui.label(&source.snippet);
        ui.small(format!(
            "{} · {} · retrieved {} (Unix UTC)",
            source.provider, source.license, source.retrieved_at
        ));
    }
    ui.separator();
    ui.label(&v.status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_autosave_clears_stale_save_status_but_keeps_review_messages() {
        let root = root("save-status");
        let mut view = PaperView::load(&root);
        view.page = physis_paper::demo_page();
        for status in [
            "Unsaved changes",
            "Not saved — temporary failure. Retry Save.",
        ] {
            view.dirty = true;
            view.status = status.into();
            view.save_now().unwrap();
            assert!(!view.dirty);
            assert_eq!(view.status, "Saved locally");
        }
        view.dirty = true;
        view.status = "Review complete; OCR unavailable".into();
        view.save_now().unwrap();
        assert_eq!(view.status, "Review complete; OCR unavailable");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn viewport_restore_keeps_coordinates_finite() {
        let mut view = PaperView::load(&root("pan"));
        view.restore_pan([24.0, -40.0]);
        assert_eq!(view.pan(), [24.0, -40.0]);
        view.restore_pan([f32::NAN, 0.0]);
        assert_eq!(view.pan(), [24.0, -40.0]);
    }

    fn root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("physis-paper-ui-{}-{name}", std::process::id()))
    }

    #[test]
    fn delayed_scan_cannot_annotate_changed_ink() {
        let mut view = PaperView::load(&root("stale"));
        view.page = physis_paper::demo_page();
        let result = ScanResult {
            revision: 0,
            ink: view.page.strokes.clone(),
            review: recognize(&view.page.strokes),
            reading: Err("no engine".into()),
        };
        view.page.strokes.pop();
        view.changed();
        view.apply_scan(result);
        assert!(view.page.annotations.is_empty());
        assert!(view.page.transcription.is_none());
        assert!(view.status.contains("discarded"));
    }

    #[test]
    fn clear_is_undoable_and_redoable() {
        let mut view = PaperView::load(&root("undo"));
        view.page = physis_paper::demo_page();
        let ink = view.page.strokes.clone();
        view.checkpoint();
        view.page.strokes.clear();
        view.changed();
        view.restore(false);
        assert_eq!(view.page.strokes, ink);
        view.restore(true);
        assert!(view.page.strokes.is_empty());
    }

    #[test]
    fn page_owns_its_save_root_not_the_global_project() {
        let a = root("project-a");
        let b = root("project-b");
        let mut view = PaperView::load(&a);
        view.page = physis_paper::demo_page();
        view.dirty = true;
        view.save_now().unwrap();
        let other = PaperView::load(&b);
        assert!(other.page.strokes.is_empty());
        assert_eq!(load_page(&a, "page-1").unwrap().strokes.len(), 7);
        let _ = std::fs::remove_dir_all(a);
    }

    #[test]
    fn queued_scan_never_blocks_the_ui_poll() {
        let mut view = PaperView::load(&root("pending"));
        let (_tx, rx) = mpsc::channel();
        view.scan = Some(rx);
        view.poll();
        assert!(view.busy());
    }
}
