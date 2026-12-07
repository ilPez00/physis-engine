//! Reproducible single-source semantic baseline. Run with
//! `cargo run -p physis-runtime --example semantic_baseline`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use physis_kernel::{EntityId, Relation, RelationType, TemporalValidity};
use physis_query::{Entity, Snapshot};
use physis_runtime::semantic;

fn main() {
    for (nodes, width) in [(64, 2), (128, 4), (240, 4), (1025, 4)] {
        let mut snap = Snapshot::default();
        for n in 0..nodes {
            let id = format!("symbol:{n:04}");
            snap.entities.insert(
                id.clone(),
                Entity {
                    id: EntityId(id),
                    kind: "symbol".into(),
                    label: n.to_string(),
                    evidence: vec![n as u64 + 1],
                },
            );
            for step in 1..=width {
                if n + step < nodes {
                    snap.edges.push(Relation {
                        source: EntityId(format!("symbol:{n:04}")),
                        target: EntityId(format!("symbol:{:04}", n + step)),
                        predicate: RelationType::Calls,
                        confidence: 1.0,
                        provenance: vec![n as u64 + 1],
                        derivation: None,
                        temporal: TemporalValidity::permanent(),
                    });
                }
            }
        }
        let source = "symbol:0000";
        let mut reachable = BTreeMap::from([(source.to_string(), 0usize)]);
        let mut queue = VecDeque::from([source.to_string()]);
        while let Some(current) = queue.pop_front() {
            let depth = reachable[&current];
            if depth == semantic::MAX_DEPTH {
                continue;
            }
            for edge in snap.edges.iter().filter(|e| e.source.0 == current) {
                if !reachable.contains_key(&edge.target.0) {
                    reachable.insert(edge.target.0.clone(), depth + 1);
                    queue.push_back(edge.target.0.clone());
                }
            }
        }
        let expected = reachable
            .keys()
            .filter(|s| s.as_str() != source)
            .cloned()
            .collect::<BTreeSet<_>>();
        let mut times = Vec::new();
        let mut output_bytes = 0;
        for _ in 0..11 {
            let start = Instant::now();
            let report = semantic::inspect(&snap, source, RelationType::Calls).unwrap();
            times.push(start.elapsed().as_micros());
            let actual = report
                .derived
                .iter()
                .map(|d| d.assertion.object.clone())
                .collect::<BTreeSet<_>>();
            assert_eq!(actual, expected, "reachability must match independent BFS");
            assert!(report.projection.verify_reversibility());
            assert!(report.projection.verify_edge_precision());
            output_bytes = serde_json::to_vec(&report.projection).unwrap().len();
        }
        times.sort_unstable();
        let rss = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmHWM:"))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "VmHWM: unavailable".into());
        println!("nodes={nodes} edges={} reachable={} expected={} median_us={} min_us={} max_us={} projection_json_bytes={} {}", snap.edges.len(), expected.len(), expected.len(), times[5], times[0], times[10], output_bytes, rss);
    }
}
