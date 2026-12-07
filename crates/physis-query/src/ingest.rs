//! Ingest: turn one scan plus the existing log into the observations to append.
//!
//! One function, two callers. `Runtime::observe` in the open workspace and
//! `physis-context observe` in the commercial product both run discovery, and
//! both need the same two things: skip facts the log already holds, and state
//! the facts that are no longer true. The second half is where the product was
//! blind — it appended raw scan output, so a deleted file stayed live in the
//! shipped world and every observe re-appended the whole git history.
//!
//! Commercial boundary: `COMMERCIAL_ALLOWLIST.txt` denies `crates/physis-runtime`
//! to the product, so `Runtime::observe` is not available to it. That is why
//! this lives in `physis-query`, which the product may link. Two callers of one
//! function is the point; a second copy of the mechanism inside the product is
//! the failure mode this module exists to prevent.
//!
//! Liveness vocabulary, shared with the fold in [`crate::engine`]:
//!   - `fs removed:<file:…|dir:…>` / `fs restored:<…>` — a path that came or went
//!   - `rust removed:symbol:<path>::<name>` / `restored:symbol:<…>` — a
//!     definition that came or went inside a file that is still there
//!   - `host gone:<id>` — a process, service, socket or machine that stopped
//!
//! Pure: it reads the log and the scan and returns what to append. Nothing here
//! touches the filesystem or the store, so both callers keep control of the
//! single batched write.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use physis_kernel::Observation;

use crate::engine::is_host_entity_subject;

/// Sources whose observations are content-bearing: a fact is new when its
/// `(source, subject, body)` triple is new, so a file whose bytes changed
/// re-enters the log while an unchanged tree appends nothing. Everything else
/// (scan/git/harness summaries) dedupes by `(source, subject)`.
fn is_content_source(src: &str) -> bool {
    // `doc` is content-bearing: a comment whose text changed must re-enter the
    // log, so dedupe keys on (source, subject, body) like code facts, not just
    // (source, subject).
    matches!(src, "fs" | "cargo" | "host" | "doc" | "language")
        || src.starts_with("host-remote:")
        || src.starts_with("company:")
        || is_code_source(src)
}

/// Sources that carry parsed code structure — definitions, imports, call
/// edges — for any language this build can parse.
///
/// One predicate rather than a literal per site: when TypeScript and Python
/// arrived, the graph fold, the liveness passes and the freshness ledger were
/// each gated on the literal `"rust"`. A `typescript` observation would have
/// been written to the log and then silently ignored by every consumer, which
/// reads as "the feature does nothing" rather than as a wiring bug. Adding a
/// language must now mean adding it here, once.
///
/// The subject grammar is shared across all of these: `{path}#{lineno}:{kind}
/// {name}`, `rel|PRED|a|b`, `relations-scanned:{path}`. Nothing downstream
/// needs to know which grammar produced an observation.
pub fn is_code_source(src: &str) -> bool {
    matches!(src, "rust" | "typescript" | "python" | "go")
}

/// Everything one scan wants to add to the log: the facts it has never seen,
/// plus the tombstones and restorations that make the world honest.
///
/// `truncated` disables every liveness pass. A capped scan (`max_files`) read
/// only part of the tree, so its absences are not evidence of deletion; before
/// the guard, `observe --max-files 1` over a three-file tree tombstoned the two
/// files it had not read, and those fabrications stay in the log forever.
///
/// `host` enables the host pass only when the scan actually collected host
/// state: a repo-only observe must never tombstone host entities.
pub fn pending_observations(
    existing: &[Observation],
    found: &[Observation],
    truncated: bool,
    host: bool,
) -> Vec<Observation> {
    pending_observations_excluding(existing, found, truncated, host, &BTreeSet::new())
}

/// As [`pending_observations`], with the paths this pass did not read because
/// they were unchanged on disk.
///
/// A skipped path is *present*: the fs liveness pass must not tombstone it. Its
/// facts were not *seen*: the symbol liveness pass must not report them removed.
/// Those are the only two places the distinction matters, and both already had
/// the vocabulary for it ("a file this scan did not read").
pub fn pending_observations_excluding(
    existing: &[Observation],
    found: &[Observation],
    truncated: bool,
    host: bool,
    skipped: &BTreeSet<String>,
) -> Vec<Observation> {
    let subject_known: HashSet<String> = existing
        .iter()
        .map(|o| format!("{}|{}", o.source.0, o.subject))
        .collect();
    let triple_known: HashSet<String> = existing
        .iter()
        .filter(|o| is_content_source(&o.source.0))
        .map(|o| format!("{}|{}|{}", o.source.0, o.subject, o.body))
        .collect();

    let latest: BTreeMap<(&str, &str), &str> = existing
        .iter()
        .map(|o| ((o.source.0.as_str(), o.subject.as_str()), o.body.as_str()))
        .collect();
    let mut pending: Vec<Observation> = Vec::new();
    for o in found {
        let key = if is_content_source(&o.source.0) {
            format!("{}|{}|{}", o.source.0, o.subject, o.body)
        } else {
            format!("{}|{}", o.source.0, o.subject)
        };
        let known = if (o.source.0 == "fs" && o.subject.starts_with("file:"))
            || o.source.0.starts_with("company:")
            || (is_code_source(&o.source.0) && o.subject.starts_with("relations-scanned:"))
        {
            latest
                .get(&(o.source.0.as_str(), o.subject.as_str()))
                .copied()
                == Some(o.body.as_str())
        } else if is_content_source(&o.source.0) {
            triple_known.contains(&key)
        } else {
            subject_known.contains(&key)
        };
        if !known {
            pending.push(o.clone());
        }
    }
    let fresh = |o: &Observation| -> bool {
        let key = format!("{}|{}|{}", o.source.0, o.subject, o.body);
        !triple_known.contains(&key)
    };

    let complete = !truncated;
    let read_now: HashSet<&str> = found
        .iter()
        .filter(|o| o.source.0 == "fs")
        .map(|o| o.subject.as_str())
        .collect();
    // Present but unread: alive for the fs pass, outside the code passes.
    let scanned: HashSet<&str> = read_now
        .iter()
        .copied()
        .chain(skipped.iter().map(String::as_str))
        .collect();

    // ── fs liveness ─────────────────────────────────────────────────────────
    // Deletion tombstones: files/dirs the log knows are alive but the scan did
    // not find were removed. The body carries the last known seq, so a
    // delete → recreate → delete sequence produces a DIFFERENT tombstone and the
    // second removal is not swallowed by the dedupe.
    //
    // Restorations are the symmetric case and need their own marker: a file
    // restored with identical content (git checkout, revert) has the SAME
    // `(source, subject, body)` triple as its original observation, so dedupe
    // alone can never revive it.
    let mut live: BTreeMap<String, u64> = BTreeMap::new();
    let mut dead: BTreeMap<String, u64> = BTreeMap::new();
    for o in existing {
        if o.source.0 != "fs" {
            continue;
        }
        if let Some(subj) = o.subject.strip_prefix("removed:") {
            if subj.starts_with("file:") || subj.starts_with("dir:") {
                live.remove(subj);
                dead.insert(subj.to_string(), o.seq);
            }
        } else if let Some(subj) = o.subject.strip_prefix("restored:") {
            // A restoration moves the path back to live, exactly as
            // build_snapshot's liveness pass does. Without this arm a restored
            // file stayed in `dead`, so the NEXT delete re-emitted a tombstone
            // byte-identical to the first one and the dedupe swallowed it —
            // leaving a file that no longer exists live in the world. `live`
            // takes the restoration's seq, which is what makes the following
            // tombstone differ.
            if subj.starts_with("file:") || subj.starts_with("dir:") {
                dead.remove(subj);
                live.insert(subj.to_string(), o.seq);
            }
        } else if o.subject.starts_with("file:") || o.subject.starts_with("dir:") {
            dead.remove(&o.subject);
            live.insert(o.subject.clone(), o.seq);
        }
    }
    for (subject, last_seq) in live.iter().filter(|_| complete) {
        if scanned.contains(subject.as_str()) {
            continue;
        }
        let tombstone = Observation::new("fs", format!("removed:{subject}"))
            .with_body(format!(
                "{subject} no longer present (last seen seq {last_seq})"
            ))
            .by("scan_fs");
        if fresh(&tombstone) {
            pending.push(tombstone);
        }
    }
    for (subject, removal_seq) in dead.iter().filter(|_| complete) {
        if !scanned.contains(subject.as_str()) {
            continue;
        }
        // If the plain file observation was already appended above, it revives
        // the path; a marker would be redundant. Only an identical-to-history
        // restore needs the explicit statement.
        let plain_known = found
            .iter()
            .find(|o| o.source.0 == "fs" && o.subject == *subject)
            .map(|o| format!("fs|{}|{}", o.subject, o.body))
            .map(|k| triple_known.contains(&k))
            .unwrap_or(false);
        if !plain_known {
            continue; // the fresh observation itself revives the path
        }
        let restored = Observation::new("fs", format!("restored:{subject}"))
            .with_body(format!(
                "{subject} present again (previous removal seq {removal_seq})"
            ))
            .by("scan_fs");
        if fresh(&restored) {
            pending.push(restored);
        }
    }

    // ── symbol liveness ─────────────────────────────────────────────────────
    // A definition the log holds, in a file this scan DID read, that this scan
    // did not see, has been renamed or deleted.
    //
    // Keyed on `(path, name)`, never the raw subject: the subject carries a
    // line number, so a function that only moved lines must not look removed.
    // `#[test]` facts are skipped on both sides because every test in a file
    // collapses to one entity id (banked finding F7).
    if complete {
        let scanned_paths: HashSet<&str> = read_now
            .iter()
            .filter_map(|s| s.strip_prefix("file:"))
            .collect();
        let seen_symbols: BTreeSet<String> = found
            .iter()
            .filter(|o| is_code_source(&o.source.0))
            .filter_map(|o| rust_symbol_id(&o.subject))
            .collect();
        // The log's live symbols per path, with existing symbol tombstones
        // already applied, plus the tombstones themselves so an identical
        // re-observation can be revived explicitly.
        //
        // The source is carried alongside each symbol because a tombstone has
        // to be written under the language its fact came from. A TypeScript
        // symbol tombstoned as `rust` would be invisible to the TypeScript
        // liveness pass, so deleting the function would leave it live forever.
        let mut logged: BTreeMap<String, BTreeMap<String, (u64, &str)>> = BTreeMap::new();
        let mut dead_symbols: BTreeMap<String, (u64, &str)> = BTreeMap::new();
        for o in existing {
            if !is_code_source(&o.source.0) {
                continue;
            }
            if let Some(id) = o.subject.strip_prefix("removed:symbol:") {
                dead_symbols.insert(id.to_string(), (o.seq, o.source.0.as_str()));
                if let Some((path, name)) = id.rsplit_once("::") {
                    if let Some(names) = logged.get_mut(path) {
                        names.remove(name);
                    }
                }
                continue;
            }
            if let Some(id) = rust_symbol_id(&o.subject) {
                if let Some((path, name)) = id.rsplit_once("::") {
                    logged
                        .entry(path.to_string())
                        .or_default()
                        .insert(name.to_string(), (o.seq, o.source.0.as_str()));
                }
            }
        }
        let symbol_triple = |id: &str| -> Option<String> {
            found
                .iter()
                .find(|o| {
                    is_code_source(&o.source.0) && rust_symbol_id(&o.subject).as_deref() == Some(id)
                })
                // The source belongs in the key: the same subject under two
                // languages is two facts, and the log dedupes on the triple.
                .map(|o| format!("{}|{}|{}", o.source.0, o.subject, o.body))
        };
        for (path, names) in &logged {
            if !scanned_paths.contains(path.as_str()) {
                continue; // the file was not read: absence proves nothing
            }
            for (name, (last_seq, source)) in names {
                let id = format!("{path}::{name}");
                if seen_symbols.contains(&id) {
                    continue;
                }
                let tombstone = Observation::new(*source, format!("removed:symbol:{id}"))
                    .with_body(format!(
                        "symbol {id} no longer present (last seen seq {last_seq})"
                    ))
                    .by(format!("scan_{source}"));
                if fresh(&tombstone) {
                    pending.push(tombstone);
                }
            }
        }
        for (id, (removal_seq, source)) in &dead_symbols {
            if !seen_symbols.contains(id) {
                continue;
            }
            // A plain fact the dedupe already knows revives the symbol with no
            // new observation, so the tombstone needs its own explicit
            // restoration — the same asymmetry files have.
            let plain_known = symbol_triple(id)
                .map(|k| triple_known.contains(&k))
                .unwrap_or(false);
            if !plain_known {
                continue;
            }
            let restored = Observation::new(*source, format!("restored:symbol:{id}"))
                .with_body(format!(
                    "symbol {id} present again (previous removal seq {removal_seq})"
                ))
                .by(format!("scan_{source}"));
            if fresh(&restored) {
                pending.push(restored);
            }
        }
    }

    // Current relationship inventory is known only after successful parsing.
    // Historical observations remain evidence; removal/restoration changes the view.
    //
    // `parsed` is keyed by (source, path), not path alone: the receipt says
    // "this file parsed completely", and a file's language is part of that
    // claim. Keying on path alone would let a TypeScript receipt license the
    // removal of a Rust edge that happened to share the path.
    if complete {
        let parsed: HashSet<(&str, &str)> = found
            .iter()
            .filter(|o| is_code_source(&o.source.0))
            .filter_map(|o| {
                o.subject
                    .strip_prefix("relations-scanned:")
                    .map(|p| (o.source.0.as_str(), p))
            })
            .collect();
        let seen: HashSet<(&str, &str)> = found
            .iter()
            .filter(|o| is_code_source(&o.source.0) && rust_relation_path(&o.subject).is_some())
            .map(|o| (o.source.0.as_str(), o.subject.as_str()))
            .collect();
        let mut live: BTreeMap<String, (u64, &str)> = BTreeMap::new();
        let mut dead: BTreeMap<String, (u64, &str)> = BTreeMap::new();
        for o in existing.iter().filter(|o| is_code_source(&o.source.0)) {
            let src = o.source.0.as_str();
            if let Some(id) = o
                .subject
                .strip_prefix("removed:")
                .filter(|id| rust_relation_path(id).is_some())
            {
                live.remove(id);
                dead.insert(id.to_string(), (o.seq, src));
            } else if let Some(id) = o
                .subject
                .strip_prefix("restored:")
                .filter(|id| rust_relation_path(id).is_some())
            {
                dead.remove(id);
                live.insert(id.to_string(), (o.seq, src));
            } else if rust_relation_path(&o.subject).is_some() {
                dead.remove(&o.subject);
                live.insert(o.subject.clone(), (o.seq, src));
            }
        }
        for (id, (seq, source)) in live {
            if parsed.contains(&(source, rust_relation_path(&id).unwrap()))
                && !seen.contains(&(source, id.as_str()))
            {
                pending.push(
                    Observation::new(source, format!("removed:{id}"))
                        .with_body(format!(
                            "relationship absent from parsed file (last seen seq {seq})"
                        ))
                        .by(format!("scan_{source}")),
                );
            }
        }
        for (id, (seq, source)) in dead {
            if seen.contains(&(source, id.as_str()))
                && !pending
                    .iter()
                    .any(|o| o.source.0 == source && o.subject == id)
            {
                pending.push(
                    Observation::new(source, format!("restored:{id}"))
                        .with_body(format!(
                            "relationship present again (previous removal seq {seq})"
                        ))
                        .by(format!("scan_{source}")),
                );
            }
        }
    }

    // ── host liveness (H0) ──────────────────────────────────────────────────
    // Mirrors the fs mechanism: a host entity the log knows but this pass did
    // not see is gone — exited process, stopped service, closed socket. The body
    // carries the last known seq so a re-emit after a re-observation is never
    // swallowed by the dedupe.
    if host {
        let mut live: BTreeMap<String, u64> = BTreeMap::new();
        let mut dead = BTreeSet::new();
        for o in existing {
            if o.source.0 != "host" {
                continue;
            }
            if let Some(base) = o.subject.strip_prefix("gone:") {
                live.remove(base);
                dead.insert(base.to_string());
            } else if is_host_entity_subject(&o.subject) {
                live.insert(o.subject.clone(), o.seq);
                dead.remove(&o.subject);
            }
        }
        let ifaces_complete = found.iter().any(|o| {
            o.source.0 == "host" && o.subject == "scan:host:ifaces" && o.body == "complete"
        });
        let routes_complete = found.iter().any(|o| {
            o.source.0 == "host" && o.subject == "scan:host:routes" && o.body == "complete"
        });
        let scanned_host: HashSet<&str> = found
            .iter()
            .filter(|o| o.source.0 == "host")
            .filter(|o| is_host_entity_subject(&o.subject))
            .map(|o| o.subject.as_str())
            .collect();
        for (subject, last_seq) in &live {
            if scanned_host.contains(subject.as_str())
                || (subject.starts_with("iface:") && !ifaces_complete)
                || (subject.starts_with("route:") && !routes_complete)
            {
                continue;
            }
            let gone = Observation::new("host", format!("gone:{subject}"))
                .with_body(format!(
                    "{subject} no longer present (last seen seq {last_seq})"
                ))
                .by("host_scan");
            if fresh(&gone) {
                pending.push(gone);
            }
        }
        for o in found {
            if o.source.0 == "host"
                && dead.contains(&o.subject)
                && !pending
                    .iter()
                    .any(|p| p.source == o.source && p.subject == o.subject)
            {
                pending.push(o.clone());
            }
        }
    }

    pending
}

/// Entity ids a `removed:` / `restored:` tombstone may name: files and
/// directories first (the original mechanism), then symbols — a function that
/// no longer exists must leave the world exactly like a file that no longer
/// exists.
pub fn is_liveness_id(subject: &str) -> bool {
    subject.starts_with("file:") || subject.starts_with("dir:") || subject.starts_with("symbol:")
}

/// The world id a `rust` definition fact produces, or `None` for facts that are
/// not definitions (`rel|...` relations) and for `#[test]` attributes.
///
/// `#[test]` is excluded deliberately: `scan.rs` emits `{rel}#{lineno}:test {fn_name}`
/// on the attribute line — it is a test marker, not a symbol definition. The graph
/// layer builds a distinct `test:{rel}::{fn_name}` entity from it (banked finding
/// F7), so this function returns `None` and manufactures no `symbol:` def. Toggling
/// liveness on a test entity must not drop the `fn` definition beside it.
pub fn rust_symbol_id(subject: &str) -> Option<String> {
    let (path, item) = subject.split_once('#')?;
    let rest = item.split_once(':').map(|(_, r)| r).unwrap_or(item);
    let (kind, name) = rest.split_once(' ').unwrap_or((rest, rest));
    if kind == "test" {
        return None;
    }
    Some(format!("{path}::{name}"))
}

/// File owning the relationship types for which discovery emits a census.
pub(crate) fn rust_relation_path(subject: &str) -> Option<&str> {
    let mut p = subject.strip_prefix("rel|")?.splitn(3, '|');
    let predicate = p.next()?;
    let source = p.next()?;
    p.next()?;
    match predicate {
        "CALLS" | "MAY_CALL" => source.rsplit_once("::").map(|(path, _)| path),
        "OWNED_BY" => Some(source),
        "IMPORTS" | "IMPORTS_CRATE" => Some(source),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(source: &str, subject: &str, body: &str) -> Observation {
        Observation::new(source, subject).with_body(body).by("test")
    }

    /// Append a batch the way the store does: sequence numbers increase. It
    /// matters — a tombstone body carries the seq it supersedes, so with a
    /// constant seq every tombstone would look identical.
    fn with_seqs(mut batch: Vec<Observation>, next: u64) -> Vec<Observation> {
        for (i, o) in batch.iter_mut().enumerate() {
            o.seq = next + i as u64;
        }
        batch
    }

    #[test]
    fn removed_calls_disappear_and_identical_calls_can_return() {
        let relation = "rel|CALLS|src/a.rs::caller|target";
        let base = vec![
            obs("fs", "file:src/a.rs", "old"),
            obs("rust", "src/a.rs#1:fn caller", "function caller"),
            obs("rust", "src/a.rs#2:fn target", "function target"),
            obs("rust", "relations-scanned:src/a.rs", "old"),
            obs("rust", relation, "call"),
        ];
        let mut log = with_seqs(base.clone(), 1);
        let without: Vec<_> = base
            .iter()
            .filter(|o| o.subject != relation)
            .cloned()
            .collect();
        // Incomplete and unparsed scans cannot assert that a call vanished.
        assert!(!pending_observations(&log, &without, true, false)
            .iter()
            .any(|o| o.subject.starts_with("removed:rel|")));
        let unparsed: Vec<_> = without
            .iter()
            .filter(|o| !o.subject.starts_with("relations-scanned:"))
            .cloned()
            .collect();
        assert!(!pending_observations(&log, &unparsed, false, false)
            .iter()
            .any(|o| o.subject.starts_with("removed:rel|")));
        for _ in 0..2 {
            let pending = pending_observations(&log, &without, false, false);
            assert!(
                pending
                    .iter()
                    .any(|o| o.subject == format!("removed:{relation}")),
                "call removal must be recorded"
            );
            let next = log.len() as u64 + 1;
            log.extend(with_seqs(pending, next));
            let snap = crate::engine::build_snapshot(&log, None, None);
            assert!(!snap
                .edges
                .iter()
                .any(|e| e.predicate == physis_kernel::RelationType::Calls));
            let pending = pending_observations(&log, &base, false, false);
            let next = log.len() as u64 + 1;
            log.extend(with_seqs(pending, next));
            let snap = crate::engine::build_snapshot(&log, None, None);
            assert_eq!(
                snap.edges
                    .iter()
                    .filter(|e| e.predicate == physis_kernel::RelationType::Calls)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn reverting_file_bytes_is_a_current_observation_not_a_duplicate() {
        let a = obs("fs", "file:src/a.rs", "fingerprint-a");
        let b = obs("fs", "file:src/a.rs", "fingerprint-b");
        let log = with_seqs(vec![a.clone(), b.clone()], 1);
        assert!(pending_observations(&log, &[b], false, false).is_empty());
        let pending = pending_observations(&log, &[a], false, false);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].body, "fingerprint-a");
    }

    #[test]
    fn an_unchanged_rescan_produces_nothing() {
        let found = vec![
            obs("fs", "file:src/a.rs", "bytes:10 fnv:aa"),
            obs("rust", "src/a.rs#1:fn alpha", "function alpha"),
        ];
        let existing: Vec<Observation> = found.clone();
        assert!(
            pending_observations(&existing, &found, false, false).is_empty(),
            "re-observing an unchanged tree must append nothing"
        );
    }

    #[test]
    fn a_deleted_file_becomes_a_tombstone_and_the_second_delete_a_new_one() {
        let found = vec![obs("fs", "file:src/a.rs", "bytes:10 fnv:aa")];
        let mut existing = found.clone();
        let pending = pending_observations(&existing, &[], false, false);
        assert_eq!(pending.len(), 1, "one tombstone expected: {pending:?}");
        assert_eq!(pending[0].subject, "removed:file:src/a.rs");
        let mut seq = 1;
        existing.extend(with_seqs(pending, seq));

        // Already dead and still absent: nothing to say.
        assert!(
            pending_observations(&existing, &[], false, false).is_empty(),
            "an already-dead path emits nothing further"
        );

        // Restore identical bytes: the plain fact is already known, so only an
        // explicit restoration marker can revive it.
        seq += 1;
        let pending = pending_observations(&existing, &found, false, false);
        assert_eq!(pending.len(), 1, "restoration marker expected");
        assert_eq!(pending[0].subject, "restored:file:src/a.rs");
        existing.extend(with_seqs(pending, seq));

        // Delete again. The tombstone must differ from the first one — a
        // byte-identical body would be swallowed by the dedupe and the file
        // would stay live in the world.
        let pending = pending_observations(&existing, &[], false, false);
        assert_eq!(pending.len(), 1, "second removal expected: {pending:?}");
        assert_eq!(pending[0].subject, "removed:file:src/a.rs");
        assert_ne!(
            pending[0].body, "file:src/a.rs no longer present (last seen seq 0)",
            "the second tombstone must not be a copy of the first"
        );
    }

    #[test]
    fn a_truncated_scan_produces_no_tombstone_at_all() {
        let existing = vec![
            obs("fs", "file:src/a.rs", "bytes:10 fnv:aa"),
            obs("fs", "file:src/b.rs", "bytes:10 fnv:bb"),
            obs("rust", "src/a.rs#1:fn alpha", "function alpha"),
        ];
        let found = vec![obs("fs", "file:src/a.rs", "bytes:10 fnv:aa")];
        assert!(
            pending_observations(&existing, &found, true, false).is_empty(),
            "absence from a capped scan is not evidence of deletion"
        );
    }

    #[test]
    fn a_renamed_symbol_is_tombstoned_and_a_line_shift_is_not() {
        let existing = vec![
            obs("fs", "file:src/a.rs", "bytes:10 fnv:aa"),
            obs("rust", "src/a.rs#1:fn alpha", "function alpha"),
            obs("rust", "src/a.rs#9:fn beta", "function beta"),
        ];
        // Same file, `alpha` gone, `beta` only moved lines. The moved fact is a
        // new observation (its subject carries the new line number) and no
        // tombstone may name it: liveness is keyed on (path, name).
        let found = vec![
            obs("fs", "file:src/a.rs", "bytes:10 fnv:aa"),
            obs("rust", "src/a.rs#4:fn beta", "function beta"),
        ];
        let pending = pending_observations(&existing, &found, false, false);
        let tombstones: Vec<&str> = pending
            .iter()
            .filter(|o| o.subject.starts_with("removed:"))
            .map(|o| o.subject.as_str())
            .collect();
        assert_eq!(
            tombstones,
            vec!["removed:symbol:src/a.rs::alpha"],
            "only the renamed-away definition is retired: {tombstones:?}"
        );
        assert!(
            pending.iter().any(|o| o.subject == "src/a.rs#4:fn beta"),
            "the moved definition is a new fact, not a tombstone"
        );
    }

    #[test]
    fn network_liveness_requires_a_complete_scan_and_revives_identical_facts() {
        let iface = obs("host", "iface:m:eth0", "state:up");
        let route = obs("host", "route:m:default", "via eth0");
        let existing = vec![iface.clone(), route.clone()];
        let no_evidence = pending_observations(&existing, &[], false, true);
        assert!(no_evidence.iter().all(|o| !o.subject.starts_with("gone:")));

        let complete = vec![
            obs("host", "scan:host:ifaces", "complete"),
            obs("host", "scan:host:routes", "complete"),
        ];
        let gone = pending_observations(&existing, &complete, false, true);
        assert!(gone.iter().any(|o| o.subject == "gone:iface:m:eth0"));
        assert!(gone.iter().any(|o| o.subject == "gone:route:m:default"));

        let mut history = existing;
        history.extend(gone);
        let restored = pending_observations(&history, &[iface, route], false, true);
        assert!(restored.iter().any(|o| o.subject == "iface:m:eth0"));
        assert!(restored.iter().any(|o| o.subject == "route:m:default"));
    }

    #[test]
    fn host_liveness_only_runs_when_the_scan_collected_host_state() {
        let existing = vec![obs("host", "process:1:systemd", "pid 1")];
        assert!(
            pending_observations(&existing, &[], false, false).is_empty(),
            "a repo-only observe must never tombstone host state"
        );
        let pending = pending_observations(&existing, &[], false, true);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].subject, "gone:process:1:systemd");
    }

    // ── non-Rust languages ───────────────────────────────────────────────────
    //
    // Every gate in this module used to test `source == "rust"`. A
    // TypeScript observation therefore reached the log and was then ignored by
    // every consumer: the world looked like the feature did nothing. These
    // tests exist so that silent failure cannot come back.

    #[test]
    fn typescript_observations_are_content_bearing() {
        // Not in the log: appended. Already in the log unchanged: not. Without
        // the content-source gate the whole file is re-appended every observe.
        let existing = vec![obs("typescript", "src/a.ts#1:fn alpha", "fn alpha")];
        let found = vec![
            obs("typescript", "src/a.ts#1:fn alpha", "fn alpha"),
            obs("typescript", "src/a.ts#2:fn beta", "fn beta"),
        ];
        let pending = pending_observations(&existing, &found, true, false);
        assert!(
            pending.iter().any(|o| o.subject == "src/a.ts#2:fn beta"),
            "a new TypeScript definition must be appended: {pending:?}"
        );
        assert!(
            !pending.iter().any(|o| o.subject == "src/a.ts#1:fn alpha"),
            "an unchanged TypeScript definition must not be re-appended: {pending:?}"
        );
    }

    #[test]
    fn a_deleted_typescript_symbol_is_tombstoned_under_typescript() {
        // The tombstone's source must match the fact's. A `typescript` symbol
        // tombstoned as `rust` would never be seen by this pass again, so the
        // deleted function would stay live in the world forever.
        let existing = vec![
            obs("typescript", "src/a.ts#1:fn alpha", "fn alpha"),
            obs("fs", "file:src/a.ts", "bytes:10 fnv:0"),
        ];
        let found = vec![obs("fs", "file:src/a.ts", "bytes:10 fnv:0")];
        let pending = pending_observations(&existing, &found, false, false);
        let tomb = pending
            .iter()
            .find(|o| o.subject == "removed:symbol:src/a.ts::alpha")
            .unwrap_or_else(|| panic!("expected a symbol tombstone, got {pending:?}"));
        assert_eq!(
            tomb.source.0, "typescript",
            "tombstone must carry the language its fact came from"
        );
    }

    #[test]
    fn a_deleted_typescript_call_edge_is_tombstoned() {
        // Removing a call inside a still-present file must retire the edge, and
        // only because the file re-parsed cleanly (receipt present).
        let existing = vec![
            obs("typescript", "src/a.ts#1:fn caller", "fn caller"),
            obs(
                "typescript",
                "rel|CALLS|src/a.ts::caller|helper",
                "caller calls helper",
            ),
            obs("typescript", "relations-scanned:src/a.ts", "fnv:a"),
            obs("fs", "file:src/a.ts", "bytes:10 fnv:1"),
        ];
        let found = vec![
            obs("typescript", "src/a.ts#1:fn caller", "fn caller"),
            obs("typescript", "relations-scanned:src/a.ts", "fnv:b"),
            obs("fs", "file:src/a.ts", "bytes:10 fnv:1"),
        ];
        let pending = pending_observations(&existing, &found, false, false);
        let tomb = pending
            .iter()
            .find(|o| o.subject == "removed:rel|CALLS|src/a.ts::caller|helper")
            .unwrap_or_else(|| panic!("expected a relation tombstone, got {pending:?}"));
        assert_eq!(tomb.source.0, "typescript");
    }

    #[test]
    fn a_receipt_for_one_language_does_not_retire_anothers_edges() {
        // The receipt means "this file parsed completely". Keying it on the path
        // alone would let a re-parsed TypeScript file retire a Rust edge that
        // shared the path — a fabricated deletion from an unrelated file.
        let existing = vec![
            obs(
                "rust",
                "rel|CALLS|src/x.rs::caller|helper",
                "caller calls helper",
            ),
            obs("rust", "relations-scanned:src/x.rs", "fnv:a"),
        ];
        let found = vec![obs("typescript", "relations-scanned:src/x.rs", "fnv:b")];
        let pending = pending_observations(&existing, &found, false, false);
        assert!(
            !pending
                .iter()
                .any(|o| o.subject.starts_with("removed:rel|CALLS|src/x.rs")),
            "a cross-language receipt must not tombstone another language's edge: {pending:?}"
        );
    }

    #[test]
    fn a_file_that_did_not_parse_keeps_its_edges_live() {
        // No receipt for the file means the scan never claimed to have read it
        // fully, so an absent edge is not evidence of removal.
        let existing = vec![
            obs(
                "typescript",
                "rel|CALLS|src/a.ts::caller|helper",
                "caller calls helper",
            ),
            obs("fs", "file:src/a.ts", "bytes:10 fnv:1"),
        ];
        let found = vec![obs("fs", "file:src/a.ts", "bytes:10 fnv:1")];
        let pending = pending_observations(&existing, &found, false, false);
        assert!(
            !pending
                .iter()
                .any(|o| o.subject.starts_with("removed:rel|")),
            "an unparsed file's edges must stay live: {pending:?}"
        );
    }

    #[test]
    fn python_and_typescript_symbols_do_not_collide_in_the_log() {
        // Same subject text, two languages: two facts. The dedupe key includes
        // the source, so neither is swallowed by the other.
        let existing = vec![obs("python", "pkg/b.py#1:fn alpha", "fn alpha")];
        let found = vec![obs("typescript", "src/a.py.ts#1:fn alpha", "fn alpha")];
        let pending = pending_observations(&existing, &found, true, false);
        assert_eq!(pending.len(), 1, "{pending:?}");
    }

    /// A file whose size and mtime did not move is not re-read. Its facts are
    /// absent from `found`, which must not be read as "they were removed", and
    /// its `fs` line must not be tombstoned either. The second half of the test
    /// proves the guard is doing something: without the skip set, the same scan
    /// tombstones both the file and its symbol.
    #[test]
    fn a_skipped_file_is_alive_and_its_symbols_are_not_tombstoned() {
        let log = with_seqs(
            vec![
                obs("fs", "file:src/a.rs", "bytes:10 fnv:1"),
                obs("rust", "src/a.rs#1:fn caller", "function caller"),
                obs("fs", "file:src/b.rs", "bytes:10 fnv:2"),
                obs("rust", "src/b.rs#1:fn other", "function other"),
            ],
            1,
        );
        // b.rs was read and has not changed; a.rs was skipped entirely.
        let found = vec![
            obs("fs", "file:src/b.rs", "bytes:10 fnv:2"),
            obs("rust", "src/b.rs#1:fn other", "function other"),
        ];
        let skipped: BTreeSet<String> = ["file:src/a.rs".to_string()].into_iter().collect();

        let pending = pending_observations_excluding(&log, &found, false, false, &skipped);
        assert!(
            !pending.iter().any(|o| o.subject.contains("removed:")),
            "a skipped file is present and unread, not deleted: {pending:?}"
        );

        let naive = pending_observations(&log, &found, false, false);
        assert!(
            naive.iter().any(|o| o.subject == "removed:file:src/a.rs"),
            "without the skip set the file would be tombstoned: {naive:?}"
        );

        // The symbol pass is keyed on files the scan actually read, so a file
        // that is merely skipped keeps its symbols alive for free. Prove the
        // converse still holds: a file that WAS read and lost a symbol does
        // produce the tombstone.
        let read_without_the_symbol = vec![
            obs("fs", "file:src/a.rs", "bytes:10 fnv:1"),
            obs("fs", "file:src/b.rs", "bytes:10 fnv:2"),
            obs("rust", "src/b.rs#1:fn other", "function other"),
        ];
        let shrunk = pending_observations(&log, &read_without_the_symbol, false, false);
        assert!(
            shrunk
                .iter()
                .any(|o| o.subject == "removed:symbol:src/a.rs::caller"),
            "a read file that lost its symbol must still be tombstoned: {shrunk:?}"
        );
    }
}
