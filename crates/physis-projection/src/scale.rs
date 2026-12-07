//! Scale experiment: coarse-graining DEPENDS_ON/IMPORTS across file → crate.
//!
//! Hypothesis (measured, not assumed): a relation retains operative structure
//! under deterministic coarse-graining. "Retains" is tested, not declared:
//! lifted crate-level edges are cross-checked against the OBSERVED crate-level
//! cargo dependency edges already in the snapshot. The cross-check is the
//! measurement; randomized controls must score strictly below it or the number
//! means nothing.
//!
//! Denominator discipline (the difference between a number and a claim):
//! the observed manifest layer contains EXTERNAL packages (`serde`, `anyhow`,
//! `tokio`, …) that a source-code layer can never lift, because `use serde`
//! resolves to no workspace package. Dividing by that whole layer understates
//! recall by construction. So the observed layer is split
//! ([`observed_crate_deps_scoped`]) and every ratio names its denominator:
//! `precision`/`recall`/`f1` use the workspace-internal subset; `agreement` and
//! `compression_all_lower` are kept for history with their legacy denominators
//! documented, never silently redefined.
//!
//! Provenance discipline: lifted edges are `Lifted` (deterministically
//! derived from lower-scale facts, with support counts) — never collapsed
//! into `Observed`. No canonical state is created; this module is a pure
//! projection over a snapshot.

use physis_kernel::RelationType;
use physis_query::Snapshot;
use serde::Serialize;

/// Provenance of an edge at its scale. Kept apart — never collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Origin {
    /// Directly present in source evidence.
    Observed,
    /// Deterministically derived from lower-scale relations.
    Lifted,
}

/// One edge at a given scale.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub predicate: &'static str,
    pub origin: Origin,
    /// Lower-scale facts behind a lifted edge (1 for observed).
    pub support: usize,
}

/// Scale signature for one relation: what repeats at which scale, with every
/// measured ratio carrying an explicit denominator. No boolean "fractal" —
/// numbers, the transition they were measured across, and the breakpoint.
///
/// Denominators are the whole point of this struct. `agreement` (legacy) divides
/// by the FULL observed manifest layer, which includes external packages
/// (`serde`, `anyhow`, `tokio`, …) that a source-code layer can never lift, so
/// it is not the comparable quantity. `precision`/`recall` divide by the
/// workspace-internal subset instead; both are reported so nothing is silently
/// redefined.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScaleSignature {
    pub relation: &'static str,
    /// The scale transition actually measured, e.g. "file/symbol → crate".
    pub scale_transition: &'static str,
    /// Lower-scale edges of this relation (all observed facts at that scale).
    /// Legacy field name: the lower scale is "file/symbol", not only files.
    pub file_edges: usize,
    /// Lower-scale edges whose endpoints both resolve to an owning group.
    pub lower_edges_resolvable: usize,
    /// Lower-scale edges that CAN lift (endpoints resolve AND cross groups).
    pub lower_edges_liftable: usize,
    /// Distinct group-level edges produced by the lift.
    pub crate_edges_lifted: usize,
    /// Observed group-level edges over ALL targets, external included (legacy
    /// denominator of `agreement`).
    pub crate_edges_observed: usize,
    /// Observed group-level edges whose target IS a workspace member package —
    /// the comparable quantity.
    pub observed_comparable: usize,
    /// Observed group-level edges whose target has no workspace package.
    pub observed_external: usize,
    /// lifted ∩ observed_comparable.
    pub overlap: usize,
    /// overlap / crate_edges_lifted — of what the code claims, how much the
    /// manifest corroborates.
    pub precision: f32,
    /// overlap / observed_comparable — of the comparable manifest layer, how
    /// much the source layer explains.
    pub recall: f32,
    pub f1: f32,
    /// LEGACY: overlap / crate_edges_observed. Denominator includes external
    /// deps the source layer cannot lift; kept for history, not comparable.
    pub agreement: f32,
    /// lower_edges_liftable / crate_edges_lifted — lower-scale facts per
    /// group-level edge (the honest compression of the lift).
    pub compression: f32,
    /// LEGACY: file_edges / crate_edges_lifted. Counts intra-group lower edges
    /// that could never lift; kept for history, not comparable.
    pub compression_all_lower: f32,
    /// support → how many lifted edges carry that support, ascending.
    pub support_histogram: Vec<(usize, usize)>,
    /// Comparable observed edges no lifted edge covers.
    pub unsupported_observed: usize,
    /// Lifted edges the manifest does not corroborate.
    pub false_lifted: usize,
    /// Lower-scale edges excluded from the lift (endpoint unresolvable).
    pub excluded_lower_edges: usize,
    /// Where the measured range ends, if it does.
    pub breakpoint: Option<&'static str>,
}

/// File → crate containment from path shape (`crates/<name>/…` or
/// `apps/<name>/…`). Deterministic; files outside any member return `None`
/// and are excluded from the lift (reported by exclusion, never guessed).
pub fn crate_of(file_id: &str) -> Option<String> {
    let rel = file_id.strip_prefix("file:").unwrap_or(file_id);
    let mut parts = rel.split('/');
    match (parts.next(), parts.next()) {
        (Some(dir), Some(name)) if dir == "crates" || dir == "apps" => {
            Some(format!("{dir}/{name}"))
        }
        _ => None,
    }
}

/// Entity id → owning crate. Handles the real id shapes in a snapshot:
/// `file:<path>` (via `crate_of`), `symbol:<path>::<name>` (crate of the
/// path), `package:<name>` / `dep:<name>` (themselves, as `crates/<name>`).
/// Anything else → `None` (excluded, never guessed).
pub fn owner_crate(id: &str) -> Option<String> {
    if let Some((kind, rest)) = id.split_once(':') {
        match kind {
            "file" => crate_of(id),
            "symbol" | "test" => crate_of(&format!("file:{}", rest.split("::").next()?)),
            "package" => Some(format!("crates/{}", rest)),
            "dep" => Some(format!("crates/{}", rest)),
            _ => None,
        }
    } else {
        None
    }
}

/// Lift edges of `predicate` to crate level, preserving support counts.
/// Endpoint-generic: any edge whose endpoints resolve via `owner_crate` lifts;
/// intra-crate edges and unresolvable ids are excluded (reported by absence).
pub fn lift(snap: &Snapshot, predicate: RelationType) -> Vec<Edge> {
    let label: &'static str = predicate.as_str();
    let lifted: std::collections::BTreeMap<(String, String), usize> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .filter_map(|e| Some((owner_crate(&e.source.0)?, owner_crate(&e.target.0)?)))
        .filter(|(s, t)| s != t)
        .fold(
            Default::default(),
            |mut acc: std::collections::BTreeMap<(String, String), usize>, k| {
                *acc.entry(k).or_insert(0) += 1;
                acc
            },
        );
    lifted
        .into_iter()
        .map(|((s, t), support)| Edge {
            source: s,
            target: t,
            predicate: label,
            origin: Origin::Lifted,
            support,
        })
        .collect()
}

/// Lift file-level DEPENDS_ON edges (kept for the original experiment frame).
pub fn lift_depends_on(snap: &Snapshot) -> Vec<Edge> {
    lift(snap, RelationType::DependsOn)
}

/// Observed crate-level dependencies from cargo evidence (`package:X dep-> Y`),
/// split by whether the target is a workspace member package.
///
/// This split exists because the source-code layer can only ever lift
/// workspace-internal dependencies: `use serde` resolves to no workspace
/// package by construction. Dividing by `all` therefore understates recall by
/// construction; `workspace` is the comparable denominator.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObservedDeps {
    /// Observed edges whose target is a workspace member package (comparable).
    pub workspace: Vec<Edge>,
    /// Observed edges whose target has no workspace package (external deps).
    pub external: Vec<Edge>,
    /// Every observed crate-level dependency edge.
    pub all: Vec<Edge>,
}

/// Workspace member package names present in the snapshot. Membership is
/// evidence-based: a `package:<name>` entity only exists because a Cargo
/// manifest in the tree declared it. Names that appear only as `dep:<name>`
/// targets are external and are excluded, never guessed by name shape.
pub fn workspace_packages(snap: &Snapshot) -> std::collections::BTreeSet<String> {
    snap.entities
        .values()
        .filter(|e| e.kind == "package")
        .map(|e| {
            e.id.0
                .strip_prefix("package:")
                .unwrap_or(&e.id.0)
                .to_string()
        })
        .collect()
}

/// Observed crate-level dependencies from cargo evidence (`package:X dep-> Y`),
/// partitioned into workspace-internal and external targets.
pub fn observed_crate_deps_scoped(snap: &Snapshot) -> ObservedDeps {
    let ws = workspace_packages(snap);
    let mut seen = std::collections::BTreeSet::new();
    let mut workspace = Vec::new();
    let mut external = Vec::new();
    for e in &snap.edges {
        if e.predicate != RelationType::DependsOn {
            continue;
        }
        let (Some(src), Some(dst)) = (
            e.source.0.strip_prefix("package:"),
            e.target.0.strip_prefix("dep:"),
        ) else {
            continue;
        };
        let key = (src.to_string(), dst.to_string());
        if !seen.insert(key) {
            continue;
        }
        let edge = Edge {
            source: format!("crates/{src}"),
            target: format!("crates/{dst}"),
            predicate: "DEPENDS_ON",
            origin: Origin::Observed,
            support: 1,
        };
        if ws.contains(dst) {
            workspace.push(edge);
        } else {
            external.push(edge);
        }
    }
    let mut all = workspace.clone();
    all.extend(external.iter().cloned());
    ObservedDeps {
        workspace,
        external,
        all,
    }
}

/// Observed crate-level dependencies, ALL targets (external included). Kept for
/// back-compatibility: this is the legacy denominator, not the comparable one.
/// New code should use [`observed_crate_deps_scoped`].
pub fn observed_crate_deps(snap: &Snapshot) -> Vec<Edge> {
    observed_crate_deps_scoped(snap).all
}

/// Build the scale signature for one relation: lift, cross-check against the
/// observed cargo layer (workspace-internal and external, reported separately),
/// measure compression. `precision`/`recall` are the comparable numbers;
/// controls (see `tests`) must score below them for the numbers to mean
/// anything. For `IMPORTS` the lift answers "which crates use which crates'
/// code" — the operative analogue of the observed `DEPENDS_ON`.
pub fn signature(snap: &Snapshot) -> ScaleSignature {
    signature_for(snap, RelationType::Imports)
}

/// Signature for an explicit relation, measured across the file/symbol → crate
/// transition. Every ratio has a named denominator (see [`ScaleSignature`]).
pub fn signature_for(snap: &Snapshot, predicate: RelationType) -> ScaleSignature {
    let lifted = lift(snap, predicate);
    let scoped = observed_crate_deps_scoped(snap);
    let lower_edges = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .count();
    let lower_edges_resolvable = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && owner_crate(&e.source.0).is_some())
        .count();
    let lower_edges_liftable = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .filter_map(|e| Some((owner_crate(&e.source.0)?, owner_crate(&e.target.0)?)))
        .filter(|(s, t)| s != t)
        .count();
    let liftable_set: std::collections::BTreeSet<_> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .filter_map(|e| Some((owner_crate(&e.source.0)?, owner_crate(&e.target.0)?)))
        .filter(|(s, t)| s != t)
        .collect();
    // Invariant: the liftable lower-scale pair set IS the lifted pair set — the
    // lift drops nothing that could lift and invents nothing that could not.
    debug_assert_eq!(
        liftable_set.len(),
        lifted.len(),
        "lift must be total over liftable pairs"
    );
    let lifted_set: std::collections::BTreeSet<_> = lifted
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    let comparable_set: std::collections::BTreeSet<_> = scoped
        .workspace
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    let all_observed_set: std::collections::BTreeSet<_> = scoped
        .all
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    let overlap = comparable_set.intersection(&lifted_set).count();
    let precision = if lifted_set.is_empty() {
        0.0
    } else {
        overlap as f32 / lifted_set.len() as f32
    };
    // Recall has an explicit denominator: the comparable (workspace-internal)
    // observed layer. Zero comparable observed edges means unmeasurable, and
    // the signature reports 0.0 rather than inventing a ratio.
    let recall = if comparable_set.is_empty() {
        0.0
    } else {
        overlap as f32 / comparable_set.len() as f32
    };
    let f1 = if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    };
    let agreement = if all_observed_set.is_empty() {
        0.0 // no observed layer to agree with — signature reports absence
    } else {
        overlap as f32 / all_observed_set.len() as f32
    };
    let compression = if lifted.is_empty() {
        0.0
    } else {
        lower_edges_liftable as f32 / lifted.len() as f32
    };
    let compression_all_lower = if lifted.is_empty() {
        0.0
    } else {
        lower_edges as f32 / lifted.len() as f32
    };
    let mut hist: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for e in &lifted {
        *hist.entry(e.support).or_insert(0) += 1;
    }
    let excluded_lower_edges = snap
        .edges
        .iter()
        .filter(|e| {
            e.predicate == predicate
                && owner_crate(&e.source.0).is_some()
                && owner_crate(&e.target.0).is_none()
        })
        .count();
    // Breakpoint: the measured range ends at crate. With only file/symbol→crate
    // evidence nothing beyond crate is claimed; if the lift produced no edges
    // at all, the transition itself is unmeasured — reported, not guessed.
    let breakpoint = if lifted.is_empty() {
        Some("crate (transition unmeasured: no liftable lower-scale edges)")
    } else {
        Some("beyond crate (not measured)")
    };
    ScaleSignature {
        relation: predicate.as_str(),
        scale_transition: "file/symbol → crate",
        file_edges: lower_edges,
        lower_edges_resolvable,
        lower_edges_liftable,
        crate_edges_lifted: lifted.len(),
        crate_edges_observed: scoped.all.len(),
        observed_comparable: scoped.workspace.len(),
        observed_external: scoped.external.len(),
        overlap,
        precision,
        recall,
        f1,
        agreement,
        compression,
        compression_all_lower,
        support_histogram: hist.into_iter().collect(),
        unsupported_observed: comparable_set.difference(&lifted_set).count(),
        false_lifted: lifted_set.difference(&comparable_set).count(),
        excluded_lower_edges,
        breakpoint,
    }
}

/// Control: shuffled containment. Every file/symbol endpoint is reassigned to a
/// different crate by a deterministic rotation that preserves crate sizes and
/// per-crate degree; the observed manifest layer is deliberately NOT relabelled.
///
/// This is the size-preserving random-assignment control: if the real hierarchy
/// does not beat it on precision/recall, the agreement is an artifact of degree
/// or size, not of containment structure.
pub fn control_shuffled_containment(snap: &Snapshot, seed: u64) -> ScaleSignature {
    let crates: Vec<String> = snap
        .entities
        .keys()
        .filter_map(|k| crate_of(k))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if crates.len() < 2 {
        return signature(snap); // degenerate: no reassignment possible
    }
    let rot = (seed as usize % crates.len()) + 1; // never the identity rotation
    let map: std::collections::BTreeMap<String, String> = crates
        .iter()
        .enumerate()
        .map(|(i, c)| (c.clone(), crates[(i + rot) % crates.len()].clone()))
        .collect();
    let mut shuffled = snap.clone();
    let mut entities = std::collections::BTreeMap::new();
    for (k, e) in &shuffled.entities {
        match relabel_crate(k, &map) {
            Some(new_id) => {
                let mut e2 = e.clone();
                e2.id = new_id.clone();
                entities.insert(new_id.0, e2);
            }
            None => {
                entities.insert(k.clone(), e.clone());
            }
        }
    }
    shuffled.entities = entities;
    for e in shuffled.edges.iter_mut() {
        if let Some(s) = relabel_crate(&e.source.0, &map) {
            e.source = s;
        }
        if let Some(t) = relabel_crate(&e.target.0, &map) {
            e.target = t;
        }
    }
    signature(&shuffled)
}

/// Rewrite an entity id's crate segment through `map` (file/symbol/test shapes
/// only; `package:`/`dep:` ids are left alone so the manifest layer is the
/// unmoved reference). Returns `None` when the id has no resolvable crate.
fn relabel_crate(
    id: &str,
    map: &std::collections::BTreeMap<String, String>,
) -> Option<physis_kernel::EntityId> {
    let (kind, rest) = id.split_once(':')?;
    if !matches!(kind, "file" | "symbol" | "test") {
        return None;
    }
    let (path, tail) = match rest.split_once("::") {
        Some((p, t)) => (p, Some(t)),
        None => (rest, None),
    };
    let c = crate_of(&format!("file:{path}"))?;
    let new_crate = map.get(&c)?;
    let new_path = path.replacen(&c, new_crate, 1);
    Some(match tail {
        Some(t) => physis_kernel::EntityId::new(kind, &format!("{new_path}::{t}")),
        None => physis_kernel::EntityId::new(kind, &new_path),
    })
}

/// Control: randomized edge direction. Direction carries the relation's
/// meaning (a file imports a symbol = dependency), so a direction-blind lift
/// must not reproduce the manifest layer.
pub fn control_flipped_direction(snap: &Snapshot, seed: u64) -> ScaleSignature {
    let mut flipped = snap.clone();
    let n = flipped.edges.len();
    for (i, e) in flipped.edges.iter_mut().enumerate().take(n) {
        if i % 2 == 0 {
            std::mem::swap(&mut e.source, &mut e.target);
        }
    }
    let _ = seed; // direction flip is deterministic; seed kept for API symmetry
    signature(&flipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Relation, TemporalValidity};
    use physis_query::Entity;
    use std::collections::BTreeMap;

    fn ent(kind: &str, key: &str) -> Entity {
        Entity {
            id: EntityId::new(kind, key),
            kind: kind.into(),
            label: key.into(),
            evidence: vec![],
        }
    }

    fn fixture() -> Snapshot {
        let mut entities = BTreeMap::new();
        for (k, key) in [
            ("file", "crates/a/src/lib.rs"),
            ("file", "crates/a/src/other.rs"),
            ("file", "crates/b/src/lib.rs"),
            ("file", "crates/c/src/lib.rs"),
        ] {
            let e = ent(k, key);
            entities.insert(e.id.0.clone(), e);
        }
        // cargo layer: a depends on b (observed at crate level). `package:b`
        // exists because b is a workspace member — that is what makes the
        // observed edge COMPARABLE (a source layer could have lifted it).
        entities.insert("package:a".into(), ent("package", "a"));
        entities.insert("package:b".into(), ent("package", "b"));
        entities.insert("dep:b".into(), ent("dep", "b"));
        let imports = |a: &str, b: &str| Relation {
            source: EntityId::new("file", a),
            predicate: RelationType::Imports,
            target: EntityId::new("symbol", b),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        };
        let edges = vec![
            // 3 file-level facts that lift to crates/a IMPORTS crates/b
            imports("crates/a/src/lib.rs", "crates/b/src/lib.rs::run"),
            imports("crates/a/src/other.rs", "crates/b/src/lib.rs::run"),
            imports("crates/a/src/lib.rs", "crates/b/src/lib.rs::init"),
            // noise: a→c has no observed crate edge (a real disagreement)
            imports("crates/a/src/lib.rs", "crates/c/src/lib.rs::misc"),
            // bulk group: the template must amortize over many edges
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::run"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::init"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::stop"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::start"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tick"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tock"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tick"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tock"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tick"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tock"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tick"),
            imports("crates/c/src/lib.rs", "crates/b/src/lib.rs::tock"),
            // observed crate edge a→b (from cargo)
            Relation {
                source: EntityId::new("package", "a"),
                predicate: RelationType::DependsOn,
                target: EntityId::new("dep", "b"),
                confidence: 1.0,
                provenance: vec![],
                derivation: None,
                temporal: TemporalValidity::permanent(),
            },
        ];
        Snapshot {
            entities,
            edges,
            ..Default::default()
        }
    }

    #[test]
    fn lift_preserves_support_counts() {
        let snap = fixture();
        let lifted = lift(&snap, RelationType::Imports);
        let ab = lifted
            .iter()
            .find(|e| e.source.ends_with("/a") && e.target.ends_with("/b"))
            .expect("a→b lifted");
        assert_eq!(ab.support, 3, "3 file facts lifted into one crate edge");
        assert_eq!(ab.origin, Origin::Lifted);
        assert!(lifted.iter().all(|e| e.source != e.target));
    }

    #[test]
    fn agreement_against_observed_layer() {
        let snap = fixture();
        let sig = signature(&snap);
        // Legacy field: count over ALL observed deps (external included).
        assert_eq!(sig.crate_edges_observed, 1);
        assert!(
            sig.agreement > 0.0,
            "lifted a→b must match observed a→b, got {}",
            sig.agreement
        );
        assert_eq!(sig.agreement, 1.0, "single observed edge is hit");
        assert!(
            sig.compression > 1.0,
            "lift must compress: {}",
            sig.compression
        );
    }

    /// The bug this slice fixes, demonstrated on a fixture: a real dependency on
    /// a crate that is NOT a workspace member must not be counted against the
    /// source layer, which cannot lift `use serde` by construction.
    #[test]
    fn workspace_scope_excludes_external_observed_deps() {
        let mut snap = fixture();
        snap.entities
            .insert("dep:serde".into(), ent("dep", "serde"));
        snap.edges.push(Relation {
            source: EntityId::new("package", "a"),
            predicate: RelationType::DependsOn,
            target: EntityId::new("dep", "serde"),
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });

        let ws = workspace_packages(&snap);
        assert!(
            ws.contains("a") && ws.contains("b"),
            "members by manifest evidence: {ws:?}"
        );
        assert!(
            !ws.contains("serde"),
            "serde has no package entity → external"
        );

        let scoped = observed_crate_deps_scoped(&snap);
        assert_eq!(scoped.workspace.len(), 1, "a→b is comparable");
        assert_eq!(scoped.external.len(), 1, "a→serde is external");
        assert_eq!(
            observed_crate_deps(&snap).len(),
            scoped.all.len(),
            "legacy API == all"
        );

        let sig = signature(&snap);
        assert_eq!(sig.observed_comparable, 1);
        assert_eq!(sig.observed_external, 1);
        assert_eq!(sig.recall, 1.0, "the comparable layer is fully explained");
        assert_eq!(sig.agreement, 0.5, "legacy denominator halves the number");
        assert!(
            sig.recall > sig.agreement,
            "the fix is this difference, made visible"
        );
    }

    #[test]
    fn precision_recall_f1_have_named_denominators() {
        let snap = fixture();
        let sig = signature(&snap);
        assert_eq!(sig.scale_transition, "file/symbol → crate");
        assert_eq!(sig.file_edges, 16, "all lower-scale edges");
        assert_eq!(sig.lower_edges_resolvable, 16);
        assert_eq!(
            sig.lower_edges_liftable, 16,
            "every fixture edge crosses crates"
        );
        assert_eq!(sig.crate_edges_lifted, 3);
        assert_eq!(sig.observed_comparable, 1);
        assert_eq!(sig.observed_external, 0);
        assert_eq!(sig.overlap, 1);
        assert!(
            (sig.precision - 1.0 / 3.0).abs() < 1e-6,
            "precision {}",
            sig.precision
        );
        assert_eq!(sig.recall, 1.0);
        assert!((sig.f1 - 0.5).abs() < 1e-6, "f1 {}", sig.f1);
        assert_eq!(sig.false_lifted, 2, "a→c and c→b are not in the manifest");
        assert_eq!(sig.unsupported_observed, 0);
        assert_eq!(sig.excluded_lower_edges, 0);
        assert_eq!(sig.breakpoint, Some("beyond crate (not measured)"));
    }

    #[test]
    fn support_histogram_sums_to_lifted_edges() {
        let sig = signature(&fixture());
        let total: usize = sig.support_histogram.iter().map(|(_, n)| n).sum();
        assert_eq!(total, sig.crate_edges_lifted);
        let supports: Vec<usize> = sig.support_histogram.iter().map(|(s, _)| *s).collect();
        assert_eq!(supports, vec![1, 3, 12], "ascending support buckets");
    }

    #[test]
    fn controls_score_below_real_containment() {
        let snap = fixture();
        let real = signature(&snap);
        let shuffled = control_shuffled_containment(&snap, 1);
        let flipped = control_flipped_direction(&snap, 1);
        // Acceptance condition: the real hierarchy must beat the control
        // hierarchies on the same measurement. Both controls keep degree and
        // crate sizes (shuffled: rotated containment relabelling; flipped:
        // direction swapped), so a win here is not a degree/size artifact.
        assert!(
            real.precision > shuffled.precision,
            "real {} vs shuffled {}",
            real.precision,
            shuffled.precision
        );
        assert!(
            real.recall > shuffled.recall,
            "real {} vs shuffled {}",
            real.recall,
            shuffled.recall
        );
        assert!(
            real.precision > flipped.precision,
            "real {} vs flipped {}",
            real.precision,
            flipped.precision
        );
        assert!(
            real.f1 > shuffled.f1.max(flipped.f1),
            "real f1 {} vs shuffled {} / flipped {}",
            real.f1,
            shuffled.f1,
            flipped.f1
        );
    }

    #[test]
    fn shuffled_control_relabels_containment_not_the_manifest() {
        // The control must attack containment, not the reference layer: the
        // observed manifest count is identical in both measurements.
        let snap = fixture();
        let shuffled = control_shuffled_containment(&snap, 1);
        assert_eq!(
            shuffled.crate_edges_observed,
            signature(&snap).crate_edges_observed
        );
        assert_ne!(
            shuffled.overlap,
            signature(&snap).overlap,
            "relabelled containment must not reproduce the same overlap"
        );
    }

    #[test]
    fn compression_measures_and_reconstructs_losslessly() {
        let snap = fixture();
        let r = compress(&snap, RelationType::Imports);
        assert_eq!(r.raw_edges, 16, "raw = lower-scale facts");
        // 16 file facts compress to 3 crate-pair bindings; the predicate and
        // supports are stated once. Must be a real saving at this scale.
        assert!(
            r.gain > 1.0,
            "lift+template must save tokens: gain {}",
            r.gain
        );
        assert_eq!(r.reconstruction_precision, 1.0);
        assert_eq!(r.reconstruction_recall, 1.0);
        assert!(r.compressed_tokens < r.raw_tokens);
    }

    #[test]
    fn compression_denominators_are_named_and_lossless_level_stated() {
        let r = compress(&fixture(), RelationType::Imports);
        assert_eq!(
            r.lossless_at, "crate",
            "\"lossless\" must say at which scale"
        );
        assert_eq!(r.raw_edges_liftable, 16, "every fixture edge could lift");
        assert!(r.raw_tokens_liftable <= r.raw_tokens);
        assert!(r.gain_liftable > 1.0, "honest gain: {}", r.gain_liftable);
        assert!(
            r.gain >= r.gain_liftable,
            "legacy numerator can only be larger"
        );
        assert_eq!(r.exceptions, 1, "only the support-1 a→c edge stays raw");
    }

    #[test]
    fn compression_on_empty_graph_is_honest() {
        let snap = Snapshot::default();
        let r = compress(&snap, RelationType::Imports);
        assert_eq!(r.raw_edges, 0);
        assert_eq!(r.compressed_tokens, 0);
        assert_eq!(r.gain, 0.0);
    }

    #[test]
    fn crate_of_shape() {
        assert_eq!(
            crate_of("file:crates/physis-query/src/lib.rs"),
            Some("crates/physis-query".into())
        );
        assert_eq!(
            crate_of("file:apps/physis-hud/src/main.rs"),
            Some("apps/physis-hud".into())
        );
        assert_eq!(crate_of("file:docs/x.md"), None);
    }

    #[test]
    fn certification_passes_on_a_clean_lift() {
        let snap = fixture();
        let (lifted, cert) = certify_lift(&snap, RelationType::Imports);
        assert!(cert.passed, "clean lift must certify: {:?}", cert.failed());
        assert_eq!(cert.untraceable, 0);
        let recon = cert
            .checks
            .iter()
            .find(|c| c.name == "reconstruction_exact")
            .unwrap();
        assert!(
            recon.passed && recon.evidence.contains("precision 1.000"),
            "{}",
            recon.evidence
        );
        assert_eq!(cert.lossless_at, "crate");

        // The emended form: 2 grouped bindings (a→b support 3, c→b support 13),
        // 1 raw exception (a→c support 1), and a provenance pointer.
        let form = emended_form(&lifted, RelationType::Imports);
        assert_eq!(form.bindings.len(), 2, "bindings: {:?}", form.bindings);
        assert_eq!(
            form.exceptions.len(),
            1,
            "exceptions: {:?}",
            form.exceptions
        );
        assert!(
            form.text.contains(&form.exceptions[0].2),
            "exception key must stay raw in the text"
        );
        assert!(form.pointer.starts_with("prov:"));
        assert!(form.heuristic_tokens > 0);
        assert_eq!(form.drilldown_tokens.len(), lifted.len());
    }

    /// A check that cannot fail is not evidence. Each corruption must trip a
    /// specific check.
    #[test]
    fn certification_detects_corruption() {
        let snap = fixture();
        let (clean, _) = certify_lift(&snap, RelationType::Imports);

        // (a) support no longer equals supporting.len()
        let mut bad = clean.clone();
        bad[0].edge.support += 1;
        let c = certify_edges(&snap, RelationType::Imports, &bad);
        assert!(
            !c.passed && c.failed().contains(&"support_accounting"),
            "{:?}",
            c.failed()
        );

        // (b) a supporting key that does not exist in the snapshot
        let mut bad = clean.clone();
        bad[0].supporting[0] =
            "file:crates/ghost/src/lib.rs|IMPORTS|file:crates/none/src/lib.rs".into();
        let c = certify_edges(&snap, RelationType::Imports, &bad);
        assert!(
            !c.passed && c.failed().contains(&"provenance_reachable"),
            "{:?}",
            c.failed()
        );

        // (c) a liftable lower-scale fact that no lifted edge claims
        let mut bad = clean.clone();
        bad.retain(|le| le.edge.support != 1); // drop the support-1 exception entirely
        let c = certify_edges(&snap, RelationType::Imports, &bad);
        assert!(
            !c.passed && c.failed().contains(&"fully_traceable"),
            "{:?}",
            c.failed()
        );
        assert_eq!(c.untraceable, 1, "exactly the dropped fact is untraceable");

        // (d) double-claimed supporting key
        let mut bad = clean.clone();
        let key = bad[0].supporting[0].clone();
        if bad.len() > 1 {
            bad[1].supporting.push(key);
            bad[1].edge.support += 1;
        }
        let c = certify_edges(&snap, RelationType::Imports, &bad);
        assert!(
            !c.passed && c.failed().contains(&"fully_traceable"),
            "{:?}",
            c.failed()
        );
    }
}

/// S7: structural compression — represent many lifted edges as one template
/// plus instance bindings. Reconstruction is lossless for this template
/// (bindings ARE the instances); the measured value is the token cost delta
/// and the exception list (edges that would remain raw).
///
/// `lossless_at` names the level at which reconstruction is exact. It is
/// "crate": every crate-granular fact the lower layer carried is recoverable
/// from the bindings + supports. Below that level (which file, which symbol)
/// nothing is reconstructed — those facts stay addressable in the snapshot,
/// and `raw_tokens` measures the raw form that is being replaced.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompressionReport {
    pub relation: &'static str,
    /// Raw lower-scale edges (all of them, incl. ones that cannot lift).
    pub raw_edges: usize,
    /// Raw edges that COULD lift (cross-group, both endpoints resolvable) —
    /// the facts the lifted form actually stands in for.
    pub raw_edges_liftable: usize,
    /// Raw edge count / token estimate (id → id lines) over all raw edges.
    pub raw_tokens: usize,
    /// Raw token estimate over the liftable subset only.
    pub raw_tokens_liftable: usize,
    /// Template + bindings token estimate.
    pub compressed_tokens: usize,
    /// LEGACY: raw_tokens / compressed_tokens (all lower edges in numerator).
    pub gain: f32,
    /// raw_tokens_liftable / compressed_tokens — the honest saving.
    pub gain_liftable: f32,
    /// The scale at which reconstruction is exact ("crate").
    pub lossless_at: &'static str,
    /// Reconstruction: bindings → edges, all recovered (lossless template).
    pub reconstruction_precision: f32,
    pub reconstruction_recall: f32,
    /// Edges with support 1 that stay raw (no grouping benefit).
    pub exceptions: usize,
}

fn edge_tokens(e: &Edge) -> usize {
    physis_query::budget::count_tokens(&format!("{} {} {}", e.source, e.predicate, e.target))
}

/// Compress lifted edges of `predicate` into template + bindings and measure.
/// Two raw denominators are reported: all lower edges (`raw_tokens`, legacy)
/// and the liftable subset (`raw_tokens_liftable`, the honest one).
pub fn compress(snap: &Snapshot, predicate: RelationType) -> CompressionReport {
    // Raw = the lower-scale facts themselves; compressed = one lifted edge
    // (predicate stated once) + one binding per crate pair.
    let edges = lift(snap, predicate);
    let raw_edges: usize = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && owner_crate(&e.source.0).is_some())
        .count();
    let raw_tokens: usize = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && owner_crate(&e.source.0).is_some())
        .map(|e| {
            edge_tokens(&Edge {
                source: e.source.0.clone(),
                target: e.target.0.clone(),
                predicate: predicate.as_str(),
                origin: Origin::Observed,
                support: 1,
            })
        })
        .sum();
    // The liftable subset: both endpoints resolve to an owning group and the
    // edge crosses groups. Only these facts the lifted form stands in for.
    let liftable: Vec<&physis_kernel::Relation> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .filter(
            |e| match (owner_crate(&e.source.0), owner_crate(&e.target.0)) {
                (Some(s), Some(t)) => s != t,
                _ => false,
            },
        )
        .collect();
    let raw_edges_liftable = liftable.len();
    let raw_tokens_liftable: usize = liftable
        .iter()
        .map(|e| {
            edge_tokens(&Edge {
                source: e.source.0.clone(),
                target: e.target.0.clone(),
                predicate: predicate.as_str(),
                origin: Origin::Observed,
                support: 1,
            })
        })
        .sum();
    // Template: "<PRED> xN (support S) + binding list". One binding line per
    // edge is required for lossless reconstruction; the saving comes from
    // stating the predicate + support once instead of per line.
    if edges.is_empty() {
        return CompressionReport {
            relation: predicate.as_str(),
            raw_edges: 0,
            raw_edges_liftable: 0,
            raw_tokens: 0,
            raw_tokens_liftable: 0,
            compressed_tokens: 0,
            gain: 0.0,
            gain_liftable: 0.0,
            lossless_at: "crate",
            reconstruction_precision: 1.0,
            reconstruction_recall: 1.0,
            exceptions: 0,
        };
    }
    let support: usize = edges.iter().map(|e| e.support).sum();
    let template = physis_query::budget::count_tokens(&format!(
        "{} ×{} instances (total support {})",
        predicate.as_str(),
        edges.len(),
        support
    ));
    let bindings: usize = edges
        .iter()
        .map(|e| physis_query::budget::count_tokens(&format!("{} -> {}", e.source, e.target)))
        .sum();
    let compressed_tokens = template + bindings;
    let gain = if compressed_tokens == 0 {
        0.0
    } else {
        raw_tokens as f32 / compressed_tokens as f32
    };
    let gain_liftable = if compressed_tokens == 0 {
        0.0
    } else {
        raw_tokens_liftable as f32 / compressed_tokens as f32
    };
    // Reconstruction is COMPUTED, not asserted: parse the binding lines back
    // into crate pairs and compare with the lift. A hardcoded 1.0 cannot fail
    // and therefore was never evidence.
    let binding_lines: Vec<String> = edges
        .iter()
        .map(|e| format!("{} -> {}", e.source, e.target))
        .collect();
    let (reconstruction_precision, reconstruction_recall) =
        reconstruction_scores(&edges, &binding_lines, &[]);

    CompressionReport {
        relation: predicate.as_str(),
        raw_edges,
        raw_edges_liftable,
        raw_tokens,
        raw_tokens_liftable,
        compressed_tokens,
        gain,
        gain_liftable,
        lossless_at: "crate",
        reconstruction_precision,
        reconstruction_recall,
        exceptions: edges.iter().filter(|e| e.support == 1).count(),
    }
}

// ---------------------------------------------------------------------------
// S6b/S6c — Emendation IR + certification
//
// The emended form of a lifted relation is: one template line, one binding
// line per grouped instance (support >= 2), support-1 instances kept as raw
// edge keys ("exceptions"), and a provenance pointer. Certification verifies,
// with measured evidence, that:
//   1. support accounting is exact (support == supporting.len()),
//   2. every supporting key resolves to a real lower-scale edge and its
//      endpoints agree with the lifted pair (provenance reachable),
//   3. the emended text reconstructs exactly the crate-pair set (computed
//      precision/recall, not a constant),
//   4. exceptions are retained, not silently dropped,
//   5. no lower-scale liftable fact is claimed by two lifted edges (each raw
//      fact appears exactly once across all supporting lists = untraceable 0).
//
// Certification failure is a valid result: the caller falls back to raw.
// ---------------------------------------------------------------------------

/// A lifted edge WITH its lower-scale supporting edge keys — the provenance
/// path. `supporting` holds canonical `<src>|<PRED>|<tgt>` keys.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiftedEdge {
    pub edge: Edge,
    pub supporting: Vec<String>,
}

/// One invariant check with the measured evidence behind its verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub passed: bool,
    /// The numbers the verdict rests on. A boolean alone is not evidence.
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Certification {
    pub relation: &'static str,
    pub checks: Vec<Check>,
    pub passed: bool,
    pub lossless_at: &'static str,
    /// Raw liftable facts with no supporting lifted edge (must be 0).
    pub untraceable: usize,
}

impl Certification {
    pub fn failed(&self) -> Vec<&'static str> {
        self.checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.name)
            .collect()
    }
}

/// The model-facing emended rendering plus the accounting a caller needs to
/// charge for it honestly (representation vs exceptions vs pointer).
#[derive(Debug, Clone, PartialEq)]
pub struct EmendedForm {
    pub text: String,
    /// Grouped instances (support >= 2): (src, tgt, support).
    pub bindings: Vec<(String, String, usize)>,
    /// Support-1 instances kept raw, with their canonical edge keys.
    pub exceptions: Vec<(String, String, String)>,
    pub pointer: String,
    pub heuristic_tokens: usize,
    /// Tokens it costs to expand ONE edge's supporting keys on demand.
    pub drilldown_tokens: Vec<usize>,
}

/// Lift with provenance: same grouping as [`lift`], but each lifted edge
/// carries the canonical keys of the lower-scale facts it stands for.
pub fn lift_with_provenance(snap: &Snapshot, predicate: RelationType) -> Vec<LiftedEdge> {
    let label: &'static str = predicate.as_str();
    let mut grouped: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = Default::default();
    for e in &snap.edges {
        if e.predicate != predicate {
            continue;
        }
        let (Some(s), Some(t)) = (owner_crate(&e.source.0), owner_crate(&e.target.0)) else {
            continue;
        };
        if s == t {
            continue; // intra-crate: nothing compresses
        }
        grouped.entry((s, t)).or_default().insert(e.key());
    }
    grouped
        .into_iter()
        .map(|((s, t), keys)| {
            let supporting: Vec<String> = keys.into_iter().collect();
            LiftedEdge {
                edge: Edge {
                    source: s,
                    target: t,
                    predicate: label,
                    origin: Origin::Lifted,
                    support: supporting.len(),
                },
                supporting,
            }
        })
        .collect()
}

/// Parse binding lines of the form `a -> b` (optionally `a -> b xN`) back to
/// crate pairs. Deterministic, exact; used by certification and the bench so
/// reconstruction is measured on the same text the model would see.
fn parse_binding_pairs(binding_lines: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in binding_lines {
        let head = line.split(" x").next().unwrap_or(line);
        if let Some((a, b)) = head.split_once(" -> ") {
            out.push((a.trim().to_string(), b.trim().to_string()));
        }
    }
    out
}

/// Compute reconstruction precision/recall of a binding set (plus raw
/// exception keys) against the lifted edges. Returns values in [0,1].
fn reconstruction_scores(
    edges: &[Edge],
    binding_lines: &[String],
    exception_keys: &[String],
) -> (f32, f32) {
    use std::collections::BTreeSet;
    let truth: BTreeSet<(String, String)> = edges
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    let mut recovered: BTreeSet<(String, String)> =
        parse_binding_pairs(binding_lines).into_iter().collect();
    for key in exception_keys {
        let parts: Vec<&str> = key.split('|').collect();
        if parts.len() >= 3 {
            if let (Some(a), Some(b)) = (owner_crate(parts[0]), owner_crate(parts[2])) {
                if a != b {
                    recovered.insert((a, b));
                }
            }
        }
    }
    if truth.is_empty() {
        return (1.0, 1.0);
    }
    let inter = truth.intersection(&recovered).count();
    let precision = if recovered.is_empty() {
        0.0
    } else {
        inter as f32 / recovered.len() as f32
    };
    let recall = inter as f32 / truth.len() as f32;
    (precision, recall)
}

/// Render the emended form for a lift: template + grouped bindings +
/// raw exceptions + one provenance pointer. Deterministic.
pub fn emended_form(edges: &[LiftedEdge], predicate: RelationType) -> EmendedForm {
    let mut bindings = Vec::new();
    let mut exceptions = Vec::new();
    for le in edges {
        if le.edge.support >= 2 {
            bindings.push((
                le.edge.source.clone(),
                le.edge.target.clone(),
                le.edge.support,
            ));
        } else {
            exceptions.push((
                le.edge.source.clone(),
                le.edge.target.clone(),
                le.supporting[0].clone(),
            ));
        }
    }
    let total_support: usize = edges.iter().map(|e| e.edge.support).sum();
    let mut text = format!(
        "{} x{} grouped (support {}) @crate\n",
        predicate.as_str(),
        bindings.len(),
        total_support
    );
    for (s, t, n) in &bindings {
        text.push_str(&format!("{} -> {} x{}\n", s, t, n));
    }
    for (_, _, key) in &exceptions {
        text.push_str(key);
        text.push('\n');
    }
    let pointer = format!("prov: snapshot edges, {} supporting keys", total_support);
    text.push_str(&pointer);

    let drilldown_tokens = edges
        .iter()
        .map(|le| physis_query::budget::count_tokens(&le.supporting.join("\n")))
        .collect();

    EmendedForm {
        heuristic_tokens: physis_query::budget::count_tokens(&text),
        text,
        bindings,
        exceptions,
        pointer,
        drilldown_tokens,
    }
}

/// Certify a lift against the lower-scale snapshot. Every check reports its
/// measured evidence; `passed` is the conjunction.
pub fn certify_lift(snap: &Snapshot, predicate: RelationType) -> (Vec<LiftedEdge>, Certification) {
    let lifted = lift_with_provenance(snap, predicate);
    let cert = certify_edges(snap, predicate, &lifted);
    (lifted, cert)
}

/// The checks themselves, over an explicitly supplied lift. Split from
/// [`certify_lift`] so adversarial tests can feed CORRUPTED lifts and assert
/// that each check actually fails — a check that cannot fail is not evidence.
pub fn certify_edges(
    snap: &Snapshot,
    predicate: RelationType,
    lifted: &[LiftedEdge],
) -> Certification {
    use std::collections::BTreeSet;

    // Check 1: support accounting.
    let bad_support = lifted
        .iter()
        .filter(|le| le.edge.support != le.supporting.len())
        .count();
    let checks_support = Check {
        name: "support_accounting",
        passed: bad_support == 0,
        evidence: format!(
            "{} edges, {} with support != supporting.len()",
            lifted.len(),
            bad_support
        ),
    };

    // Check 2: provenance reachable — every supporting key is a real edge in
    // the snapshot, with this predicate, and its endpoints' owner crates match
    // the lifted pair.
    let mut bad_keys = 0usize;
    for le in lifted {
        for key in &le.supporting {
            let found = snap.edges.iter().find(|e| e.key() == *key);
            match found {
                Some(e) if e.predicate == predicate => {
                    let ok = owner_crate(&e.source.0).as_deref() == Some(le.edge.source.as_str())
                        && owner_crate(&e.target.0).as_deref() == Some(le.edge.target.as_str());
                    if !ok {
                        bad_keys += 1;
                    }
                }
                _ => bad_keys += 1,
            }
        }
    }
    let checks_reachable = Check {
        name: "provenance_reachable",
        passed: bad_keys == 0,
        evidence: format!(
            "{} supporting keys, {} unresolved or endpoint-mismatched",
            lifted.iter().map(|l| l.supporting.len()).sum::<usize>(),
            bad_keys
        ),
    };

    // Check 3: reconstruction computed on the rendered emended form.
    let form = emended_form(lifted, predicate);
    let binding_lines: Vec<String> = form
        .bindings
        .iter()
        .map(|(s, t, n)| format!("{} -> {} x{}", s, t, n))
        .collect();
    let exception_keys: Vec<String> = form.exceptions.iter().map(|(_, _, k)| k.clone()).collect();
    let edges: Vec<Edge> = lifted.iter().map(|le| le.edge.clone()).collect();
    let (precision, recall) = reconstruction_scores(&edges, &binding_lines, &exception_keys);
    let checks_reconstruct = Check {
        name: "reconstruction_exact",
        passed: precision >= 0.999 && recall >= 0.999,
        evidence: format!(
            "precision {precision:.3}, recall {recall:.3} at crate scale over {} edges",
            edges.len()
        ),
    };

    // Check 4: exceptions retained (every support-1 edge appears as a raw key).
    let support1: BTreeSet<&str> = lifted
        .iter()
        .filter(|le| le.edge.support == 1)
        .map(|le| le.supporting[0].as_str())
        .collect();
    let kept: BTreeSet<&str> = exception_keys.iter().map(|s| s.as_str()).collect();
    let dropped = support1.difference(&kept).count();
    let checks_exceptions = Check {
        name: "exceptions_retained",
        passed: dropped == 0,
        evidence: format!("{} support-1 edges, {} dropped", support1.len(), dropped),
    };

    // Check 5: no untraceable fact and no double-claiming — every liftable raw
    // edge appears exactly once across all supporting lists.
    let liftable_keys: BTreeSet<String> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate)
        .filter(
            |e| match (owner_crate(&e.source.0), owner_crate(&e.target.0)) {
                (Some(s), Some(t)) => s != t,
                _ => false,
            },
        )
        .map(|e| e.key())
        .collect();
    let mut claimed: std::collections::BTreeMap<String, usize> = Default::default();
    for le in lifted {
        for key in &le.supporting {
            *claimed.entry(key.clone()).or_insert(0) += 1;
        }
    }
    let double_claimed = claimed.values().filter(|n| **n > 1).count();
    let untraceable = liftable_keys
        .iter()
        .filter(|k| !claimed.contains_key(*k))
        .count();
    let checks_traceable = Check {
        name: "fully_traceable",
        passed: untraceable == 0 && double_claimed == 0,
        evidence: format!(
            "{} liftable facts, {untraceable} untraceable, {double_claimed} double-claimed",
            liftable_keys.len()
        ),
    };

    let checks = vec![
        checks_support,
        checks_reachable,
        checks_reconstruct,
        checks_exceptions,
        checks_traceable,
    ];
    let passed = checks.iter().all(|c| c.passed);
    Certification {
        relation: predicate.as_str(),
        checks,
        passed,
        lossless_at: "crate",
        untraceable,
    }
}
