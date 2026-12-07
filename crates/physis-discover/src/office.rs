//! Office documents (doc/docx/odt/rtf) and spreadsheets (xls/xlsx/ods) as
//! ordinary observations, through the external `soffice`.
//!
//! Parsing container formats in-crate would mean a large, security-sensitive
//! dependency (the same decision `document.rs` made for PDFs), so extraction
//! is delegated: text documents convert to txt; workbooks convert to **flat
//! ODS** (`fods`, one UTF-8 XML file holding *every* sheet) and are parsed here
//! with a small tolerant scanner — no XML crate, same posture as the email
//! decoder.
//!
//! Honesty rule: an office file that cannot be extracted produces exactly one
//! `doc-unparsed:` receipt naming why, and **zero** `doc:` passages.
//!
//! ```text
//! shortcut: soffice handles one file per invocation (~1-2 s each); batch the
//! call when a repo actually holds many office files.
//! ```

use std::path::Path;
use std::time::Duration;

use physis_kernel::Observation;

use crate::document::passages_with;

/// Extensions converted to text (word-processing documents).
const DOC_EXTS: &[&str] = &["doc", "docx", "odt", "rtf"];

/// Extensions converted to fods (spreadsheets).
const SHEET_EXTS: &[&str] = &["xls", "xlsx", "ods"];

pub fn is_office_doc(rel: &str) -> bool {
    ext_of(rel).is_some_and(|e| DOC_EXTS.contains(&e.as_str()))
}

pub fn is_sheet(rel: &str) -> bool {
    ext_of(rel).is_some_and(|e| SHEET_EXTS.contains(&e.as_str()))
}

/// True for any file type this module owns extraction for.
pub fn is_office(rel: &str) -> bool {
    is_office_doc(rel) || is_sheet(rel)
}

fn ext_of(rel: &str) -> Option<String> {
    rel.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase().to_string())
}

/// Hard cap on extracted text per file, shared with the document cap.
const MAX_OFFICE_CHARS: usize = crate::document::MAX_PDF_CHARS;

/// Read an office file into `doc:` passages, or one `doc-unparsed:` receipt.
pub fn office_passages(rel: &str, path: &Path) -> Vec<Observation> {
    let sheet = is_sheet(rel);
    match extract(path, sheet) {
        Ok(text) => {
            let mut out = if sheet {
                sheet_docs(rel, &text)
            } else {
                passages_with(rel, &text, "scan_office")
            };
            if out.is_empty() {
                // A readable document with no text is not knowledge, but not a
                // reader failure either; one receipt keeps it visible.
                out.push(unparsed_receipt(
                    rel,
                    "converted but produced no text (an empty document?)",
                ));
            }
            out
        }
        Err(reason) => vec![unparsed_receipt(rel, &reason)],
    }
}

fn unparsed_receipt(rel: &str, reason: &str) -> Observation {
    Observation::new("doc-unparsed", format!("doc-unparsed:{rel}"))
        .with_body(reason.to_string())
        .by("scan_office")
}

/// Convert with soffice and return the extracted text, or why it did not work.
///
/// A successful conversion is cached under the system temp dir keyed by the
/// input's SHA-256, so a re-observe of an unchanged workbook does not pay the
/// ~1–2 s soffice startup again. `shortcut:` the key is content-only (clear
/// `<tmp>/physis-office-cache` after a LibreOffice upgrade) and the cache is
/// never garbage-collected.
fn extract(path: &Path, sheet: bool) -> Result<String, String> {
    let abs = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve file: {e}"))?;
    let target = if sheet { "fods" } else { "txt" };
    let cache = office_cache_path(&abs, target);
    if let Some(hit) = cache.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        if !hit.trim().is_empty() {
            return Ok(hit);
        }
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let outdir = std::env::temp_dir().join(format!("physis-office-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&outdir).map_err(|e| format!("cannot create work dir: {e}"))?;
    // Isolated profile so a running LibreOffice instance never blocks this one.
    let profile = format!(
        "-env:UserInstallation=file:///tmp/physis-office-profile-{}",
        std::process::id()
    );

    let run = std::process::Command::new("soffice")
        .arg("--headless")
        .arg("--norestore")
        .arg(profile)
        .arg("--convert-to")
        .arg(target)
        .arg("--outdir")
        .arg(&outdir)
        .arg(&abs)
        .output();

    match run {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_dir_all(&outdir);
            Err("soffice not installed; office document not extracted".to_string())
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&outdir);
            Err(format!("soffice could not run: {e}"))
        }
        Ok(out) => {
            if !out.status.success() {
                let stderr: String = String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .take(1)
                    .collect();
                let _ = std::fs::remove_dir_all(&outdir);
                return Err(format!(
                    "soffice exit {}: {}",
                    out.status.code().unwrap_or(-1),
                    stderr.trim()
                ));
            }
            // Conversion writes at most one file here, so the first entry is
            // the result; a missing entry is the honest failure path.
            // Conversion writes at most one file here, and soffice can exit
            // before its child has finished flushing it: read only once the
            // size stops changing, or every workbook looks like a byte-mangled
            // partial file.
            match read_stable(&outdir, Duration::from_secs(15)) {
                Ok(text) => {
                    let _ = std::fs::remove_dir_all(&outdir);
                    // soffice's txt export starts with a BOM; it is not content.
                    let text = text.trim_start_matches('\u{feff}').to_string();
                    if let Some(store) = cache {
                        if let Some(dir) = store.parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        let _ = std::fs::write(&store, &text);
                    }
                    Ok(text)
                }
                Err(reason) => {
                    let _ = std::fs::remove_dir_all(&outdir);

                    let err: String = String::from_utf8_lossy(&out.stderr)
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" / ");
                    Err(format!(
                        "soffice produced no extractable text ({reason}; stderr: {err})"
                    ))
                }
            }
        }
    }
}

/// Content-addressed conversion cache path for one input file and target.
/// `None` when the file cannot be read (no hash, no cache — conversion still
/// happens and fails honestly on its own terms).
fn office_cache_path(abs: &Path, target: &str) -> Option<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(abs).ok()?;
    let digest = Sha256::digest(&bytes);
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Some(
        std::env::temp_dir()
            .join("physis-office-cache")
            .join(format!("{target}-{hash}.out")),
    )
}

/// Poll `dir` until its single converted file is fully written: non-empty,
/// valid UTF-8, and unchanged in size across two checks. Returns the text, or
/// why it never stabilised.
fn read_stable(dir: &Path, timeout: Duration) -> Result<String, String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut last_size = 0u64;
    let mut last_error = String::from("no file appeared");
    loop {
        let entry = std::fs::read_dir(dir)
            .ok()
            .and_then(|mut d| d.find_map(|e| e.ok()));
        if let Some(entry) = entry {
            let path = entry.path();
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if size > 0 && size == last_size {
                match std::fs::read_to_string(&path) {
                    Ok(text) if !text.trim().is_empty() => return Ok(text),
                    Ok(_) => last_error = "file is empty".to_string(),
                    Err(e) => last_error = format!("{}: {e}", path.display()),
                }
            }
            last_size = size;
        }
        if std::time::Instant::now() >= deadline {
            return Err(last_error);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One worksheet: name + rows of values (sheet row order, columns aligned).
#[derive(Debug, PartialEq)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

/// Spreadsheet fods → one observation per data row, anchored by sheet and real
/// spreadsheet row (`{Sheet}!r{row}`), body as `header=value` pairs so a row
/// keeps its column meaning. Every sheet is covered; empty cells are skipped.
/// `shortcut:` values, not formulas.
fn sheet_docs(rel: &str, xml: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    for sheet in parse_fods(xml) {
        let mut rows = sheet.rows.into_iter();
        let Some(header) = rows.next() else { continue };
        let has_header = header.iter().any(|c| !c.trim().is_empty());
        for (i, row) in rows.enumerate() {
            if !row.iter().any(|c| !c.trim().is_empty()) {
                continue;
            }
            // +2: header is row 1, first data row is row 2.
            let row_no = i + 2;
            let body = render_row(&header, &row, has_header);
            if body.is_empty() {
                continue;
            }
            out.push(
                Observation::new("doc", format!("doc:{rel}::{}!r{row_no}", sheet.name))
                    .with_body(body)
                    .by("scan_office"),
            );
            if out.len() > 5000 {
                break;
            }
        }
    }
    out
}

fn render_row(header: &[String], row: &[String], has_header: bool) -> String {
    let mut parts = Vec::new();
    for (i, value) in row.iter().enumerate() {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let name = header.get(i).map(|h| h.trim()).unwrap_or("");
        if has_header && !name.is_empty() {
            parts.push(format!("{name}: {value}"));
        } else {
            parts.push(value.to_string());
        }
    }
    let body = parts.join("; ");
    body.chars().take(MAX_OFFICE_CHARS).collect()
}

/// Minimal, tolerant scanner for LibreOffice flat-ODS XML.
///
/// It understands only what a converted workbook contains: `table:table`
/// (name), `table:table-row`, `table:table-cell` (value attributes, repeated
/// empty columns), and text runs inside cells. Tags it does not know are
/// skipped; malformed markup degrades to fewer rows, never to fabricated text.
pub fn parse_fods(xml: &str) -> Vec<Sheet> {
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut sheet: Option<Sheet> = None;
    let mut row: Option<Vec<String>> = None;
    let mut cell: Option<CellBuf> = None;
    let bytes = xml.as_bytes();
    let mut i = 0usize;

    fn attr(tag: &str, key: &str) -> Option<String> {
        let pat = format!("{key}=\"");
        let start = tag.find(&pat)? + pat.len();
        let rest = &tag[start..];
        let end = rest.find('"')?;
        Some(decode_entities(&rest[..end]))
    }

    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                let Some(rel) = xml[i..].find('>') else { break };
                let tag = &xml[i + 1..i + rel];
                let closing = tag.starts_with('/');
                let name = tag
                    .trim_start_matches('/')
                    .trim_end_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("");

                match (closing, name) {
                    (false, "table:table") => {
                        let name = attr(tag, "table:name").unwrap_or_else(|| "Sheet".to_string());
                        sheet = Some(Sheet {
                            name,
                            rows: Vec::new(),
                        });
                    }
                    (true, "table:table") => {
                        if let Some(s) = sheet.take() {
                            sheets.push(s);
                        }
                    }
                    (false, "table:table-row") => {
                        row = Some(Vec::new());
                    }
                    (true, "table:table-row") => {
                        if let (Some(r), Some(s)) = (row.take(), sheet.as_mut()) {
                            s.rows.push(r);
                        }
                    }
                    (false, "table:table-cell") => {
                        let repeated = attr(tag, "table:number-columns-repeated")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(200);
                        let value = attr(tag, "office:value")
                            .or_else(|| attr(tag, "office:date-value"))
                            .or_else(|| attr(tag, "office:boolean-value"));
                        let buf = CellBuf {
                            text: String::new(),
                            value,
                            repeated,
                        };
                        if tag.ends_with('/') {
                            // Empty or numeric cell written self-closed.
                            if let Some(r) = row.as_mut() {
                                push_cell(buf, r);
                            }
                        } else {
                            cell = Some(buf);
                        }
                    }
                    (true, "table:table-cell") => {
                        if let (Some(c), Some(r)) = (cell.take(), row.as_mut()) {
                            push_cell(c, r);
                        }
                    }
                    (false, "text:s") => {
                        if let Some(c) = cell.as_mut() {
                            c.text.push(' ');
                        }
                    }
                    (false, "text:tab") => {
                        if let Some(c) = cell.as_mut() {
                            c.text.push('\t');
                        }
                    }
                    (false, "text:line-break") => {
                        if let Some(c) = cell.as_mut() {
                            c.text.push(' ');
                        }
                    }
                    _ => {}
                }
                i += rel + 1;
            }
            _ => {
                // Text run inside the current cell (cell children are <text:p>,
                // <text:span>, …; their text belongs to the cell).
                if let Some(rel) = xml[i..].find('<') {
                    if let Some(c) = cell.as_mut() {
                        c.text.push_str(&decode_entities(&xml[i..i + rel]));
                    }
                    i += rel;
                } else {
                    break;
                }
            }
        }
    }
    sheets
}

fn push_cell(c: CellBuf, row: &mut Vec<String>) {
    let mut text = c.text.trim().to_string();
    if text.is_empty() {
        if let Some(v) = c.value {
            text = v;
        }
    }
    if text.is_empty() {
        // Repeated empty columns keep later cells aligned with the header.
        for _ in 0..c.repeated {
            row.push(String::new());
        }
    } else {
        row.push(text);
    }
}

struct CellBuf {
    text: String,
    value: Option<String>,
    repeated: usize,
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let (rep, used) = if tail.starts_with("&amp;") {
            ("&", 5)
        } else if tail.starts_with("&lt;") {
            ("<", 4)
        } else if tail.starts_with("&gt;") {
            (">", 4)
        } else if tail.starts_with("&quot;") {
            ("\"", 6)
        } else if tail.starts_with("&apos;") {
            ("'", 6)
        } else if tail.starts_with("&#10;") {
            ("\n", 5)
        } else {
            ("&", 1)
        };
        out.push_str(rep);
        rest = &tail[used..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two sheets, a repeated-empty column, numeric and string cells.
    const TWO_SHEETS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="o" xmlns:table="t" xmlns:text="x">
 <office:body><office:spreadsheet>
  <table:table table:name="Parts">
   <table:table-row>
    <table:table-cell office:value-type="string"><text:p>item</text:p></table:table-cell>
    <table:table-cell office:value-type="string"><text:p>qty</text:p></table:table-cell>
    <table:table-cell office:value-type="string"><text:p>price</text:p></table:table-cell>
   </table:table-row>
   <table:table-row>
    <table:table-cell office:value-type="string"><text:p>bolts</text:p></table:table-cell>
    <table:table-cell office:value-type="float" office:value="12"/>
    <table:table-cell office:value-type="float" office:value="0.35"/>
   </table:table-row>
   <table:table-row>
    <table:table-cell table:number-columns-repeated="2"/>
    <table:table-cell office:value-type="string"><text:p>trailing note</text:p></table:table-cell>
   </table:table-row>
  </table:table>
  <table:table table:name="Totals">
   <table:table-row>
    <table:table-cell office:value-type="string"><text:p>total</text:p></table:table-cell>
   </table:table-row>
   <table:table-row>
    <table:table-cell office:value-type="float" office:value="12.35"/>
   </table:table-row>
  </table:table>
 </office:spreadsheet></office:body>
</office:document>"#;

    #[test]
    fn every_sheet_is_parsed_with_its_own_rows() {
        let sheets = parse_fods(TWO_SHEETS);
        let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Parts", "Totals"],
            "all sheets, not just the first"
        );
        assert_eq!(sheets[0].rows.len(), 3);
        assert_eq!(sheets[0].rows[1], vec!["bolts", "12", "0.35"]);
        assert_eq!(sheets[1].rows[1], vec!["12.35"]);
    }

    #[test]
    fn rows_keep_sheet_and_row_anchor_and_header_names() {
        let docs = sheet_docs("data/parts.xlsx", TWO_SHEETS);
        let subjects: Vec<&str> = docs.iter().map(|d| d.subject.as_str()).collect();
        assert_eq!(
            subjects,
            vec![
                "doc:data/parts.xlsx::Parts!r2",
                "doc:data/parts.xlsx::Parts!r3",
                "doc:data/parts.xlsx::Totals!r2"
            ]
        );
        assert_eq!(docs[0].body, "item: bolts; qty: 12; price: 0.35");
        assert_eq!(
            docs[1].body, "price: trailing note",
            "repeated blanks align columns"
        );
        assert_eq!(docs[2].body, "total: 12.35");
    }

    #[test]
    fn numeric_cells_fall_back_to_the_value_attribute() {
        let xml = r#"<table:table table:name="S"><table:table-row>
        <table:table-cell office:value-type="float" office:value="42"/></table:table-row></table:table>"#;
        let sheets = parse_fods(xml);
        assert_eq!(sheets[0].rows[0], vec!["42"]);
    }

    #[test]
    fn entities_and_line_breaks_decode_without_fabrication() {
        let xml = r#"<table:table table:name="S"><table:table-row>
        <table:table-cell><text:p>a &amp; b</text:p></table:table-cell>
        <table:table-cell><text:p>x<text:s/>y</text:p></table:table-cell>
        </table:table-row></table:table>"#;
        let sheets = parse_fods(xml);
        assert_eq!(sheets[0].rows[0], vec!["a & b", "x y"]);
    }

    #[test]
    fn headerless_sheet_keeps_plain_values() {
        let xml = r#"<table:table table:name="S">
        <table:table-row><table:table-cell table:number-columns-repeated="2"/></table:table-row>
        <table:table-row><table:table-cell><text:p>alpha</text:p></table:table-cell>
        <table:table-cell><text:p>beta</text:p></table:table-cell></table:table-row>
        <table:table-row><table:table-cell office:value="7"/></table:table-row>
        </table:table>"#;
        let docs = sheet_docs("s.xlsx", xml);
        let bodies: Vec<&str> = docs.iter().map(|d| d.body.as_str()).collect();
        assert_eq!(
            bodies,
            vec!["alpha; beta", "7"],
            "no header names to invent"
        );
    }

    #[test]
    fn unreadable_office_file_yields_one_receipt_and_no_passages() {
        let out = office_passages("doc/broken.docx", Path::new("/nonexistent/broken.docx"));
        assert_eq!(out.len(), 1, "exactly one receipt: {out:?}");
        assert_eq!(out[0].subject, "doc-unparsed:doc/broken.docx");
        assert!(
            !out.iter().any(|o| o.subject.starts_with("doc:")),
            "no fabricated passage from an unreadable file"
        );
        assert!(!out[0].body.is_empty(), "the receipt must say why");
    }

    #[test]
    fn office_ext_detection_is_not_a_guess() {
        assert!(is_office("a/b.docx"));
        assert!(is_office("a/b.DOC"));
        assert!(!is_office("a/b.docx.txt"));
        assert!(!is_office("docx"));
        assert!(is_sheet("a/z.ods"));
        assert!(!is_office_doc("a/z.xls"));
        assert!(!is_office("a/z.pdf"));
    }
}
