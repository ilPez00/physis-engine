//! Read-only adapter for AOS-1 orchestrator state.
//!
//! Surface, not source: AOS-1's `docs/orch-state-contract.md` defines a
//! read-only on-disk layout that any orchestrator can write. This reads it and
//! maps it onto Physis-shaped rows; it does **not** adopt the orchestrator, its
//! scheduler or its event vocabulary (`docs/PLANNING.md` §8 — a borrowed noun
//! must be ontology-declared, not a private vocabulary).
//!
//! Pinned upstream and the steal/refuse table:
//! `docs/recon/2026-11-20-prior-art-what-to-steal.md`.
//!
//! Layout read (one root):
//! - `goals/<gid>/goal.json`
//! - `goals/<gid>/tasks.json`
//! - `goals/<gid>/events.ndjson`
//! - `verdicts/<id>.json`
//!
//! A missing root, an unreadable goal and an empty goal list are three states;
//! only the last one is "no goals". Corrupt rows are skipped and counted.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const MAX_GOALS: usize = 50;
pub const MAX_TASKS: usize = 200;
pub const MAX_EVENTS: usize = 25;
pub const MAX_VERDICTS: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct AosGoal {
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    pub tasks_total: usize,
    pub tasks_done: usize,
    pub tasks_failed: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AosTask {
    pub goal_id: String,
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub attempts: u64,
    pub max_attempts: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AosEvent {
    pub goal_id: String,
    pub ts: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AosVerdict {
    pub id: String,
    pub accepted: bool,
    pub integrity: bool,
    pub rejections: Vec<String>,
    pub failing_tests: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct AosView {
    pub available: bool,
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub goals: Vec<AosGoal>,
    pub tasks: Vec<AosTask>,
    pub events: Vec<AosEvent>,
    pub verdicts: Vec<AosVerdict>,
    /// Rows that could not be parsed; never folded into a count.
    pub skipped: usize,
}

#[derive(Deserialize, Default)]
struct GoalJson {
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    blocked_reason: Option<String>,
    #[serde(default)]
    orch: Option<GoalOrch>,
}

#[derive(Deserialize, Default)]
struct GoalOrch {
    #[serde(default)]
    repo: Option<String>,
}

#[derive(Deserialize, Default)]
struct TaskJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    attempts: u64,
    #[serde(default)]
    max_attempts: u64,
    #[serde(default)]
    orch: Option<TaskOrch>,
}

#[derive(Deserialize, Default)]
struct TaskOrch {
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Deserialize, Default)]
struct EventJson {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    ts: String,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    data: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct VerdictJson {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    accepted: Option<bool>,
    #[serde(default)]
    integrity: Option<bool>,
    #[serde(default)]
    rejections: Vec<RejectionJson>,
    #[serde(default)]
    failing_tests: Vec<String>,
}

#[derive(Deserialize)]
struct RejectionJson {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    detail: String,
}

/// The first existing AOS root, in the contract's order. The legacy plugin dir
/// is not read by this slice (stated in the recon doc).
pub fn default_root(env: &impl physis_config::env::Env) -> PathBuf {
    if let Some(dir) = env.get("AOS_ORCH_DIR") {
        return PathBuf::from(dir);
    }
    let mut candidates = Vec::new();
    if let Some(xdg) = env.get("XDG_STATE_HOME") {
        candidates.push(PathBuf::from(xdg).join("aos/orch"));
    }
    if let Some(home) = env.get("HOME") {
        candidates.push(PathBuf::from(home).join(".aos/orch"));
    }
    for candidate in &candidates {
        if candidate.is_dir() {
            return candidate.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(".aos/orch"))
}

fn event_text(data: &Option<serde_json::Value>) -> Option<String> {
    let data = data.as_ref()?;
    for key in [
        "reason", "error", "msg", "title", "status", "outcome", "kind", "rule", "label",
    ] {
        if let Some(value) = data.get(key).and_then(|v| v.as_str()) {
            return Some(value.to_string());
        }
    }
    None
}

pub fn read_aos(root: &Path) -> AosView {
    let goals_dir = root.join("goals");
    if !goals_dir.is_dir() {
        return AosView {
            available: false,
            root: root.display().to_string(),
            error: Some(format!("no goals/ under {}", root.display())),
            ..Default::default()
        };
    }

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&goals_dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();

    let mut skipped = 0usize;
    let mut goals: Vec<(PathBuf, String, GoalJson)> = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        let goal_path = dir.join("goal.json");
        let Ok(text) = std::fs::read_to_string(&goal_path) else {
            continue;
        };
        match serde_json::from_str::<GoalJson>(&text) {
            Ok(goal) => goals.push((dir, id, goal)),
            Err(_) => skipped += 1,
        }
    }

    // Newest `updated_at` first; a goal without one sorts last.
    goals.sort_by(|a, b| b.2.updated_at.cmp(&a.2.updated_at));
    goals.truncate(MAX_GOALS);

    let mut tasks = Vec::new();
    let mut events = Vec::new();
    let mut rows = Vec::new();
    for (dir, id, goal) in goals {
        let mut total = 0usize;
        let mut done = 0usize;
        let mut failed = 0usize;
        if let Ok(text) = std::fs::read_to_string(dir.join("tasks.json")) {
            match serde_json::from_str::<Vec<TaskJson>>(&text) {
                Ok(list) => {
                    for task in list {
                        total += 1;
                        match task.status.as_str() {
                            "done" => done += 1,
                            "failed" | "cancelled" => failed += 1,
                            _ => {}
                        }
                        tasks.push(AosTask {
                            goal_id: id.clone(),
                            id: task.id,
                            title: task.title,
                            status: task.status,
                            phase: task.orch.as_ref().and_then(|o| o.phase.clone()),
                            branch: task.orch.as_ref().and_then(|o| o.branch.clone()),
                            attempts: task.attempts,
                            max_attempts: task.max_attempts,
                        });
                    }
                }
                Err(_) => skipped += 1,
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("events.ndjson")) {
            // shortcut: reads the whole file; tail-read when a run grows large.
            let mut recent: Vec<&str> = text.lines().rev().take(MAX_EVENTS).collect();
            recent.reverse();
            for line in recent {
                let Ok(event) = serde_json::from_str::<EventJson>(line) else {
                    continue;
                };
                events.push(AosEvent {
                    goal_id: id.clone(),
                    ts: event.ts,
                    kind: event.kind,
                    task_id: event.task_id,
                    text: event_text(&event.data),
                });
            }
        }
        rows.push(AosGoal {
            id,
            title: goal.title,
            status: goal.status,
            blocked_reason: goal.blocked_reason,
            repo: goal.orch.and_then(|o| o.repo),
            updated_at: goal.updated_at,
            tasks_total: total,
            tasks_done: done,
            tasks_failed: failed,
        });
    }
    tasks.truncate(MAX_TASKS);
    if events.len() > MAX_EVENTS {
        events = events.split_off(events.len() - MAX_EVENTS);
    }

    let mut verdicts = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("verdicts")) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        paths.sort();
        let start = paths.len().saturating_sub(MAX_VERDICTS);
        for path in paths[start..].iter().rev() {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let Ok(verdict) = serde_json::from_str::<VerdictJson>(&text) else {
                skipped += 1;
                continue;
            };
            let (Some(accepted), Some(integrity)) = (verdict.accepted, verdict.integrity) else {
                skipped += 1;
                continue;
            };
            let id = verdict
                .id
                .or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            verdicts.push(AosVerdict {
                id,
                accepted,
                integrity,
                rejections: verdict
                    .rejections
                    .into_iter()
                    .map(|r| {
                        if r.detail.is_empty() {
                            r.kind
                        } else {
                            format!("{}: {}", r.kind, r.detail)
                        }
                    })
                    .collect(),
                failing_tests: verdict.failing_tests,
            });
        }
    }

    AosView {
        available: true,
        root: root.display().to_string(),
        error: None,
        goals: rows,
        tasks,
        events,
        verdicts,
        skipped,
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
    fn reads_goals_tasks_events_and_verdicts() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "goals/g1/goal.json",
            r#"{"title":"Ship it","status":"running","updated_at":"2026-11-20T10:00:00Z","orch":{"repo":"/repo"}}"#,
        );
        write(
            dir.path(),
            "goals/g1/tasks.json",
            r#"[{"id":"t1","title":"a","status":"done","attempts":1,"max_attempts":3},{"id":"t2","title":"b","status":"failed","attempts":3,"max_attempts":3,"orch":{"phase":"verify","branch":"feat/x"}},{"id":"t3","title":"c","status":"todo","attempts":0,"max_attempts":3}]"#,
        );
        write(
            dir.path(),
            "goals/g1/events.ndjson",
            "{\"type\":\"retry.ladder\",\"ts\":\"1\",\"task_id\":\"t2\",\"data\":{\"reason\":\"checks failed\"}}\n",
        );
        write(
            dir.path(),
            "verdicts/v-20261120-000000-abcdef.json",
            r#"{"schema":"aos.verdict/1","id":"v-20261120-000000-abcdef","accepted":false,"integrity":true,"rejections":[{"kind":"tests","detail":"red"}],"failing_tests":["gate/fmt"]}"#,
        );
        let view = read_aos(dir.path());
        assert!(view.available);
        assert_eq!(view.goals.len(), 1);
        let goal = &view.goals[0];
        assert_eq!(goal.tasks_done, 1);
        assert_eq!(goal.tasks_failed, 1);
        // The todo task counts in the total even though it is neither done nor failed.
        assert_eq!(goal.tasks_total, 3);
        assert_eq!(goal.repo.as_deref(), Some("/repo"));
        assert_eq!(view.tasks.len(), 3);
        assert_eq!(view.tasks[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(view.events[0].kind, "retry.ladder");
        assert_eq!(view.events[0].text.as_deref(), Some("checks failed"));
        assert_eq!(view.verdicts.len(), 1);
        assert!(!view.verdicts[0].accepted);
        assert!(view.verdicts[0].integrity);
        assert_eq!(view.verdicts[0].failing_tests, vec!["gate/fmt"]);
    }

    #[test]
    fn missing_root_is_not_an_empty_goal_list() {
        let view = read_aos(Path::new("/nonexistent/aos-orch-xyz"));
        assert!(!view.available);
        assert!(view.error.as_deref().unwrap_or("").contains("no goals/"));
    }

    #[test]
    fn default_root_honours_an_injected_env() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = physis_config::env::MapEnv::new()
            .with("AOS_ORCH_DIR", dir.path().to_str().expect("utf8"));
        assert_eq!(default_root(&env), dir.path());

        let base = tempfile::tempdir().expect("tempdir");
        let orch = base.path().join("aos/orch");
        fs::create_dir_all(&orch).expect("mkdir");
        let env = physis_config::env::MapEnv::new()
            .with("XDG_STATE_HOME", base.path().to_str().expect("utf8"));
        assert_eq!(default_root(&env), orch);
    }

    #[test]
    fn corrupt_rows_are_skipped_and_counted() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "goals/g1/goal.json", "{not json");
        write(
            dir.path(),
            "goals/g2/goal.json",
            r#"{"title":"ok","status":"done"}"#,
        );
        let view = read_aos(dir.path());
        assert!(view.available);
        assert_eq!(view.goals.len(), 1);
        assert_eq!(view.skipped, 1);
    }

    #[test]
    fn a_verdict_missing_both_booleans_is_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "goals/g1/goal.json",
            r#"{"title":"x","status":"done"}"#,
        );
        write(
            dir.path(),
            "verdicts/v1.json",
            r#"{"id":"v1","accepted":true}"#,
        );
        let view = read_aos(dir.path());
        assert!(view.verdicts.is_empty());
        assert_eq!(view.skipped, 1);
    }
}
