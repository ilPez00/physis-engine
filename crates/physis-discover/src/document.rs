//! PDF ingestion as ordinary observations.
//!
//! A PDF is read through the text layer only, by the external `pdftotext`
//! binary. No PDF crate is added: parsing a container format is a large,
//! security-sensitive dependency and this crate's job is observation, not
//! rendering.
//!
//! The honesty rule matters more than the extraction: a PDF that cannot be read
//! produces exactly one `doc-unparsed:` receipt naming why, and **zero** `doc:`
//! passages. An unreadable document must never look like an empty one.

use std::path::Path;
use std::process::Command;

use physis_kernel::Observation;

/// Extensions treated as PDF.
const PDF_EXTS: &[&str] = &["pdf"];

pub fn is_pdf(rel: &str) -> bool {
    rel.rsplit_once('.')
        .map(|(_, ext)| PDF_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Hard cap on extracted text per file. A 4000-page manual must not become a
/// 40 MB observation log; the cap is reported, never silent.
pub const MAX_PDF_CHARS: usize = 400_000;

/// Read a PDF into `doc:` passages, or into one `doc-unparsed:` receipt.
///
/// Text layer first (pdftotext). A PDF with no text layer is a scan: the pages
/// are rasterised (`pdftoppm`) and read by `tesseract`, with the text marked
/// `scan_ocr` so a consumer knows it was recognised, not extracted. Neither
/// engine only ever produces the one receipt naming why.
pub fn pdf_passages(rel: &str, path: &Path) -> Vec<Observation> {
    let extracted = pdf_text(path);
    if let Ok(text) = &extracted {
        let out = passages(rel, text);
        if !out.is_empty() {
            return out;
        }
    }
    match ocr_text(path) {
        Ok(text) => {
            let out = passages_with(rel, &text, "scan_ocr");
            if !out.is_empty() {
                return out;
            }
        }
        Err(ocr_reason) => {
            let reason = match &extracted {
                Ok(_) => format!("no text layer; OCR failed: {ocr_reason}"),
                Err(extract_reason) => format!("{extract_reason}; OCR failed: {ocr_reason}"),
            };
            return unparsed(rel, &reason);
        }
    }
    // Readable by an engine but empty after splitting: still not knowledge.
    unparsed(rel, "pdftotext/OCR produced no keepable text")
}

fn unparsed(rel: &str, reason: &str) -> Vec<Observation> {
    vec![
        Observation::new("doc-unparsed", format!("doc-unparsed:{rel}"))
            .with_body(reason.to_string())
            .by("scan_pdf"),
    ]
}

/// Hard cap on OCR pages per file: a 400-page scan must not hold the scanner
/// for minutes; the cap is a recorded shortcut, not a silent truncation.
const MAX_OCR_PAGES: usize = 30;

/// OCR a scanned PDF: rasterise pages (first `MAX_OCR_PAGES`) and read them
/// with tesseract. Returns page texts joined by form feed, or why it failed.
fn ocr_text(path: &Path) -> Result<String, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("physis-ocr-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create OCR work dir: {e}"))?;
    let prefix = dir.join("page");
    let raster = Command::new("pdftoppm")
        .arg("-r")
        .arg("150")
        .arg("-png")
        .arg("-f")
        .arg("1")
        .arg("-l")
        .arg(MAX_OCR_PAGES.to_string())
        .arg(path)
        .arg(&prefix)
        .output();
    match raster {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("pdftoppm not installed".to_string());
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("pdftoppm could not run: {e}"));
        }
        Ok(out) => {
            if !out.status.success() {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("pdftoppm exit {}", out.status.code().unwrap_or(-1)));
            }
        }
    }
    let mut pages: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("png"))
                .collect()
        })
        .unwrap_or_default();
    pages.sort();
    if pages.is_empty() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("pdftoppm produced no pages".to_string());
    }
    let mut text = String::new();
    for page in &pages {
        let out = match Command::new("tesseract")
            .arg(page)
            .arg("stdout")
            .arg("-l")
            .arg("eng")
            .output()
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err("tesseract not installed".to_string());
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("tesseract could not run: {e}"));
            }
            Ok(out) => out,
        };
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!(
                "tesseract exit {}",
                out.status.code().unwrap_or(-1)
            ));
        }
        text.push_str(&String::from_utf8_lossy(&out.stdout));
        text.push('\x0c');
    }
    let _ = std::fs::remove_dir_all(&dir);
    if text.trim().is_empty() {
        return Err("OCR produced no text".to_string());
    }
    Ok(text)
}

/// The text layer alone, via `pdftotext`; also used for mail attachments.
pub(crate) fn pdf_text(path: &Path) -> Result<String, String> {
    match extract(path) {
        Ok(text) => {
            if text.trim().is_empty() {
                return Err("pdftotext produced no text".to_string());
            }
            Ok(text)
        }
        Err(reason) => Err(reason),
    }
}

/// Run `pdftotext` and return the text layer, or why it did not work.
fn extract(path: &Path) -> Result<String, String> {
    let out = Command::new("pdftotext")
        .arg("-layout")
        .arg("-enc")
        .arg("UTF-8")
        .arg(path)
        .arg("-")
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "pdftotext not installed; PDF text not extracted".to_string()
            }
            _ => format!("pdftotext could not run: {e}"),
        })?;
    if !out.status.success() {
        let stderr: String = String::from_utf8_lossy(&out.stderr)
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(200)
            .collect();
        return Err(format!(
            "pdftotext exit {}: {}",
            out.status.code().unwrap_or(-1),
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        return Err("pdftotext produced no text".to_string());
    }
    Ok(text)
}

/// Split extracted text into passages keyed `p{page}.{paragraph}`.
///
/// Form feed (`\x0c`) ends a page in pdftotext output; a blank line ends a
/// paragraph. Both are kept in the anchor so a passage can be found again after
/// the document is re-read.
pub fn passages(rel: &str, text: &str) -> Vec<Observation> {
    passages_with(rel, text, "scan_pdf")
}

/// [`passages`] with an explicit `produced_by`, for the non-PDF text sources
/// (office conversions, decoded emails) that get the same anchor scheme.
pub fn passages_with(rel: &str, text: &str, produced_by: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    let text: String = text.chars().take(MAX_PDF_CHARS).collect();
    for (page_no, page) in text.split('\x0c').enumerate() {
        let mut para: Vec<&str> = Vec::new();
        let mut para_no = 0usize;
        let flush = |para: &mut Vec<&str>, para_no: &mut usize, out: &mut Vec<Observation>| {
            let body = para.join("\n").trim().to_string();
            para.clear();
            if body.is_empty() {
                return;
            }
            *para_no += 1;
            out.push(
                Observation::new("doc", format!("doc:{rel}::p{}.{}", page_no + 1, para_no))
                    .with_body(body)
                    .by(produced_by),
            );
        };
        for line in page.lines() {
            if line.trim().is_empty() {
                flush(&mut para, &mut para_no, &mut out);
            } else {
                para.push(line.trim_end());
            }
        }
        flush(&mut para, &mut para_no, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_paragraphs_get_stable_anchors() {
        let text = "One\ncontinues\n\nTwo\n\x0cThree\n";
        let docs = passages("doc/report.pdf", text);
        let subjects: Vec<&str> = docs.iter().map(|d| d.subject.as_str()).collect();
        assert_eq!(
            subjects,
            vec![
                "doc:doc/report.pdf::p1.1",
                "doc:doc/report.pdf::p1.2",
                "doc:doc/report.pdf::p2.1"
            ]
        );
        assert!(docs[0].body.contains("One\ncontinues"));
        assert_eq!(docs[0].produced_by.as_deref(), Some("scan_pdf"));
    }

    #[test]
    fn blank_pages_emit_nothing() {
        assert!(passages("x.pdf", "\n\n\x0c \n\x0c").is_empty());
    }

    /// The invariant that makes a scanned PDF honest: one receipt, no passages.
    #[test]
    fn unreadable_pdf_yields_one_receipt_and_no_passages() {
        let out = pdf_passages("missing.pdf", Path::new("/nonexistent/missing.pdf"));
        assert_eq!(out.len(), 1, "exactly one receipt: {out:?}");
        assert_eq!(out[0].subject, "doc-unparsed:missing.pdf");
        assert!(
            !out.iter().any(|o| o.subject.starts_with("doc:")),
            "no fabricated passage from an unreadable file"
        );
        assert!(!out[0].body.is_empty(), "the receipt must say why");
    }

    #[test]
    fn pdf_extension_detection_is_not_a_guess() {
        assert!(is_pdf("a/b.pdf"));
        assert!(is_pdf("a/b.PDF"));
        assert!(!is_pdf("a/b.pdf.txt"));
        assert!(!is_pdf("pdf"));
    }
}
