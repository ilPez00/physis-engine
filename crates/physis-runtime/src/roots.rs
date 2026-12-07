//! Stable ids for the roots of one merged world.
//!
//! `observe_roots` namespaces by position, which is right for a single
//! in-memory question and wrong for a store: `physis roots a b --store w`
//! followed by `physis roots b a --store w` would write the same `r0:`/`r1:`
//! ids for different trees, so every id in the world would silently change
//! meaning. This registry assigns an id on first sight and remembers it.
//!
//! The file also remembers which files each root had, because the multi-root
//! path does not use the single-root scan index: without that memory a deleted
//! file stays in the world forever, and a stale entity is a wrong answer, not
//! a missing feature.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// One root as the store remembers it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RootEntry {
    /// Canonical absolute path. Identity is the path, not the position.
    pub path: PathBuf,
    /// Files the last complete scan saw, relative to `path`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub files: BTreeSet<String>,
}

/// The registry file, keyed by namespace id (`r0`, `r1`, …).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RootRegistry {
    #[serde(default)]
    pub roots: BTreeMap<String, RootEntry>,
    /// True when the file existed but could not be read as this shape. The
    /// caller must not invent ids over it; it reports and starts the merge
    /// without persistence instead.
    #[serde(skip)]
    pub unreadable: bool,
}

impl RootRegistry {
    pub fn path_in(store: &Path) -> PathBuf {
        store.join("roots.json")
    }

    /// Load the registry. A missing file is a new store (no roots yet); an
    /// unreadable one is marked so the caller can refuse to write over it.
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            // Only absence is a new store. Any other read error (invalid UTF-8,
            // a directory in the way, permissions) must not be mistaken for one:
            // the caller would assign fresh ids and overwrite what it could not
            // read, silently changing what every `rN:` id means.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(_) => {
                return Self {
                    roots: BTreeMap::new(),
                    unreadable: true,
                };
            }
        };
        match serde_json::from_str(&text) {
            Ok(registry) => registry,
            Err(_) => Self {
                roots: BTreeMap::new(),
                unreadable: true,
            },
        }
    }

    /// Write the registry atomically: a torn file would lose every root id.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("write {}", temporary.display()))?;
        std::fs::rename(&temporary, path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }

    /// The id for `root`, assigning the next free one on first sight.
    pub fn assign(&mut self, root: &Path) -> usize {
        for (key, entry) in &self.roots {
            if entry.path == root {
                return index_of(key);
            }
        }
        let next = self
            .roots
            .keys()
            .map(|key| index_of(key))
            .max()
            .map(|max| max + 1)
            .unwrap_or(0);
        self.roots.insert(
            format!("r{next}"),
            RootEntry {
                path: root.to_path_buf(),
                files: BTreeSet::new(),
            },
        );
        next
    }

    /// Files recorded for a root, kept for the registry's persisted shape.
    /// The liveness pass now derives tombstones from the observation log, so
    /// nothing in-process reads this back yet.
    #[allow(dead_code)]
    pub fn files(&self, id: usize) -> Option<&BTreeSet<String>> {
        self.roots.get(&format!("r{id}")).map(|entry| &entry.files)
    }

    pub fn set_files(&mut self, id: usize, files: BTreeSet<String>) {
        if let Some(entry) = self.roots.get_mut(&format!("r{id}")) {
            entry.files = files;
        }
    }
}

fn index_of(key: &str) -> usize {
    key.strip_prefix('r')
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The defect this file exists for: position is not identity.
    #[test]
    fn an_id_follows_the_path_not_the_argument_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("roots.json");
        let a = Path::new("/tmp/root-a");
        let b = Path::new("/tmp/root-b");

        let mut first = RootRegistry::load(&file);
        assert_eq!(first.assign(a), 0);
        assert_eq!(first.assign(b), 1);
        first.save(&file).unwrap();

        // A second run names them in the other order.
        let mut second = RootRegistry::load(&file);
        assert_eq!(second.assign(b), 1, "b must keep its id");
        assert_eq!(second.assign(a), 0, "a must keep its id");
        assert_eq!(second.roots.len(), 2, "no duplicate entries");
    }

    #[test]
    fn an_unreadable_registry_is_reported_rather_than_replaced() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("roots.json");
        std::fs::write(&file, "{not json").unwrap();
        assert!(RootRegistry::load(&file).unreadable);
    }

    /// A present-but-unreadable file is not a new store. `read_to_string`
    /// reports invalid UTF-8 as an error, and treating every error as "absent"
    /// lets the next root pass assign fresh ids over a registry it cannot read.
    #[test]
    fn invalid_utf8_is_unreadable_and_never_reassigned() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("roots.json");
        let bytes = b"{\"roots\":{\"r0\":{\"path\":\"\xff\xfe\"}}}";
        std::fs::write(&file, bytes).unwrap();
        let registry = RootRegistry::load(&file);
        assert!(
            registry.unreadable,
            "invalid UTF-8 must not read as a new store"
        );
        assert!(
            registry.roots.is_empty(),
            "no inferred ids over unreadable bytes"
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            bytes,
            "original bytes intact"
        );
    }

    /// Only `ErrorKind::NotFound` means "new store". Any other I/O error (here
    /// a directory where the registry file should be) must be refused too.
    #[test]
    fn non_missing_io_errors_are_unreadable_not_empty() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("roots.json");
        std::fs::create_dir(&file).unwrap();
        assert!(RootRegistry::load(&file).unreadable);
    }

    #[test]
    fn a_missing_registry_is_still_a_new_store() {
        let dir = tempfile::TempDir::new().unwrap();
        let registry = RootRegistry::load(&dir.path().join("roots.json"));
        assert!(!registry.unreadable);
        assert!(registry.roots.is_empty());
    }
}
