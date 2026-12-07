//! G7: dependency-free token colors for the editor NORMAL-mode read view.
//!
//! A small lexer over the buffer — keywords, strings, line comments, numbers.
//! Nothing is learned, nothing is fetched; unknown text stays the default
//! monospace color, so a wrong guess degrades to "no color", never to a lie.

use eframe::egui;

use crate::theme;

/// One colored span: byte range + color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: SpanKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Keyword,
    String,
    Comment,
    Number,
}

pub fn color(kind: SpanKind) -> egui::Color32 {
    match kind {
        SpanKind::Keyword => theme::SYN_KEYWORD,
        SpanKind::String => theme::SYN_STRING,
        SpanKind::Comment => theme::SYN_COMMENT,
        SpanKind::Number => theme::SYN_NUMBER,
    }
}

/// Rust-like keywords. Matched only on word boundaries.
const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
    "while", "dyn", "async", "await", "try",
];

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Lex `src` into colored spans. Deterministic, ordered by start, disjoint.
/// Strings and `//` comments take precedence over keywords; a `//` inside a
/// string is string text, not a comment.
pub fn lex(src: &str) -> Vec<Span> {
    let bytes = src.as_bytes();
    let mut spans: Vec<Span> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c == '/' && bytes.get(i + 1) == Some(&b'/') {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(Span {
                start,
                end: i,
                kind: SpanKind::Comment,
            });
            continue;
        }
        if c == '"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            spans.push(Span {
                start,
                end: i,
                kind: SpanKind::String,
            });
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_word_char(bytes[i - 1] as char)) {
            let start = i;
            while i < bytes.len()
                && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            spans.push(Span {
                start,
                end: i,
                kind: SpanKind::Number,
            });
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < bytes.len() && is_word_char(bytes[i] as char) {
                i += 1;
            }
            let word = &src[start..i];
            if KEYWORDS.contains(&word) {
                spans.push(Span {
                    start,
                    end: i,
                    kind: SpanKind::Keyword,
                });
            }
            continue;
        }
        i += 1;
    }
    spans
}

/// Render `src` through `lex` as one egui `LayoutJob`: colored spans over the
/// default monospace color.
pub fn layout_job(src: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let plain = egui::TextFormat::simple(egui::FontId::monospace(12.0), theme::SYN_PLAIN);
    let mut cursor = 0usize;
    for s in &lex(src) {
        if s.start > cursor {
            job.append(&src[cursor..s.start], 0.0, plain.clone());
        }
        job.append(
            &src[s.start..s.end],
            0.0,
            egui::TextFormat::simple(egui::FontId::monospace(12.0), color(s.kind)),
        );
        cursor = s.end;
    }
    if cursor < src.len() {
        job.append(&src[cursor..], 0.0, plain);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_string_comment_number_all_lex() {
        let spans = lex("let x = 42; // hi\n\"s\"");
        let kinds: Vec<SpanKind> = spans.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SpanKind::Keyword,
                SpanKind::Number,
                SpanKind::Comment,
                SpanKind::String
            ]
        );
    }

    #[test]
    fn comment_marker_inside_string_stays_string() {
        let spans = lex("\"a // b\"");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].kind, SpanKind::String);
    }

    #[test]
    fn spans_are_ordered_disjoint_and_inside_source() {
        let src = "fn f() { let s = \"x\"; } // done\n123";
        let spans = lex(src);
        let mut prev = 0usize;
        for s in &spans {
            assert!(s.start >= prev, "spans ordered");
            assert!(s.end > s.start, "spans non-empty");
            assert!(s.end <= src.len(), "spans inside source");
            prev = s.end;
        }
    }
}
