//! HUD visual identity: RGB palette values mirror the GUI
//! (`apps/physis-gui/src/theme.rs`) so the two surfaces read as one product.

use ratatui::style::Color;

/// Primary accent (sky).
pub(crate) const ACCENT: Color = Color::Rgb(91, 207, 250);
/// Warnings.
pub(crate) const WARN: Color = Color::Rgb(240, 180, 91);
/// Secondary text (dim, hints).
pub(crate) const MUTED: Color = Color::Rgb(130, 142, 160);
/// Confirmed / outgoing / selected-positive rows.
pub(crate) const OK: Color = Color::Rgb(126, 217, 151);
/// Refusal / incoming / negative rows.
pub(crate) const BAD: Color = Color::Rgb(255, 121, 121);
/// Structural links, mode headings and focus paths.
pub(crate) const LINK: Color = Color::Rgb(167, 139, 250);
