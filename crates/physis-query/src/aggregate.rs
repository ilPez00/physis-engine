//! Aggregate view over several context packets (Multi-View Workbench, W2/W3).
//!
//! One implementation, shared by the GUI dock and the `physis.context.set` MCP
//! tool, so two surfaces cannot describe one selection differently. Everything
//! here is derived from the packets and the snapshot: a section no packet
//! carries stays unnamed (absence everywhere is unknown, not a fact), and a
//! constant carried by every packet is not reported as a finding.

use std::collections::{BTreeMap, BTreeSet};

use crate::{ContextPacket, Snapshot};

/// The smallest budget a packet can compile at. A set that cannot give every
/// object this much is refused, not compiled over the caller's budget.
pub const PACKET_FLOOR: usize = 16;

/// The per-object budget a set compile divides the user's budget into. Callers
/// check [`max_objects`] first, so an accepted set never needs the floor here;
/// the floor stays for defensive callers and for `objects = 0`.
pub fn per_object_budget(budget: usize, objects: usize) -> usize {
    (budget / objects.max(1)).max(PACKET_FLOOR)
}

/// The largest set a hard budget can cover at [`PACKET_FLOOR`]. A caller that
/// accepts more would either exceed the stated budget or compile empty packets;
/// refusing names both numbers instead.
pub fn max_objects(budget: usize) -> usize {
    (budget / PACKET_FLOOR).max(1)
}

/// The packet rows one aggregate section reads.
type SectionRows = fn(&ContextPacket) -> &Vec<String>;

/// Which end of a formatted relation row names the neighbour the aggregate
/// compares. Packet rows are `"{source} --{PRED}--> {target}"`, but the two
/// relation sections point opposite ways: a `depends_on` row's neighbour is
/// its target (the source is the packet's own object), while a `used_by`
/// row's neighbour is its source (the caller; the target is the packet's
/// own object). Comparing targets for both made `common used_by` compare
/// each object to itself — unreachable — and `differs used_by` report each
/// object's own id as its extra row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Neighbour {
    Target,
    Source,
    WholeRow,
}

/// One section, and which end of its rows names the neighbour.
type Section = (&'static str, SectionRows, Neighbour);

/// The sections the aggregate compares. `invariants` is deliberately absent:
/// every packet carries the same two constants, so "common invariants" would be
/// a tautology presented as a finding about these objects.
const SECTIONS: [Section; 5] = [
    ("depends_on", |p| &p.depends_on, Neighbour::Target),
    ("used_by", |p| &p.used_by, Neighbour::Source),
    ("related_tests", |p| &p.related_tests, Neighbour::WholeRow),
    ("recent_changes", |p| &p.recent_changes, Neighbour::WholeRow),
    ("changed_in", |p| &p.changed_in, Neighbour::WholeRow),
];

/// The neighbour a relation row names on its target side: the text after the
/// last arrow. The packet-row grammar lives here, once, so the aggregate and
/// the clearance filter in `physis-mcp` read the same rows the same way.
pub fn row_target(row: &str) -> &str {
    row.rsplit_once("--> ")
        .map(|(_, target)| target)
        .unwrap_or(row)
}

/// The neighbour a relation row names on its source side: the text before
/// the first predicate marker, without the `[via package …]` lift annotation
/// (a lift label is provenance about the row, not part of the caller's id).
pub fn row_source(row: &str) -> &str {
    let head = row.split_once(" --").map(|(head, _)| head).unwrap_or(row);
    head.split_once(" [via package ")
        .map(|(head, _)| head)
        .unwrap_or(head)
}

fn neighbour_value(row: &str, side: Neighbour) -> &str {
    match side {
        Neighbour::Target => row_target(row),
        Neighbour::Source => row_source(row),
        Neighbour::WholeRow => row,
    }
}

/// The aggregate view over a set of packets: values carried by every packet,
/// who carries rows the others do not (or none at all), neighbours shared by
/// some but not all, and evidence coverage from the snapshot.
pub fn aggregate_lines(packets: &[ContextPacket], snap: Option<&Snapshot>) -> Vec<String> {
    if packets.len() < 2 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (name, get, side) in SECTIONS {
        let per: Vec<BTreeSet<String>> = packets
            .iter()
            .map(|p| {
                get(p)
                    .iter()
                    .map(|row| neighbour_value(row, side).to_string())
                    .collect()
            })
            .collect();
        // A section empty in every packet stays unnamed: absence everywhere is
        // unknown, not a fact.
        if per.iter().all(|values| values.is_empty()) {
            continue;
        }
        let mut common = per[0].clone();
        for values in &per[1..] {
            common.retain(|value| values.contains(value));
        }
        if !common.is_empty() {
            let values: Vec<&str> = common.iter().map(String::as_str).collect();
            lines.push(format!("common {name}: {}", values.join(", ")));
        }
        let present: Vec<&str> = packets
            .iter()
            .zip(&per)
            .filter(|(_, values)| !values.is_empty())
            .map(|(p, _)| p.object.as_str())
            .collect();
        let absent: Vec<&str> = packets
            .iter()
            .zip(&per)
            .filter(|(_, values)| values.is_empty())
            .map(|(p, _)| p.object.as_str())
            .collect();
        if !absent.is_empty() {
            lines.push(format!(
                "differs {name}: {} carry rows, {} carry none (or they were omitted)",
                present.join(", "),
                absent.join(", ")
            ));
        } else {
            // Every object has the section. Name who carries rows outside the
            // common part, so "differs" is about content, not just presence.
            let extras: Vec<String> = packets
                .iter()
                .zip(&per)
                .filter(|(_, values)| values.difference(&common).next().is_some())
                .map(|(p, values)| format!("{} +{}", p.object, values.difference(&common).count()))
                .collect();
            if !extras.is_empty() {
                lines.push(format!("differs {name}: {}", extras.join(", ")));
            }
        }
    }
    // Neighbours shared by more than one packet but not by all: the overlap is
    // the aggregate's own finding, and the unanimous ones are already `common`.
    let mut owners: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for p in packets {
        for row in &p.depends_on {
            owners
                .entry(row_target(row).to_string())
                .or_default()
                .insert(p.object.as_str());
        }
        for row in &p.used_by {
            owners
                .entry(row_source(row).to_string())
                .or_default()
                .insert(p.object.as_str());
        }
    }
    let shared: Vec<String> = owners
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1 && owners.len() < packets.len())
        .map(|(n, owners)| format!("{n} ({} objects)", owners.len()))
        .collect();
    if !shared.is_empty() {
        lines.push(format!("shared neighbours: {}", shared.join(", ")));
    }
    // Evidence coverage from the snapshot: objects with evidence vs without.
    // An object absent from the snapshot is unknown, not evidence-free: it
    // leaves the denominator and is named separately, never folded into
    // either side (the packet may carry a resolved spelling the snapshot
    // keys differently, or the object may not be in this world at all).
    if let Some(snap) = snap {
        let mut with = 0usize;
        let mut without = Vec::new();
        let mut absent = Vec::new();
        for p in packets {
            match snap.entities.get(&p.object) {
                Some(e) if !e.evidence.is_empty() => with += 1,
                Some(_) => without.push(p.object.as_str()),
                None => absent.push(p.object.as_str()),
            }
        }
        let present = packets.len() - absent.len();
        if present == 0 {
            lines.push(format!(
                "evidence: no selected object is in the snapshot (unknown); not in snapshot: {}",
                absent.join(", ")
            ));
        } else {
            let mut line = if !without.is_empty() {
                format!(
                    "evidence: {with} of {present} carry observations; no recorded observations: {}",
                    without.join(", ")
                )
            } else if absent.is_empty() {
                format!("evidence: all {} carry observations", packets.len())
            } else {
                format!("evidence: {with} of {present} carry observations")
            };
            if !absent.is_empty() {
                line.push_str(&format!(
                    "; {} not in snapshot (unknown): {}",
                    absent.len(),
                    absent.join(", ")
                ));
            }
            lines.push(line);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entity, Snapshot};
    use physis_kernel::EntityId;

    fn packet(object: &str, depends_on: &[&str]) -> ContextPacket {
        ContextPacket {
            object: object.into(),
            purpose: "test".into(),
            defined_in: vec![],
            depends_on: depends_on
                .iter()
                .map(|t| format!("{object} --DEPENDS_ON--> {t}"))
                .collect(),
            used_by: vec![],
            related_tests: vec![],
            recent_changes: vec![],
            changed_in: vec![],
            invariants: vec!["append-only-history".into(), "context-is-bounded".into()],
            relevant_files: vec![],
            omitted: vec![],
            document: vec![],
            document_truncated: false,
            governing_docs: vec![],
            import_walk: vec![],
            resolved_from: None,
            not_in_world: None,
            budget: 160,
            tokens: 40,
            truncated: false,
        }
    }

    fn snapshot(objects: &[(&str, bool)]) -> Snapshot {
        let mut snap = Snapshot::default();
        for (id, has_evidence) in objects {
            let (kind, key) = id.split_once(':').unwrap();
            snap.entities.insert(
                (*id).into(),
                Entity {
                    id: EntityId::new(kind, key),
                    kind: kind.into(),
                    label: key.into(),
                    evidence: if *has_evidence { vec![1] } else { vec![] },
                },
            );
        }
        snap
    }

    #[test]
    fn five_mixed_objects_name_common_differs_overlap_and_evidence() {
        let packets = vec![
            packet(
                "file:alpha.rs",
                &["symbol:shared.rs::util", "symbol:extra.rs::bonus"],
            ),
            packet("file:beta.rs", &["symbol:shared.rs::util"]),
            packet("file:delta.rs", &["symbol:shared.rs::util"]),
            packet(
                "file:gamma.rs",
                &["symbol:shared.rs::util", "symbol:extra.rs::bonus"],
            ),
            packet("symbol:omega.rs::run", &["symbol:shared.rs::util"]),
        ];
        let snap = snapshot(&[
            ("file:alpha.rs", true),
            ("file:beta.rs", true),
            ("file:delta.rs", true),
            ("file:gamma.rs", true),
            ("symbol:omega.rs::run", false),
        ]);
        let lines = aggregate_lines(&packets, Some(&snap));
        assert!(
            lines.contains(&"common depends_on: symbol:shared.rs::util".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"differs depends_on: file:alpha.rs +1, file:gamma.rs +1".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"shared neighbours: symbol:extra.rs::bonus (2 objects)".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"evidence: 4 of 5 carry observations; no recorded observations: symbol:omega.rs::run".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn unknown_sections_and_constants_are_not_named() {
        let packets = vec![packet("file:a.rs", &[]), packet("file:b.rs", &[])];
        let lines = aggregate_lines(&packets, None);
        assert!(
            lines.is_empty(),
            "no section carried rows and invariants is a constant: {lines:?}"
        );
    }

    #[test]
    fn a_section_only_some_packets_carry_names_who_has_it() {
        let mut b = packet("file:b.rs", &[]);
        b.related_tests = vec!["test:src/b.rs::one".into()];
        let packets = vec![packet("file:a.rs", &[]), b];
        let lines = aggregate_lines(&packets, None);
        assert!(
            lines.contains(
                &"differs related_tests: file:b.rs carry rows, file:a.rs carry none (or they were omitted)".to_string()
            ),
            "{lines:?}"
        );
    }

    #[test]
    fn per_object_budget_divides_and_keeps_the_floor() {
        assert_eq!(per_object_budget(800, 5), 160);
        assert_eq!(per_object_budget(800, 100), 16);
        assert_eq!(per_object_budget(0, 2), 16);
        assert_eq!(per_object_budget(40, 2), 20);
        assert_eq!(per_object_budget(8, 0), 16);
    }

    #[test]
    fn max_objects_is_the_hard_budget_divided_by_the_floor() {
        assert_eq!(max_objects(800), 50);
        assert_eq!(max_objects(32), 2);
        // A budget below one packet still allows one object: the single form
        // is the caller's, and 16 is the floor a packet needs.
        assert_eq!(max_objects(0), 1);
        assert_eq!(max_objects(5), 1);
        // Accepted sets cannot exceed the budget (floor division, n * per <= b).
        for budget in [16usize, 40, 400, 800, 2400] {
            let n = max_objects(budget);
            assert!(n * per_object_budget(budget, n) <= budget.max(16));
        }
    }

    #[test]
    fn used_by_compares_callers_not_the_packet_itself() {
        // used_by rows are `{caller} --PRED--> {packet object}`: the neighbour
        // is the source. Comparing targets made `common used_by` compare each
        // object to itself (unreachable) and `differs used_by` name each
        // object's own id as its extra row.
        let mut a = packet("file:a.rs", &[]);
        a.used_by = vec![
            "file:caller.rs --CALLS--> file:a.rs".into(),
            "file:only-a.rs --CALLS--> file:a.rs".into(),
        ];
        let mut b = packet("file:b.rs", &[]);
        b.used_by = vec!["file:caller.rs --CALLS--> file:b.rs".into()];
        let lines = aggregate_lines(&[a, b], None);
        assert!(
            lines.contains(&"common used_by: file:caller.rs".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"differs used_by: file:a.rs +1".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn used_by_via_package_lift_matches_the_direct_caller() {
        // A `[via package …]` lift label is not part of the caller's id: the
        // same caller reaching one packet through its package and another
        // directly is one common neighbour, not two.
        let mut a = packet("file:a.rs", &[]);
        a.used_by = vec!["file:caller.rs [via package pkg] --CALLS--> file:a.rs".into()];
        let mut b = packet("file:b.rs", &[]);
        b.used_by = vec!["file:caller.rs --CALLS--> file:b.rs".into()];
        let lines = aggregate_lines(&[a, b], None);
        assert!(
            lines.contains(&"common used_by: file:caller.rs".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn evidence_absent_from_the_snapshot_is_unknown_not_evidence_free() {
        // An object the snapshot does not carry leaves the denominator and is
        // named as unknown; folding it into "of N" silently claimed it had
        // no observations.
        let packets = vec![
            packet("file:a.rs", &[]),
            packet("file:b.rs", &[]),
            packet("file:c.rs", &[]),
        ];
        let snap = snapshot(&[("file:a.rs", true), ("file:b.rs", false)]);
        let lines = aggregate_lines(&packets, Some(&snap));
        assert!(
            lines.contains(
                &"evidence: 1 of 2 carry observations; no recorded observations: file:b.rs; 1 not in snapshot (unknown): file:c.rs"
                    .to_string()
            ),
            "{lines:?}"
        );
    }
}
