//! Vertical slice: one concept evolving across passages of a document.
//!
//! The fixture is the shape of a real requirement doc: the term is defined,
//! then narrowed, then forbidden. Each consecutive pair must produce a delta
//! that names both observations, and the reversal must surface as a polarity
//! change rather than as silence.

use physis_delta::concept_history;
use physis_kernel::Observation;
use physis_query::{Entity, Snapshot};

fn document(snap: &mut Snapshot, rel: &str, passages: &[(u64, &str)]) {
    for (seq, body) in passages {
        snap.entities.insert(
            format!("document:{rel}::{seq}"),
            Entity {
                id: physis_kernel::EntityId(format!("document:{rel}::{seq}")),
                kind: "document".into(),
                label: body.split_whitespace().collect::<Vec<_>>().join(" "),
                evidence: vec![*seq],
            },
        );
        let mut obs = Observation::new("doc", format!("doc:{rel}::{seq}")).with_body(*body);
        obs.seq = *seq;
        snap.observations.push(obs);
    }
}

fn corpus() -> Snapshot {
    let mut snap = Snapshot::default();
    document(
        &mut snap,
        "requirements.md",
        &[
            (3, "The retention window is every archived record."),
            (
                7,
                "The retention window is only archived records for 30 days.",
            ),
            (
                11,
                "The retention window must not include archived records.",
            ),
        ],
    );
    document(
        &mut snap,
        "unrelated.md",
        &[(
            5,
            "Printers are configured through the local network daemon.",
        )],
    );
    snap
}

#[test]
fn a_term_is_read_where_it_is_used_and_nowhere_else() {
    let history = concept_history(&corpus(), "retention");
    assert_eq!(
        history.steps.len(),
        3,
        "only the three passages that use the term: {:?}",
        history.steps.iter().map(|s| s.seq).collect::<Vec<_>>()
    );
    assert_eq!(
        history.documents_scanned, 4,
        "every document is counted, mentioned or not"
    );
    assert_eq!(
        history.steps.iter().map(|s| s.seq).collect::<Vec<_>>(),
        vec![3, 7, 11],
        "observation order, not path order"
    );
    assert!(
        history.steps[0].delta.is_none(),
        "the first use has nothing to have changed from"
    );
    assert!(history.changed());
}

#[test]
fn each_delta_names_both_observations_and_the_change_it_found() {
    let history = concept_history(&corpus(), "retention");
    let second = history.steps[1].delta.as_ref().expect("second delta");
    assert_eq!(second.source_node, "document:requirements.md::7");
    assert_eq!(history.steps[1].seq, 7);
    // "every ... " -> "only ... for 30 days": scope narrowed and a quantity
    // appeared.
    assert!(second.scope_change.is_some(), "{second:?}");
    assert!(second.quantity_change.is_some(), "{second:?}");
    assert!(second.semantic_distance > 0.0);
}

#[test]
fn a_reversal_is_reported_as_a_contradiction_not_as_silence() {
    let history = concept_history(&corpus(), "retention");
    assert_eq!(
        history.contradictions, 1,
        "the third passage forbids what the first two required"
    );
    let third = history.steps[2].delta.as_ref().expect("third delta");
    assert!(
        third.polarity_change.is_some(),
        "a negated claim is a polarity change: {third:?}"
    );
}

#[test]
fn a_term_nobody_uses_is_an_empty_history() {
    let history = concept_history(&corpus(), "quantum");
    assert!(history.steps.is_empty());
    assert!(!history.changed());
    assert_eq!(history.contradictions, 0);
}
