//! Support propagation fold — V-9 smallest slice (design:
//! `docs/plans/2026-12-06-invalidation-design.md`).
//!
//! Read-side only: given a subject, report its current claim (latest
//! statement on that subject) and, for each premise seq in the claim's
//! `provenance` prop, whether that premise has moved — superseded by a
//! later different-body row on the premise's subject, withdrawn by a
//! retraction range, or transitively invalidated through its own
//! premises. Absence is typed: a premise seq missing from the log makes
//! the claim UNVERIFIABLE, never silently honest. Rows without a
//! `provenance` prop are self-supporting (premise set = own seq), which
//! is how declare rows read today.
//!
//! Assumption sets (V-9b): a row on subject `assumption-set:<name>`
//! with a `members` CSV prop names the premise seqs live under that
//! set. Scoped reports treat a premise outside the set as moved (the
//! reason names the set); an undeclared set name is UNVERIFIABLE,
//! never a silent unscoped pass.

use std::collections::{BTreeMap, HashMap, HashSet};

use physis_kernel::observation::Observation;
use physis_query::Snapshot;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PremiseSight {
    pub seq: u64,
    pub subject: String,
    pub moved: bool,
    /// True when a scoped report found this premise seq outside the
    /// named assumption set (the claim's own seq is exempt).
    pub outside_set: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaimSupport {
    pub seq: u64,
    pub subject: String,
    pub premises: Vec<PremiseSight>,
    pub premises_moved: bool,
    pub unverifiable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SupportVerdict {
    Honest,
    Stale,
    Unverifiable,
}

impl SupportVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Honest => "HONEST",
            Self::Stale => "STALE",
            Self::Unverifiable => "UNVERIFIABLE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupportReport {
    pub subject: String,
    pub current: Option<ClaimSupport>,
    pub verdict: SupportVerdict,
    /// Assumption set the report was scoped to, when one was requested.
    pub assumption_set: Option<String>,
    /// False only when a set was requested but never declared (the
    /// verdict is then UNVERIFIABLE — never a silent unscoped pass).
    pub set_known: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum PremiseState {
    Moved(String),
    Honest,
    Unknown,
}

fn provenance_of(row: &Observation) -> Vec<u64> {
    match row.get("provenance") {
        Some(raw) => {
            let seqs: Vec<u64> = raw
                .split(',')
                .filter_map(|p| p.trim().parse::<u64>().ok())
                .collect();
            if seqs.is_empty() {
                vec![row.seq]
            } else {
                seqs
            }
        }
        None => vec![row.seq],
    }
}

fn latest_on_subject<'a>(snap: &'a Snapshot, subject: &str) -> Option<&'a Observation> {
    snap.observations
        .iter()
        .filter(|o| o.subject == subject)
        .max_by_key(|o| o.seq)
}

#[allow(clippy::too_many_arguments)]
fn premise_state(
    snap: &Snapshot,
    by_seq: &BTreeMap<u64, &Observation>,
    seq: u64,
    members: Option<&HashSet<u64>>,
    set_name: Option<&str>,
    root_seq: u64,
    memo: &mut HashMap<u64, PremiseState>,
    visiting: &mut HashSet<u64>,
) -> PremiseState {
    if let Some(hit) = memo.get(&seq) {
        return hit.clone();
    }
    let Some(row) = by_seq.get(&seq) else {
        return PremiseState::Unknown;
    };
    if visiting.contains(&seq) {
        // A support cycle with no external mover has no moved premise.
        return PremiseState::Honest;
    }
    visiting.insert(seq);
    if let Some(members) = members {
        if seq != root_seq && !members.contains(&seq) {
            let result = PremiseState::Moved(format!(
                "premise seq {seq} outside assumption set '{}'",
                set_name.unwrap_or_default()
            ));
            visiting.remove(&seq);
            memo.insert(seq, result.clone());
            return result;
        }
    }
    let result = if snap.retracted.iter().any(|r| r.contains(seq)) {
        PremiseState::Moved(format!(
            "premise seq {seq} withdrawn by a retraction record"
        ))
    } else if let Some(latest) = latest_on_subject(snap, &row.subject) {
        if latest.seq != seq && latest.body != row.body {
            PremiseState::Moved(format!(
                "premise superseded at seq {} on subject {}",
                latest.seq, row.subject
            ))
        } else {
            let mut moved = None;
            for p in provenance_of(row) {
                if p == seq {
                    continue;
                }
                if let PremiseState::Moved(why) = premise_state(snap, by_seq, p, members, set_name, root_seq, memo, visiting) {
                    moved = Some(format!("transitive via premise seq {p}: {why}"));
                    break;
                }
            }
            match moved {
                Some(why) => PremiseState::Moved(why),
                None => PremiseState::Honest,
            }
        }
    } else {
        PremiseState::Honest
    };
    visiting.remove(&seq);
    memo.insert(seq, result.clone());
    result
}

/// Member premise seqs of a declared assumption set: the latest row on
/// subject `assumption-set:<name>`, `members` prop as CSV. `None` when
/// no such row exists; a declared-but-empty set is `Some(empty)`.
pub fn assumption_set_members(snap: &Snapshot, name: &str) -> Option<HashSet<u64>> {
    let row = latest_on_subject(snap, &format!("assumption-set:{name}"))?;
    let members = row
        .get("members")
        .map(|raw| {
            raw.split(',')
                .filter_map(|p| p.trim().parse::<u64>().ok())
                .collect::<HashSet<u64>>()
        })
        .unwrap_or_default();
    Some(members)
}

/// Support report for one subject: the current claim (latest statement on
/// the subject) with per-premise sights, folded transitively.
pub fn support_report(snap: &Snapshot, subject: &str) -> SupportReport {
    support_report_scoped(snap, subject, None)
}

/// Support report scoped to a named assumption set: a premise is live
/// only when its seq is a member (the claim's own seq is exempt —
/// self-support is not membership). An undeclared set name reports
/// UNVERIFIABLE with `set_known = false`, never a silent unscoped pass.
pub fn support_report_scoped(
    snap: &Snapshot,
    subject: &str,
    set: Option<&str>,
) -> SupportReport {
    let (members, set_known) = match set {
        None => (None, true),
        Some(name) => match assumption_set_members(snap, name) {
            Some(m) => (Some(m), true),
            None => (None, false),
        },
    };
    let set_name = set;
    let Some(row) = latest_on_subject(snap, subject) else {
        return SupportReport {
            subject: subject.to_string(),
            current: None,
            verdict: SupportVerdict::Unverifiable,
            assumption_set: set.map(str::to_string),
            set_known,
        };
    };
    let by_seq: BTreeMap<u64, &Observation> =
        snap.observations.iter().map(|o| (o.seq, o)).collect();
    let mut memo: HashMap<u64, PremiseState> = HashMap::new();
    let mut visiting: HashSet<u64> = HashSet::new();
    let root_seq = row.seq;
    let premises: Vec<PremiseSight> = provenance_of(row)
        .iter()
        .map(|&p| {
            let (moved, reason) = match premise_state(
                snap,
                &by_seq,
                p,
                members.as_ref(),
                set_name,
                root_seq,
                &mut memo,
                &mut visiting,
            ) {
                PremiseState::Moved(why) => (true, why),
                PremiseState::Honest => (
                    false,
                    "still the latest statement on its subject".to_string(),
                ),
                PremiseState::Unknown => (false, "premise seq not in log".to_string()),
            };
            PremiseSight {
                seq: p,
                subject: by_seq
                    .get(&p)
                    .map(|o| o.subject.clone())
                    .unwrap_or_default(),
                moved,
                outside_set: members
                    .as_ref()
                    .is_some_and(|m| p != root_seq && !m.contains(&p)),
                reason,
            }
        })
        .collect();
    let premises_moved = premises.iter().any(|p| p.moved);
    // A premise sight is unverifiable when its state is Unknown; recover
    // that from the memo rather than re-deriving.
    let unverifiable = premises.iter().any(|p| {
        matches!(memo.get(&p.seq), Some(PremiseState::Unknown))
            || (p.subject.is_empty() && !p.moved)
    });
    let verdict = if !set_known {
        SupportVerdict::Unverifiable
    } else if premises_moved {
        SupportVerdict::Stale
    } else if unverifiable {
        SupportVerdict::Unverifiable
    } else {
        SupportVerdict::Honest
    };
    SupportReport {
        subject: subject.to_string(),
        current: Some(ClaimSupport {
            seq: row.seq,
            subject: row.subject.clone(),
            premises,
            premises_moved,
            unverifiable,
        }),
        verdict,
        assumption_set: set.map(str::to_string),
        set_known,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_query::engine::RetractionRange;

    fn row(seq: u64, subject: &str, body: &str, provenance: Option<&str>) -> Observation {
        let mut o = Observation::new("test", subject).with_body(body.to_string());
        if let Some(p) = provenance {
            o = o.prop("provenance", p.to_string());
        }
        o.seq = seq;
        o
    }

    fn snap(rows: Vec<Observation>, retracted: Vec<RetractionRange>) -> Snapshot {
        let mut s = Snapshot::default();
        s.observations = rows;
        s.retracted = retracted;
        s
    }

    #[test]
    fn support_three_hop_middle_superseded_third_stale() {
        let snap = snap(
            vec![
                row(1, "rel:chain:1", "printer RUNS job", None),
                row(2, "rel:chain:2", "job REQUIRES crate", Some("1")),
                row(3, "rel:chain:3", "crate STOCKED_AT depot", Some("2")),
                row(4, "rel:chain:2", "job REQUIRES other-crate", Some("1")),
            ],
            vec![],
        );
        let third = support_report(&snap, "rel:chain:3");
        assert_eq!(third.verdict, SupportVerdict::Stale);
        let current = third.current.expect("current claim");
        assert_eq!(current.seq, 3);
        assert!(current.premises_moved);
        assert!(current.premises[0].moved, "{:?}", current.premises);

        let second = support_report(&snap, "rel:chain:2");
        assert_eq!(second.current.expect("current").seq, 4);
        assert_eq!(second.verdict, SupportVerdict::Honest);

        let first = support_report(&snap, "rel:chain:1");
        assert_eq!(first.verdict, SupportVerdict::Honest);
    }

    #[test]
    fn support_transitive_through_derived_premise() {
        let snap = snap(
            vec![
                row(1, "rel:chain:1", "printer RUNS job", None),
                row(2, "rel:chain:2", "job REQUIRES crate", Some("1")),
                row(3, "rel:chain:3", "crate STOCKED_AT depot", Some("2")),
                row(4, "rel:chain:1", "printer RUNS other-job", None),
            ],
            vec![],
        );
        assert_eq!(
            support_report(&snap, "rel:chain:3").verdict,
            SupportVerdict::Stale
        );
        assert_eq!(
            support_report(&snap, "rel:chain:2").verdict,
            SupportVerdict::Stale
        );
        assert_eq!(
            support_report(&snap, "rel:chain:1").verdict,
            SupportVerdict::Honest
        );
    }

    #[test]
    fn support_retracted_premise_counts_as_moved() {
        let snap = snap(
            vec![
                row(1, "rel:chain:1", "printer RUNS job", None),
                row(2, "rel:chain:2", "job REQUIRES crate", Some("1")),
                row(3, "rel:chain:3", "crate STOCKED_AT depot", Some("2")),
            ],
            vec![RetractionRange {
                record: 99,
                from: 2,
                to: 2,
            }],
        );
        let report = support_report(&snap, "rel:chain:3");
        assert_eq!(report.verdict, SupportVerdict::Stale);
        let reason = &report.current.expect("current").premises[0].reason;
        assert!(reason.contains("retract"), "{reason}");
    }

    #[test]
    fn support_unknown_subject_and_missing_premise_are_unverifiable() {
        let snap = snap(vec![row(1, "rel:chain:1", "A", Some("42"))], vec![]);
        let missing = support_report(&snap, "rel:chain:1");
        assert_eq!(missing.verdict, SupportVerdict::Unverifiable);
        assert!(missing.current.expect("current").unverifiable);

        let unknown = support_report(&snap, "rel:nope");
        assert_eq!(unknown.verdict, SupportVerdict::Unverifiable);
        assert!(unknown.current.is_none());
    }

    #[test]
    fn support_cycle_without_mover_is_honest() {
        let snap = snap(
            vec![
                row(1, "rel:c:1", "A", Some("2")),
                row(2, "rel:c:2", "B", Some("1")),
            ],
            vec![],
        );
        assert_eq!(
            support_report(&snap, "rel:c:1").verdict,
            SupportVerdict::Honest
        );
        assert_eq!(
            support_report(&snap, "rel:c:2").verdict,
            SupportVerdict::Honest
        );
    }

    fn set_row(seq: u64, name: &str, members: &str) -> Observation {
        row(seq, &format!("assumption-set:{name}"), "assumption set", None)
            .prop("members", members.to_string())
    }

    fn chain_snap() -> Snapshot {
        snap(
            vec![
                row(1, "rel:chain:1", "printer RUNS job", None),
                row(2, "rel:chain:2", "job REQUIRES crate", Some("1")),
                row(3, "rel:chain:3", "crate STOCKED_AT depot", Some("2")),
            ],
            vec![],
        )
    }

    #[test]
    fn scoped_honest_when_premises_in_set() {
        let mut s = chain_snap();
        s.observations.push(set_row(9, "demo", "1,2"));
        let report = support_report_scoped(&s, "rel:chain:3", Some("demo"));
        assert_eq!(report.verdict, SupportVerdict::Honest);
        assert!(report.set_known);
        assert_eq!(report.assumption_set.as_deref(), Some("demo"));
        assert!(
            report
                .current
                .expect("current")
                .premises
                .iter()
                .all(|p| !p.outside_set)
        );
    }

    #[test]
    fn scoped_stale_when_middle_premise_outside_set() {
        let mut s = chain_snap();
        s.observations.push(set_row(9, "demo", "1"));
        let third = support_report_scoped(&s, "rel:chain:3", Some("demo"));
        assert_eq!(third.verdict, SupportVerdict::Stale);
        let sight = &third.current.expect("current").premises[0];
        assert!(sight.moved && sight.outside_set, "{sight:?}");
        assert!(
            sight.reason.contains("assumption set"),
            "{}",
            sight.reason
        );
        let second = support_report_scoped(&s, "rel:chain:2", Some("demo"));
        assert_eq!(second.verdict, SupportVerdict::Honest);
    }

    #[test]
    fn scoped_transitive_through_outside_premise() {
        let mut s = chain_snap();
        s.observations.push(set_row(9, "demo", "2"));
        let second = support_report_scoped(&s, "rel:chain:2", Some("demo"));
        assert_eq!(second.verdict, SupportVerdict::Stale);
        let third = support_report_scoped(&s, "rel:chain:3", Some("demo"));
        assert_eq!(third.verdict, SupportVerdict::Stale);
        let sight = &third.current.expect("current").premises[0];
        assert!(sight.moved && !sight.outside_set, "{sight:?}");
        assert!(sight.reason.contains("transitive"), "{}", sight.reason);
    }

    #[test]
    fn scoped_unknown_set_is_unverifiable_but_names_claim() {
        let s = chain_snap();
        let report = support_report_scoped(&s, "rel:chain:3", Some("nope"));
        assert_eq!(report.verdict, SupportVerdict::Unverifiable);
        assert!(!report.set_known);
        assert!(report.current.is_some());
    }

    #[test]
    fn scoped_empty_declared_set_distinguishes_from_unknown() {
        let mut s = chain_snap();
        s.observations.push(set_row(9, "empty", ""));
        let report = support_report_scoped(&s, "rel:chain:3", Some("empty"));
        assert!(report.set_known);
        assert_eq!(report.verdict, SupportVerdict::Stale);
        // Unscoped behaviour unchanged.
        assert_eq!(
            support_report(&s, "rel:chain:3").verdict,
            SupportVerdict::Honest
        );
    }
}
