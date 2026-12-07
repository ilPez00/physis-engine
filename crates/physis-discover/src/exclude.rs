//! Opt-in path exclusion for the scanner (`--exclude <glob>`).
//!
//! `skip_dir` is a fixed denylist of tool-state directory NAMES. It
//! cannot know a project-specific directory — a `recordings/` tree of
//! audio, a dataset, a build output the project chose to name itself.
//! `--exclude` is the lever for those: a repeatable glob matched
//! against every walked entry, so a pattern can name a directory
//! (pruning the whole subtree) or a file shape (`*.mp3`).
//!
//! Matching is deliberately a bounded glob, not a regex and not full
//! gitignore semantics:
//!
//! - A pattern with no `/` matches an entry's basename, so `recordings`
//!   excludes that directory at any depth and `*.mp3` excludes every
//!   mp3 file.
//! - A pattern with a `/` matches the entry's whole relative path, so
//!   `state/tokensave.db` excludes exactly that file.
//! - `*` spans any run of characters except `/`; `?` spans one such
//!   character; `**` spans any run of path segments, so
//!   `**/__pycache__` excludes every cache directory at any depth.
//!
//! There is no negation: `--exclude` is purely subtractive. Re-include
//! rules are gitignore semantics (the `ignore`-crate follow-up), not
//! this lever.

use std::collections::HashMap;

/// One compiled `--exclude` glob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclude {
    pattern: String,
    /// True when the pattern names a path (`a/b`), not just a name.
    path_scoped: bool,
}

impl Exclude {
    /// Compile one `--exclude` pattern. A leading `/` is dropped so
    /// `--exclude /build` reads as `build`, not as an absolute path
    /// that could never match a relative one.
    pub fn new(pattern: &str) -> Self {
        let pattern = pattern.trim_start_matches('/').to_string();
        Exclude {
            path_scoped: pattern.contains('/'),
            pattern,
        }
    }

    /// The pattern as written (after the leading-`/` trim).
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// True when this glob matches the entry at relative path `rel`
    /// with basename `name`.
    pub fn matches(&self, rel: &str, name: &str) -> bool {
        if self.path_scoped {
            glob_match(&self.pattern, rel)
        } else {
            glob_match(&self.pattern, name)
        }
    }
}

/// The set of `--exclude` globs for one scan.
#[derive(Debug, Clone, Default)]
pub struct Excludes {
    globs: Vec<Exclude>,
}

impl Excludes {
    /// Compile every `--exclude` pattern for one scan.
    pub fn new(patterns: &[String]) -> Self {
        Excludes {
            globs: patterns.iter().map(|p| Exclude::new(p)).collect(),
        }
    }

    /// True when nothing is excluded — the common case, which lets the
    /// walk skip relative-path computation entirely.
    pub fn is_empty(&self) -> bool {
        self.globs.is_empty()
    }

    /// True when the entry at relative path `rel` with basename `name`
    /// must be skipped.
    pub fn skip(&self, rel: &str, name: &str) -> bool {
        self.globs.iter().any(|g| g.matches(rel, name))
    }
}

/// Match a glob `pattern` against a `/`-separated `path`.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').collect();
    let txt: Vec<&str> = path.split('/').collect();
    match_segments(&pat, &txt, &mut HashMap::new())
}

fn match_segments(pat: &[&str], txt: &[&str], memo: &mut HashMap<(usize, usize), bool>) -> bool {
    let key = (pat.len(), txt.len());
    if let Some(&matched) = memo.get(&key) {
        return matched;
    }
    let matched = if pat.is_empty() {
        txt.is_empty()
    } else if pat[0] == "**" {
        // `**` spans zero or more whole segments, so the rest of the
        // pattern may resume at any suffix of the path — including the
        // empty suffix, which is what makes `a/**/b` match `a/b`.
        match_segments(&pat[1..], txt, memo)
            || (!txt.is_empty() && match_segments(pat, &txt[1..], memo))
    } else if txt.is_empty() {
        false
    } else if glob_match_segment(pat[0], txt[0]) {
        match_segments(&pat[1..], &txt[1..], memo)
    } else {
        false
    };
    memo.insert(key, matched);
    matched
}

/// Match one `/`-free path segment: `*` any run, `?` one character,
/// `[…]` a character class.
fn glob_match_segment(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    seg_match(&p, &t, &mut HashMap::new())
}

fn seg_match(p: &[char], t: &[char], memo: &mut HashMap<(usize, usize), bool>) -> bool {
    // Cache suffix pairs so failed wildcard combinations cannot grow exponentially.
    let key = (p.len(), t.len());
    if let Some(&matched) = memo.get(&key) {
        return matched;
    }
    let matched = match p.first() {
        None => t.is_empty(),
        Some('*') => {
            // `*` matches zero characters (advance the pattern) or one
            // more (advance the text, keep the star).
            seg_match(&p[1..], t, memo) || (!t.is_empty() && seg_match(p, &t[1..], memo))
        }
        Some('?') => !t.is_empty() && seg_match(&p[1..], &t[1..], memo),
        Some('[') => match class_match(p, t, memo) {
            // `class_match` already folds in the match that follows the
            // closing `]`.
            Some(rest) => rest,
            None => {
                // Unclosed `[` is malformed; treat the bracket itself
                // as a literal rather than failing the whole pattern.
                !t.is_empty() && t[0] == '[' && seg_match(&p[1..], &t[1..], memo)
            }
        },
        Some(c) => !t.is_empty() && t[0] == *c && seg_match(&p[1..], &t[1..], memo),
    };
    memo.insert(key, matched);
    matched
}

/// Match a `[...]` class at `p[0]`. Returns `None` when the class is
/// unclosed (malformed); otherwise `Some(matched)`, where `matched`
/// already includes the match that follows the closing `]`.
fn class_match(p: &[char], t: &[char], memo: &mut HashMap<(usize, usize), bool>) -> Option<bool> {
    // `position` on `skip(1)` counts from the character after `[`,
    // so the `]` sits at index `close` once the offset is added
    // back — otherwise the slice drops the class's last character
    // (`[0-9]` would read as `0-`).
    let close = p.iter().skip(1).position(|&c| c == ']')? + 1;
    if t.is_empty() {
        return Some(false);
    }
    let raw = &p[1..close];
    let (negated, raw) = match raw.first() {
        Some('!') | Some('^') => (true, &raw[1..]),
        _ => (false, raw),
    };
    let mut hit = false;
    let mut i = 0;
    while i < raw.len() {
        if i + 2 < raw.len() && raw[i + 1] == '-' {
            // A range such as `a-z`.
            hit |= raw[i] <= t[0] && t[0] <= raw[i + 2];
            i += 3;
        } else {
            hit |= raw[i] == t[0];
            i += 1;
        }
    }
    Some(hit != negated && seg_match(&p[close + 1..], &t[1..], memo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_wildcards_visit_only_distinct_suffix_pairs() {
        let pattern: Vec<char> = format!("{}b", "*a".repeat(24)).chars().collect();
        let text: Vec<char> = "a".repeat(24).chars().collect();
        let mut memo = HashMap::new();
        assert!(!seg_match(&pattern, &text, &mut memo));
        assert!(memo.len() <= (pattern.len() + 1) * (text.len() + 1));

        let path_pattern = format!("{}b", "**/a/".repeat(16));
        let path = "a/".repeat(16);
        assert!(!glob_match(&path_pattern, &path));
    }

    #[test]
    fn a_name_pattern_matches_a_basename_at_any_depth() {
        let ex = Exclude::new("recordings");
        assert!(ex.matches("recordings", "recordings"));
        assert!(ex.matches("audio/recordings", "recordings"));
        assert!(!ex.matches("recordings/track.mp3", "track.mp3"));
    }

    #[test]
    fn a_star_pattern_matches_a_file_shape() {
        let ex = Exclude::new("*.mp3");
        assert!(ex.matches("recordings/track.mp3", "track.mp3"));
        assert!(ex.matches("track.mp3", "track.mp3"));
        assert!(!ex.matches("track.flac", "track.flac"));
        // `*` never spans `/`, so a name pattern cannot match a path.
        assert!(!ex.matches("recordings", "recordings"));
    }

    #[test]
    fn a_path_pattern_matches_the_whole_relative_path() {
        let ex = Exclude::new("state/tokensave.db");
        assert!(ex.matches("state/tokensave.db", "tokensave.db"));
        assert!(!ex.matches("other/tokensave.db", "tokensave.db"));
        // A name-scoped pattern would have matched by basename; a
        // path-scoped one must not.
        assert!(!ex.matches("state/tokensave.db.bak", "tokensave.db.bak"));
    }

    #[test]
    fn double_star_spans_segments() {
        assert!(glob_match("**/__pycache__", "a/b/__pycache__"));
        assert!(glob_match("**/__pycache__", "__pycache__"));
        assert!(glob_match("a/**/b", "a/b"));
        assert!(glob_match("a/**/b", "a/x/y/b"));
        assert!(!glob_match("a/**/b", "a/x/y/c"));
        assert!(glob_match("**", "anything/at/all"));
    }

    #[test]
    fn question_mark_and_classes_match_one_character() {
        assert!(glob_match("file?.rs", "file1.rs"));
        assert!(!glob_match("file?.rs", "file12.rs"));
        assert!(glob_match("file[0-9].rs", "file7.rs"));
        assert!(!glob_match("file[0-9].rs", "filea.rs"));
        assert!(glob_match("file[!0-9].rs", "filea.rs"));
        assert!(!glob_match("file[!0-9].rs", "file7.rs"));
    }

    #[test]
    fn a_leading_slash_is_dropped() {
        let ex = Exclude::new("/build");
        assert_eq!(ex.pattern(), "build");
        assert!(ex.matches("build", "build"));
        // Not path-scoped: the leading slash did not make it a path.
        assert!(ex.matches("deep/build", "build"));
    }

    #[test]
    fn the_exclusion_set_is_empty_and_skips() {
        let none = Excludes::new(&[]);
        assert!(none.is_empty());
        assert!(!none.skip("anything", "anything"));

        let set = Excludes::new(&[
            "recordings".to_string(),
            "*.mp3".to_string(),
            "state/tokensave.db".to_string(),
        ]);
        assert!(!set.is_empty());
        assert!(set.skip("recordings", "recordings"));
        assert!(set.skip("recordings/track.mp3", "track.mp3"));
        assert!(set.skip("state/tokensave.db", "tokensave.db"));
        assert!(!set.skip("src/main.rs", "main.rs"));
    }

    #[test]
    fn an_unclosed_class_treats_the_bracket_as_literal() {
        // Malformed input must not panic or over-match.
        assert!(!glob_match("[abc", "a"));
        assert!(glob_match("[abc", "[abc"));
    }
}
