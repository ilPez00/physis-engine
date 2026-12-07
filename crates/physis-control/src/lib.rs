//! Read-only projection over the loop's persisted ledgers.
//!
//! One source of truth for both renderers (`physis control` CLI and the HUD's
//! Control tab). It adds no scheduler, runtime or storage: it reads what the
//! day-loop, the queue and the receipts already wrote.
//!
//! The one rule it must never break: a queue `done` is not evidence `PASS`.
//! Verdicts keep their three values (PASS / FAIL / UNVERIFIABLE) and are never
//! folded together.
//!
//! Plan: `docs/plans/2026-11-20-physis-control-p0.md`.

pub mod aoe;
pub mod aos;
pub mod brief;
pub mod cues;
pub mod explain;
pub mod lab;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The loop's ledgers live under one root; every reader takes this directory so
/// the model is testable without a live repo.
fn loops_dir(root: &Path) -> PathBuf {
    root.join("research/loops")
}

pub(crate) struct QueueEntry {
    id: String,
    kind: String,
    status: String,
    gate: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FleetRow {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub gate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Fleet {
    pub root: String,
    pub rows: Vec<FleetRow>,
    pub malformed: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct QueueCounts {
    pub total: usize,
    pub running: usize,
    pub todo: usize,
    pub done: usize,
    pub blocked: usize,
    pub other: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct VerdictCounts {
    pub pass: usize,
    pub fail: usize,
    pub unverifiable: usize,
    pub other: usize,
}

/// One failing gate verdict from the newest receipt, with its decisive line.
/// A count says a gate failed; this says why.
#[derive(Debug, Clone, Serialize)]
pub struct FailureRow {
    pub card: String,
    pub why: String,
}

/// Failures kept per projection; the newest receipt can hold hundreds of rows.
const MAX_FAILURES: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct EventRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick: Option<u64>,
    pub stage: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Status {
    pub root: String,
    pub queue: QueueCounts,
    pub verdicts: VerdictCounts,
    pub failures: Vec<FailureRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    pub blockers: Vec<String>,
    pub events: Vec<EventRow>,
    pub malformed: usize,
}

struct CardAudit {
    at: Option<String>,
    host: Option<String>,
    pid: Option<u64>,
}

/// `queue.tsv` is the authority for lifecycle status. Columns:
/// `id kind status timeout_secs gate command`. Malformed lines are skipped and
/// counted, never raised.
fn read_queue(loops: &Path) -> (Vec<QueueEntry>, usize) {
    read_queue_at(&loops.join("experiments/queue.tsv"))
}

/// Parse any card table with the queue's six-column shape. Used by both the
/// main queue and the Lab's experiment queue.
pub(crate) fn read_queue_at(path: &Path) -> (Vec<QueueEntry>, usize) {
    let mut rows = Vec::new();
    let mut malformed = 0;
    let Ok(text) = std::fs::read_to_string(path) else {
        return (rows, malformed);
    };
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let id = cols.next().unwrap_or("").trim();
        let kind = cols.next().unwrap_or("").trim();
        let status = cols.next().unwrap_or("").trim();
        if id.is_empty() || kind.is_empty() || status.is_empty() {
            malformed += 1;
            continue;
        }
        // Remaining columns are `timeout_secs gate command`; skip timeout, take gate.
        let gate = cols.nth(1).unwrap_or("").trim().to_string();
        rows.push(QueueEntry {
            id: id.to_string(),
            kind: kind.to_string(),
            status: status.to_string(),
            gate,
        });
    }
    (rows, malformed)
}

/// `cards.jsonl` is the admission audit, not the status authority.
fn read_cards(loops: &Path) -> BTreeMap<String, CardAudit> {
    let mut map = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(loops.join("cards.jsonl")) else {
        return map;
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
            continue;
        };
        map.insert(
            id.to_string(),
            CardAudit {
                at: v.get("at").and_then(|x| x.as_str()).map(str::to_string),
                host: v.get("host").and_then(|x| x.as_str()).map(str::to_string),
                pid: v.get("pid").and_then(|x| x.as_u64()),
            },
        );
    }
    map
}

/// Each ledger line is a JSON array of stage objects per tick; a lone object is
/// accepted too. `tick` is carried from the element that has it.
fn read_dayloop(loops: &Path) -> Vec<EventRow> {
    let mut out = Vec::new();
    let Ok(text) = std::fs::read_to_string(loops.join("day-loop.jsonl")) else {
        return out;
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let items: Vec<&serde_json::Value> = match v.as_array() {
            Some(a) => a.iter().collect(),
            None => vec![&v],
        };
        let mut tick = None;
        let mut stages = Vec::new();
        for item in items {
            if let Some(t) = item.get("tick").and_then(|x| x.as_u64()) {
                tick = Some(t);
            }
            if let Some(stage) = item.get("stage").and_then(|x| x.as_str()) {
                stages.push((stage.to_string(), item));
            }
        }
        for (stage, item) in stages {
            out.push(EventRow {
                tick,
                stage,
                outcome: item
                    .get("outcome")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                why: item.get("why").and_then(|x| x.as_str()).map(str::to_string),
            });
        }
    }
    out
}

/// Newest top-level `results/*.jsonl` with a verdict, within 20 recent files.
fn read_newest_results(loops: &Path) -> (Option<String>, VerdictCounts, Vec<FailureRow>, usize) {
    let dir = loops.join("results");
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            files.push((modified, path));
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));

    // A cycle file can be newer than the run receipt and carry only a contract
    // header. Take the newest file that actually has verdicts; keep the newest
    // as the fallback so an empty run is still reported by name. This is a
    // snapshot, not a search of the whole history.
    let mut fallback = None;
    for (_, path) in files.into_iter().take(20) {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string);
        let (counts, failures, malformed) = parse_results(&path);
        let total = counts.pass + counts.fail + counts.unverifiable + counts.other;
        if total > 0 {
            return (name, counts, failures, malformed);
        }
        if fallback.is_none() {
            fallback = Some((name, counts, failures, malformed));
        }
    }
    fallback.unwrap_or((None, VerdictCounts::default(), Vec::new(), 0))
}

fn parse_results(path: &Path) -> (VerdictCounts, Vec<FailureRow>, usize) {
    let mut counts = VerdictCounts::default();
    let mut failures = Vec::new();
    let mut malformed = 0;
    let Ok(text) = std::fs::read_to_string(path) else {
        return (counts, failures, 0);
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            malformed += 1;
            continue;
        };
        match v.get("verdict").and_then(|x| x.as_str()) {
            Some("PASS") => counts.pass += 1,
            Some("FAIL") => {
                counts.fail += 1;
                if failures.len() < MAX_FAILURES {
                    failures.push(FailureRow {
                        card: v
                            .get("card")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        why: v
                            .get("why")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
            Some("UNVERIFIABLE") => counts.unverifiable += 1,
            Some(_) => counts.other += 1,
            None => {}
        }
    }
    (counts, failures, malformed)
}

/// Repair packets are blockers unless their frontmatter says `status: done`.
fn read_blockers(loops: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(loops.join("repair")) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (id, status) = frontmatter_id_status(&text);
        let done = status
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case("done"))
            .unwrap_or(false);
        if done {
            continue;
        }
        let id = id.or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        });
        if let Some(id) = id {
            out.push(id);
        }
    }
    out
}

fn frontmatter_id_status(text: &str) -> (Option<String>, Option<String>) {
    let mut id = None;
    let mut status = None;
    let mut opened = false;
    let mut in_frontmatter = false;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim() == "---" {
            if !opened {
                opened = true;
                in_frontmatter = true;
                continue;
            }
            break;
        }
        if !in_frontmatter {
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("id:") {
            id = Some(v.trim().to_string());
        }
        if let Some(v) = trimmed.strip_prefix("status:") {
            status = Some(v.trim().to_string());
        }
    }
    (id, status)
}

pub(crate) fn count_queue(rows: &[QueueEntry]) -> QueueCounts {
    let mut counts = QueueCounts {
        total: rows.len(),
        ..Default::default()
    };
    for row in rows {
        match row.status.to_ascii_lowercase().as_str() {
            "running" => counts.running += 1,
            "todo" => counts.todo += 1,
            "done" => counts.done += 1,
            "blocked" | "block" => counts.blocked += 1,
            _ => counts.other += 1,
        }
    }
    counts
}

pub fn build_status(root: &Path, tail: usize) -> Status {
    let loops = loops_dir(root);
    let (queue_rows, queue_malformed) = read_queue(&loops);
    let (receipt, verdicts, failures, results_malformed) = read_newest_results(&loops);
    let mut events = read_dayloop(&loops);
    if tail > 0 && events.len() > tail {
        events = events.split_off(events.len() - tail);
    }
    let mut blockers = read_blockers(&loops);
    for row in &queue_rows {
        if matches!(
            row.status.to_ascii_lowercase().as_str(),
            "blocked" | "block"
        ) {
            blockers.push(row.id.clone());
        }
    }
    blockers.sort();
    blockers.dedup();
    Status {
        root: root.display().to_string(),
        queue: count_queue(&queue_rows),
        verdicts,
        failures,
        receipt,
        blockers,
        events,
        malformed: queue_malformed + results_malformed,
    }
}

pub fn build_fleet(root: &Path) -> Fleet {
    let loops = loops_dir(root);
    let (rows, malformed) = read_queue(&loops);
    let audit = read_cards(&loops);
    let rows = rows
        .into_iter()
        .map(|row| {
            let a = audit.get(&row.id);
            FleetRow {
                id: row.id,
                kind: row.kind,
                status: row.status,
                gate: row.gate,
                host: a.and_then(|x| x.host.clone()),
                pid: a.and_then(|x| x.pid),
                at: a.and_then(|x| x.at.clone()),
            }
        })
        .collect();
    Fleet {
        root: root.display().to_string(),
        rows,
        malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fixture root with the loop layout the readers expect.
    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("parent");
            }
            fs::write(&path, body).expect("write fixture");
        }
        dir
    }

    #[test]
    fn reconstructs_dayloop_ticks_in_order() {
        let body = concat!(
            "[{\"at\":\"20261120T051045Z\",\"tick\":3},{\"stage\":\"census\",\"fail_cards\":[]},",
            "{\"stage\":\"experiment\",\"outcome\":\"NOOP\",\"why\":\"queue empty\"},",
            "{\"stage\":\"plan\",\"outcome\":\"PROPOSED\",\"candidates\":1}]\n",
            "[{\"at\":\"20261120T051059Z\",\"tick\":4},{\"stage\":\"census\",\"fail_cards\":[]}]\n",
        );
        let dir = fixture(&[("research/loops/day-loop.jsonl", body)]);
        let status = build_status(dir.path(), 10);
        let rows: Vec<(&str, &str, Option<u64>)> = status
            .events
            .iter()
            .map(|e| (e.stage.as_str(), e.outcome.as_str(), e.tick))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("census", "", Some(3)),
                ("experiment", "NOOP", Some(3)),
                ("plan", "PROPOSED", Some(3)),
                ("census", "", Some(4)),
            ]
        );
        assert_eq!(status.events[1].why.as_deref(), Some("queue empty"));
    }

    #[test]
    fn unverifiable_is_never_folded_into_pass() {
        let results = concat!(
            "{\"contract\":{\"version\":1}}\n",
            "{\"ts\":\"1\",\"card\":\"a\",\"verdict\":\"PASS\",\"why\":\"ok\"}\n",
            "{\"ts\":\"1\",\"card\":\"b\",\"verdict\":\"PASS\",\"why\":\"ok\"}\n",
            "{\"ts\":\"1\",\"card\":\"c\",\"verdict\":\"FAIL\",\"why\":\"red\"}\n",
            "{\"ts\":\"1\",\"card\":\"d\",\"verdict\":\"UNVERIFIABLE\",\"why\":\"no binary\"}\n",
        );
        let dir = fixture(&[("research/loops/results/newest.jsonl", results)]);
        let status = build_status(dir.path(), 0);
        assert_eq!(status.verdicts.pass, 2);
        assert_eq!(status.verdicts.fail, 1);
        assert_eq!(status.verdicts.unverifiable, 1);
        // The decisive line is kept; the UNVERIFIABLE row is not a failure.
        assert_eq!(status.failures.len(), 1);
        assert_eq!(status.failures[0].card, "c");
        assert_eq!(status.failures[0].why, "red");
    }

    fn set_mtime(path: &std::path::Path, secs: u64) {
        let file = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open");
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .expect("set mtime");
    }

    #[test]
    fn a_newer_contract_only_receipt_does_not_hide_verdicts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let results = dir.path().join("research/loops/results");
        std::fs::create_dir_all(&results).expect("mkdir");
        let newest = results.join("newest.jsonl");
        let older = results.join("older.jsonl");
        std::fs::write(&newest, "{\"contract\":{\"version\":1}}\n").expect("write");
        std::fs::write(&older, "{\"card\":\"a\",\"verdict\":\"PASS\"}\n").expect("write");
        set_mtime(&newest, 200);
        set_mtime(&older, 100);
        let status = build_status(dir.path(), 0);
        assert_eq!(status.receipt.as_deref(), Some("older.jsonl"));
        assert_eq!(status.verdicts.pass, 1);
    }

    #[test]
    fn queue_done_without_a_pass_receipt_is_not_evidence() {
        let queue = "dev-x\tdev\tdone\t600\tcargo test\n";
        let dir = fixture(&[
            ("research/loops/experiments/queue.tsv", queue),
            (
                "research/loops/results/r.jsonl",
                "{\"card\":\"dev-y\",\"verdict\":\"FAIL\"}\n",
            ),
        ]);
        let status = build_status(dir.path(), 0);
        assert_eq!(status.queue.done, 1);
        assert_eq!(status.verdicts.pass, 0);
        assert_eq!(status.verdicts.fail, 1);
    }

    #[test]
    fn malformed_lines_are_skipped_and_counted() {
        let queue = "good\tdev\ttodo\t600\tgate\nbroken-line\n";
        let dir = fixture(&[
            ("research/loops/experiments/queue.tsv", queue),
            (
                "research/loops/results/r.jsonl",
                "not json\n{\"verdict\":\"PASS\"}\n",
            ),
        ]);
        let status = build_status(dir.path(), 0);
        assert_eq!(status.queue.total, 1);
        assert_eq!(status.queue.todo, 1);
        assert_eq!(status.verdicts.pass, 1);
        assert_eq!(status.malformed, 2);
    }

    #[test]
    fn blockers_come_from_open_repair_packets_and_blocked_rows() {
        let packet_todo = "---\nid: gate-fmt\nstatus: todo\n---\nbody\n";
        let packet_done = "---\nid: old\nstatus: done\n---\nbody\n";
        let queue = "dev-b\tdev\tblocked\t600\tgate\n";
        let dir = fixture(&[
            ("research/loops/repair/gate-fmt.md", packet_todo),
            ("research/loops/repair/old.md", packet_done),
            ("research/loops/experiments/queue.tsv", queue),
        ]);
        let status = build_status(dir.path(), 0);
        assert_eq!(
            status.blockers,
            vec!["dev-b".to_string(), "gate-fmt".to_string()]
        );
    }

    #[test]
    fn fleet_merges_queue_status_with_admission_audit() {
        let queue = "dev-x\tdev\trunning\t600\tcargo test -p x\n";
        let cards = "{\"at\":\"20261120T090224Z\",\"id\":\"dev-x\",\"kind\":\"dev\",\"host\":\"pansa\",\"pid\":42,\"gate\":\"cargo test\"}\n";
        let dir = fixture(&[
            ("research/loops/experiments/queue.tsv", queue),
            ("research/loops/cards.jsonl", cards),
        ]);
        let fleet = build_fleet(dir.path());
        assert_eq!(fleet.rows.len(), 1);
        let row = &fleet.rows[0];
        assert_eq!(row.status, "running");
        assert_eq!(row.host.as_deref(), Some("pansa"));
        assert_eq!(row.pid, Some(42));
        assert_eq!(row.at.as_deref(), Some("20261120T090224Z"));
    }
}
