//! The ontology is an inventory, not a wish list.
//!
//! Nothing used to tie `Ontology::canonical()` to the engine: the schema could
//! declare 9 entities while the module registry claimed 44 object kinds and the
//! kernel defined 28 relation verbs, and no gate noticed. These two tests are
//! that gate. They are derived from the machine-readable catalogues
//! (`physis_registry::registry()`, `physis_kernel::RelationType::ALL`), so a
//! new kind or verb fails here until the schema learns it — no list to update
//! by hand.
//!
//! The canonical ontology also declares host and printer kinds that no registry
//! lists (`machine`, `iface`, `mcu`, …). Those are outside this gate's reach by
//! construction: they are checked where they are emitted, not here.

use physis_ontology::Ontology;

/// Every object kind a module claims must be a declared entity, keyed by
/// `id_kind` — the exact string the engine stamps on derived entities.
#[test]
fn canonical_declares_every_object_kind_the_registry_claims() {
    let ontology = Ontology::canonical();
    let declared: Vec<&str> = ontology
        .entities
        .values()
        .map(|e| e.id_kind.as_str())
        .collect();

    let mut missing: Vec<&str> = physis_registry::registry()
        .modules()
        .flat_map(|m| m.object_kinds.iter().map(String::as_str))
        .filter(|kind| !declared.contains(kind))
        .collect();
    missing.sort_unstable();
    missing.dedup();

    assert!(
        missing.is_empty(),
        "object kinds the engine emits but the ontology does not declare: {missing:?}"
    );
}

/// Every kernel relation verb must be declared, and every declared relation
/// must point at entities that exist. A verb with no schema entry is a verb an
/// agent cannot look up before using it.
#[test]
fn canonical_declares_every_kernel_relation_verb() {
    let ontology = Ontology::canonical();
    let verb_of = |label: &str| label.to_ascii_uppercase().replace(' ', "_");
    let names: Vec<String> = ontology
        .relations
        .values()
        .map(|r| verb_of(&r.name))
        .collect();

    let missing: Vec<&str> = physis_kernel::RelationType::ALL
        .iter()
        .map(|verb| verb.as_str())
        .filter(|verb| !names.iter().any(|name| name == verb))
        .collect();

    assert!(
        missing.is_empty(),
        "relation verbs the kernel defines but the ontology does not declare: {missing:?}"
    );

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
