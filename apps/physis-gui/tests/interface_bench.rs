//! Bounded-work measurements for the spatial interface.
//!
//! These print timings; they do not fabricate a pass threshold. The assertions
//! are about *bounds* (the visible set is capped and truncation is reported),
//! not wall-clock speed. Run with `--nocapture` to see the numbers recorded in
//! `docs/interface/TEST_RESULTS.md`.

use physis_gui::semantics;
use physis_kernel::{EntityId, Relation, TemporalValidity};
use physis_query::{Entity, Snapshot};

fn ent(kind: &str, key: &str) -> Entity {
    Entity {
        id: EntityId::new(kind, key),
        kind: kind.into(),
        label: key.into(),
        evidence: vec![1],
    }
}

fn rel(source: &EntityId, predicate: physis_kernel::RelationType, target: &EntityId) -> Relation {
    Relation {
        source: source.clone(),
        predicate,
        target: target.clone(),
        confidence: 1.0,
        provenance: vec![1],
        derivation: None,
        temporal: TemporalValidity::permanent(),
    }
}

#[test]
fn ten_thousand_symbols_stay_bounded() {
    const N: usize = 10_000;
    let file = ent("file", "src/lib.rs");
    let mut snap = Snapshot::default();
    snap.entities.insert(file.id.0.clone(), file.clone());
    let mut symbols = Vec::with_capacity(N);
    for i in 0..N {
        let key = format!("src/lib.rs::f{i}");
        let e = ent("symbol", &key);
        snap.entities.insert(e.id.0.clone(), e.clone());
        snap.edges
            .push(rel(&file.id, physis_kernel::RelationType::Defines, &e.id));
        symbols.push(e.id.clone());
    }
    for i in 0..N - 1 {
        snap.edges.push(rel(
            &symbols[i],
            physis_kernel::RelationType::Calls,
            &symbols[i + 1],
        ));
    }

    let t = std::time::Instant::now();
    let children = semantics::children(&snap, &file.id.0);
    let child_ms = t.elapsed();

    let selected = vec![file.id.0.clone()];
    let t = std::time::Instant::now();
    let report = semantics::selection_report(&snap, Some(&file.id.0), &selected);
    let report_ms = t.elapsed();

    let t = std::time::Instant::now();
    let path = semantics::shortest_path(&snap, &symbols[0].0, &symbols[6].0, 8);
    let path_ms = t.elapsed();

    println!(
        "10k symbols: children={child_ms:?} ({} shown, {} truncated) · selection_report={report_ms:?} ({} out, {} in) · shortest_path={path_ms:?} ({} hops)",
        children.children.len(),
        children.truncated,
        report.outgoing.len(),
        report.incoming.len(),
        path.as_ref().map(|p| p.len()).unwrap_or(0)
    );

    assert_eq!(
        children.children.len(),
        semantics::CHILD_CAP,
        "the file's visible children are capped"
    );
    assert_eq!(
        children.truncated,
        N - semantics::CHILD_CAP,
        "the cap is reported, not silent"
    );
    assert!(
        report.outgoing.len() <= semantics::EDGE_ROW_CAP,
        "incident rows are capped"
    );
    assert_eq!(
        path.map(|p| p.len()),
        Some(6),
        "the call chain is a six-hop path"
    );
}
