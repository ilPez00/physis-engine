//! `physis declare` — the canonical surface for operator-declared relations.
//!
//! Card: docs/plans/2026-11-19-m1-relate-demo-substance.md (S1). Closes
//! finding 2 of the cross-domain causal receipt: declared `rel|` rows had no
//! operator surface, so demos hand-appended the store's serde shape outside
//! the lock/seq path. This verb appends through `physis_store::append_observation`
//! (the same lock/seq/redact path as every other writer) and lets the fold's
//! existing admission boundary (`try_admit_edge`) judge — no new admission
//! logic. A lane-refused declaration stays in the log as a named
//! contradiction: a refusal is a record, not a deletion.
//!
//! Exit codes: 0 admitted (or already declared), 1 lane/ontology refusal,
//! 2 invalid input (nothing written), 3 recorded but the fold shows neither
//! an edge nor a named refusal (UNVERIFIABLE — never reported as success).

use physis_kernel::{Observation, RelationType};
use physis_query::engine::Snapshot;

/// One validated declaration. The predicate is the canonical measured verb;
/// ids and timestamps are preserved exactly as given (the fold re-parses the
/// timestamps under the declared-temporality contract).
/// Declaration kinds (taxonomy slice,
/// docs/plans/2026-12-07-declaration-taxonomy.md): interpretation
/// modes orthogonal to predicate and admission. `correlation` rows
/// are hypothesis objects (`status=untested`) until a measured row
/// attaches evidence — declared is never measured.
pub const DECL_KINDS: [&str; 8] = [
    "definition",
    "prior",
    "bias",
    "attention",
    "correlation",
    "preference",
    "rule",
    "challenge",
];

#[derive(Debug)]
pub struct Declaration {
    pub source: String,
    pub predicate: RelationType,
    pub target: String,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub actor: Option<String>,
    pub kind: Option<String>,
    pub scope: Option<String>,
}

/// Validate before anything is written. An unknown verb, an id the `rel|`
/// grammar cannot carry, or a non-RFC3339 timestamp is a typed refusal with
/// nothing appended — the log never records a declaration we cannot name.
pub fn validate(
    source: &str,
    predicate: &str,
    target: &str,
    valid_from: Option<&str>,
    valid_until: Option<&str>,
    actor: Option<&str>,
    kind: Option<&str>,
    scope: Option<&str>,
) -> Result<Declaration, String> {
    let predicate = RelationType::parse(predicate).ok_or_else(|| {
        format!("unknown predicate: {predicate} (not in the measured vocabulary)")
    })?;
    for (role, id) in [("source", source), ("target", target)] {
        if id.is_empty() {
            return Err(format!("{role} id is empty"));
        }
        if id.contains('|') {
            return Err(format!(
                "{role} id contains '|', which the rel| grammar cannot carry: {id}"
            ));
        }
    }
    for (flag, raw) in [("--valid-from", valid_from), ("--valid-until", valid_until)] {
        if let Some(raw) = raw {
            chrono::DateTime::parse_from_rfc3339(raw)
                .map_err(|_| format!("{flag} is not an RFC 3339 timestamp: {raw}"))?;
        }
    }
    let kind = match kind {
        None => None,
        Some(raw) => {
            let k = raw.trim().to_ascii_lowercase();
            if k.is_empty() || !DECL_KINDS.contains(&k.as_str()) {
                return Err(format!(
                    "unknown declaration kind: {raw} (expected one of {})",
                    DECL_KINDS.join(", ")
                ));
            }
            Some(k)
        }
    };
    let scope = match scope {
        None => None,
        Some(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                return Err("--scope must not be empty".to_string());
            }
            Some(s.to_string())
        }
    };
    Ok(Declaration {
        source: source.to_string(),
        predicate,
        target: target.to_string(),
        valid_from: valid_from.map(str::to_string),
        valid_until: valid_until.map(str::to_string),
        actor: actor.map(str::to_string),
        kind,
        scope,
    })
}

/// The canonical observation: source `host`, subject `rel|PRED|source|target`,
/// temporal keys in the structured body the declared-temporality contract
/// reads, `produced_by: physis declare`, actor as a typed prop when given.
pub fn observation(d: &Declaration) -> Observation {
    let mut body = serde_json::Map::new();
    if let Some(v) = &d.valid_from {
        body.insert("valid_from".into(), serde_json::Value::String(v.clone()));
    }
    if let Some(v) = &d.valid_until {
        body.insert("valid_until".into(), serde_json::Value::String(v.clone()));
    }
    let body = if body.is_empty() {
        String::new()
    } else {
        serde_json::Value::Object(body).to_string()
    };
    let mut obs = Observation::new(
        "host",
        format!("rel|{}|{}|{}", d.predicate.as_str(), d.source, d.target),
    )
    .with_body(body)
    .by("physis declare");
    if let Some(actor) = &d.actor {
        obs = obs.prop("actor", actor.clone());
    }
    if let Some(kind) = &d.kind {
        obs = obs.prop("decl-kind", kind.clone());
        if kind == "correlation" {
            // Declared ≠ measured: a correlation declaration is a
            // hypothesis object until a measured row attaches evidence.
            obs = obs.prop("status", "untested");
        }
    }
    if let Some(scope) = &d.scope {
        obs = obs.prop("scope", scope.clone());
    }
    obs
}

/// Terms a named lens contributes to retrieval: source/target tokens
/// of `attention`/`preference` declarations carrying
/// `scope == lens`, in seq order, de-duplicated, capped. These are
/// retrieval priorities (the query is augmented), never evidence —
/// the receipt names them so a reader can see exactly what the lens
/// steered. Unknown/other-scope declarations contribute nothing.
pub fn lens_terms(snap: &Snapshot, lens: &str) -> (Vec<String>, usize) {
    let mut rows: Vec<&Observation> = snap
        .observations
        .iter()
        .filter(|o| {
            o.get("scope") == Some(lens)
                && matches!(o.get("decl-kind"), Some("attention") | Some("preference"))
        })
        .collect();
    rows.sort_by_key(|o| o.seq);
    let declarations = rows.len();
    let mut terms: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |t: &str| {
        let t = t.trim().to_string();
        if t.len() >= 3 && seen.insert(t.clone()) && terms.len() < 32 {
            terms.push(t);
        }
    };
    for row in rows {
        let parts: Vec<&str> = row.subject.split('|').collect();
        if parts.len() < 4 {
            continue;
        }
        let target = parts[3..].join("|");
        for id in [parts[2], target.as_str()] {
            push(id);
            for tok in id.split(|c: char| !c.is_alphanumeric()) {
                push(tok);
            }
        }
    }
    (terms, declarations)
}

/// What the re-folded world says about the declaration. Judged from the
/// snapshot, never from the append's success.
#[derive(Debug)]
pub enum Verdict {
    /// The edge exists and cites this declaration's seq.
    Admitted { provenance: Vec<u64> },
    /// The same triple was declared before; the first declaration owns the
    /// edge (the host arm dedupes). This row is still recorded.
    AlreadyDeclared { first_seqs: Vec<u64> },
    /// The admission boundary refused, with named reasons citing this seq.
    Refused { reasons: Vec<String> },
    /// Neither an edge nor a refusal cites this seq. Defensive abstention:
    /// the append succeeded but the fold's verdict cannot be read — never
    /// reported as success.
    Unverifiable,
}

pub fn judge(snap: &Snapshot, d: &Declaration, seq: u64) -> Verdict {
    let edge = snap
        .edges
        .iter()
        .find(|e| e.source.0 == d.source && e.predicate == d.predicate && e.target.0 == d.target);
    if let Some(e) = edge {
        if e.provenance.contains(&seq) {
            return Verdict::Admitted {
                provenance: e.provenance.clone(),
            };
        }
        return Verdict::AlreadyDeclared {
            first_seqs: e.provenance.clone(),
        };
    }
    let reasons: Vec<String> = snap
        .contradictions
        .iter()
        .filter(|c| c.seq == seq && c.source == d.source && c.target == d.target)
        .map(|c| c.reason.clone())
        .collect();
    if !reasons.is_empty() {
        return Verdict::Refused { reasons };
    }
    Verdict::Unverifiable
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl(pred: &str) -> Declaration {
        validate("job:j1", pred, "item:crate-1", None, None, None, None, None).unwrap()
    }

    #[test]
    fn unknown_verb_is_refused_before_any_write() {
        let err =
            validate("job:j1", "FOOBAR", "item:c1", None, None, None, None, None).unwrap_err();
        assert!(err.contains("unknown predicate"), "{err}");
    }

    #[test]
    fn pipe_in_an_id_is_refused() {
        for bad in ["a|b", ""] {
            assert!(validate(bad, "REQUIRES", "item:c1", None, None, None, None, None).is_err());
            assert!(validate("job:j1", "REQUIRES", bad, None, None, None, None, None).is_err());
        }
    }

    #[test]
    fn malformed_timestamps_are_refused_before_any_write() {
        for bad in ["yesterday", "2026-11-01", ""] {
            let err = validate(
                "job:j1",
                "REQUIRES",
                "item:c1",
                Some(bad),
                None,
                None,
                None,
                None,
            )
            .unwrap_err();
            assert!(err.contains("--valid-from"), "{err}");
        }
        assert!(validate(
            "job:j1",
            "REQUIRES",
            "item:c1",
            None,
            Some("not-a-date"),
            None,
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn observation_carries_the_canonical_grammar_and_attribution() {
        let d = validate(
            "job:j1",
            "requires",
            "item:crate-1",
            Some("2026-11-01T00:00:00Z"),
            None,
            Some("gio"),
            None,
            None,
        )
        .unwrap();
        let obs = observation(&d);
        assert_eq!(obs.source.0, "host");
        assert_eq!(obs.subject, "rel|REQUIRES|job:j1|item:crate-1");
        assert_eq!(obs.produced_by.as_deref(), Some("physis declare"));
        assert_eq!(obs.props.get("actor").map(String::as_str), Some("gio"));
        let body: serde_json::Value = serde_json::from_str(&obs.body).unwrap();
        assert_eq!(body["valid_from"], "2026-11-01T00:00:00Z");
        assert!(body.get("valid_until").is_none());
    }

    #[test]
    fn no_temporal_keys_means_an_empty_body_not_an_empty_object() {
        let obs = observation(&decl("REQUIRES"));
        assert_eq!(obs.body, "");
    }

    #[test]
    fn kind_and_scope_ride_as_props() {
        let d = validate(
            "job:j1",
            "REQUIRES",
            "item:c1",
            None,
            None,
            None,
            Some("Bias"),
            Some("demo"),
        )
        .unwrap();
        assert_eq!(d.kind.as_deref(), Some("bias"));
        let obs = observation(&d);
        assert_eq!(obs.props.get("decl-kind").map(String::as_str), Some("bias"));
        assert_eq!(obs.props.get("scope").map(String::as_str), Some("demo"));
        assert!(obs.props.get("status").is_none());
    }

    #[test]
    fn unknown_kind_is_refused_before_any_write() {
        let err = validate(
            "job:j1",
            "REQUIRES",
            "item:c1",
            None,
            None,
            None,
            Some("vibes"),
            None,
        )
        .unwrap_err();
        assert!(err.contains("unknown declaration kind"), "{err}");
    }

    #[test]
    fn correlation_declaration_is_an_untested_hypothesis() {
        let d = validate(
            "concept:a",
            "REQUIRES",
            "concept:b",
            None,
            None,
            None,
            Some("correlation"),
            None,
        )
        .unwrap();
        let obs = observation(&d);
        assert_eq!(
            obs.props.get("decl-kind").map(String::as_str),
            Some("correlation")
        );
        assert_eq!(
            obs.props.get("status").map(String::as_str),
            Some("untested")
        );
    }

    #[test]
    fn legacy_declaration_without_kind_writes_no_kind_props() {
        let obs = observation(&decl("REQUIRES"));
        assert!(obs.props.get("decl-kind").is_none());
        assert!(obs.props.get("scope").is_none());
        assert!(obs.props.get("status").is_none());
    }

    fn declared_row(seq: u64, subject: &str, kind: &str, scope: &str) -> Observation {
        let mut o = Observation::new("host", subject);
        o.seq = seq;
        o = o.prop("decl-kind", kind).prop("scope", scope);
        o
    }

    #[test]
    fn lens_terms_collect_scoped_attention_and_preference_only() {
        let snap = snap_with_multi(vec![
            declared_row(
                1,
                "rel|RUNS|job:invoice-run|item:monthly",
                "attention",
                "demo",
            ),
            declared_row(
                2,
                "rel|REQUIRES|job:budget|item:speed",
                "preference",
                "demo",
            ),
            declared_row(3, "rel|RUNS|job:other|item:x", "bias", "demo"),
            declared_row(4, "rel|RUNS|job:elsewhere|item:y", "attention", "other"),
        ]);
        let (terms, declarations) = lens_terms(&snap, "demo");
        assert_eq!(declarations, 2);
        assert!(terms.contains(&"job:invoice-run".to_string()), "{terms:?}");
        assert!(terms.contains(&"invoice".to_string()), "{terms:?}");
        assert!(terms.contains(&"budget".to_string()), "{terms:?}");
        assert!(!terms.iter().any(|t| t.contains("elsewhere")), "{terms:?}");
        let (none_terms, none_count) = lens_terms(&snap, "missing");
        assert!(none_terms.is_empty() && none_count == 0);
    }

    fn snap_with_multi(rows: Vec<Observation>) -> Snapshot {
        physis_query::build_snapshot(&rows, None, None)
    }

    fn snap_with(obs: Observation) -> Snapshot {
        physis_query::build_snapshot(&[obs], None, None)
    }

    #[test]
    fn admitted_edge_citing_the_seq_is_admitted() {
        let mut obs = Observation::new("host", "rel|REQUIRES|job:j1|item:crate-1");
        obs.seq = 3;
        let snap = snap_with(obs);
        let v = judge(&snap, &decl("REQUIRES"), 3);
        assert!(matches!(v, Verdict::Admitted { provenance } if provenance == vec![3]));
    }

    #[test]
    fn lane_refusal_is_named_and_cites_the_seq() {
        // CONTAINS place->asset has no measured lane (the crossdomain finding).
        let mut obs = Observation::new("host", "rel|CONTAINS|place:milazzo|asset:depot");
        obs.seq = 4;
        let snap = snap_with(obs);
        let d = validate(
            "place:milazzo",
            "CONTAINS",
            "asset:depot",
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        match judge(&snap, &d, 4) {
            Verdict::Refused { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("lane refusal")),
                    "{reasons:?}"
                );
            }
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    #[test]
    fn causes_is_structurally_refused() {
        let mut obs = Observation::new("host", "rel|CAUSES|geo:q1|job:j1");
        obs.seq = 0;
        let snap = snap_with(obs);
        let d = validate("geo:q1", "CAUSES", "job:j1", None, None, None, None, None).unwrap();
        assert!(matches!(judge(&snap, &d, 0), Verdict::Refused { .. }));
        assert!(!snap
            .edges
            .iter()
            .any(|e| e.predicate == RelationType::Causes));
    }

    #[test]
    fn a_second_declaration_of_the_same_triple_is_already_declared() {
        let mut first = Observation::new("host", "rel|REQUIRES|job:j1|item:crate-1");
        first.seq = 0;
        let mut second = Observation::new("host", "rel|REQUIRES|job:j1|item:crate-1");
        second.seq = 1;
        let snap = physis_query::build_snapshot(&[first, second], None, None);
        match judge(&snap, &decl("REQUIRES"), 1) {
            Verdict::AlreadyDeclared { first_seqs } => assert_eq!(first_seqs, vec![0]),
            other => panic!("expected already-declared, got {other:?}"),
        }
    }

    #[test]
    fn redeclaration_after_a_host_tombstone_reports_the_first_declaration() {
        // Measured fold semantics (2026-11-19): the dead_relations pre-pass
        // filters code-source observations only, and the host arm has no
        // tombstone check — a `removed:rel|` row with source `host` does not
        // kill the earlier edge. The honest verdict is therefore
        // AlreadyDeclared (the edge still cites seq 0), never a fabricated
        // admission of the new row. Host-relation retraction is a recorded
        // fold gap, not something this verb papers over.
        let mut declared = Observation::new("host", "rel|REQUIRES|job:j1|item:crate-1");
        declared.seq = 0;
        let mut removed = Observation::new("host", "removed:rel|REQUIRES|job:j1|item:crate-1");
        removed.seq = 1;
        let mut again = Observation::new("host", "rel|REQUIRES|job:j1|item:crate-1");
        again.seq = 2;
        let snap = physis_query::build_snapshot(&[declared, removed, again], None, None);
        match judge(&snap, &decl("REQUIRES"), 2) {
            Verdict::AlreadyDeclared { first_seqs } => assert_eq!(first_seqs, vec![0]),
            other => panic!("expected already-declared, got {other:?}"),
        }
    }
}
