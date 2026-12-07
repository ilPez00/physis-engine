//! Hand-authored demo worlds. No NextKB or ConceptNet text is bundled here;
//! every assertion is written for this repository and carries a source id and
//! licence. External adapters must keep their own attribution.
//!
//! The worlds are small on purpose: each candidate association can be checked
//! by reading the graph, and every supporting path is inspectable.

use std::sync::OnceLock;

use crate::graph::{ConceptGraph, Origin, Source};

pub const DEMO_SOURCE: &str = "demo:hand-authored";
pub const NEXTKB_JSONL: &str = include_str!("../data/nextkb/nextkb-subset.jsonl");
pub const CONCEPTNET_JSONL: &str = include_str!("../data/conceptnet/conceptnet-en-subset.jsonl");
pub const NEXTKB_EXTENDED_JSONL: &str = include_str!("../data/nextkb/nextkb-extended.jsonl");

/// The attributed NextKB ontology subset (CC BY 4.0).
pub fn nextkb() -> ConceptGraph {
    static G: OnceLock<ConceptGraph> = OnceLock::new();
    G.get_or_init(|| ConceptGraph::from_jsonl(NEXTKB_JSONL).expect("bundled NextKB subset parses"))
        .clone()
}

/// The attributed ConceptNet property subset (CC BY-SA 4.0).
pub fn conceptnet() -> ConceptGraph {
    static G: OnceLock<ConceptGraph> = OnceLock::new();
    G.get_or_init(|| {
        ConceptGraph::from_jsonl(CONCEPTNET_JSONL).expect("bundled ConceptNet subset parses")
    })
    .clone()
}

/// Optional broad NextKB subset generated from the full archive; not part of
/// the default combined graph, because it trades focus for coverage.
pub fn nextkb_extended() -> ConceptGraph {
    static G: OnceLock<ConceptGraph> = OnceLock::new();
    G.get_or_init(|| {
        ConceptGraph::from_jsonl(NEXTKB_EXTENDED_JSONL).expect("extended NextKB parses")
    })
    .clone()
}

/// Both sources, kept distinguishable by `source`/`license` on every assertion.
/// The small qualitative rule layer is applied only here and remains labelled
/// `Origin::Inferred`.
pub fn combined() -> ConceptGraph {
    static G: OnceLock<ConceptGraph> = OnceLock::new();
    G.get_or_init(|| {
        let mut g = merge(&nextkb(), &conceptnet());
        crate::rules::apply_qualitative_shapes(&mut g);
        g
    })
    .clone()
}
pub const DEMO_LICENSE: &str = "CC0-1.0";

fn base() -> ConceptGraph {
    let mut g = ConceptGraph::new();
    g.add_source(Source::new(DEMO_SOURCE, DEMO_LICENSE, "local"));
    g
}

/// The bottle cap world: perceptual neighbours plus deliberate negative
/// controls and ambiguous cases.
pub fn yellow_cap() -> ConceptGraph {
    let mut g = base();
    let obs = Origin::Observed;
    let imp = Origin::Imported;
    let s = DEMO_SOURCE;
    g.concept("cap", "bottle cap", "artifact");
    g.concept("sun", "Sun", "celestial");
    g.concept("wheel", "wheel", "artifact");
    g.concept("coin", "coin", "artifact");
    g.concept("tennis_ball", "tennis ball", "artifact");
    g.concept("cell", "cell", "biological");
    g.concept("cell_nucleus", "cell nucleus", "biological");
    g.concept("orange", "orange", "fruit");
    g.concept("moon", "Moon", "celestial");
    g.concept("mountain", "mountain", "landform");
    g.concept("book", "book", "artifact");
    g.concept("database", "database", "software");
    g.concept("theorem", "theorem", "abstract");
    g.concept("star", "star", "celestial_kind");
    g.concept("vehicle", "vehicle", "artifact_kind");
    g.concept("dna", "DNA", "biological");
    g.concept("records", "records", "data");
    g.concept("proof", "proof", "abstract");
    g.concept("sealing", "sealing", "function");
    g.concept("rolling", "rolling", "function");
    g.concept("currency", "currency", "function");
    g.concept("tennis", "tennis", "activity");
    g.concept("food", "food", "function");
    g.concept("reading", "reading", "activity");
    g.concept("storage", "storage", "function");
    g.concept("light", "light", "phenomenon");

    // Observed: the input object.
    g.property("cap", "color", "yellow", obs, 1.0, s);
    g.property("cap", "shape", "round", obs, 1.0, s);
    g.property("cap", "material", "plastic", obs, 1.0, s);
    g.property("cap", "size", "small", obs, 1.0, s);
    g.relation("cap", "used_for", "sealing", obs, 1.0, s);

    // Imported world knowledge.
    g.property("sun", "color", "yellow", imp, 0.9, s);
    g.property("sun", "shape", "round", imp, 0.9, s);
    g.relation("sun", "is_a", "star", imp, 0.9, s);
    g.relation("sun", "emits", "light", imp, 0.9, s);
    g.property("wheel", "shape", "round", imp, 0.9, s);
    g.relation("wheel", "part_of", "vehicle", imp, 0.9, s);
    g.relation("wheel", "used_for", "rolling", imp, 0.9, s);
    g.relation("wheel", "rotates", "rolling", imp, 0.9, s);
    g.property("coin", "shape", "round", imp, 0.9, s);
    g.property("coin", "material", "metal", imp, 0.9, s);
    g.relation("coin", "used_for", "currency", imp, 0.9, s);
    g.property("tennis_ball", "shape", "round", imp, 0.9, s);
    g.property("tennis_ball", "color", "yellow", imp, 0.9, s);
    g.relation("tennis_ball", "used_for", "tennis", imp, 0.9, s);
    g.property("cell", "shape", "round", imp, 0.7, s);
    g.relation("cell", "contains", "cell_nucleus", imp, 0.9, s);
    g.relation("cell", "part_of", "dna", imp, 0.5, s);
    g.property("cell_nucleus", "shape", "round", imp, 0.8, s);
    g.relation("cell_nucleus", "contains", "dna", imp, 0.9, s);
    g.relation("cell_nucleus", "part_of", "cell", imp, 0.9, s);
    g.property("orange", "shape", "round", imp, 0.9, s);
    g.property("orange", "color", "orange", imp, 0.9, s);
    g.relation("orange", "used_for", "food", imp, 0.9, s);
    g.property("moon", "shape", "round", imp, 0.9, s);
    g.property("moon", "color", "gray", imp, 0.9, s);
    g.relation("moon", "orbits", "planet", imp, 0.9, s);
    g.property("mountain", "shape", "irregular", imp, 0.9, s);
    g.property("mountain", "material", "rock", imp, 0.9, s);
    g.property("book", "shape", "rectangular", imp, 0.9, s);
    g.relation("book", "used_for", "reading", imp, 0.9, s);
    g.relation("database", "used_for", "storage", imp, 0.9, s);
    g.relation("database", "contains", "records", imp, 0.9, s);
    g.relation("theorem", "requires", "proof", imp, 0.9, s);
    g
}

/// The cell / solar-system / atom worlds. The classic atom–solar-system
/// analogy is included because it has genuine relational structure *and*
/// known invalid physical correspondences; the cell–solar comparison is
/// included because it should not be forced into a strong analogy.
pub fn cell_solar() -> ConceptGraph {
    let mut g = base();
    let imp = Origin::Imported;
    let s = DEMO_SOURCE;
    for (id, label, kind) in [
        ("cell", "cell", "system"),
        ("cell_nucleus", "nucleus", "part"),
        ("dna", "DNA", "part"),
        ("organism", "organism", "system"),
        ("solar", "solar system", "system"),
        ("sun", "Sun", "part"),
        ("planet", "planet", "part"),
        ("orbit_s", "orbit", "process"),
        ("gravity", "gravity", "force"),
        ("atom", "atom", "system"),
        ("atom_nucleus", "atomic nucleus", "part"),
        ("electron", "electron", "part"),
        ("orbit_a", "orbit", "process"),
        ("electrostatic", "electrostatic force", "force"),
        ("micro", "microscopic", "scale"),
        ("macro", "macroscopic", "scale"),
    ] {
        g.concept(id, label, kind);
    }
    g.relation("organism", "contains", "cell", imp, 0.9, s);
    g.relation("cell", "contains", "cell_nucleus", imp, 0.9, s);
    g.relation("cell_nucleus", "contains", "dna", imp, 0.9, s);
    g.relation("cell_nucleus", "part_of", "cell", imp, 0.9, s);
    g.relation("solar", "contains", "sun", imp, 0.9, s);
    g.relation("solar", "contains", "planet", imp, 0.9, s);
    g.relation("planet", "orbits", "sun", imp, 0.9, s);
    g.relation("gravity", "causes", "orbit_s", imp, 0.9, s);
    g.relation("atom", "contains", "atom_nucleus", imp, 0.9, s);
    g.relation("atom", "contains", "electron", imp, 0.9, s);
    g.relation("electron", "orbits", "atom_nucleus", imp, 0.9, s);
    g.relation("electrostatic", "causes", "orbit_a", imp, 0.9, s);
    g.relation("atom", "has_scale", "micro", imp, 0.9, s);
    g.relation("solar", "has_scale", "macro", imp, 0.9, s);
    g.relation("cell", "has_scale", "micro", imp, 0.9, s);
    g
}

/// Two evolving streams: philosophy of identity/change and Rust state
/// transitions. The roots are `change` and `mutation`; the graph contains one
/// genuine transformation correspondence and two speculative ones.
pub fn two_streams() -> (ConceptGraph, ConceptGraph) {
    let mut phil = base();
    let mut rust = base();
    let imp = Origin::Imported;
    let s = DEMO_SOURCE;
    for (id, label) in [
        ("identity", "identity"),
        ("difference", "difference"),
        ("change", "change"),
        ("becoming", "becoming"),
        ("contradiction", "contradiction"),
        ("persistence", "persistence"),
    ] {
        phil.concept(id, label, "concept");
    }
    phil.relation("identity", "requires", "difference", imp, 0.9, s);
    phil.relation("change", "transforms", "identity", imp, 0.9, s);
    phil.relation("contradiction", "drives", "becoming", imp, 0.9, s);
    phil.relation("persistence", "resists", "change", imp, 0.9, s);

    for (id, label) in [
        ("state", "state"),
        ("mutation", "mutation"),
        ("transition", "transition"),
        ("dependency", "dependency"),
        ("ownership", "ownership"),
        ("borrow", "borrow"),
        ("read", "read"),
    ] {
        rust.concept(id, label, "concept");
    }
    rust.relation("mutation", "transforms", "state", imp, 0.9, s);
    rust.relation("dependency", "constrains", "mutation", imp, 0.9, s);
    rust.relation("ownership", "prevents", "mutation", imp, 0.9, s);
    rust.relation("borrow", "permits", "read", imp, 0.9, s);

    (phil, rust)
}

pub fn merge(a: &ConceptGraph, b: &ConceptGraph) -> ConceptGraph {
    let mut out = a.clone();
    for (id, c) in &b.nodes {
        out.nodes.entry(id.clone()).or_insert_with(|| c.clone());
    }
    for s in b.sources.values() {
        out.sources.entry(s.id.clone()).or_insert_with(|| s.clone());
    }
    for a in &b.assertions {
        if !out.assertions.iter().any(|x| x.key() == a.key()) {
            out.assertions.push(a.clone());
        }
    }
    out
}

/// Two opaque systems with identical relational structure and disjoint labels.
/// Surface retrieval cannot pair them; structural mapping can. This is the
/// clean negative control for "meaning is not merely similarity".
pub fn opaque_systems() -> ConceptGraph {
    let mut g = base();
    let imp = Origin::Imported;
    let s = DEMO_SOURCE;
    for id in ["A", "B", "C", "D", "W", "X", "Y", "Z"] {
        g.concept(id, id, "opaque");
    }
    g.relation("A", "drives", "B", imp, 0.9, s);
    g.relation("B", "transforms", "C", imp, 0.9, s);
    g.relation("C", "requires", "D", imp, 0.9, s);
    g.relation("D", "supports", "A", imp, 0.9, s);
    g.relation("W", "drives", "X", imp, 0.9, s);
    g.relation("X", "transforms", "Y", imp, 0.9, s);
    g.relation("Y", "requires", "Z", imp, 0.9, s);
    g.relation("Z", "supports", "W", imp, 0.9, s);
    g
}

/// A labeled cross-stream correspondence: source, target, reason.
pub type StreamLabel = (&'static str, &'static str, &'static str);

/// Hand-labeled correspondences for the two-stream demo.
///
/// The first list is structural identity (same relation class and role); the
/// second is speculative (different mechanism, same abstract position).
pub fn two_stream_labels() -> (Vec<StreamLabel>, Vec<StreamLabel>) {
    (
        vec![
            ("change", "mutation", "both transform their subject"),
            (
                "identity",
                "state",
                "both are the object of the transform relation",
            ),
        ],
        vec![
            (
                "contradiction",
                "dependency",
                "drive vs constrain: different relation class",
            ),
            (
                "persistence",
                "ownership",
                "resist vs prevent: different mechanism",
            ),
        ],
    )
}
