//! RAU packet 2: producer/consumer fixtures over the unified admission boundary.
//!
//! Proves invariants A, B, C, D, E, G, H for the fold's shared relation-admission
//! contract: lane refusal records a diagnostic and keeps the observation, unknown
//! verbs never become fallback edges, ontology entailments stay distinguishable
//! from asserted edges, and repeated identical observations dedupe without
//! inventing confidence.

use physis_kernel::{Observation, Relation, RelationType};
use physis_query::build_snapshot;

fn obs(source: &str, subject: &str, seq: u64) -> Observation {
    let mut observation = Observation::new(source, subject).by("rau-fixture");
    observation.seq = seq;
    observation
}

fn has_edge(
    snap: &physis_query::Snapshot,
    source: &str,
    predicate: RelationType,
    target: &str,
) -> bool {
    snap.edges
        .iter()
        .any(|e| e.source.0 == source && e.predicate == predicate && e.target.0 == target)
}

fn edge_of<'a>(
    snap: &'a physis_query::Snapshot,
    source: &str,
    predicate: RelationType,
    target: &str,
) -> &'a Relation {
    snap.edges
        .iter()
        .find(|e| e.source.0 == source && e.predicate == predicate && e.target.0 == target)
        .unwrap_or_else(|| {
            panic!(
                "missing edge {source} --{}--> {target} in {:?}",
                predicate.as_str(),
                snap.edges
                    .iter()
                    .map(|e| (&e.source.0, e.predicate.as_str(), &e.target.0))
                    .collect::<Vec<_>>()
            )
        })
}

fn contradiction_for<'a>(
    snap: &'a physis_query::Snapshot,
    source: &str,
    target: &str,
    seq: u64,
) -> &'a physis_ontology::OntologyViolation {
    snap.contradictions
        .iter()
        .find(|v| v.source == source && v.target == target && v.seq == seq)
        .unwrap_or_else(|| {
            panic!(
                "missing contradiction for {source}->{target}@{seq} in {:?}",
                snap.contradictions
            )
        })
}

fn assert_refused_no_edge_but_recorded(
    snap: &physis_query::Snapshot,
    source: &str,
    subject: &str,
    predicate: RelationType,
    from: &str,
    to: &str,
    seq: u64,
) {
    assert!(
        !has_edge(snap, from, predicate, to),
        "refused relation must not become an edge"
    );
    assert!(
        snap.observations
            .iter()
            .any(|o| o.source.0 == source && o.subject == subject && o.seq == seq),
        "refused observation must remain in the log"
    );
    let diagnostic = contradiction_for(snap, from, to, seq);
    assert_eq!(
        diagnostic.predicate,
        predicate.as_str().to_ascii_lowercase().replace('_', "-")
    );
    assert_eq!(diagnostic.source, from);
    assert_eq!(diagnostic.target, to);
    assert_eq!(diagnostic.seq, seq);
    assert!(
        diagnostic.reason.contains(predicate.as_str())
            || diagnostic.reason.contains("lane refusal"),
        "diagnostic must name the predicate/reason: {}",
        diagnostic.reason
    );
}

fn assert_observation_backed_shape(edge: &Relation) {
    assert!(
        !edge.provenance.is_empty(),
        "observation-backed edge must carry provenance"
    );
    assert_eq!(
        edge.derivation, None,
        "observation-backed edge must not be derived"
    );
    assert_eq!(
        edge.confidence,
        Relation::confidence_from(&edge.provenance, None, None),
        "confidence must come from confidence_from"
    );
}

#[test]
fn host_rel_claims_admit_valid_and_refuse_invalid_lane() {
    let admitted = "rel|ATTACHES|machine:m1|iface:m1:eth0";
    let refused = "rel|CONTAINS|file:a|file:b";
    let snap = build_snapshot(
        &[obs("host", admitted, 1), obs("host", refused, 2)],
        None,
        None,
    );

    let edge = edge_of(&snap, "machine:m1", RelationType::Attaches, "iface:m1:eth0");
    assert_eq!(edge.provenance, vec![1]);
    assert_observation_backed_shape(edge);

    assert_refused_no_edge_but_recorded(
        &snap,
        "host",
        refused,
        RelationType::Contains,
        "file:a",
        "file:b",
        2,
    );
}

#[test]
fn hyprland_rel_claims_admit_lanes_and_reject_unknown_verbs() {
    let ws_contains = "rel|CONTAINS|workspace:1|window:0xabc";
    let proc_owns = "rel|OWNS|process:100|window:0xabc";
    let unknown = "rel|FROBNICATE|workspace:1|window:0xabc";
    let snap = build_snapshot(
        &[
            obs("hyprland", ws_contains, 10),
            obs("hyprland", proc_owns, 11),
            obs("hyprland", unknown, 12),
        ],
        None,
        None,
    );

    let contains = edge_of(&snap, "workspace:1", RelationType::Contains, "window:0xabc");
    assert_observation_backed_shape(contains);
    let owns = edge_of(&snap, "process:100", RelationType::Owns, "window:0xabc");
    assert_observation_backed_shape(owns);

    assert!(
        !snap.edges.iter().any(|e| {
            e.source.0 == "workspace:1"
                && e.target.0 == "window:0xabc"
                && e.predicate != RelationType::Contains
        }),
        "unknown verb must yield no fallback relation"
    );
    assert!(
        !snap.edges.iter().any(|e| {
            (e.source.0 == "workspace:1" || e.source.0 == "window:0xabc")
                && e.predicate == RelationType::DependsOn
        }),
        "unknown verb must not become DEPENDS_ON or another fallback"
    );
    assert!(
        snap.observations
            .iter()
            .any(|o| o.source.0 == "hyprland" && o.subject == unknown && o.seq == 12),
        "unknown-verb observation must remain in the log"
    );
}

#[test]
fn moonraker_rel_claims_admit_and_refuse_with_diagnostics() {
    let admitted = "rel|RUNS|printer:p1|job:j1";
    let refused = "rel|CONTROLS|printer:p1|stepper:x";
    let snap = build_snapshot(
        &[
            obs("moonraker", admitted, 20),
            obs("moonraker", refused, 21),
        ],
        None,
        None,
    );

    let edge = edge_of(&snap, "printer:p1", RelationType::Runs, "job:j1");
    assert_observation_backed_shape(edge);

    assert_refused_no_edge_but_recorded(
        &snap,
        "moonraker",
        refused,
        RelationType::Controls,
        "printer:p1",
        "stepper:x",
        21,
    );
}

#[test]
fn logistics_rel_claims_admit_and_refuse_reversed_shapes() {
    let moved = "rel|MOVED_TO|item:bolt|location:wh1";
    let stocked = "rel|STOCKED_AT|location:wh1|item:bolt";
    let reversed = "rel|MOVED_TO|location:wh1|item:bolt";
    let snap = build_snapshot(
        &[
            obs("logistics", moved, 30),
            obs("logistics", stocked, 31),
            obs("logistics", reversed, 32),
        ],
        None,
        None,
    );

    assert_observation_backed_shape(edge_of(
        &snap,
        "item:bolt",
        RelationType::MovedTo,
        "location:wh1",
    ));
    assert_observation_backed_shape(edge_of(
        &snap,
        "location:wh1",
        RelationType::StockedAt,
        "item:bolt",
    ));

    assert_refused_no_edge_but_recorded(
        &snap,
        "logistics",
        reversed,
        RelationType::MovedTo,
        "location:wh1",
        "item:bolt",
        32,
    );
}

#[test]
fn repeated_identical_rel_observations_dedupe_with_preserved_provenance() {
    let subject = "rel|MOVED_TO|item:widget|location:shelf";
    let snap = build_snapshot(
        &[obs("logistics", subject, 40), obs("logistics", subject, 41)],
        None,
        None,
    );

    let matches: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| {
            e.source.0 == "item:widget"
                && e.predicate == RelationType::MovedTo
                && e.target.0 == "location:shelf"
        })
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "identical relations must fold to one edge"
    );
    let edge = matches[0];
    assert_eq!(
        edge.provenance,
        vec![40, 41],
        "provenance must be preserved"
    );
    assert_eq!(edge.derivation, None);
    assert_eq!(
        edge.confidence,
        Relation::confidence_from(&edge.provenance, None, None),
        "dedupe must not invent confidence"
    );
}

#[test]
fn admitted_edges_are_structurally_uniform_across_domains() {
    let host = "rel|ATTACHES|machine:mh|iface:mh:eth0";
    let logistics = "rel|STOCKED_AT|location:wh2|item:part";
    let snap = build_snapshot(
        &[obs("host", host, 50), obs("logistics", logistics, 51)],
        None,
        None,
    );

    let host_edge = edge_of(&snap, "machine:mh", RelationType::Attaches, "iface:mh:eth0");
    let logistics_edge = edge_of(&snap, "location:wh2", RelationType::StockedAt, "item:part");
    assert_observation_backed_shape(host_edge);
    assert_observation_backed_shape(logistics_edge);
    assert_eq!(host_edge.provenance, vec![50]);
    assert_eq!(logistics_edge.provenance, vec![51]);
}

#[cfg(feature = "owl")]
#[test]
fn owl_entailment_is_distinguishable_from_asserted_edges() {
    use physis_query::build_snapshot_with_ontology;

    let mut ontology = physis_ontology::Ontology::new("rau-owl")
        .entity("physis:symbol", "Symbol", ["id"], "symbol")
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
        .expect("calls relation")
        .transitive = true;
    let ontology = ontology.finalize();

    let snap = build_snapshot_with_ontology(
        &[
            obs("host", "rel|CALLS|symbol:a|symbol:b", 60),
            obs("host", "rel|CALLS|symbol:b|symbol:c", 61),
        ],
        None,
        None,
        Some(&ontology),
    );

    let asserted = edge_of(&snap, "symbol:a", RelationType::Calls, "symbol:b");
    assert_eq!(asserted.derivation, None);
    assert!(!asserted.provenance.is_empty());

    let entailed = edge_of(&snap, "symbol:a", RelationType::Calls, "symbol:c");
    assert_eq!(
        entailed.derivation.as_deref(),
        Some("transitive closure of CALLS"),
        "entailed edge must carry derivation"
    );
    // Witness backfill records the premises that produced this entailment; before
    // backfill provenance is empty. Either state is distinguishable from asserted
    // because asserted edges never carry derivation.
    assert_ne!(entailed.derivation, asserted.derivation);
}
