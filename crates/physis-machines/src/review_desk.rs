//! The document exception queue: turn a batch of ingested documents into the
//! rows a human has to look at, and nothing else.
//!
//! This is decision support, not a workflow. It never approves, files or
//! mutates anything: it reads already-extracted fields and returns a sorted
//! list of exceptions plus a markdown report. IO belongs to the caller that
//! ingested the documents; here the input is plain data.
//!
//! The rules are deliberately dull, because a dull rule is one a clerk can
//! predict:
//!
//! | reason | when |
//! |---|---|
//! | `low_confidence` | the classifier produced no tags at all |
//! | `missing_vendor` | the document reads as an invoice but has no vendor |
//! | `missing_date` | ... but has no date |
//! | `missing_number` | ... is a numbered instrument but has no number |
//! | `duplicate` | another document in the batch has the same body |
//!
//! An empty batch is a clean report, not an error.

use std::collections::BTreeMap;

/// What the ingestion layer already extracted from one document.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Document {
    pub id: String,
    pub path: String,
    /// The extractor's kind label (`Invoice`, `DeliveryNote`, …).
    pub kind: String,
    /// Extracted text. Folded before fingerprinting, so reformatting matches.
    pub body: String,
    pub vendor: Option<String>,
    pub date: Option<String>,
    pub number: Option<String>,
    /// Tags the classifier assigned; empty means it found nothing to say.
    pub ontology_tags: Vec<String>,
}

/// One row: why this document needs a human.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Exception {
    pub doc_id: String,
    pub path: String,
    pub kind: String,
    /// Machine-readable: one of the five reasons in the module table.
    pub reason: String,
    pub detail: String,
}

/// One pass over a batch.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub documents: usize,
    /// Sorted by reason, then path — the same batch must read the same way.
    pub exceptions: Vec<Exception>,
    /// Fingerprint groups with more than one document.
    pub duplicate_groups: Vec<Vec<String>>,
}

/// Deterministic body fingerprint (FNV-1a over whitespace-folded lowercase
/// text). Deterministic across runs and toolchains because these ids outlive
/// the process that made them.
pub fn fingerprint(body: &str) -> String {
    let folded = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in folded.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{hash:016x}")
}

fn groups(docs: &[Document]) -> Vec<Vec<String>> {
    let mut by_fp: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for d in docs {
        by_fp
            .entry(fingerprint(&d.body))
            .or_default()
            .push(d.id.clone());
    }
    by_fp.into_values().filter(|ids| ids.len() > 1).collect()
}

/// Read the batch and report. Read-only on the input.
pub fn review(docs: &[Document]) -> Report {
    let duplicate_groups = groups(docs);
    let duplicated: std::collections::BTreeSet<&str> = duplicate_groups
        .iter()
        .flat_map(|g| g.iter().map(String::as_str))
        .collect();

    let mut exceptions = Vec::new();
    for d in docs {
        let push = |reason: &str, detail: &str, out: &mut Vec<Exception>| {
            out.push(Exception {
                doc_id: d.id.clone(),
                path: d.path.clone(),
                kind: d.kind.clone(),
                reason: reason.into(),
                detail: detail.into(),
            })
        };

        if d.ontology_tags.is_empty() {
            push(
                "low_confidence",
                "classifier produced no ontology tags",
                &mut exceptions,
            );
        }
        // Invoice-like: declared as an invoice, or carrying invoice-only fields.
        let invoice_like =
            d.kind.eq_ignore_ascii_case("invoice") || d.number.is_some() || d.vendor.is_some();
        if invoice_like {
            if d.vendor.is_none() {
                push(
                    "missing_vendor",
                    "invoice-like document without vendor",
                    &mut exceptions,
                );
            }
            if d.date.is_none() {
                push(
                    "missing_date",
                    "invoice-like document without date",
                    &mut exceptions,
                );
            }
        }
        if d.kind.eq_ignore_ascii_case("invoice") && d.number.is_none() {
            push(
                "missing_number",
                "invoice without a document number",
                &mut exceptions,
            );
        }
        if duplicated.contains(d.id.as_str()) {
            push(
                "duplicate",
                "same content as another document",
                &mut exceptions,
            );
        }
    }
    exceptions.sort_by(|a, b| a.reason.cmp(&b.reason).then(a.path.cmp(&b.path)));

    Report {
        documents: docs.len(),
        exceptions,
        duplicate_groups,
    }
}

/// Markdown for humans and for seeding a weekly pack.
pub fn render_markdown(report: &Report) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("# Admin Review Desk\n\n");
    out.push_str(&format!("Documents reviewed: {}\n", report.documents));
    out.push_str(&format!(
        "Exceptions: {} · Duplicate groups: {}\n\n",
        report.exceptions.len(),
        report.duplicate_groups.len()
    ));
    if report.exceptions.is_empty() {
        out.push_str("No exceptions. Nothing needs a human.\n");
        return out;
    }
    out.push_str("| Reason | Kind | Document |\n|---|---|---|\n");
    for e in &report.exceptions {
        out.push_str(&format!("| {} | {} | `{}` |\n", e.reason, e.kind, e.path));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, kind: &str, body: &str) -> Document {
        Document {
            id: id.into(),
            path: format!("/in/{id}"),
            kind: kind.into(),
            body: body.into(),
            vendor: None,
            date: None,
            number: None,
            ontology_tags: vec!["invoice".into()],
        }
    }

    #[test]
    fn an_empty_batch_is_a_clean_report() {
        let r = review(&[]);
        assert_eq!(r.documents, 0);
        assert!(r.exceptions.is_empty());
        assert!(render_markdown(&r).contains("No exceptions"));
    }

    #[test]
    fn a_complete_invoice_raises_nothing() {
        let mut d = doc("a", "Invoice", "Invoice 5555 from ACME dated 2026-01-31");
        d.vendor = Some("ACME".into());
        d.date = Some("2026-01-31".into());
        d.number = Some("5555".into());
        let r = review(&[d]);
        assert!(r.exceptions.is_empty(), "{r:?}");
    }

    #[test]
    fn invoice_fields_that_went_missing_are_named_one_by_one() {
        let r = review(&[doc("a", "Invoice", "unreadable scan")]);
        let reasons: Vec<&str> = r.exceptions.iter().map(|e| e.reason.as_str()).collect();
        assert_eq!(
            reasons,
            vec!["missing_date", "missing_number", "missing_vendor"]
        );
    }

    #[test]
    fn untagged_documents_and_duplicates_land_in_the_queue() {
        let mut a = doc("a", "DeliveryNote", "goods intact");
        a.ontology_tags.clear();
        let b = doc("b", "DeliveryNote", "goods   INTACT ");
        let r = review(&[a, b]);
        assert_eq!(
            r.duplicate_groups,
            vec![vec!["a".to_string(), "b".to_string()]]
        );
        let reasons: Vec<&str> = r.exceptions.iter().map(|e| e.reason.as_str()).collect();
        assert_eq!(reasons, vec!["duplicate", "duplicate", "low_confidence"]);
    }

    #[test]
    fn the_same_batch_reads_the_same_way_twice() {
        let docs = vec![doc("b", "Invoice", "one"), doc("a", "Invoice", "two")];
        assert_eq!(review(&docs), review(&docs));
    }

    #[test]
    fn fingerprint_ignores_reformatting_but_not_words() {
        assert_eq!(fingerprint("a  b\nc"), fingerprint("A B C"));
        assert_ne!(fingerprint("a b c"), fingerprint("a b d"));
    }
}
