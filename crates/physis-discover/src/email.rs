//! Email (.eml) ingestion as ordinary observations.
//!
//! RFC 5322 messages are decoded from bytes to text in-crate: header block,
//! RFC 2047 encoded words, quoted-printable and base64 transfer encodings, and
//! a bounded multipart walk that keeps `text/plain` parts and records
//! attachment filenames. No MIME crate is added — same reason `document.rs`
//! adds no PDF parser: this crate's job is observation, not full message
//! handling.
//!
//! Honesty rule (same as PDFs): a message that yields no readable text and no
//! named attachments produces exactly one `doc-unparsed:` receipt naming why,
//! and **zero** `doc:` passages.

use std::path::Path;

use physis_kernel::Observation;

use crate::document::passages_with;

/// Extensions treated as email.
const EMAIL_EXTS: &[&str] = &["eml"];

pub fn is_email(rel: &str) -> bool {
    rel.rsplit_once('.')
        .map(|(_, ext)| EMAIL_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Hard cap per message, shared with the document cap: one huge mail must not
/// flood the observation log.
const MAX_EMAIL_CHARS: usize = crate::document::MAX_PDF_CHARS;

/// Read an email into `doc:` passages, or into one `doc-unparsed:` receipt.
pub fn email_passages(rel: &str, path: &Path) -> Vec<Observation> {
    let raw = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => return unparsed(rel, &format!("cannot read file: {e}")),
    };
    let (headers, body) = split_headers_body(&raw);
    let headers = fold_headers(headers);

    // Headers keep the graph addressable: sender, subject, date.
    let kept: Vec<String> = headers
        .iter()
        .filter(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "subject" | "from" | "to" | "date"
            )
        })
        .map(|(k, v)| {
            let v = if k.eq_ignore_ascii_case("subject") {
                decode_header_words(v)
            } else {
                v.clone()
            };
            format!("{k}: {v}")
        })
        .collect();

    let mut texts: Vec<String> = Vec::new();
    let mut attachments: Vec<Attachment> = Vec::new();
    walk_part(&headers, body, 0, &mut texts, &mut attachments);

    // Nothing readable, nothing nameable: the message stays visible through
    // one receipt — headers alone are not body evidence and must not mask it.
    if texts.is_empty() && attachments.is_empty() {
        return unparsed(rel, "no readable text part and no named attachments");
    }

    let mut out: Vec<Observation> = Vec::new();
    if !kept.is_empty() {
        out.push(
            Observation::new("doc", format!("doc:{rel}::headers"))
                .with_body(kept.join("\n"))
                .by("scan_email"),
        );
    }
    let joined = texts.join("\n\n");
    out.extend(passages_with(rel, &joined, "scan_email"));
    for (i, attachment) in attachments.iter().enumerate() {
        let anchor = format!("{rel}::attach{}", i + 1);
        out.push(
            Observation::new("doc", format!("doc:{anchor}"))
                .with_body(format!("attachment: {}", attachment.name))
                .by("scan_email"),
        );
        out.extend(attachment_docs(&anchor, attachment));
    }
    if out.is_empty() {
        return unparsed(rel, "no readable text part and no named attachments");
    }
    out
}

/// A named attachment: the filename is evidence, the decoded bytes (when
/// small enough) can become evidence too.
struct Attachment {
    name: String,
    bytes: Option<Vec<u8>>,
}

/// Attachments larger than this are recorded by name only: a mail must never
/// pull a 50 MB binary through the extractor just to prove it exists.
const MAX_ATTACHMENT_BYTES: usize = 2 * 1024 * 1024;

/// Text and PDF attachment content becomes ordinary `doc:` passages under
/// `{rel}::attach{n}`. Office/binary attachments stay name-only (`shortcut:` no
/// converter recursion for mail attachments). Any extraction failure leaves
/// exactly the name observation behind — never a fabricated body.
fn attachment_docs(anchor: &str, attachment: &Attachment) -> Vec<Observation> {
    let Some(bytes) = attachment.bytes.as_ref() else {
        return Vec::new();
    };
    let ext = attachment
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "md" | "csv" | "log" | "rst" => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            passages_with(anchor, &text, "scan_email")
        }
        "pdf" => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let tmp = std::env::temp_dir().join(format!(
                "physis-eml-attach-{}-{stamp}.pdf",
                std::process::id()
            ));
            if std::fs::write(&tmp, bytes).is_err() {
                return Vec::new();
            }
            let out = crate::document::pdf_text(&tmp)
                .map(|text| passages_with(anchor, &text, "scan_email"))
                .unwrap_or_default();
            let _ = std::fs::remove_file(&tmp);
            out
        }
        _ => Vec::new(),
    }
}

fn unparsed(rel: &str, reason: &str) -> Vec<Observation> {
    vec![
        Observation::new("doc-unparsed", format!("doc-unparsed:{rel}"))
            .with_body(reason.to_string())
            .by("scan_email"),
    ]
}

/// Split a raw message at the first blank line, in byte order — a CRLF blank
/// inside the body must not be mistaken for the header/body boundary, so the
/// scan is a single forward pass, not a search for any separator.
fn split_headers_body(raw: &str) -> (&str, &str) {
    let bytes = raw.as_bytes();
    let mut line_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let blank = raw[line_start..i].trim_end_matches('\r').trim().is_empty();
            if blank && line_start > 0 {
                return (&raw[..line_start], &raw[i + 1..]);
            }
            line_start = i + 1;
        }
        i += 1;
    }
    (raw, "")
}

/// Fold folded header lines (leading space/tab continuations) into
/// `Vec<(key, value)>`, preserving order and case.
fn fold_headers(block: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in block.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, v)) = out.last_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

/// Trim quoted mail history from a decoded text part.
///
/// Threads repeat their history in every message: indexing that verbatim makes
/// one fact appear N times under N anchors. Conservative by construction — only
/// `>`-prefixed lines and the standard reply headers are cut, and only when new
/// content exists above them. A message that is *entirely* quoted keeps its text
/// (a forward with no new words is evidence too).
fn strip_quoted(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut cut = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let reply_header = t.starts_with("On ") && t.ends_with("wrote:")
            || t.ends_with("wrote: ")
            || t == "-----Original Message-----"
            || t == "----- Forwarded message -----"
            || t.starts_with("----- Forwarded message")
            || t.chars().all(|c| c == '_') && t.len() > 10;
        if reply_header && i > 0 && lines[..i].iter().any(|l| !l.trim().is_empty()) {
            cut = i;
            break;
        }
    }
    let kept: Vec<&str> = lines[..cut]
        .iter()
        .copied()
        .filter(|l| !l.trim_start().starts_with('>'))
        .collect();
    let body = kept.join("\n").trim().to_string();
    if body.is_empty() {
        // All quoted: keep the original, the history is the content.
        return text.trim().to_string();
    }
    body
}

/// One part: walk with the part's own headers. Multipart bodies recurse per
/// contained part (depth 3), text/plain parts decode, everything else that
/// carries a filename is recorded as an attachment name, everything else is
/// skipped (HTML, images, binaries without names).
fn walk_part(
    headers: &[(String, String)],
    body: &str,
    depth: usize,
    texts: &mut Vec<String>,
    attachments: &mut Vec<Attachment>,
) {
    if depth > 3 {
        attachments.push(Attachment {
            name: "(nested parts truncated at depth 3)".to_string(),
            bytes: None,
        });
        return;
    }
    let header = |name: &str| -> String {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (kind, boundary, ctype_name) = parse_params(&header("content-type"));
    let disp_name = parse_params(&header("content-disposition")).2;
    let cte = header("content-transfer-encoding");

    if let Some(b) = boundary {
        if kind.starts_with("multipart/") {
            for piece in boundary_pieces(body, &b) {
                let (ph, pb) = split_headers_body(&piece);
                let sub = fold_headers(ph);
                walk_part(&sub, pb, depth + 1, texts, attachments);
            }
            return;
        }
    }
    // A named part is an attachment even when its subtype is text/plain: a
    // .txt attachment must not merge into the mail body.
    if let Some(name) = ctype_name.or(disp_name) {
        // Keep decoded bytes when they are small enough to be useful content;
        // the filename alone still lands as its own observation.
        let bytes = decode_part(body, cte);
        let bytes = (bytes.len() <= MAX_ATTACHMENT_BYTES).then_some(bytes);
        attachments.push(Attachment { name, bytes });
        return;
    }
    if kind.is_empty() || kind.starts_with("text/plain") {
        let text = decode_bytes(decode_part(body, cte), &kind);
        let text = strip_quoted(&text);
        if !text.trim().is_empty() {
            texts.push(text);
        }
        return;
    }
    if kind.starts_with("message/") {
        let (ph, pb) = split_headers_body(body);
        let sub = fold_headers(ph);
        walk_part(&sub, pb, depth + 1, texts, attachments);
    }
}

/// `type/subtype; boundary=b; name=n` → (lowercase kind, boundary, name).
fn parse_params(value: &str) -> (String, Option<String>, Option<String>) {
    let mut parts = value.split(';');
    let kind = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut boundary = None;
    let mut name = None;
    for param in parts {
        let Some((k, v)) = param.split_once('=') else {
            continue;
        };
        let v = v.trim().trim_matches('"').to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "boundary" => boundary = Some(v),
            "name" | "filename*" | "filename" => name = Some(v),
            _ => {}
        }
    }
    (kind, boundary, name)
}

/// Split a multipart body at `--boundary` lines into owned piece strings.
/// Preamble and epilogue are dropped.
fn boundary_pieces(body: &str, boundary: &str) -> Vec<String> {
    let marker = format!("--{boundary}");
    let lines: Vec<&str> = body.lines().collect();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_end_matches('\r');
        let is_close = trimmed == format!("{marker}--");
        if trimmed == marker || is_close {
            if let Some(s) = start.take() {
                out.push(lines[s..idx].join("\n"));
            }
            if !is_close {
                start = Some(idx + 1);
            }
        }
    }
    if let Some(s) = start.take() {
        out.push(lines[s..].join("\n"));
    }
    out
}

/// Decode a body by transfer encoding; unknown encodings pass through raw and
/// show up as (possibly odd) text — still one receipt if nothing readable.
fn decode_part(body: &str, cte: String) -> Vec<u8> {
    match cte.trim().to_ascii_lowercase().as_str() {
        "base64" => base64_decode(body),
        "quoted-printable" => decode_qp(body),
        _ => body.as_bytes().to_vec(),
    }
}

/// Quoted-printable → bytes: `=XX` hex pairs, soft line breaks dropped.
fn decode_qp(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let b = input.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'=' if i + 1 < b.len()
                && b[i + 1] == b'\r'
                && i + 2 < b.len()
                && b[i + 2] == b'\n' =>
            {
                i += 3;
            }
            b'=' if i + 1 < b.len() && b[i + 1] == b'\n' => {
                i += 2;
            }
            b'=' if i + 2 < b.len() => {
                if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                    out.push(h * 16 + l);
                    i += 3;
                } else {
                    out.push(b'=');
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// RFC 4648 standard-alphabet decode. Stops at the first invalid character and
/// returns the prefix, so a slightly-mangled base64 part still yields its head.
fn base64_decode(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in input.bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        match B64_TABLE.iter().position(|&t| t == c) {
            Some(v) => {
                buf = (buf << 6) | v as u32;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((buf >> bits) as u8);
                }
            }
            None => break,
        }
    }
    out
}

/// Bytes → text. Body charsets are handled lossily (UTF-8 wins, everything
/// else degrades visibly rather than lying about its characters).
fn decode_bytes(bytes: Vec<u8>, _kind: &str) -> String {
    String::from_utf8_lossy(&bytes)
        .chars()
        .take(MAX_EMAIL_CHARS)
        .collect()
}

/// One RFC 2047 encoded word `=?charset?B|Q?<payload>?=` → text, or None.
fn header_word(raw: &str) -> Option<String> {
    let s = raw.trim();
    if !(s.len() > 4 && s.starts_with("=?") && s.ends_with("?=")) {
        return None;
    }
    let inner = &s[2..s.len() - 2];
    let mut it = inner.splitn(3, '?');
    let charset = it.next()?.to_ascii_lowercase();
    let enc = it.next()?.to_ascii_uppercase();
    let payload = it.next()?;
    let bytes = match enc.as_str() {
        "B" => base64_decode(payload),
        "Q" => decode_qp(&payload.replace('_', " ")),
        _ => return None,
    };
    // Unknown charsets decode to visible garbage, which is worse than leaving
    // the token readable as-is: refuse and let the raw token pass through.
    let text = match charset.as_str() {
        "utf-8" | "utf8" | "us-ascii" | "ascii" => String::from_utf8_lossy(&bytes).into_owned(),
        "iso-8859-1" | "iso8859-1" | "latin-1" | "latin1" => {
            bytes.iter().map(|&b| b as char).collect()
        }
        _ => return None,
    };
    if text.is_empty() {
        return None;
    }
    Some(text)
}

/// Decode one RFC 2047 encoded word at `i`: `=?charset?B|Q?<payload>?=` →
/// (text, end index), or None. Keeps the raw token when the charset is
/// unknown or the payload is empty — visible but honest, never deleted.
fn decode_word_at(value: &str, i: usize) -> Option<(String, usize)> {
    if !value[i..].starts_with("=?") {
        return None;
    }
    let end = value[i + 2..].find("?=").map(|e| i + 2 + e + 2)?;
    let text = header_word(&value[i..end])?;
    Some((text, end))
}

/// Decode every RFC 2047 encoded word in a header value; runs of whitespace
/// strictly between two encoded words are dropped (RFC 2047 §6.2).
pub fn decode_header_words(value: &str) -> String {
    let bytes = value.as_bytes();
    let len = bytes.len();
    let mut out = String::new();
    let mut i = 0;
    while i < len {
        if let Some((text, end)) = decode_word_at(value, i) {
            out.push_str(&text);
            i = end;
            continue;
        }
        let ch = value[i..].chars().next().unwrap();
        if ch == ' ' || ch == '\t' {
            // Peek past the whitespace run: whitespace between two encoded
            // words is ignored, all other whitespace is kept as-is.
            let mut j = i + 1;
            while j < len && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if decode_word_at(value, j).is_some() {
                i = j;
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_message_splits_and_folds() {
        let raw = "Received: one\n two\nSubject: Hi\nFrom: a@b.c\n\nhello\nworld\n";
        let (h, b) = split_headers_body(raw);
        assert_eq!(b.trim(), "hello\nworld");
        let headers = fold_headers(h);
        assert_eq!(headers[0].1, "one two");
        assert_eq!(headers[1].0, "Subject");
    }

    #[test]
    fn headerless_message_keeps_all_as_header_block() {
        let (h, b) = split_headers_body("no colon anywhere");
        assert_eq!(b, "");
        assert!(fold_headers(h).is_empty());
    }

    #[test]
    fn rfc2047_decodes_b_and_q() {
        // "café" in ISO-8859-1 base64.
        assert_eq!(decode_header_words("=?iso-8859-1?B?Y2Fm6Q==?="), "café");
        // UTF-8 QP: é = C3 A9.
        assert_eq!(decode_header_words("=?utf-8?Q?a_=C3=A9_b?="), "a é b");
        // Undecodable token passes through untouched.
        assert_eq!(
            decode_header_words("=?x-unknown?B?zz=?="),
            "=?x-unknown?B?zz=?="
        );
    }

    #[test]
    fn base64_and_qp_bytes() {
        assert_eq!(base64_decode("aGVs\nbG8="), b"hello".to_vec());
        assert_eq!(decode_qp("a=\r\nb=C3=A9"), "abé".as_bytes().to_vec());
    }

    #[test]
    fn multipart_records_attachment_name_and_plain_text() {
        let raw = "Subject: s\nContent-Type: multipart/mixed; boundary=BOUND\n\n--BOUND\r\nContent-Type: text/plain\r\n\r\ncover letter\r\n--BOUND\r\nContent-Type: application/pdf; name=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--BOUND--\r\n";
        let (h, b) = split_headers_body(raw);
        let headers = fold_headers(h);
        let mut texts = Vec::new();
        let mut atts = Vec::new();
        walk_part(&headers, b, 0, &mut texts, &mut atts);
        assert_eq!(texts.join(" ").trim(), "cover letter");
        assert!(atts.iter().any(|a| a.name == "report.pdf"));
    }

    #[test]
    fn alternative_picks_plain_not_html() {
        let raw = "Content-Type: multipart/alternative; boundary=b\n\n--b\r\nContent-Type: text/html\r\n\r\n<p>rich</p>\r\n--b\r\nContent-Type: text/plain\r\n\r\nplain here\r\n--b--\r\n";
        let (h, b) = split_headers_body(raw);
        let headers = fold_headers(h);
        let mut texts = Vec::new();
        let mut atts = Vec::new();
        walk_part(&headers, b, 0, &mut texts, &mut atts);
        assert_eq!(texts.join("").trim(), "plain here");
        assert!(atts.is_empty());
    }

    #[test]
    fn html_only_yields_one_unparsed_receipt() {
        let path = std::env::temp_dir().join(format!("physis-eml-{}.htmlmail", std::process::id()));
        std::fs::write(
            &path,
            "Subject: rich\nContent-Type: text/html\n\n<html><body>x</body></html>\n",
        )
        .unwrap();
        let obs = email_passages("mail/only-html.eml", &path);
        std::fs::remove_file(&path).ok();
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].subject, "doc-unparsed:mail/only-html.eml");
        assert_eq!(obs[0].produced_by.as_deref(), Some("scan_email"));
    }

    #[test]
    fn full_message_gets_headers_paragraph_and_attachment_anchors() {
        let raw = "Subject: weekly\r\nFrom: r@p.it\r\n\r\nhello\r\nworld\r\n--B\r\n";
        let path = std::env::temp_dir().join(format!("physis-eml-{}.eml", std::process::id()));
        std::fs::write(&path, raw).unwrap();
        let obs = email_passages("inbox/weekly.eml", &path);
        std::fs::remove_file(&path).ok();
        let subjects: Vec<&str> = obs.iter().map(|o| o.subject.as_str()).collect();
        assert!(subjects.contains(&"doc:inbox/weekly.eml::headers"));
        assert!(subjects.contains(&"doc:inbox/weekly.eml::p1.1"));
        let headers = obs
            .iter()
            .find(|o| o.subject.ends_with("::headers"))
            .unwrap();
        assert!(headers.body.starts_with("Subject: weekly\nFrom:"));
    }

    #[test]
    fn quoted_history_is_cut_from_replies() {
        let reply = "Thanks, confirmed.\n\nOn Mon, 2 Nov 2026 at 10:00, Ann <a@b.it> wrote:\n> old question\n> more old\n";
        assert_eq!(strip_quoted(reply), "Thanks, confirmed.");
        let outlook = "See attached.\n\n-----Original Message-----\nFrom: x\nold body\n";
        assert_eq!(strip_quoted(outlook), "See attached.");
        let underscore = "ok\n________________________________\nold\n";
        assert_eq!(strip_quoted(underscore), "ok");
    }

    #[test]
    fn entire_quoted_message_keeps_its_history() {
        let only_history = "> old words\n> more old\n";
        assert_eq!(strip_quoted(only_history), only_history.trim());
        let forward_no_words = "-----Original Message-----\nFrom: x\nold body\n";
        assert_eq!(strip_quoted(forward_no_words), forward_no_words.trim());
    }

    #[test]
    fn inline_quotes_and_arrow_text_are_not_mangled() {
        assert_eq!(strip_quoted("a -> b and >= c"), "a -> b and >= c");
        let mixed = "new line\nstill new\n> old\n";
        assert_eq!(strip_quoted(mixed), "new line\nstill new");
    }

    #[test]
    fn text_attachment_content_becomes_passages_under_its_anchor() {
        let raw = "Subject: pack\nContent-Type: multipart/mixed; boundary=B\n\n--B\r\nContent-Type: text/plain\r\n\nbody\r\n--B\r\nContent-Type: text/plain; name=\"notes.txt\"\r\nContent-Disposition: attachment; filename=\"notes.txt\"\r\n\r\nattached words here\r\n--B--\r\n";
        let path = std::env::temp_dir().join(format!("physis-eml-att-{}.eml", std::process::id()));
        std::fs::write(&path, raw).unwrap();
        let obs = email_passages("mail/pack.eml", &path);
        std::fs::remove_file(&path).ok();
        let subs: Vec<&str> = obs.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subs.contains(&"doc:mail/pack.eml::attach1"),
            "name anchor: {subs:?}"
        );
        assert!(
            subs.iter()
                .any(|s| s.starts_with("doc:mail/pack.eml::attach1::p1.")),
            "attachment content anchor: {subs:?}"
        );
        let content = obs
            .iter()
            .find(|o| o.subject.contains("attach1::p1."))
            .unwrap();
        assert!(content.body.contains("attached words here"));
    }

    #[test]
    fn unreadable_pdf_attachment_stays_name_only() {
        let raw = "Subject: x\nContent-Type: multipart/mixed; boundary=B\n\n--B\r\nContent-Type: text/plain\r\n\nhi\r\n--B\r\nContent-Type: application/pdf; name=\"broken.pdf\"\r\nContent-Disposition: attachment; filename=\"broken.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nbm90IGEgcGRm\r\n--B--\r\n";
        let path = std::env::temp_dir().join(format!("physis-eml-pdf-{}.eml", std::process::id()));
        std::fs::write(&path, raw).unwrap();
        let obs = email_passages("mail/x.eml", &path);
        std::fs::remove_file(&path).ok();
        let subs: Vec<&str> = obs.iter().map(|o| o.subject.as_str()).collect();
        assert!(subs.contains(&"doc:mail/x.eml::attach1"));
        assert!(
            !subs.iter().any(|s| s.contains("attach1::p")),
            "no fabricated passage from an unreadable attachment: {subs:?}"
        );
    }

    #[test]
    fn email_ext_detection_is_not_a_guess() {
        assert!(is_email("a/b.eml"));
        assert!(is_email("a/b.EML"));
        assert!(!is_email("a/b.eml.txt"));
        assert!(!is_email("eml"));
    }
}
