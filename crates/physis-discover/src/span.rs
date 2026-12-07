//! Symbol spans: the byte range of one named definition inside a file.
//!
//! The world knows *that* a file defines `symbol:<rel>::<name>` (the graph,
//! the editor outline and the relations view all read it). It never knew
//! *where* the definition starts and ends, so a write could only ever replace
//! a whole file. This module answers the "where" question, and only that:
//!
//! - Rust is parsed with `syn`, whose spans are exact byte ranges.
//! - TypeScript, Python and Go are parsed with tree-sitter, whose nodes carry
//!   exact byte ranges too.
//!
//! Nothing here writes. A span is a fact about a file's bytes; the write path
//! in `physis-runtime` decides what to do with it. Keeping the two apart is
//! what lets a caller ask "where is this symbol" without gaining the power to
//! write anything.
//!
//! Two rules the rest of the crate depends on:
//!
//! 1. **A span is exact or absent.** No guess, no fallback to a line range
//!    that might cover the wrong bytes. A caller that gets `None` must treat
//!    the symbol as unlocatable, not as located approximately.
//! 2. **A span covers the definition, not its surroundings.** The range starts
//!    at the definition's first byte and ends after its last, so the bytes
//!    before and after it are provably untouched by a replacement.

use crate::lang::{language_of, Lang};

/// The byte range of one definition: `[start, end)` into the file's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolSpan {
    pub start: usize,
    pub end: usize,
    /// 1-based line of the definition's first byte.
    pub lineno: usize,
}

/// The definition kinds a span can be found for. Mirrors the `kind` token the
/// scanners emit (`fn`, `struct`, `enum`, `trait`, `mod`, `class`, `type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Fn,
    Struct,
    Enum,
    Trait,
    Mod,
    Class,
    Type,
    Interface,
    Other,
}

impl SymbolKind {
    /// The kind token as the world spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Fn => "fn",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Mod => "mod",
            SymbolKind::Class => "class",
            SymbolKind::Type => "type",
            SymbolKind::Interface => "interface",
            SymbolKind::Other => "other",
        }
    }

    fn from_token(token: &str) -> Self {
        match token {
            "fn" => SymbolKind::Fn,
            "struct" => SymbolKind::Struct,
            "enum" => SymbolKind::Enum,
            "trait" => SymbolKind::Trait,
            "mod" => SymbolKind::Mod,
            "class" => SymbolKind::Class,
            "type" => SymbolKind::Type,
            "interface" => SymbolKind::Interface,
            _ => SymbolKind::Other,
        }
    }
}

/// Find the byte range of the named definition in `text`.
///
/// `name` is the bare name (`write_object`, not `crate::write_object`); a
/// module path is matched on its last segment, because that is how the world
/// addresses a symbol (`symbol:<rel>::<name>` — the path half is the file).
///
/// Returns `None` when the file cannot be parsed, when the name is not
/// defined in it, or when the definition cannot be located exactly. There is
/// no approximate answer: a caller that cannot place the bytes must not write.
pub fn symbol_span(rel: &str, text: &str, name: &str) -> Option<SymbolSpan> {
    match language_of(rel) {
        Some(lang) => tree_sitter_span(lang, rel, text, name),
        // Rust is not a tree-sitter language here: `syn` owns it, and it is
        // the only language this repository is written in.
        None if is_rust(rel) => rust_span(text, name),
        None => None,
    }
}

/// Find the span of a named definition of a specific kind.
pub fn symbol_span_of_kind(
    rel: &str,
    text: &str,
    name: &str,
    kind: SymbolKind,
) -> Option<SymbolSpan> {
    let sp = symbol_span(rel, text, name)?;
    if symbol_kind(rel, text, name) == Some(kind) {
        Some(sp)
    } else {
        None
    }
}

/// The kind of the named definition, as the world spells it.
pub fn symbol_kind(rel: &str, text: &str, name: &str) -> Option<SymbolKind> {
    match language_of(rel) {
        Some(lang) => tree_sitter_kind(lang, rel, text, name),
        None if is_rust(rel) => rust_kind_at(text, name),
        None => None,
    }
}

/// Whether the path is a Rust source file.
fn is_rust(rel: &str) -> bool {
    rel.ends_with(".rs")
}

// ── Rust ────────────────────────────────────────────────────────────────────

/// Rust: `syn` gives exact byte ranges for every item.
fn rust_span(text: &str, name: &str) -> Option<SymbolSpan> {
    use syn::spanned::Spanned;
    let file = syn::parse_file(text).ok()?;
    let mut found: Option<SymbolSpan> = None;
    for item in &file.items {
        let (ident, span) = match item {
            syn::Item::Fn(f) => (f.sig.ident.to_string(), f.span()),
            syn::Item::Struct(s) => (s.ident.to_string(), s.span()),
            syn::Item::Enum(e) => (e.ident.to_string(), e.span()),
            syn::Item::Trait(t) => (t.ident.to_string(), t.span()),
            syn::Item::Mod(m) => (m.ident.to_string(), m.span()),
            syn::Item::Type(t) => (t.ident.to_string(), t.span()),
            _ => continue,
        };
        if ident == name {
            // `span-locations` is on, so the span carries a real byte range
            // and a real line. `Spanned::span()` hands back the whole span;
            // `Span::start()` would collapse it to a line/column pair and
            // throw the byte offsets away.
            let range = span.byte_range();
            found = Some(SymbolSpan {
                start: range.start,
                end: range.end,
                lineno: span.start().line,
            });
        }
    }
    found
}

/// Rust: the kind token of the named definition, read off its signature line.
fn rust_kind_at(text: &str, name: &str) -> Option<SymbolKind> {
    for raw in text.lines() {
        let line = raw.trim();
        let (kind, ident) = if let Some(rest) = line.strip_prefix("pub fn ") {
            (SymbolKind::Fn, rest)
        } else if let Some(rest) = line.strip_prefix("fn ") {
            (SymbolKind::Fn, rest)
        } else if let Some(rest) = line.strip_prefix("pub struct ") {
            (SymbolKind::Struct, rest)
        } else if let Some(rest) = line.strip_prefix("struct ") {
            (SymbolKind::Struct, rest)
        } else if let Some(rest) = line.strip_prefix("pub enum ") {
            (SymbolKind::Enum, rest)
        } else if let Some(rest) = line.strip_prefix("enum ") {
            (SymbolKind::Enum, rest)
        } else if let Some(rest) = line.strip_prefix("pub trait ") {
            (SymbolKind::Trait, rest)
        } else if let Some(rest) = line.strip_prefix("trait ") {
            (SymbolKind::Trait, rest)
        } else if let Some(rest) = line.strip_prefix("pub mod ") {
            (SymbolKind::Mod, rest)
        } else if let Some(rest) = line.strip_prefix("mod ") {
            (SymbolKind::Mod, rest)
        } else if let Some(rest) = line.strip_prefix("pub type ") {
            (SymbolKind::Type, rest)
        } else if let Some(rest) = line.strip_prefix("type ") {
            (SymbolKind::Type, rest)
        } else {
            continue;
        };
        let ident = ident
            .split(['(', '<', ' ', '{', ';'])
            .next()
            .unwrap_or("")
            .trim();
        if ident == name {
            return Some(kind);
        }
    }
    None
}

// ── tree-sitter languages ───────────────────────────────────────────────────

/// TypeScript, Python, Go: the node's own byte range.
fn tree_sitter_span(lang: Lang, rel: &str, text: &str, name: &str) -> Option<SymbolSpan> {
    let tree = lang.parse(rel, text)?;
    let root = tree.root_node();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        if let Some(def_name) = crate::lang::definition_name(lang, node, text.as_bytes()) {
            if def_name == name {
                return Some(SymbolSpan {
                    start: node.start_byte(),
                    end: node.end_byte(),
                    lineno: node.start_position().row + 1,
                });
            }
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    None
}

/// TypeScript, Python, Go: the kind token of the named definition.
fn tree_sitter_kind(lang: Lang, rel: &str, text: &str, name: &str) -> Option<SymbolKind> {
    let tree = lang.parse(rel, text)?;
    let root = tree.root_node();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        if let Some(def_name) = crate::lang::definition_name(lang, node, text.as_bytes()) {
            if def_name == name {
                let token = crate::lang::definition_kind_token(lang, node)?;
                return Some(SymbolKind::from_token(token));
            }
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: &str = r#"
use std::fmt;

pub fn alpha() -> u8 {
    1
}

fn beta() -> u8 {
    alpha() + 1
}

pub struct Gamma {
    pub x: u8,
}

pub enum Delta { One, Two }

pub trait Epsilon { fn go(&self); }
"#;

    #[test]
    fn rust_span_covers_exactly_the_definition() {
        let sp = symbol_span("src/lib.rs", RUST, "alpha").expect("alpha is defined");
        let bytes = RUST.as_bytes();
        let covered = std::str::from_utf8(&bytes[sp.start..sp.end]).expect("utf8");
        assert!(covered.starts_with("pub fn alpha"), "got {covered}");
        assert!(covered.trim_end().ends_with('}'), "got {covered}");
        // The neighbouring function is not inside the span.
        assert!(!covered.contains("beta"));
    }

    #[test]
    fn rust_span_leaves_the_rest_of_the_file_untouched() {
        let sp = symbol_span("src/lib.rs", RUST, "beta").expect("beta is defined");
        let bytes = RUST.as_bytes();
        let before = &bytes[..sp.start];
        let after = &bytes[sp.end..];
        assert!(String::from_utf8_lossy(before).contains("pub fn alpha"));
        assert!(String::from_utf8_lossy(after).contains("pub struct Gamma"));
    }

    #[test]
    fn rust_span_is_none_for_an_unknown_name() {
        assert!(symbol_span("src/lib.rs", RUST, "not_here").is_none());
    }

    #[test]
    fn rust_span_is_none_for_unparsable_text() {
        assert!(symbol_span("src/lib.rs", "fn broken( {", "broken").is_none());
    }

    #[test]
    fn rust_kind_is_read_off_the_signature() {
        assert_eq!(
            symbol_kind("src/lib.rs", RUST, "alpha"),
            Some(SymbolKind::Fn)
        );
        assert_eq!(
            symbol_kind("src/lib.rs", RUST, "Gamma"),
            Some(SymbolKind::Struct)
        );
        assert_eq!(
            symbol_kind("src/lib.rs", RUST, "Delta"),
            Some(SymbolKind::Enum)
        );
        assert_eq!(
            symbol_kind("src/lib.rs", RUST, "Epsilon"),
            Some(SymbolKind::Trait)
        );
    }

    #[test]
    fn rust_span_of_kind_refuses_a_mismatched_kind() {
        assert!(symbol_span_of_kind("src/lib.rs", RUST, "Gamma", SymbolKind::Fn).is_none());
        assert!(symbol_span_of_kind("src/lib.rs", RUST, "Gamma", SymbolKind::Struct).is_some());
    }

    #[test]
    fn typescript_span_covers_the_function() {
        let ts = "function hello() {\n  return 1;\n}\n\nfunction other() {\n  return 2;\n}\n";
        let sp = symbol_span("src/a.ts", ts, "hello").expect("hello is defined");
        let covered = &ts[sp.start..sp.end];
        assert!(covered.starts_with("function hello"));
        assert!(covered.trim_end().ends_with('}'));
        assert!(!covered.contains("other"));
    }

    #[test]
    fn python_span_covers_the_function() {
        let py = "def hello():\n    return 1\n\ndef other():\n    return 2\n";
        let sp = symbol_span("src/a.py", py, "hello").expect("hello is defined");
        let covered = &py[sp.start..sp.end];
        assert!(covered.starts_with("def hello"));
        assert!(!covered.contains("other"));
    }
}
