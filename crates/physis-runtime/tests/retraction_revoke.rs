//! V1b S3 gate: revoke is append-only.
//!
//! A retraction says a log window is not evidence. Undo is a second record,
//! `retraction-revoke`, naming the retraction record to withdraw — never a
//! rewrite, never a delete. The live set is `records - revoked`, so a revoked
//! retraction's rows return to the fold on the next load while the log keeps
//! the decision and its withdrawal. Re-retracting after a revoke appends a new
//! record; revoking an unknown, non-retraction or already-revoked seq is
//! refused with a reason, and appends nothing.
//!
//! Spec: `docs/plans/2026-11-19-retraction-write-v1b.md` §Undo and the refusal
//! table. Sibling gates: the S1/S2 unit tests in `src/retraction.rs`.

use physis_kernel::Observation;
use physis_runtime::retraction::{RetractionRequest, RevokeRequest};
use physis_runtime::Runtime;

/// A world with one known epistemic claim whose derived entity is `claim:{seq}`.
/// The claim derives an entity and two edges, so withdrawing its row changes the
/// world in a way the test can see — not a count, a missing node.
fn probe_world() -> (tempfile::TempDir, Runtime, u64) {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
    let (rt, _) = Runtime::observe(dir.path(), &Default::default()).unwrap();
    let saved = physis_store::append_observation(
        &rt.paths,
        Observation::new("epistemic", "claim:revoke-probe")
            .with_body(
                r#"{"subject":"alpha","object":"alpha","predicate":"IS_CALLED","at":"2026-11-19T00:00:00Z"}"#,
            )
            .by("test"),
    )
    .expect("claim appended");
    let rt = Runtime::load(dir.path()).unwrap();
    let claim_id = format!("claim:{}", saved.seq);
    assert!(
        rt.snap.entities.contains_key(&claim_id),
        "the probe claim {claim_id} must be a world entity before the retraction"
    );
    (dir, rt, saved.seq)
}

fn request(seq: u64) -> RetractionRequest {
    RetractionRequest {
        from: seq,
        to: seq,
        digest: "0".repeat(64),
        claims: vec![format!("claim:{seq}")],
        reason: "probe row refuted by the test".into(),
        walk: None,
        casefile: None,
        authorized_by: "actor:test".into(),
    }
}

/// Retract `seq` on `rt`, computing the digest the world currently authorizes.
fn retract(rt: &Runtime, seq: u64) -> physis_runtime::retraction::RetractionRecord {
    let mut req = request(seq);
    req.digest = rt.retraction_digest(&req).expect("preview");
    rt.retract(&req).expect("authorized retraction")
}

fn revoke_request(record: u64) -> RevokeRequest {
    RevokeRequest {
        revoke: record,
        reason: "the refutation was itself wrong".into(),
        authorized_by: "actor:test".into(),
    }
}

fn log_len(rt: &Runtime) -> usize {
    physis_store::load_observations(&rt.paths.observations())
        .0
        .len()
}

/// The core of S3: revoking restores the fold, and both records stay in the log.
#[test]
fn revoke_restores_the_rows_and_keeps_both_records() {
    let (dir, rt, seq) = probe_world();
    let claim_id = format!("claim:{seq}");
    let record = retract(&rt, seq);

    let withdrawn = Runtime::load(dir.path()).unwrap();
    assert!(
        !withdrawn.snap.entities.contains_key(&claim_id),
        "precondition: the retracted row derives nothing"
    );
    assert_eq!(withdrawn.snap.retracted.len(), 1);

    let revoke = withdrawn
        .revoke(&revoke_request(record.seq))
        .expect("revoking a live retraction appends");
    assert!(revoke.seq > record.seq, "the revoke is a later record");

    let restored = Runtime::load(dir.path()).unwrap();
    assert!(
        restored.snap.entities.contains_key(&claim_id),
        "a revoked retraction's rows return to the fold on the next load"
    );
    assert!(
        restored.snap.retracted.is_empty(),
        "the live set is records minus revoked"
    );
    assert_eq!(
        restored.retractions().unwrap().len(),
        1,
        "the decision stays in the log"
    );
    assert_eq!(
        restored.revocations().unwrap().len(),
        1,
        "the withdrawal stays in the log"
    );
    assert_eq!(
        restored.snap.observations.len(),
        log_len(&restored),
        "the snapshot keeps the whole log, including both records"
    );
}

/// Re-retracting after a revoke is legal: a new record, not the old one revived.
#[test]
fn re_retraction_after_a_revoke_appends_a_new_record() {
    let (dir, rt, seq) = probe_world();
    let claim_id = format!("claim:{seq}");
    let first = retract(&rt, seq);

    let after_retraction = Runtime::load(dir.path()).unwrap();
    let revoke = after_retraction
        .revoke(&revoke_request(first.seq))
        .expect("revoke");

    // The world is restored, so the digest is computed on the restored world —
    // the same digest the first retraction authorized, since the row set is the
    // same. The write that used to be "already retracted" must now be allowed.
    let restored = Runtime::load(dir.path()).unwrap();
    let second = retract(&restored, seq);
    assert!(
        second.seq > revoke.seq,
        "re-retraction is a new record after the revoke"
    );
    assert_ne!(
        second.seq, first.seq,
        "history keeps both retractions, not a revived one"
    );

    let withdrawn_again = Runtime::load(dir.path()).unwrap();
    assert!(
        !withdrawn_again.snap.entities.contains_key(&claim_id),
        "the new retraction withdraws the row again"
    );
    assert_eq!(
        withdrawn_again.snap.retracted.len(),
        1,
        "exactly one live retraction: the new one"
    );
    assert_eq!(
        withdrawn_again.snap.retracted[0].record, second.seq,
        "the live record is the new one, not the revoked one"
    );
    assert_eq!(
        withdrawn_again.retractions().unwrap().len(),
        2,
        "both retraction records are history"
    );
    assert_eq!(withdrawn_again.revocations().unwrap().len(), 1);
}

/// Every refusal in the S3 row of the plan's table, and nothing appended.
#[test]
fn revoke_of_an_unknown_or_ineligible_record_is_refused() {
    let (_dir, rt, seq) = probe_world();
    let before = log_len(&rt);

    let unknown = rt
        .revoke(&revoke_request(9_999_999))
        .expect_err("a seq that is not in the log is refused");
    let text = format!("{unknown:#}");
    assert!(
        text.contains("not in the log"),
        "the refusal must say the seq is unknown, got: {text}"
    );
    assert_eq!(log_len(&rt), before, "nothing may be appended on a refusal");

    // A plain observation is evidence, not a retraction record.
    let not_a_record = rt
        .revoke(&revoke_request(seq))
        .expect_err("an evidence row is not revocable");
    let text = format!("{not_a_record:#}");
    assert!(
        text.contains("only a retraction record is revocable"),
        "the refusal must say what is revocable, got: {text}"
    );
    assert_eq!(log_len(&rt), before);

    let record = retract(&rt, seq);
    let after_retraction = Runtime::load(rt.tree.as_path()).unwrap();
    let revoke = after_retraction
        .revoke(&revoke_request(record.seq))
        .unwrap();
    let revoked_once = Runtime::load(rt.tree.as_path()).unwrap();

    // Already revoked: answered, not appended twice.
    let twice = revoked_once
        .revoke(&revoke_request(record.seq))
        .expect_err("a second revoke of the same record is refused");
    let text = format!("{twice:#}");
    assert!(
        text.contains("already revoked") && text.contains(&format!("record seq {}", revoke.seq)),
        "the refusal must name the revoke that already withdrew it, got: {text}"
    );
    assert_eq!(
        revoked_once.revocations().unwrap().len(),
        1,
        "a refused revoke appends nothing"
    );

    // A revoke record is history, not evidence, and is not revocable itself.
    let revoke_of_revoke = revoked_once
        .revoke(&revoke_request(revoke.seq))
        .expect_err("a revoke record is not revocable");
    assert!(
        format!("{revoke_of_revoke:#}").contains("only a retraction record is revocable"),
        "got: {revoke_of_revoke:#}"
    );
}

/// A range may not span a revoke record: the record is not evidence, so
/// counting it would make the range lie about what it withdraws.
#[test]
fn a_range_spanning_a_revoke_record_is_refused() {
    let (dir, rt, seq) = probe_world();
    let record = retract(&rt, seq);
    let after_retraction = Runtime::load(dir.path()).unwrap();
    let revoke = after_retraction
        .revoke(&revoke_request(record.seq))
        .unwrap();

    // Exactly the revoke record: refused by source, and the refusal says why.
    let mut on_revoke = request(revoke.seq);
    on_revoke.from = revoke.seq;
    on_revoke.to = revoke.seq;
    on_revoke.digest = after_retraction.retraction_digest(&on_revoke).unwrap();
    let why = after_retraction
        .retract(&on_revoke)
        .expect_err("a revoke record is not retractable");
    let text = format!("{why:#}");
    assert!(
        text.contains("retraction-revoke")
            && text.contains(&format!("seq {}", revoke.seq))
            && text.contains("history, not evidence"),
        "the refusal must name the revoke record and say what it is, got: {text}"
    );

    // Spanning both: the first record in the range is the one named, and the
    // message points at a revoke rather than a second retraction.
    let mut spanning = request(seq);
    spanning.from = record.seq;
    spanning.to = revoke.seq;
    spanning.digest = after_retraction.retraction_digest(&spanning).unwrap();
    let why = after_retraction
        .retract(&spanning)
        .expect_err("a range spanning a record is refused");
    let text = format!("{why:#}");
    assert!(
        text.contains(&format!("retraction record seq {}", record.seq))
            && text.contains("revoke it instead"),
        "the refusal must name the first record it spans, got: {text}"
    );
}

/// Bitemporal: the revoke's own seq is the anchor. A cut before it still sees
/// the retraction live; a cut at or after it sees the rows restored.
#[test]
fn as_of_sees_the_retraction_live_before_the_revoke_and_restored_at_it() {
    let (dir, rt, seq) = probe_world();
    let claim_id = format!("claim:{seq}");
    let record = retract(&rt, seq);
    let after_retraction = Runtime::load(dir.path()).unwrap();
    let revoke = after_retraction
        .revoke(&revoke_request(record.seq))
        .unwrap();

    let now = Runtime::load(dir.path()).unwrap();

    let before_revoke = now.snapshot_as_of(record.seq);
    assert!(
        !before_revoke.entities.contains_key(&claim_id),
        "between the retraction and the revoke the row was withdrawn"
    );
    assert_eq!(before_revoke.retracted.len(), 1);

    let at_revoke = now.snapshot_as_of(revoke.seq);
    assert!(
        at_revoke.entities.contains_key(&claim_id),
        "at the revoke's seq the rows are back"
    );
    assert!(
        at_revoke.retracted.is_empty(),
        "the revoke applies from its own seq, not before it"
    );
}
