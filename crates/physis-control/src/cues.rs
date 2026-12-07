//! Cue-triggered delivery over the loop ledgers.
//!
//! The evidence is already stored; this module delivers it at the moment a
//! trigger matches, deterministically and without a model call:
//!
//! | trigger | delivered |
//! |---|---|
//! | `failure` | matching repair packet + newest matching FAIL rows |
//! | `resume` | queue, gates, receipt, blockers, last events |
//! | `path` | invariants, repair packets, FAIL rows and the last fix for a file |
//! | `release` | version, newest tags, last release note, recorded constraints |

use std::path::Path;

use serde::Serialize;

use crate::build_status;

#[derive(Debug, Clone, Serialize)]
pub struct Cue {
    pub kind: String,
    pub id: String,
    pub text: String,
}

const MAX_TEXT: usize = 1200;

fn clip(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

fn contains(haystack: &str, needle: &str) -> bool {
    needle.is_empty()
        || haystack
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
}

/// Words that appear in almost every failure. Matching on them alone would be
/// noise, so they are not evidence of the same failure.
const COMMON: &[&str] = &[
    "error", "errors", "failed", "failure", "fails", "panic", "panicked", "exit", "code", "with",
    "from", "that", "this", "have", "does", "into", "when", "then", "must",
];

/// Tokens worth matching: four characters or more, lowercased, deduplicated.
fn needle_tokens(needle: &str) -> Vec<String> {
    let mut tokens: Vec<String> = needle
        .split(|c: char| !c.is_alphanumeric() && c != '/' && c != '-' && c != '_')
        .filter(|token| token.chars().count() >= 4)
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| !COMMON.contains(&token.as_str()))
        .collect();
    tokens.sort_unstable();
    tokens.dedup();
    tokens
}

/// Enough shared tokens to call it the same failure: one when the needle is a
/// single token (a gate id), two otherwise. A real error message is a sentence
/// that never appears in a packet verbatim, so requiring the whole string made
/// this matcher fire only on copy-paste — measured, and fixed here.
fn is_related(haystack: &str, tokens: &[String], needle: &str) -> bool {
    if tokens.is_empty() {
        return contains(haystack, needle);
    }
    let lower = haystack.to_ascii_lowercase();
    let hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
    hits > usize::from(tokens.len() > 1)
}

/// Repair packets and the newest receipt's FAIL rows that match `needle`.
pub fn failure(root: &Path, needle: &str, limit: usize) -> Vec<Cue> {
    let needle = needle.trim();
    let tokens = needle_tokens(needle);
    let mut cues = Vec::new();

    let repair = root.join("research/loops/repair");
    if let Ok(entries) = std::fs::read_dir(&repair) {
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        paths.sort();
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("repair")
                .to_string();
            if is_related(&format!("{id} {text}"), &tokens, needle) {
                cues.push(Cue {
                    kind: "repair".into(),
                    id,
                    text: clip(&text, MAX_TEXT),
                });
                if cues.len() >= limit {
                    return cues;
                }
            }
        }
    }

    let status = build_status(root, 0);
    for failure in &status.failures {
        if is_related(
            &format!("{} {}", failure.card, failure.why),
            &tokens,
            needle,
        ) {
            cues.push(Cue {
                kind: "failure".into(),
                id: failure.card.clone(),
                text: clip(&failure.why, 400),
            });
            if cues.len() >= limit {
                return cues;
            }
        }
    }
    cues
}

/// Reconstruct state from persisted evidence: queue, receipt, blockers, events.
pub fn resume(root: &Path, limit: usize) -> Vec<Cue> {
    let status = build_status(root, 5);
    let mut cues = Vec::new();
    cues.push(Cue {
        kind: "resume".into(),
        id: status.root.clone(),
        text: format!(
            "queue {} · {} pass / {} fail / {} unverifiable · receipt {} · blockers {}",
            status.queue.total,
            status.verdicts.pass,
            status.verdicts.fail,
            status.verdicts.unverifiable,
            status.receipt.as_deref().unwrap_or("(none)"),
            if status.blockers.is_empty() {
                "none".to_string()
            } else {
                status.blockers.join(", ")
            },
        ),
    });
    for event in &status.events {
        let text = format!(
            "{} {}{}",
            event.stage,
            event.outcome,
            event
                .why
                .as_deref()
                .map(|why| format!(" — {why}"))
                .unwrap_or_default()
        );
        cues.push(Cue {
            kind: "event".into(),
            id: event.tick.map(|t| format!("t{t}")).unwrap_or_default(),
            text: clip(&text, 300),
        });
        if cues.len() >= limit {
            break;
        }
    }
    cues
}

/// Known invariants and the last verified repair for one file path.
///
/// Evidence order: lines of docs/plans that state an invariant about the path,
/// matching repair packets, matching FAIL rows, then the newest `fix`/`repair`
/// commits that touched it (git, read-only). Bounded; a missing git is silent.
pub fn path(root: &Path, needle: &str, limit: usize) -> Vec<Cue> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut cues = Vec::new();

    for dir in ["docs/plans", "docs"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        paths.sort();
        for file in paths {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            for line in text.lines() {
                let l = line.trim();
                if l.len() > 20
                    && contains(l, needle)
                    && (contains(l, "invariant")
                        || contains(l, "never")
                        || contains(l, "must")
                        || contains(l, "read-only"))
                {
                    cues.push(Cue {
                        kind: "invariant".into(),
                        id: file
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("doc")
                            .to_string(),
                        text: clip(l, 400),
                    });
                    if cues.len() >= limit {
                        return cues;
                    }
                }
            }
        }
    }

    // Repair packets and FAIL rows are the same evidence `failure` uses.
    for cue in failure(root, needle, limit).into_iter().take(limit / 2) {
        cues.push(cue);
        if cues.len() >= limit {
            return cues;
        }
    }

    let log = std::process::Command::new("git")
        .args([
            "-C",
            &root.display().to_string(),
            "log",
            "-n",
            "2",
            "--format=%h %s",
            "--",
            needle,
        ])
        .output();
    if let Ok(out) = log {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if line.trim().is_empty() {
                continue;
            }
            cues.push(Cue {
                kind: "repair-commit".into(),
                id: line.split_whitespace().next().unwrap_or("").to_string(),
                text: clip(line, 200),
            });
            if cues.len() >= limit {
                break;
            }
        }
    }
    cues
}

/// What a release must respect: version, newest tags, last release note, and
/// the constraint lines the repo records.
pub fn release(root: &Path, limit: usize) -> Vec<Cue> {
    let mut cues = Vec::new();

    if let Ok(manifest) = std::fs::read_to_string(root.join("Cargo.toml")) {
        let mut in_workspace = false;
        for line in manifest.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_workspace = l == "[workspace.package]";
                continue;
            }
            if in_workspace && l.starts_with("version") {
                cues.push(Cue {
                    kind: "version".into(),
                    id: "Cargo.toml".into(),
                    text: l.to_string(),
                });
                break;
            }
        }
    }

    let tags = std::process::Command::new("git")
        .args([
            "-C",
            &root.display().to_string(),
            "tag",
            "--sort=-creatordate",
        ])
        .output();
    if let Ok(out) = tags {
        for tag in String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(3)
        {
            cues.push(Cue {
                kind: "tag".into(),
                id: tag.trim().to_string(),
                text: format!("newest tag: {}", tag.trim()),
            });
        }
    }

    let notes = root.join("docs/releases");
    if let Ok(entries) = std::fs::read_dir(&notes) {
        let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        if let Some(newest) = files.last() {
            if let Ok(text) = std::fs::read_to_string(newest) {
                cues.push(Cue {
                    kind: "release-note".into(),
                    id: newest
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("note")
                        .to_string(),
                    text: clip(&text.lines().take(12).collect::<Vec<_>>().join("\n"), 700),
                });
            }
        }
    }

    for doc in ["AGENTS.md", "docs/PHYSIS_CONTROL.md"] {
        let Ok(text) = std::fs::read_to_string(root.join(doc)) else {
            continue;
        };
        for line in text.lines() {
            let l = line.trim();
            let constrainty = contains(l, "never")
                || contains(l, "must")
                || contains(l, "gate")
                || contains(l, "do not");
            if l.len() > 20 && constrainty && contains(l, "release") {
                cues.push(Cue {
                    kind: "constraint".into(),
                    id: doc.to_string(),
                    text: clip(l, 400),
                });
                if cues.len() >= limit {
                    return cues;
                }
            }
        }
    }
    cues
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, body).expect("write");
    }

    #[test]
    fn failure_returns_the_packet_and_the_matching_receipt_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/repair/gate-fmt.md",
            "---\nid: gate-fmt\nstatus: todo\n---\nrun cargo fmt\n",
        );
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"FAIL\",\"why\":\"gate/fmt red\"}\n",
        );
        let cues = failure(dir.path(), "gate", 5);
        assert!(cues.iter().any(|cue| cue.kind == "repair"));
        assert!(cues
            .iter()
            .any(|cue| cue.kind == "failure" && cue.text.contains("gate/fmt red")));
    }

    #[test]
    fn a_sentence_from_a_real_error_matches_by_shared_tokens() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/repair/gate-fmt.md",
            "---\nid: gate-fmt\n---\nCommand that must exit 0: `cargo fmt --check`\nrun rustfmt on the changed file\n",
        );
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"gate-fmt\",\"verdict\":\"FAIL\",\"why\":\"cargo fmt --check reported diffs\"}\n",
        );
        // The whole sentence appears in no file; shared tokens are enough.
        let cues = failure(
            dir.path(),
            "error: cargo fmt --check reported diffs in engine.rs",
            5,
        );
        assert!(cues.iter().any(|c| c.kind == "repair"), "{cues:?}");
    }

    #[test]
    fn an_unrelated_error_stays_silent() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/repair/gate-fmt.md",
            "---\nid: gate-fmt\n---\nrun rustfmt on the changed file\n",
        );
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"gate-fmt\",\"verdict\":\"FAIL\",\"why\":\"cargo fmt --check reported diffs\"}\n",
        );
        let cues = failure(
            dir.path(),
            "error: ECONNREFUSED connecting to 127.0.0.1:8080",
            5,
        );
        assert!(cues.is_empty(), "{cues:?}");
    }

    #[test]
    fn one_shared_generic_token_is_not_enough() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/repair/gate-lint.md",
            "---\nid: gate-lint\n---\nCommand that must exit 0: `cargo clippy`\n",
        );
        // "gate" is the only shared token and it is on every repair packet.
        let cues = failure(dir.path(), "error: gate timed out at 30s", 5);
        assert!(cues.is_empty(), "{cues:?}");
    }

    #[test]
    fn one_token_still_matches_an_id_exactly() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/repair/gate-fmt.md",
            "---\nid: gate-fmt\n---\nrun rustfmt\n",
        );
        let cues = failure(dir.path(), "gate-fmt", 5);
        assert_eq!(cues.len(), 1, "{cues:?}");
    }

    #[test]
    fn resume_reconstructs_queue_and_receipt() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/queue.tsv",
            "dev-x\tdev\tdone\t600\tcargo test\n",
        );
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"PASS\"}\n",
        );
        let cues = resume(dir.path(), 3);
        assert_eq!(cues[0].kind, "resume");
        assert!(cues[0].text.contains("queue 1"));
        assert!(cues[0].text.contains("1 pass"));
    }

    #[test]
    fn path_delivers_the_invariant_and_the_repair_packet() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "docs/plans/p.md",
            "## engine.rs\n\nengine.rs invariant: never write the store outside act.\n",
        );
        write(
            dir.path(),
            "research/loops/repair/engine-rs.md",
            "---\nid: engine-rs\n---\nengine.rs: rerun the invariant gate\n",
        );
        let cues = path(dir.path(), "engine.rs", 6);
        assert!(
            cues.iter()
                .any(|cue| cue.kind == "invariant" && cue.text.contains("never write")),
            "{cues:?}"
        );
        assert!(cues.iter().any(|cue| cue.kind == "repair"), "{cues:?}");
    }

    #[test]
    fn release_delivers_version_tags_and_constraints() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "Cargo.toml",
            "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.9.1\"\n",
        );
        write(
            dir.path(),
            "docs/releases/2026-01-01-1.9.0.md",
            "# 1.9.0\n\n- shipped the cockpit\n",
        );
        write(
            dir.path(),
            "AGENTS.md",
            "A release must never be tagged before the gate is green.\n",
        );
        let cues = release(dir.path(), 8);
        assert!(
            cues.iter()
                .any(|cue| cue.kind == "version" && cue.text.contains("1.9.1")),
            "{cues:?}"
        );
        assert!(
            cues.iter().any(|cue| cue.kind == "release-note"),
            "{cues:?}"
        );
        assert!(
            cues.iter()
                .any(|cue| cue.kind == "constraint" && cue.text.contains("never be tagged")),
            "{cues:?}"
        );
    }
}
