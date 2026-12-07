//! Theatre: every geo object in the world at its last reported position.
//!
//! One map, no per-layer code: the fold already decided which reports are
//! objects and which were refused, so this view only projects what exists.
//! Identity stays the source's own id — the map places an object, it never
//! names it. Clicking selects through `GuiApp::select`, the one selection
//! owner, so the Objects view and the inspector see the same object.

use std::collections::BTreeMap;

use eframe::egui;
use physis_geo::GeoObservation;

use crate::app::GuiApp;

/// Reports behind geo entities, with the id the world uses for them.
///
/// A report that no longer parses is counted, not dropped silently: the entity
/// exists either way, and a map that quietly omitted it would claim coverage it
/// does not have.
fn plotted(snap: &physis_query::Snapshot) -> (Vec<(String, GeoObservation)>, usize) {
    let by_seq: BTreeMap<u64, &physis_kernel::Observation> =
        snap.observations.iter().map(|o| (o.seq, o)).collect();
    let mut out = Vec::new();
    let mut unreadable = 0;
    for entity in snap.entities.values().filter(|e| e.kind == "geo") {
        let Some(seq) = entity.evidence.iter().max() else {
            unreadable += 1;
            continue;
        };
        match placed(by_seq.get(seq).copied()) {
            // A position outside the globe is not a dot off the edge: the
            // report is unreadable, exactly as the globe projection treats it.
            Some(report)
                if report.lat.is_finite()
                    && report.lon.is_finite()
                    && (-90.0..=90.0).contains(&report.lat)
                    && (-180.0..=180.0).contains(&report.lon) =>
            {
                out.push((entity.id.0.clone(), report))
            }
            _ => unreadable += 1,
        }
    }
    out.sort_by(|a, b| a.1.layer.cmp(&b.1.layer).then(a.1.id.cmp(&b.1.id)));
    (out, unreadable)
}

/// One normalizer for a geo report, in the order the surfaces agree on:
/// typed `lat`/`lon` props first (what the globe projection reads), then the
/// body's own coordinates. The body still supplies identity, layer and time;
/// a props-only row keeps the entity id and is labelled by its layer prop.
///
/// `None` means the report cannot be placed — missing or impossible position.
fn placed(observation: Option<&physis_kernel::Observation>) -> Option<GeoObservation> {
    let observation = observation?;
    let body = serde_json::from_str::<GeoObservation>(&observation.body).ok();
    let prop = |key: &str| observation.get(key).and_then(|v| v.parse::<f64>().ok());
    let from_props = prop("lat")
        .zip(prop("lon"))
        .or_else(|| prop("latitude").zip(prop("longitude")));
    let mut report = body.or_else(|| {
        from_props.map(|(lat, lon)| GeoObservation {
            id: observation.subject.clone(),
            layer: observation
                .get("layer")
                .unwrap_or("unclassified")
                .to_string(),
            lat,
            lon,
            seq: observation.seq,
            observed_at: observation.at.to_rfc3339(),
            freshness_secs: 0,
            label: None,
        })
    })?;
    if let Some((lat, lon)) = from_props {
        // Props win only when the body has no usable position of its own.
        if !report.lat.is_finite() || !(-90.0..=90.0).contains(&report.lat) {
            report.lat = lat;
        }
        if !report.lon.is_finite() || !(-180.0..=180.0).contains(&report.lon) {
            report.lon = lon;
        }
    }
    Some(report)
}

/// Which projection the geography viewport is showing. Switching it changes
/// only geometry: identity, layers, evidence and the time cut are untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeoProjection {
    Globe,
    Map,
}

impl GeoProjection {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Globe => "Globe",
            Self::Map => "Map",
        }
    }
}

/// Where the viewport is looking: the point at its centre and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GeoView {
    pub center_lat: f64,
    pub center_lon: f64,
    pub zoom: f32,
}

impl Default for GeoView {
    fn default() -> Self {
        Self {
            center_lat: 0.0,
            center_lon: 0.0,
            zoom: 1.0,
        }
    }
}

/// The engine page for a viewport: build the query from the covered box and
/// let `physis_geo::theatre` collapse it, so the viewport shows exactly what a
/// bounded query would return rather than the whole folded world.
pub(crate) fn viewport_page(
    reports: &[GeoObservation],
    mode: GeoProjection,
    view: GeoView,
    layers: &[String],
) -> Result<physis_geo::TheatrePage, physis_geo::TheatreError> {
    // The bounding box of a hemisphere *is* the whole world: near the poles a
    // globe sees every longitude. Asking ±90 degrees would exclude a visible
    // point at lon 100 from a view centred on lon 0 at lat 80, before culling
    // ever ran. So the globe asks the full longitude range and lets the
    // projection decide what faces away.
    let narrow_lat = match mode {
        GeoProjection::Map => (90.0 / view.zoom as f64).min(90.0),
        // A globe is always a full hemisphere, and zoom scales the sphere
        // rather than the field of view; culling by the panel does the rest.
        GeoProjection::Globe => 90.0,
    };
    let map_half_lon = (180.0 / view.zoom as f64).min(179.999_999);
    let (west, east) = match mode {
        GeoProjection::Globe => (-180.0, 180.0),
        GeoProjection::Map if map_half_lon >= 90.0 => (
            (view.center_lon - map_half_lon).max(-180.0),
            (view.center_lon + map_half_lon).min(180.0),
        ),
        GeoProjection::Map => (
            (view.center_lon - map_half_lon + 180.0).rem_euclid(360.0) - 180.0,
            (view.center_lon + map_half_lon + 180.0).rem_euclid(360.0) - 180.0,
        ),
    };
    let query_box = physis_geo::BBox {
        south: (view.center_lat - narrow_lat).max(-90.0),
        north: (view.center_lat + narrow_lat).min(90.0),
        west,
        east,
    };
    let query = physis_geo::TheatreQuery {
        bbox: Some(query_box),
        layers: layers.to_vec(),
        as_of: None,
    };
    physis_geo::theatre(reports, &query, physis_geo::Limits::default())
}

/// Classify one report for the current viewport. Pure, so the counts line and
/// the painter cannot disagree about what "drawn" means.
pub(crate) fn classify(
    mode: GeoProjection,
    rect: egui::Rect,
    view: GeoView,
    lat: f64,
    lon: f64,
) -> Option<egui::Pos2> {
    let at = screen(mode, rect, view, lat, lon)?;
    rect.contains(at).then_some(at)
}

/// The world-space view of a viewport: which box it covers, expressed for the
/// bounded engine query. A viewport centred near the seam therefore asks for a
/// crossing box instead of being narrowed to fit the non-crossing form.
pub(crate) fn visible_box(view: GeoView) -> physis_geo::BBox {
    // One zoom doubles the centre offset, so the visible span halves as zoom
    // rises; the default view covers the whole world.
    let half_lat = (90.0 / view.zoom as f64).min(90.0);
    let half_lon = (180.0 / view.zoom as f64).min(180.0);
    let south = (view.center_lat - half_lat).max(-90.0);
    let north = (view.center_lat + half_lat).min(90.0);
    let (west, east) = if half_lon >= 180.0 {
        (-180.0, 180.0)
    } else {
        // Shift by +180 so the modulus lands in [-180, 180): a box that runs
        // past the seam comes out with west > east, which is the crossing form
        // the engine now accepts.
        (
            (view.center_lon - half_lon + 180.0).rem_euclid(360.0) - 180.0,
            (view.center_lon + half_lon + 180.0).rem_euclid(360.0) - 180.0,
        )
    };
    physis_geo::BBox {
        south,
        west,
        north,
        east,
    }
}

/// Equirectangular map centred on `view`. At the default view this is exactly
/// the whole-world fit it replaced.
fn project_map(rect: egui::Rect, view: GeoView, lat: f64, lon: f64) -> Option<egui::Pos2> {
    let mut dlon = lon - view.center_lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let x = rect.center().x + (dlon / 360.0) as f32 * rect.width() * view.zoom;
    let y = rect.center().y - ((lat - view.center_lat) / 180.0) as f32 * rect.height() * view.zoom;
    Some(egui::pos2(x, y))
}

/// Orthographic globe centred on `view`. `None` means the point faces away:
/// the far hemisphere is not drawn and cannot be clicked.
fn project_globe(rect: egui::Rect, view: GeoView, lat: f64, lon: f64) -> Option<egui::Pos2> {
    let (lat0, lon0) = (view.center_lat.to_radians(), view.center_lon.to_radians());
    let (la, lo) = (lat.to_radians(), lon.to_radians());
    let dlon = lo - lon0;
    let depth = lat0.sin() * la.sin() + lat0.cos() * la.cos() * dlon.cos();
    if depth < 0.0 {
        return None;
    }
    let x = la.cos() * dlon.sin();
    let y = lat0.cos() * la.sin() - lat0.sin() * la.cos() * dlon.cos();
    let r = rect.width().min(rect.height()) * 0.48 * view.zoom;
    Some(egui::pos2(
        rect.center().x + x as f32 * r,
        rect.center().y - y as f32 * r,
    ))
}

/// The one entry point every dot and grid line goes through, so a mode switch
/// cannot change what is plotted — only where it lands.
fn screen(
    mode: GeoProjection,
    rect: egui::Rect,
    view: GeoView,
    lat: f64,
    lon: f64,
) -> Option<egui::Pos2> {
    match mode {
        GeoProjection::Map => project_map(rect, view, lat, lon),
        GeoProjection::Globe => project_globe(rect, view, lat, lon),
    }
}

pub fn theatre(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Theatre");
    ui.label(crate::theme::muted(
        "Geo objects at their last reported position. The source's own id is the identity; a position never is.",
    ));
    ui.separator();

    let Some(rt) = app.rt.as_ref() else {
        ui.label("No world loaded. Observe a folder or publish an import first.");
        return;
    };
    let (all, unreadable) = plotted(&rt.snap);
    if all.is_empty() {
        ui.label("This world has no geo objects.");
        ui.label(crate::theme::muted(
            "Source reports that were refused or failed validation derive no object, so none is shown here.",
        ));
        if unreadable > 0 {
            ui.colored_label(
                crate::theme::DANGER,
                format!("{unreadable} geo object(s) cannot be re-read from evidence"),
            );
        }
        return;
    }

    // Layer filter: counts come from what is present, never from a fixed list.
    let mut layers: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, report) in &all {
        *layers.entry(report.layer.as_str()).or_insert(0) += 1;
    }
    let mut show: BTreeMap<String, bool> = BTreeMap::new();
    for layer in layers.keys() {
        let on = app.theatre_layers.get(*layer).copied().unwrap_or(true);
        show.insert((*layer).to_string(), on);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("layers:");
        for (layer, count) in &layers {
            let mut on = show[*layer];
            if ui.checkbox(&mut on, format!("{layer} ({count})")).changed() {
                app.theatre_layers.insert((*layer).to_string(), on);
            }
        }
    });
    // The viewport is answered by the same bounded query the engine serves,
    // so zoom narrows what is drawn instead of merely shrinking it. A refused
    // query falls back to the folded set and says so.
    let enabled: Vec<String> = show
        .iter()
        .filter(|(_, on)| **on)
        .map(|(layer, _)| layer.clone())
        .collect();
    let by_report: BTreeMap<(&str, &str), &String> = all
        .iter()
        .map(|(id, r)| ((r.layer.as_str(), r.id.as_str()), id))
        .collect();
    let page = viewport_page(
        &all.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(),
        app.geo_projection,
        app.geo_view,
        &enabled,
    );
    let (shown, cut, query_note) = match page {
        Ok(page) => {
            let entities: Vec<(String, GeoObservation)> = page
                .objects
                .into_iter()
                .map(|r| {
                    let id = by_report
                        .get(&(r.layer.as_str(), r.id.as_str()))
                        .map(|s| (*s).clone())
                        .unwrap_or_else(|| r.id.clone());
                    (id, r)
                })
                .collect();
            let note = (page.runs_merged > 1)
                .then(|| format!("query answered across {} runs", page.runs_merged));
            (entities, page.truncated, note)
        }
        Err(e) => {
            // Never silently draw the whole world when the box was refused.
            (Vec::new(), false, Some(format!("query refused: {e}")))
        }
    };

    // `drawn` is filled by the paint loop below; the counts line is rendered
    // after it so "N drawn" cannot be the pre-cull number.
    let mut drawn = 0usize;
    let mut outside = 0usize;

    // Projection switch: same objects, same selection, same cut. The centre and
    // scale survive the switch because they live in the view, not the painter.
    let mut view = app.geo_view;
    let mut mode = app.geo_projection;
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::theme::muted("projection:"));
        for candidate in [GeoProjection::Globe, GeoProjection::Map] {
            if ui
                .selectable_label(mode == candidate, candidate.label())
                .on_hover_text("changes the projection only; the selection and evidence stay")
                .clicked()
            {
                mode = candidate;
            }
        }
        ui.separator();
        if crate::theme::small_btn(ui, "−").clicked() {
            view.zoom = (view.zoom / 1.25).max(0.5);
        }
        if crate::theme::small_btn(ui, "+").clicked() {
            view.zoom = (view.zoom * 1.25).min(8.0);
        }
        // State the box the viewport covers, so a Pacific viewport says it
        // crosses the seam instead of leaving the reader to infer it.
        let covered = visible_box(view);
        let (lat_span, lon_span) = covered.spans();
        ui.label(crate::theme::muted(&format!(
            "{:.2}×  ·  {:.1}°, {:.1}°  ·  {:.0}°×{:.0}°{}{}",
            view.zoom,
            view.center_lat,
            view.center_lon,
            lat_span,
            lon_span,
            if covered.crossing() {
                "  ·  spans the antimeridian"
            } else {
                ""
            },
            if lon_span > 180.0 || lat_span > 180.0 {
                "  ·  over the query ceiling"
            } else {
                ""
            }
        )));
        if let Some(id) = app.workspace.selection.clone() {
            if crate::theme::small_btn(ui, "center on selection").clicked() {
                if let Some((_, report)) = all.iter().find(|(shown_id, _)| *shown_id == id) {
                    view.center_lat = report.lat;
                    view.center_lon = report.lon;
                }
            }
        }
    });
    app.geo_view = view;
    let switched = app.geo_projection != mode;
    app.geo_projection = mode;
    let _ = switched;

    let size = egui::vec2(ui.available_width(), 420.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, crate::theme::RECESSED);
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, crate::theme::LINE),
        egui::StrokeKind::Inside,
    );
    // Graticule: a coarse grid so a dot's place reads as a place, not a pixel.
    // Every line goes through the same projection as the dots, so the two
    // modes cannot disagree about where a coordinate lies.
    for step in [-120i64, -60, 0, 60, 120] {
        if let Some(x) = screen_mode(mode, rect, view, 0.0, step as f64) {
            if rect.left() <= x.x && x.x <= rect.right() {
                painter.line_segment(
                    [egui::pos2(x.x, rect.top()), egui::pos2(x.x, rect.bottom())],
                    egui::Stroke::new(1.0, crate::theme::LINE),
                );
            }
        }
    }
    for step in [-60i64, 0, 60] {
        if let Some(y) = screen_mode(mode, rect, view, step as f64, view.center_lon) {
            if rect.top() <= y.y && y.y <= rect.bottom() {
                painter.line_segment(
                    [egui::pos2(rect.left(), y.y), egui::pos2(rect.right(), y.y)],
                    egui::Stroke::new(1.0, crate::theme::LINE),
                );
            }
        }
    }
    if mode == GeoProjection::Globe {
        let r = rect.width().min(rect.height()) * 0.48 * view.zoom;
        painter.circle_stroke(rect.center(), r, egui::Stroke::new(1.0, crate::theme::LINE));
    }

    let mut nearest: Option<(f32, String)> = None;
    let mut hidden = 0usize;
    for (id, report) in shown.iter() {
        let Some(at) = classify(mode, rect, view, report.lat, report.lon) else {
            // Either the globe hides it or it falls outside the panel; the
            // caller distinguishes a globe backface from a box miss below.
            if screen_mode(mode, rect, view, report.lat, report.lon).is_none() {
                hidden += 1;
            } else {
                outside += 1;
            }
            continue;
        };
        drawn += 1;
        painter.circle_filled(at, 2.5, crate::theme::ACCENT);
        if let Some(pos) = response.hover_pos() {
            let distance = pos.distance(at);
            if distance <= 8.0 && nearest.as_ref().is_none_or(|(best, _)| distance < *best) {
                nearest = Some((distance, id.clone()));
            }
        }
    }
    if let Some((_, id)) = &nearest {
        if let Some((_, report)) = shown.iter().find(|(shown_id, _)| shown_id == id) {
            painter.text(
                rect.left_top() + egui::vec2(8.0, 8.0),
                egui::Align2::LEFT_TOP,
                format!(
                    "{} · {}\n{} · seq {} · {}",
                    report.id, report.layer, report.observed_at, report.seq, id
                ),
                egui::FontId::proportional(12.0),
                crate::theme::TEXT,
            );
        }
    }
    ui.label(crate::theme::muted(&format!(
        "{drawn} of {} object(s) drawn · {} layer(s){}{}{}{}",
        shown.len(),
        layers.len(),
        if outside > 0 {
            format!(" · {outside} outside this view")
        } else {
            String::new()
        },
        if cut {
            " · TRUNCATED at the ceiling"
        } else {
            ""
        },
        if unreadable > 0 {
            format!(" · {unreadable} unreadable")
        } else {
            String::new()
        },
        query_note
            .as_deref()
            .map(|n| format!(" · {n}"))
            .unwrap_or_default()
    )));
    if hidden > 0 {
        ui.label(crate::theme::muted(&format!(
            "{hidden} object(s) face away from the globe at this centre — switch to Map or centre on them"
        )));
    }
    if let Some((_, id)) = nearest {
        // One click selects; it never switches tabs, so the map stays visible.
        app.select(id);
    }
}

/// Name the projection helper without shadowing the `mode` binding above.
fn screen_mode(
    mode: GeoProjection,
    rect: egui::Rect,
    view: GeoView,
    lat: f64,
    lon: f64,
) -> Option<egui::Pos2> {
    screen(mode, rect, view, lat, lon)
}

#[cfg(test)]
mod tests {
    use super::{classify, plotted, screen, viewport_page, visible_box, GeoProjection, GeoView};
    use physis_geo::GeoObservation;
    use std::collections::BTreeMap;

    fn snapshot_with_geo() -> physis_query::Snapshot {
        let body = r#"{"id":"usgs:ak123","layer":"quakes","lat":61.2,"lon":-149.9,"seq":0,"observed_at":"2026-11-11T00:00:00Z","freshness_secs":0,"label":"M 4.1"}"#;
        let mut observation =
            physis_kernel::Observation::new("geo:usgs", "geo:usgs:quakes:ak123").with_body(body);
        observation.seq = 7;
        let broken = physis_kernel::Observation::new("geo:usgs", "geo:usgs:quakes:ak999")
            .with_body("not json");
        let mut entities = BTreeMap::new();
        for (id, evidence) in [
            ("geo:usgs:quakes:ak123", vec![7u64]),
            ("geo:usgs:quakes:ak999", vec![8u64]),
        ] {
            entities.insert(
                id.to_string(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(id.to_string()),
                    kind: "geo".into(),
                    label: "M 4.1".into(),
                    evidence,
                },
            );
        }
        let mut broken = broken;
        broken.seq = 8;
        physis_query::Snapshot {
            entities,
            observations: vec![observation, broken],
            ..Default::default()
        }
    }

    /// A geo object is plotted from its evidence body; one whose body does not
    /// re-read is counted as unreadable, never silently dropped.
    #[test]
    fn plotted_reports_objects_and_counts_unreadable_ones() {
        let snap = snapshot_with_geo();
        let (rows, unreadable) = plotted(&snap);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "geo:usgs:quakes:ak123");
        assert_eq!(rows[0].1.label.as_deref(), Some("M 4.1"));
        assert_eq!(unreadable, 1);
    }

    /// G1/G3: both surfaces place a row from typed props OR from its body,
    /// under the same canonical id and evidence. No row is on one surface only;
    /// an impossible position is plotted by neither.
    #[test]
    fn theatre_and_globe_projection_agree_on_identity() {
        use physis_kernel::Observation;

        fn report(id: &str, lat: f64, lon: f64) -> String {
            format!(
                r#"{{"id":"{id}","layer":"quakes","lat":{lat},"lon":{lon},"seq":0,"observed_at":"2026-11-11T00:00:00Z","freshness_secs":0,"label":"M 4.1"}}"#
            )
        }
        fn observation(
            seq: u64,
            key: &str,
            body: Option<String>,
            props: &[(&str, &str)],
        ) -> Observation {
            let mut o = Observation::new("geo:usgs", key);
            if let Some(body) = body {
                o = o.with_body(body);
            }
            for (k, v) in props {
                o = o.prop(*k, *v);
            }
            o.seq = seq;
            o
        }

        let parts = [
            // Both surfaces can place it; same label as ak2 on purpose.
            (
                7,
                "geo:usgs:quakes:ak1",
                Some(report("usgs:ak1", 10.0, 20.0)),
                vec![("lat", "10.0"), ("lon", "20.0")],
            ),
            // Props only: the globe places it, the body-driven view cannot.
            (
                8,
                "geo:usgs:quakes:ak2",
                None,
                vec![("lat", "-1.0"), ("lon", "2.0")],
            ),
            // Body only: the native view places it, the globe has no props.
            (
                9,
                "geo:usgs:quakes:ak3",
                Some(report("usgs:ak3", 30.0, 40.0)),
                vec![],
            ),
            // Impossible position: neither may invent a point.
            (
                10,
                "geo:usgs:quakes:ak4",
                Some(report("usgs:ak4", 515.0, 20.0)),
                vec![("lat", "515.0"), ("lon", "20.0")],
            ),
        ];
        let mut snapshot = physis_query::Snapshot::default();
        let mut observations = Vec::new();
        for (seq, key, body, props) in parts.iter() {
            snapshot.entities.insert(
                key.to_string(),
                physis_query::Entity {
                    id: physis_kernel::EntityId(key.to_string()),
                    kind: "geo".into(),
                    label: "M 4.1".into(),
                    evidence: vec![*seq],
                },
            );
            observations.push(observation(*seq, key, body.clone(), props));
        }
        snapshot.observations = observations.clone();

        let (rows, unreadable) = plotted(&snapshot);
        let theatre_ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            theatre_ids,
            vec![
                "geo:usgs:quakes:ak1",
                "geo:usgs:quakes:ak3",
                "geo:usgs:quakes:ak2"
            ],
            "props-only rows are placed too; the impossible position is not"
        );
        let ak2 = rows.iter().find(|(id, _)| id.ends_with("ak2")).unwrap();
        assert_eq!(
            (ak2.1.lat, ak2.1.lon),
            (-1.0, 2.0),
            "typed props place the row"
        );
        assert_eq!(
            ak2.1.layer, "unclassified",
            "no layer prop, no invented layer"
        );
        assert_eq!(unreadable, 1, "only the impossible position is unreadable");

        // Clearance is an input, not a request convenience: with no admitted
        // actor the projection stays public and withholds internal rows.
        let public =
            physis_runtime::investigation::project(&observations, &serde_json::json!({}), None)
                .expect("project omits no request field");
        assert_eq!(public["clearance"], "public");
        assert!(
            public["features"].as_array().unwrap().is_empty(),
            "no admission, no features"
        );
        let globe = physis_runtime::investigation::project(
            &observations,
            &serde_json::json!({"clearance": "internal"}),
            Some(1),
        )
        .expect("project omits no request field");
        assert_eq!(globe["clearance"], "internal");
        let features = globe["features"].as_array().unwrap();
        let placed = |id: &str| {
            features
                .iter()
                .find(|f| f["subject"] == id)
                .and_then(|f| f["lat"].as_f64().zip(f["lon"].as_f64()))
        };
        assert_eq!(placed("geo:usgs:quakes:ak1"), Some((10.0, 20.0)));
        assert_eq!(placed("geo:usgs:quakes:ak2"), Some((-1.0, 2.0)));
        assert_eq!(
            placed("geo:usgs:quakes:ak3"),
            Some((30.0, 40.0)),
            "a body-only row is placed by both surfaces"
        );
        assert_eq!(
            placed("geo:usgs:quakes:ak4"),
            None,
            "impossible latitude is never placed"
        );
        // Identity is the canonical subject, never the shared label.
        assert_eq!(features.len(), 4);
        assert!(features.iter().all(|f| f["subject"]
            .as_str()
            .unwrap()
            .starts_with("geo:usgs:quakes:ak")));
        assert_eq!(
            globe["unmapped"], 1,
            "only the impossible position is unmapped"
        );
    }

    /// G2: the switch changes the projection only. The centre coordinate lands
    /// on the same screen point in both modes, scale acts on both, a far
    /// hemisphere point is absent (never a guessed dot), and the plotted
    /// evidence is identical either way.
    #[test]
    fn theatre_switch_preserves_scope_and_center() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0));
        let view = GeoView {
            center_lat: 10.0,
            center_lon: 20.0,
            zoom: 1.0,
        };
        for mode in [GeoProjection::Globe, GeoProjection::Map] {
            let centre = screen(mode, rect, view, 10.0, 20.0).expect("centre is visible");
            assert!(
                centre.distance(rect.center()) < 1.0,
                "{mode:?} must keep the centre at the viewport centre"
            );
        }

        // A point on the far side exists on the map and not on the globe.
        let far = (10.0, -160.0);
        assert!(screen(GeoProjection::Map, rect, view, far.0, far.1).is_some());
        assert!(
            screen(GeoProjection::Globe, rect, view, far.0, far.1).is_none(),
            "the far hemisphere must not be drawn or clickable"
        );

        // Zoom scales both modes around the same centre, and the plotted
        // evidence does not depend on the mode at all.
        let near = (20.0, 30.0);
        let close = GeoView { zoom: 2.0, ..view };
        for mode in [GeoProjection::Globe, GeoProjection::Map] {
            let one = screen(mode, rect, view, near.0, near.1).unwrap();
            let two = screen(mode, rect, close, near.0, near.1).unwrap();
            let d1 = one.distance(rect.center());
            let d2 = two.distance(rect.center());
            assert!(
                (d2 - 2.0 * d1).abs() < 0.5,
                "{mode:?} zoom must double the offset"
            );
        }
        let (rows, unreadable) = plotted(&snapshot_with_geo());
        assert_eq!(rows.len(), 1);
        assert_eq!(
            unreadable, 1,
            "the switch never changes what the world holds"
        );
    }

    /// Parity with the browser Evidence globe, whose own `project()` is pinned
    /// to `research/semantic-cad-workbench/geo-projection-golden.json` by
    /// `scripts/check-geo-projection-parity.py`. Same centre, same radius, same
    /// rotation: the native globe must land on the same pixels.
    #[test]
    fn globe_matches_the_browser_evidence_golden_table() {
        let golden: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../research/semantic-cad-workbench/geo-projection-golden.json"
        ))
        .expect("golden table parses");
        let centre = &golden["center"];
        let (cx, cy) = (
            centre[0].as_f64().unwrap() as f32,
            centre[1].as_f64().unwrap() as f32,
        );
        let radius = golden["radius"].as_f64().unwrap() as f32;
        let rotation = golden["rotation"].as_f64().unwrap();
        // A square panel whose half-height is the golden radius, so
        // `rect.width().min(rect.height()) * 0.48` equals `radius` at zoom 1.
        let side = radius / 0.48;
        let rect = egui::Rect::from_min_size(
            egui::pos2(cx - side / 2.0, cy - side / 2.0),
            egui::vec2(side, side),
        );
        let view = GeoView {
            center_lat: 0.0,
            center_lon: rotation,
            zoom: 1.0,
        };
        for row in golden["rows"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap();
            let lat = row["lat"].as_f64().unwrap();
            let lon = row["lon"].as_f64().unwrap();
            let expected = (
                row["x"].as_f64().unwrap() as f32,
                row["y"].as_f64().unwrap() as f32,
            );
            match screen(GeoProjection::Globe, rect, view, lat, lon) {
                Some(at) => assert!(
                    (at.x - expected.0).abs() < 0.01 && (at.y - expected.1).abs() < 0.01,
                    "{name}: native ({}, {}) vs browser ({}, {})",
                    at.x,
                    at.y,
                    expected.0,
                    expected.1
                ),
                None => assert!(
                    !row["front"].as_bool().unwrap(),
                    "{name}: native refuses a point the browser draws"
                ),
            }
        }
    }

    /// The viewport is limited by the same bounded query the engine serves, so
    /// zooming actually narrows what is shown and the counts describe that
    /// answer — not the whole folded world.
    #[test]
    fn viewport_page_narrows_with_zoom_and_reports_its_runs() {
        let reports: Vec<GeoObservation> = [
            ("near", 0.0, 0.0),
            ("far-west", 0.0, -170.0),
            ("far-east", 0.0, 170.0),
        ]
        .iter()
        .enumerate()
        .map(|(seq, (id, lat, lon))| GeoObservation {
            id: (*id).into(),
            layer: "quakes".into(),
            lat: *lat,
            lon: *lon,
            seq: seq as u64,
            observed_at: "2026-11-26T00:00:00Z".into(),
            freshness_secs: 0,
            label: None,
        })
        .collect();

        let whole = viewport_page(&reports, GeoProjection::Map, GeoView::default(), &[]).unwrap();
        assert_eq!(whole.objects.len(), 3, "the default view covers the world");
        assert_eq!(
            whole.runs_merged, 2,
            "a whole-world ask is one answer built from two runs"
        );

        let zoomed = viewport_page(
            &reports,
            GeoProjection::Map,
            GeoView {
                zoom: 4.0,
                ..GeoView::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            zoomed
                .objects
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            vec!["near"],
            "at 4x only the nearby report is in the query box"
        );

        let centred_east = viewport_page(
            &reports,
            GeoProjection::Map,
            GeoView {
                center_lon: 170.0,
                zoom: 4.0,
                ..GeoView::default()
            },
            &[],
        )
        .unwrap();
        assert!(
            centred_east.objects.iter().any(|o| o.id == "far-east"),
            "a viewport centred near the seam finds it"
        );

        // The globe asks the full longitude range: at lat 80 a view centred on
        // lon 0 can see lon 100, so a ±90 ask would drop a visible object
        // before culling ever ran.
        let reports_high = vec![GeoObservation {
            id: "polar".into(),
            layer: "quakes".into(),
            lat: 80.0,
            lon: 100.0,
            seq: 1,
            observed_at: "2026-11-26T00:00:00Z".into(),
            freshness_secs: 0,
            label: None,
        }];
        let seen = viewport_page(
            &reports_high,
            GeoProjection::Globe,
            GeoView {
                center_lat: 80.0,
                center_lon: 0.0,
                zoom: 1.0,
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            seen.objects
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            vec!["polar"],
            "a high-latitude object 100 degrees away is still asked for"
        );

        // Layer filtering is part of the query, not a post-filter.
        let none = viewport_page(
            &reports,
            GeoProjection::Map,
            GeoView::default(),
            &["flights".to_string()],
        )
        .unwrap();
        assert!(none.objects.is_empty(), "{none:?}");
    }

    /// What counts as "drawn" is decided in one place, and a point outside the
    /// panel or behind the globe is counted separately — never folded into the
    /// drawn total.
    #[test]
    fn classify_separates_drawn_outside_and_facing_away() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, 180.0));
        let view = GeoView::default();

        let centre = classify(GeoProjection::Map, rect, view, 0.0, 0.0);
        assert!(centre.is_some_and(|p| rect.contains(p)), "centre is drawn");

        // Zoomed in: a far-away point projects outside the panel.
        let zoomed = GeoView {
            zoom: 4.0,
            ..GeoView::default()
        };
        assert!(
            classify(GeoProjection::Map, rect, zoomed, 70.0, 170.0).is_none(),
            "outside the panel is not drawn"
        );

        // A backface is refused at the projection, not merely off-panel.
        let globe = classify(GeoProjection::Globe, rect, view, 0.0, 180.0);
        assert!(globe.is_none(), "the far side of the globe is not drawn");
        assert!(
            screen(GeoProjection::Globe, rect, view, 0.0, 180.0).is_none(),
            "and it is refused by the projection itself"
        );
        assert!(
            screen(GeoProjection::Map, rect, view, 0.0, 180.0).is_some(),
            "while the map places the same coordinate"
        );
    }

    /// The viewport asks the engine for what it actually covers: centred near
    /// the seam the box crosses it, and zooming narrows the box rather than
    /// sliding a clipped window.
    #[test]
    fn visible_box_follows_the_view_and_crosses_the_seam() {
        let whole = visible_box(GeoView::default());
        assert_eq!(
            (whole.south, whole.west, whole.north, whole.east),
            (-90.0, -180.0, 90.0, 180.0)
        );

        let pacific = visible_box(GeoView {
            center_lat: 0.0,
            center_lon: 179.0,
            zoom: 4.0,
        });
        assert!(
            pacific.west > pacific.east,
            "a viewport at 179E must ask for a crossing box: {pacific:?}"
        );
        assert!(
            pacific.west >= 134.0 && pacific.west <= 136.0,
            "{pacific:?}"
        );
        assert!(
            pacific.east <= -134.0 && pacific.east >= -136.0,
            "{pacific:?}"
        );

        let zoomed = visible_box(GeoView {
            center_lat: 10.0,
            center_lon: 0.0,
            zoom: 4.0,
        });
        assert_eq!(zoomed.spans().1, 90.0, "zoom narrows the box");
        assert_eq!(zoomed.spans().0, 45.0);
        assert_eq!(zoomed.north, 32.5, "clamped to the pole");

        // Beyond a whole world the box saturates rather than inverting.
        let saturated = visible_box(GeoView {
            zoom: 0.1,
            ..GeoView::default()
        });
        assert_eq!((saturated.west, saturated.east), (-180.0, 180.0));
    }

    /// Antimeridian and poles: a point just across 180° is adjacent, not a
    /// whole world away, and the poles are placeable without a divide-by-zero
    /// or a NaN screen point. Nothing here may return a non-finite position.
    #[test]
    fn map_wraps_the_antimeridian_and_survives_the_poles() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, 180.0));

        // Centred on 179°E, a point at 179°W is one degree east of centre.
        let east = GeoView {
            center_lat: 0.0,
            center_lon: 179.0,
            zoom: 1.0,
        };
        let near = screen(GeoProjection::Map, rect, east, 0.0, -179.0).unwrap();
        let centre = screen(GeoProjection::Map, rect, east, 0.0, 179.0).unwrap();
        assert!(
            near.x > centre.x,
            "across the antimeridian must be adjacent east, not a wrap west: {near:?} vs {centre:?}"
        );
        assert!(
            (near.x - centre.x - 2.0).abs() < 0.5,
            "two degrees of longitude at this scale: {near:?} vs {centre:?}"
        );

        // The reverse direction, centred on 179°W looking east at 179°E.
        let west = GeoView {
            center_lat: 0.0,
            center_lon: -179.0,
            zoom: 1.0,
        };
        let back = screen(GeoProjection::Map, rect, west, 0.0, 179.0).unwrap();
        let west_centre = screen(GeoProjection::Map, rect, west, 0.0, -179.0).unwrap();
        assert!(back.x < west_centre.x, "and the symmetric case too");

        // Poles: finite points in both projections, and the globe's own pole
        // sits on the meridian of the view.
        for mode in [GeoProjection::Map, GeoProjection::Globe] {
            for lat in [90.0, -90.0] {
                let at = screen(mode, rect, GeoView::default(), lat, 0.0)
                    .unwrap_or_else(|| panic!("{mode:?} must place the pole at {lat}"));
                assert!(
                    at.x.is_finite() && at.y.is_finite(),
                    "{mode:?} {lat}: {at:?}"
                );
                assert!(rect.contains(at), "{mode:?} {lat} inside the panel: {at:?}");
            }
        }
        let north = screen(GeoProjection::Globe, rect, GeoView::default(), 90.0, 0.0).unwrap();
        let south = screen(GeoProjection::Globe, rect, GeoView::default(), -90.0, 0.0).unwrap();
        assert!((north.x - rect.center().x).abs() < 1.0, "{north:?}");
        assert!((south.x - rect.center().x).abs() < 1.0, "{south:?}");
        assert!(north.y < south.y, "north is above south");

        // A pole seen from the far side is behind the globe, not on its limb.
        let below = screen(GeoProjection::Globe, rect, GeoView::default(), -90.0, 0.0);
        assert!(below.is_some(), "the south pole is visible from a 0,0 view");
        let flipped = GeoView {
            center_lat: -90.0,
            center_lon: 0.0,
            zoom: 1.0,
        };
        assert!(
            screen(GeoProjection::Globe, rect, flipped, 90.0, 0.0).is_none(),
            "the north pole is behind a south-pole view"
        );
    }

    /// The projection puts the corners where a reader expects: north-west at
    /// the top-left, south-east at the bottom-right, null island in the middle.
    #[test]
    fn projection_maps_degrees_to_the_panel() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, 180.0));
        let view = GeoView::default();
        assert_eq!(
            screen(GeoProjection::Map, rect, view, 90.0, -180.0),
            Some(egui::pos2(0.0, 0.0))
        );
        assert_eq!(
            screen(GeoProjection::Map, rect, view, -90.0, 180.0),
            Some(egui::pos2(360.0, 180.0))
        );
        assert_eq!(
            screen(GeoProjection::Map, rect, view, 0.0, 0.0),
            Some(egui::pos2(180.0, 90.0))
        );
    }
}
