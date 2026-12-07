//! Bounded geo query for the situational map ("theatre").
//!
//! A geo object is one observation, keyed by the **source's own** identifier
//! (ICAO hex, MMSI, NORAD id, USGS event id), never by a position or a display
//! name: a track keyed by position forks every time the object moves.
//!
//! This crate is deliberately pure. Adapters build [`GeoObservation`] values and
//! the caller supplies them; nothing here reads the network, the store or the
//! clock. That keeps the rules below testable against a hand-written log, which
//! is the only way to distinguish "no objects in this box" from "no objects at
//! all" with a real assertion.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod bridge;
pub mod source;

/// One geo observation: a source's report of an object at a place and time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoObservation {
    /// Source-native identity, e.g. `icao:4b1814`, `mmsi:366999999`, `norad:25544`.
    /// Two sources reporting the same physical object keep two ids until an
    /// explicit alias exists.
    pub id: String,
    /// Layer the report belongs to: `flights`, `sats`, `quakes`, `cyber`, …
    pub layer: String,
    pub lat: f64,
    pub lon: f64,
    /// Observation sequence that backs this report.
    pub seq: u64,
    /// Source-reported time (RFC 3339); event time for an event feed.
    pub observed_at: String,
    /// Data age when recorded, in seconds; not proof of provider refresh health.
    pub freshness_secs: u64,
    /// Display label from the source; never used as identity.
    pub label: Option<String>,
}

/// Hard ceilings. Over-limit is a refusal that names the limit, never a silent cut.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub max_objects: usize,
    pub max_layers: usize,
    pub max_bbox_degrees: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_objects: 5_000,
            max_layers: 8,
            max_bbox_degrees: 180.0,
        }
    }
}

/// A bounding box in degrees.
///
/// `west > east` means a box that crosses the antimeridian (RFC 7946 §5.2), not
/// a mistake: a Pacific viewport is the common case. It is interpreted as two
/// longitude runs, `[west, 180]` and `[-180, east]`, and never silently
/// widened to the 355° box in between.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BBox {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl BBox {
    fn validate(self) -> Result<Self, TheatreError> {
        let finite = [self.south, self.west, self.north, self.east]
            .iter()
            .all(|v| v.is_finite());
        if !finite {
            return Err(TheatreError::InvalidBBox("non-finite coordinate".into()));
        }
        if !(-90.0..=90.0).contains(&self.south) || !(-90.0..=90.0).contains(&self.north) {
            return Err(TheatreError::InvalidBBox("latitude outside -90..90".into()));
        }
        if !(-180.0..=180.0).contains(&self.west) || !(-180.0..=180.0).contains(&self.east) {
            return Err(TheatreError::InvalidBBox(
                "longitude outside -180..180".into(),
            ));
        }
        if self.south > self.north {
            return Err(TheatreError::InvalidBBox("south is above north".into()));
        }
        Ok(self)
    }

    /// True when this box crosses the antimeridian (`west > east`).
    pub fn crossing(self) -> bool {
        self.west > self.east
    }

    /// True when `(lat, lon)` falls inside the box, including the seam case.
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        let in_lat = lat >= self.south && lat <= self.north;
        let in_lon = if self.crossing() {
            lon >= self.west || lon <= self.east
        } else {
            lon >= self.west && lon <= self.east
        };
        in_lat && in_lon
    }

    /// `(latitude_span, longitude_span)` in degrees, with the seam handled.
    pub fn spans(self) -> (f64, f64) {
        // A crossing box is the union of the two runs, not the gap between the
        // edges: 170E..-170W is 20° wide, not 340°.
        let lon = if self.crossing() {
            (180.0 - self.west) + (self.east + 180.0)
        } else {
            self.east - self.west
        };
        (self.north - self.south, lon)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TheatreQuery {
    pub bbox: Option<BBox>,
    pub layers: Vec<String>,
    /// Only reports at or before this sequence — the append-only log's own
    /// notion of "the world at time T".
    pub as_of: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TheatrePage {
    /// Newest report per `(layer, id)`, in `layer` then `id` order.
    pub objects: Vec<GeoObservation>,
    /// Every known layer with its object count, whether filtered out or not.
    pub layers: Vec<(String, usize)>,
    /// True when a limit stopped the answer early. `objects` is then a prefix.
    pub truncated: bool,
    pub limits: Limits,
    pub as_of: Option<u64>,
    /// Boxes the caller must still request. Always empty today: an over-wide
    /// box is split and merged inside one call. The field exists so a future
    /// streaming implementation can paginate without changing this contract.
    pub continue_with: Vec<BBox>,
    /// How many runs an over-wide box was split into (1 for an ordinary box).
    /// Reported so "the answer is complete" is visible, not assumed.
    pub runs_merged: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum TheatreError {
    InvalidBBox(String),
    TooManyLayers { requested: usize, limit: usize },
    BoxTooLarge(String),
}

impl std::fmt::Display for TheatreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBBox(why) => write!(f, "invalid bounding box: {why}"),
            Self::TooManyLayers { requested, limit } => write!(
                f,
                "refusing {requested} layers: the limit is {limit}; ask for fewer"
            ),
            Self::BoxTooLarge(why) => write!(f, "refusing bounding box: {why}"),
        }
    }
}

impl std::error::Error for TheatreError {}

/// Collapse a log of reports into one row per `(layer, id)`, keeping the newest
/// report that is visible at `as_of`.
pub fn theatre(
    log: &[GeoObservation],
    query: &TheatreQuery,
    limits: Limits,
) -> Result<TheatrePage, TheatreError> {
    let bbox = match query.bbox {
        Some(b) => Some(b.validate()?),
        None => None,
    };
    // A box wider than one answer may cover is answered as several runs and
    // merged below, where `newest` already collapses duplicates. Splitting here
    // and merging there is why no longitude is double-counted and no object is
    // lost at the join.
    //
    // Longitude splits at the seam. Latitude has no seam to split at, so an
    // over-tall box stays an honest refusal.
    let runs: Vec<BBox> = match bbox {
        Some(b) => {
            let (lat_span, lon_span) = b.spans();
            if lon_span <= limits.max_bbox_degrees && lat_span <= limits.max_bbox_degrees {
                vec![b]
            } else if lat_span > limits.max_bbox_degrees {
                return Err(TheatreError::BoxTooLarge(format!(
                    "{lat_span}° x {lon_span}° exceeds the {}° limit",
                    limits.max_bbox_degrees
                )));
            } else {
                // Equal halves. A seam-anchored split leaves two zero-width
                // runs for a -180..180 request, which places nothing; halves
                // always place everything, and the single-pass merge below
                // dedupes the shared boundary longitude.
                let mid = b.west + lon_span / 2.0;
                let below = BBox {
                    south: b.south,
                    west: b.west,
                    north: b.north,
                    east: mid,
                };
                let above = BBox {
                    south: b.south,
                    west: mid,
                    north: b.north,
                    east: b.east,
                };
                vec![below, above]
            }
        }
        None => vec![],
    };

    let wanted = |layer: &str| query.layers.is_empty() || query.layers.iter().any(|l| l == layer);
    let visible = |o: &GeoObservation| query.as_of.is_none_or(|seq| o.seq <= seq);

    // The ceiling counts what the answer would contain: asking for no layers
    // means "all of them", so it is bounded by the same number.
    let available: std::collections::BTreeSet<&str> = log
        .iter()
        .filter(|o| visible(o))
        .map(|o| o.layer.as_str())
        .collect();
    let effective_layers = if query.layers.is_empty() {
        available.len()
    } else {
        query.layers.len()
    };
    if effective_layers > limits.max_layers {
        return Err(TheatreError::TooManyLayers {
            requested: effective_layers,
            limit: limits.max_layers,
        });
    }

    // Newest report wins. A tie on `seq` is broken by content alone, never by
    // arrival order, so the same log always answers the same question the same
    // way. Every field that can differ is in the comparison: leaving one out
    // makes the tie partial and the winner depend on input order again.
    fn newer(candidate: &GeoObservation, current: &GeoObservation) -> bool {
        (
            candidate.seq,
            &candidate.observed_at,
            candidate.lat,
            candidate.lon,
            candidate.freshness_secs,
            &candidate.label,
        ) > (
            current.seq,
            &current.observed_at,
            current.lat,
            current.lon,
            current.freshness_secs,
            &current.label,
        )
    }

    let mut newest: BTreeMap<(String, String), &GeoObservation> = BTreeMap::new();
    // Distinct ids per layer over the whole visible log, ignoring the box and
    // the layer filter: this answers "does this layer have data at all", which
    // is how an empty view distinguishes "nothing here" from "nothing anywhere".
    let mut per_layer: BTreeMap<String, std::collections::BTreeSet<&str>> = BTreeMap::new();
    for o in log.iter().filter(|o| visible(o)) {
        // A coordinate that is not a number cannot be placed on a map, and
        // including it would compare false in both directions, making the
        // tie-break depend on arrival order again.
        if !o.lat.is_finite() || !o.lon.is_finite() {
            continue;
        }
        per_layer
            .entry(o.layer.clone())
            .or_default()
            .insert(o.id.as_str());
        if !wanted(&o.layer) {
            continue;
        }
        if !runs.is_empty() && !runs.iter().any(|b| b.contains(o.lat, o.lon)) {
            continue;
        }
        let key = (o.layer.clone(), o.id.clone());
        match newest.get(&key) {
            Some(existing) if !newer(o, existing) => {}
            _ => {
                newest.insert(key, o);
            }
        }
    }

    let layers: Vec<(String, usize)> = per_layer
        .into_iter()
        .map(|(layer, ids)| (layer, ids.len()))
        .collect();

    let mut objects: Vec<GeoObservation> = newest.into_values().cloned().collect();
    let truncated = objects.len() > limits.max_objects;
    objects.truncate(limits.max_objects);

    Ok(TheatrePage {
        objects,
        layers,
        truncated,
        limits,
        as_of: query.as_of,
        // Every run was answered in this call, so the caller has nothing left
        // to continue with.
        continue_with: Vec::new(),
        runs_merged: runs.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: &str, layer: &str, lat: f64, lon: f64, seq: u64) -> GeoObservation {
        GeoObservation {
            id: id.into(),
            layer: layer.into(),
            lat,
            lon,
            seq,
            observed_at: format!("2026-11-10T00:00:{:02}Z", seq.min(59)),
            freshness_secs: 0,
            label: None,
        }
    }

    /// Three layers; `icao:abc` moves across three sequences; `icao:stale` is an
    /// old report; `opensky:abc` is the *same* physical aircraft reported by a
    /// second source and must stay a separate object until an alias exists.
    fn log() -> Vec<GeoObservation> {
        vec![
            report("icao:abc", "flights", 10.0, 10.0, 1),
            report("icao:abc", "flights", 11.0, 11.0, 2),
            report("icao:abc", "flights", 12.0, 12.0, 3),
            report("opensky:abc", "flights", 12.0, 12.0, 3),
            report("icao:stale", "flights", 50.0, 50.0, 1),
            report("norad:25544", "sats", -20.0, 30.0, 2),
            report("usgs:us7000", "quakes", 35.0, 139.0, 3),
        ]
    }

    fn all() -> TheatreQuery {
        TheatreQuery::default()
    }

    /// Rule 1: a moving object is one object at its newest position.
    #[test]
    fn a_moving_object_is_one_row_at_its_newest_position() {
        let page = theatre(&log(), &all(), Limits::default()).unwrap();
        let flights: Vec<_> = page
            .objects
            .iter()
            .filter(|o| o.layer == "flights" && o.id.starts_with("icao:"))
            .collect();
        assert_eq!(flights.len(), 2, "icao:abc and icao:stale");
        let abc = flights.iter().find(|o| o.id == "icao:abc").unwrap();
        assert_eq!((abc.lat, abc.lon, abc.seq), (12.0, 12.0, 3));
    }

    /// Rule 2: two sources for one physical object stay two rows.
    #[test]
    fn two_sources_reporting_one_object_are_not_silently_merged() {
        let page = theatre(&log(), &all(), Limits::default()).unwrap();
        let ids: Vec<_> = page
            .objects
            .iter()
            .filter(|o| o.layer == "flights")
            .map(|o| o.id.as_str())
            .collect();
        assert!(ids.contains(&"icao:abc") && ids.contains(&"opensky:abc"));
        assert_eq!(ids.len(), 3);
    }

    /// Rule 3: `as_of` reads the log at that sequence; an object that did not
    /// exist yet is absent, not shown at its later position.
    #[test]
    fn as_of_returns_the_state_then_not_now() {
        let query = TheatreQuery {
            as_of: Some(1),
            ..all()
        };
        let page = theatre(&log(), &query, Limits::default()).unwrap();
        let abc = page.objects.iter().find(|o| o.id == "icao:abc").unwrap();
        assert_eq!((abc.lat, abc.seq), (10.0, 1));
        assert!(
            page.objects.iter().all(|o| o.id != "norad:25544"),
            "the satellite had not been observed at seq 1"
        );
        assert_eq!(page.as_of, Some(1));
    }

    /// Rule 4: over-limit refuses and names the limit; it does not silently cut.
    #[test]
    fn limits_refuse_instead_of_truncating_silently() {
        let limits = Limits {
            max_layers: 2,
            ..Limits::default()
        };
        let refused = theatre(&log(), &all(), limits).unwrap_err();
        assert!(matches!(
            refused,
            TheatreError::TooManyLayers {
                requested: 3,
                limit: 2
            }
        ));
        assert!(refused.to_string().contains("the limit is 2"));

        let tight = Limits {
            max_objects: 2,
            ..Limits::default()
        };
        let page = theatre(&log(), &all(), tight).unwrap();
        assert!(page.truncated, "a cut must be reported");
        assert_eq!(page.objects.len(), 2);
    }

    /// Rule 5: an out-of-box empty answer still reports which layers hold data,
    /// so "nothing here" is distinguishable from "nothing anywhere".
    #[test]
    fn an_empty_box_reports_which_layers_have_data() {
        let empty = BBox {
            south: -1.0,
            west: -1.0,
            north: 1.0,
            east: 1.0,
        };
        let query = TheatreQuery {
            bbox: Some(empty),
            ..all()
        };
        let page = theatre(&log(), &query, Limits::default()).unwrap();
        assert!(page.objects.is_empty(), "nothing in this box");
        assert_eq!(
            page.layers,
            vec![
                ("flights".to_string(), 3),
                ("quakes".to_string(), 1),
                ("sats".to_string(), 1),
            ],
            "the layers still say the data exists elsewhere"
        );
    }

    #[test]
    fn layer_filter_and_bbox_keep_only_matching_reports() {
        let query = TheatreQuery {
            bbox: Some(BBox {
                south: 9.0,
                west: 9.0,
                north: 13.0,
                east: 13.0,
            }),
            layers: vec!["flights".into()],
            as_of: None,
        };
        let page = theatre(&log(), &query, Limits::default()).unwrap();
        assert_eq!(page.objects.len(), 2, "icao:abc and opensky:abc");
        assert!(page.objects.iter().all(|o| o.layer == "flights"));
        assert!(!page.truncated);
    }

    /// A Pacific box selects the two runs beside the antimeridian and excludes
    /// the long way round. Its width is the union, so the 180° span ceiling
    /// does not reject a viewport that is actually 20° wide.
    #[test]
    fn a_crossing_box_selects_both_runs_and_counts_its_true_width() {
        let log = vec![
            report("east-edge", "quakes", 0.0, 175.0, 1),
            report("west-edge", "quakes", 0.0, -175.0, 2),
            report("greenwich", "quakes", 0.0, 0.0, 3),
            report("outside-lat", "quakes", 40.0, 175.0, 4),
        ];
        let bounding = BBox {
            south: -10.0,
            west: 170.0,
            north: 10.0,
            east: -170.0,
        };
        assert!(bounding.crossing());
        assert_eq!(bounding.spans(), (20.0, 20.0), "20 degrees wide, not 340");

        let query = TheatreQuery {
            bbox: Some(bounding),
            ..all()
        };
        let page = theatre(&log, &query, Limits::default()).unwrap();
        let ids: Vec<&str> = page.objects.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, vec!["east-edge", "west-edge"]);

        // The ordinary reading of the same edges is a different, much wider
        // box. It is no longer refused: it comes back split, with the second
        // run named, and together the two runs cover the whole request.
        let wide = BBox {
            west: -170.0,
            east: 170.0,
            south: -10.0,
            north: 10.0,
        };
        assert!(!wide.crossing());
        assert_eq!(wide.spans().1, 340.0);
        let page = theatre(
            &log,
            &TheatreQuery {
                bbox: Some(wide),
                ..all()
            },
            Limits::default(),
        )
        .unwrap();
        assert_eq!(page.runs_merged, 2, "a 340-degree box is split in two");
        assert!(
            page.continue_with.is_empty(),
            "and both runs are answered in one call"
        );
    }

    /// A box wider than the ceiling is split at the seam rather than refused,
    /// so a whole-world viewport still answers. Latitude, which has no seam to
    /// split at, is still refused honestly.
    #[test]
    fn an_over_wide_box_is_split_not_refused() {
        let limits = Limits {
            max_bbox_degrees: 180.0,
            ..Limits::default()
        };
        // Crossing and nearly the whole planet: 1E to the seam, then to 1W.
        let spanning = BBox {
            south: -80.0,
            west: 1.0,
            north: 80.0,
            east: -1.0,
        };
        assert!(spanning.crossing());
        assert_eq!(spanning.spans().1, 358.0, "the real width, not 2");
        let page = theatre(
            &log(),
            &TheatreQuery {
                bbox: Some(spanning),
                ..all()
            },
            limits,
        )
        .unwrap();
        assert_eq!(page.runs_merged, 2);
        assert!(page.continue_with.is_empty());

        // Latitude has no seam: an over-tall box stays a refusal. The ceiling
        // is exclusive, so a box exactly at the limit is answered, not refused.
        let tall = BBox {
            south: -90.0,
            west: -10.0,
            north: 90.0,
            east: 10.0,
        };
        let tight = Limits {
            max_bbox_degrees: 90.0,
            ..Limits::default()
        };
        let error = theatre(
            &log(),
            &TheatreQuery {
                bbox: Some(tall),
                ..all()
            },
            tight,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("180"),
            "the refusal names the real height: {error}"
        );
        let at_limit = theatre(
            &log(),
            &TheatreQuery {
                bbox: Some(tall),
                ..all()
            },
            limits,
        )
        .expect("exactly at the ceiling is allowed");
        assert_eq!(at_limit.runs_merged, 1);
    }

    /// The split is faithful: the two runs together place exactly the objects
    /// the unsplit box would have, with no duplicates and nothing invented.
    #[test]
    fn split_runs_cover_exactly_what_the_whole_box_would() {
        let log = vec![
            // All inside the -150..150 request; the outer pair sits near the
            // box edges so a lost edge is a visible failure.
            report("far-west", "quakes", 0.0, -149.0, 1),
            report("mid-west", "quakes", 0.0, -120.0, 2),
            report("centre", "quakes", 0.0, 0.0, 3),
            report("mid-east", "quakes", 0.0, 120.0, 4),
            report("far-east", "quakes", 0.0, 149.0, 5),
            // Outside the request: must not appear in either run.
            report("beyond", "quakes", 0.0, 175.0, 6),
        ];
        // A 300-degree viewport: -150..150 in the ordinary reading.
        let whole = BBox {
            south: -10.0,
            west: -150.0,
            north: 10.0,
            east: 150.0,
        };
        let limits = Limits {
            max_bbox_degrees: 180.0,
            ..Limits::default()
        };
        let page = theatre(
            &log,
            &TheatreQuery {
                bbox: Some(whole),
                ..all()
            },
            limits,
        )
        .unwrap();
        assert_eq!(page.runs_merged, 2, "300 degrees is over the ceiling");

        let mut got: Vec<&str> = page.objects.iter().map(|o| o.id.as_str()).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            vec!["centre", "far-east", "far-west", "mid-east", "mid-west"],
            "the runs together equal the whole box, with no duplicate"
        );
    }

    #[test]
    fn a_bad_box_is_refused_with_the_reason() {
        let upside_down = BBox {
            south: 10.0,
            west: 0.0,
            north: 0.0,
            east: 10.0,
        };
        let query = TheatreQuery {
            bbox: Some(upside_down),
            ..all()
        };
        assert!(theatre(&log(), &query, Limits::default()).is_err());
    }

    #[test]
    fn equal_sequences_do_not_depend_on_input_order() {
        let mut a = report("icao:abc", "flights", 1.0, 1.0, 5);
        a.label = Some("first".into());
        let mut b = report("icao:abc", "flights", 2.0, 2.0, 5);
        b.label = Some("second".into());
        let forward = theatre(&[a.clone(), b.clone()], &all(), Limits::default()).unwrap();
        let backward = theatre(&[b, a], &all(), Limits::default()).unwrap();
        assert_eq!(forward.objects, backward.objects);
    }

    /// Same seq, same position, different label: the only difference is content
    /// the comparator must also look at, or arrival order decides the winner.
    #[test]
    fn a_tie_on_time_and_position_is_broken_by_the_rest_of_the_content() {
        let mut a = report("icao:abc", "flights", 1.0, 1.0, 5);
        a.label = Some("alpha".into());
        a.freshness_secs = 10;
        let mut b = report("icao:abc", "flights", 1.0, 1.0, 5);
        b.label = Some("beta".into());
        b.freshness_secs = 90;
        let forward = theatre(&[a.clone(), b.clone()], &all(), Limits::default()).unwrap();
        let backward = theatre(&[b, a], &all(), Limits::default()).unwrap();
        assert_eq!(forward.objects, backward.objects);
    }

    /// An unplaceable coordinate is not drawn and does not claim its layer has
    /// data: silence is not a position.
    #[test]
    fn non_finite_coordinates_are_not_placed() {
        let mut broken = report("icao:nan", "flights", f64::NAN, 1.0, 6);
        broken.label = Some("bad".into());
        let mut log = log();
        log.push(broken);
        let page = theatre(&log, &all(), Limits::default()).unwrap();
        assert!(page.objects.iter().all(|o| o.id != "icao:nan"));
        let flights = page
            .layers
            .iter()
            .find(|(layer, _)| layer == "flights")
            .map(|(_, n)| *n)
            .unwrap();
        assert_eq!(flights, 3, "the unplaceable report is not counted as data");
    }
}
