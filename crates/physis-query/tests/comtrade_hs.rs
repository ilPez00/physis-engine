use physis_kernel::Observation;
use physis_query::build_snapshot_with_ontology;

fn observation(source: &str, subject: &str, seq: u64, parent: Option<&str>) -> Observation {
    let mut row = Observation::new(source, subject);
    row.seq = seq;
    if let Some(parent) = parent {
        row.props.insert("parent".into(), parent.into());
    }
    row
}

const SOURCE: &str = "connector:comtrade";
const PARENT: &str = "ext:comtrade:hs:8422";
const OTHER: &str = "ext:comtrade:hs:842";
const CHILD: &str = "ext:comtrade:hs:842240";

fn edges(rows: &[Observation]) -> Vec<(String, String, Vec<u64>)> {
    let ontology = physis_ontology::Ontology::canonical();
    let snapshot = build_snapshot_with_ontology(rows, None, None, Some(&ontology));
    assert!(
        snapshot.contradictions.is_empty(),
        "{:?}",
        snapshot.contradictions
    );
    snapshot
        .edges
        .into_iter()
        .filter(|edge| edge.predicate.as_str() == "HS_PARENT_OF")
        .map(|edge| (edge.source.0, edge.target.0, edge.provenance))
        .collect()
}

#[test]
fn comtrade_hs_latest_parent_is_order_independent_and_cited() {
    let rows = [
        observation(SOURCE, CHILD, 8, Some("8422")),
        observation(SOURCE, CHILD, 3, Some("842")),
        observation(SOURCE, PARENT, 9, None),
        observation(SOURCE, OTHER, 1, None),
    ];
    let expected = vec![(PARENT.into(), CHILD.into(), vec![8])];
    assert_eq!(edges(&rows), expected);
    let mut reversed = rows.to_vec();
    reversed.reverse();
    assert_eq!(edges(&reversed), expected);
    reversed.push(observation(SOURCE, CHILD, 10, None));
    assert!(
        edges(&reversed).is_empty(),
        "removed parent must not survive"
    );
}

#[test]
fn comtrade_hs_gone_parent_retires_edge_until_reobserved() {
    let mut rows = vec![
        observation(SOURCE, PARENT, 1, None),
        observation(SOURCE, CHILD, 2, Some("8422")),
        observation(SOURCE, &format!("gone:{PARENT}"), 3, None),
    ];
    assert!(edges(&rows).is_empty());
    rows.push(observation(SOURCE, PARENT, 4, None));
    assert_eq!(edges(&rows), vec![(PARENT.into(), CHILD.into(), vec![2])]);
}

#[test]
fn comtrade_hs_refuses_undeclared_endpoints_and_raw_relations() {
    for (source, subject, parent) in [
        (SOURCE, CHILD, "ext:elsewhere:hs:8422"),
        (SOURCE, CHILD, "9999"),
        (SOURCE, CHILD, "842240"),
        (SOURCE, CHILD, "#"),
        ("connector:erp", CHILD, "8422"),
        (SOURCE, "ext:comtrade:trade:842240", "8422"),
    ] {
        let rows = [
            observation(SOURCE, PARENT, 1, None),
            observation(source, subject, 2, Some(parent)),
        ];
        assert!(edges(&rows).is_empty(), "{source}: {subject} / {parent}");
    }
    assert!(edges(&[
        observation("host", PARENT, 1, None),
        observation(SOURCE, CHILD, 2, Some("8422")),
    ])
    .is_empty());
    for source in ["host", SOURCE] {
        assert!(edges(&[
            observation(SOURCE, PARENT, 1, None),
            observation(SOURCE, CHILD, 2, None),
            observation(
                source,
                &format!("rel|HS_PARENT_OF|{PARENT}|{CHILD}"),
                3,
                None,
            ),
        ])
        .is_empty());
    }
}
