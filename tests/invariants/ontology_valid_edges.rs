//! Invariant: folded edges must be typed-valid against the ontology.
//!
//! The typed-relation layer now owns the logical check: the fold validates each
//! folded edge against the active ontology (domain/range of the relation) and
//! surfaces violations in `Snapshot::contradictions` instead of letting a
//! mistyped claim become an unquestioned world edge. Same-time check: the
//! validation runs inside the fold, before any answer is derived.

use physis_kernel::{EntityId, Observation};
use physis_ontology::Ontology;
use physis_query::build_snapshot_with_ontology;
use physis_query::engine::name_candidates;
use physis_query::Entity;
use physis_query::Snapshot;
use physis_runtime::language::relations::Binding;
use physis_runtime::language::{relations, SourceLanguage};

fn obs(source: &str, subject: &str, body: &str) -> Observation {
    Observation::new(source, subject).with_body(body).by("test")
}

fn calls_lexicon() -> Vec<relations::VerbPhrase> {
    vec![relations::VerbPhrase {
        verb: "CALLS".into(),
        phrase: "calls".into(),
    }]
}

#[test]
fn a_lane_valid_but_ontology_mistyped_edge_is_reported() {
    // The lane accepts package -> dep (the fold emits exactly that), but this
    // ontology types DEPENDS_ON as file -> symbol. The mistyped fold must
    // surface exactly one contradiction, not answer silently.
    let ontology = Ontology::new("mistype")
        .entity("physis:file", "File", ["id"], "entity")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .entity("physis:package", "Package", ["id"], "entity")
        .entity("physis:dep", "Dependency", ["id"], "entity")
        .relation(
            "physis:depends-on",
            "DEPENDS_ON",
            "physis:file",
            "physis:symbol",
            "n",
        )
        .finalize();
    let snap = build_snapshot_with_ontology(
        &[obs(
            "host",
            "rel|DEPENDS_ON|package:crates/a|dep:crates/b",
            "",
        )],
        None,
        None,
        Some(&ontology),
    );
    assert_eq!(snap.contradictions.len(), 1, "one mistyped edge");
    assert_eq!(snap.contradictions[0].predicate, "depends-on");
    assert_eq!(snap.contradictions[0].source, "package:crates/a");
    assert_eq!(snap.contradictions[0].target, "dep:crates/b");
}

#[test]
fn a_well_typed_folded_edge_is_not_flagged() {
    let ontology = Ontology::canonical();
    let snap = build_snapshot_with_ontology(
        &[obs("host", "rel|ATTACHES|machine:m1|iface:m1:eth0", "")],
        None,
        None,
        Some(&ontology),
    );
    assert!(snap.contradictions.is_empty(), "{:?}", snap.contradictions);
}

#[test]
fn a_functional_relation_with_two_targets_is_reported_once() {
    // maxCount == 1: the second target from the same source breaks the bound
    // once, not once per excess triple. `0..1` says functional-only; `1` would
    // also require every symbol to call one, which is a different check.
    let ontology = Ontology::new("fn-test")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            "0..1",
        )
        .finalize();
    let snap = build_snapshot_with_ontology(
        &[
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:c", ""),
        ],
        None,
        None,
        Some(&ontology),
    );
    assert_eq!(snap.contradictions.len(), 1, "{:?}", snap.contradictions);
    assert!(
        snap.contradictions[0].reason.contains("at most 1"),
        "{:?}",
        snap.contradictions
    );
    assert_eq!(snap.edges.len(), 2, "both triples stay in the graph");
}

#[test]
fn a_union_range_accepts_the_declared_second_kind_at_fold() {
    // machine --RUNS--> process is the kernel's second lane; the ontology
    // declares service and extends the range with process via the union.
    let mut ontology = Ontology::new("union-fold")
        .entity("physis:machine", "Machine", ["id"], "entity")
        .entity("physis:service", "Service", ["id"], "entity")
        .entity("physis:process", "Process", ["id"], "entity")
        .relation(
            "physis:runs",
            "RUNS",
            "physis:machine",
            "physis:service",
            "n",
        )
        .finalize();
    ontology
        .relations
        .get_mut("physis:runs")
        .unwrap()
        .allowed_to = vec!["physis:process".into()];
    let ontology = ontology.finalize();
    let snap = build_snapshot_with_ontology(
        &[obs("host", "rel|RUNS|machine:m1|process:p1", "")],
        None,
        None,
        Some(&ontology),
    );
    assert!(
        snap.contradictions.is_empty(),
        "the declared union member must not be flagged: {:?}",
        snap.contradictions
    );
}

/// Evidence for one edge may arrive many times; one edge is one value.
#[test]
fn repeated_evidence_for_one_edge_does_not_break_a_functional_bound() {
    let ontology = Ontology::new("dup-test")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            "0..1",
        )
        .finalize();
    let edge = "rel|CALLS|symbol:m1:a|symbol:m1:b";
    let snap = build_snapshot_with_ontology(
        &[
            obs("host", edge, ""),
            obs("host", edge, ""),
            obs("host", edge, ""),
        ],
        None,
        None,
        Some(&ontology),
    );
    assert!(
        snap.contradictions.is_empty(),
        "one edge observed three times is still one target: {:?}",
        snap.contradictions
    );
}

/// `maxCount=2` with three distinct targets breaks the bound once.
#[test]
fn a_bound_above_one_is_enforced() {
    let ontology = Ontology::new("max-two")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            "0..2",
        )
        .finalize();
    let snap = build_snapshot_with_ontology(
        &[
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:c", ""),
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:d", ""),
        ],
        None,
        None,
        Some(&ontology),
    );
    assert_eq!(snap.contradictions.len(), 1, "{:?}", snap.contradictions);
    assert!(
        snap.contradictions[0].reason.contains("at most 2"),
        "{:?}",
        snap.contradictions
    );
}

/// A required property with zero values is the case the old check could not
/// see at all: it only counted present edges.
#[test]
fn a_required_property_with_no_value_is_reported() {
    let ontology = Ontology::new("min-test")
        .entity("physis:machine", "Machine", ["id"], "entity")
        .entity("physis:service", "Service", ["id"], "entity")
        .relation(
            "physis:runs",
            "RUNS",
            "physis:machine",
            "physis:service",
            "1",
        )
        .finalize();
    // The machine exists and runs nothing: the property has zero values.
    let snap = build_snapshot_with_ontology(
        &[obs("host", "machine:m1", "")],
        None,
        None,
        Some(&ontology),
    );
    assert_eq!(snap.contradictions.len(), 1, "{:?}", snap.contradictions);
    assert_eq!(snap.contradictions[0].source, "machine:m1");
    assert!(
        snap.contradictions[0].reason.contains("at least 1"),
        "{:?}",
        snap.contradictions
    );
}

/// A functional bound that only the entailed closure breaks is still a bound
/// the schema declares. The count depends on whether the `owl` feature built
/// the closure, so the test says which mode it ran in instead of assuming.
#[test]
fn a_transitive_closure_is_counted_against_the_bound() {
    let mut ontology = Ontology::new("transitive-fn")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            "0..1",
        )
        .finalize();
    ontology
        .relations
        .get_mut("physis:calls")
        .unwrap()
        .transitive = true;
    let ontology = ontology.finalize();
    let snap = build_snapshot_with_ontology(
        &[
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
            obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", ""),
        ],
        None,
        None,
        Some(&ontology),
    );
    let expected = if physis_query::REASONING_MODE == "reasoning=owl" {
        1
    } else {
        0
    };
    assert_eq!(
        snap.contradictions.len(),
        expected,
        "mode {}: {:?}",
        physis_query::REASONING_MODE,
        snap.contradictions
    );
}

#[test]
fn canonical_ontology_declares_every_verb_its_relations_point_at() {
    let ontology = Ontology::canonical();
    for relation in ontology.relations.values() {
        assert!(
            ontology.validate_relation(&relation.id),
            "relation {} names an endpoint no entity declares (from={}, to={})",
            relation.id,
            relation.from,
            relation.to
        );
    }
}

/// ONT-06: document-declared aliases load into the relation alias table while
/// the fold runs, so a name several documents disagree on is ambiguous.
#[test]
fn document_declared_aliases_load_into_the_alias_table() {
    let snap = build_snapshot_with_ontology(
        &[
            obs("doc", "doc:a.md::1", "readme").prop("alias", "lib=file:src/lib.rs"),
            obs("doc", "doc:b.md::1", "notes").prop("alias", "lib=symbol:b.rs::f"),
            // A prop without `=`, or a source other than `doc`, is not an alias.
            obs("host", "rel|CALLS|a|b", "").prop("alias", "nope"),
        ],
        None,
        None,
        None,
    );
    assert_eq!(
        snap.aliases.get("lib"),
        Some(&vec![
            "file:src/lib.rs".to_string(),
            "symbol:b.rs::f".to_string(),
        ]),
        "declared aliases are collected, sorted and deduped: {:?}",
        snap.aliases
    );
    assert!(!snap.aliases.contains_key("nope"));
}

/// ONT-06: `--bind` resolves a declared alias to its world id, like a name.
#[test]
fn a_declared_alias_resolves_to_its_entity() {
    let mut snap = Snapshot::default();
    snap.entities.insert(
        "file:src/lib.rs".into(),
        Entity {
            id: EntityId::new("file", "src/lib.rs"),
            kind: "file".into(),
            label: "lib.rs".into(),
            evidence: vec![],
        },
    );
    snap.aliases
        .insert("lib".into(), vec!["file:src/lib.rs".into()]);
    let rels = relations::parse("lib calls main", SourceLanguage::En, &calls_lexicon()).unwrap();
    let bound = relations::bind(&rels, |name| name_candidates(&snap, name));
    assert_eq!(
        bound[0].subject,
        Binding::Resolved("file:src/lib.rs".into()),
        "the alias resolves like a declared name: {bound:?}"
    );
    assert_eq!(
        bound[0].object,
        Binding::Unknown,
        "an undeclared object stays unknown: {bound:?}"
    );
}

/// ONT-06: an ambiguous alias is refused, never picked.
#[test]
fn an_ambiguous_document_alias_is_refused() {
    let mut snap = Snapshot::default();
    for id in ["symbol:a.rs::f", "symbol:b.rs::f"] {
        snap.entities.insert(
            id.into(),
            Entity {
                id: EntityId::new("symbol", id),
                kind: "symbol".into(),
                label: id.split("::").last().unwrap_or(id).into(),
                evidence: vec![],
            },
        );
    }
    snap.aliases.insert(
        "f".into(),
        vec!["symbol:a.rs::f".to_string(), "symbol:b.rs::f".to_string()],
    );
    let rels = relations::parse("f calls g", SourceLanguage::En, &calls_lexicon()).unwrap();
    let bound = relations::bind(&rels, |name| name_candidates(&snap, name));
    assert_eq!(
        bound[0].subject,
        Binding::Ambiguous(vec![
            "symbol:a.rs::f".to_string(),
            "symbol:b.rs::f".to_string(),
        ]),
        "two candidates are an ambiguity, never a pick: {bound:?}"
    );
    assert!(!bound[0].is_ground());
    assert_eq!(bound[0].grounded(), None);
}

/// ONT-06: a name nothing in the world knows stays unknown, not a guess.
#[test]
fn an_undeclared_name_stays_unknown() {
    let snap = Snapshot::default();
    let rels = relations::parse("ghost calls main", SourceLanguage::En, &calls_lexicon()).unwrap();
    let bound = relations::bind(&rels, |name| name_candidates(&snap, name));
    assert_eq!(bound[0].subject, Binding::Unknown);
}

/// ONT-06: an observed edge is asserted, not derived, so it carries no
/// derivation evidence and none is invented for it.
#[test]
fn an_observed_edge_carries_no_derivation_evidence() {
    let snap = build_snapshot_with_ontology(
        &[obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", "")],
        None,
        None,
        None,
    );
    let edge = snap
        .edges
        .iter()
        .find(|e| e.predicate.as_str() == "CALLS")
        .expect("the fold emits the observed edge");
    assert!(!edge.provenance.is_empty());
    assert_eq!(
        edge.derivation, None,
        "an asserted edge derives from nothing: {edge:?}"
    );
}

/// ONT-06: derivation evidence names the declaration that produced an
/// entailed edge, at the fold — the engine test alone is easy to lose; this
/// pins it inside the invariant suite. The closure exists only in `owl` mode,
/// so the test says which mode it ran in instead of assuming.
#[test]
fn a_folded_entailed_edge_names_the_rule_and_its_premises_do_not() {
    let mut ontology = Ontology::new("owl-derivation")
        .entity("physis:symbol", "Symbol", ["id"], "entity")
        .relation(
            "physis:calls",
            "CALLS",
            "physis:symbol",
            "physis:symbol",
            "n",
        )
        .finalize();
    ontology
        .relations
        .get_mut("physis:calls")
        .unwrap()
        .transitive = true;
    let ontology = ontology.finalize();
    let snap = build_snapshot_with_ontology(
        &[
            obs("host", "rel|CALLS|symbol:m1:a|symbol:m1:b", ""),
            obs("host", "rel|CALLS|symbol:m1:b|symbol:m1:c", ""),
        ],
        None,
        None,
        Some(&ontology),
    );
    let derived = snap.edges.iter().find(|e| {
        e.source.0 == "symbol:m1:a"
            && e.target.0 == "symbol:m1:c"
            && e.predicate.as_str() == "CALLS"
    });
    if physis_query::REASONING_MODE == "reasoning=owl" {
        let derived = derived.expect("transitive entailment must add the derived edge");
        assert_eq!(
            derived.derivation.as_deref(),
            Some("transitive closure of CALLS"),
            "a derived edge names the declaration that produced it: {derived:?}"
        );
    } else {
        assert!(
            derived.is_none(),
            "without the owl feature no closure is derived: {derived:?}"
        );
    }
    for asserted in snap.edges.iter().filter(|e| e.target.0 == "symbol:m1:b") {
        assert_eq!(
            asserted.derivation, None,
            "an asserted premise derives from nothing: {asserted:?}"
        );
    }
}

/// ONT-06: when a declared alias key equals a canonical entity id, the alias
/// wins — intentional (declarations outrank assertions), pinned here.
#[test]
fn a_declared_alias_shadows_a_canonical_id_of_the_same_name() {
    let mut snap = Snapshot::default();
    let canonical = "symbol:a.rs::f";
    snap.entities.insert(
        canonical.into(),
        Entity {
            id: EntityId::new("symbol", canonical),
            kind: "symbol".into(),
            label: "f".into(),
            evidence: vec![],
        },
    );
    snap.aliases.insert(
        canonical.into(),
        vec!["symbol:declared::target".to_string()],
    );
    // Intentional: a document declaration outranks the raw id, so the answer
    // is the declared target alone, never both.
    assert_eq!(
        name_candidates(&snap, canonical),
        vec!["symbol:declared::target".to_string()],
        "a declared alias wins over the same-named canonical id"
    );
}
