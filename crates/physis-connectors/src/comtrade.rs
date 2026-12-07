//! The UN Comtrade adapter (`comtradeapi.un.org/public/v1/preview`, no auth)
//! — annual merchandise trade by reporter, partner and HS commodity code.
//!
//! This is the source a market screen stands on: "who imports HS 842240, from
//! whom, how much, in which year". The same endpoint carries both directions
//! of the question — an importer's totals (`reporterCode=616`) and one
//! exporter's sales into every partner (`reporterCode=380`, `flowCode=X`,
//! `partnerCode` = a list). Both are the same row shape, so one adapter
//! answers both and nothing is estimated across the gap between them.
//!
//! ## What the preview tier actually returns
//!
//! Verified live 2026-11-18: `data` rows carry numeric codes (`reporterCode`,
//! `partnerCode`, `cmdCode`, `flowCode`), `period`, `primaryValue` (USD),
//! `netWgt` (kg), `altQty`, `isReported`, and — on the anonymous preview tier
//! — **null** descriptions. Country names are therefore not invented here:
//! the row stores the code, and `comtrade/areas` ingests the source's own
//! M49 table so a report can join a name to it. A hardcoded name map would be
//! a table that silently rots.
//!
//! Two refusals are counted rather than zeroed: a row without a complete
//! identity, and a row with a null `primaryValue`. A genuine `0` is kept as a
//! value — "reported zero trade" and "not reported" are different facts and
//! this adapter never conflates them.
//!
//! `isReported` is carried as the source's own flag (`is_reported`), not used
//! as a filter. Measured 2026-11-18: Poland's 2024 total — a real customs
//! figure — is `isReported: false`, while Italy's exports to Poland are
//! `true`. Refusing on that flag would have discarded 400 of 500 rows in one
//! response, including every importer total in this casefile. The flag is
//! evidence for the report to weigh, not a verdict the connector may impose.
//!
//! Identity: `ext:comtrade:trade:{reporter}:{cmd}:{flow}:{partner}:{period}`.
//! A revised figure is a *new row* on the same subject (append-only, latest
//! `at` wins), because a customs revision is evidence, not a duplicate.

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;
use std::collections::BTreeMap;

pub const PROVIDER: &str = "comtrade";
pub const LAYER: &str = "trade";
pub const AREAS_LAYER: &str = "areas";
pub const HS_LAYER: &str = "hs";

/// The classification the screen uses: HS as reported, annual, commodities.
pub const DEFAULT_URL: &str = "https://comtradeapi.un.org/public/v1/preview/C/A/HS?reporterCode={reporters}&period={period}&cmdCode={code}&flowCode={flow}{partner}";

/// The source's own M49 area table (96 KB), so codes have names.
pub const AREAS_URL: &str = "https://comtradeapi.un.org/files/v1/app/reference/partnerAreas.json";

/// The HS nomenclature (1.9 MB): code → description, parent, depth. A report
/// that can only say `842240` has not said what the trade is; this is the
/// source's own answer, so nothing is paraphrased into a friendlier lie.
pub const HS_URL: &str = "https://comtradeapi.un.org/files/v1/app/reference/HS.json";

/// One decoded trade cell.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeCell {
    pub reporter: String,
    pub partner: String,
    pub cmd: String,
    pub flow: String,
    pub period: String,
    pub classification: String,
    pub customs: String,
    pub mot: String,
    /// `primaryValue`, USD. `None` is a counted refusal, never a zero.
    pub value: Option<f64>,
    pub net_weight_kg: Option<f64>,
    pub alt_qty: Option<f64>,
    pub alt_qty_unit: String,
    /// The source's own flag, stored as-is. See the module note: it is not a
    /// usability verdict.
    pub is_reported: Option<bool>,
}

impl TradeCell {
    pub fn subject(&self) -> String {
        format!(
            "ext:{PROVIDER}:{LAYER}:{}:{}:{}:{}:{}",
            self.reporter, self.cmd, self.flow, self.partner, self.period
        )
    }

    /// The dedupe key: the cell *and* its figures. An identical re-fetch is
    /// already-present; a revision (new value or weight) appends.
    fn content_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.subject(),
            num(self.value),
            num(self.net_weight_kg),
            num(self.alt_qty),
            self.alt_qty_unit,
            self.is_reported.map(|b| b.to_string()).unwrap_or_default()
        )
    }

    fn props(&self) -> BTreeMap<String, String> {
        let mut props = BTreeMap::new();
        props.insert("reporter".into(), self.reporter.clone());
        props.insert("partner".into(), self.partner.clone());
        props.insert("cmd".into(), self.cmd.clone());
        props.insert("flow".into(), self.flow.clone());
        props.insert("period".into(), self.period.clone());
        props.insert("classification".into(), self.classification.clone());
        props.insert("customs".into(), self.customs.clone());
        props.insert("mot".into(), self.mot.clone());
        props.insert("value_usd".into(), num(self.value));
        if let Some(w) = self.net_weight_kg {
            props.insert("net_weight_kg".into(), format!("{w}"));
        }
        if let Some(q) = self.alt_qty {
            props.insert("alt_qty".into(), format!("{q}"));
        }
        if !self.alt_qty_unit.is_empty() {
            props.insert("alt_qty_unit".into(), self.alt_qty_unit.clone());
        }
        if let Some(flag) = self.is_reported {
            props.insert("is_reported".into(), flag.to_string());
        }
        props
    }
}

fn num(v: Option<f64>) -> String {
    match v {
        Some(v) => format!("{v:.3}"),
        None => String::new(),
    }
}

fn code_of(row: &Value, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn f64_of(row: &Value, key: &str) -> Option<f64> {
    row.get(key).and_then(Value::as_f64)
}

/// The anonymous preview tier returns at most this many rows per call, and
/// refuses to say when it stopped early: `count` is the number *returned*,
/// not the number that matched. Verified live 2026-11-18 — a 17-reporter
/// request without a partner filter returned 500 rows covering 14 reporters,
/// with nothing in the payload marking the other three as missing.
const PREVIEW_ROW_CAP: usize = 500;

/// One parse result, with the truncation flag the source omits.
#[derive(Debug)]
pub struct TradeParse {
    pub cells: Vec<TradeCell>,
    /// Per-row refusals, counted by reason: `incomplete-identity`,
    /// `not-reported`, `no-value`.
    pub refused: BTreeMap<String, usize>,
    /// The response reached the preview tier's cap, so it is truncated and
    /// cannot be treated as a complete answer to the query.
    pub capped: bool,
}

/// Parse one Comtrade preview response.
pub fn parse_trade(json: &str) -> Result<TradeParse, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rows = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or("not a Comtrade preview response: no `data` array")?;
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    let mut bump = |reason: &str| *refused.entry(reason.to_string()).or_insert(0) += 1;
    let capped = rows.len() >= PREVIEW_ROW_CAP;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let (Some(reporter), Some(partner), Some(cmd), Some(flow)) = (
            code_of(row, "reporterCode"),
            code_of(row, "partnerCode"),
            code_of(row, "cmdCode"),
            code_of(row, "flowCode"),
        ) else {
            bump("incomplete-identity");
            continue;
        };
        let period = code_of(row, "period")
            .or_else(|| code_of(row, "refYear"))
            .unwrap_or_default();
        if period.is_empty() {
            bump("incomplete-identity");
            continue;
        }
        let value = f64_of(row, "primaryValue");
        if value.is_none() {
            bump("no-value");
            continue;
        }
        out.push(TradeCell {
            reporter,
            partner,
            cmd,
            flow,
            period,
            classification: row
                .get("classificationCode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            customs: row
                .get("customsCode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            mot: code_of(row, "motCode").unwrap_or_default(),
            value,
            net_weight_kg: f64_of(row, "netWgt"),
            alt_qty: f64_of(row, "altQty"),
            alt_qty_unit: code_of(row, "altQtyUnitCode")
                .filter(|c| c != "-1")
                .unwrap_or_default(),
            is_reported: row.get("isReported").and_then(Value::as_bool),
        });
    }
    Ok(TradeParse {
        cells: out,
        refused,
        capped,
    })
}

/// Build rows for cells the log does not already hold.
pub fn to_rows(
    cells: &[TradeCell],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing {
        if !o.subject.starts_with(&format!("ext:{PROVIDER}:{LAYER}:")) {
            continue;
        }
        held.insert(existing_key(o));
    }
    let mut next = existing.iter().map(|o| o.seq).max().map_or(0, |s| s + 1);
    let mut rows = Vec::new();
    let mut already = 0usize;
    for c in cells {
        if !held.insert(c.content_key()) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), c.subject());
        obs.at = at;
        obs.seq = next;
        next += 1;
        obs.produced_by = Some(produced_by.to_string());
        obs.props = c.props();
        rows.push(obs);
    }
    (rows, already)
}

/// A stored row's content key, rebuilt from its props so a replay of the same
/// payload is recognised as already-present.
fn existing_key(o: &Observation) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        o.subject,
        num(o.props.get("value_usd").and_then(|v| v.parse().ok())),
        num(o.props.get("net_weight_kg").and_then(|v| v.parse().ok())),
        num(o.props.get("alt_qty").and_then(|v| v.parse().ok())),
        o.props.get("alt_qty_unit").cloned().unwrap_or_default(),
        o.props.get("is_reported").cloned().unwrap_or_default()
    )
}

/// One row of the source's M49 area table.
#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    pub code: String,
    pub name: String,
    pub iso2: String,
    pub iso3: String,
    pub is_group: bool,
}

pub fn parse_areas(json: &str) -> Result<Vec<Area>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rows = root
        .get("results")
        .and_then(Value::as_array)
        .ok_or("not a Comtrade reference file: no `results` array")?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(code) = code_of(row, "PartnerCode").or_else(|| code_of(row, "id")) else {
            continue;
        };
        let name = row
            .get("PartnerDesc")
            .and_then(Value::as_str)
            .or_else(|| row.get("text").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        out.push(Area {
            code,
            name,
            iso2: row
                .get("PartnerCodeIsoAlpha2")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            iso3: row
                .get("PartnerCodeIsoAlpha3")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            is_group: row.get("isGroup").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    Ok(out)
}

/// Area rows: one subject per code, deduped on the labels the source gives.
pub fn areas_to_rows(
    areas: &[Area],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let prefix = format!("ext:{PROVIDER}:{AREAS_LAYER}:");
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing.iter().filter(|o| o.subject.starts_with(&prefix)) {
        held.insert(format!(
            "{}|{}|{}|{}",
            o.subject,
            o.props.get("name").cloned().unwrap_or_default(),
            o.props.get("iso2").cloned().unwrap_or_default(),
            o.props.get("iso3").cloned().unwrap_or_default()
        ));
    }
    let mut next = existing.iter().map(|o| o.seq).max().map_or(0, |s| s + 1);
    let mut rows = Vec::new();
    let mut already = 0usize;
    for a in areas {
        let subject = format!("ext:{PROVIDER}:{AREAS_LAYER}:{}", a.code);
        if !held.insert(format!("{}|{}|{}|{}", subject, a.name, a.iso2, a.iso3)) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = next;
        next += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = BTreeMap::new();
        props.insert("name".to_string(), a.name.clone());
        if !a.iso2.is_empty() {
            props.insert("iso2".to_string(), a.iso2.clone());
        }
        if !a.iso3.is_empty() {
            props.insert("iso3".to_string(), a.iso3.clone());
        }
        props.insert("is_group".to_string(), a.is_group.to_string());
        obs.props = props;
        rows.push(obs);
    }
    (rows, already)
}

/// One commodity code from the HS nomenclature.
#[derive(Debug, Clone, PartialEq)]
pub struct Commodity {
    pub code: String,
    pub description: String,
    pub parent: String,
    pub level: Option<u64>,
    pub is_leaf: Option<bool>,
    pub unit: String,
}

pub fn parse_commodities(json: &str) -> Result<Vec<Commodity>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rows = root
        .get("results")
        .and_then(Value::as_array)
        .ok_or("not a Comtrade HS reference file: no `results` array")?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(code) = row.get("id").and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }) else {
            continue;
        };
        let description = row
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if description.is_empty() {
            continue;
        }
        out.push(Commodity {
            code,
            description,
            parent: row
                .get("parent")
                .and_then(Value::as_str)
                .filter(|p| *p != "#")
                .unwrap_or("")
                .to_string(),
            level: row.get("aggrLevel").and_then(Value::as_u64),
            // The source writes this as "0" / "1", not as a boolean.
            is_leaf: row.get("isLeaf").and_then(|v| match v {
                Value::String(s) => Some(s == "1"),
                Value::Bool(b) => Some(*b),
                _ => None,
            }),
            unit: row
                .get("standardUnitAbbr")
                .and_then(Value::as_str)
                .filter(|u| *u != "n/a")
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(out)
}

/// Commodity rows: one subject per code, deduped on parent and description.
pub fn commodities_to_rows(
    items: &[Commodity],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let prefix = format!("ext:{PROVIDER}:{HS_LAYER}:");
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing.iter().filter(|o| o.subject.starts_with(&prefix)) {
        held.insert(format!(
            "{}|{}|{}",
            o.subject,
            o.props.get("parent").cloned().unwrap_or_default(),
            o.props.get("description").cloned().unwrap_or_default()
        ));
    }
    let mut next = existing.iter().map(|o| o.seq).max().map_or(0, |s| s + 1);
    let mut rows = Vec::new();
    let mut already = 0usize;
    for c in items {
        let subject = format!("ext:{PROVIDER}:{HS_LAYER}:{}", c.code);
        if !held.insert(format!("{}|{}|{}", subject, c.parent, c.description)) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), subject);
        obs.at = at;
        obs.seq = next;
        next += 1;
        obs.produced_by = Some(produced_by.to_string());
        let mut props = BTreeMap::new();
        props.insert("description".to_string(), c.description.clone());
        if !c.parent.is_empty() {
            props.insert("parent".to_string(), c.parent.clone());
        }
        if let Some(level) = c.level {
            props.insert("level".to_string(), level.to_string());
        }
        if let Some(leaf) = c.is_leaf {
            props.insert("is_leaf".to_string(), leaf.to_string());
        }
        if !c.unit.is_empty() {
            props.insert("unit".to_string(), c.unit.clone());
        }
        obs.props = props;
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Real rows from the preview tier (2026-11-18): Poland importing HS
    /// 842240 from Italy, a null value, a row the source flags
    /// `isReported: false`, and one missing its commodity code.
    const FIXTURE: &str = r#"{
      "elapsedTime":"0.14 secs","count":3,
      "data":[
        {"typeCode":"C","freqCode":"A","refYear":2024,"period":"2024",
         "reporterCode":616,"flowCode":"M","partnerCode":380,
         "classificationCode":"H6","cmdCode":"842240","customsCode":"C00","motCode":0,
         "altQtyUnitCode":8,"altQty":1118800.0,"netWgt":1118800.0,
         "primaryValue":59774853.0,"isReported":true},
        {"typeCode":"C","freqCode":"A","refYear":2024,"period":"2024",
         "reporterCode":616,"flowCode":"M","partnerCode":699,
         "classificationCode":"H6","cmdCode":"842240","customsCode":"C00","motCode":0,
         "primaryValue":null,"isReported":true},
        {"typeCode":"C","freqCode":"A","refYear":2024,"period":"2024",
         "reporterCode":616,"flowCode":"M","partnerCode":842,
         "classificationCode":"H6","cmdCode":"842240","customsCode":"C00","motCode":0,
         "primaryValue":123.0,"isReported":false},
        {"typeCode":"C","freqCode":"A","refYear":2024,"period":"2024",
         "reporterCode":616,"flowCode":"M",
         "classificationCode":"H6","customsCode":"C00","primaryValue":9.0}
      ]
    }"#;

    const AREAS: &str = r#"{"results":[
      {"id":0,"text":"World","PartnerCode":0,"PartnerDesc":"World",
       "PartnerCodeIsoAlpha2":"","PartnerCodeIsoAlpha3":"","isGroup":true},
      {"id":380,"text":"Italy","PartnerCode":380,"PartnerDesc":"Italy",
       "PartnerCodeIsoAlpha2":"IT","PartnerCodeIsoAlpha3":"ITA","isGroup":false}
    ]}"#;

    fn clock() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap()
    }

    #[test]
    fn parses_a_cell_and_counts_each_refusal_by_reason() {
        let parsed = parse_trade(FIXTURE).unwrap();
        let (cells, refused) = (&parsed.cells, &parsed.refused);
        assert_eq!(cells.len(), 2, "a flagged row is still a row");
        assert_eq!(refused["no-value"], 1, "a null primaryValue is not zero");
        assert_eq!(refused["incomplete-identity"], 1);
        assert!(
            !refused.contains_key("not-reported"),
            "isReported is evidence, not a refusal: Poland's real customs total is flagged false"
        );
        assert!(!parsed.capped, "four rows are nowhere near the cap");
        let c = &cells[0];
        assert_eq!(c.reporter, "616");
        assert_eq!(c.partner, "380");
        assert_eq!(c.value, Some(59_774_853.0));
        assert_eq!(c.net_weight_kg, Some(1_118_800.0));
        assert_eq!(c.alt_qty_unit, "8");
        assert_eq!(c.is_reported, Some(true));
        assert_eq!(cells[1].is_reported, Some(false));
    }

    #[test]
    fn identity_is_the_cell_and_the_props_carry_the_figures() {
        let cells = parse_trade(FIXTURE).unwrap().cells;
        let (rows, already) = to_rows(&cells, &[], clock(), "test");
        assert_eq!(already, 0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].subject, "ext:comtrade:trade:616:842240:M:380:2024");
        assert_eq!(rows[0].props["value_usd"], "59774853.000");
        assert_eq!(rows[0].props["classification"], "H6");
        assert_eq!(rows[0].props["flow"], "M");
        assert_eq!(rows[0].props["is_reported"], "true");
        assert_eq!(rows[1].props["is_reported"], "false");
    }

    #[test]
    fn refetch_is_already_present_but_a_revision_appends() {
        let cells = parse_trade(FIXTURE).unwrap().cells;
        let (first, _) = to_rows(&cells, &[], clock(), "test");
        let (again, already) = to_rows(&cells, &first, clock(), "test");
        assert!(again.is_empty(), "an identical payload appends nothing");
        assert_eq!(already, 2);

        let mut revised = cells.clone();
        revised[0].value = Some(61_000_000.0);
        let (rows, already) = to_rows(&revised, &first, clock(), "test");
        assert_eq!(already, 1, "the untouched row is still already-present");
        assert_eq!(
            rows.len(),
            1,
            "a revised figure is evidence, not a duplicate"
        );
        assert_eq!(rows[0].subject, "ext:comtrade:trade:616:842240:M:380:2024");
        assert_eq!(rows[0].props["value_usd"], "61000000.000");
    }

    #[test]
    fn zero_is_a_value_and_is_not_refused() {
        let json = r#"{"data":[{"period":"2024","reporterCode":616,"partnerCode":380,
            "cmdCode":"842240","flowCode":"M","primaryValue":0.0,"isReported":true}]}"#;
        let parsed = parse_trade(json).unwrap();
        assert_eq!(parsed.cells.len(), 1);
        assert_eq!(parsed.cells[0].value, Some(0.0));
        assert!(
            parsed.refused.is_empty(),
            "reported zero trade is a fact, not a refusal"
        );
    }

    #[test]
    fn a_full_page_is_flagged_as_capped_because_the_source_will_not_say() {
        let row = r#"{"period":"2024","reporterCode":616,"partnerCode":380,
            "cmdCode":"842240","flowCode":"M","primaryValue":1.0,"isReported":true}"#;
        let full = format!(r#"{{"count":500,"data":[{}]}}"#, vec![row; 500].join(","));
        assert!(
            parse_trade(&full).unwrap().capped,
            "500 rows is the cap, not a complete answer"
        );
        let short = format!(r#"{{"count":499,"data":[{}]}}"#, vec![row; 499].join(","));
        assert!(!parse_trade(&short).unwrap().capped);
    }

    #[test]
    fn a_non_comtrade_payload_is_refused_by_name() {
        let err = parse_trade(r#"{"count":0}"#).unwrap_err();
        assert!(err.contains("data"), "{err}");
    }

    #[test]
    fn commodities_are_keyed_by_code_with_their_own_description() {
        // `#` is the source's root-parent marker and also ends an `r#"`
        // literal, so this fixture needs the doubled delimiter.
        let json = r##"{"results":[
          {"id":"TOTAL","text":"Total - All H6 commodities","parent":"#",
           "isLeaf":"0","aggrLevel":0,"standardUnitAbbr":"n/a"},
          {"id":"842240","text":"842240 - Machinery for packing bottles","parent":"8422",
           "isLeaf":"1","aggrLevel":6,"standardUnitAbbr":"kg"}
        ]}"##;
        let items = parse_commodities(json).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].parent, "", "# is not a parent code");
        assert_eq!(items[1].code, "842240");
        assert_eq!(items[1].is_leaf, Some(true));
        assert_eq!(items[1].level, Some(6));
        let (rows, _) = commodities_to_rows(&items, &[], clock(), "test");
        assert_eq!(rows[1].subject, "ext:comtrade:hs:842240");
        assert_eq!(
            rows[1].props["description"],
            "842240 - Machinery for packing bottles"
        );
        assert_eq!(rows[1].props["unit"], "kg");
        let (again, already) = commodities_to_rows(&items, &rows, clock(), "test");
        assert!(again.is_empty());
        assert_eq!(already, 2);
    }

    #[test]
    fn areas_carry_the_sources_own_names_and_codes() {
        let areas = parse_areas(AREAS).unwrap();
        assert_eq!(areas.len(), 2);
        assert_eq!(areas[1].code, "380");
        assert_eq!(areas[1].iso3, "ITA");
        let (rows, _) = areas_to_rows(&areas, &[], clock(), "test");
        assert_eq!(rows[0].subject, "ext:comtrade:areas:0");
        assert_eq!(rows[0].props["name"], "World");
        assert_eq!(rows[0].props["is_group"], "true");
        let (again, already) = areas_to_rows(&areas, &rows, clock(), "test");
        assert!(again.is_empty());
        assert_eq!(already, 2);
    }
}
