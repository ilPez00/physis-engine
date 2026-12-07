//! Persisted snapshot cache.
//!
//! The fold is a pure function of the observation log, so the derived half of a
//! [`Snapshot`] can be reused across processes until the log changes. That
//! matters because every CLI invocation is a new process: the in-memory
//! `SNAPSHOT_CACHE` never survives one, and this repo's own log costs ~10 s to
//! fold against ~1.5 s to parse.
//!
//! What is cached is only the *derived* half (entities, edges, ambiguous ids,
//! base commit). The observations themselves are never cached: they are re-read
//! from the log on every load, because callers need them and a 594 MB JSON copy
//! would cost as much as parsing the original.
//!
//! Correctness rests on one stamp: log length + mtime, plus the events stamp and
//! the revision they produce. Any append changes all three, and a mismatch is a
//! miss — a stale world is never served, only a slower load.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use physis_kernel::Relation;
use physis_query::{Entity, Snapshot};
use physis_store::StorePaths;

pub(crate) const CACHE_FILE: &str = "snapshot-cache.json";
// /4: geo source fold added to the world; a /3 cache has no geo objects.
const FORMAT: &str = "physis-snapshot-cache/6";

/// `(bytes, mtime in nanoseconds since the epoch)`.
pub(crate) type Stamp = (u64, u64);

pub(crate) fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    Some((meta.len(), mtime))
}

/// The cached half, as written. Borrowed so a 636k-element world is not cloned
/// just to be serialized.
#[derive(serde::Serialize)]
struct CacheWrite<'a> {
    format: &'a str,
    observations: Option<Stamp>,
    events: Option<Stamp>,
    /// Content hash of the ontology the fold validated against. The verdicts
    /// depend on it, so an edited *or code-level* changed ontology must miss
    /// exactly like an appended log.
    ontology: &'a str,
    revision: Option<&'a str>,
    base_commit: Option<&'a str>,
    entities: &'a BTreeMap<String, Entity>,
    edges: &'a [Relation],
    ambiguous_symbols: &'a BTreeSet<String>,
    contradictions: &'a [physis_ontology::OntologyViolation],
    package_dirs: &'a BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
struct CacheRead {
    format: String,
    observations: Option<Stamp>,
    events: Option<Stamp>,
    ontology: String,
    revision: Option<String>,
    base_commit: Option<String>,
    entities: BTreeMap<String, Entity>,
    edges: Vec<Relation>,
    ambiguous_symbols: BTreeSet<String>,
    contradictions: Vec<physis_ontology::OntologyViolation>,
    package_dirs: BTreeMap<String, String>,
}

/// The derived half of a snapshot, owned by the caller so the freshly parsed
/// observations are not cloned to fill a struct.
pub(crate) struct CachedParts {
    pub entities: BTreeMap<String, Entity>,
    pub edges: Vec<Relation>,
    pub revision: Option<String>,
    pub ambiguous_symbols: BTreeSet<String>,
    pub base_commit: Option<String>,
    pub contradictions: Vec<physis_ontology::OntologyViolation>,
    pub package_dirs: BTreeMap<String, String>,
}

/// A cached derived half, or `None` when the cache is missing, unreadable, from
/// another format version, or (the only dangerous case) from a different log or
/// ontology.
pub(crate) fn load(
    paths: &StorePaths,
    observations_stamp: Option<Stamp>,
    events_stamp: Option<Stamp>,
    ontology_hash: &str,
    revision: Option<&str>,
) -> Option<CachedParts> {
    let text = std::fs::read_to_string(paths.root.join(CACHE_FILE)).ok()?;
    let cached: CacheRead = serde_json::from_str(&text).ok()?;
    if cached.format != FORMAT
        || cached.observations != observations_stamp
        || cached.events != events_stamp
        || cached.ontology != ontology_hash
        || cached.revision.as_deref() != revision
    {
        return None;
    }
    Some(CachedParts {
        entities: cached.entities,
        edges: cached.edges,
        revision: cached.revision,
        ambiguous_symbols: cached.ambiguous_symbols,
        base_commit: cached.base_commit,
        contradictions: cached.contradictions,
        package_dirs: cached.package_dirs,
    })
}

pub(crate) fn store(
    paths: &StorePaths,
    observations_stamp: Option<Stamp>,
    events_stamp: Option<Stamp>,
    ontology_hash: &str,
    revision: Option<&str>,
    snapshot: &Snapshot,
) -> std::io::Result<()> {
    let write = CacheWrite {
        format: FORMAT,
        observations: observations_stamp,
        events: events_stamp,
        ontology: ontology_hash,
        revision,
        base_commit: snapshot.base_commit.as_deref(),
        entities: &snapshot.entities,
        edges: &snapshot.edges,
        ambiguous_symbols: &snapshot.ambiguous_symbols,
        contradictions: &snapshot.contradictions,
        package_dirs: &snapshot.package_dirs,
    };
    let bytes = serde_json::to_vec(&write)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Write-then-rename: a reader in another process never sees a half-written
    // world. A torn cache would only cost a fold, but a permanent one would cost
    // a fold on every load.
    let target = paths.root.join(CACHE_FILE);
    let tmp = paths.root.join(format!("{CACHE_FILE}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, StorePaths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StorePaths::new(dir.path().join("store"));
        paths.ensure().expect("ensure store");
        (dir, paths)
    }

    fn snapshot() -> Snapshot {
        let obs = vec![physis_kernel::Observation::new("fs", "file:src/a.rs")
            .with_body("bytes:10 fnv:1")
            .by("scan_fs")];
        physis_query::build_snapshot(&obs, None, None)
    }

    #[test]
    fn a_cached_snapshot_round_trips_when_the_stamp_matches() {
        let (_dir, paths) = fixture();
        let snap = snapshot();
        assert!(!snap.entities.is_empty(), "fixture must derive something");
        store(&paths, Some((1, 2)), None, "canon", None, &snap).expect("store");

        let hit =
            load(&paths, Some((1, 2)), None, "canon", None).expect("a matching stamp must hit");
        assert_eq!(hit.entities.len(), snap.entities.len());
        assert_eq!(
            hit.entities.keys().collect::<Vec<_>>(),
            snap.entities.keys().collect::<Vec<_>>()
        );
        assert_eq!(hit.edges.len(), snap.edges.len());
        assert_eq!(hit.contradictions, snap.contradictions);
    }

    #[test]
    fn a_moved_log_ontology_or_revision_is_a_miss() {
        let (_dir, paths) = fixture();
        let snap = snapshot();
        store(&paths, Some((1, 2)), None, "canon", None, &snap).expect("store");

        assert!(load(&paths, Some((1, 3)), None, "canon", None).is_none());
        assert!(load(&paths, None, None, "canon", None).is_none());
        // An edited ontology changes the fold's verdicts, so it must miss too.
        assert!(load(&paths, Some((1, 2)), None, "other", None).is_none());

        // Same log, different events/revision: not the same world.
        store(&paths, Some((1, 2)), None, "canon", Some("rev-a"), &snap).expect("store");
        assert!(load(&paths, Some((1, 2)), None, "canon", Some("rev-b")).is_none());
        assert!(load(&paths, Some((1, 2)), None, "canon", Some("rev-a")).is_some());
    }

    #[test]
    fn pre_geo_fold_cache_is_not_a_valid_world() {
        let (_dir, paths) = fixture();
        store(&paths, None, None, "canon", None, &snapshot()).unwrap();
        let path = paths.root.join(CACHE_FILE);
        let mut cached: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        cached["format"] = serde_json::json!("physis-snapshot-cache/3");
        std::fs::write(&path, serde_json::to_vec(&cached).unwrap()).unwrap();
        assert!(
            load(&paths, None, None, "canon", None).is_none(),
            "old fold cannot certify a geo-enabled world"
        );
    }

    #[test]
    fn a_corrupt_or_absent_cache_falls_back_to_folding() {
        let (_dir, paths) = fixture();
        assert!(load(&paths, None, None, "canon", None).is_none());
        std::fs::write(paths.root.join(CACHE_FILE), b"{ not json").expect("write");
        assert!(load(&paths, None, None, "canon", None).is_none());
    }
}
