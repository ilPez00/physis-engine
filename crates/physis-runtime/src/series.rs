//! Reading a time series out of the log.
//!
//! The world holds a series in two shapes, and they are not the same question:
//!
//! - **one subject, many periods** — the `series:` grammar
//!   (`series:<subject>:<period>` with `series_subject`/`period` props and a
//!   `value=` body token). This is what `physis.series.put` writes.
//! - **one period per subject** — the connector grammar, where the period is
//!   part of the identity (`ext:comtrade:trade:616:842240:M:0:2024`). A five
//!   year path is therefore *five subjects*, and an exact-subject read finds
//!   nothing at all — not an empty series, a missing one.
//!
//! `prefix` reads the second shape. The value comes from the row's own figures
//! (`value_usd`, the money prop every connector emits) and falls back to the
//! `value=` body token; which one supplied a number is reported per point as
//! `source`, so a reader can tell a customs figure from a body token rather
//! than trusting a silent default.
//!
//! Revisions: within one period the **highest seq wins**, because a corrected
//! customs figure is appended and must supersede the figure it corrects. This
//! is the same rule `values` applies, not a second one.

use physis_kernel::Observation;

/// Below this many periods the answer is `insufficient-history`, never a
/// scaled or interpolated guess. The default floor; a caller may lower it but
/// never below [`MIN_FLOOR`].
pub const DEFAULT_FLOOR: usize = 8;

/// The smallest legal floor. One point is a value, not a path: there is no
/// delta to read, so a "series" of one is refused rather than rendered as a
/// trend of zero.
pub const MIN_FLOOR: usize = 2;

/// One point of a series, with the provenance of its number.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesPoint {
    pub period: String,
    pub value: f64,
    /// When the fact was true, when the row says so (`as_of=` body token).
    pub as_of: String,
    /// `prop:value_usd`, `body:value` or `body:series` — never implied.
    pub source: &'static str,
    pub seq: u64,
}

/// Refuse a floor below [`MIN_FLOOR`]. One message, used by every caller, so
/// the CLI and the MCP tool cannot disagree about what a series is.
pub fn validate_floor(min_periods: usize) -> Result<usize, String> {
    if min_periods < MIN_FLOOR {
        return Err(format!(
            "min_periods {min_periods} is not a series: one point is a value, not a path (floor is {MIN_FLOOR}..)"
        ));
    }
    Ok(min_periods)
}

/// `(insufficient, status)` for a read of `total` periods at floor
/// `min_periods`. Absence stays insufficient at any floor: zero periods is not
/// a short path, it is no path.
pub fn floor_status(total: usize, min_periods: usize) -> (bool, String) {
    if total >= min_periods {
        (false, format!("{total} periods"))
    } else {
        (
            true,
            format!("insufficient-history ({total} periods, need {min_periods})"),
        )
    }
}

fn body_token(body: &str, prefix: &str) -> Option<String> {
    body.split_whitespace()
        .find_map(|t| t.strip_prefix(prefix).map(str::to_string))
        .filter(|v| !v.is_empty())
}

/// Read one subject's series in period order.
///
/// `prefix == false` reads the `series:` grammar exactly (subject-prop match).
/// `prefix == true` treats `subject` as a subject **prefix** and reads any row
/// carrying a `period` prop, so a path whose periods live in the identity is
/// readable without duplicating every figure into a second row.
pub fn read_series(observations: &[Observation], subject: &str, prefix: bool) -> Vec<SeriesPoint> {
    let mut rows: Vec<SeriesPoint> = Vec::new();
    for o in observations {
        let period = if prefix {
            if !o.subject.starts_with(subject) {
                continue;
            }
            match o.props.get("period") {
                Some(p) => p.clone(),
                None => continue,
            }
        } else {
            if o.props
                .get("series_subject")
                .map(|s| s != subject)
                .unwrap_or(true)
            {
                continue;
            }
            match o.props.get("period") {
                Some(p) => p.clone(),
                None => continue,
            }
        };
        let as_of = body_token(&o.body, "as_of=").unwrap_or_default();
        let point = if prefix {
            match o.props.get("value_usd").and_then(|v| v.parse::<f64>().ok()) {
                Some(value) => SeriesPoint {
                    period,
                    value,
                    as_of,
                    source: "prop:value_usd",
                    seq: o.seq,
                },
                None => match body_token(&o.body, "value=").and_then(|v| v.parse::<f64>().ok()) {
                    Some(value) => SeriesPoint {
                        period,
                        value,
                        as_of,
                        source: "body:value",
                        seq: o.seq,
                    },
                    None => continue,
                },
            }
        } else {
            match body_token(&o.body, "value=").and_then(|v| v.parse::<f64>().ok()) {
                Some(value) => SeriesPoint {
                    period,
                    value,
                    as_of,
                    source: "body:series",
                    seq: o.seq,
                },
                None => continue,
            }
        };
        rows.push(point);
    }
    rows.sort_by(|a, b| a.period.cmp(&b.period).then(a.seq.cmp(&b.seq)));
    // Highest seq per period wins: a revision supersedes what it corrects.
    let mut out: Vec<SeriesPoint> = Vec::with_capacity(rows.len());
    for p in rows {
        match out.last_mut() {
            Some(last) if last.period == p.period => *last = p,
            _ => out.push(p),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(subject: &str, seq: u64, props: &[(&str, &str)], body: &str) -> Observation {
        let mut o = Observation::new("test", subject);
        o.seq = seq;
        o.body = body.to_string();
        o.props = props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        o
    }

    #[test]
    fn exact_read_ignores_rows_that_are_not_the_declared_series() {
        let obs = vec![
            row(
                "series:s001:2024M01",
                1,
                &[("series_subject", "s001"), ("period", "2024M01")],
                "value=10",
            ),
            row(
                "series:s002:2024M01",
                2,
                &[("series_subject", "s002"), ("period", "2024M01")],
                "value=99",
            ),
        ];
        let got = read_series(&obs, "s001", false);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].value, 10.0);
        assert_eq!(got[0].source, "body:series");
    }

    #[test]
    fn prefix_read_finds_a_path_whose_periods_live_in_the_identity() {
        let obs = vec![
            row(
                "ext:comtrade:trade:380:842240:M:0:2024",
                1,
                &[("period", "2024"), ("value_usd", "100.0")],
                "",
            ),
            row(
                "ext:comtrade:trade:380:842240:M:0:2023",
                2,
                &[("period", "2023"), ("value_usd", "80.0")],
                "",
            ),
            row(
                "ext:comtrade:trade:380:842240:M:0:2022",
                3,
                &[("period", "2022"), ("value_usd", "120.5")],
                "",
            ),
            // a different commodity must not leak into this path
            row(
                "ext:comtrade:trade:380:842241:M:0:2024",
                4,
                &[("period", "2024"), ("value_usd", "999.0")],
                "",
            ),
        ];
        let got = read_series(&obs, "ext:comtrade:trade:380:842240:M:0:", true);
        assert_eq!(
            got.iter().map(|p| p.period.as_str()).collect::<Vec<_>>(),
            vec!["2022", "2023", "2024"],
            "a prefix read must be in period order and stay inside the prefix"
        );
        assert_eq!(got[0].value, 120.5);
        assert_eq!(got[0].source, "prop:value_usd");
    }

    #[test]
    fn a_correction_in_the_same_period_supersedes_the_figure_it_corrects() {
        let obs = vec![
            row(
                "ext:comtrade:trade:380:842240:M:0:2024",
                1,
                &[("period", "2024"), ("value_usd", "100.0")],
                "",
            ),
            row(
                "ext:comtrade:trade:380:842240:M:0:2024",
                2,
                &[("period", "2024"), ("value_usd", "117.783806")],
                "",
            ),
        ];
        let got = read_series(&obs, "ext:comtrade:trade:380:842240:M:0:", true);
        assert_eq!(got.len(), 1, "one period is one point, however many rows");
        assert!((got[0].value - 117.783806).abs() < 1e-9);
        assert_eq!(got[0].seq, 2, "the later row is the effective one");
    }

    #[test]
    fn prefix_read_falls_back_to_the_body_token_and_says_so() {
        let obs = vec![row(
            "ext:whatever:x:2023",
            1,
            &[("period", "2023")],
            "value=7.5 as_of=2024-03-01",
        )];
        let got = read_series(&obs, "ext:whatever:", true);
        assert_eq!(got[0].value, 7.5);
        assert_eq!(got[0].source, "body:value");
        assert_eq!(got[0].as_of, "2024-03-01");
    }

    #[test]
    fn a_row_with_no_number_is_skipped_not_read_as_zero() {
        let obs = vec![row(
            "ext:comtrade:trade:380:842240:M:0:2024",
            1,
            &[("period", "2024")],
            "",
        )];
        assert!(read_series(&obs, "ext:comtrade:trade:380:842240:M:0:", true).is_empty());
    }

    #[test]
    fn absence_is_insufficient_at_every_floor() {
        assert_eq!(
            floor_status(0, MIN_FLOOR),
            (true, "insufficient-history (0 periods, need 2)".into())
        );
        let (short, why) = floor_status(5, DEFAULT_FLOOR);
        assert!(short);
        assert_eq!(why, "insufficient-history (5 periods, need 8)");
        assert!(!floor_status(5, 5).0, "5 periods at floor 5 is a path");
    }

    #[test]
    fn a_floor_below_two_is_refused_with_the_reason() {
        let err = validate_floor(1).expect_err("one point is not a series");
        assert!(err.contains("one point is a value"), "{err}");
        assert_eq!(validate_floor(2).unwrap(), 2);
    }
}
