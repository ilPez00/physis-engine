//! `.prim` — the line-oriented primitive serialization.
//!
//! Why not YAML: the dependency ladder stays minimal (`physis-ontology` made
//! the same call for the same reason) and code blocks round-trip byte-for-byte
//! with no escaping. The grammar is total, deterministic and ~100 lines:
//!
//! ```text
//! # comment (column 0)
//! key: scalar value                  # scalar
//! key: |                             # block scalar; indented lines follow
//!   line one
//!   line two
//! key:                               # list; indented `- item` lines follow
//!   - first
//!   - second
//! ```
//!
//! Rules:
//! - A field starts at column 0 as `key:`.
//! - `key: |` opens a block: every following blank or indented line belongs to
//!   it; the leading 2 spaces (or one tab) are stripped so nested indentation
//!   survives; trailing blank lines are dropped.
//! - `key:` with an empty value opens a list of `- item` lines.
//! - Blank lines and column-0 `#` comments are ignored outside blocks.
//! - Anything else is an error carrying its line number. Parsing never panics.

use std::collections::BTreeMap;
use std::fmt;

/// One field value. Retrievable independently — that is the point of the
/// format: a caller asks for `invariant` or `answer_30s` alone.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Field {
    Scalar(String),
    List(Vec<String>),
    Block(String),
}

impl Field {
    /// The scalar text, if this field is a scalar.
    pub fn scalar(&self) -> Option<&str> {
        match self {
            Field::Scalar(s) => Some(s.as_str()),
            _ => None,
        }
    }
    /// List items; empty for scalars and blocks.
    pub fn items(&self) -> &[String] {
        match self {
            Field::List(v) => v.as_slice(),
            _ => &[],
        }
    }
    /// The block text, if this field is a block.
    pub fn block(&self) -> Option<&str> {
        match self {
            Field::Block(s) => Some(s.as_str()),
            _ => None,
        }
    }
    /// Heuristic token count of the rendered value (same counter as the rest
    /// of Physis — `physis_query::budget::count_tokens`).
    pub fn tokens(&self) -> usize {
        match self {
            Field::Scalar(s) | Field::Block(s) => physis_query::budget::count_tokens(s),
            Field::List(v) => v
                .iter()
                .map(|i| physis_query::budget::count_tokens(i))
                .sum::<usize>()
                .max(1),
        }
    }
}

/// A parse failure with its source line. Never a panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

enum Mode {
    Idle,
    List,
    Block,
}

/// Parse `.prim` text into ordered fields. Errors are hard: a malformed
/// primitive must not silently become an empty one (that would erase knowledge
/// instead of reporting it).
pub fn parse_fields(text: &str) -> Result<BTreeMap<String, Field>, ParseError> {
    let mut fields: BTreeMap<String, Field> = BTreeMap::new();
    let mut mode = Mode::Idle;
    let mut cur: Option<String> = None;
    let mut block: Vec<String> = Vec::new();

    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let line = raw.trim_end();

        if matches!(mode, Mode::Block) {
            if line.trim().is_empty() {
                block.push(String::new());
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                let stripped = line
                    .strip_prefix("  ")
                    .or_else(|| line.strip_prefix('\t'))
                    .unwrap_or(line);
                block.push(stripped.to_string());
                continue;
            }
            flush_block(&mut fields, &cur, &mut block);
            mode = Mode::Idle;
        }

        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }

        if line.starts_with(' ') || line.starts_with('\t') {
            let t = line.trim_start();
            let item = t
                .strip_prefix("- ")
                .or_else(|| t.strip_prefix('-'))
                .map(str::trim);
            match (item, &cur, matches!(mode, Mode::List)) {
                (Some(item), Some(key), true) => {
                    let key = key.clone();
                    if let Some(Field::List(items)) = fields.get_mut(&key) {
                        if !item.is_empty() {
                            items.push(item.to_string());
                        }
                    }
                }
                _ => {
                    return Err(ParseError {
                        line: line_no,
                        message: format!(
                        "indented line outside a list: `{t}` (list items need a `key:` line first)"
                    ),
                    })
                }
            }
            continue;
        }

        // New field at column 0.
        let Some((key, value)) = line.split_once(':') else {
            return Err(ParseError {
                line: line_no,
                message: format!("expected `key: value`, got `{line}`"),
            });
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            return Err(ParseError {
                line: line_no,
                message: format!("empty key in `{line}`"),
            });
        }
        if fields.contains_key(key) {
            return Err(ParseError {
                line: line_no,
                message: format!("duplicate field `{key}`"),
            });
        }
        if value == "|" {
            cur = Some(key.to_string());
            mode = Mode::Block;
            block.clear();
        } else if value.is_empty() {
            fields.insert(key.to_string(), Field::List(Vec::new()));
            cur = Some(key.to_string());
            mode = Mode::List;
        } else {
            fields.insert(key.to_string(), Field::Scalar(value.to_string()));
            cur = Some(key.to_string());
            mode = Mode::Idle;
        }
    }

    if matches!(mode, Mode::Block) {
        flush_block(&mut fields, &cur, &mut block);
    }
    Ok(fields)
}

/// Close an open block scalar: join captured lines, strip trailing blanks.
fn flush_block(
    fields: &mut BTreeMap<String, Field>,
    cur: &Option<String>,
    block: &mut Vec<String>,
) {
    if let Some(key) = cur {
        let body = block.join("\n").trim_end().to_string();
        fields.insert(key.clone(), Field::Block(body));
    }
    block.clear();
}

/// Render fields back to `.prim` text (used by tests and by tooling that wants
/// to show the canonical form of a primitive).
pub fn render_fields(fields: &BTreeMap<String, Field>) -> String {
    let mut out = String::new();
    for (k, v) in fields {
        match v {
            Field::Scalar(s) => out.push_str(&format!("{k}: {s}\n")),
            Field::List(items) => {
                out.push_str(&format!("{k}:\n"));
                for i in items {
                    out.push_str(&format!("  - {i}\n"));
                }
            }
            Field::Block(body) => {
                out.push_str(&format!("{k}: |\n"));
                for l in body.split('\n') {
                    if l.is_empty() {
                        out.push('\n');
                    } else {
                        out.push_str(&format!("  {l}\n"));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars_lists_and_blocks() {
        let text = "\
# a comment
id: k8s.deployment
kind: kubernetes
tags: deployment, availability
when_to_use:
  - stateless services
  - gradual rollout
minimal_example: |
  apiVersion: apps/v1
  kind: Deployment
  spec:
    replicas: 3
";
        let f = parse_fields(text).expect("parses");
        assert_eq!(f["id"].scalar(), Some("k8s.deployment"));
        assert_eq!(f["kind"].scalar(), Some("kubernetes"));
        assert_eq!(
            f["when_to_use"].items(),
            ["stateless services", "gradual rollout"]
        );
        let ex = f["minimal_example"].block().unwrap();
        assert!(
            ex.contains("replicas: 3"),
            "nested indentation survives: {ex:?}"
        );
        assert!(!ex.ends_with('\n'), "block is trimmed");
    }

    #[test]
    fn roundtrips_through_render() {
        let text = "id: x\nkind: rust\ninvariant: |\n  never panic\nrelated:\n  - a\n  - b\n";
        let f = parse_fields(text).unwrap();
        let again = parse_fields(&render_fields(&f)).unwrap();
        assert_eq!(f, again);
    }

    #[test]
    fn duplicate_field_is_an_error_with_a_line_number() {
        let err = parse_fields("id: a\nid: b\n").unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.message.contains("duplicate"));
    }

    #[test]
    fn indented_line_without_a_list_is_an_error() {
        let err = parse_fields("id: a\n   stray\n").unwrap_err();
        assert_eq!(err.line, 2);
    }

    #[test]
    fn line_without_colon_is_an_error() {
        let err = parse_fields("id: a\nnope\n").unwrap_err();
        assert_eq!(err.line, 2);
    }

    #[test]
    fn empty_and_hostile_input_never_panics() {
        assert!(parse_fields("").unwrap().is_empty());
        assert!(parse_fields("\n\n").unwrap().is_empty());
        for hostile in [":", " :", "\t", "   - x", "|", "key:", "key: |\n"] {
            let _ = parse_fields(hostile); // must not panic
        }
    }

    #[test]
    fn field_tokens_are_positive() {
        let f = parse_fields("a: hello world\nb:\n  - one\n").unwrap();
        assert!(f["a"].tokens() >= 2);
        assert!(f["b"].tokens() >= 1);
    }
}
