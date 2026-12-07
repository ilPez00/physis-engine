//! RAU packet 6: evidence-backed cross-domain join or explicit abstention.
//!
//! Fixture world: a 3D printer (moonraker domain), an active print job, an
//! inventory item it requires, and that item's recorded location (logistics
//! domain). Proves the join is either evidence-backed through real observations
//! or explicitly absent (UNKNOWN) — never inferred from co-occurrence.
//!
//! No production code changes; no artificial edges. Findings: see
//! docs/plans/2026-11-16-rau-producer-inventory.md ("Packet 6 findings").

use physis_kernel::{Observation, RelationType};
use physis_query::{biography, build_snapshot, diff, Snapshot};

fn obs(source: &str, subject: &str, seq: u64) -> Observation {
    let mut observation = Observation::new(source, subject).by("rau-p6-fixture");
    observation.seq = seq;
    observation
}

fn edge_of<'a>(
    snap: &'a Snapshot,
    source: &str,
    predicate: RelationType,
    target: &str,
) -> &'a physis_kernel::Relation {
    snap.edges
        .iter()
        .find(|e| e.source.0 == source && e.predicate == predicate && e.target.0 == target)
        .unwrap_or_else(|| {
            panic!(
                "missing edge {source} --{}--> {target} in {:?}",
                predicate.as_str(),
                snap.edges
                    .iter()
                    .map(|e| (
                        &e.source.0,
                        e.predicate.as_str(),
                        &e.target.0,
                        &e.provenance
                    ))
                    .collect::<Vec<_>>()
            )
        })
}

/// Baseline world: printer runs a job; an inventory item has a recorded
/// location. No observation names a dependency/requirement between the job and
/// the item (the cross-domain bridge is absent).
fn abstention_world() -> Snapshot {
    build_snapshot(
        &[
            obs("moonraker", "rel|RUNS|printer:voron|job:j1", 1),
            obs(
                "logistics",
                "rel|MOVED_TO|item:filament-pla|location:shelf-a",
                2,
            ),
        ],
        None,
        None,
    )
}

/// Scenario 1 (connected case): RESOLVED by operator decision 2026-11-16.
/// REQUIRES (job -> item) is now declared vocabulary with a measured lane;
/// the connected case is exercised by
/// `connected_case_job_requires_item_makes_the_bridge_expressible`. CONSUMES
/// and USES stay absent — one verb was needed, not three; more are added
/// only when a real producer emits them.
#[test]
fn requirement_vocabulary_matches_the_operator_decision() {
    assert_eq!(
        RelationType::parse("REQUIRES"),
        Some(RelationType::Requires)
    );
    assert!(RelationType::ALL.iter().any(|v| v.as_str() == "REQUIRES"));
    for verb in ["CONSUMES", "USES"] {
        assert!(
            RelationType::parse(verb).is_none(),
            "requirement verb {verb} unexpectedly exists; add it only with a real producer and an operator decision"
        );
    }
}

#[test]
fn abstention_case_no_requirement_edge_inferred_from_cooccurrence() {
    let snap = abstention_world();

    // Evidence-backed facts that DO exist in this world.
    let runs = edge_of(&snap, "printer:voron", RelationType::Runs, "job:j1");
    assert_eq!(runs.provenance, vec![1], "RUNS must cite its observation");
    assert_eq!(runs.derivation, None, "RUNS is observation-backed");
    assert!(runs.confidence > 0.0);

    let moved = edge_of(
        &snap,
        "item:filament-pla",
        RelationType::MovedTo,
        "location:shelf-a",
    );
    assert_eq!(
        moved.provenance,
        vec![2],
        "MOVED_TO must cite its observation"
    );
    assert_eq!(moved.derivation, None, "MOVED_TO is observation-backed");

    // Cross-domain entities co-exist in one world (printer/job + item/location).
    for id in [
        "printer:voron",
        "job:j1",
        "item:filament-pla",
        "location:shelf-a",
    ] {
        assert!(
            snap.entities.contains_key(id),
            "expected co-existing entity {id} to be present; no inference may follow from this co-existence"
        );
    }

    // Typed absence: no observation names a dependency/requirement between the
    // job and the inventory item. Assert no edge of ANY predicate connects
    // job:j1 and item:filament-pla in either direction.
    let bridge_edges: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| {
            (e.source.0 == "job:j1" && e.target.0 == "item:filament-pla")
                || (e.source.0 == "item:filament-pla" && e.target.0 == "job:j1")
        })
        .collect();
    assert!(
        bridge_edges.is_empty(),
        "no requirement/dependency edge may be inferred from co-existence; found: {:?}",
        bridge_edges
            .iter()
            .map(|e| (
                &e.source.0,
                e.predicate.as_str(),
                &e.target.0,
                &e.provenance
            ))
            .collect::<Vec<_>>()
    );

    // Abstention visible in a public query surface: biography of job:j1 records
    // only observed facts (RUNS relation evidence) and does not name the item or
    // any requirement dependency. The absence is explicit in the evidence trace.
    let bio = biography::biography(&snap, "job:j1", 100);
    assert_eq!(bio.id, "job:j1");
    assert!(
        !bio.entries.is_empty(),
        "job biography must include observed RUNS evidence"
    );
    for entry in &bio.entries {
        assert!(
            !entry.summary.contains("filament-pla") && !entry.summary.contains("item:filament-pla"),
            "job biography must not mention uninferred inventory dependency: {entry:?}"
        );
        assert!(
            !entry.summary.contains("REQUIRES")
                && !entry.summary.contains("CONSUMES")
                && !entry.summary.contains("USES"),
            "job biography must not fabricate a requirement relation: {entry:?}"
        );
    }
    assert!(
        bio.entries
            .iter()
            .any(|e| e.summary.contains("printer:voron") && e.summary.contains("RUNS")),
        "job biography must retain evidence-backed RUNS relation: {:?}",
        bio.entries
    );

    // Item location is answerable from evidence (independent of missing bridge).
    let item_bio = biography::biography(&snap, "item:filament-pla", 100);
    assert!(
        item_bio
            .entries
            .iter()
            .any(|e| e.summary.contains("MOVED_TO") && e.summary.contains("location:shelf-a")),
        "item biography must show evidence-backed location: {:?}",
        item_bio.entries
    );
}

#[test]
fn contradiction_case_conflicting_locations_recorded_without_silent_pick() {
    // Two observations assert different locations for the same item. Operator
    // verdict (2026-11-16): dual-location is a CONTRADICTION. The world still
    // records it honestly: both evidence-backed claims remain present (distinct
    // triples/provenance), no edge is dropped, and no CONTRADICTS edge is
    // fabricated to "resolve" it — but the disagreement itself is named as a
    // diagnostic citing both claims, so it is impossible to read the world as
    // if the item had one agreed location.
    let snap = build_snapshot(
        &[
            obs(
                "logistics",
                "rel|MOVED_TO|item:filament-pla|location:shelf-a",
                1,
            ),
            obs(
                "logistics",
                "rel|MOVED_TO|item:filament-pla|location:shelf-b",
                2,
            ),
        ],
        None,
        None,
    );

    let a = edge_of(
        &snap,
        "item:filament-pla",
        RelationType::MovedTo,
        "location:shelf-a",
    );
    let b = edge_of(
        &snap,
        "item:filament-pla",
        RelationType::MovedTo,
        "location:shelf-b",
    );
    assert_eq!(a.provenance, vec![1], "first claim must cite seq 1");
    assert_eq!(b.provenance, vec![2], "second claim must cite seq 2");
    assert_eq!(a.derivation, None);
    assert_eq!(b.derivation, None);

    let moved_edges: Vec<_> = snap
        .edges
        .iter()
        .filter(|e| e.source.0 == "item:filament-pla" && e.predicate == RelationType::MovedTo)
        .collect();
    assert_eq!(
        moved_edges.len(),
        2,
        "both conflicting location claims must remain; no silent pick: {:?}",
        moved_edges
            .iter()
            .map(|e| (&e.target.0, &e.provenance))
            .collect::<Vec<_>>()
    );

    assert!(
        !snap
            .edges
            .iter()
            .any(|e| e.predicate == RelationType::Contradicts),
        "engine does not fabricate CONTRADICTS for competing MOVED_TO claims; found: {:?}",
        snap.edges
            .iter()
            .filter(|e| e.predicate == RelationType::Contradicts)
            .map(|e| (&e.source.0, e.predicate.as_str(), &e.target.0))
            .collect::<Vec<_>>()
    );
    // The verdict: exactly one dual-location diagnostic, naming both claims
    // with their seqs. Both edges above still stand.
    assert_eq!(
        snap.contradictions.len(),
        1,
        "dual-location is a contradiction (operator decision 2026-11-16); found: {:?}",
        snap.contradictions
    );
    let v = &snap.contradictions[0];
    assert_eq!(v.predicate, "moved-to");
    assert_eq!(v.source, "item:filament-pla");
    assert_eq!(
        v.target, "location:shelf-b",
        "the later claim is the named target"
    );
    assert_eq!(v.seq, 2);
    assert!(
        v.reason.contains("location:shelf-a")
            && v.reason.contains("location:shelf-b")
            && v.reason.contains("seq 1")
            && v.reason.contains("seq 2")
            && v.reason.contains("no pick"),
        "the diagnostic must cite both claims and refuse to pick: {:?}",
        v.reason
    );
}

#[test]
fn connected_case_job_requires_item_makes_the_bridge_expressible() {
    // Operator decision 2026-11-16: REQUIRES (job -> item) is declared
    // vocabulary, so the cross-domain requirement bridge the packet 6
    // receipt found inexpressible is now expressible: an observation that
    // asserts the requirement produces a real edge, and the join
    // job -> item -> location becomes answerable from the graph.
    let snap = build_snapshot(
        &[
            obs("moonraker", "rel|REQUIRES|job:print:1|item:filament-pla", 1),
            obs(
                "logistics",
                "rel|MOVED_TO|item:filament-pla|location:shelf-a",
                2,
            ),
        ],
        None,
        None,
    );

    let requires = edge_of(
        &snap,
        "job:print:1",
        RelationType::Requires,
        "item:filament-pla",
    );
    assert_eq!(
        requires.provenance,
        vec![1],
        "REQUIRES cites its observation"
    );
    assert_eq!(
        requires.derivation, None,
        "observation-backed, not inferred"
    );

    // The bridge is now a two-hop query over real edges, not an invention:
    assert!(snap
        .edges
        .iter()
        .any(|e| { e.source.0 == "item:filament-pla" && e.predicate == RelationType::MovedTo }));
    assert!(
        snap.contradictions
            .iter()
            .all(|v| v.predicate != "requires"),
        "a lane-valid, ontology-declared REQUIRES edge is not a violation"
    );
}

#[test]
fn before_after_diff_names_exact_added_location_edge() {
    // Scenario 4 (packet intent): diff around adding the missing cross-domain
    // requirement observation. The requirement verb now exists (operator
    // decision 2026-11-16, see
    // connected_case_job_requires_item_makes_the_bridge_expressible); this
    // test exercises the same diff surface on an
    // expressible cross-domain world transition: before = printer runs job only;
    // after = same world plus the item's evidence-backed recorded location.
    let before = build_snapshot(
        &[obs("moonraker", "rel|RUNS|printer:voron|job:j1", 1)],
        None,
        None,
    );
    let after = build_snapshot(
        &[
            obs("moonraker", "rel|RUNS|printer:voron|job:j1", 1),
            obs(
                "logistics",
                "rel|MOVED_TO|item:filament-pla|location:shelf-a",
                2,
            ),
        ],
        None,
        None,
    );

    let report = diff::changed_between(&before, &after);

    assert_eq!(
        report.edges_added,
        vec![diff::EdgeKey {
            source: "item:filament-pla".into(),
            predicate: "MOVED_TO".into(),
            target: "location:shelf-a".into(),
        }],
        "diff must name exactly the added evidence-backed edge"
    );
    assert!(
        report.edges_removed.is_empty(),
        "no edges removed: {:?}",
        report.edges_removed
    );
    assert_eq!(
        report.entities_added,
        vec![
            "item:filament-pla".to_string(),
            "location:shelf-a".to_string()
        ],
        "only the newly evidenced entities appear"
    );
    assert!(
        report.entities_removed.is_empty(),
        "no entities removed: {:?}",
        report.entities_removed
    );
    assert!(
        report.entities_changed.is_empty(),
        "no entities changed: {:?}",
        report.entities_changed
    );
    assert_eq!(report.observations_new_from, Some(2));
    assert_eq!(report.observations_new_count, 1);
    assert!(!report.is_empty());
}
