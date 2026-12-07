//! Why is this card in the state it is in? One id, one deterministic chain.
//!
//! Read-only and offline: queue row → recorded verdict rows → Lab finding →
//! repair packet. Each step names the file it came from, and a step that has no
//! evidence is reported as absent rather than filled in. The chain never merges
//! verdicts: the headline is the newest recorded row, and the counts sit beside
//! it so a `done` card with no verdict reads as `none`, not `PASS`.

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::read_queue_at;

#[derive(Debug, Default, Serialize)]
pub struct Step {
    pub source: String,
    /// Workspace-relative file and physical line for recorded verdict rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
    pub text: String,
}

/// One field that differs between two named receipts.
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub field: String,
    pub before: String,
    pub after: String,
}

/// What a named receipt said, next to the newest one. Two explicit files, no
/// timestamp join and no inference: `before` is the file you named.
#[derive(Debug, Default, Serialize)]
pub struct Against {
    pub receipt: String,
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub changes: Vec<Change>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Explanation {
    pub id: String,
    pub root: String,
    /// Lifecycle status from `queue.tsv` — the authority for "done", which is
    /// not a verdict.
    pub queue_status: Option<String>,
    pub gate: Option<String>,
    /// Newest recorded verdict for this id: PASS, FAIL, UNVERIFIABLE or `none`.
    pub verdict: String,
    pub why: Option<String>,
    /// Up to three verdict rows, newest first.
    pub results: Vec<Step>,
    pub findings: Vec<Step>,
    pub repair: Option<Step>,
    /// Declared by the newest receipt row when the gate ran under a worker tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// What the headline receipt declares, not an inferred causal link.
    pub binding: String,
    /// Present only when the caller named a receipt to compare against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub against: Option<Against>,
    pub next: String,
}

/// The verdict rows that name this id, plus the worker tags the newest one
/// declares. A row without a tag contributes nothing.
#[derive(Default)]
struct VerdictRows {
    steps: Vec<Step>,
    session: Option<String>,
    goal: Option<String>,
}

/// The fields of one receipt row that names `id`. A row without a verdict is
/// not a verdict row and contributes nothing.
struct RowParts {
    verdict: String,
    why: Option<String>,
    session: Option<String>,
    goal: Option<String>,
}

fn parts_of(value: &Value, id: &str) -> Option<RowParts> {
    let card = value.get("card").and_then(Value::as_str).unwrap_or("");
    let key = if card.is_empty() {
        value.get("gate").and_then(Value::as_str).unwrap_or("")
    } else {
        card
    };
    if key != id {
        return None;
    }
    let verdict = value.get("verdict").and_then(Value::as_str)?;
    let tag = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(str::to_owned)
    };
    Some(RowParts {
        verdict: verdict.to_string(),
        why: tag("why"),
        session: tag("session"),
        goal: tag("goal"),
    })
}

fn verdict_rows(root: &Path, id: &str, limit: usize) -> VerdictRows {
    let loops = crate::loops_dir(root);
    let (Some(name), ..) = crate::read_newest_results(&loops) else {
        return VerdictRows::default();
    };
    let Ok(text) = std::fs::read_to_string(loops.join("results").join(&name)) else {
        return VerdictRows::default();
    };
    let mut found = VerdictRows::default();
    for (index, line) in text.lines().enumerate() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(row) = parts_of(&value, id) else {
            continue;
        };
        found.session = row.session;
        found.goal = row.goal;
        found.steps.push(Step {
            source: name.clone(),
            citation: Some(format!("research/loops/results/{name}:{}", index + 1)),
            text: match &row.why {
                Some(why) => format!("{}: {why}", row.verdict),
                None => row.verdict,
            },
        });
    }
    found.steps.reverse();
    found.steps.truncate(limit);
    found
}

fn findings(root: &Path, id: &str, limit: usize) -> Vec<Step> {
    let path = root.join("research/loops/experiments/findings.tsv");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 6 || cols[1].trim() != id {
            continue;
        }
        rows.push(Step {
            source: "experiments/findings.tsv".to_string(),
            citation: None,
            text: format!(
                "ts {} exit {} · {} · {}",
                cols[0].trim(),
                cols[2].trim(),
                cols[3].trim(),
                cols[5].trim()
            ),
        });
    }
    rows.reverse();
    rows.truncate(limit);
    rows
}

fn repair(root: &Path, id: &str) -> Option<Step> {
    if id.is_empty()
        || id.split('/').any(|part| matches!(part, "" | "." | ".."))
        || id.contains(['\\', ':'])
        || id.chars().any(char::is_control)
    {
        return None;
    }
    // Match the filename that research-loop.sh writes for slash-delimited IDs.
    let slug = id.replace('/', "-");
    let dir = root.join("research/loops/repair");
    let path = dir.join(format!("{slug}.md"));
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    if path.parent()? != root.canonicalize().ok()?.join("research/loops/repair") {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let head: String = text.lines().take(6).collect::<Vec<_>>().join("\n");
    Some(Step {
        source: format!("research/loops/repair/{slug}.md"),
        citation: None,
        text: head,
    })
}

/// The headline verdict: the newest recorded row for the id, never inferred
/// from the queue status.
fn headline(rows: &[Step]) -> (String, Option<String>) {
    let Some(first) = rows.first() else {
        return ("none".to_string(), None);
    };
    let mut parts = first.text.splitn(2, ':');
    let verdict = parts.next().unwrap_or("none").trim().to_string();
    let why = parts
        .next()
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty());
    (verdict, why)
}

/// The newest row that names `id` in one named receipt file.
fn named_row(root: &Path, against: &Path, id: &str) -> (String, Option<RowParts>) {
    let path = if against.is_absolute() {
        against.to_path_buf()
    } else {
        root.join(against)
    };
    let receipt = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .display()
        .to_string();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (receipt, None);
    };
    let mut row = None;
    for line in text.lines() {
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            if let Some(parts) = parts_of(&value, id) {
                row = Some(parts);
            }
        }
    }
    (receipt, row)
}

/// Compare the newest receipt with one the caller named. Only four fields can
/// change here, because four are what a receipt records; everything else stays
/// out rather than being inferred from order or timing.
pub fn compare(root: &Path, id: &str, against: &Path) -> Against {
    let (receipt, before) = named_row(root, against, id);
    let newest = verdict_rows(root, id, 1);
    let (verdict, why) = headline(&newest.steps);

    let mut changes = Vec::new();
    let mut push = |field: &str, before: Option<&str>, after: Option<&str>| {
        let (a, b) = (before.unwrap_or("none"), after.unwrap_or("none"));
        if a != b {
            changes.push(Change {
                field: field.to_string(),
                before: a.to_string(),
                after: b.to_string(),
            });
        }
    };
    let Some(before) = before else {
        return Against {
            receipt,
            verdict: "none".to_string(),
            changes,
            note: Some("the named receipt has no verdict row for this id".to_string()),
            ..Against::default()
        };
    };
    push("verdict", Some(&before.verdict), Some(&verdict));
    push("why", before.why.as_deref(), why.as_deref());
    push(
        "session",
        before.session.as_deref(),
        newest.session.as_deref(),
    );
    push("goal", before.goal.as_deref(), newest.goal.as_deref());
    Against {
        receipt,
        verdict: before.verdict,
        why: before.why,
        session: before.session,
        goal: before.goal,
        changes,
        note: None,
    }
}

pub fn explain(root: &Path, id: &str) -> Explanation {
    let id = id.trim().to_string();
    let loops = root.join("research/loops");
    let (queue, _) = read_queue_at(&loops.join("experiments/queue.tsv"));
    let row = queue.into_iter().find(|row| row.id == id);

    let rows = verdict_rows(root, &id, 3);
    let (verdict, why) = headline(&rows.steps);
    let (session, goal) = (rows.session, rows.goal);
    let results = rows.steps;
    let findings = findings(root, &id, 3);
    let repair = repair(root, &id);

    let next = if verdict == "FAIL" {
        match &repair {
            Some(_) => "follow the repair packet, then rerun the gate".to_string(),
            None => {
                "no repair packet recorded for this id: record one before rerunning".to_string()
            }
        }
    } else if verdict == "UNVERIFIABLE" {
        "record what was missing, then rerun: unverified is not a pass".to_string()
    } else if verdict == "none" && row.as_ref().map(|r| r.status.as_str()) == Some("done") {
        "queue says done but no verdict row exists: run the gate, a done card is not a PASS"
            .to_string()
    } else {
        "no action recorded".to_string()
    };

    Explanation {
        id,
        root: root.display().to_string(),
        queue_status: row.as_ref().map(|r| r.status.clone()),
        gate: row.map(|r| r.gate).filter(|gate| !gate.is_empty()),
        verdict,
        why,
        results,
        findings,
        repair,
        against: None,
        binding: match (&session, &goal) {
            (Some(s), Some(g)) => {
                format!("bound: session {s}, goal {g} declared by the receipt row")
            }
            (Some(s), _) => format!("bound: session {s} declared by the receipt row"),
            (None, Some(g)) => {
                format!("goal {g} declared by the receipt row; no session declared")
            }
            (None, None) => "unbound: no session or goal declared by the verdict row".to_string(),
        },
        session,
        goal,
        next,
    }
}

/// `explain`, plus what one named receipt said. The comparison never supplies
/// the headline verdict: that stays the newest recorded row.
pub fn explain_against(root: &Path, id: &str, against: &Path) -> Explanation {
    let mut out = explain(root, id);
    out.against = Some(compare(root, id, against));
    out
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
    fn the_chain_names_the_row_the_verdict_and_the_packet() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/queue.tsv",
            "dev-x\tdev\tblocked\t600\tcargo test\tcargo test\n",
        );
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"FAIL\",\"why\":\"gate/fmt red\"}\n\
             {\"card\":\"dev-x\",\"verdict\":\"UNVERIFIABLE\",\"why\":\"no binary\"}\n",
        );
        write(
            dir.path(),
            "research/loops/experiments/findings.tsv",
            "20261122T000000Z\tdev-x\t2\t0.5\tlog\tboom\n",
        );
        write(
            dir.path(),
            "research/loops/repair/dev-x.md",
            "---\nid: dev-x\nstatus: todo\n---\nrun cargo fmt\n",
        );
        let out = explain(dir.path(), "dev-x");
        assert_eq!(out.queue_status.as_deref(), Some("blocked"));
        assert_eq!(out.verdict, "UNVERIFIABLE", "the newest row wins: {out:?}");
        assert_eq!(out.why.as_deref(), Some("no binary"));
        assert_eq!(out.results.len(), 2);
        assert_eq!(out.findings.len(), 1);
        assert!(out.repair.is_some());
        // The newest row is UNVERIFIABLE, so the next step says so — a repair
        // packet does not turn an unverified run into a pass.
        assert!(out.next.contains("unverified is not a pass"), "{out:?}");
        assert!(out.binding.contains("unbound"), "{out:?}");
    }

    #[test]
    fn done_without_a_verdict_is_not_a_pass() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/experiments/queue.tsv",
            "dev-y\tdev\tdone\t600\tcargo test\tcargo test\n",
        );
        let out = explain(dir.path(), "dev-y");
        assert_eq!(out.verdict, "none");
        assert!(out.next.contains("done card is not a PASS"), "{out:?}");
    }

    #[test]
    fn a_declared_session_binds_and_an_undeclared_one_does_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"dev-s\",\"verdict\":\"PASS\",\"session\":\"s1\"}\n\
             {\"card\":\"dev-u\",\"verdict\":\"PASS\"}\n\
             {\"card\":\"dev-g\",\"verdict\":\"FAIL\",\"why\":\"red\",\"goal\":\"g7\"}\n",
        );
        let bound = explain(dir.path(), "dev-s");
        assert!(
            bound.binding.contains("bound: session s1"),
            "{:?}",
            bound.binding
        );
        assert_eq!(bound.session.as_deref(), Some("s1"));

        let unbound = explain(dir.path(), "dev-u");
        assert!(
            unbound.binding.starts_with("unbound"),
            "{:?}",
            unbound.binding
        );
        assert_eq!(unbound.session, None);

        let goal_only = explain(dir.path(), "dev-g");
        assert!(
            goal_only.binding.contains("goal g7") && !goal_only.binding.contains("bound"),
            "{:?}",
            goal_only.binding
        );
    }

    #[test]
    fn newer_untagged_verdict_does_not_inherit_worker_tags() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/results/r.jsonl",
            "{\"card\":\"dev-s\",\"verdict\":\"FAIL\",\"session\":\"old\",\"goal\":\"old-goal\"}\n\
             {\"card\":\"dev-s\",\"verdict\":\"UNVERIFIABLE\"}\n",
        );
        let out = explain(dir.path(), "dev-s");
        assert_eq!(out.verdict, "UNVERIFIABLE");
        assert_eq!((out.session, out.goal), (None, None));
        assert!(out.binding.starts_with("unbound"));
    }

    #[test]
    fn repair_lookup_uses_the_runner_slug_and_stays_inside_repair() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "research/loops/repair/gate-fmt.md", "repair");
        write(dir.path(), "research/loops/other.md", "not a repair");
        assert!(repair(dir.path(), "gate/fmt").is_some());
        assert!(repair(dir.path(), "../other").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "../other.md",
                dir.path().join("research/loops/repair/link.md"),
            )
            .expect("symlink");
            assert!(repair(dir.path(), "link").is_none());
        }
    }

    #[test]
    fn verdict_citations_count_physical_lines_not_matching_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/results/run.jsonl",
            "{\"kind\":\"contract\"}\n\
             {\"card\":\"dev-s\",\"verdict\":\"FAIL\"}\n\
             malformed\n\
             {\"card\":\"other\",\"verdict\":\"PASS\"}\n\
             {\"card\":\"dev-s\",\"verdict\":\"UNVERIFIABLE\"}\n",
        );
        let out = explain(dir.path(), "dev-s");
        assert_eq!(out.results[0].source, "run.jsonl");
        assert_eq!(
            out.results[0].citation.as_deref(),
            Some("research/loops/results/run.jsonl:5")
        );
        assert_eq!(
            out.results[1].citation.as_deref(),
            Some("research/loops/results/run.jsonl:2")
        );
        assert_eq!(out.verdict, "UNVERIFIABLE");
    }

    #[test]
    fn against_names_only_the_four_fields_a_receipt_records() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/results/old.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"FAIL\",\"why\":\"gate/fmt red\",\"session\":\"s1\"}\n",
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(
            dir.path(),
            "research/loops/results/new.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"UNVERIFIABLE\"}\n",
        );
        let out = explain_against(
            dir.path(),
            "dev-x",
            std::path::Path::new("research/loops/results/old.jsonl"),
        );
        let against = out.against.expect("a comparison");
        assert_eq!(against.receipt, "research/loops/results/old.jsonl");
        assert_eq!(against.verdict, "FAIL");
        let fields: Vec<(&str, &str, &str)> = against
            .changes
            .iter()
            .map(|c| (c.field.as_str(), c.before.as_str(), c.after.as_str()))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("verdict", "FAIL", "UNVERIFIABLE"),
                ("why", "gate/fmt red", "none"),
                ("session", "s1", "none"),
            ],
            "{against:?}"
        );
        // The headline stays the newest row; the comparison never replaces it.
        assert_eq!(out.verdict, "UNVERIFIABLE");
    }

    #[test]
    fn an_identical_receipt_reports_no_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let body = "{\"card\":\"dev-x\",\"verdict\":\"PASS\"}\n";
        write(dir.path(), "research/loops/results/old.jsonl", body);
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(dir.path(), "research/loops/results/new.jsonl", body);
        let against = compare(
            dir.path(),
            "dev-x",
            std::path::Path::new("research/loops/results/old.jsonl"),
        );
        assert!(against.changes.is_empty(), "{against:?}");
        assert_eq!(against.note, None);
    }

    #[test]
    fn a_named_receipt_without_the_id_says_so_instead_of_guessing() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "research/loops/results/old.jsonl",
            "{\"card\":\"other\",\"verdict\":\"PASS\"}\n",
        );
        write(
            dir.path(),
            "research/loops/results/new.jsonl",
            "{\"card\":\"dev-x\",\"verdict\":\"PASS\"}\n",
        );
        let against = compare(
            dir.path(),
            "dev-x",
            std::path::Path::new("research/loops/results/old.jsonl"),
        );
        assert_eq!(against.verdict, "none");
        assert!(against.changes.is_empty());
        assert_eq!(
            against.note.as_deref(),
            Some("the named receipt has no verdict row for this id")
        );
    }

    #[test]
    fn an_unknown_id_is_empty_not_guessed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = explain(dir.path(), "nope");
        assert_eq!(out.verdict, "none");
        assert_eq!(out.queue_status, None);
        assert!(out.results.is_empty() && out.findings.is_empty());
    }
}
