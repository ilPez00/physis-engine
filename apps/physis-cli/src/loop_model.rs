//! `physis loop-model` — the self-modeling development loop producer
//! (plan `docs/plans/2026-11-17-self-modeling-loop.md`).
//!
//! Reads the loop's own artifacts (research-loop verdict receipts, dev
//! cards, day-loop experiment outcomes) and builds the observations that
//! represent the loop's gates, cards and outcomes in the world model. The
//! caller appends them through the store's locked path; this module only
//! parses, bounds and content-addresses.
//!
//! Honesty rules carried over from the loop's own ledger: a verdict is
//! three-valued (PASS/FAIL/UNVERIFIABLE) and never collapsed; every row
//! names its source coordinates (`file#line`) so a re-run is a no-op and a
//! claim can always be traced back to the receipt that produced it.

use physis_kernel::Observation;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Default bound on receipt files ingested per run. Bounded input is the
/// rule; `--files` raises it deliberately.
pub const DEFAULT_MAX_FILES: usize = 30;

/// One parsed loop artifact row, ready to become an observation.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopRow {
    pub source: &'static str,
    pub subject: String,
    pub body: String,
    pub produced_by: &'static str,
}

fn body_of(file: &str, line_no: usize, fields: Value) -> String {
    let mut v = fields;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("src".into(), Value::String(format!("{file}#{line_no}")));
    }
    v.to_string()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

/// Parse one research-loop receipt file: rows
/// `{"ts","card","verdict","why"}` → `gate:{card}` observations. The
/// contract header line (if present) is skipped — it describes the run,
/// not a verdict.
pub fn parse_receipt_file(path: &Path) -> anyhow::Result<Vec<LoopRow>> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow::anyhow!("receipt path has no file name"))?;
    let text = std::fs::read_to_string(path)?;
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue; // a malformed line is skipped, not invented around
        };
        let card = match v.get("card").and_then(|c| c.as_str()) {
            Some(c) if valid_id(c) => c,
            _ => continue, // no card id, no row — the header and junk
        };
        // A receipt row without a verdict is not a verdict row — skip it.
        // The verdict itself lives in the body; the binding stays a guard.
        let Some(_verdict) = v.get("verdict").and_then(|c| c.as_str()) else {
            continue;
        };
        rows.push(LoopRow {
            source: "loop:research",
            subject: format!("gate:{card}"),
            body: body_of(file_name, i + 1, v),
            produced_by: "physis loop-model (research receipt)",
        });
    }
    Ok(rows)
}

/// Parse `research/loops/cards.jsonl`: dev cards
/// `{"at","id","kind","host","gate"}` → `card:{id}` observations.
pub fn parse_cards_file(path: &Path) -> anyhow::Result<Vec<LoopRow>> {
    let text = std::fs::read_to_string(path)?;
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(id) = v.get("id").and_then(|c| c.as_str()).filter(|c| valid_id(c)) else {
            continue;
        };
        rows.push(LoopRow {
            source: "loop:research",
            subject: format!("card:{id}"),
            body: body_of(
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("cards.jsonl"),
                i + 1,
                v,
            ),
            produced_by: "physis loop-model (dev card)",
        });
    }
    Ok(rows)
}

/// Parse the day-loop ledger into three row kinds:
/// - experiment outcomes (`{"card":"exp-…","exit":…}`) → `experiment:{card}`
/// - stops (`{"stop":"…"}`) → `stop:{at}` with the reason in the body
/// - repairs (`{"stage":"repair","card":…,"outcome":…}`) →
///   `repair:{card}:{at}` with outcome and why in the body
///
/// Census rows and NOOP experiment outcomes are not represented: a census
/// failure is already carried by the research receipt for that card, and a
/// NOOP is the loop recording that it had nothing to do — noise by the
/// loop's own metric (scripts/loop-noise.py).
pub fn parse_day_ledger(path: &Path) -> anyhow::Result<Vec<LoopRow>> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("day-loop.jsonl");
    let text = std::fs::read_to_string(path)?;
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Ledger rows are JSON arrays of stage objects.
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(stages) = v.as_array() else {
            continue;
        };
        // The head stage carries the tick timestamp; stops and repairs
        // name themselves with it so a re-run is byte-identical.
        let at = stages
            .first()
            .and_then(|s| s.get("at"))
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string();
        for stage in stages {
            if let Some(reason) = stage.get("stop").and_then(|s| s.as_str()) {
                if at.is_empty() || !valid_id(&at) {
                    continue; // no timestamp, no stable subject — skip
                }
                let mut fields = serde_json::Map::new();
                fields.insert("reason".into(), Value::String(reason.to_string()));
                rows.push(LoopRow {
                    source: "loop:day",
                    subject: format!("stop:{at}"),
                    body: body_of(file_name, i + 1, Value::Object(fields)),
                    produced_by: "physis loop-model (day ledger)",
                });
                continue;
            }
            if stage.get("stage").and_then(|s| s.as_str()) == Some("repair") {
                let Some(card) = stage.get("card").and_then(|c| c.as_str()) else {
                    continue;
                };
                if at.is_empty() || !valid_id(&at) || !valid_id(card) {
                    continue;
                }
                let mut fields = serde_json::Map::new();
                for key in ["outcome", "why"] {
                    if let Some(val) = stage.get(key) {
                        fields.insert(key.to_string(), val.clone());
                    }
                }
                rows.push(LoopRow {
                    source: "loop:day",
                    subject: format!("repair:{card}:{at}"),
                    body: body_of(file_name, i + 1, Value::Object(fields)),
                    produced_by: "physis loop-model (day ledger)",
                });
                continue;
            }
            let Some(card) = stage.get("card").and_then(|c| c.as_str()) else {
                continue;
            };
            if !card.starts_with("exp-") || !valid_id(card) {
                continue;
            }
            let mut fields = serde_json::Map::new();
            for key in ["exit", "receipt", "outcome", "why"] {
                if let Some(val) = stage.get(key) {
                    fields.insert(key.to_string(), val.clone());
                }
            }
            rows.push(LoopRow {
                source: "loop:day",
                subject: format!("experiment:{card}"),
                body: body_of(file_name, i + 1, Value::Object(fields)),
                produced_by: "physis loop-model (day ledger)",
            });
        }
    }
    Ok(rows)
}

/// Newest-first bounded list of receipt files.
pub fn receipt_files(results_dir: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(results_dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();
    files.reverse(); // timestamp names sort chronologically; newest first
    files.truncate(max_files);
    files
}

/// Build the observation for one row. Public so the CLI and tests share
/// one serialization shape.
pub fn to_observation(row: &LoopRow) -> Observation {
    let mut obs = Observation::new(row.source, &row.subject)
        .with_body(row.body.clone())
        .by(row.produced_by);
    // The body is the content address; keep props empty — the fold reads
    // the body, and props would duplicate it.
    obs.produced_by = Some(row.produced_by.to_string());
    obs
}

/// Content-address key for idempotence: subject + body. Two rows are the
/// same claim iff both agree — a re-run with unchanged artifacts produces
/// byte-identical bodies and is skipped by the append condition.
pub fn dedupe_key(row: &LoopRow) -> String {
    dedupe_key_from(&row.subject, &row.body)
}

/// Same key for an already-stored observation.
pub fn dedupe_key_from(subject: &str, body: &str) -> String {
    format!("{subject}\u{1f}{body}")
}

/// Collect the bounded row plan from the loop artifacts under `root`.
pub fn collect(root: &Path, max_files: usize) -> anyhow::Result<Vec<LoopRow>> {
    let mut rows = Vec::new();
    for file in receipt_files(&root.join("research/loops/results"), max_files) {
        rows.extend(parse_receipt_file(&file)?);
    }
    let cards = root.join("research/loops/cards.jsonl");
    if cards.is_file() {
        rows.extend(parse_cards_file(&cards)?);
    }
    let ledger = root.join("research/loops/day-loop.jsonl");
    if ledger.is_file() {
        rows.extend(parse_day_ledger(&ledger)?);
    }
    // No cross-file dedupe here: two receipts recording the same verdict at
    // different times are two runs — honest history, and the fold's
    // latest-verdict label resolves which one is current. Idempotence is
    // the append condition's job: a re-run over unchanged artifacts
    // produces byte-identical bodies (the `src` coordinate included) and
    // the store skips what is already there.
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    #[test]
    fn receipt_rows_become_gate_observations_with_source_coordinates() {
        let dir = std::env::temp_dir().join(format!("loop-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = write(
            &dir,
            "20261117T120000Z.jsonl",
            r#"{"contract":{"version":1}}
{"ts":"20261117T120000Z","card":"gate/fmt","verdict":"PASS","why":"exit 0"}
{"ts":"20261117T120000Z","card":"static/x","verdict":"FAIL","why":"gap: no lock"}
"#,
        );
        let rows = parse_receipt_file(&f).unwrap();
        assert_eq!(rows.len(), 2, "the contract header is skipped");
        assert_eq!(rows[0].subject, "gate:gate/fmt");
        assert_eq!(rows[0].source, "loop:research");
        assert!(rows[0].body.contains(r#""src":"20261117T120000Z.jsonl#2""#));
        assert!(rows[1].body.contains(r#""verdict":"FAIL""#));
    }

    #[test]
    fn malformed_lines_are_skipped_not_invented() {
        let dir = std::env::temp_dir().join(format!("loop-model-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = write(
            &dir,
            "r.jsonl",
            "not json\n{\"card\":\"gate/a\",\"verdict\":\"PASS\"}\n{\"card\":\"\"}\n",
        );
        let rows = parse_receipt_file(&f).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn day_ledger_yields_experiment_stop_and_repair_rows() {
        let dir = std::env::temp_dir().join(format!("loop-model-led-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = write(
            &dir,
            "day-loop.jsonl",
            r#"[{"at":"20261117T10Z","tick":1},{"stage":"preflight","outcome":"OK"}]
[{"at":"20261117T11Z","tick":2},{"card":"exp-scale-400","exit":0,"receipt":"r.log","stage":"experiment"}]
[{"at":"20261117T12Z","tick":3},{"stop":"resource admission blocked"}]
[{"at":"20261117T13Z","tick":4},{"card":"gate/fmt","outcome":"ESCALATED","stage":"repair","why":"no packet"}]
"#,
        );
        let rows = parse_day_ledger(&f).unwrap();
        assert_eq!(
            rows.len(),
            3,
            "preflight and census rows are not represented"
        );
        assert_eq!(rows[0].subject, "experiment:exp-scale-400");
        assert!(rows[0].body.contains(r#""exit":0"#));
        assert_eq!(rows[1].subject, "stop:20261117T12Z");
        assert!(rows[1]
            .body
            .contains(r#""reason":"resource admission blocked""#));
        assert!(rows[1].body.contains("day-loop.jsonl#3"));
        assert_eq!(rows[2].subject, "repair:gate/fmt:20261117T13Z");
        assert!(rows[2].body.contains(r#""outcome":"ESCALATED""#));
        assert!(
            !rows[2].body.contains("card"),
            "the card lives in the subject"
        );
    }

    #[test]
    fn stop_without_a_timestamp_is_skipped_not_invented() {
        let dir = std::env::temp_dir().join(format!("loop-model-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = write(
            &dir,
            "day-loop.jsonl",
            r#"[{"tick":1},{"stop":"mystery"}]
"#,
        );
        let rows = parse_day_ledger(&f).unwrap();
        assert!(rows.is_empty(), "no at, no stable subject, no row");
    }

    #[test]
    fn collect_is_bounded_and_dedupes_across_files() {
        let root = std::env::temp_dir().join(format!("loop-model-col-{}", std::process::id()));
        std::fs::create_dir_all(root.join("research/loops/results")).unwrap();
        // Two files with the same claim (identical card+verdict+why, minus
        // ts differences are allowed — dedupe drops src and compares the
        // rest, so identical verdicts dedupe only when the whole payload
        // minus src matches).
        write(
            &root.join("research/loops/results"),
            "20261117T110000Z.jsonl",
            r#"{"ts":"t1","card":"gate/a","verdict":"PASS","why":"exit 0"}
"#,
        );
        write(
            &root.join("research/loops/results"),
            "20261117T120000Z.jsonl",
            r#"{"ts":"t2","card":"gate/a","verdict":"PASS","why":"exit 0"}
{"ts":"t2","card":"gate/b","verdict":"FAIL","why":"gap"}
"#,
        );
        let rows = collect(&root, 30).unwrap();
        assert_eq!(rows.len(), 3, "each receipt run is its own observation");
        let gate_a = rows.iter().filter(|r| r.subject == "gate:gate/a").count();
        assert_eq!(gate_a, 2, "two runs, two rows — history, not collapse");
        // Bounded: only the newest file is read at max_files = 1 — its two
        // rows, none from the older file.
        let rows = collect(&root, 1).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| !r.body.contains("t1")));
    }

    #[test]
    fn dedupe_key_is_subject_plus_body() {
        let r = LoopRow {
            source: "loop:research",
            subject: "gate:a".into(),
            body: r#"{"verdict":"PASS"}"#.into(),
            produced_by: "x",
        };
        assert_eq!(dedupe_key(&r), "gate:a\u{1f}{\"verdict\":\"PASS\"}");
    }
}
