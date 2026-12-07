//! External OWL 2 RL materialization (feature `owl`).
//!
//! The default build does not link a reasoner: the in-house typed layer
//! (`Ontology::validate_edge`) already runs the fold checks. With the `owl`
//! feature this module can materialize an imported ontology + data set and
//! return the entailed triples, so an external schema is checked with a real
//! OWL 2 RL engine. It reports the engine's output and never rewrites the
//! world: provenance stays with the log, as everywhere else.

use std::path::PathBuf;

/// Ontology IRI namespace, identical to the Turtle emitter.
pub const ONTOLOGY_NS: &str = "http://physis.dev/ontology#";
/// World node namespace: every entity id is hex-encoded into it, so a
/// round-trip through RDF cannot collide or lose a character.
pub const WORLD_NS: &str = "http://physis.dev/world/";

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS_SUBCLASS: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
const RDFS_DOMAIN: &str = "http://www.w3.org/2000/01/rdf-schema#domain";
const RDFS_RANGE: &str = "http://www.w3.org/2000/01/rdf-schema#range";
const OWL_CLASS: &str = "http://www.w3.org/2002/07/owl#Class";
const OWL_OBJECT_PROPERTY: &str = "http://www.w3.org/2002/07/owl#ObjectProperty";
const OWL_TRANSITIVE: &str = "http://www.w3.org/2002/07/owl#TransitiveProperty";

type Triple = (String, String, String);

fn hex_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.as_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex_decode(input: &str) -> Option<String> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(input.len() / 2);
    for pair in input.as_bytes().chunks(2) {
        let text = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(text, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

/// Encode a world entity id as an IRI node.
pub fn world_iri(id: &str) -> String {
    format!("{WORLD_NS}{}", hex_encode(id))
}

/// Decode a world IRI node back to its entity id.
pub fn world_id(iri: &str) -> Option<String> {
    hex_decode(iri.strip_prefix(WORLD_NS)?)
}

fn local(id: &str) -> &str {
    id.trim_start_matches("physis:")
}

/// The TBox as triples: classes, subclass axioms, object properties with
/// domain/range, and `owl:TransitiveProperty` for declared transitivity.
/// Mirrors `Ontology::to_turtle` fact-for-fact.
pub fn ontology_triples(ontology: &crate::Ontology) -> Vec<Triple> {
    let mut out = Vec::new();
    for (id, def) in &ontology.entities {
        let iri = format!("{ONTOLOGY_NS}{}", local(id));
        out.push((iri.clone(), RDF_TYPE.into(), OWL_CLASS.into()));
        if let Some(parent) = &def.parent {
            out.push((
                iri,
                RDFS_SUBCLASS.into(),
                format!("{ONTOLOGY_NS}{}", local(parent)),
            ));
        }
    }
    for relation in ontology.relations.values() {
        let iri = format!("{ONTOLOGY_NS}{}", local(&relation.id));
        out.push((iri.clone(), RDF_TYPE.into(), OWL_OBJECT_PROPERTY.into()));
        if relation.transitive {
            out.push((iri.clone(), RDF_TYPE.into(), OWL_TRANSITIVE.into()));
        }
        let domain = endpoint_class(
            &mut out,
            relation,
            "domain",
            &relation.from,
            &relation.allowed_from,
        );
        out.push((iri.clone(), RDFS_DOMAIN.into(), domain));
        let range = endpoint_class(
            &mut out,
            relation,
            "range",
            &relation.to,
            &relation.allowed_to,
        );
        out.push((iri, RDFS_RANGE.into(), range));
    }
    out
}

/// The class a relation endpoint points at, materializing a union when the
/// relation accepts more than one kind.
///
/// The Turtle export writes a real `owl:unionOf` list. Here the equivalent
/// consequence is written with subclass axioms — member → union — because that
/// is the only direction a range check needs, and it keeps the in-memory graph
/// free of RDF list plumbing. Ignoring `allowed_from`/`allowed_to` is what made
/// the fold flag every second-lane edge (ONT-04).
fn endpoint_class(
    out: &mut Vec<Triple>,
    relation: &crate::RelDef,
    side: &str,
    primary: &str,
    allowed: &[String],
) -> String {
    let primary_iri = format!("{ONTOLOGY_NS}{}", local(primary));
    if allowed.is_empty() {
        return primary_iri;
    }
    let union_iri = format!("{ONTOLOGY_NS}{}_{side}", local(&relation.id));
    out.push((union_iri.clone(), RDF_TYPE.into(), OWL_CLASS.into()));
    for member in std::iter::once(primary).chain(allowed.iter().map(String::as_str)) {
        let member_iri = format!("{ONTOLOGY_NS}{}", local(member));
        out.push((member_iri, RDFS_SUBCLASS.into(), union_iri.clone()));
    }
    union_iri
}

/// The predicate IRI for a kernel verb, when the ontology declares it.
pub fn relation_iri(ontology: &crate::Ontology, verb: &str) -> Option<String> {
    ontology
        .relation_for(verb)
        .map(|r| format!("{ONTOLOGY_NS}{}", local(&r.id)))
}

/// The canonical verb whose IRI a predicate names, when it is one of ours.
pub fn relation_verb(ontology: &crate::Ontology, iri: &str) -> Option<String> {
    let wanted = format!("{ONTOLOGY_NS}{}", local_iri(iri));
    ontology
        .relations
        .values()
        .find(|r| format!("{ONTOLOGY_NS}{}", local(&r.id)) == wanted)
        .map(|r| r.name.clone())
}

fn local_iri(iri: &str) -> &str {
    iri.strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(iri)
        .strip_prefix(ONTOLOGY_NS)
        .unwrap_or(iri)
}

/// One entailed triple, as the reasoner emits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entailment {
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

/// Materialization outcome: what went in, what came out, what the engine
/// reported as a rule violation (diagnostics are not errors in the log).
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub input_triples: usize,
    pub entailed: Vec<Entailment>,
    pub errors: Vec<String>,
}

/// The class IRI for a world entity kind, when the ontology declares it.
///
/// Only declared kinds get a type assertion. Inventing a class here would make
/// the reasoner accept an edge the typed fold would refuse.
pub fn kind_iri(ontology: &crate::Ontology, kind: &str) -> Option<String> {
    let id = format!("physis:{kind}");
    if ontology.entities.contains_key(&id) || ontology.entities.contains_key(kind) {
        Some(format!("{ONTOLOGY_NS}{}", local(&id)))
    } else {
        None
    }
}

/// The `rdf:type` predicate IRI, for callers building the ABox.
pub fn rdf_type() -> &'static str {
    RDF_TYPE
}

/// Whether a reasoner diagnostic is the `rdfs:range` misfire on a class.
///
/// `reasonable` 0.4.4 raises `RDFS.DATATYPE_RANGE` for any range it cannot
/// prove is a class, including a range asserted `a owl:Class` with a typed
/// subject — reproduced on a two-triple fixture. Our TBox emits no
/// `rdfs:Datatype` at all, so today every such diagnostic is false and the
/// typed fold has already judged the edge. A diagnostic naming a range we did
/// *not* declare is kept: that is a real disagreement, not this defect.
pub fn is_false_datatype_range(ontology: &crate::Ontology, error: &str) -> bool {
    if !error.contains("RDFS.DATATYPE_RANGE") {
        return false;
    }
    let Some(at) = error.find("is not in datatype <") else {
        return false;
    };
    let rest = &error[at + "is not in datatype <".len()..];
    let Some(end) = rest.find('>') else {
        return false;
    };
    let iri = &rest[..end];
    let local = iri.strip_prefix(ONTOLOGY_NS).unwrap_or(iri);
    if ontology.entities.contains_key(&format!("physis:{local}"))
        || ontology.entities.contains_key(local)
    {
        return true;
    }
    // The union classes are ours too, even though they are synthesized from
    // `allowed_from`/`allowed_to` rather than declared as entities.
    ontology.relations.values().any(|relation| {
        let base = self::local(&relation.id);
        iri == format!("{ONTOLOGY_NS}{base}_range") || iri == format!("{ONTOLOGY_NS}{base}_domain")
    })
}

/// Run OWL 2 RL forward materialization over Turtle/N-Triples sources.
///
/// `files` are loaded in order; on any load failure the call refuses rather
/// than reasoning over a partial ontology.
pub fn materialize(files: &[PathBuf]) -> Result<Report, String> {
    let mut builder = reasonable::reasoner::ReasonerBuilder::new();
    for file in files {
        builder = builder.with_file(file.to_string_lossy().into_owned());
    }
    let mut reasoner = builder.build().map_err(|e| e.to_string())?;
    reasoner.reason();
    let input_triples = reasoner.get_input().len();
    let entailed = reasoner
        .get_triples_string()
        .into_iter()
        .map(|(subject, predicate, object)| Entailment {
            subject,
            predicate,
            object,
        })
        .collect();
    let errors = reasoner
        .errors()
        .iter()
        .map(|e| format!("{} {}: {}", e.code(), e.rule(), e.message()))
        .collect();
    Ok(Report {
        input_triples,
        entailed,
        errors,
    })
}

/// Materialize an in-memory TBox + ABox. The returned `entailed` list is the
/// full closure (input included), so a caller can diff it against the ABox.
pub fn materialize_owned(tbox: &[Triple], abox: &[Triple]) -> Result<Report, String> {
    let mut reasoner = reasonable::reasoner::Reasoner::new();
    let mut triples = Vec::with_capacity(tbox.len() + abox.len());
    for (subject, predicate, object) in tbox.iter().chain(abox.iter()) {
        let subject = oxrdf::NamedNode::new(subject.as_str()).map_err(|e| e.to_string())?;
        let predicate = oxrdf::NamedNode::new(predicate.as_str()).map_err(|e| e.to_string())?;
        let object = oxrdf::NamedNode::new(object.as_str()).map_err(|e| e.to_string())?;
        triples.push(oxrdf::Triple::new(subject, predicate, object));
    }
    reasoner.load_triples(triples);
    reasoner.reason();
    let input_triples = reasoner.get_input().len();
    let entailed = reasoner
        .get_triples_string()
        .into_iter()
        .map(|(subject, predicate, object)| Entailment {
            subject,
            predicate,
            object,
        })
        .collect();
    let errors = reasoner
        .errors()
        .iter()
        .map(|e| format!("{} {}: {}", e.code(), e.rule(), e.message()))
        .collect();
    Ok(Report {
        input_triples,
        entailed,
        errors,
    })
}

#[cfg(test)]
mod shacl_tests {
    use super::*;

    /// A real RDF parser must accept the export. The previous shape set wrote
    /// `sh:minCount 0 .` inside a blank node, which RDFLib rejected with
    /// "']' expected" (ONT-01); string assertions could not catch it.
    #[test]
    fn the_shacl_export_parses_as_turtle() {
        let ttl = crate::Ontology::canonical().to_shacl();
        let dir = std::env::temp_dir();
        let path = dir.join(format!("physis-shacl-{}.ttl", std::process::id()));
        std::fs::write(&path, &ttl).unwrap();
        let parsed = materialize(std::slice::from_ref(&path));
        std::fs::remove_file(&path).ok();
        assert!(
            parsed.is_ok(),
            "the SHACL export is not parseable Turtle: {:?}",
            parsed.err()
        );
    }

    #[test]
    fn a_blank_node_with_a_trailing_dot_is_rejected() {
        // Control: the old shape body. If the parser accepted this, the test
        // above would prove nothing.
        let broken = "@prefix sh: <http://www.w3.org/ns/shacl#> .\n\
                      @prefix : <http://physis.dev/ontology#> .\n\
                      :S a sh:NodeShape ; sh:property [ sh:path :p ; sh:minCount 0 . ] .\n";
        let dir = std::env::temp_dir();
        let path = dir.join(format!("physis-shacl-broken-{}.ttl", std::process::id()));
        std::fs::write(&path, broken).unwrap();
        let parsed = materialize(std::slice::from_ref(&path));
        std::fs::remove_file(&path).ok();
        assert!(parsed.is_err(), "the control parsed, so the check is blind");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subclass_entailment_is_materialized() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("physis-owl-test-{}.ttl", std::process::id()));
        std::fs::write(
            &path,
            "@prefix : <http://example.org/> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             :A rdfs:subClassOf :B .\n\
             :x a :A .\n",
        )
        .expect("write ttl");
        let report = materialize(std::slice::from_ref(&path)).expect("materialize");
        std::fs::remove_file(&path).ok();
        assert!(report.input_triples >= 2);
        let entailed = report.entailed.iter().any(|e| {
            e.subject.contains("example.org/x")
                && e.predicate.contains("22-rdf-syntax-ns#type")
                && e.object.contains("example.org/B")
        });
        assert!(
            entailed,
            "subclass entailment missing: {:?}",
            report.entailed
        );
    }
}
