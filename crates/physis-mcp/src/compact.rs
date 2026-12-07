//! Compact text encoding for tabular tool outcomes (tokensave).
//!
//! Concept credit: the GCF output format (gcformat.com) as shipped by
//! CodeGraphContext (MIT, 4.2k★); reimplemented here from the concept — no
//! code copied. Keys are declared once in a `cols:` header and every row is a
//! pipe-delimited value list, which removes the per-row field-label repetition
//! that dominates list-shaped tool responses.
//!
//! Opt-in only: `PHYSIS_MCP_COMPACT=1` at the `tools/call` choke point in
//! `protocol.rs`. The `structuredContent` arm is never touched — the
//! schema.rs contract (structured is authoritative, text is the display arm)
//! still holds. Tools whose rows are not a uniform array of objects keep their
//! normal text, and compact text is used only when its JSON-escaped MCP string
//! is shorter in UTF-8 bytes.

use physis_config::env::Env;
use serde_json::Value;

/// Whether compact output is enabled, from a raw env value.
/// Truthy values: `1`, `true`, `yes` (case-insensitive).
pub fn requested_val(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// Read the switch from the process environment.
pub fn requested() -> bool {
    requested_val(&physis_config::env::system().get_or("PHYSIS_MCP_COMPACT", ""))
}

/// Per-call display format from the call's arguments.
///
/// `format=compact` forces the pipe table even when the process switch is off;
/// `format=text` keeps the tool's normal display even when it is on; absent
/// leaves the `PHYSIS_MCP_COMPACT` decision alone. The boolean says the caller
/// asked explicitly, and an explicit request gets the format itself rather
/// than the shrink-if-smaller heuristic — a caller who asked for compact did
/// not ask to be second-guessed on size.
pub fn chosen(args: &Value, env_on: bool) -> (bool, bool) {
    match args.get("format").and_then(Value::as_str) {
        Some("compact") => (true, true),
        Some("text") => (false, false),
        _ => (env_on, false),
    }
}

/// Escape table syntax and control characters so each row stays on one line.
fn cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// `\0` is null, `\E` an empty string, and `\M` an absent column cell.
fn cell_value(v: &Value) -> String {
    match v {
        Value::String(s) if s.is_empty() => "\\E".into(),
        Value::String(s) => cell(s),
        Value::Null => "\\0".into(),
        other => cell(&other.to_string()),
    }
}

/// Render the compact display arm for a tool outcome.
///
/// `structured` is the authoritative payload; `fallback` is the tool's normal
/// text, returned unchanged whenever the shape is not a uniform array of
/// objects under `structured.rows` (including the empty-rows guidance text,
/// which must survive verbatim). Deterministic and total.
pub fn render(structured: &Value, fallback: &str) -> String {
    let Some(rows) = structured.get("rows").and_then(Value::as_array) else {
        return fallback.to_string();
    };
    if rows.is_empty() || rows.iter().any(|r| !r.is_object()) {
        return fallback.to_string();
    }
    // Column order: first-seen across rows, so the header matches the data.
    let mut cols: Vec<String> = Vec::new();
    for r in rows {
        if let Some(obj) = r.as_object() {
            for k in obj.keys() {
                if !cols.iter().any(|c| c == k) {
                    cols.push(k.clone());
                }
            }
        }
    }
    if cols.is_empty() {
        return fallback.to_string();
    }
    let mut out = String::new();
    // Keep aliases named without serializing the same row payload twice.
    let meta: Vec<String> = structured
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| k.as_str() != "rows")
                .map(|(k, v)| {
                    if v.as_array().is_some_and(|alias| alias == rows) {
                        format!("{}=@rows", cell(k))
                    } else {
                        format!("{}={}", cell(k), cell_value(v))
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if !meta.is_empty() {
        out.push_str(&format!("meta: {}\n", meta.join("|")));
    }
    out.push_str(&format!(
        "cols: {}\n",
        cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join("|")
    ));
    for r in rows {
        let obj = r.as_object().expect("checked above");
        let vals: Vec<String> = cols
            .iter()
            .map(|c| match obj.get(c.as_str()) {
                Some(value) => cell_value(value),
                // Cell backslashes are escaped, so a literal `\M` stays distinct.
                None => "\\M".into(),
            })
            .collect();
        out.push_str(&vals.join("|"));
        out.push('\n');
    }
    out
}

/// Use compact text only when its JSON string costs fewer UTF-8 bytes than the
/// existing display. Comparing raw text is insufficient: JSON escapes
/// backslashes and control characters before the text reaches MCP clients.
pub fn render_if_smaller(structured: &Value, fallback: &str) -> String {
    let compact = render(structured, fallback);
    let compact_bytes = serde_json::to_vec(&compact).map_or(usize::MAX, |v| v.len());
    let fallback_bytes = serde_json::to_vec(fallback).map_or(usize::MAX, |v| v.len());
    if compact_bytes < fallback_bytes {
        compact
    } else {
        fallback.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uniform_object_rows_go_compact_with_keys_once() {
        let s = json!({"verb": "search", "count": 2, "rows": [
            {"id": "symbol:a::f", "kind": "function", "label": "f"},
            {"id": "symbol:a::g", "kind": "function", "label": "g"}
        ]});
        let out = render(&s, "fallback");
        assert!(out.starts_with("meta: "), "meta line: {out}");
        assert!(out.contains("count=2") && out.contains("verb=search"));
        assert!(out.contains("cols: id|kind|label\n"));
        assert!(out.contains("symbol:a::f|function|f\n"));
        assert!(out.contains("symbol:a::g|function|g\n"));
        // Keys declared once: one `cols:` line, no per-row repetition.
        assert_eq!(out.matches("kind").count(), 1);
        assert!(out.len() < serde_json::to_string(&s).unwrap().len());
    }

    #[test]
    fn key_union_is_first_seen_and_missing_cells_are_marked() {
        let s = json!({"rows": [
            {"a": "1", "b": "2"},
            {"a": "3", "c": "4"}
        ]});
        let out = render(&s, "fb");
        assert!(out.contains("cols: a|b|c\n"));
        assert!(out.contains("3|\\M|4\n"), "missing key marker: {out}");
    }

    #[test]
    fn delimiter_and_newlines_are_escaped() {
        let s = json!({"rows": [{"x": "a|b\\c\nd"}]});
        let out = render(&s, "fb");
        assert!(out.contains("a\\|b\\\\c\\nd\n"), "escaped cell: {out}");
    }

    #[test]
    fn null_empty_missing_and_nested_delimiters_stay_distinct() {
        let mut s = json!({
            "note": null,
            "rows": [
                {"empty": "", "literal": "\\M", "nested": {"a|b": "c|d"}, "nullable": null, "x|y": "z|w"},
                {"empty": ""}
            ]
        });
        s["changes"] = s["rows"].clone();

        let out = render(&s, "fallback");

        assert!(
            out.contains("note=\\0\n"),
            "null metadata is retained: {out}"
        );
        assert!(
            out.contains("changes=@rows"),
            "row alias stays named: {out}"
        );
        assert!(out.contains("cols: empty|literal|nested|nullable|x\\|y\n"));
        assert!(
            out.contains("\\E|\\\\M|{\"a\\|b\":\"c\\|d\"}|\\0|z\\|w\n"),
            "typed cells: {out}"
        );
        assert!(
            out.contains("\\E|\\M|\\M|\\M|\\M\n"),
            "missing cells stay distinct: {out}"
        );
    }

    #[test]
    fn carriage_return_and_other_control_characters_are_preserved() {
        assert_eq!(
            cell("a|b\\c\nd\re\tf\u{0007}"),
            "a\\|b\\\\c\\nd\\re\\tf\\u0007"
        );
    }

    #[test]
    fn compact_output_is_used_only_when_shorter_than_display() {
        let s = json!({"rows": [
            {"id": "symbol:a::f", "kind": "function", "label": "f"},
            {"id": "symbol:a::g", "kind": "function", "label": "g"}
        ]});
        let compact = render(&s, "");
        assert_eq!(render_if_smaller(&s, "short display"), "short display");

        let verbose_display =
            "id=symbol:a::f kind=function label=f; id=symbol:a::g kind=function label=g";
        let chosen = render_if_smaller(&s, verbose_display);
        assert_eq!(chosen, compact);
        assert!(chosen.len() < verbose_display.len());
    }

    #[test]
    fn compact_output_must_shrink_after_json_string_escaping() {
        let s = json!({"rows": [{"x": "\\\\\\\\\\\\\\\\\\\\"}]});
        let compact = render(&s, "");
        let fallback = "a".repeat(30);

        assert_eq!(compact.len(), 29, "raw compact text: {compact:?}");
        assert_eq!(serde_json::to_string(&compact).unwrap().len(), 53);
        assert_eq!(serde_json::to_string(&fallback).unwrap().len(), 32);
        assert_eq!(
            render_if_smaller(&s, &fallback),
            fallback,
            "the compact arm grows after MCP JSON escaping"
        );
    }

    #[test]
    fn non_tabular_shapes_return_fallback_unchanged() {
        let fb = "no rows: nothing matched";
        assert_eq!(render(&json!({"rows": []}), fb), fb);
        assert_eq!(render(&json!({"rows": ["a", "b"]}), fb), fb);
        assert_eq!(render(&json!({"rows": [{"a": 1}, "b"]}), fb), fb);
        assert_eq!(render(&json!({"error": "x"}), fb), fb);
        assert_eq!(render(&json!({"rows": [{}]}), fb), fb);
    }

    #[test]
    fn nested_values_render_as_compact_json() {
        let s = json!({"rows": [{"id": "e", "tags": ["x", "y"]}]});
        let out = render(&s, "fb");
        assert!(out.contains("e|[\"x\",\"y\"]\n"), "nested: {out}");
    }

    #[test]
    fn render_is_deterministic() {
        let s = json!({"count": 1, "rows": [{"id": "a", "k": "b"}]});
        assert_eq!(render(&s, "fb"), render(&s, "fb"));
    }

    #[test]
    fn requested_val_matches_truthy_forms() {
        assert!(requested_val("1"));
        assert!(requested_val("true"));
        assert!(requested_val("YES"));
        assert!(!requested_val(""));
        assert!(!requested_val("0"));
        assert!(!requested_val("off"));
    }
}
