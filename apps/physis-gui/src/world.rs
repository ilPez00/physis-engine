//! World helpers shared by the graph and notebook views: reference
//! fingerprints, cell liveness, and the deterministic Q7 snapshot.
//!
//! `ref_fingerprint`/`ref_state` are a byte-identical port of the HUD's
//! (`apps/physis-hud/src/app.rs`, next to `notebook_cells_report`); the HUD
//! versions take `&Hud` and cannot be shared without moving them into the
//! runtime crate. If a third surface needs them, move them there.
//! `notebook_snapshot_text` is the same Q7 glue as the HUD's
//! `notebook_snapshot`: the shared machinery is `physis_search`; only this
//! 20-line wrapper is duplicated.

use physis_query::Snapshot;
use physis_runtime::Runtime;

/// Fingerprint of an entity in the current snapshot: kind, last evidence
/// sequence, label. For `symbol:`/`test:` ids the owning file's last
/// evidence is included, because a definition's evidence may stay unchanged
/// when only the body changes.
pub(crate) fn ref_fingerprint(rt: &Runtime, id: &str) -> Option<String> {
    rt.snap.entities.get(id).map(|e| {
        let last = e.evidence.iter().max().copied().unwrap_or(0);
        let mut fingerprint = format!("{}:{}:{}", e.kind, last, e.label);
        if let Some(path) = id
            .strip_prefix("symbol:")
            .or_else(|| id.strip_prefix("test:"))
            .and_then(|key| key.split_once("::").map(|(path, _)| path))
        {
            if let Some(file) = rt.snap.entities.get(&format!("file:{path}")) {
                let seq = file.evidence.iter().max().copied().unwrap_or(0);
                fingerprint.push_str(&format!(";file:{path}:{seq}"));
            }
        }
        fingerprint
    })
}

/// Liveness of a notebook ref against the live world:
/// `MISSING` (object gone), `CHANGED` (baseline recorded, differs),
/// `CURRENT` (baseline recorded and matches), `UNKNOWN` (no baseline).
pub(crate) fn ref_state(rt: &Runtime, observed: Option<&str>, id: &str) -> &'static str {
    match (ref_fingerprint(rt, id), observed) {
        (None, _) => "MISSING",
        (Some(_), None) => "UNKNOWN",
        (Some(cur), Some(base)) => {
            if cur == base {
                "CURRENT"
            } else {
                "CHANGED"
            }
        }
    }
}

/// The machine's view of one file: live snapshot state, symbols it defines,
/// and the relation edges on either side. Pure; safe to call per frame.
pub(crate) struct FileContext {
    pub state: String,
    pub symbols: Vec<String>,
    /// (predicate, other end) sorted; caller renders and caps the list.
    pub outgoing: Vec<(String, String)>,
    pub incoming: Vec<(String, String)>,
}

/// Canonical ids of every symbol (and its test) the world defines under one
/// file, in deterministic order. Pure; the GUI/HUD symbol pickers render these.
pub(crate) fn symbol_ids(snap: &Snapshot, rel: &str) -> Vec<String> {
    let symbol_prefix = format!("symbol:{rel}::");
    let test_prefix = format!("test:{rel}::");
    let mut ids: Vec<String> = snap
        .entities
        .values()
        .filter(|e| {
            // Match on the ORIGINAL id (handles carry no prefix);
            // return the current (possibly handle) ids.
            let orig = snap.original_id(&e.id.0);
            orig.starts_with(&symbol_prefix) || orig.starts_with(&test_prefix)
        })
        .map(|e| e.id.0.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

pub(crate) fn file_context(rt: &Runtime, id: &str) -> FileContext {
    let snap = &rt.snap;
    let state = match snap.entities.get(id) {
        Some(e) => format!(
            "{} [{}] · {} evidence sequences",
            e.label,
            e.kind,
            e.evidence.len()
        ),
        None => format!("{id} — MISSING from snapshot"),
    };
    let orig = snap.original_id(id);
    let rel = orig.strip_prefix("file:").unwrap_or(orig);
    let mut symbols: Vec<String> = symbol_ids(snap, rel)
        .into_iter()
        .filter_map(|eid| {
            snap.entities
                .get(&eid)
                .map(|e| format!("{} {}", e.kind, e.label))
        })
        .collect();
    symbols.sort();
    let mut outgoing: Vec<(String, String)> = snap
        .edges
        .iter()
        .filter(|r| r.source.0 == id)
        .map(|r| (r.predicate.as_str().to_string(), r.target.0.clone()))
        .collect();
    outgoing.sort();
    let mut incoming: Vec<(String, String)> = snap
        .edges
        .iter()
        .filter(|r| r.target.0 == id)
        .map(|r| (r.predicate.as_str().to_string(), r.source.0.clone()))
        .collect();
    incoming.sort();
    FileContext {
        state,
        symbols,
        outgoing,
        incoming,
    }
}

/// Lower-scale entities owning a crate directory, for the scale report.
pub(crate) fn scale_children_of(snap: &Snapshot, crate_dir: &str) -> Vec<String> {
    snap.entities
        .values()
        .filter(|e| physis_projection::scale::owner_crate(&e.id.0).as_deref() == Some(crate_dir))
        .map(|e| e.id.0.clone())
        .collect()
}

/// Scale report for one canonical id: projection view, lifted IMPORTS
/// edges, and the precision/recall/compression signature. A verbatim port
/// of `apps/physis-hud/src/app.rs::scale_report` — same inputs, same
/// output, nothing guessed.
pub(crate) fn scale_report(snap: &Snapshot, id: &str) -> String {
    let mut out = format!("◈ scale — {id}\n\n");

    // Projection mode: the argument is a crate projection (`crate:<dir>`),
    // which is view state, not a world entity. Canonical mode: a real
    // entity.
    let (crate_dir, canonical_line) = if let Some(dir) = id.strip_prefix("crate:") {
        (
            dir.to_string(),
            format!(
                "CANONICAL   none — this is a projection view of {dir}\nPROJECTION  {id}   (view identity — never world state)\n"
            ),
        )
    } else {
        let Some(e) = snap.entities.get(id) else {
            out.push_str(&format!("entity not found: {id}\n"));
            return out;
        };
        let canonical = format!("CANONICAL   {}  [{}] {}\n", e.id.0, e.kind, e.label);
        match physis_projection::scale::owner_crate(id) {
            Some(c) => (
                c.clone(),
                format!("{canonical}PROJECTION  crate:{c}   (view identity — never world state)\n"),
            ),
            None => {
                out.push_str(&canonical);
                out.push_str(
                    "PROJECTION  none (outside crates/ and apps/ — excluded, never guessed)\n",
                );
                out.push_str(
                    "\nNo scale projection exists for this object. That is the reported fact, not an error.\n",
                );
                return out;
            }
        }
    };
    out.push_str(&canonical_line);
    out.push_str("SCALE       file/symbol → crate\n");

    // Lower-scale children.
    let children = scale_children_of(snap, &crate_dir);
    out.push_str(&format!(
        "\nCHILDREN    {} lower-scale entities in {crate_dir}\n",
        children.len()
    ));
    for c in children.iter().take(40) {
        out.push_str(&format!("  - {c}\n"));
    }
    if children.len() > 40 {
        out.push_str(&format!("  … {} more\n", children.len() - 40));
    }

    // Lifted IMPORTS relations incident to the crate, support-deduped.
    let mut grouped: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = Default::default();
    for edge in &snap.edges {
        if edge.predicate != physis_kernel::RelationType::Imports {
            continue;
        }
        let (Some(s), Some(t)) = (
            physis_projection::scale::owner_crate(&edge.source.0),
            physis_projection::scale::owner_crate(&edge.target.0),
        ) else {
            continue;
        };
        if s == t || (s != crate_dir && t != crate_dir) {
            continue;
        }
        grouped.entry((s, t)).or_default().insert(edge.key());
    }
    out.push_str(&format!(
        "\nLIFTED IMPORTS (incident)  {} crate-level relations\n",
        grouped.len()
    ));
    for ((s, t), keys) in grouped.iter().take(40) {
        out.push_str(&format!("  {s} IMPORTS {t}   support: {}\n", keys.len()));
        for k in keys.iter().take(3) {
            out.push_str(&format!("      support: {k}\n"));
        }
        if keys.len() > 3 {
            out.push_str(&format!(
                "      … {} more supporting facts\n",
                keys.len() - 3
            ));
        }
    }
    if grouped.len() > 40 {
        out.push_str(&format!("  … {} more relations\n", grouped.len() - 40));
    }

    // Signature with explicit denominators.
    let sig = physis_projection::scale::signature(snap);
    out.push_str(&format!(
        "\nSIGNATURE   relation {} · transition {}\n  precision {:.2} · recall {:.2} · compression {:.2} · f1 {:.2}\n",
        sig.relation,
        sig.scale_transition,
        sig.precision,
        sig.recall,
        sig.compression,
        sig.f1,
    ));
    out.push_str(&format!(
        "  lower edges {} · resolvable {} · liftable {} · lifted {} · observed comparable {} · external {} · overlap {}\n",
        sig.file_edges,
        sig.lower_edges_resolvable,
        sig.lower_edges_liftable,
        sig.crate_edges_lifted,
        sig.observed_comparable,
        sig.observed_external,
        sig.overlap,
    ));
    match sig.breakpoint {
        Some(b) => out.push_str(&format!("  breakpoint {b}\n")),
        None => out.push_str("  breakpoint none measured\n"),
    }
    out.push_str(&format!(
        "EXCLUSIONS  {} lower-scale facts not liftable (no crate resolution or intra-crate) — reported by absence at {} scale\n",
        sig.file_edges.saturating_sub(sig.lower_edges_liftable),
        sig.scale_transition,
    ));
    out
}

/// Deterministic notebook snapshot (Q7): pack BM25 hits to `budget` and
/// render the citation prompt. Same output shape as the HUD's.
pub(crate) fn notebook_snapshot_text(rt: &Runtime, query: &str, budget: usize) -> String {
    let hits: Vec<_> = rt
        .search(query, 20)
        .iter()
        .map(|r| physis_search::SearchNodeHit {
            kind: "node".into(),
            id: r.entity_id.clone(),
            label: r.snippet.chars().take(60).collect(),
            score: r.score as f32,
            tokens: physis_search::count_tokens(&r.snippet),
            verdict: None,
        })
        .collect();
    let (packed, used, truncated) = physis_search::pack_token_budgeted(hits, budget);
    let mut out = format!("◈ physis-next — notebook ask\n\nQUERY: {query}\n");
    out.push_str(&format!(
        "BUDGET: {used}/{} tokens (truncated={})\n\n",
        budget, truncated
    ));
    if packed.is_empty() {
        out.push_str("note: nothing in the graph matches yet\n");
        return out;
    }
    out.push_str(&physis_search::ask_prompt(&packed, query, false));
    out
}

/// S6: what a re-observe changed, computed from two in-memory snapshots —
/// no engine call, no second store. All vectors are BTreeMap-ordered, so the
/// result is deterministic across runs. An identical pair yields three empty
/// vectors: that is the complete-silence case the flash test asserts.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FlashDelta {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Present in both, but with different evidence or label (a re-claim).
    pub changed: Vec<String>,
}

impl FlashDelta {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    /// One-line receipt for the status line.
    pub fn summary(&self) -> String {
        format!(
            "+{} nodes · -{} nodes · ~{} re-claimed",
            self.added.len(),
            self.removed.len(),
            self.changed.len()
        )
    }
}

/// Diff two snapshots into a [`FlashDelta`] (pure).
pub(crate) fn flash_delta(old: &Snapshot, new: &Snapshot) -> FlashDelta {
    let mut delta = FlashDelta::default();
    for (id, ne) in &new.entities {
        match old.entities.get(id) {
            None => delta.added.push(id.clone()),
            Some(oe) if oe.evidence != ne.evidence || oe.label != ne.label => {
                delta.changed.push(id.clone());
            }
            Some(_) => {}
        }
    }
    for id in old.entities.keys() {
        if !new.entities.contains_key(id) {
            delta.removed.push(id.clone());
        }
    }
    delta
}

/// The blast radius of an object: how many things call it, how many tests
/// touch it, and who the top callers are. Pure — computed from the snapshot
/// edges already loaded, never a new query.
#[derive(Debug, Default, Clone)]
pub(crate) struct Blast {
    pub callers: usize,
    pub tests: usize,
    /// Up to three caller ids, most recently observed first.
    pub top: Vec<String>,
}

/// [`Blast`] for `id` inside `snap`.
pub(crate) fn blast(snap: &Snapshot, id: &str) -> Blast {
    use physis_kernel::RelationType;
    let mut callers: Vec<(u64, String)> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Calls && e.target.0 == id)
        .map(|e| {
            let last = snap
                .entities
                .get(&e.source.0)
                .and_then(|ent| ent.evidence.iter().max().copied())
                .unwrap_or(0);
            (last, e.source.0.clone())
        })
        .collect();
    callers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    callers.dedup_by(|a, b| a.1 == b.1);
    let tests = snap
        .entities
        .values()
        .filter(|e| e.kind == "test")
        .filter(|e| {
            let tid = &e.id.0;
            snap.edges.iter().any(|ed| {
                (ed.source.0 == *tid && ed.target.0 == id)
                    || (ed.target.0 == *tid && ed.source.0 == id)
            })
        })
        .count();
    Blast {
        callers: callers.len(),
        tests,
        top: callers.into_iter().take(3).map(|(_, id)| id).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_discover::DiscoverConfig;

    /// Temp tree with one observable file, then a snapshot of it.
    fn observed_tree(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-gui-world-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        dir
    }

    #[test]
    fn fingerprint_changes_after_rewrite_and_reobserve() {
        let root = observed_tree("fingerprint");
        let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
        let before = ref_fingerprint(&rt, "file:src/lib.rs").expect("file entity exists");

        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn a() {}\npub fn b() { a() }\n",
        )
        .unwrap();
        let (rt2, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
        let after = ref_fingerprint(&rt2, "file:src/lib.rs").expect("file entity exists");
        assert_ne!(
            before, after,
            "rewrite + re-observe must move the fingerprint"
        );
    }

    #[test]
    fn ref_state_covers_all_four_words() {
        let root = observed_tree("refstate");
        let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
        let current = ref_fingerprint(&rt, "file:src/lib.rs").unwrap();

        assert_eq!(ref_state(&rt, None, "file:src/lib.rs"), "UNKNOWN");
        assert_eq!(ref_state(&rt, Some(&current), "file:src/lib.rs"), "CURRENT");
        assert_eq!(
            ref_state(&rt, Some("file:0:stale"), "file:src/lib.rs"),
            "CHANGED"
        );
        assert_eq!(ref_state(&rt, Some("x"), "file:src/absent.rs"), "MISSING");
    }

    #[test]
    fn pin_with_baseline_survives_save_and_load_as_current() {
        use physis_notebook::Notebook;

        let root = observed_tree("pin");
        let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
        let baseline = ref_fingerprint(&rt, "file:src/lib.rs").unwrap();

        let mut nb = Notebook::load(&root, "default");
        assert!(nb.pin_with_baseline("file:src/lib.rs", Some(baseline)));
        nb.add_note("a note");
        nb.save(&root).unwrap();

        let nb2 = Notebook::load(&root, "default");
        assert_eq!(nb2.cells.len(), 2, "pin + note survive the roundtrip");
        let cell = &nb2.cells[0];
        assert_eq!(
            ref_state(&rt, cell.observed(), "file:src/lib.rs"),
            "CURRENT",
            "a pin made with a baseline starts CURRENT"
        );
    }

    #[test]
    fn file_context_scopes_symbols_to_their_own_file() {
        let dir =
            std::env::temp_dir().join(format!("physis-gui-world-filectx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(dir.join("src/other.rs"), "pub fn b() {}\n").unwrap();
        let (rt, _) = Runtime::observe(&dir, &DiscoverConfig::default()).unwrap();

        let ctx = file_context(&rt, "file:src/lib.rs");
        assert!(ctx.state.contains("lib.rs"), "state line names the file");
        assert!(
            ctx.symbols.iter().any(|s| s.contains("a")),
            "lib.rs defines `a`; got {:?}",
            ctx.symbols
        );
        assert!(
            !ctx.symbols.iter().any(|s| s.ends_with(" b")),
            "other.rs's symbol must not leak into lib.rs; got {:?}",
            ctx.symbols
        );
    }

    #[test]
    fn symbol_ids_are_scoped_sorted_and_deduped() {
        let dir =
            std::env::temp_dir().join(format!("physis-gui-world-symid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\npub fn b() {}\n").unwrap();
        std::fs::write(dir.join("src/other.rs"), "pub fn c() {}\n").unwrap();
        let (rt, _) = Runtime::observe(&dir, &DiscoverConfig::default()).unwrap();

        let ids = symbol_ids(&rt.snap, "src/lib.rs");
        assert_eq!(
            ids,
            vec![
                "symbol:src/lib.rs::a".to_string(),
                "symbol:src/lib.rs::b".to_string()
            ],
            "sorted, deduped, scoped to the file"
        );
        assert!(
            !ids.iter().any(|i| i.contains("other.rs")),
            "other.rs must not leak: {ids:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn symbol_ids_survive_opaque_renaming() {
        let dir = std::env::temp_dir().join(format!(
            "physis-gui-world-symid-opaque-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\npub fn b() {}\n").unwrap();
        std::fs::write(dir.join("src/other.rs"), "pub fn c() {}\n").unwrap();
        let (rt, _) = Runtime::observe(&dir, &DiscoverConfig::default()).unwrap();
        let mut snap = (*rt.snap).clone();
        snap.apply_opaque("");
        let ids = symbol_ids(&snap, "src/lib.rs");
        let mut originals: Vec<&str> = ids.iter().map(|i| snap.original_id(i)).collect();
        originals.sort();
        assert_eq!(
            originals,
            vec!["symbol:src/lib.rs::a", "symbol:src/lib.rs::b"],
            "opaque symbol_ids returns the live handles of the same originals"
        );
        assert!(
            ids.iter().all(|i| i.starts_with("Ω-")),
            "returned ids are handles under opaque mode: {ids:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_text_respects_budget_and_labels_itself() {
        let root = observed_tree("snapshot");
        let (rt, _) = Runtime::observe(&root, &DiscoverConfig::default()).unwrap();
        let text = notebook_snapshot_text(&rt, "a", 40);
        assert!(text.contains("QUERY: a"));
        assert!(text.contains("BUDGET:"));
        assert!(text.contains("truncated="));

        // A bigger budget never packs fewer tokens than a tiny one.
        let small = notebook_snapshot_text(&rt, "a", 8);
        let large = notebook_snapshot_text(&rt, "a", 8000);
        let used = |t: &str| -> usize {
            t.lines()
                .find(|l| l.starts_with("BUDGET:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.split('/').next())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        };
        assert!(used(&large) >= used(&small));
    }

    #[test]
    fn flash_delta_reports_add_remove_change_and_silence() {
        use physis_kernel::EntityId;
        use physis_query::Entity;
        let e = |kind: &str, key: &str, ev: u64| Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![ev],
        };
        let mk = |ents: Vec<Entity>| Snapshot {
            entities: ents.into_iter().map(|e| (e.id.0.clone(), e)).collect(),
            edges: vec![],
            observations: vec![],
            revision: None,
            base_commit: None,
            worktree_dirty: None,
            root: None,
            ..Default::default()
        };
        let old = mk(vec![e("file", "a.rs", 1), e("file", "b.rs", 1)]);
        let new = mk(vec![e("file", "a.rs", 2), e("file", "c.rs", 1)]);

        let d = flash_delta(&old, &new);
        assert_eq!(d.added, vec!["file:c.rs"]);
        assert_eq!(d.removed, vec!["file:b.rs"]);
        assert_eq!(d.changed, vec!["file:a.rs"]);
        assert!(!d.is_empty());
        assert!(d.summary().contains("+1 nodes"));

        let silence = flash_delta(&new, &new);
        assert!(
            silence.is_empty(),
            "an identical pair must produce no flash: {silence:?}"
        );
    }
}
