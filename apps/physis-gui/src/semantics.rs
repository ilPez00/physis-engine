//! Canonical semantics for the spatial interface.
//!
//! Everything here is a pure function over the one `Snapshot`. It never holds
//! a second graph, never invents an entity, and never promotes a visual
//! arrangement into meaning. The canvas uses these functions to decide what
//! "deeper" means; if the world has no evidence for a child, the answer is an
//! empty set with a reason, not a decorative node.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use physis_kernel::RelationType;
use physis_query::{QueryEngine, Snapshot};

/// The abstraction level a canonical entity kind belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Abstraction {
    Repository,
    Package,
    Module,
    File,
    Symbol,
    Document,
    Section,
    Paragraph,
    Claim,
    Evidence,
    Machine,
    Service,
    Process,
    Socket,
    Other,
}

impl Abstraction {
    pub fn label(self) -> &'static str {
        match self {
            Abstraction::Repository => "repository",
            Abstraction::Package => "package",
            Abstraction::Module => "module",
            Abstraction::File => "file",
            Abstraction::Symbol => "symbol",
            Abstraction::Document => "document",
            Abstraction::Section => "section",
            Abstraction::Paragraph => "paragraph",
            Abstraction::Claim => "claim",
            Abstraction::Evidence => "evidence",
            Abstraction::Machine => "machine",
            Abstraction::Service => "service",
            Abstraction::Process => "process",
            Abstraction::Socket => "socket",
            Abstraction::Other => "object",
        }
    }

    /// The kind string a world entity carries (`file`, `symbol`, `service`, …).
    pub fn from_kind(kind: &str) -> Self {
        match kind {
            "repo" | "repository" | "workspace" => Abstraction::Repository,
            "package" | "dep" | "crate" => Abstraction::Package,
            "module" => Abstraction::Module,
            "file" => Abstraction::File,
            "symbol" | "function" | "method" | "type" | "trait" | "struct" | "enum" | "test" => {
                Abstraction::Symbol
            }
            "document" => Abstraction::Document,
            "section" => Abstraction::Section,
            "paragraph" | "passage" | "chunk" => Abstraction::Paragraph,
            "claim" => Abstraction::Claim,
            "evidence" => Abstraction::Evidence,
            "machine" => Abstraction::Machine,
            "service" => Abstraction::Service,
            "process" => Abstraction::Process,
            "socket" => Abstraction::Socket,
            _ => Abstraction::Other,
        }
    }

    /// The level a dive from this one should try next. `None` means the world
    /// has no declared deeper level for this abstraction.
    pub fn next(self) -> Option<Abstraction> {
        match self {
            Abstraction::Repository => Some(Abstraction::Package),
            Abstraction::Package => Some(Abstraction::File),
            Abstraction::Module => Some(Abstraction::Symbol),
            Abstraction::File => Some(Abstraction::Symbol),
            Abstraction::Document => Some(Abstraction::Section),
            Abstraction::Section => Some(Abstraction::Paragraph),
            Abstraction::Paragraph => Some(Abstraction::Claim),
            Abstraction::Claim => Some(Abstraction::Evidence),
            Abstraction::Machine => Some(Abstraction::Service),
            Abstraction::Service => Some(Abstraction::Process),
            Abstraction::Process => Some(Abstraction::Socket),
            Abstraction::Symbol
            | Abstraction::Evidence
            | Abstraction::Socket
            | Abstraction::Other => None,
        }
    }
}

/// The children of one object, exactly as the world backs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSet {
    pub parent: String,
    pub level: Abstraction,
    /// Canonical ids, deterministic order (kind, then id).
    pub children: Vec<String>,
    /// Children that existed but did not fit the cap.
    pub truncated: usize,
    /// Why the set is empty or partial. `None` when complete and non-empty.
    pub note: Option<String>,
}

/// Cap on children drawn for one object. The cap is visible (`truncated`),
/// never silent.
pub const CHILD_CAP: usize = 200;

/// Direct semantic children of `id`.
///
/// The rules are declared, not learned:
/// * a package contains the files the manifest places under its directory;
/// * a file defines its symbols/tests;
/// * a symbol exposes its calls, its owned methods and its implementations;
/// * a machine runs services/processes; a service owns processes; a process
///   listens on sockets, executes a file and works in a directory.
///
/// An edge that points at an id the snapshot does not contain is skipped: the
/// world does not get a node just because an edge names it.
pub fn children(snap: &Snapshot, id: &str) -> ChildSet {
    let level = snap
        .entities
        .get(id)
        .map(|e| Abstraction::from_kind(&e.kind))
        .unwrap_or(Abstraction::Other);
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut total_children = 0usize;

    let is_package = id.starts_with("package:") || id.starts_with("dep:");
    if is_package {
        let engine = QueryEngine::new(snap);
        for entity in snap.entities.values() {
            if entity.kind != "file" {
                continue;
            }
            if engine.package_of(&entity.id.0).as_deref() == Some(id) {
                total_children += 1;
                if out.len() < CHILD_CAP {
                    out.insert(entity.id.0.clone());
                }
            }
        }
    } else if let Some(rel) = id.strip_prefix("file:") {
        // A BTree range over the two observed symbol namespaces is O(log n +
        // k) instead of the previous full entity scan + edge scan. The total
        // is still counted so truncation stays explicit.
        for prefix in [format!("symbol:{rel}::"), format!("test:{rel}::")] {
            for (key, entity) in snap.entities.range(prefix.clone()..) {
                if !key.starts_with(&prefix) {
                    break;
                }
                total_children += 1;
                if out.len() < CHILD_CAP {
                    out.insert(entity.id.0.clone());
                }
            }
        }
    }

    // The file case is complete from the namespaced range; scanning every
    // edge would only re-add the same symbols. Every other parent walks the
    // observed edges.
    if !id.starts_with("file:") {
        for edge in &snap.edges {
            if let Some(child) = child_of(edge, id) {
                if snap.entities.contains_key(child) && out.insert(child.to_string()) {
                    total_children += 1;
                }
            }
        }
    }
    out.remove(id);

    let mut ordered: Vec<String> = out.into_iter().collect();
    ordered.sort_by(|a, b| {
        let ka = snap.entities.get(a).map(|e| e.kind.as_str()).unwrap_or("");
        let kb = snap.entities.get(b).map(|e| e.kind.as_str()).unwrap_or("");
        ka.cmp(kb).then_with(|| a.cmp(b))
    });
    let ordered_len = ordered.len();
    let truncated = if id.starts_with("file:") || is_package {
        total_children.saturating_sub(ordered_len)
    } else {
        total_children.saturating_sub(CHILD_CAP)
    };
    ordered.truncate(CHILD_CAP);
    let note = if ordered.is_empty() {
        Some(format!(
            "no deeper evidence observed for {id} at {}",
            level.label()
        ))
    } else if truncated > 0 {
        Some(format!(
            "{truncated} more {} children not shown (cap {CHILD_CAP})",
            level.label()
        ))
    } else {
        None
    };
    ChildSet {
        parent: id.to_string(),
        level,
        children: ordered,
        truncated,
        note,
    }
}

/// Which edge direction means "this is a child of `parent`".
fn child_of<'a>(edge: &'a physis_kernel::Relation, parent: &str) -> Option<&'a str> {
    use RelationType::*;
    let (s, t, p) = (
        edge.source.0.as_str(),
        edge.target.0.as_str(),
        edge.predicate,
    );
    match p {
        Contains | Defines | Runs | Owns | Listens | Executes | WorksIn => {
            (s == parent).then_some(t)
        }
        // `type --OWNS--> method` is recorded as `method --OWNED_BY--> type`.
        OwnedBy => (t == parent).then_some(s),
        // Calls are the deeper behaviour of a symbol; the callee is its child
        // in the interaction sense. The edge is still labelled CALLS on the
        // canvas, so the relation is never mistaken for containment.
        Calls => (s == parent).then_some(t),
        Implements => (s == parent).then_some(t),
        _ => None,
    }
}

/// One hop of a dependency path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathHop {
    pub from: String,
    pub predicate: RelationType,
    pub to: String,
    /// True when the hop follows an edge backwards (incoming direction).
    pub reverse: bool,
}

/// Predicates a dependency question may traverse.
pub fn dependency_predicate(p: RelationType) -> bool {
    use RelationType::*;
    matches!(
        p,
        Calls
            | MayCall
            | Imports
            | DependsOn
            | Contains
            | Defines
            | DerivedFrom
            | Produces
            | Transforms
            | Runs
            | Owns
            | Listens
            | Executes
            | WorksIn
            | OwnedBy
            | Implements
    )
}

/// Shortest path between two objects over declared relations.
///
/// Forward edges are tried first (the dependency direction). If no forward
/// path exists, reverse edges are tried and every hop says `reverse: true`.
/// `None` means "no observed path", never "impossible".
pub fn shortest_path(
    snap: &Snapshot,
    from: &str,
    to: &str,
    max_depth: usize,
) -> Option<Vec<PathHop>> {
    if from == to {
        return Some(Vec::new());
    }
    let depth = max_depth.clamp(1, 12);
    if let Some(p) = walk(snap, from, to, depth, false) {
        return Some(p);
    }
    walk(snap, from, to, depth, true)
}

fn walk(
    snap: &Snapshot,
    from: &str,
    to: &str,
    max_depth: usize,
    reverse: bool,
) -> Option<Vec<PathHop>> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    seen.insert(from.to_string());
    let mut queue: VecDeque<(String, Vec<PathHop>)> = VecDeque::new();
    queue.push_back((from.to_string(), Vec::new()));
    while let Some((current, path)) = queue.pop_front() {
        if path.len() >= max_depth {
            continue;
        }
        for edge in &snap.edges {
            if !dependency_predicate(edge.predicate) {
                continue;
            }
            let (next, hop) = if !reverse {
                if edge.source.0 != current {
                    continue;
                }
                (
                    edge.target.0.clone(),
                    PathHop {
                        from: current.clone(),
                        predicate: edge.predicate,
                        to: edge.target.0.clone(),
                        reverse: false,
                    },
                )
            } else {
                if edge.target.0 != current {
                    continue;
                }
                (
                    edge.source.0.clone(),
                    PathHop {
                        from: current.clone(),
                        predicate: edge.predicate,
                        to: edge.source.0.clone(),
                        reverse: true,
                    },
                )
            };
            if !snap.entities.contains_key(&next) || !seen.insert(next.clone()) {
                continue;
            }
            let mut next_path = path.clone();
            next_path.push(hop);
            if next == to {
                return Some(next_path);
            }
            if next_path.len() < max_depth {
                queue.push_back((next, next_path));
            }
            if seen.len() > 20_000 {
                return None;
            }
        }
    }
    None
}

/// One incident relation, ready to render.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeRow {
    pub outgoing: bool,
    pub predicate: String,
    pub other: String,
    pub confidence: f32,
    pub evidence: Vec<u64>,
}

/// What a selection means, assembled from the snapshot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectionReport {
    pub primary: Option<String>,
    pub ids: Vec<String>,
    pub kinds: BTreeMap<String, usize>,
    pub evidence: usize,
    pub ambiguous: Vec<String>,
    pub outgoing: Vec<EdgeRow>,
    pub incoming: Vec<EdgeRow>,
    pub tests: Vec<String>,
    pub callers: Vec<String>,
    pub paths: Vec<(String, Vec<PathHop>)>,
    /// Rows (per direction) that did not fit the display cap.
    pub truncated: usize,
}

/// Incident rows kept per direction in a report.
pub const EDGE_ROW_CAP: usize = 40;

pub fn selection_report(snap: &Snapshot, primary: Option<&str>, ids: &[String]) -> SelectionReport {
    let mut report = SelectionReport {
        primary: primary.map(str::to_string),
        ids: ids.to_vec(),
        ..Default::default()
    };
    for id in ids {
        if let Some(entity) = snap.entities.get(id) {
            *report.kinds.entry(entity.kind.clone()).or_default() += 1;
            report.evidence += entity.evidence.len();
            if snap.ambiguous_symbols.contains(id) {
                report.ambiguous.push(id.clone());
            }
        }
    }
    let focus = primary.or_else(|| ids.first().map(String::as_str));
    if let Some(focus) = focus {
        for edge in &snap.edges {
            if edge.source.0 == focus {
                report.outgoing.push(EdgeRow {
                    outgoing: true,
                    predicate: edge.predicate.as_str().to_string(),
                    other: edge.target.0.clone(),
                    confidence: edge.confidence,
                    evidence: edge.provenance.clone(),
                });
            } else if edge.target.0 == focus {
                report.incoming.push(EdgeRow {
                    outgoing: false,
                    predicate: edge.predicate.as_str().to_string(),
                    other: edge.source.0.clone(),
                    confidence: edge.confidence,
                    evidence: edge.provenance.clone(),
                });
            }
        }
        report.outgoing.sort_by(|a, b| {
            a.predicate
                .cmp(&b.predicate)
                .then_with(|| a.other.cmp(&b.other))
        });
        report.incoming.sort_by(|a, b| {
            a.predicate
                .cmp(&b.predicate)
                .then_with(|| a.other.cmp(&b.other))
        });
        let out_total = report.outgoing.len();
        let in_total = report.incoming.len();
        report.outgoing.truncate(EDGE_ROW_CAP);
        report.incoming.truncate(EDGE_ROW_CAP);
        report.truncated += out_total.saturating_sub(EDGE_ROW_CAP);
        report.truncated += in_total.saturating_sub(EDGE_ROW_CAP);

        let engine = QueryEngine::new(snap);
        report.tests = engine.related_tests(focus);
        report.callers = engine
            .used_by(focus)
            .into_iter()
            .filter(|row| row.contains("--CALLS-->") || row.contains("--DEPENDS_ON-->"))
            .take(20)
            .collect();
    }
    for id in ids {
        if Some(id.as_str()) == focus {
            continue;
        }
        if let Some(focus) = focus {
            if let Some(path) = shortest_path(snap, focus, id, 8) {
                report.paths.push((id.clone(), path));
            }
        }
    }
    report
}

/// Blast radius for one object: who calls it, which tests cover it, and the
/// bounded transitive dependents.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Impact {
    pub callers: Vec<String>,
    pub tests: Vec<String>,
    pub dependents: Vec<(String, u32)>,
    pub truncated: bool,
}

pub fn impact(snap: &Snapshot, id: &str) -> Impact {
    let engine = QueryEngine::new(snap);
    let mut callers: Vec<String> = engine
        .used_by(id)
        .into_iter()
        .filter(|row| row.contains("--CALLS-->") || row.contains("--DEPENDS_ON-->"))
        .collect();
    callers.sort();
    callers.dedup();
    callers.truncate(40);
    let (dependents, truncated) = engine.dependents_depth(id, 3, 60);
    Impact {
        callers,
        tests: engine.related_tests(id),
        dependents,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, TemporalValidity};
    use physis_query::Entity;

    fn ent(kind: &str, key: &str, seq: u64) -> Entity {
        Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![seq],
        }
    }

    fn rel(source: &Entity, predicate: RelationType, target: &Entity, seq: u64) -> Relation {
        Relation {
            source: source.id.clone(),
            predicate,
            target: target.id.clone(),
            confidence: 1.0,
            provenance: vec![seq],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        }
    }

    /// a.rs defines alpha and beta; b.rs defines gamma; alpha calls beta.
    fn fixture() -> (Snapshot, Entity, Entity, Entity, Entity) {
        let file_a = ent("file", "src/a.rs", 1);
        let file_b = ent("file", "src/b.rs", 1);
        let alpha = ent("symbol", "src/a.rs::alpha", 2);
        let beta = ent("symbol", "src/a.rs::beta", 2);
        let gamma = ent("symbol", "src/b.rs::gamma", 2);
        let mut snap = Snapshot::default();
        for e in [&file_a, &file_b, &alpha, &beta, &gamma] {
            snap.entities.insert(e.id.0.clone(), e.clone());
        }
        snap.edges
            .push(rel(&file_a, RelationType::Defines, &alpha, 2));
        snap.edges
            .push(rel(&file_a, RelationType::Defines, &beta, 2));
        snap.edges
            .push(rel(&file_b, RelationType::Defines, &gamma, 2));
        snap.edges.push(rel(&alpha, RelationType::Calls, &beta, 3));
        (snap, file_a, file_b, alpha, beta)
    }

    #[test]
    fn children_of_a_file_are_only_its_symbols() {
        let (snap, file_a, _, _, _) = fixture();
        let set = children(&snap, &file_a.id.0);
        assert_eq!(set.children.len(), 2);
        assert!(set
            .children
            .iter()
            .all(|c| c.starts_with("symbol:src/a.rs::")));
        assert!(set.note.is_none());
    }

    #[test]
    fn missing_evidence_is_an_empty_set_with_a_reason() {
        let (snap, _, _, _, _) = fixture();
        let set = children(&snap, "file:src/absent.rs");
        assert!(set.children.is_empty());
        assert!(set.note.unwrap().contains("no deeper evidence"));
    }

    #[test]
    fn edges_naming_absent_entities_do_not_create_nodes() {
        let (mut snap, file_a, _, _, _) = fixture();
        snap.entities.remove("symbol:src/a.rs::beta");
        let set = children(&snap, &file_a.id.0);
        assert!(!set.children.iter().any(|c| c.ends_with("::beta")));
    }

    #[test]
    fn package_children_come_from_the_manifest_directory() {
        let mut snap = Snapshot::default();
        let file = ent("file", "crates/foo/src/lib.rs", 1);
        let outside = ent("file", "crates/bar/src/lib.rs", 1);
        let pkg = ent("package", "foo", 1);
        snap.entities.insert(file.id.0.clone(), file.clone());
        snap.entities.insert(outside.id.0.clone(), outside.clone());
        snap.entities.insert(pkg.id.0.clone(), pkg.clone());
        snap.package_dirs
            .insert("crates/foo".to_string(), pkg.id.0.clone());
        let set = children(&snap, &pkg.id.0);
        assert_eq!(set.children, vec![file.id.0.clone()]);
    }

    #[test]
    fn shortest_path_prefers_the_dependency_direction() {
        let (snap, _, _, alpha, beta) = fixture();
        let path = shortest_path(&snap, &alpha.id.0, &beta.id.0, 4).unwrap();
        assert_eq!(path.len(), 1);
        assert_eq!(path[0].predicate, RelationType::Calls);
        assert!(!path[0].reverse);
    }

    #[test]
    fn shortest_path_reports_no_path_honestly() {
        let (snap, _, _, _, beta) = fixture();
        assert!(shortest_path(&snap, &beta.id.0, "symbol:nowhere", 4).is_none());
    }

    #[test]
    fn selection_report_keeps_canonical_ids_and_counts() {
        let (snap, _, _, alpha, beta) = fixture();
        let report = selection_report(
            &snap,
            Some(&alpha.id.0),
            &[alpha.id.0.clone(), beta.id.0.clone()],
        );
        assert_eq!(report.kinds.get("symbol"), Some(&2));
        assert!(report.outgoing.iter().any(|r| r.predicate == "CALLS"));
        assert_eq!(report.paths.len(), 1);
        assert_eq!(report.paths[0].1[0].to, beta.id.0);
    }

    #[test]
    fn impact_lists_callers_and_tests_without_guessing() {
        let (mut snap, _file_a, _, alpha, _) = fixture();
        let test = ent("test", "src/a.rs::alpha_test", 4);
        snap.entities.insert(test.id.0.clone(), test.clone());
        snap.edges.push(rel(&test, RelationType::Calls, &alpha, 4));
        let imp = impact(&snap, &alpha.id.0);
        assert!(imp.callers.iter().any(|c| c.contains("alpha_test")));
        assert!(imp.tests.contains(&"test:src/a.rs::alpha_test".to_string()));
    }

    #[test]
    fn abstraction_levels_are_declared_and_total() {
        assert_eq!(
            Abstraction::from_kind("file").next(),
            Some(Abstraction::Symbol)
        );
        assert_eq!(Abstraction::from_kind("package").label(), "package");
        assert_eq!(Abstraction::from_kind("unheard-of").label(), "object");
    }
}
