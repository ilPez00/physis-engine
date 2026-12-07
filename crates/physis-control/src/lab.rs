//! Read-only Lab projection: the experiment queue and the measured findings.
//!
//! Two existing ledgers, no new store:
//! - `research/loops/experiments/queue.tsv` — the card table (same six columns
//!   as the main queue).
//! - `research/loops/experiments/findings.tsv` — one row per measured run:
//!   `ts id exit_code duration_secs log_path summary`.
//!
//! A zero exit is a pass; anything else is a fail. A row that does not parse is
//! skipped and counted, never silently treated as a pass.

use std::path::Path;

use serde::Serialize;

use crate::{count_queue, read_queue_at, QueueCounts};

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub ts: String,
    pub id: String,
    pub exit_code: i32,
    pub duration_secs: f64,
    pub log: String,
    pub summary: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Lab {
    pub queue: QueueCounts,
    pub findings_total: usize,
    pub findings_pass: usize,
    pub findings_fail: usize,
    /// Queue and findings rows that could not be parsed.
    pub malformed: usize,
    /// Newest first, capped by the caller's `tail`.
    pub newest: Vec<Finding>,
}

pub fn read_lab(root: &Path, tail: usize) -> Lab {
    let experiments = root.join("research/loops/experiments");
    let (queue_rows, queue_malformed) = read_queue_at(&experiments.join("queue.tsv"));
    let queue = count_queue(&queue_rows);

    let mut findings = Vec::new();
    let mut malformed = queue_malformed;
    if let Ok(text) = std::fs::read_to_string(experiments.join("findings.tsv")) {
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t');
            let ts = cols.next().unwrap_or("").to_string();
            let id = cols.next().unwrap_or("").to_string();
            let exit = cols.next().unwrap_or("").trim();
            let duration = cols.next().unwrap_or("").trim();
            let log = cols.next().unwrap_or("").to_string();
            let summary = cols.next().unwrap_or("").to_string();
            let (Ok(exit_code), Ok(duration_secs)) = (exit.parse::<i32>(), duration.parse::<f64>())
            else {
                malformed += 1;
                continue;
            };
            if id.is_empty() {
                malformed += 1;
                continue;
            }
            findings.push(Finding {
                ts,
                id,
                exit_code,
                duration_secs,
                log,
                summary,
            });
        }
    }

    let findings_total = findings.len();
    let findings_pass = findings.iter().filter(|f| f.exit_code == 0).count();
    let findings_fail = findings_total - findings_pass;
    if tail > 0 && findings.len() > tail {
        findings = findings.split_off(findings.len() - tail);
    }
    findings.reverse(); // append order -> newest first

    Lab {
        queue,
        findings_total,
        findings_pass,
        findings_fail,
        malformed,
        newest: findings,
    }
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
    fn counts_queue_and_measured_findings() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/queue.tsv",
            "# id\tkind\tstatus\ttimeout\tgate\tcommand\n\
             e1\texp\tdone\t60\tgate\tcmd\n\
             e2\texp\ttodo\t60\tgate\tcmd\n",
        );
        write(
            dir.path(),
            "research/loops/experiments/findings.tsv",
            "20261115T071431Z\te1\t0\t1.7\tlog-a\tok\n\
             20261115T071500Z\te2\t1\t2.2\tlog-b\tboom\n",
        );
        let lab = read_lab(dir.path(), 8);
        assert_eq!(lab.queue.total, 2);
        assert_eq!(lab.queue.done, 1);
        assert_eq!(lab.queue.todo, 1);
        assert_eq!(lab.findings_total, 2);
        assert_eq!(lab.findings_pass, 1);
        assert_eq!(lab.findings_fail, 1);
        assert_eq!(lab.newest[0].id, "e2");
        assert_eq!(lab.newest[1].id, "e1");
    }

    #[test]
    fn malformed_findings_are_skipped_and_counted_not_passed() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/findings.tsv",
            "ts\te1\t0\t1.0\tlog\tok\n\
             ts\te2\tnot-a-number\t1.0\tlog\tbad\n\
             \n",
        );
        let lab = read_lab(dir.path(), 8);
        assert_eq!(lab.findings_total, 1);
        assert_eq!(lab.findings_pass, 1);
        assert_eq!(lab.malformed, 1);
    }

    #[test]
    fn missing_ledgers_are_zero_not_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lab = read_lab(dir.path(), 8);
        assert_eq!(lab.queue.total, 0);
        assert_eq!(lab.findings_total, 0);
        assert!(lab.newest.is_empty());
    }

    #[test]
    fn tail_keeps_the_newest_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/findings.tsv",
            "t\te1\t0\t1.0\tl\ta\n\
             t\te2\t0\t1.0\tl\tb\n\
             t\te3\t0\t1.0\tl\tc\n",
        );
        let lab = read_lab(dir.path(), 2);
        assert_eq!(lab.newest.len(), 2);
        assert_eq!(lab.newest[0].id, "e3");
        assert_eq!(lab.newest[1].id, "e2");
    }
}
