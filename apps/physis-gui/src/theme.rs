//! Visual identity: one dark theme applied once at startup.
//!
//! Palette from docs/FREE_GIVEAWAY_AND_GUI_PLAN.md (bg #070d18, accent
//! #38bdf8, good #10b981) plus a bad/red for destructive confirm. Every view
//! inherits it — no per-view color literals for chrome.

use eframe::egui;
use std::time::Duration;

/// Deep space navy — darkest surfaces (editor/terminal text edit background).
pub(crate) const BG: egui::Color32 = egui::Color32::from_rgb(7, 13, 24);
/// Panel background, one step above the base.
pub(crate) const PANEL: egui::Color32 = egui::Color32::from_rgb(11, 19, 34);
/// Inputs and editor surfaces.
pub(crate) const SURFACE: egui::Color32 = egui::Color32::from_rgb(16, 26, 45);
/// Striped rows, hover fills.
pub(crate) const FAINT: egui::Color32 = egui::Color32::from_rgb(20, 32, 55);
/// Primary accent (sky).
pub(crate) const ACCENT: egui::Color32 = egui::Color32::from_rgb(56, 189, 248);
/// Positive verdicts.
pub(crate) const SUCCESS: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);
/// Warnings and attention notes.
pub(crate) const WARN: egui::Color32 = egui::Color32::from_rgb(234, 179, 8);
/// Destructive confirms and failures.
pub(crate) const DANGER: egui::Color32 = egui::Color32::from_rgb(239, 68, 68);
/// Primary text.
pub(crate) const TEXT: egui::Color32 = egui::Color32::from_rgb(230, 237, 244);
/// Secondary text (WCAG AA on PANEL: ~5.7:1).
pub(crate) const MUTED: egui::Color32 = egui::Color32::from_rgb(154, 167, 181);

/// Futuristic holographic glow tokens.
pub(crate) const GLOW_CYAN: egui::Color32 = egui::Color32::from_rgb(0, 240, 255);
pub(crate) const GLOW_AMBER: egui::Color32 = egui::Color32::from_rgb(255, 179, 0);
#[allow(dead_code)]
pub(crate) const GLOW_MAGENTA: egui::Color32 = egui::Color32::from_rgb(255, 0, 85);
#[allow(dead_code)]
pub(crate) const GLOW_VIOLET: egui::Color32 = egui::Color32::from_rgb(168, 85, 247);
#[allow(dead_code)]
pub(crate) const GLOW_WHITE: egui::Color32 = egui::Color32::from_rgb(240, 248, 255);

// ---------------------------------------------------------------------------
// Domain tokens: moved verbatim from graph.rs / highlight.rs / views.rs so no
// view owns a color literal (S1 acceptance).
// ---------------------------------------------------------------------------

/// Graph node kind colors (one per object kind).
pub(crate) const KIND_FILE: egui::Color32 = egui::Color32::from_rgb(96, 148, 224);
pub(crate) const KIND_SYMBOL: egui::Color32 = egui::Color32::from_rgb(120, 200, 140);
pub(crate) const KIND_TEST: egui::Color32 = egui::Color32::from_rgb(230, 170, 90);
pub(crate) const KIND_PACKAGE: egui::Color32 = egui::Color32::from_rgb(190, 140, 230);
pub(crate) const KIND_MODULE: egui::Color32 = egui::Color32::from_rgb(140, 200, 220);
/// Host entities (S4): one colour per kind so "who listens" reads at a glance.
pub(crate) const KIND_SERVICE: egui::Color32 = egui::Color32::from_rgb(120, 190, 255);
pub(crate) const KIND_PROCESS: egui::Color32 = egui::Color32::from_rgb(170, 150, 230);
pub(crate) const KIND_SOCKET: egui::Color32 = egui::Color32::from_rgb(150, 200, 180);
pub(crate) const KIND_MACHINE: egui::Color32 = egui::Color32::from_rgb(200, 180, 140);
pub(crate) const KIND_BOOT: egui::Color32 = egui::Color32::from_rgb(180, 180, 180);
/// Unknown kind.
pub(crate) const KIND_OTHER: egui::Color32 = egui::Color32::from_rgb(140, 140, 140);

/// Graph edge colors by predicate family.
pub(crate) const EDGE_CALLS: egui::Color32 = egui::Color32::from_rgb(90, 160, 110);
pub(crate) const EDGE_DEPENDS: egui::Color32 = egui::Color32::from_rgb(80, 100, 140);
pub(crate) const EDGE_CONTAINS: egui::Color32 = egui::Color32::from_rgb(90, 90, 90);
pub(crate) const EDGE_OTHER: egui::Color32 = egui::Color32::from_rgb(70, 70, 70);

/// Graph labels and hover tooltips.
pub(crate) const NODE_LABEL: egui::Color32 = egui::Color32::from_rgb(230, 230, 230);
pub(crate) const NODE_LABEL_DIM: egui::Color32 = egui::Color32::from_rgb(170, 170, 170);
pub(crate) const TOOLTIP: egui::Color32 = egui::Color32::from_rgb(240, 220, 140);
/// Attention note (truncation, active filter).
pub(crate) const NOTE: egui::Color32 = egui::Color32::from_rgb(200, 160, 60);

/// Notebook ref state vs the live world.
pub(crate) const REF_CURRENT: egui::Color32 = egui::Color32::from_rgb(120, 200, 140);
pub(crate) const REF_CHANGED: egui::Color32 = egui::Color32::from_rgb(230, 170, 90);
pub(crate) const REF_MISSING: egui::Color32 = egui::Color32::from_rgb(220, 100, 100);

/// Read-only syntax highlighting.
pub(crate) const SYN_KEYWORD: egui::Color32 = egui::Color32::from_rgb(200, 130, 200);
pub(crate) const SYN_STRING: egui::Color32 = egui::Color32::from_rgb(140, 200, 140);
pub(crate) const SYN_COMMENT: egui::Color32 = egui::Color32::from_rgb(120, 120, 120);
pub(crate) const SYN_NUMBER: egui::Color32 = egui::Color32::from_rgb(230, 170, 90);
pub(crate) const SYN_PLAIN: egui::Color32 = egui::Color32::from_rgb(220, 220, 220);

// ---------------------------------------------------------------------------
// Semantic ramp: the surface/ink/line vocabulary the panels are built from, so
// panels are separated by depth and line rather than by borders everywhere.
// ---------------------------------------------------------------------------

/// Raised surface: cards, the magic bar, spawned cards.
pub(crate) const RAISED: egui::Color32 = egui::Color32::from_rgb(21, 32, 52);
/// Recessed surface: wells, inputs, the terminal.
pub(crate) const RECESSED: egui::Color32 = egui::Color32::from_rgb(9, 14, 24);
/// Hairline that separates neighbours without a heavy border.
pub(crate) const LINE: egui::Color32 = egui::Color32::from_rgb(30, 44, 68);
/// Secondary ink.
pub(crate) const INK_SOFT: egui::Color32 = egui::Color32::from_rgb(176, 188, 203);
/// Tertiary ink: hints, counts, timestamps (kept ≥4.5:1 on PANEL).
pub(crate) const INK_FAINT: egui::Color32 = egui::Color32::from_rgb(138, 151, 167);

// ---------------------------------------------------------------------------
// Layout tokens: the spacing, height and type scale every view measures
// against. Views must not invent their own numbers — the rhythm of the app is
// these constants, and a density switch changes them in one place.
// ---------------------------------------------------------------------------

/// Space unit: the base step of the spacing scale.
pub(crate) const SP_4: f32 = 4.0;
pub(crate) const SP_8: f32 = 8.0;
pub(crate) const SP_16: f32 = 16.0;

/// Height of a row-height element: buttons, list rows, chips.
pub(crate) const ROW_H: f32 = 28.0;

/// Corner radius of interactive surfaces.
pub(crate) const RADIUS: f32 = 6.0;

/// Size of small text (hints, counts, timestamps).
pub(crate) const TEXT_SMALL: f32 = 11.5;

/// Size of body text.
pub(crate) const TEXT_BODY: f32 = 14.0;

/// Size of monospace text.
pub(crate) const TEXT_MONO: f32 = 13.0;

/// Density of the chrome. `Compact` tightens the scale for small screens;
/// `Comfort` is the default. Only tokens move — never a view's own layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Density {
    Compact,
    #[default]
    Comfort,
}

impl Density {
    /// The spacing step for this density.
    pub(crate) fn unit(self) -> f32 {
        match self {
            Density::Compact => SP_4,
            Density::Comfort => SP_8,
        }
    }

    /// The row height for this density.
    pub(crate) fn row_h(self) -> f32 {
        match self {
            Density::Compact => 18.0,
            Density::Comfort => ROW_H,
        }
    }

    /// Parse the persisted string; unknown values stay on the default.
    pub(crate) fn from_str_opt(s: Option<&str>) -> Option<Density> {
        match s {
            Some("compact") => Some(Density::Compact),
            Some("comfort") => Some(Density::Comfort),
            _ => None,
        }
    }

    /// The persisted string for this density.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Comfort => "comfort",
        }
    }
}

/// Holographic intensity: how loud the glow/pulse effects are. Persisted in
/// `.physis/gui.json` as `holo_intensity`. Defaults to Med.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HoloIntensity {
    Low,
    #[default]
    Med,
    High,
}

impl HoloIntensity {
    pub(crate) fn from_str_opt(s: Option<&str>) -> Option<HoloIntensity> {
        match s {
            Some("low") => Some(HoloIntensity::Low),
            Some("med") => Some(HoloIntensity::Med),
            Some("high") => Some(HoloIntensity::High),
            _ => None,
        }
    }
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HoloIntensity::Low => "low",
            HoloIntensity::Med => "med",
            HoloIntensity::High => "high",
        }
    }
    /// Multiplier applied to glow alpha/weight.
    #[allow(dead_code)]
    pub(crate) fn factor(self) -> f32 {
        match self {
            HoloIntensity::Low => 0.4,
            HoloIntensity::Med => 1.0,
            HoloIntensity::High => 1.6,
        }
    }
}

/// Animation clock helpers: read the egui frame time and request repaints so
/// glow/pulse effects stay alive without burning CPU when idle.
#[allow(dead_code)]
pub(crate) fn anim_time(ctx: &egui::Context) -> f64 {
    ctx.input(|i| i.time)
}

pub(crate) fn request_anim(ctx: &egui::Context) {
    ctx.request_repaint_after(Duration::from_millis(16));
}

/// Section header: small, tracked, uppercase, with a colour tick.
pub(crate) fn section_head(ui: &mut egui::Ui, label: &str, tick: egui::Color32) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(3.0, 12.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, tick);
        ui.label(
            egui::RichText::new(label.to_ascii_uppercase())
                .color(INK_FAINT)
                .size(11.0)
                .extra_letter_spacing(1.4),
        );
    });
}

/// A key chip, in the kbd idiom: a small recessed box with the key inside.
pub(crate) fn kbd(ui: &mut egui::Ui, key: &str) -> egui::Response {
    let text = egui::RichText::new(key)
        .monospace()
        .color(INK_SOFT)
        .size(10.0);
    ui.add(
        egui::Button::new(text)
            .fill(RECESSED)
            .min_size(egui::vec2(0.0, 16.0)),
    )
}

/// Apply the theme at a given density (call once from `GuiApp::new`).
///
/// The density switch only moves tokens: spacing, row height, type scale.
/// Colors and semantics are identical at every density, so a compact window
/// is the same machine, not a different one.
pub(crate) fn apply_with(ctx: &egui::Context, density: Density) {
    ctx.set_theme(egui::Theme::Dark);

    let unit = density.unit();
    let row_h = density.row_h();
    let radius = RADIUS;

    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = SURFACE;
    v.extreme_bg_color = BG;
    v.text_edit_bg_color = Some(SURFACE);
    v.code_bg_color = FAINT;
    v.faint_bg_color = FAINT;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.linear_multiply(0.35);
    // Keyboard focus and text selection share one visible ring.
    v.selection.stroke = egui::Stroke::new(1.5, ACCENT);
    // Depth: soft offset shadow, never a zero-offset halo.
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: egui::Color32::from_black_alpha(120),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: egui::Color32::from_black_alpha(140),
    };

    // Widgets: quiet by default, loud on interaction.
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT);
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0, FAINT);
    w.noninteractive.corner_radius = egui::CornerRadius::same((radius * 0.66) as u8);

    w.inactive.bg_fill = SURFACE;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.fg_stroke = egui::Stroke::new(1.0, MUTED);
    w.inactive.bg_stroke = egui::Stroke::new(0.0, egui::Color32::TRANSPARENT);
    w.inactive.corner_radius = egui::CornerRadius::same(radius as u8);

    w.hovered.bg_fill = FAINT;
    w.hovered.weak_bg_fill = FAINT;
    w.hovered.fg_stroke = egui::Stroke::new(1.2, TEXT);
    w.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT.linear_multiply(0.6));
    w.hovered.corner_radius = egui::CornerRadius::same(radius as u8);

    w.active.bg_fill = ACCENT.linear_multiply(0.25);
    w.active.weak_bg_fill = ACCENT.linear_multiply(0.25);
    w.active.fg_stroke = egui::Stroke::new(1.4, ACCENT);
    w.active.bg_stroke = egui::Stroke::new(1.0, ACCENT);
    w.active.corner_radius = egui::CornerRadius::same(radius as u8);

    w.open.bg_fill = FAINT;
    w.open.weak_bg_fill = FAINT;
    w.open.fg_stroke = egui::Stroke::new(1.0, TEXT);
    w.open.bg_stroke = egui::Stroke::new(1.0, FAINT);
    w.open.corner_radius = egui::CornerRadius::same(radius as u8);

    ctx.set_visuals(v);

    // Spacing and type live on Style in egui 0.37 (both themes).
    ctx.all_styles_mut(|style| {
        use egui::{FontId, TextStyle};
        style.spacing.item_spacing = egui::vec2(unit, unit * 0.75);
        style.spacing.button_padding = egui::vec2(unit * 1.25, unit * 0.625);
        style.spacing.menu_margin = egui::Margin::same(unit as i8);
        style.spacing.indent = unit * 2.0;
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Body, FontId::proportional(TEXT_BODY)),
            (TextStyle::Button, FontId::proportional(TEXT_BODY - 0.5)),
            (TextStyle::Small, FontId::proportional(TEXT_SMALL)),
            (TextStyle::Monospace, FontId::monospace(TEXT_MONO)),
        ]
        .into_iter()
        .collect();
        // One authored interaction tempo: hover/press ease in 150ms, never a
        // snap and never a different duration per widget.
        style.animation_time = 0.15;
        style.drag_value_text_style = TextStyle::Monospace;
        style.spacing.interact_size.y = row_h;
    });
}

/// Accent-colored strong text (brand, headings).
pub(crate) fn accent(text: &str) -> egui::RichText {
    egui::RichText::new(text).strong().color(ACCENT)
}

/// Muted secondary text.
pub(crate) fn muted(text: &str) -> egui::RichText {
    egui::RichText::new(text).color(MUTED)
}

/// Monospace text in the primary color.
pub(crate) fn mono(text: &str) -> egui::RichText {
    egui::RichText::new(text).monospace().color(TEXT)
}

/// A compact button: one row tall, small text, quiet until hovered.
///
/// The chrome of every small control in the app: one helper, so a toolbar
/// button in one view and the same button in another cannot drift apart.
pub(crate) fn small_btn(ui: &mut egui::Ui, label: impl AsRef<str>) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label.as_ref()).size(TEXT_SMALL + 1.0))
            .min_size(egui::vec2(28.0, ROW_H)),
    )
}

/// The same compact button, disabled when its precondition is unmet. A command
/// that needs a selection must look unavailable rather than jump somewhere the
/// user did not ask for.
pub(crate) fn small_btn_enabled(
    ui: &mut egui::Ui,
    label: impl AsRef<str>,
    enabled: bool,
) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(label.as_ref()).size(TEXT_SMALL + 1.0))
            .min_size(egui::vec2(28.0, ROW_H)),
    )
}

/// An empty state: what is missing, and the command that fills it.
///
/// A view that shows nothing must say how to make it non-empty. The command
/// is written in the grammar the user can type, not in prose.
pub(crate) fn empty_state(ui: &mut egui::Ui, msg: &str, command: Option<&str>) {
    ui.add_space(SP_16);
    ui.label(egui::RichText::new(msg).color(INK_FAINT).size(TEXT_SMALL));
    if let Some(cmd) = command {
        ui.label(
            egui::RichText::new(cmd)
                .monospace()
                .color(ACCENT)
                .size(TEXT_SMALL),
        );
    }
    ui.add_space(SP_4);
}

/// A section header with a right-aligned note (counts, filters, status).
pub(crate) fn section_head_with(
    ui: &mut egui::Ui,
    label: &str,
    tick: egui::Color32,
    note: Option<&str>,
) {
    ui.horizontal(|ui| {
        section_head(ui, label, tick);
        if let Some(note) = note {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(note).color(INK_FAINT).size(TEXT_SMALL));
            });
        }
    });
}

/// Draw a multi-layered neon glowing line: outer bloom + inner bright core.
pub(crate) fn draw_glow_line(
    painter: &egui::Painter,
    points: [egui::Pos2; 2],
    color: egui::Color32,
    weight: f32,
) {
    // Outer diffuse aura
    painter.line_segment(
        points,
        egui::Stroke::new(weight * 3.0, color.linear_multiply(0.18)),
    );
    // Mid glow
    painter.line_segment(
        points,
        egui::Stroke::new(weight * 1.7, color.linear_multiply(0.40)),
    );
    // Sharp high-intensity core
    painter.line_segment(points, egui::Stroke::new(weight.max(1.0), color));
}

/// Draw a multi-layered neon glowing circle/halo.
pub(crate) fn draw_glow_circle(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: egui::Color32,
) {
    // Outer ambient halo
    painter.circle_stroke(
        center,
        radius + 4.0,
        egui::Stroke::new(2.5, color.linear_multiply(0.20)),
    );
    // Inner crisp ring
    painter.circle_stroke(
        center,
        radius + 1.5,
        egui::Stroke::new(1.2, color.linear_multiply(0.70)),
    );
}

/// Multi-layer glowing rectangle (holographic panel border).
pub(crate) fn draw_glow_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: egui::Color32,
    weight: f32,
    intensity: f32,
) {
    let f = intensity.clamp(0.1, 2.0);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(RADIUS as u8),
        egui::Stroke::new(weight * 3.0 * f, color.linear_multiply(0.12 * f)),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(RADIUS as u8),
        egui::Stroke::new(weight * 1.6 * f, color.linear_multiply(0.35 * f)),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(RADIUS as u8),
        egui::Stroke::new(weight.max(1.0), color),
        egui::StrokeKind::Outside,
    );
}

/// A single soft particle (for node bursts / delta flashes).
#[allow(dead_code)]
pub(crate) fn draw_particle(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: egui::Color32,
    alpha: f32,
) {
    let a = alpha.clamp(0.0, 1.0);
    painter.circle_filled(center, radius * 2.2, color.linear_multiply(0.12 * a));
    painter.circle_filled(center, radius * 1.3, color.linear_multiply(0.35 * a));
    painter.circle_filled(center, radius, color.linear_multiply(a));
}
