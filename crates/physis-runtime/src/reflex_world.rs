//! The reflex seam's real world: [`physis_cognition::reflex::WorldView`] over the
//! folded snapshot.
//!
//! Until this module the reflex seam had implementations only in tests, so
//! activation could be measured against a four-symbol fake and never against a
//! real corpus (`research/overnight/2026-11-19/QUEUE.md` P0 C1). This is the
//! production half: the same three questions the fakes answer, answered from
//! [`Snapshot`], with the same refusals.
//!
//! The refusals are the contract, not decoration:
//!
//! - **A name defined in more than one file is not resolved.** The seam's job is
//!   to abstain rather than pick, and a name with two defining files has two
//!   answers. `file_for_symbol` returns `None`, so a replayed procedure abstains
//!   (`Abstain::ActionFailed`) instead of inventing a path.
//! - **A merged symbol id is not resolved either.** [`Snapshot::ambiguous_symbols`]
//!   names ids that more than one source definition collapsed into (two `fn new()`
//!   in one file are one id). The world itself says such an id is a merge, so this
//!   adapter refuses it exactly as it refuses a two-file name.
//! - **`callers_of` answers only from `CALLS`.** `MAY_CALL` is a candidate, not a
//!   fact; an uncertain call presented as a caller set would be a fabricated edge.
//! - **An unanswerable name is `None`, not an empty set.** The seam asks this
//!   adapter for callers as an `Option`: `Some(vec![])` means "the world knows
//!   the name and nothing calls it", `None` means "the world cannot answer for
//!   that name" and a `ListCallers` replay abstains (`ActionFailed`) instead of
//!   reporting an empty answer as a fact.
//! - **Ambiguity is a named cause, not absence.** [`symbol_resolution`] reports
//!   `Unique` / `Ambiguous(files)` / `Unknown`; two defining files (or a merged
//!   symbol id) make the name `Ambiguous`, so a replay abstains with the files
//!   it refused instead of claiming the name does not exist.
//!
//! Two findings this module does not paper over:
//!
//! 1. `callers_of` still collapses "nothing recorded a call" and "the callee is
//!    a merge" into an empty set, because the action has one name to ask about.
//!    [`callers_known`] keeps `Some(vec![])` for a name the world holds, and the
//!    resolution check refuses the merge before the action runs.
//! 2. `revision` is the observation count the world was folded from: monotone
//!    per append and O(1), but coarse — it moves on every append, including a
//!    `remember` note that has nothing to do with any symbol. [`subject_revision`]
//!    is the subject-scoped pin the seam compares (`revision_for`): it moves
//!    only when the defining file's evidence or an inbound `CALLS` edge moves,
//!    so a verified procedure survives an unrelated append and still abstains
//!    when its own file changes. The global count stays in the receipt as the
//!    audit revision.
//! 3. The seam is carried by [`SnapshotWorld`], not by [`Runtime`]. A
//!    `DecisionEngine` rung must be `Send + Sync`
//!    (`physis-cognition/src/reflex_engine.rs`), and `Runtime` is not `Sync`
//!    because it owns a `Box<dyn Embed>` embedder. Handing the reflex path the
//!    whole computer would force the embedder to become `Sync` for a seam that
//!    never embeds anything. `SnapshotWorld::of(&runtime)` borrows the folded
//!    snapshot, which is the world the seam actually reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use physis_cognition::reflex::{SymbolResolution, WorldView as ReflexWorldView};
use physis_kernel::RelationType;
use physis_query::Snapshot;

use crate::Runtime;

/// The folded world, shareable with the reflex activation path.
///
/// Cheap to build (an `Arc` clone) and `Send + Sync`, unlike [`Runtime`], whose
/// embedder is a non-`Sync` trait object. Nothing is copied: the snapshot is the
/// one the runtime loaded.
///
/// The index is built lazily, once per instance, on the first question that
/// needs it. Every query below used to scan the whole world, which measured
/// 129 ms per replay on this repository's 251 681-entity world (H2b, budget
/// 5 ms); the index answers the same questions from a map.
#[derive(Clone)]
pub struct SnapshotWorld {
    pub snap: Arc<Snapshot>,
    index: Arc<OnceLock<SymbolIndex>>,
}

impl SnapshotWorld {
    pub fn new(snap: Arc<Snapshot>) -> Self {
        Self {
            snap,
            index: Arc::new(OnceLock::new()),
        }
    }

    /// The snapshot a runtime already folded — no reload, no copy.
    pub fn of(runtime: &Runtime) -> Self {
        Self::new(Arc::clone(&runtime.snap))
    }

    /// The one-pass index, built on first use. The snapshot is immutable, so a
    /// built index cannot go stale.
    pub fn index(&self) -> &SymbolIndex {
        self.index.get_or_init(|| SymbolIndex::build(&self.snap))
    }
}

impl ReflexWorldView for SnapshotWorld {
    fn file_for_symbol(&self, symbol: &str) -> Option<String> {
        match self.index().resolution(&self.snap, symbol) {
            SymbolResolution::Unique(file) => Some(file),
            SymbolResolution::Ambiguous(_) | SymbolResolution::Unknown => None,
        }
    }

    fn callers_of(&self, symbol: &str) -> Option<Vec<String>> {
        self.index().callers_known(&self.snap, symbol)
    }

    fn resolve(&self, symbol: &str) -> SymbolResolution {
        self.index().resolution(&self.snap, symbol)
    }

    fn revision(&self) -> Option<u64> {
        u64::try_from(self.snap.observations.len()).ok()
    }

    fn revision_for(&self, symbol: &str) -> Option<u64> {
        self.index().subject_revision(&self.snap, symbol)
    }
}

/// One pass over the snapshot's symbol entities and `CALLS` edges.
///
/// The scanning functions below are the definition of every answer
/// ([`defining_file`], [`symbol_resolution`], [`callers_known`],
/// [`subject_revision`]); this struct is the same definition reorganised so a
/// replay costs a lookup instead of a world scan.
/// `tests/reflex_real_slice.rs` asserts the two agree for every symbol name a
/// world holds — an indexed answer that differs from the scanning one is a bug,
/// never an optimisation.
#[derive(Debug, Default)]
pub struct SymbolIndex {
    /// bare name -> defining files, and whether any definition is a merge
    by_name: BTreeMap<String, (BTreeSet<String>, bool)>,
    /// file -> newest seq over its `file:{file}` entity's evidence
    file_evidence_max: BTreeMap<String, u64>,
    /// file -> newest seq over its `symbol:{file}::*` entities' evidence
    symbol_evidence_max: BTreeMap<String, u64>,
    /// callee name -> inbound `CALLS` edges
    calls: BTreeMap<String, Vec<CallEvidence>>,
    /// callee name -> newest seq over those edges' provenance
    calls_evidence_max: BTreeMap<String, u64>,
}

#[derive(Debug)]
struct CallEvidence {
    target_id: String,
    source: String,
}

fn bump(map: &mut BTreeMap<String, u64>, key: &str, seq: u64) {
    let slot = map.entry(key.to_string()).or_insert(seq);
    if seq > *slot {
        *slot = seq;
    }
}

impl SymbolIndex {
    pub fn build(snap: &Snapshot) -> Self {
        let mut index = Self::default();
        for (id, entity) in &snap.entities {
            // Parse denotations via originals: under opaque renaming
            // live ids are handles with no path/name structure.
            let orig = snap.original_id(id);
            if let Some(file) = orig.strip_prefix("file:") {
                for seq in &entity.evidence {
                    bump(&mut index.file_evidence_max, file, *seq);
                }
                continue;
            }
            let Some(rest) = orig.strip_prefix("symbol:") else {
                continue;
            };
            let Some((file, name)) = rest.rsplit_once("::") else {
                continue;
            };
            let entry = index.by_name.entry(name.to_string()).or_default();
            if snap.ambiguous_symbols.contains(id) {
                entry.1 = true;
            }
            entry.0.insert(file.to_string());
            // The reference (`subject_revision`) pins a symbol to every id that
            // starts with `symbol:{file}::`, where `file` is the file the query
            // resolved to — so an id under a nested module (`std::sync::atomic`)
            // still counts for its ancestors (`std::sync`). Bumping every prefix
            // of this id's own parent keeps that set exact and still one pass:
            // depth is the id's `::` count, not the world size.
            let mut prefix: Option<&str> = Some(file);
            while let Some(key) = prefix {
                for seq in &entity.evidence {
                    bump(&mut index.symbol_evidence_max, key, *seq);
                }
                prefix = key.rsplit_once("::").map(|(head, _)| head);
            }
        }
        for edge in &snap.edges {
            if edge.predicate != RelationType::Calls {
                continue;
            }
            let target = &edge.target.0;
            let target_orig = snap.original_id(target);
            // `targets_name` matches a canonical id on its last `::` segment and
            // a bare name on itself; keying by that same segment makes a query
            // for the name find exactly the edges the scan would.
            let key = target_orig
                .strip_prefix("symbol:")
                .and_then(|rest| rest.rsplit_once("::"))
                .map(|(_, name)| name)
                .unwrap_or(target_orig)
                .to_string();
            for seq in &edge.provenance {
                bump(&mut index.calls_evidence_max, &key, *seq);
            }
            index.calls.entry(key).or_default().push(CallEvidence {
                target_id: target.clone(),
                source: edge.source.0.clone(),
            });
        }
        index
    }

    /// [`symbol_resolution`], answered from the index. The canonical-id arm still
    /// reads the snapshot directly: it is an exact lookup, not a scan.
    pub fn resolution(&self, snap: &Snapshot, symbol: &str) -> SymbolResolution {
        let name = symbol.trim();
        if name.is_empty() {
            return SymbolResolution::Unknown;
        }
        if let Some(rest) = name.strip_prefix("symbol:") {
            let Some((file, _)) = rest.rsplit_once("::") else {
                return SymbolResolution::Unknown;
            };
            let id = format!("symbol:{rest}");
            // Canonical arm resolves through originals (handles key
            // the map under renaming); exact key wins when present.
            let live = if snap.entities.contains_key(&id) {
                Some(id.clone())
            } else {
                snap.entities
                    .keys()
                    .find(|k| snap.original_id(k) == id.as_str())
                    .cloned()
            };
            let Some(id) = live else {
                return SymbolResolution::Unknown;
            };
            if snap.ambiguous_symbols.contains(&id) {
                return SymbolResolution::Ambiguous(vec![file.to_string()]);
            }
            return SymbolResolution::Unique(file.to_string());
        }
        let Some((files, merged)) = self.by_name.get(name) else {
            return SymbolResolution::Unknown;
        };
        match files.len() {
            0 => SymbolResolution::Unknown,
            1 => {
                let only = files.iter().next().expect("one defining file").clone();
                if *merged {
                    SymbolResolution::Ambiguous(vec![only])
                } else {
                    SymbolResolution::Unique(only)
                }
            }
            _ => SymbolResolution::Ambiguous(files.iter().cloned().collect()),
        }
    }

    /// [`callers_known`], answered from the index.
    pub fn callers_known(&self, snap: &Snapshot, symbol: &str) -> Option<Vec<String>> {
        let callers = self.callers_of(snap, symbol);
        if self.symbol_held(snap, symbol) || !callers.is_empty() {
            Some(callers)
        } else {
            None
        }
    }

    /// [`callers_of`], answered from the index.
    pub fn callers_of(&self, snap: &Snapshot, symbol: &str) -> Vec<String> {
        let name = query_name(symbol);
        if name.is_empty() {
            return Vec::new();
        }
        let mut callers = BTreeSet::new();
        for edge in self.calls.get(name).into_iter().flatten() {
            if snap.ambiguous_symbols.contains(&edge.target_id) {
                continue;
            }
            callers.insert(edge.source.clone());
        }
        callers.into_iter().collect()
    }

    /// [`symbol_held`], answered from the index.
    fn symbol_held(&self, snap: &Snapshot, symbol: &str) -> bool {
        let name = symbol.trim();
        if name.is_empty() {
            return false;
        }
        if name.starts_with("symbol:") && snap.entities.contains_key(name) {
            return true;
        }
        self.by_name.contains_key(query_name(name))
    }

    /// [`subject_revision`], answered from the index.
    ///
    /// The scan takes the newest evidence seq over three sets; the index stores
    /// each set's maximum at build time, and `max` is associative, so the answer
    /// is the same number without touching an entity per query.
    pub fn subject_revision(&self, snap: &Snapshot, symbol: &str) -> Option<u64> {
        let file = match self.resolution(snap, symbol) {
            SymbolResolution::Unique(file) => file,
            SymbolResolution::Ambiguous(_) | SymbolResolution::Unknown => return None,
        };
        let name = query_name(symbol);
        if name.is_empty() {
            return None;
        }
        let mut newest: Option<u64> = None;
        let mut bump = |seq: u64| newest = Some(newest.map_or(seq, |seen| seen.max(seq)));
        for seq in [
            self.file_evidence_max.get(&file),
            self.symbol_evidence_max.get(&file),
            self.calls_evidence_max.get(name),
        ]
        .into_iter()
        .flatten()
        {
            bump(*seq);
        }
        newest
    }
}

/// The `file:` path (`src/lib.rs`) that defines exactly `symbol`, if exactly one
/// file does.
///
/// `symbol` may be a bare name (`promote`) or an already-canonical id
/// (`symbol:src/lib.rs::promote`); anything else — a `file:` id, a claim, an empty
/// string — is not a symbol and is refused. A name with two defining files has no
/// single answer and returns `None`.
pub fn defining_file(snap: &Snapshot, symbol: &str) -> Option<String> {
    match symbol_resolution(snap, symbol) {
        SymbolResolution::Unique(file) => Some(file),
        SymbolResolution::Ambiguous(_) | SymbolResolution::Unknown => None,
    }
}

/// How the world resolves `symbol`: exactly one file, several, or none.
///
/// This is [`defining_file`] with the *cause* kept. A bare name is resolved by
/// collecting every defining file: two or more files is `Ambiguous` (sorted, so
/// the answer is deterministic), and a name whose only file holds a merged id
/// is `Ambiguous` with that file, because the cause is still "more than one
/// definition", not "no such name". A canonical id carries its file and is
/// `Unknown` only when the world does not hold it.
pub fn symbol_resolution(snap: &Snapshot, symbol: &str) -> SymbolResolution {
    let name = symbol.trim();
    if name.is_empty() {
        return SymbolResolution::Unknown;
    }
    if let Some(rest) = name.strip_prefix("symbol:") {
        // A canonical id carries its file, so answering it needs no search — but
        // it still must name a symbol this world holds, and must not be a merge.
        let Some((file, _)) = rest.rsplit_once("::") else {
            return SymbolResolution::Unknown;
        };
        let id = format!("symbol:{rest}");
        // Canonical arm resolves through originals under renaming.
        let live = if snap.entities.contains_key(&id) {
            Some(id.clone())
        } else {
            snap.entities
                .keys()
                .find(|k| snap.original_id(k) == id.as_str())
                .cloned()
        };
        let Some(id) = live else {
            return SymbolResolution::Unknown;
        };
        if snap.ambiguous_symbols.contains(&id) {
            return SymbolResolution::Ambiguous(vec![file.to_string()]);
        }
        return SymbolResolution::Unique(file.to_string());
    }
    let (files, merged) = defining_files(snap, name);
    match files.len() {
        0 => SymbolResolution::Unknown,
        1 => {
            let only = files.into_iter().next().expect("one defining file");
            if merged {
                SymbolResolution::Ambiguous(vec![only])
            } else {
                SymbolResolution::Unique(only)
            }
        }
        _ => SymbolResolution::Ambiguous(files.into_iter().collect()),
    }
}

/// Every file that defines the bare `name`, and whether any of those definitions
/// was merged into one id by the fold.
fn defining_files(snap: &Snapshot, name: &str) -> (BTreeSet<String>, bool) {
    let mut files = BTreeSet::new();
    let mut merged = false;
    for id in snap.entities.keys() {
        let Some(rest) = snap.original_id(id).strip_prefix("symbol:") else {
            continue;
        };
        let Some((file, defined)) = rest.rsplit_once("::") else {
            // `symbol:{name}` with no file: the world knows the name but not where
            // it is defined, which is not an answer to "which file".
            continue;
        };
        if defined == name {
            if snap.ambiguous_symbols.contains(id) {
                merged = true;
            }
            files.insert(file.to_string());
        }
    }
    (files, merged)
}

/// The symbols that hold a `CALLS` edge to `symbol`, sorted and deduped.
///
/// Matches both target shapes the world can hold: a canonical
/// `symbol:{file}::{name}` id (the normal case, bound in the fold's second pass)
/// and a bare callee name (a direct `rel|CALLS|` observation keeps its own
/// contract). An ambiguous callee id is skipped rather than counted: its callers
/// belong to two definitions, and this answer names one set.
///
/// The query may be a bare name (`beta`) or a canonical id
/// (`symbol:src/a.rs::beta`); both ask the same question and get the same set.
/// A caller set is a property of the callee name, not of one definition, so the
/// canonical form does not narrow it — that narrowing is exactly what
/// `defining_file` refuses to guess at for an ambiguous name.
///
/// An empty result therefore means either "nothing recorded a call" or "the
/// callee is a merge"; the seam cannot distinguish those on this action (finding
/// 1 above), which is why `symbol_resolution` refuses the merge case first.
pub fn callers_of(snap: &Snapshot, symbol: &str) -> Vec<String> {
    let name = query_name(symbol);
    if name.is_empty() {
        return Vec::new();
    }
    let mut callers = BTreeSet::new();
    for edge in &snap.edges {
        if edge.predicate != RelationType::Calls {
            continue;
        }
        let target = &edge.target.0;
        if !targets_name(snap.original_id(target), name) || snap.ambiguous_symbols.contains(target)
        {
            continue;
        }
        callers.insert(edge.source.0.clone());
    }
    callers.into_iter().collect()
}

/// The caller set for `symbol`, or `None` when the world cannot answer for that
/// name at all.
///
/// `Some(callers)` when the snapshot holds the name as an entity (some
/// `symbol:{file}::{name}`, or the canonical id itself) **or** records an inbound
/// `CALLS` edge for it; `None` when it does neither. The distinction is what
/// lets a `ListCallers` replay abstain: an absent name must not answer the empty
/// string as though "nobody calls it" were a fact.
pub fn callers_known(snap: &Snapshot, symbol: &str) -> Option<Vec<String>> {
    let callers = callers_of(snap, symbol);
    if symbol_held(snap, symbol) || !callers.is_empty() {
        Some(callers)
    } else {
        None
    }
}

/// Does the snapshot hold `symbol` as an entity? A bare name is held when some
/// `symbol:{file}::{name}` entity exists; a canonical id when that exact id does.
fn symbol_held(snap: &Snapshot, symbol: &str) -> bool {
    let name = symbol.trim();
    if name.is_empty() {
        return false;
    }
    if name.starts_with("symbol:") && snap.entities.contains_key(name) {
        return true;
    }
    let bare = query_name(name);
    snap.entities.keys().any(|id| {
        id.strip_prefix("symbol:")
            .and_then(|rest| rest.rsplit_once("::"))
            .is_some_and(|(_, defined)| defined == bare)
    })
}

/// The newest observation seq that touched what the answer about `symbol`
/// depends on: the pin [`SnapshotWorld`] reports through `revision_for`.
///
/// Read from the fold's own evidence, never from a path scan:
///
/// - the `file:{file}` entity defining `symbol` — a changed file re-emits a
///   fingerprint-bearing file observation, so a content change moves this;
/// - every `symbol:{file}::*` entity — a definition added, removed or moved in
///   the file moves this;
/// - the provenance of every `CALLS` edge whose target is `symbol` — adding or
///   removing a caller changes what `callers_of` answers.
///
/// So an append that touches none of those cannot move the number, and a change
/// to any of them must. Removing the newest edge can lower the number below a
/// recorded pin; that reads as "the world changed" and the replay abstains —
/// the safe direction, never a stale answer.
///
/// `None` when the world cannot name the symbol's defining file (a merge, an
/// empty name, a symbol it does not hold): there is nothing to scope, and a
/// replay treats `None` as "not the recorded world".
pub fn subject_revision(snap: &Snapshot, symbol: &str) -> Option<u64> {
    let file = defining_file(snap, symbol)?;
    let name = query_name(symbol);
    if name.is_empty() {
        return None;
    }
    let file_id = format!("file:{file}");
    let symbol_prefix = format!("symbol:{file}::");
    let mut newest: Option<u64> = None;
    let mut bump = |seq: u64| newest = Some(newest.map_or(seq, |seen| seen.max(seq)));
    if let Some(entity) = snap.entities.get(&file_id) {
        for seq in &entity.evidence {
            bump(*seq);
        }
    }
    for (id, entity) in &snap.entities {
        if snap.original_id(id).starts_with(&symbol_prefix) {
            for seq in &entity.evidence {
                bump(*seq);
            }
        }
    }
    for edge in &snap.edges {
        if edge.predicate != RelationType::Calls
            || !targets_name(snap.original_id(&edge.target.0), name)
        {
            continue;
        }
        for seq in &edge.provenance {
            bump(*seq);
        }
    }
    newest
}

/// The name a query symbol asks about: `alpha` stays `alpha` and
/// `symbol:src/a.rs::alpha` becomes `alpha`. A `file:` id or an empty string is
/// returned as-is, which then matches no symbol.
fn query_name(symbol: &str) -> &str {
    let name = symbol.trim();
    match name.strip_prefix("symbol:") {
        Some(rest) => rest.rsplit_once("::").map(|(_, name)| name).unwrap_or(rest),
        None => name,
    }
}

/// Does a `CALLS` edge target name `name`? A canonical id matches on its last
/// `::` segment; a bare callee name matches itself.
fn targets_name(target: &str, name: &str) -> bool {
    target == name
        || target
            .strip_prefix("symbol:")
            .and_then(|rest| rest.rsplit_once("::"))
            .is_some_and(|(_, defined)| defined == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
    use physis_query::Entity;

    fn fixture() -> Snapshot {
        let mut snap = Snapshot::default();
        for (kind, key) in [("file", "src/a.py"), ("symbol", "src/a.py::helper")] {
            let id = EntityId::new(kind, key);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: kind.into(),
                    label: key.into(),
                    evidence: vec![1],
                },
            );
        }
        snap.edges.push(Relation {
            source: EntityId::new("symbol", "src/a.py::helper"),
            predicate: RelationType::Calls,
            target: EntityId::new("symbol", "src/a.py::helper"),
            confidence: 0.9,
            provenance: vec![1],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        snap
    }

    /// Symbol resolution + index answers are identical named vs
    /// renamed: the reflex world parses denotations via originals.
    #[test]
    fn reflex_resolution_invariant_under_opaque_renaming() {
        let named = fixture();
        let mut renamed = fixture();
        renamed.apply_opaque("");
        for snap in [&named, &renamed] {
            assert_eq!(
                symbol_resolution(snap, "helper"),
                SymbolResolution::Unique("src/a.py".into())
            );
            assert_eq!(
                symbol_resolution(snap, "symbol:src/a.py::helper"),
                SymbolResolution::Unique("src/a.py".into())
            );
            let index = SymbolIndex::build(snap);
            assert_eq!(
                index.resolution(snap, "helper"),
                SymbolResolution::Unique("src/a.py".into())
            );
        }
    }
}
