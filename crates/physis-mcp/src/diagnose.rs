//! Compiler / test output → structured diagnostics.
//!
//! An agent that hits a compile error has no other way to learn what the error
//! code means or which objects in the world graph it touches. This is the
//! smallest honest version: parse the well-known line shapes, and map every
//! diagnostic's file to the entities physis already knows about.
//!
//! It never invents a code. A line it cannot parse becomes an `unparsed`
//! severity row so the caller can see the miss rather than assume success.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// One parsed diagnostic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    /// `error` | `warning` | `note` | `help` | `unparsed`.
    pub severity: String,
    /// Toolchain error code (`E0308`, `E0599`, …) when the shape carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    pub message: String,
    /// Objects in the world graph this diagnostic points at, resolved by path.
    #[serde(default)]
    pub related_objects: Vec<String>,
    /// The raw line, so nothing is lost to parsing.
    pub raw: String,
}

/// A rustc/cargo diagnostic header: `error[E0308]: mismatched types` or
/// `warning: unused variable`. The location arrives on a *following*
/// `--> path:line:col` line, so the header is returned with no location and
/// the caller attaches the next one.
fn parse_header(line: &str) -> Option<Diagnostic> {
    // The severity token is everything before the first colon, which for a
    // coded diagnostic still carries the code: `error[E0308]: message`.
    let (sev_token, rest) = line.split_once(':')?;
    let (sev, code) = match (sev_token.find('['), sev_token.find(']')) {
        (Some(open), Some(close)) if close > open => (
            sev_token[..open].trim(),
            Some(sev_token[open + 1..close].to_string()),
        ),
        _ => (sev_token.trim(), None),
    };
    let sev = sev.to_ascii_lowercase();
    if !matches!(sev.as_str(), "error" | "warning" | "note" | "help") {
        return None;
    }
    Some(Diagnostic {
        severity: sev,
        code,
        file: None,
        line: None,
        column: None,
        message: rest.trim_start_matches(':').trim().to_string(),
        related_objects: vec![],
        raw: line.to_string(),
    })
}

/// A location line: `--> crates/a/src/lib.rs:10:5` (rustc) or
/// `path:line:col: error: message` (the older single-line shape).
fn parse_location(line: &str) -> Option<(String, Option<u32>, Option<u32>)> {
    let arrow = line.trim().strip_prefix("-->")?;
    let loc = arrow.trim();
    let mut parts = loc.rsplitn(3, ':');
    let col = parts.next()?.parse::<u32>().ok();
    let line_no = parts.next()?.parse::<u32>().ok();
    let file = parts.next()?.trim();
    if file.is_empty() {
        return None;
    }
    Some((file.to_string(), line_no, col))
}

/// Lines that belong to a diagnostic's rendered source snippet rather than to
/// the diagnostic itself.
fn is_gutter(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    // `  |`, `10 |     let x…`, `   |            ---   ^^^ expected …`
    if t == "|" || t.starts_with('|') || t.ends_with('|') {
        return true;
    }
    // A leading `N |` gutter line.
    let mut it = t.splitn(2, '|');
    let num = it.next().unwrap_or("");
    if !num.trim().is_empty()
        && num.trim().chars().all(|c| c.is_ascii_digit())
        && it.next().is_some()
    {
        return true;
    }
    // Pure caret/underline runs.
    t.chars()
        .all(|c| c == '^' || c == '-' || c == '~' || c == ' ')
}

/// A rustfmt check header: `Diff in crates/a/src/lib.rs:416:` (also emitted with
/// a column, and with absolute paths).
///
/// `cargo fmt --check` never prints an `error:` line, so before this every one
/// of its findings was classified `unparsed` and named no file. A caller that
/// derives a repair scope from the diagnostics therefore could not scope a
/// formatting failure at all — the one gate failure it could not localise.
fn parse_fmt_diff_header(line: &str) -> Option<Diagnostic> {
    let loc = line.trim().strip_prefix("Diff in")?.trim();
    let loc = loc.strip_suffix(':').unwrap_or(loc);
    // rustfmt writes `path:line:` and sometimes `path:line:col:`. Split from
    // the right: the last field is the line, and the one before it is a column
    // only if it is numeric (otherwise it is part of a path).
    let (head, line_no) = loc.rsplit_once(':')?;
    let line_no: u32 = line_no.trim().parse().ok()?;
    let (file, col) = match head.rsplit_once(':') {
        Some((f, c)) => match c.trim().parse::<u32>() {
            Ok(c) => (f.trim(), Some(c)),
            Err(_) => (head, None),
        },
        None => (head, None),
    };
    if file.is_empty() {
        return None;
    }
    Some(Diagnostic {
        // `error` because this blocks a gate (`cargo fmt --check` exits 1), not
        // because the file does not compile. The message says which tool said
        // so, so nothing here can be mistaken for a compile error.
        severity: "error".into(),
        code: None,
        file: Some(file.to_string()),
        line: Some(line_no),
        column: col,
        message: "rustfmt would reformat this file".into(),
        related_objects: vec![],
        raw: line.to_string(),
    })
}

/// Strip leading ANSI colour escapes (`\u{1b}[31m` and friends).
fn strip_ansi(s: &str) -> &str {
    let mut rest = s;
    while let Some(after) = rest.strip_prefix('\u{1b}') {
        match after.split_once('m') {
            Some((_, tail)) => rest = tail,
            None => break,
        }
    }
    rest
}

/// Lines that belong to a rustfmt diff body (the `-old` / `+new` / context
/// lines under a `Diff in` header) rather than to a diagnostic.
///
/// rustfmt indents its context lines and colours the +/- lines when stdout is
/// not a terminal, so both the indentation and the escape matter: the latter is
/// why this must run against the RAW line. A naive `starts_with('-')` filter on
/// a coloured capture matches nothing at all, and a naive `trim()` first turns
/// "is this indented?" into a check that can never be true.
fn is_fmt_diff_body(line: &str) -> bool {
    // Context line: rustfmt indents everything inside its snippet.
    if line.starts_with(' ') || line.starts_with('\t') {
        return true;
    }
    if line.trim().is_empty() {
        return true;
    }
    let t = strip_ansi(line);
    t.starts_with('-') || t.starts_with('+')
}

/// Parse raw toolchain output into diagnostics, resolving each file to the
/// objects the world graph knows about.
///
/// Real rustc emits a two-line shape (header, then `--> location`), so the
/// parser is a small state machine over consecutive lines rather than a
/// per-line classifier. Source-snippet gutter lines are dropped; anything
/// else unrecognized is surfaced as `unparsed` so a parse miss is visible.
pub fn parse(output: &str, root: &Path) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut pending: Option<Diagnostic> = None;
    // True while inside a rustfmt diff body, so its `-old`/`+new` lines are
    // dropped instead of being surfaced as `unparsed` noise.
    let mut in_fmt_diff = false;

    let flush = |out: &mut Vec<Diagnostic>, pending: &mut Option<Diagnostic>| {
        if let Some(d) = pending.take() {
            out.push(d);
        }
    };

    for raw in output.lines() {
        let trimmed = raw.trim();

        // A rustfmt check header is self-contained: it names the file and line
        // itself and opens a diff body. Checked FIRST so a new header always
        // terminates the previous body.
        if let Some(mut d) = parse_fmt_diff_header(trimmed) {
            flush(&mut out, &mut pending);
            d.raw = raw.to_string();
            out.push(d);
            in_fmt_diff = true;
            continue;
        }

        // A panic names its own location; the next line is the message. This
        // shape used to fall through to `unparsed` with no file and no line,
        // which is useless for the one question a failing test asks: where.
        if let Some((file, line_no, col, thread)) = parse_panic(trimmed) {
            flush(&mut out, &mut pending);
            let d = Diagnostic {
                severity: "error".into(),
                code: None,
                file: Some(file),
                line: Some(line_no),
                column: Some(col),
                message: if thread.is_empty() {
                    "panic".to_string()
                } else {
                    format!("panic in {thread}")
                },
                related_objects: vec![],
                raw: raw.to_string(),
            };
            pending = Some(d);
            continue;
        }

        // A rustc location line terminates any diff body. Checked before the
        // body skip because `--> path:line` also starts with '-', which is the
        // removed-line marker.
        if let Some((file, line_no, col)) = parse_location(trimmed) {
            in_fmt_diff = false;
            if let Some(d) = pending.as_mut() {
                d.file = Some(file);
                d.line = line_no;
                d.column = col;
                flush(&mut out, &mut pending);
            }
            continue;
        }

        // The rest of a rustfmt diff body: snippet, not diagnostic.
        if in_fmt_diff {
            if is_fmt_diff_body(raw) {
                continue;
            }
            in_fmt_diff = false;
        }

        // Build progress lines are not diagnostics.
        if trimmed.starts_with("Compiling")
            || trimmed.starts_with("Finished")
            || trimmed.starts_with("Running")
            || trimmed.starts_with("Blocking")
            || trimmed.starts_with("Downloaded")
            || trimmed.starts_with("Updating")
        {
            continue;
        }

        // Source snippet noise.
        if is_gutter(trimmed) {
            continue;
        }

        // A new header: emit any header still waiting for its location.
        if let Some(d) = parse_header(trimmed) {
            flush(&mut out, &mut pending);
            pending = Some(d);
            continue;
        }

        // The older single-line `path:line:col: severity: message` shape.
        if let Some(mut d) = parse_single_line(trimmed) {
            flush(&mut out, &mut pending);
            d.raw = raw.to_string();
            out.push(d);
            continue;
        }

        // Unknown: attach as a continuation of the pending header when there
        // is one (rustc wraps long messages), else surface as `unparsed`.
        if let Some(d) = pending.as_mut() {
            d.message.push(' ');
            d.message.push_str(trimmed);
        } else {
            out.push(Diagnostic {
                severity: "unparsed".into(),
                code: None,
                file: None,
                line: None,
                column: None,
                message: trimmed.to_string(),
                related_objects: vec![],
                raw: raw.to_string(),
            });
        }
    }
    flush(&mut out, &mut pending);

    for d in out.iter_mut() {
        if let Some(f) = d.file.clone() {
            d.related_objects = related_objects(root, &f);
        }
    }
    out
}

/// `thread 'x' panicked at tests/a.rs:61:5:` — Rust's panic shape.
///
/// It names its own location, so it is a self-contained diagnostic rather than
/// a header waiting for a `-->` line. The line after it is the assertion
/// message; the loop appends it as a continuation.
fn parse_panic(line: &str) -> Option<(String, u32, u32, String)> {
    let at = line.find("panicked at ")?;
    let thread = line[..at]
        .trim()
        .strip_prefix("thread ")
        .and_then(|t| t.strip_prefix('\''))
        .and_then(|t| t.split('\'').next())
        .unwrap_or("")
        .to_string();
    let rest = line[at + "panicked at ".len()..]
        .trim_end_matches(':')
        .trim();
    let mut parts = rest.rsplitn(3, ':');
    let col: u32 = parts.next()?.trim().parse().ok()?;
    let line_no: u32 = parts.next()?.trim().parse().ok()?;
    let file = parts.next()?.trim();
    if file.is_empty() || line_no == 0 {
        return None;
    }
    Some((file.to_string(), line_no, col, thread))
}

/// `crates/a/src/lib.rs:10:5: error: mismatched types`
fn parse_single_line(line: &str) -> Option<Diagnostic> {
    let mut parts = line.rsplitn(4, ':');
    let col: u32 = parts.next()?.trim().parse().ok()?;
    let line_no: u32 = parts.next()?.trim().parse().ok()?;
    let rest = parts.next()?.trim();
    let file = parts.next()?.trim();
    if file.is_empty() {
        return None;
    }
    let d = parse_header(rest)?;
    Some(Diagnostic {
        file: Some(file.to_string()),
        line: Some(line_no),
        column: Some(col),
        ..d
    })
}

/// Objects the graph knows for a diagnostic's file. The `file:` object is the
/// useful one; symbol-level linkage comes from the graph's own edges.
fn related_objects(root: &Path, file: &str) -> Vec<String> {
    // Keep the id stable regardless of how the toolchain spelled the path.
    let _ = root;
    vec![format!("file:{}", file.trim_start_matches("./"))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rustc_diagnostics_with_codes() {
        let out = "\
error[E0308]: mismatched types
 --> crates/a/src/lib.rs:10:5
  |
10 |     let x: i32 = \"s\";
  |            ---   ^^^ expected `i32`, found `&str`
error[E0599]: no method named `foo`
 --> crates/b/src/main.rs:3:1
";
        let d = parse(out, Path::new("/tmp"));
        let coded: Vec<_> = d.iter().filter(|x| x.code.is_some()).collect();
        assert_eq!(coded.len(), 2, "both diagnostics carry a code: {d:?}");
        assert_eq!(coded[0].code.as_deref(), Some("E0308"));
        assert_eq!(coded[0].file.as_deref(), Some("crates/a/src/lib.rs"));
        assert_eq!(coded[0].line, Some(10));
        assert_eq!(coded[1].code.as_deref(), Some("E0599"));
        assert_eq!(coded[1].file.as_deref(), Some("crates/b/src/main.rs"));
        // Every diagnostic with a file resolves to a graph object.
        assert_eq!(coded[0].related_objects, vec!["file:crates/a/src/lib.rs"]);
    }

    #[test]
    fn unparsed_lines_are_reported_never_dropped() {
        let d = parse("something entirely unexpected happened", Path::new("/tmp"));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].severity, "unparsed");
    }

    #[test]
    fn build_progress_lines_are_not_diagnostics() {
        let d = parse(
            "   Compiling physis-kernel v0.1.0\n    Finished dev profile\nwarning: 3 warnings emitted\n",
            Path::new("/tmp"),
        );
        // Only the real warning survives.
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].severity, "warning");
    }

    #[test]
    fn rustfmt_diff_headers_become_located_diagnostics() {
        // Real `cargo fmt --check` output, including the coloured +/- lines it
        // emits when stdout is not a terminal — which is exactly what a gate
        // captures.
        let out = "\
Diff in /tmp/crates/a/src/lib.rs:416:
             }
         };
\u{1b}[31m-        Paragraph::new(text)\u{1b}[0m
-\u{1b}[31m            .block(Block::default())\u{1b}[0m
\u{1b}[32m+        Paragraph::new(text).block(Block::default())\u{1b}[0m
     }
";
        let d = parse(out, Path::new("/tmp"));
        assert_eq!(
            d.len(),
            1,
            "the diff body must not become diagnostics: {d:?}"
        );
        assert_eq!(d[0].severity, "error");
        assert_eq!(d[0].file.as_deref(), Some("/tmp/crates/a/src/lib.rs"));
        assert_eq!(d[0].line, Some(416));
        assert!(d[0].message.contains("rustfmt"));
    }

    #[test]
    fn rustfmt_and_rustc_output_parse_together() {
        // A combined gate run: rustfmt findings and compile errors in one
        // stream must both survive, in order.
        let out = "\
Diff in crates/a/src/lib.rs:10:
-old
+new
error[E0308]: mismatched types
 --> crates/a/src/lib.rs:12:5
";
        let d = parse(out, Path::new("/tmp"));
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d[0].message.contains("rustfmt"));
        assert_eq!(d[1].code.as_deref(), Some("E0308"));
        assert_eq!(d[1].file.as_deref(), Some("crates/a/src/lib.rs"));
        assert_eq!(d[1].line, Some(12));
    }

    #[test]
    fn a_diff_body_never_leaks_into_the_next_diagnostic() {
        // Context lines start with a space, so a continuation-looking rustfmt
        // body must not be appended to a following rustc header's message.
        let out = "Diff in crates/a/src/lib.rs:1:\n   context line\nerror: something else\n";
        let d = parse(out, Path::new("/tmp"));
        let err = d.iter().find(|x| x.severity == "error" && x.file.is_none());
        assert!(err.is_some(), "{d:?}");
        assert_eq!(err.unwrap().message, "something else");
    }

    #[test]
    fn parses_the_rust_panic_shape_with_its_location() {
        // The exact shape a failing `cargo test` prints, which the parser used
        // to flatten into two `unparsed` rows at `?:0:0`.
        let out = "\
thread 'docs_freshness::the_mcp_tool_count' panicked at tests/invariants/docs_freshness.rs:61:5:
docs/STATUS.md: no line mentioning `tools` also states `147`.
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
";
        let ds = parse(out, Path::new("/tmp"));
        let panic = ds
            .iter()
            .find(|d| d.file.as_deref() == Some("tests/invariants/docs_freshness.rs"))
            .unwrap_or_else(|| panic!("panic location was not parsed: {ds:?}"));
        assert_eq!(panic.severity, "error");
        assert_eq!(panic.line, Some(61));
        assert_eq!(panic.column, Some(5));
        assert!(
            panic.message.contains("no line mentioning"),
            "the assertion text must land in the message: {panic:?}"
        );
        assert!(
            !ds.iter()
                .any(|d| d.severity == "unparsed" && d.message.contains("panicked at")),
            "nothing may be filed as unparsed when the location is right there: {ds:?}"
        );
    }
}
