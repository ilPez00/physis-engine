//! GUI layout persistence: `.physis/gui.json` next to the world.
//!
//! Stores only user choices (mode, last tab, sidebar focus, recent dirs) so a
//! reopened GUI looks the way you left it. A missing or unreadable file is an
//! honest default, never a failure.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Serialized user choices. Every field optional so hand-edited or older
/// files load cleanly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct GuiLayout {
    /// "simple" or "advanced".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Sidebar name of the last open tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspector_open: Option<bool>,
    /// Canonical references only, scoped to this world's layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper_pan: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_mode: Option<bool>,
    /// Recently opened world directories, most recent first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_dirs: Option<Vec<String>>,
    /// "compact" or "comfort" — the chrome density.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<String>,
    /// The graph's cut predicates and kinds (`preds:a,b|kinds:c`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_filters: Option<String>,
    /// Saved width of the left sidebar (None = default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    /// Saved width of the right context panel (None = default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_width: Option<f32>,
    /// Holographic intensity ("low"/"med"/"high").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holo_intensity: Option<String>,
    /// Sidebar groups collapsed by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_collapsed_groups: Option<Vec<String>>,
    /// Command-box history (most recent first), capped at 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd_history: Option<Vec<String>>,
    /// Last selected act-scrubber transaction id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act_scrubber_playhead: Option<String>,
    /// Notebook content zoom factor (0.5..=3.0), default 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notebook_zoom: Option<f32>,
    /// Navigator favorites (most recent first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_favorites: Option<Vec<String>>,
    /// Bottom workbench open + which tab ("receipts"/"verify"/"agent").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench_tab: Option<String>,
    /// Semantic canvas: last focus, breadcrumb path, layout, geometric zoom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_focus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_crumbs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_zoom: Option<f32>,
    /// Geography camera: `[lat, lon, zoom]`. Presentation only; the world and
    /// the selection are separate fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo_camera: Option<[f64; 3]>,
    /// "globe" or "map" — which projection the geography viewport shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo_projection: Option<String>,
    /// World canvas activation overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_field: Option<bool>,
    /// Field tab source (`both`, `nextkb`, `nextkb-full`, `conceptnet`, `demo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_source: Option<String>,
    /// Field tab spatial vs table mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_spatial: Option<bool>,
}

pub(crate) fn path_for(root: &Path) -> std::path::PathBuf {
    root.join(".physis").join("gui.json")
}

/// Load the layout for a world root; any error = defaults.
pub(crate) fn load(root: &Path) -> GuiLayout {
    let mut layout: GuiLayout = std::fs::read(path_for(root))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    layout.sidebar_width = layout.sidebar_width.map(|w| w.clamp(140.0, 500.0));
    layout.context_width = layout.context_width.map(|w| w.clamp(200.0, 600.0));
    layout.canvas_zoom = layout.canvas_zoom.map(|z| z.clamp(0.35, 4.0));
    // A camera that cannot be projected is a missing camera, not a wrong one:
    // the same clamp the UI applies on input, so a hand-edited file cannot
    // open a viewport at zoom 0 or at latitude 500.
    layout.geo_camera = layout.geo_camera.and_then(|[lat, lon, zoom]| {
        let finite = lat.is_finite() && lon.is_finite() && zoom.is_finite();
        finite.then(|| {
            [
                lat.clamp(-90.0, 90.0),
                lon.clamp(-180.0, 180.0),
                zoom.clamp(0.5, 8.0),
            ]
        })
    });
    layout
}

/// Save the layout; failures are reported to the caller but never crash.
pub(crate) fn save(root: &Path, layout: &GuiLayout) -> std::io::Result<()> {
    let path = path_for(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(layout).unwrap_or_else(|_| b"{}".to_vec());
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_preserves_choices() {
        let dir = std::env::temp_dir().join("physis-gui-persist-test");
        std::fs::create_dir_all(&dir).unwrap();
        let layout = GuiLayout {
            mode: Some("advanced".into()),
            tab: Some("Editor".into()),
            focus_mode: Some(true),
            recent_dirs: Some(vec!["/tmp/x".into(), "/tmp/y".into()]),
            density: Some("compact".into()),
            graph_filters: Some("preds:CHANGED_IN|kinds:test".into()),
            sidebar_width: Some(220.0),
            context_width: Some(340.0),
            canvas_focus: Some("file:src/lib.rs".into()),
            canvas_crumbs: Some(vec!["package:physis-gui".into()]),
            canvas_layout: Some("tree".into()),
            canvas_zoom: Some(1.4),
            geo_camera: Some([12.5, 179.0, 2.5]),
            geo_projection: Some("globe".into()),
            canvas_field: Some(true),
            field_source: Some("nextkb-full".into()),
            field_spatial: Some(true),
            ..Default::default()
        };
        save(&dir, &layout).unwrap();
        let back = load(&dir);
        assert_eq!(back.mode.as_deref(), Some("advanced"));
        assert_eq!(back.tab.as_deref(), Some("Editor"));
        assert_eq!(back.focus_mode, Some(true));
        assert_eq!(back.recent_dirs.as_deref().map(|v| v.len()), Some(2));
        assert_eq!(back.density.as_deref(), Some("compact"));
        assert_eq!(
            back.graph_filters.as_deref(),
            Some("preds:CHANGED_IN|kinds:test")
        );
        assert_eq!(back.sidebar_width, Some(220.0));
        assert_eq!(back.context_width, Some(340.0));
        assert_eq!(back.canvas_focus.as_deref(), Some("file:src/lib.rs"));
        assert_eq!(back.canvas_crumbs.as_deref().map(|v| v.len()), Some(1));
        assert_eq!(back.canvas_layout.as_deref(), Some("tree"));
        assert_eq!(back.canvas_zoom, Some(1.4));
        assert_eq!(back.geo_camera, Some([12.5, 179.0, 2.5]));
        assert_eq!(back.geo_projection.as_deref(), Some("globe"));
        assert_eq!(back.canvas_field, Some(true));
        assert_eq!(back.field_source.as_deref(), Some("nextkb-full"));
        assert_eq!(back.field_spatial, Some(true));
        std::fs::remove_file(path_for(&dir)).unwrap();
    }

    #[test]
    fn missing_file_is_default() {
        let dir = std::env::temp_dir().join("physis-gui-persist-missing");
        let _ = std::fs::remove_dir_all(&dir);
        let layout = load(&dir);
        assert!(layout.mode.is_none() && layout.tab.is_none());
    }

    #[test]
    fn loaded_widths_are_clamped_and_old_layouts_remain_optional() {
        let dir = std::env::temp_dir().join(format!("physis-gui-widths-{}", std::process::id()));
        let layout = GuiLayout {
            sidebar_width: Some(100_000.0),
            context_width: Some(-10.0),
            ..Default::default()
        };
        save(&dir, &layout).unwrap();
        let loaded = load(&dir);
        assert_eq!(loaded.sidebar_width, Some(500.0));
        assert_eq!(loaded.context_width, Some(200.0));
        std::fs::write(path_for(&dir), br#"{"tab":"Editor"}"#).unwrap();
        let old = load(&dir);
        assert_eq!(old.tab.as_deref(), Some("Editor"));
        assert!(old.sidebar_width.is_none() && old.context_width.is_none());
        std::fs::remove_file(path_for(&dir)).unwrap();
    }
}

/// A hand-edited or older layout cannot open the viewport somewhere
/// unprojectable, and a camera with a non-finite part is dropped rather
/// than clamped into a plausible-looking wrong place.
#[test]
fn geo_camera_is_clamped_or_dropped() {
    let dir = std::env::temp_dir().join(format!("physis-geo-cam-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let clamped = GuiLayout {
        geo_camera: Some([500.0, -900.0, 0.0]),
        ..GuiLayout::default()
    };
    assert!(save(&dir, &clamped).is_ok());
    let back = load(&dir);
    assert_eq!(back.geo_camera, Some([90.0, -180.0, 0.5]), "clamped");

    let nonfinite = GuiLayout {
        geo_camera: Some([f64::NAN, 0.0, 1.0]),
        ..GuiLayout::default()
    };
    assert!(save(&dir, &nonfinite).is_ok());
    assert_eq!(load(&dir).geo_camera, None, "non-finite is dropped");

    // A file from before this field existed still loads with no camera.
    std::fs::write(path_for(&dir), r#"{"tab":"Theatre"}"#).unwrap();
    let old = load(&dir);
    assert_eq!(old.geo_camera, None);
    assert_eq!(old.tab.as_deref(), Some("Theatre"));
    std::fs::remove_dir_all(&dir).unwrap();
}
