//! The Eurostat adapter (`ec.europa.eu/eurostat/api/dissemination`, no
//! auth) — SDMX-JSON v2 statistical cubes. Population, economy, health:
//! the macro layer's European complement to World Bank.
//!
//! Cube shape (verified live 2026-11-15): `value` maps **flattened
//! indices** to numbers or null, `id` lists the dimension order, `size`
//! gives each dimension's cardinality, and each dimension's
//! `category.index` maps labels to positions. The adapter walks the cube
//! properly — stride decoding, not the single-cell shortcut — so any
//! slice shape works. A null value is a counted refusal, never a zero;
//! a value without a decodable position is a refusal too.
//!
//! Identity: `ext:eurostat:stats:{dataset}:{geo}` — the dataset and the
//! geo dimension label are the identity; every other dimension position
//! (sex, age, unit, ...) and the period go into props, so a cell is
//! addressed by what it *is*, and the remaining coordinates are evidence.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;

pub const PROVIDER: &str = "eurostat";
pub const LAYER: &str = "stats";
/// Live-verified 2026-11-15 (demo_pjan, Italy, total population).
pub const DEFAULT_URL: &str =
    "https://ec.europa.eu/eurostat/api/dissemination/statistics/1.0/data/{dataset}?format=JSON&lang=EN&{filter}";

/// One decoded cube cell.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub dataset: String,
    /// The `geo` dimension label (e.g. `IT`).
    pub geo: String,
    /// The `time` dimension label (e.g. `2024`).
    pub period: String,
    pub value: f64,
    /// Every other dimension position, label = value (e.g. `sex=T`).
    pub other_dims: Vec<(String, String)>,
}

/// Parse an SDMX-JSON dataset into cells.
pub fn parse_cube(json: &str, dataset: &str) -> Result<(Vec<Cell>, usize), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let id: Vec<String> = root
        .get("id")
        .and_then(Value::as_array)
        .ok_or("no `id` dimension list")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let size: Vec<usize> = root
        .get("size")
        .and_then(Value::as_array)
        .ok_or("no `size` list")?
        .iter()
        .filter_map(Value::as_u64)
        .map(|v| v as usize)
        .collect();
    if id.len() != size.len() || size.contains(&0) {
        return Err("id and size disagree or a dimension is empty".to_string());
    }
    // Dimension label lookup: position -> label, per dimension.
    let mut labels: Vec<Vec<String>> = Vec::with_capacity(id.len());
    for dim_name in &id {
        let dim = root
            .pointer(&format!("/dimension/{dim_name}/category/index"))
            .ok_or_else(|| format!("dimension {dim_name} has no category index"))?;
        // index maps label -> position; invert it.
        let mut inv = vec![String::new(); size[labels.len()]];
        let mut filled = 0usize;
        if let Some(map) = dim.as_object() {
            for (label, pos) in map {
                if let Some(p) = pos.as_u64() {
                    if let Some(slot) = inv.get_mut(p as usize) {
                        *slot = label.clone();
                        filled += 1;
                    }
                }
            }
        }
        if filled < inv.len() {
            return Err(format!("dimension {dim_name} labels do not cover its size"));
        }
        labels.push(inv);
    }
    let values = root
        .get("value")
        .and_then(Value::as_object)
        .ok_or("no `value` map")?;
    let mut out = Vec::new();
    let mut refused = 0usize;
    for (key, val) in values {
        let Ok(flat) = key.parse::<usize>() else {
            refused += 1;
            continue;
        };
        if flat >= size.iter().product::<usize>() {
            refused += 1;
            continue;
        }
        // Decode the flat index into per-dimension positions (row-major).
        let mut rest = flat;
        let mut pos = vec![0usize; size.len()];
        for d in (0..size.len()).rev() {
            pos[d] = rest % size[d];
            rest /= size[d];
        }
        let Some(v) = val.as_f64() else {
            refused += 1; // null or non-numeric
            continue;
        };
        let mut geo = String::new();
        let mut period = String::new();
        let mut other_dims = Vec::new();
        for (d, name) in id.iter().enumerate() {
            let label = &labels[d][pos[d]];
            match name.as_str() {
                "geo" => geo = label.clone(),
                "time" => period = label.clone(),
                _ => other_dims.push((name.clone(), label.clone())),
            }
        }
        if geo.is_empty() || period.is_empty() {
            refused += 1;
            continue;
        }
        out.push(Cell {
            dataset: dataset.to_string(),
            geo,
            period,
            value: v,
            other_dims,
        });
    }
    Ok((out, refused))
}

/// The dedupe key: subject + period + other-dimension positions (a new
/// breakdown of the same geo/period is a new row; the same cell is
/// already-present).
pub fn content_key(subject: &str, period: &str, other: &[(String, String)]) -> String {
    let mut other = other.to_vec();
    other.sort();
    let other = other
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{subject}|{period}|{other}")
}

/// Build rows for cells the log does not already hold.
pub fn to_rows(
    cells: &[Cell],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if let (Some(period), Some(other)) = (o.props.get("period"), o.props.get("dims")) {
            held.insert(content_key(&o.subject, period, &decode_dims(other)));
        }
    }
    let mut rows = Vec::new();
    let mut already = 0usize;
    let mut seq = existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0);
    for c in cells {
        let subject = format!("ext:{PROVIDER}:{LAYER}:{}:{}", c.dataset, c.geo);
        let key = content_key(&subject, &c.period, &c.other_dims);
        if !held.insert(key) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = seq;
        seq += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = vec![
            ("dataset".to_string(), c.dataset.clone()),
            ("geo".to_string(), c.geo.clone()),
            ("period".to_string(), c.period.clone()),
            ("value".to_string(), format!("{}", c.value)),
            (
                "dims".to_string(),
                c.other_dims
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        ];
        props.retain(|(_, v)| !v.is_empty());
        obs.props = props.into_iter().collect();
        rows.push(obs);
    }
    (rows, already)
}

fn decode_dims(encoded: &str) -> Vec<(String, String)> {
    encoded
        .split(',')
        .filter(|s| !s.is_empty())
        .filter_map(|pair| {
            pair.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two cells of a cube (sex dimension has two positions), one null.
    const FIXTURE: &str = r#"{
        "version":"2.0","class":"dataset","value":{"0":58971230,"1":null},
        "id":["unit","sex","age","geo","time"],
        "size":[1,2,1,1,1],
        "dimension":{
            "unit":{"category":{"index":{"PER_HAB":0}}},
            "sex":{"category":{"index":{"T":0,"F":1}}},
            "age":{"category":{"index":{"TOTAL":0}}},
            "geo":{"category":{"index":{"IT":0}}},
            "time":{"category":{"index":{"2024":0}}}
        }
    }"#;

    #[test]
    fn walks_the_cube_and_counts_nulls() {
        let (cells, refused) = parse_cube(FIXTURE, "demo_pjan").unwrap();
        assert_eq!(refused, 1, "the null value is counted, never zeroed");
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].geo, "IT");
        assert_eq!(cells[0].period, "2024");
        assert_eq!(cells[0].value, 58_971_230.0);
        assert_eq!(
            cells[0].other_dims,
            vec![
                ("unit".to_string(), "PER_HAB".to_string()),
                ("sex".to_string(), "T".to_string()),
                ("age".to_string(), "TOTAL".to_string())
            ]
        );
    }

    #[test]
    fn rows_are_dataset_geo_keyed_and_deduped_per_cell() {
        let (cells, _) = parse_cube(FIXTURE, "demo_pjan").unwrap();
        let at = Utc::now();
        let (first, already0) = to_rows(&cells, &[], at, "test");
        assert_eq!(already0, 0);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].subject, "ext:eurostat:stats:demo_pjan:IT");
        assert_eq!(first[0].props["period"], "2024");
        assert_eq!(first[0].props["dims"], "unit=PER_HAB,sex=T,age=TOTAL");
        let (second, already1) = to_rows(&cells, &first, at, "test");
        assert!(second.is_empty());
        assert_eq!(already1, 1);
    }
}
