//! TS/TSX call-edge benchmark: precision, recall, F1 against hand-written
//! labels, with invented edges asserted to be zero.
//!
//! The fixture and the labels are committed and frozen (`research/ts-edges/`).
//! The labels were written from the source, not from this tool's output: a
//! label copied from the predictor would measure nothing. The invariant that
//! matters is the strict one — an edge the labels do not contain is an
//! INVENTED edge, and a wrong CALLS edge is reported to an agent as fact.

use physis_discover::{discover_tree, DiscoverConfig};
use physis_kernel::RelationType;
use physis_query::{build_snapshot, Snapshot};

fn fixture() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../research/ts-edges/fixture")
}

fn labels() -> serde_json::Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../research/ts-edges/labels.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).expect("labels.json parses")
}

fn pairs(value: &serde_json::Value, key: &str) -> Vec<(String, String)> {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("labels.{key} must be an array"))
        .iter()
        .map(|pair| {
            let a = pair[0].as_str().expect("pair source").to_string();
            let b = pair[1].as_str().expect("pair target").to_string();
            (a, b)
        })
        .collect()
}

/// Snapshot of the committed fixture.
fn snapshot() -> Snapshot {
    let root = fixture();
    assert!(root.exists(), "fixture missing at {}", root.display());
    let discovered = discover_tree(&root, &DiscoverConfig::default());
    build_snapshot(&discovered.observations, None, Some(root))
}

fn edge_pairs(snap: &Snapshot, pred: RelationType) -> Vec<(String, String)> {
    snap.edges
        .iter()
        .filter(|e| e.predicate == pred)
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect()
}

/// Precision/recall/F1 for a set of claims, plus the invented list.
struct Score {
    expected: usize,
    predicted: usize,
    correct: usize,
    invented: Vec<(String, String)>,
    missed: Vec<(String, String)>,
}

fn score(expected: &[(String, String)], predicted: &[(String, String)]) -> Score {
    let hit = |p: &(String, String)| expected.contains(p);
    let correct = predicted.iter().filter(|p| hit(p)).count();
    Score {
        expected: expected.len(),
        predicted: predicted.len(),
        correct,
        invented: predicted.iter().filter(|p| !hit(p)).cloned().collect(),
        missed: expected
            .iter()
            .filter(|e| !predicted.contains(e))
            .cloned()
            .collect(),
    }
}

impl Score {
    fn precision(&self) -> f64 {
        if self.predicted == 0 {
            return 1.0;
        }
        self.correct as f64 / self.predicted as f64
    }

    fn recall(&self) -> f64 {
        if self.expected == 0 {
            return 1.0;
        }
        self.correct as f64 / self.expected as f64
    }

    fn f1(&self) -> f64 {
        let (p, r) = (self.precision(), self.recall());
        if p + r == 0.0 {
            return 0.0;
        }
        2.0 * p * r / (p + r)
    }
}

#[test]
fn ts_call_edges_are_labelled_and_never_invented() {
    let snap = snapshot();
    let labels = labels();

    // A CALLS claim and a MAY_CALL claim are the same edge with different
    // strength; the labelled pair set is what an invented edge is measured
    // against.
    let labelled_calls = pairs(&labels, "calls");
    let labelled_may = pairs(&labels, "may_calls");
    let mut labelled_pairs = labelled_calls.clone();
    labelled_pairs.extend(labelled_may.iter().cloned());

    let mut predicted = edge_pairs(&snap, RelationType::Calls);
    predicted.extend(edge_pairs(&snap, RelationType::MayCall));
    // The fixture is small and only TS files make calls; a Rust call edge
    // cannot appear here, and asserting that keeps the benchmark honest.
    assert!(
        predicted.iter().all(|(s, _)| s.starts_with("symbol:")),
        "unexpected non-symbol caller: {predicted:?}"
    );

    let call_score = score(&labelled_pairs, &predicted);
    assert_eq!(
        call_score.invented,
        Vec::<(String, String)>::new(),
        "invented call edges: {:?}",
        call_score.invented
    );
    assert!(
        call_score.missed.is_empty(),
        "labelled call edges not found: {:?}",
        call_score.missed
    );

    // Strength: the barrel hop must be a labelled MAY_CALL, not a certain one.
    let certain = edge_pairs(&snap, RelationType::Calls);
    let may = edge_pairs(&snap, RelationType::MayCall);
    for pair in &labelled_calls {
        assert!(
            certain.contains(pair),
            "expected a certain CALLS edge for {pair:?}; certain={certain:?} may={may:?}"
        );
    }
    for pair in &labelled_may {
        assert!(
            may.contains(pair) && !certain.contains(pair),
            "expected a labelled MAY_CALL, not a certain edge, for {pair:?}"
        );
    }

    // Imports: every predicted file/package import must be labelled, and the
    // labelled ones must be found.
    let file_imports: Vec<(String, String)> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Imports && e.target.0.starts_with("file:"))
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect();
    let pkg_imports: Vec<(String, String)> = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Imports && e.target.0.starts_with("package:"))
        .map(|e| (e.source.0.clone(), e.target.0.clone()))
        .collect();
    let import_score = score(
        &{
            let mut all = pairs(&labels, "imports_files");
            all.extend(pairs(&labels, "imports_packages"));
            all
        },
        &{
            let mut all = file_imports.clone();
            all.extend(pkg_imports.clone());
            all
        },
    );
    assert_eq!(
        import_score.invented,
        Vec::<(String, String)>::new(),
        "invented import edges: {:?}",
        import_score.invented
    );
    assert!(
        import_score.missed.is_empty(),
        "labelled imports not found: {:?}",
        import_score.missed
    );

    // The phantom entities the resolution removed: an unresolved specifier is
    // not an entity, and no `symbol:./…` id may exist.
    let phantom: Vec<&String> = snap
        .entities
        .keys()
        .filter(|id| id.starts_with("symbol:./") || id.starts_with("symbol:../"))
        .collect();
    assert!(phantom.is_empty(), "phantom import entities: {phantom:?}");

    // The negative controls: these files must contribute NO call edge at all.
    // A local receiver and an unresolved import are the two ways a careless
    // resolver manufactures a caller.
    for symbol in [
        "symbol:src/receivers.ts::receiver",
        "symbol:src/missing.ts::callsGhost",
    ] {
        let out: Vec<&(String, String)> = predicted.iter().filter(|(s, _)| s == symbol).collect();
        assert!(
            out.is_empty(),
            "{symbol} must have no call edge (local receiver / unresolved import), got {out:?}"
        );
    }
    // And no entity was invented for the module that does not exist.
    let ghost: Vec<&String> = snap
        .entities
        .keys()
        .filter(|id| id.contains("nowhere") || id.contains("ghost"))
        .collect();
    assert!(
        ghost.is_empty(),
        "phantom entity for an unresolved import: {ghost:?}"
    );

    println!(
        "ts-edges: {} calls+may_calls predicted, {} correct, precision {:.3}, recall {:.3}, F1 {:.3}, invented {}",
        call_score.predicted,
        call_score.correct,
        call_score.precision(),
        call_score.recall(),
        call_score.f1(),
        call_score.invented.len()
    );
    assert!(
        call_score.f1() >= 0.9,
        "F1 must stay at or above the frozen floor: {}",
        call_score.f1()
    );
}
