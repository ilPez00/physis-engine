//! Declared-shape company rows → source-qualified observations.
//!
//! Only the shapes named here are read: `machines.csv`, `suppliers.csv`,
//! `inspections.csv`. Everything else stays a document fact. Identity is the
//! declaring source plus the row's own native id — never the label, never the
//! position — so two sources reporting the same machine stay two objects until
//! an explicit, evidenced alias exists (this module never creates one).
//!
//! A malformed row is refused by name rather than guessed at: a wrong delimiter
//! silently produces confident nonsense, which is the failure mode this project
//! exists to avoid.

use physis_kernel::Observation;
use serde_json::json;

/// What one folder yielded: rows to append, and names it would not interpret.
#[derive(Debug, Default, Clone)]
pub struct CompanyImport {
    pub observations: Vec<Observation>,
    /// `(file, reason)` — refused file or row, kept visible to the operator.
    pub refused: Vec<(String, String)>,
}

/// Identities this module is allowed to declare.
const SHAPES: &[(&str, &str, &[&str])] = &[
    ("machines.csv", "machine", &["source", "native_id", "label"]),
    (
        "suppliers.csv",
        "supplier",
        &["source", "native_id", "label"],
    ),
    (
        "inspections.csv",
        "inspection",
        &[
            "source",
            "report_id",
            "machine_source",
            "machine_id",
            "verdict",
        ],
    ),
];

fn cells(line: &str) -> Vec<&str> {
    line.split(',').map(str::trim).collect()
}

/// The saved mappings declared by an optional `company-mapping.json` in the
/// discovered folder, keyed by the kind they govern. The file's text arrives
/// through the same admitted doc chunks as every other file — this module
/// never reopens a path. Absent means no mapping; present but invalid is
/// refused by name and governs nothing (the named refusal is the record).
fn mapping_file_mappings(
    found: &physis_discover::Discovered,
    refused: &mut Vec<(String, String)>,
) -> std::collections::BTreeMap<String, CompanyMapping> {
    if !found.state.contains_key("company-mapping.json") {
        return std::collections::BTreeMap::new();
    }
    let none = std::collections::BTreeMap::new();
    let prefix = "doc:company-mapping.json::";
    let mut chunks: Vec<(usize, &str)> = Vec::new();
    let mut unsupported = false;
    for observation in &found.observations {
        if observation.source.0 != "doc" {
            continue;
        }
        if let Some(start) = observation.subject.strip_prefix(prefix) {
            match start.parse::<usize>() {
                Ok(start) => chunks.push((start, observation.body.as_str())),
                Err(_) => unsupported = true,
            }
        }
    }
    if chunks.is_empty() || unsupported {
        refused.push((
            "company-mapping.json".into(),
            "no complete admitted generic UTF-8 text".into(),
        ));
        return none;
    }
    chunks.sort_by_key(|(start, _)| *start);
    let text = chunks
        .into_iter()
        .map(|(_, body)| body)
        .collect::<Vec<_>>()
        .join("\n");
    match CompanyMapping::parse_all(&text) {
        Ok(list) => list.into_iter().map(|m| (m.kind.clone(), m)).collect(),
        Err(why) => {
            refused.push(("company-mapping.json".into(), why));
            none
        }
    }
}

/// Interpret only text already admitted by discovery; never reopen a path.
pub fn read(found: &physis_discover::Discovered) -> CompanyImport {
    let mut out = CompanyImport::default();
    let mappings = mapping_file_mappings(found, &mut out.refused);
    for (file, kind, required) in SHAPES {
        if !found.state.contains_key(*file)
            || found
                .skipped
                .iter()
                .any(|path| path == &format!("file:{file}"))
        {
            continue;
        }
        let prefix = format!("doc:{file}::");
        let mut chunks = Vec::new();
        let mut unsupported = false;
        for observation in &found.observations {
            if observation.source.0 != "doc" {
                continue;
            }
            if let Some(start) = observation.subject.strip_prefix(&prefix) {
                match start.parse::<usize>() {
                    Ok(start) => chunks.push((start, observation.body.as_str())),
                    Err(_) => unsupported = true,
                }
            }
        }
        if chunks.is_empty() || unsupported {
            out.refused.push((
                (*file).into(),
                "no complete admitted generic UTF-8 text".into(),
            ));
            continue;
        }
        chunks.sort_by_key(|(start, _)| *start);
        let mut lines = chunks.iter().flat_map(|(start, body)| {
            body.lines()
                .enumerate()
                .map(move |(index, line)| (start + index, line))
        });
        let Some((_, header)) = lines.next() else {
            continue;
        };
        let columns = cells(header);
        if header.contains('"')
            || columns.contains(&"")
            || columns
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != columns.len()
        {
            out.refused.push((
                (*file).into(),
                "duplicate, empty or quoted columns are unsupported".into(),
            ));
            continue;
        }
        // A saved mapping governs the header: its own fit check replaces the
        // declared-shape requirement, because a renamed export may spell the
        // required columns differently. Without a mapping, today's rule holds.
        let governed = mappings.get(*kind);
        if let Some(mapping) = governed {
            if let Err(drift) = mapping.check(&columns) {
                out.refused
                    .push(((*file).into(), format!("mapping drift: {drift:?}")));
                continue;
            }
        }
        if governed.is_none() {
            let missing: Vec<&str> = required
                .iter()
                .copied()
                .filter(|need| !columns.contains(need))
                .collect();
            if !missing.is_empty() {
                out.refused
                    .push(((*file).into(), format!("missing columns: {missing:?}")));
                continue;
            }
        }
        for (line_number, line) in lines {
            if line.contains('"') {
                out.refused.push((
                    (*file).into(),
                    format!("row {line_number}: quoted CSV is unsupported"),
                ));
                continue;
            }
            let row = cells(line);
            if row.len() != columns.len() {
                out.refused.push((
                    (*file).into(),
                    format!(
                        "row {} has {} cells, header has {}",
                        line_number,
                        row.len(),
                        columns.len()
                    ),
                ));
                continue;
            }
            // Canonical field lookup: unmapped files identify columns by
            // their own header (today's rule); a governed file renames every
            // column through the saved mapping, so the body carries the
            // canonical field names and the identity rule is unchanged.
            let canonical: std::collections::BTreeMap<&str, usize> = match governed {
                Some(mapping) => columns
                    .iter()
                    .enumerate()
                    .filter_map(|(i, header)| mapping.columns.get(*header).map(|c| (c.as_str(), i)))
                    .collect(),
                None => columns
                    .iter()
                    .enumerate()
                    .map(|(i, header)| (*header, i))
                    .collect(),
            };
            let field = |name: &str| canonical.get(name).map(|&i| row[i]).unwrap_or("");
            let source = field("source");
            let id = if *kind == "inspection" {
                field("report_id")
            } else {
                field("native_id")
            };
            if source.is_empty() || id.is_empty() {
                out.refused.push((
                    (*file).into(),
                    format!("row {} has no declaring source or native id", line_number),
                ));
                continue;
            }
            // Identity: declaring source + its own id. A colon would let two
            // different sources collide into one id, so it is refused.
            if source.contains(':') || id.contains(':') {
                out.refused.push((
                    (*file).into(),
                    format!(
                        "row {}: source and native id must not contain ':'",
                        line_number
                    ),
                ));
                continue;
            }
            let mut body = serde_json::Map::new();
            for (name, value) in canonical.iter() {
                body.insert((*name).to_string(), json!(row[*value]));
            }
            // Company records are not public by default: the store's existing
            // clearance filter withholds any row whose `class` outranks the
            // caller, and an unclassified row would be visible to everyone.
            let mut observation =
                Observation::new(format!("company:{kind}"), format!("{kind}:{source}:{id}"))
                    .with_body(serde_json::Value::Object(body).to_string())
                    .prop("class", "restricted")
                    .prop("path", *file)
                    .prop("line", line_number.to_string())
                    .by("intake_company");
            if let Some(label) = canonical.get("label") {
                if !row[*label].is_empty() {
                    observation = observation.prop("label", row[*label]);
                }
            }
            out.observations.push(observation);
        }
    }
    // A provider+agency JSON is not a World Monitor saved page. Refuse it here
    // instead of reinterpreting it through a parser that expects another shape.
    if found.state.contains_key("geo.json") {
        out.refused.push((
            "geo.json".into(),
            "provider/agency rows are not a supported geo page; use the World Monitor saved-page path"
                .into(),
        ));
    }
    out
}

/// Kinds this module declares; the read model projects exactly these.
pub const COMPANY_KINDS: [&str; 3] = ["machine", "supplier", "inspection"];

/// One current company record, projected from its latest admitted report.
#[derive(Debug, Clone, PartialEq)]
pub struct CompanyRow {
    /// Entity id, `{kind}:{source}:{native_id}` — never the label, never a row number.
    pub id: String,
    pub kind: String,
    pub label: Option<String>,
    /// Raw source values, unchanged: no unit, currency or rounding conversion.
    pub fields: std::collections::BTreeMap<String, String>,
    pub seq: u64,
    pub path: Option<String>,
    pub line: Option<u64>,
}

impl CompanyRow {
    /// `None` = field absent; `Some(Err)` = present but not a finite number;
    /// `Some(Ok(0.0))` = a measured zero. Never invents a default.
    pub fn number(&self, field: &str) -> Option<Result<f64, &'static str>> {
        let value = self.fields.get(field)?;
        Some(
            value
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .ok_or("not a finite number"),
        )
    }
}

/// Rows plus the refusals that kept a row out, so nothing is silently dropped.
#[derive(Debug, Default, Clone)]
pub struct CompanyReadModel {
    /// Sorted by `(kind, id)` so the order never depends on map iteration.
    pub rows: Vec<CompanyRow>,
    /// `(id, reason)`; a refused row has no fallback row.
    pub refused: Vec<(String, String)>,
    pub truncated: bool,
}

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_FIELDS: usize = 64;

/// Project current company rows from an admitted snapshot.
///
/// The latest evidence sequence wins; a malformed latest report is refused
/// instead of being replaced by an older one. No access filtering happens here:
/// the caller's snapshot is the only authority.
pub fn read_model(snap: &physis_query::Snapshot, limit: usize) -> CompanyReadModel {
    let mut out = CompanyReadModel::default();
    if limit == 0 {
        out.truncated = true;
        out.refused
            .push(("*".into(), "limit 0 requests no rows".into()));
        return out;
    }
    for (id, entity) in &snap.entities {
        if !COMPANY_KINDS.contains(&entity.kind.as_str()) {
            continue;
        }
        // Mentions count as evidence: a machine row citing a supplier puts its
        // seq on the supplier entity too. A report is the observation whose
        // subject *is* this entity, so mentions never win the projection.
        let latest = entity
            .evidence
            .iter()
            .copied()
            .filter(|seq| {
                snap.observations
                    .iter()
                    .any(|row| row.seq == *seq && row.subject == *id)
            })
            .max();
        let Some(seq) = latest else {
            out.refused
                .push((id.clone(), "no admitted report observation".into()));
            continue;
        };
        let Some(observation) = snap.observations.iter().find(|row| row.seq == seq) else {
            out.refused
                .push((id.clone(), format!("report {seq} is not in the snapshot")));
            continue;
        };
        if observation.body.len() > MAX_BODY_BYTES {
            out.refused.push((
                id.clone(),
                format!("report {seq} body exceeds {MAX_BODY_BYTES} bytes"),
            ));
            continue;
        }
        let fields = match serde_json::from_str::<serde_json::Value>(&observation.body) {
            Ok(serde_json::Value::Object(map)) if map.len() > MAX_FIELDS => {
                Err(format!("report {seq} has more than {MAX_FIELDS} fields"))
            }
            Ok(serde_json::Value::Object(map)) => map
                .into_iter()
                .map(|(name, value)| match value.as_str() {
                    Some(text) => Ok((name, text.to_string())),
                    None => Err(format!("report {seq} field {name:?} is not a string")),
                })
                .collect::<Result<std::collections::BTreeMap<_, _>, String>>(),
            Ok(_) => Err(format!("report {seq} is not a JSON object")),
            Err(error) => Err(format!("report {seq} is not valid JSON: {error}")),
        };
        let fields = match fields {
            Ok(fields) => fields,
            Err(reason) => {
                out.refused.push((id.clone(), reason));
                continue;
            }
        };
        out.rows.push(CompanyRow {
            id: id.clone(),
            kind: entity.kind.clone(),
            label: (!entity.label.is_empty()).then(|| entity.label.clone()),
            fields,
            seq,
            path: observation.props.get("path").cloned(),
            line: observation
                .props
                .get("line")
                .and_then(|line| line.parse().ok()),
        });
    }
    out.rows
        .sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
    if out.rows.len() > limit {
        out.rows.truncate(limit);
        out.truncated = true;
    }
    out
}

/// A saved mapping from one source export's headers to the canonical fields
/// `read()` expects. The caller owns the file: this module parses and checks,
/// it never writes or silently repairs a mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyMapping {
    /// The declaring source these headers belong to.
    pub source: String,
    /// A declared shape, e.g. `supplier`.
    pub kind: String,
    /// Source header name -> canonical field name.
    pub columns: std::collections::BTreeMap<String, String>,
    /// Canonical fields that must be covered.
    pub required: Vec<String>,
}

/// What a saved mapping refuses on a header it does not fit. Every variant
/// names the column: a near-miss is drift, never a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingDrift {
    /// A mapped source header is absent from the file.
    MissingHeader(String),
    /// The file has a header no mapped column names.
    UnexpectedHeader(String),
    /// A required canonical field no column maps to.
    MissingField(String),
}

impl CompanyMapping {
    /// Parse a caller-owned mapping file. Refuses rather than defaulting.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("mapping is not valid JSON: {error}"))?;
        let serde_json::Value::Object(object) = value else {
            return Err("mapping is not a JSON object".into());
        };
        Self::from_object(&object)
    }

    /// Parse a mapping file holding a JSON array of mappings. The whole
    /// file must be unambiguous: two mappings for one kind, a kind this
    /// module does not declare, an empty file and a non-array are each
    /// refused — never resolved by order or by silence.
    pub fn parse_all(text: &str) -> Result<Vec<Self>, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("mapping file is not valid JSON: {error}"))?;
        let serde_json::Value::Array(items) = value else {
            return Err("mapping file is not a JSON array".into());
        };
        if items.is_empty() {
            return Err("mapping file maps nothing".into());
        }
        let mut out = Vec::with_capacity(items.len());
        let mut seen = std::collections::BTreeSet::new();
        for (i, item) in items.iter().enumerate() {
            let serde_json::Value::Object(object) = item else {
                return Err(format!("mapping {i} is not a JSON object"));
            };
            let mapping =
                Self::from_object(object).map_err(|error| format!("mapping {i}: {error}"))?;
            if !COMPANY_KINDS.contains(&mapping.kind.as_str()) {
                return Err(format!(
                    "mapping {i} declares kind {:?}, which is not a declared company kind",
                    mapping.kind
                ));
            }
            if !seen.insert(mapping.kind.clone()) {
                return Err(format!(
                    "mapping file declares kind {:?} twice",
                    mapping.kind
                ));
            }
            out.push(mapping);
        }
        Ok(out)
    }

    fn from_object(object: &serde_json::Map<String, serde_json::Value>) -> Result<Self, String> {
        let text_field = |name: &str| -> Result<String, String> {
            match object.get(name) {
                Some(serde_json::Value::String(value)) if !value.trim().is_empty() => {
                    Ok(value.clone())
                }
                Some(serde_json::Value::String(_)) => Err(format!("mapping {name:?} is empty")),
                Some(_) => Err(format!("mapping {name:?} is not a string")),
                None => Err(format!("mapping has no {name:?}")),
            }
        };
        let source = text_field("source")?;
        let kind = text_field("kind")?;
        let mut columns = std::collections::BTreeMap::new();
        match object.get("columns") {
            Some(serde_json::Value::Object(map)) if !map.is_empty() => {
                for (header, field) in map {
                    let serde_json::Value::String(field) = field else {
                        return Err(format!("mapping column {header:?} does not name a field"));
                    };
                    if header.trim().is_empty() || field.trim().is_empty() {
                        return Err("mapping has an empty header or field name".into());
                    }
                    columns.insert(header.clone(), field.clone());
                }
            }
            Some(serde_json::Value::Object(_)) => return Err("mapping maps no columns".into()),
            Some(_) => return Err("mapping columns are not an object".into()),
            None => return Err("mapping has no \"columns\"".into()),
        }
        let mut required = Vec::new();
        match object.get("required") {
            Some(serde_json::Value::Array(items)) => {
                for item in items {
                    let serde_json::Value::String(field) = item else {
                        return Err("mapping required entry is not a string".into());
                    };
                    if field.trim().is_empty() {
                        return Err("mapping required entry is empty".into());
                    }
                    required.push(field.clone());
                }
            }
            Some(_) => return Err("mapping required is not an array".into()),
            None => {}
        }
        let mapping = Self {
            source,
            kind,
            columns,
            required,
        };
        mapping.validate()?;
        Ok(mapping)
    }

    /// The invariants `parse` enforces, so a hand-built mapping cannot skip them.
    pub fn validate(&self) -> Result<(), String> {
        if self.source.trim().is_empty() {
            return Err("mapping source is empty".into());
        }
        if self.kind.trim().is_empty() {
            return Err("mapping kind is empty".into());
        }
        if self.columns.is_empty() {
            return Err("mapping maps no columns".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for field in self.columns.values() {
            if !seen.insert(field.as_str()) {
                return Err(format!("two columns map to field {field:?}"));
            }
        }
        for field in &self.required {
            if !self.columns.values().any(|mapped| mapped == field) {
                return Err(format!("required field {field:?} is not mapped"));
            }
        }
        Ok(())
    }

    /// The persisted form. Round-trips through `parse`.
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "source": self.source,
            "kind": self.kind,
            "columns": self.columns,
            "required": self.required,
        })
        .to_string()
    }

    /// Fit a saved mapping to a real header row. Order is irrelevant; a named
    /// header the mapping does not cover is drift, never a dropped column.
    pub fn check(&self, header: &[&str]) -> Result<(), Vec<MappingDrift>> {
        let mut drift = Vec::new();
        for mapped in self.columns.keys() {
            if !header.contains(&mapped.as_str()) {
                drift.push(MappingDrift::MissingHeader(mapped.clone()));
            }
        }
        for name in header {
            if !self.columns.contains_key(*name) {
                drift.push(MappingDrift::UnexpectedHeader((*name).to_string()));
            }
        }
        for field in &self.required {
            if !self.columns.values().any(|mapped| mapped == field) {
                drift.push(MappingDrift::MissingField(field.clone()));
            }
        }
        if drift.is_empty() {
            Ok(())
        } else {
            Err(drift)
        }
    }
}

#[cfg(test)]
mod tests {
    use physis_kernel::Observation;
    use std::path::Path;

    fn read(root: &Path) -> super::CompanyImport {
        super::read(&physis_discover::discover_tree(root, &Default::default()))
    }

    fn fixture(name: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(
            format!(
                "{}/../../docs/demo/reference-company/exports/machines.csv",
                env!("CARGO_MANIFEST_DIR")
            ),
            dir.path().join("machines.csv"),
        )
        .unwrap();
        for file in ["suppliers.csv", "inspections.csv", "geo.json"] {
            std::fs::copy(
                format!(
                    "{}/../../docs/demo/reference-company/exports/{file}",
                    env!("CARGO_MANIFEST_DIR")
                ),
                dir.path().join(file),
            )
            .unwrap();
        }
        std::fs::write(dir.path().join(name), "ignored\n").unwrap();
        dir
    }

    /// Two sources, one native id and one label: two identities, never merged.
    #[test]
    fn same_native_id_from_two_sources_stays_two_objects() {
        let dir = fixture("notes.txt");
        let imported = read(dir.path());
        let machines: Vec<_> = imported
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("machine:"))
            .map(|o| o.subject.clone())
            .collect();
        assert_eq!(machines, vec!["machine:erp_a:P-14", "machine:erp_b:P-14"]);
        // Neither row's identity came from the label.
        assert!(imported
            .observations
            .iter()
            .all(|o| o.props.get("label").map(String::as_str) != Some("machine:P-14")));
    }

    /// Ambiguous inspection rows survive as rows with their own uncertainty;
    /// nothing invents a timestamp or resolves the two verdicts.
    #[test]
    fn conflicting_and_incomplete_inspections_are_kept_verbatim() {
        let dir = fixture("notes.txt");
        let imported = read(dir.path());
        let reports: Vec<String> = imported
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("inspection:"))
            .map(|o| o.body.clone())
            .collect();
        assert_eq!(reports.len(), 3);
        assert!(reports[1].contains("\"verdict\":\"fail\""));
        assert!(reports[2].contains("\"observed_at\":\"\""));
    }

    #[test]
    fn a_provider_geo_page_is_refused_not_reinterpreted() {
        let dir = fixture("notes.txt");
        let imported = read(dir.path());
        assert!(imported
            .refused
            .iter()
            .any(|(file, why)| file == "geo.json" && why.contains("not a supported geo page")));
    }

    #[test]
    fn malformed_rows_and_missing_identity_are_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("machines.csv"),
            "source,native_id,label\nerp_a,P-14,Pump\nbroken,row\n,no-source,X\n",
        )
        .unwrap();
        let imported = read(dir.path());
        assert_eq!(imported.observations.len(), 1);
        assert_eq!(imported.observations[0].subject, "machine:erp_a:P-14");
        assert_eq!(imported.refused.len(), 2);
        assert!(imported
            .refused
            .iter()
            .any(|(_, why)| why.contains("cells")));
        assert!(imported
            .refused
            .iter()
            .any(|(_, why)| why.contains("no declaring source")));
    }

    /// Imported company rows carry a class, so the existing clearance filter has
    /// something to withhold. End-to-end withholding through MCP is a separate,
    /// still-unverified step.
    #[test]
    fn company_rows_are_classified_restricted() {
        let dir = fixture("notes.txt");
        let imported = read(dir.path());
        assert!(!imported.observations.is_empty());
        assert!(imported
            .observations
            .iter()
            .all(|o| o.props.get("class").map(String::as_str) == Some("restricted")));
    }

    // --- saved mapping wiring (dev card 2026-11-17 company-mapping-intake) ---

    /// A renamed-header export with a saved mapping imports under canonical
    /// field names, with the same identity rule and exact provenance.
    #[test]
    fn a_renamed_header_export_imports_with_canonical_field_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("machines.csv"),
            "Quelle,Maschine_ID,Bezeichnung\nerp_a,P-14,Pump 14\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("company-mapping.json"),
            r#"[{"source":"erp-export","kind":"machine",
                 "columns":{"Quelle":"source","Maschine_ID":"native_id","Bezeichnung":"label"},
                 "required":["source","native_id"]}]"#,
        )
        .unwrap();
        let imported = read(dir.path());
        let machines: Vec<_> = imported
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("machine:"))
            .collect();
        assert_eq!(machines.len(), 1, "{:?}", imported.refused);
        assert_eq!(machines[0].subject, "machine:erp_a:P-14");
        assert!(machines[0].body.contains(r#""source":"erp_a""#));
        assert!(machines[0].body.contains(r#""native_id":"P-14""#));
        assert!(machines[0].body.contains(r#""label":"Pump 14""#));
        assert!(
            !machines[0].body.contains("Quelle"),
            "source header leaked into the body"
        );
        assert_eq!(
            machines[0].props.get("path").map(String::as_str),
            Some("machines.csv")
        );
        assert_eq!(
            machines[0].props.get("line").map(String::as_str),
            Some("2"),
            "provenance must stay the real row line, not a renamed guess"
        );
    }

    /// A mapping that does not fit the real header refuses the whole file:
    /// every drift variant is named, no row is imported from it.
    #[test]
    fn a_drifted_header_refuses_the_file_and_imports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // Bezeichnung is mapped but absent (MissingHeader); Maschine_ID and
        // Extra are real but unmapped (UnexpectedHeader). A required field no
        // column maps to cannot reach check() here: parse refuses it earlier
        // ("required field ... is not mapped"), which its own test covers.
        std::fs::write(
            dir.path().join("machines.csv"),
            "Quelle,Maschine_ID,Extra\nerp_a,P-14,x\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("company-mapping.json"),
            r#"[{"source":"erp-export","kind":"machine",
                 "columns":{"Quelle":"source","Bezeichnung":"label"},
                 "required":["source","label"]}]"#,
        )
        .unwrap();
        let imported = read(dir.path());
        assert!(
            imported.observations.is_empty(),
            "a drifted file must not import rows"
        );
        let drift = imported
            .refused
            .iter()
            .find(|(file, _)| file == "machines.csv")
            .map(|(_, why)| why.clone())
            .expect("the drift must be refused by name");
        assert!(drift.contains("MissingHeader(\"Bezeichnung\")"), "{drift}");
        assert!(
            drift.contains("UnexpectedHeader(\"Maschine_ID\")"),
            "{drift}"
        );
        assert!(drift.contains("UnexpectedHeader(\"Extra\")"), "{drift}");
    }

    /// Two mappings for one kind are ambiguous — refused, never resolved by order.
    #[test]
    fn two_mappings_for_one_kind_are_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("machines.csv"),
            "source,native_id,label\nerp_a,P-14,Pump\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("company-mapping.json"),
            r#"[{"source":"a","kind":"machine","columns":{"source":"source"}},
                {"source":"b","kind":"machine","columns":{"source":"source"}}]"#,
        )
        .unwrap();
        let imported = read(dir.path());
        assert!(
            imported
                .refused
                .iter()
                .any(|(file, why)| file == "company-mapping.json" && why.contains("machine")),
            "{:?}",
            imported.refused
        );
    }

    /// A mapping for a kind this module does not declare is refused by name.
    #[test]
    fn a_mapping_for_an_unknown_kind_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("machines.csv"),
            "source,native_id,label\nerp_a,P-14,Pump\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("company-mapping.json"),
            r#"[{"source":"a","kind":"widget","columns":{"source":"source"}}]"#,
        )
        .unwrap();
        let imported = read(dir.path());
        assert!(imported
            .refused
            .iter()
            .any(|(file, why)| file == "company-mapping.json" && why.contains("widget")));
    }

    /// A mapping file that cannot be parsed is refused by name; it never
    /// silently falls back to "no mapping".
    #[test]
    fn a_malformed_mapping_file_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("machines.csv"),
            "source,native_id,label\nerp_a,P-14,Pump\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("company-mapping.json"), "{not json").unwrap();
        let imported = read(dir.path());
        assert!(imported
            .refused
            .iter()
            .any(|(file, why)| file == "company-mapping.json" && why.contains("JSON")));
    }

    #[test]
    fn parse_all_accepts_an_array_and_refuses_non_arrays() {
        let ok = super::CompanyMapping::parse_all(
            r#"[{"source":"a","kind":"machine","columns":{"source":"source","native_id":"native_id"}}]"#,
        )
        .unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].kind, "machine");
        assert!(super::CompanyMapping::parse_all(r#"{"source":"a"}"#).is_err());
        assert!(super::CompanyMapping::parse_all("[]").is_err());
        assert!(super::CompanyMapping::parse_all(r#"[{"source":"a"}]"#).is_err());
    }

    #[test]
    fn a_missing_folder_is_empty_not_an_error() {
        let imported = read(Path::new("/nonexistent-company-folder"));
        assert!(imported.observations.is_empty() && imported.refused.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn company_symlink_cannot_import_outside_the_approved_folder() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let source = outside.path().join("private.csv");
        std::fs::write(
            &source,
            "source,native_id,label\nexternal,OUTSIDE,private\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(source, root.path().join("machines.csv")).unwrap();
        let imported = read(root.path());
        assert!(
            imported.observations.is_empty(),
            "company reader followed a symlink"
        );
        let preview = crate::intake_preview(&[root.path().to_path_buf()], &Default::default());
        assert!(
            preview
                .interpretation_refusals
                .iter()
                .any(|(file, reason)| file.ends_with("machines.csv")
                    && reason.contains("symbolic link")),
            "the excluded symlink must remain visible to the operator"
        );
    }

    #[test]
    fn typed_import_cannot_bypass_excludes_or_scan_budgets() {
        for cfg in [
            physis_discover::DiscoverConfig {
                excludes: vec!["machines.csv".into()],
                ..Default::default()
            },
            physis_discover::DiscoverConfig {
                max_files: 0,
                ..Default::default()
            },
            physis_discover::DiscoverConfig {
                max_bytes_per_file: 10,
                ..Default::default()
            },
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join("machines.csv"),
                "source,native_id,label\nerp,A,Machine\n",
            )
            .unwrap();
            let (_, discovered) = crate::Runtime::observe(root.path(), &cfg).unwrap();
            assert!(
                discovered
                    .observations
                    .iter()
                    .all(|row| !row.source.0.starts_with("company:")),
                "typed reader bypassed scan admission: {cfg:?}"
            );
        }
    }

    #[test]
    fn emitted_company_kinds_are_declared_by_the_canonical_ontology() {
        let root = fixture("notes.txt");
        let imported = read(root.path());
        let ontology = physis_ontology::Ontology::canonical();
        let kinds: std::collections::BTreeSet<_> = imported
            .observations
            .iter()
            .map(|row| row.subject.split_once(':').unwrap().0)
            .collect();
        assert_eq!(kinds.len(), 3, "all declared shapes must reach the check");
        for kind in kinds {
            assert!(
                ontology
                    .entities
                    .values()
                    .any(|entity| entity.id_kind == kind),
                "emitted company kind absent from canonical ontology: {kind}"
            );
        }
    }

    #[test]
    fn typed_refusals_survive_preview_and_every_import_report() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("machines.csv"),
            "unsupported,header\nx,y\n",
        )
        .unwrap();
        std::fs::write(root.path().join("geo.json"), "{}").unwrap();
        std::fs::write(root.path().join(".env"), "SYNTHETIC_ONLY").unwrap();
        let roots = vec![root.path().to_path_buf()];
        let cfg = physis_discover::DiscoverConfig::default();
        let preview = crate::intake_preview(&roots, &cfg);
        assert_eq!(preview.refused, vec![".env"]);
        assert_eq!(preview.interpretation_refusals.len(), 2);
        assert!(
            !root.path().join(".physis-next").exists(),
            "preview published a store"
        );
        let (_, report) = crate::observe_roots_reported(&roots, &cfg).unwrap();
        assert_eq!(
            report.interpretation_refusals,
            preview.interpretation_refusals
        );
        let (_, discovered) = crate::Runtime::observe(root.path(), &cfg).unwrap();
        assert_eq!(discovered.interpretation_refusals.len(), 2);
        let store = tempfile::tempdir().unwrap();
        let merged = crate::observe_roots_into(store.path(), &roots, &cfg).unwrap();
        assert_eq!(
            merged.interpretation_refusals,
            preview.interpretation_refusals
        );
    }

    #[test]
    fn ambiguous_headers_and_unsupported_quotes_are_refused() {
        for text in [
            "source,native_id,label,source\nerp_a,P-14,Pump,erp_b\n",
            "source,native_id,label\n\"erp_a\",P-14,Pump\n",
            "source,native_id,label\nerp_a,P-14,\"Pump\"\n",
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("machines.csv"), text).unwrap();
            let imported = read(root.path());
            assert!(
                imported.observations.is_empty(),
                "ambiguous CSV became a typed claim"
            );
            assert!(!imported.refused.is_empty());
        }
    }

    #[test]
    fn changed_company_reports_append_evidence_but_unchanged_scans_do_not() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("suppliers.csv");
        std::fs::write(
            &source,
            "source,native_id,label,lead_days\ncrm_a,S-01,Acme,12\n",
        )
        .unwrap();
        crate::Runtime::observe(root.path(), &Default::default()).unwrap();
        std::fs::write(
            &source,
            "source,native_id,label,lead_days\ncrm_a,S-01,Acme,35\n",
        )
        .unwrap();
        std::fs::File::open(&source)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_234_567))
            .unwrap();
        let (runtime, _) = crate::Runtime::observe(root.path(), &Default::default()).unwrap();
        let reports: Vec<_> = runtime
            .snap
            .observations
            .iter()
            .filter(|row| row.source.0 == "company:supplier")
            .collect();
        assert_eq!(reports.len(), 2, "changed typed report was discarded");
        assert!(reports[0].body.contains("\"lead_days\":\"12\""));
        assert!(reports[1].body.contains("\"lead_days\":\"35\""));
        assert_eq!(
            runtime.snap.entities["supplier:crm_a:S-01"].evidence.len(),
            2
        );
        let log = root.path().join(".physis-next/observations.jsonl");
        let before = std::fs::read(&log).unwrap();
        crate::Runtime::observe(root.path(), &Default::default()).unwrap();
        assert_eq!(std::fs::read(log).unwrap(), before);
        std::fs::write(
            &source,
            "source,native_id,label,lead_days\ncrm_a,S-01,Acme,12\n",
        )
        .unwrap();
        std::fs::File::open(&source)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_234_568))
            .unwrap();
        let (runtime, _) = crate::Runtime::observe(root.path(), &Default::default()).unwrap();
        assert_eq!(
            runtime
                .snap
                .observations
                .iter()
                .filter(|row| row.source.0 == "company:supplier")
                .count(),
            3,
            "reversion evidence was discarded"
        );
    }

    #[test]
    fn fixture_rows_reach_the_read_model_with_provenance() {
        let dir = fixture("notes.txt");
        let (runtime, _) = crate::Runtime::observe(dir.path(), &Default::default()).unwrap();
        let model = super::read_model(&runtime.snap, 100);
        let acme = model
            .rows
            .iter()
            .find(|row| row.id == "supplier:crm_a:S-01")
            .unwrap_or_else(|| panic!("crm_a S-01 missing from {:?}", model.refused));
        assert_eq!(acme.kind, "supplier");
        assert_eq!(
            acme.fields.get("lead_days").map(String::as_str),
            Some("12"),
            "fields: {:?}",
            acme.fields
        );
        assert_eq!(acme.path.as_deref(), Some("suppliers.csv"));
        assert_eq!(acme.line, Some(2));
        assert_eq!(acme.label.as_deref(), Some("Acme"));
        // Same native id from a second source stays its own row.
        assert!(model.rows.iter().any(|row| row.id == "supplier:crm_b:S-01"));
        // A row that merely cites a supplier is not that supplier's report.
        let machine = model
            .rows
            .iter()
            .find(|row| row.id == "machine:erp_a:P-14")
            .expect("machine row missing");
        assert_eq!(
            machine.fields.get("label").map(String::as_str),
            Some("Pump 14")
        );
    }

    fn report(seq: u64, subject: &str, body: serde_json::Value) -> Observation {
        let mut row = Observation::new("company:supplier", subject)
            .with_body(body.to_string())
            .prop("path", "suppliers.csv")
            .prop("line", "2");
        row.seq = seq;
        row
    }

    fn snapshot(rows: Vec<Observation>) -> physis_query::Snapshot {
        let mut entities: std::collections::BTreeMap<String, physis_query::Entity> =
            std::collections::BTreeMap::new();
        for row in &rows {
            let kind = row
                .subject
                .split_once(':')
                .map(|(kind, _)| kind)
                .unwrap_or("");
            entities
                .entry(row.subject.clone())
                .and_modify(|entity| entity.evidence.push(row.seq))
                .or_insert(physis_query::Entity {
                    id: physis_kernel::EntityId(row.subject.clone()),
                    kind: kind.to_string(),
                    label: String::new(),
                    evidence: vec![row.seq],
                });
        }
        physis_query::Snapshot {
            entities,
            observations: rows,
            ..Default::default()
        }
    }

    #[test]
    fn read_model_keeps_two_sources_apart() {
        let model = super::read_model(
            &snapshot(vec![
                report(
                    3,
                    "supplier:crm_a:S-01",
                    serde_json::json!({"lead_days": "12"}),
                ),
                report(
                    4,
                    "supplier:erp_b:S-01",
                    serde_json::json!({"lead_days": "35"}),
                ),
            ]),
            10,
        );
        assert_eq!(
            model.rows.len(),
            2,
            "same native id from two sources was merged"
        );
        assert_eq!(model.rows[0].id, "supplier:crm_a:S-01");
        assert_eq!(model.rows[1].id, "supplier:erp_b:S-01");
    }

    #[test]
    fn read_model_takes_the_greatest_sequence() {
        let rows = vec![
            report(
                5,
                "supplier:crm_a:S-01",
                serde_json::json!({"lead_days": "12"}),
            ),
            report(
                9,
                "supplier:crm_a:S-01",
                serde_json::json!({"lead_days": "35"}),
            ),
        ];
        let forward = super::read_model(&snapshot(rows.clone()), 10);
        let mut reversed = rows;
        reversed.reverse();
        let backward = super::read_model(&snapshot(reversed), 10);
        assert_eq!(
            forward.rows, backward.rows,
            "input order changed the projection"
        );
        assert_eq!(forward.rows.len(), 1, "historical reports became rows");
        assert_eq!(forward.rows[0].seq, 9);
        assert_eq!(forward.rows[0].fields["lead_days"], "35");
    }

    #[test]
    fn read_model_refuses_an_entity_whose_evidence_is_not_admitted() {
        let mut rows = vec![report(
            5,
            "supplier:crm_a:S-01",
            serde_json::json!({"lead_days": "12"}),
        )];
        rows.push(report(
            7,
            "supplier:crm_a:S-02",
            serde_json::json!({"lead_days": "4"}),
        ));
        let mut snap = snapshot(rows);
        // The entity claims a report the snapshot does not carry.
        snap.entities
            .get_mut("supplier:crm_a:S-01")
            .unwrap()
            .evidence = vec![99];
        let model = super::read_model(&snap, 10);
        assert_eq!(model.rows.len(), 1, "an unadmitted report became a row");
        assert!(model
            .refused
            .iter()
            .any(|(id, _)| id == "supplier:crm_a:S-01"));
    }

    #[test]
    fn number_distinguishes_absent_invalid_and_zero() {
        let model = super::read_model(
            &snapshot(vec![report(
                3,
                "supplier:crm_a:S-01",
                serde_json::json!({"lead_days": "0", "rating": "n/a"}),
            )]),
            10,
        );
        let row = &model.rows[0];
        assert_eq!(row.number("missing"), None);
        assert_eq!(row.number("lead_days"), Some(Ok(0.0)));
        assert!(matches!(row.number("rating"), Some(Err(_))));
    }

    #[test]
    fn read_model_refuses_a_malformed_latest_report() {
        let mut broken = report(
            9,
            "supplier:crm_a:S-01",
            serde_json::json!({"lead_days": "35"}),
        );
        broken.body = "not json".into();
        let model = super::read_model(
            &snapshot(vec![
                report(
                    5,
                    "supplier:crm_a:S-01",
                    serde_json::json!({"lead_days": "12"}),
                ),
                broken,
            ]),
            10,
        );
        assert!(
            model.rows.is_empty(),
            "a malformed latest report fell back to older data"
        );
        assert!(model
            .refused
            .iter()
            .any(|(id, _)| id == "supplier:crm_a:S-01"));
    }

    #[test]
    fn read_model_keeps_exact_provenance() {
        let model = super::read_model(
            &snapshot(vec![report(
                42,
                "supplier:crm_a:S-01",
                serde_json::json!({"lead_days": "12"}),
            )]),
            10,
        );
        let row = &model.rows[0];
        assert_eq!(row.seq, 42);
        assert_eq!(row.path.as_deref(), Some("suppliers.csv"));
        assert_eq!(row.line, Some(2));
    }

    #[test]
    fn read_model_is_bounded_and_skips_other_kinds() {
        let rows = vec![
            report(
                3,
                "supplier:crm_a:S-01",
                serde_json::json!({"lead_days": "12"}),
            ),
            report(
                4,
                "supplier:crm_a:S-02",
                serde_json::json!({"lead_days": "4"}),
            ),
            report(5, "file:notes.txt", serde_json::json!({"x": "y"})),
        ];
        let full = super::read_model(&snapshot(rows.clone()), 10);
        assert_eq!(
            full.rows.len(),
            2,
            "a non-company kind became a company row"
        );
        assert!(!full.truncated);
        let bounded = super::read_model(&snapshot(rows.clone()), 1);
        assert_eq!(bounded.rows.len(), 1);
        assert!(bounded.truncated);
        let none = super::read_model(&snapshot(rows), 0);
        assert!(none.rows.is_empty() && none.truncated && !none.refused.is_empty());
    }

    #[test]
    fn read_model_refuses_oversized_reports() {
        let mut wide = serde_json::Map::new();
        for index in 0..=super::MAX_FIELDS {
            wide.insert(format!("f{index}"), serde_json::json!("v"));
        }
        let tall = "x".repeat(super::MAX_BODY_BYTES + 1);
        let model = super::read_model(
            &snapshot(vec![
                report(3, "supplier:crm_a:S-01", serde_json::Value::Object(wide)),
                report(4, "supplier:crm_a:S-02", serde_json::json!({"body": tall})),
            ]),
            10,
        );
        assert!(model.rows.is_empty(), "an oversized report was accepted");
        assert_eq!(model.refused.len(), 2);
    }

    fn suppliers_mapping() -> super::CompanyMapping {
        super::CompanyMapping::parse(
            r#"{
                "source": "crm_a",
                "kind": "supplier",
                "columns": {
                    "vendor": "source",
                    "vendor_id": "native_id",
                    "vendor_name": "label",
                    "lead_time": "lead_days"
                },
                "required": ["source", "native_id"]
            }"#,
        )
        .expect("mapping fixture parses")
    }

    #[test]
    fn saved_mapping_accepts_its_own_export_and_round_trips() {
        let mapping = suppliers_mapping();
        assert_eq!(
            mapping.check(&["vendor", "vendor_id", "vendor_name", "lead_time"]),
            Ok(())
        );
        assert_eq!(
            super::CompanyMapping::parse(&mapping.to_json()),
            Ok(mapping),
            "a saved mapping did not survive its own persisted form"
        );
    }

    #[test]
    fn saved_mapping_ignores_header_order() {
        assert_eq!(
            suppliers_mapping().check(&["lead_time", "vendor_name", "vendor_id", "vendor"]),
            Ok(()),
            "reordering an export's columns changed the mapping verdict"
        );
    }

    #[test]
    fn saved_mapping_names_a_missing_header() {
        assert_eq!(
            suppliers_mapping().check(&["vendor", "vendor_id", "lead_time"]),
            Err(vec![super::MappingDrift::MissingHeader(
                "vendor_name".into()
            )])
        );
    }

    #[test]
    fn saved_mapping_names_an_unexpected_header() {
        assert_eq!(
            suppliers_mapping().check(&[
                "vendor",
                "vendor_id",
                "vendor_name",
                "lead_time",
                "notes"
            ]),
            Err(vec![super::MappingDrift::UnexpectedHeader("notes".into())]),
            "an unmapped column was silently dropped"
        );
    }

    #[test]
    fn saved_mapping_refuses_two_columns_for_one_field() {
        assert!(super::CompanyMapping::parse(
            r#"{"source":"crm_a","kind":"supplier","columns":{"a":"label","b":"label"}}"#
        )
        .is_err());
    }

    #[test]
    fn saved_mapping_refuses_an_unmapped_required_field() {
        assert!(super::CompanyMapping::parse(
            r#"{"source":"crm_a","kind":"supplier","columns":{"a":"label"},"required":["native_id"]}"#
        )
        .is_err());
    }

    #[test]
    fn a_unit_suffix_is_drift_not_a_guess() {
        assert_eq!(
            suppliers_mapping().check(&["vendor", "vendor_id", "vendor_name", "lead_time_days"]),
            Err(vec![
                super::MappingDrift::MissingHeader("lead_time".into()),
                super::MappingDrift::UnexpectedHeader("lead_time_days".into()),
            ]),
            "a renamed unit column was remapped instead of refused"
        );
    }
}
