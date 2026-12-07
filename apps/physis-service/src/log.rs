//! The append-only logs: one JSONL file per concept, folded on read.
//!
//! Both the belief graph and the goal board are folds over a log they do not
//! own. The shape is identical, so the store is here once and each concept names
//! its file — a second copy of this code is how two logs start disagreeing about
//! what a torn line means.
//!
//! The crate `physis-coherence` deliberately holds no state — its graph is a
//! fold over observations. Something has to *write* those observations, and this
//! is that something: a JSONL file, one observation per line, appended and
//! flushed. Reading folds it back.
//!
//! Three properties fall out of that shape, and they are the reason it is a log
//! and not a database:
//!
//! - a torn last line (a crash mid-write) is skipped, not fatal — the log is
//!   always readable and the missing line is one belief, not the graph;
//! - deleting the file loses beliefs, and that is *visible*: there is no derived
//!   cache whose staleness could hide it;
//! - tenants are a property of the observation, so one file can hold several
//!   users and isolation is a filter rather than a second store.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use physis_config::env::Env as _;
use physis_kernel::Observation;

/// The belief log. `PHYSIS_DATA_DIR` wins, then `~/.physis`.
pub fn coherence_log() -> PathBuf {
    log_path_in(None, "coherence.jsonl")
}

/// The goal log, same directory, different file.
pub fn goals_log() -> PathBuf {
    log_path_in(None, "goals.jsonl")
}

/// The log under an explicit base directory, for a surface that was told where
/// to keep its data (`--data-dir`), and for tests that must not touch `~`.
pub fn log_path_in(base: Option<&Path>, name: &str) -> PathBuf {
    if let Some(dir) = base {
        return dir.join(name);
    }
    let env = physis_config::env::system();
    let base = env
        .get("PHYSIS_DATA_DIR")
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").map(|h| PathBuf::from(h).join(".physis")))
        .unwrap_or_else(|| PathBuf::from(".physis"));
    base.join(name)
}

/// The tenant an observation belongs to. Absent means the shared `_default`
/// namespace — the same convention the praxis client documents for its
/// `X-Physis-User` header.
pub fn tenant_of(obs: &Observation) -> String {
    obs.props
        .get("tenant")
        .filter(|t| !t.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "_default".into())
}

/// Append under an explicit base directory.
pub fn append_at(base: Option<&Path>, name: &str, obs: &Observation) -> Result<(), String> {
    append_to(&log_path_in(base, name), obs)
}

fn append_to(path: &Path, obs: &Observation) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let line = serde_json::to_string(obs).map_err(|e| format!("cannot encode observation: {e}"))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    // Preserve a torn tail, but separate it from the next accepted record.
    // The lock covers the tail check and append across service writers.
    f.lock()
        .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
    let len = f
        .metadata()
        .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
        .len();
    let mut prefix = "";
    if len > 0 {
        f.seek(SeekFrom::End(-1))
            .map_err(|e| format!("cannot seek {}: {e}", path.display()))?;
        let mut last = [0];
        f.read_exact(&mut last)
            .map_err(|e| format!("cannot read tail of {}: {e}", path.display()))?;
        if last[0] != b'\n' {
            prefix = "\n";
        }
    }
    f.write_all(format!("{prefix}{line}\n").as_bytes())
        .map_err(|e| format!("cannot append to {}: {e}", path.display()))?;
    f.flush()
        .map_err(|e| format!("cannot flush {}: {e}", path.display()))
}

/// Read the log. Unparseable lines (a torn tail, a hand edit) are skipped and
/// counted, so the caller can report them instead of silently losing beliefs.
/// Read under an explicit base directory.
pub fn read_at(base: Option<&Path>, name: &str) -> (Vec<Observation>, usize) {
    read_from(&log_path_in(base, name))
}

fn read_from(path: &Path) -> (Vec<Observation>, usize) {
    // Preserve the legacy goals/coherence reader contract; new callers can
    // distinguish absence from an unavailable log with read_at_checked.
    read_checked_from(path).unwrap_or_default()
}

pub fn read_at_checked(
    base: Option<&Path>,
    name: &str,
) -> Result<(Vec<Observation>, usize), String> {
    read_checked_from(&log_path_in(base, name))
}

fn read_checked_from(path: &Path) -> Result<(Vec<Observation>, usize), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut out = Vec::new();
    let mut skipped = 0;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Observation>(line) {
            Ok(obs) => out.push(obs),
            Err(_) => skipped += 1,
        }
    }
    Ok((out, skipped))
}

/// The observations one tenant can see.
pub fn for_tenant_in(base: Option<&Path>, name: &str, tenant: &str) -> (Vec<Observation>, usize) {
    let (all, skipped) = read_at(base, name);
    let mine: Vec<Observation> = all.into_iter().filter(|o| tenant_of(o) == tenant).collect();
    (mine, skipped)
}

/// Stamp the tenant onto a freshly built observation.
pub fn with_tenant(mut obs: Observation, tenant: &str) -> Observation {
    obs.props.insert("tenant".into(), tenant.to_string());
    obs
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_coherence::{node_observation, EdgeKind};

    fn path(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("log-{tag}-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_missing_file_is_an_empty_graph_not_an_error() {
        let (all, skipped) = read_from(&path("missing"));
        assert!(all.is_empty());
        assert_eq!(skipped, 0);
    }

    #[test]
    fn appending_or_creating_never_rewrites_what_is_there() {
        let p = path("append");
        let a = with_tenant(
            node_observation("claim:a", "first", "", 1.0, "op").unwrap(),
            "anna",
        );
        let b = with_tenant(
            node_observation("claim:b", "second", "", 1.0, "op").unwrap(),
            "anna",
        );
        append_to(&p, &a).unwrap();
        append_to(&p, &b).unwrap();
        let (all, skipped) = read_from(&p);
        assert_eq!(all.len(), 2);
        assert_eq!(skipped, 0);
        assert_eq!(all[0].subject, "claim:a");
        assert_eq!(all[1].subject, "claim:b");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_torn_last_line_is_skipped_and_counted_not_fatal() {
        let p = path("torn");
        let a = node_observation("claim:a", "first", "", 1.0, "op").unwrap();
        append_to(&p, &a).unwrap();
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"source\":{\"0\":\"coherence\"},\"subject\":\"clai")
            .unwrap();
        let (all, skipped) = read_from(&p);
        assert_eq!(all.len(), 1);
        assert_eq!(skipped, 1, "a half-written line is data loss made visible");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn appending_after_a_complete_line_without_a_newline_preserves_both_records() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("log.jsonl");
        let a = node_observation("claim:a", "first", "", 1.0, "op").unwrap();
        let b = node_observation("claim:b", "second", "", 1.0, "op").unwrap();
        std::fs::write(&p, serde_json::to_string(&a).unwrap()).unwrap();
        append_to(&p, &b).unwrap();
        let (all, skipped) = read_from(&p);
        assert_eq!(all.len(), 2);
        assert_eq!(skipped, 0);
        assert_eq!(all[0].subject, "claim:a");
        assert_eq!(all[1].subject, "claim:b");
    }

    #[test]
    fn concurrent_appends_keep_every_record_after_a_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("log.jsonl");
        std::fs::write(&p, "{torn").unwrap();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let p = p.clone();
                std::thread::spawn(move || {
                    for j in 0..25 {
                        let o = node_observation(&format!("claim:{i}:{j}"), "test", "", 1.0, "op")
                            .unwrap();
                        append_to(&p, &o).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let (all, skipped) = read_from(&p);
        assert_eq!(all.len(), 200);
        assert_eq!(
            all.iter()
                .map(|o| &o.subject)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            200
        );
        assert_eq!(skipped, 1, "only the original torn record is invalid");
    }

    #[test]
    fn tenants_do_not_see_each_other() {
        let p = path("tenant");
        for (tenant, id) in [("anna", "claim:a"), ("bruno", "claim:b")] {
            let obs = with_tenant(
                node_observation(id, "a belief", "", 1.0, "op").unwrap(),
                tenant,
            );
            append_to(&p, &obs).unwrap();
        }
        let (all, _) = read_from(&p);
        let anna: Vec<&Observation> = all.iter().filter(|o| tenant_of(o) == "anna").collect();
        assert_eq!(anna.len(), 1);
        assert_eq!(anna[0].subject, "claim:a");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn edges_round_trip_through_the_file() {
        let p = path("edge");
        let e = with_tenant(
            physis_coherence::edge_observation("claim:a", "claim:b", EdgeKind::Contains).unwrap(),
            "_default",
        );
        append_to(&p, &e).unwrap();
        let (all, _) = read_from(&p);
        let (g, refusals) = physis_coherence::fold(&all);
        assert!(refusals.is_empty());
        assert_eq!(g.holarchy().len(), 1);
        let _ = std::fs::remove_file(&p);
    }
}
