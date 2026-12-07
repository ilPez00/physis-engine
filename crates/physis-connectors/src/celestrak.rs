//! The CelesTrak adapter (`celestrak.org/NORAD/elements/gp.php`, no auth) —
//! satellite general-perturbation element sets as TLE text.
//!
//! Identity: the NORAD catalog id, exactly what physis-geo's doc comment
//! names (`norad:25544`). Emit is deliberately **plain**, not geo: a TLE is
//! orbital elements, not a position — deriving lat/lon requires SGP4
//! propagation, which is a separate, reviewed slice. Recording elements as
//! if they were coordinates would be the guessing the engine refuses.
//!
//! Parse shape: fixed-column text (three lines per object). A malformed
//! line pair is a counted refusal; the checksum column is recorded, not
//! verified here (the source regenerates element sets; verification is a
//! later, separate concern).

use chrono::{DateTime, Utc};
use physis_kernel::Observation;

pub const PROVIDER: &str = "celestrak";
pub const LAYER: &str = "sats";
/// Live-verified 2026-11-15 (ISS element set fetched).
pub const DEFAULT_URL: &str =
    "https://celestrak.org/NORAD/elements/gp.php?GROUP={group}&FORMAT=tle";

/// One parsed element set.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementSet {
    pub norad_id: String,
    pub name: String,
    /// TLE epoch, as the source writes it (YYDDD.dddddd).
    pub epoch: String,
    pub inclination_deg: Option<f64>,
    /// Mean motion, revolutions per day.
    pub mean_motion: Option<f64>,
}

/// Parse a TLE text payload (three-line groups). Lines are fixed-column;
/// the NORAD id lives at columns 3–8 of line 1, the epoch at 19–33.
pub fn parse_tles(text: &str) -> Result<(Vec<ElementSet>, usize), String> {
    let mut out = Vec::new();
    let mut refused = 0usize;
    let mut lines = text.lines().map(|l| l.trim_end()).filter(|l| !l.is_empty());
    while let (Some(name), Some(l1), Some(l2)) = (lines.next(), lines.next(), lines.next()) {
        if !l1.starts_with('1') || !l2.starts_with('2') {
            refused += 1;
            continue;
        }
        let norad = l1.get(2..7).map(str::trim).unwrap_or_default();
        if norad.is_empty() || !norad.bytes().all(|b| b.is_ascii_digit()) {
            refused += 1;
            continue;
        }
        let epoch = l1.get(18..32).unwrap_or_default().trim().to_string();
        let inclination = l2.get(8..16).and_then(|s| s.trim().parse::<f64>().ok());
        let mean_motion = l2.get(52..63).and_then(|s| s.trim().parse::<f64>().ok());
        out.push(ElementSet {
            norad_id: norad.to_string(),
            name: name.trim().to_string(),
            epoch,
            inclination_deg: inclination,
            mean_motion,
        });
    }
    Ok((out, refused))
}

/// The dedupe key: subject + TLE epoch (element sets update; an unchanged
/// element set is already-present).
pub fn content_key(subject: &str, epoch: &str) -> String {
    format!("{subject}|{epoch}")
}

/// Build rows for element sets the log does not already hold.
pub fn to_rows(
    sets: &[ElementSet],
    group: &str,
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if let Some(epoch) = o.props.get("epoch") {
            held.insert(content_key(&o.subject, epoch));
        }
    }
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut seq = existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0);
    for s in sets {
        let subject = format!("ext:{PROVIDER}:{LAYER}:norad:{}", s.norad_id);
        if !held.insert(content_key(&subject, &s.epoch)) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = vec![
            ("name".to_string(), s.name.clone()),
            ("epoch".to_string(), s.epoch.clone()),
            ("group".to_string(), group.to_string()),
        ];
        if let Some(inc) = s.inclination_deg {
            props.push(("inclination_deg".to_string(), format!("{inc}")));
        }
        if let Some(mm) = s.mean_motion {
            props.push(("mean_motion_rpd".to_string(), format!("{mm}")));
        }
        obs.props = props.into_iter().collect();
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "ISS (ZARYA)             \n\
1 25544U 98067A   26318.94812294  .00009771  00000+0  18276-3 0  9993\n\
2 25544  51.6323 274.0379 0007413  26.4902 333.6464 15.49382049595126\n\
TIANHE                \n\
1 48274U 21035A   26318.50000000  .00005000  00000+0  10000-3 0  9991\n\
2 48274  41.4700 100.0000 0005000 100.0000 200.0000 15.90000000300010\n";

    #[test]
    fn parses_fixed_column_tles() {
        let (sets, refused) = parse_tles(FIXTURE).unwrap();
        assert_eq!(refused, 0);
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].norad_id, "25544");
        assert_eq!(sets[0].name, "ISS (ZARYA)");
        assert!(sets[0].epoch.starts_with("26318.948"));
        assert_eq!(sets[0].inclination_deg, Some(51.6323));
        assert_eq!(sets[0].mean_motion, Some(15.49382049));
    }

    #[test]
    fn malformed_groups_are_counted() {
        // A group whose second line does not start with '2' is malformed.
        let (sets, refused) = parse_tles(
            "BROKEN SAT\n\
1 99999U 98067A   26318.94812294  .00009771  00000+0  18276-3 0  9993\n\
3 99999  51.6323 274.0379 0007413  26.4902 333.6464 15.49382049595126\n",
        )
        .unwrap();
        assert_eq!(sets.len(), 0);
        assert_eq!(refused, 1);
    }

    #[test]
    fn rows_are_norad_keyed_and_deduped_by_epoch() {
        let (sets, _) = parse_tles(FIXTURE).unwrap();
        let at = Utc::now();
        let (first, already0) = to_rows(&sets, "stations", &[], at, "test");
        assert_eq!(already0, 0);
        assert_eq!(first[0].subject, "ext:celestrak:sats:norad:25544");
        assert_eq!(first[0].props["epoch"], "26318.94812294");
        let (second, already1) = to_rows(&sets, "stations", &first, at, "test");
        assert!(second.is_empty());
        assert_eq!(already1, 2);
    }
}
