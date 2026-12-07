//! Frame layout (S4 graph-centred shell):
//!   breadcrumb → graph|module → magic → status → footer hints
//!
//! Wide:  [breadcrumb] [   graph   |    module    ] [magic] [status] [footer]
//! Narrow: [breadcrumb] [   graph or module         ] [magic] [status] [footer]
//! Full:  [breadcrumb] [         full module        ] [magic] [status] [footer]

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::ACCENT;

const NARROW_THRESHOLD: u16 = 80;

/// Split `area` into [breadcrumb, body, magic, status, footer].
///
/// `magic` is the magic-box height in rows: 3 (one content row plus
/// two borders) normally, more while the palette is showing (S4d) —
/// up to 20 ids plus the verb list do not fit a 3-row box, so the
/// box grows and the body, a `Min` constraint, absorbs the squeeze.
pub fn split(area: Rect, magic: u16) -> [Rect; 5] {
    let r = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),            // breadcrumb (scope/focus/lens/tokens)
            Constraint::Min(6),               // body (graph | module)
            Constraint::Length(magic.max(3)), // magic textbox (content + 2 borders)
            Constraint::Length(1),            // status line
            Constraint::Length(1),            // footer key hints
        ])
        .split(area);
    [r[0], r[1], r[2], r[3], r[4]]
}

/// Carve the one-row ribbon off the top of the body when it is enabled.
/// Returns `[ribbon, body]`; a disabled ribbon yields an empty rect so the body
/// keeps every row and the chrome stays byte-identical.
pub fn body_with_ribbon(area: Rect, ribbon: bool) -> [Rect; 2] {
    if !ribbon {
        return [Rect::default(), area];
    }
    let r = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(4)])
        .split(area);
    [r[0], r[1]]
}

/// The horizontal rule, as three regions.
///
/// The module pane is the *focused object under its active lens* and sits in
/// the middle; the graph pane is that object's neighbourhood and sits to its
/// right. That is the spatial law (LEFT → CENTER → RIGHT) expressed by two
/// existing render arms, so no pane and no key binding had to move to get it.
///
/// Widths are not equal thirds: the focused object earns the majority, and
/// LEFT is the narrowest because a breadcrumb is one token per level.
pub fn spatial_split(area: Rect) -> [Rect; 3] {
    let r = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(22),
            Constraint::Percentage(45),
            Constraint::Percentage(33),
        ])
        .split(area);
    [r[0], r[1], r[2]]
}

/// Split the body area into [module, graph] (wide) or [single, empty]
/// (narrow/full). Order is [CENTER, RIGHT] — see [`spatial_split`].
pub fn body_split(area: Rect, fullscreen: bool) -> [Rect; 2] {
    if fullscreen || area.width < NARROW_THRESHOLD {
        return [area, Rect::default()];
    }
    let r = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(area);
    [r[0], r[1]]
}

/// True when the terminal is too narrow for a split-pane layout.
pub fn is_narrow(area: Rect) -> bool {
    area.width < NARROW_THRESHOLD
}

/// Render the footer key-hint bar.
pub fn render_footer(f: &mut Frame, area: Rect) {
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" o ", Style::default().fg(ACCENT)),
            Span::raw("overview "),
            Span::styled(" 1-9,0 ", Style::default().fg(ACCENT)),
            Span::raw("tabs "),
            Span::styled(" :module ", Style::default().fg(ACCENT)),
            Span::raw("advanced "),
            Span::styled(" Enter ", Style::default().fg(ACCENT)),
            Span::raw("act "),
            Span::styled(" F ", Style::default().fg(ACCENT)),
            Span::raw("full "),
            Span::styled(" q ", Style::default().fg(ACCENT)),
            Span::raw("quit"),
        ])),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    /// The ribbon takes exactly one row from the body; off, it takes none.
    #[test]
    fn ribbon_steals_one_row_only_when_enabled() {
        let area = Rect::new(0, 0, 120, 30);
        let off = body_with_ribbon(area, false);
        assert_eq!(off[0], Rect::default());
        assert_eq!(off[1], area);

        let on = body_with_ribbon(area, true);
        assert_eq!(on[0].height, 1);
        assert_eq!(on[0].y, area.y);
        assert_eq!(on[1].height, area.height - 1);
        assert_eq!(on[1].y, area.y + 1, "the body starts under the ribbon");
        assert_eq!(
            on[1].bottom(),
            area.bottom(),
            "no row is lost to the chrome"
        );
    }

    #[test]
    fn split_yields_5_rows() {
        let area = Rect::new(0, 0, 120, 30);
        let rows = split(area, 3);
        assert_eq!(rows.len(), 5);
        // Header is 1, magic is 3 (1 + 2 borders), status is 1, footer is 1.
        assert_eq!(rows[0].height, 1);
        assert_eq!(rows[2].height, 3);
        assert_eq!(rows[3].height, 1);
        assert_eq!(rows[4].height, 1);
    }

    /// The magic box grows while the palette shows (S4d) and the
    /// body absorbs the squeeze; the fixed chrome keeps its rows.
    #[test]
    fn split_grows_the_magic_row_for_the_palette() {
        let area = Rect::new(0, 0, 120, 40);
        let rows = split(area, 24);
        assert_eq!(rows[2].height, 24, "palette box takes its rows");
        assert_eq!(rows[0].height, 1);
        assert_eq!(rows[3].height, 1);
        assert_eq!(rows[4].height, 1);
        assert_eq!(
            rows[1].height,
            40 - 1 - 24 - 1 - 1,
            "the body absorbs the squeeze"
        );
        // A palette height below the default still renders the 3-row box.
        assert_eq!(split(area, 0)[2].height, 3);
    }

    #[test]
    fn body_split_wide_yields_two_panes() {
        let area = Rect::new(0, 0, 120, 25);
        let panes = body_split(area, false);
        assert_ne!(panes[0], Rect::default());
        assert_ne!(panes[1], Rect::default());
        // CENTER is wider than RIGHT: the focused object earns the space, and
        // the neighbourhood beside it needs less.
        assert!(
            panes[0].width > panes[1].width,
            "center {} must be wider than right {}",
            panes[0].width,
            panes[1].width
        );
    }

    /// The three regions must tile the body with no gap and no overlap — a
    /// layout that drops columns would silently hide the focused object.
    #[test]
    fn spatial_split_tiles_the_body() {
        let area = Rect::new(0, 0, 120, 25);
        let [left, center, right] = spatial_split(area);
        assert_eq!(left.x, area.x, "left starts at the body's left edge");
        assert_eq!(right.right(), area.right(), "right ends at the body's edge");
        assert_eq!(left.height, area.height);
        assert_eq!(center.height, area.height);
        assert_eq!(right.height, area.height);
        // Ordered left to right, contiguous, non-empty.
        assert!(left.width > 0 && center.width > 0 && right.width > 0);
        assert_eq!(left.right(), center.x, "no gap between left and center");
        assert_eq!(center.right(), right.x, "no gap between center and right");
    }

    /// CENTER must dominate: the mission's rule is that the focused object
    /// gets most of the width, not an equal third.
    #[test]
    fn spatial_split_gives_center_the_most_width() {
        let [left, center, right] = spatial_split(Rect::new(0, 0, 200, 40));
        assert!(
            center.width > left.width && center.width > right.width,
            "center {} vs left {} right {}",
            center.width,
            left.width,
            right.width
        );
    }

    #[test]
    fn body_split_fullscreen_yields_single_pane() {
        let area = Rect::new(0, 0, 120, 25);
        let panes = body_split(area, true);
        assert_ne!(panes[0], Rect::default());
        assert_eq!(
            panes[1],
            Rect::default(),
            "right pane must vanish in fullscreen"
        );
    }

    #[test]
    fn body_split_narrow_yields_single_pane() {
        let area = Rect::new(0, 0, 40, 25); // < NARROW_THRESHOLD (80)
        let panes = body_split(area, false);
        assert_ne!(panes[0], Rect::default());
        assert_eq!(
            panes[1],
            Rect::default(),
            "right pane must vanish when narrow"
        );
    }

    #[test]
    fn is_narrow_threshold() {
        assert!(is_narrow(Rect::new(0, 0, 40, 25)));
        assert!(!is_narrow(Rect::new(0, 0, 120, 25)));
    }

    #[test]
    fn fullscreen_roundtrip() {
        // S4: toggling fullscreen twice returns to split-pane state.
        let area = Rect::new(0, 0, 120, 25);
        let panes_off = body_split(area, false);
        let panes_on = body_split(area, true);
        let panes_off_again = body_split(area, false);
        assert_ne!(
            panes_off[0], panes_on[0],
            "fullscreen should hide graph pane"
        );
        assert_eq!(
            panes_off[0], panes_off_again[0],
            "double-toggle must restore original"
        );
    }
    #[test]
    fn footer_does_not_advertise_run() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let backend = TestBackend::new(80, 1);
        let mut term = Terminal::new(backend).expect("terminal");
        term.draw(|f| render_footer(f, f.size())).expect("draw");
        let buf = term.backend().buffer();
        let text: String = (0..buf.area.width)
            .map(|x| buf.get(x, 0).symbol().to_string())
            .collect();
        assert!(
            !text.contains("run"),
            "footer must not advertise run: {text:?}"
        );
        assert!(text.contains("Enter"), "footer still lists Enter: {text:?}");
    }
}
