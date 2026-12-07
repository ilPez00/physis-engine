//! Retractions, written: an append-only record that stops the fold counting
//! observations, without rewriting the log (V1b S1,
//! `docs/plans/2026-11-19-retraction-write-v1b.md`).
//!
//! `physis.tms` answers "if seq 47 were false, what would lose support?" and
//! writes nothing — by design. Acting on that answer needs a durable record of
//! the decision, and the world is a pure fold of the observation log, so the
//! record is an observation: source `retraction`, body the typed JSON below.
//! The loader reads these rows before the fold and withholds the seqs they name;
//! the fold itself has no arm for the source, so the record derives no entity
//! and no edge (pinned by `a_retraction_record_derives_no_entity_and_no_edge`
//! in `physis-query`).
//!
//! A write is refused unless it names the exact counterfactual it authorizes:
//! `digest` is sha256 over the report's affected rows, so the operator cannot
//! authorize one consequence set and get another.
//!
//! Undo is a second record, source `retraction-revoke`, naming the retraction
//! record to withdraw. The live retraction set is `records - revoked`, so a
//! revoked retraction's rows return to the fold on the next load and both rows
//! stay in the log. A retraction record is never retracted or rewritten: the
//! log keeps the decision and its withdrawal.

use std::collections::BTreeSet;

use anyhow::{bail, Context};
use physis_kernel::Observation;
use physis_query::engine::RetractionRange;
use physis_query::tms::RetractionAnalysis;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::Runtime;

/// Source of a retraction record. Read by the loader, ignored by the fold.
pub const SOURCE: &str = "retraction";

/// Source of a revoke record: withdraws a retraction, appends nothing else.
pub const REVOKE_SOURCE: &str = "retraction-revoke";

/// The two sources that are *records about* the log rather than evidence in it.
/// A retraction range may not span either one: a record is withdrawn by a
/// revoke, never by being counted as the evidence it is about.
fn is_record(observation: &Observation) -> bool {
    observation.source.0 == SOURCE || observation.source.0 == REVOKE_SOURCE
}

/// How many claim ids a record may name. A record is a decision, not a report:
/// the digest already binds the row set, so the list is context for a human
/// reading the log.
const MAX_CLAIMS: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetractionRequest {
    pub from: u64,
    pub to: u64,
    /// sha256 over the authorized report rows, as [`report_digest`] computes it.
    /// The caller takes this from a preview; a mismatch is refused and nothing
    /// is appended.
    pub digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk: Option<String>,
    /// Workspace-relative casefile whose claims were linked as counterfactual
    /// premises when the digest was computed. `None` means the digest is over
    /// the world's own derived edges only. Recorded so the verification can be
    /// reproduced: the same casefile and the same range must give the same
    /// rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub casefile: Option<String>,
    pub authorized_by: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RetractionRecord {
    pub seq: u64,
    pub at: chrono::DateTime<chrono::Utc>,
    pub request: RetractionRequest,
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate(request: &RetractionRequest) -> anyhow::Result<()> {
    anyhow::ensure!(
        request.from <= request.to,
        "retraction range is empty: from {} is after to {}",
        request.from,
        request.to
    );
    anyhow::ensure!(
        valid_digest(&request.digest),
        "digest must be 64 lowercase hex characters (sha256 of the authorized rows)"
    );
    anyhow::ensure!(
        valid_text(&request.reason, 2000),
        "reason must be 1..=2000 characters with no control characters"
    );
    anyhow::ensure!(
        request.claims.len() <= MAX_CLAIMS && request.claims.iter().all(|c| valid_text(c, 256)),
        "claims must be at most {MAX_CLAIMS} bounded identifiers"
    );
    for (label, value) in [
        ("walk", request.walk.as_deref()),
        ("casefile", request.casefile.as_deref()),
    ] {
        if let Some(value) = value {
            anyhow::ensure!(valid_text(value, 1024), "invalid {label} path");
        }
    }
    // No actor registry exists to check a name against; the prefix is the claim
    // this record can make, and the log records it as a claim, not as proof.
    anyhow::ensure!(
        (request.authorized_by.starts_with("actor:")
            || request.authorized_by.starts_with("human:"))
            && valid_text(&request.authorized_by, 128),
        "authorized_by must be a bounded actor:… or human:… identifier"
    );
    Ok(())
}

fn subject_for(request: &RetractionRequest) -> String {
    if request.from == request.to {
        format!("seq:{}", request.from)
    } else {
        format!("seq:{}..={}", request.from, request.to)
    }
}

/// A withdrawal of a retraction record (V1b S3). The log keeps both rows:
/// the retraction said the rows were not evidence, the revoke says it now
/// thinks so again, and neither sentence is edited.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevokeRequest {
    /// `seq` of the retraction record to withdraw, not of the evidence it named.
    pub revoke: u64,
    pub reason: String,
    pub authorized_by: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RevokeRecord {
    pub seq: u64,
    pub at: chrono::DateTime<chrono::Utc>,
    pub request: RevokeRequest,
}

fn validate_revoke(request: &RevokeRequest) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_text(&request.reason, 2000),
        "reason must be 1..=2000 characters with no control characters"
    );
    anyhow::ensure!(
        (request.authorized_by.starts_with("actor:")
            || request.authorized_by.starts_with("human:"))
            && valid_text(&request.authorized_by, 128),
        "authorized_by must be a bounded actor:… or human:… identifier"
    );
    Ok(())
}

fn parse_revoke_row(observation: &Observation) -> anyhow::Result<RevokeRecord> {
    let request: RevokeRequest =
        serde_json::from_str(&observation.body).context("invalid revoke record")?;
    Ok(RevokeRecord {
        seq: observation.seq,
        at: observation.at,
        request,
    })
}

fn parse_row(observation: &Observation) -> anyhow::Result<RetractionRecord> {
    let request: RetractionRequest =
        serde_json::from_str(&observation.body).context("invalid retraction record")?;
    anyhow::ensure!(
        request.from <= request.to,
        "retraction record has an empty range"
    );
    Ok(RetractionRecord {
        seq: observation.seq,
        at: observation.at,
        request,
    })
}

/// The log's retraction records, in log order. A malformed record is an error:
/// this is the read path, and a caller asking "what is retracted?" must not be
/// told "nothing" because a row did not parse.
pub fn records(observations: &[Observation]) -> anyhow::Result<Vec<RetractionRecord>> {
    observations
        .iter()
        .filter(|o| o.source.0 == SOURCE)
        .map(parse_row)
        .collect()
}

/// The log's revoke records, in log order. Same contract as [`records`]: a
/// malformed row is an error on the read path, never a silent "nothing was
/// revoked".
pub fn revocations(observations: &[Observation]) -> anyhow::Result<Vec<RevokeRecord>> {
    observations
        .iter()
        .filter(|o| o.source.0 == REVOKE_SOURCE)
        .map(parse_revoke_row)
        .collect()
}

/// The retraction record seqs a revoke withdraws.
///
/// Tolerant like [`ranges`]: a malformed revoke row revokes nothing, because
/// the fold cannot refuse and restoring rows on a parse failure would silently
/// undo a decision. [`revocations`] reports the same row as an error.
fn revoked_records(observations: &[Observation]) -> BTreeSet<u64> {
    observations
        .iter()
        .filter(|o| o.source.0 == REVOKE_SOURCE)
        .filter_map(|o| parse_revoke_row(o).ok())
        .map(|record| record.request.revoke)
        .collect()
}

/// The live retraction set as fold ranges: records minus those revoked.
///
/// A revoked record's rows return to the fold on the next load; the record and
/// its revoke both stay in the log. `as_of` recomputes this over the log prefix
/// it is asked about, so a cut before a revoke still sees the retraction live.
///
/// A malformed record contributes nothing here, because the fold cannot refuse
/// and the conservative direction is to keep counting evidence rather than hide
/// it on a parse failure. [`records`] reports the same row as an error, so the
/// damage is visible instead of silent.
pub fn ranges(observations: &[Observation]) -> Vec<RetractionRange> {
    let revoked = revoked_records(observations);
    observations
        .iter()
        .filter(|o| o.source.0 == SOURCE)
        .filter_map(|o| parse_row(o).ok())
        .filter(|record| !revoked.contains(&record.seq))
        .map(|record| RetractionRange {
            record: record.seq,
            from: record.request.from,
            to: record.request.to,
        })
        .collect()
}

/// The fold's input: `observations` minus every seq a retraction removed.
///
/// Borrowed when nothing is retracted, which is every world today — the clone
/// only happens for a world that actually carries a retraction record.
pub fn fold_input<'a>(
    observations: &'a [Observation],
    ranges: &[RetractionRange],
) -> std::borrow::Cow<'a, [Observation]> {
    if ranges.is_empty() {
        return std::borrow::Cow::Borrowed(observations);
    }
    std::borrow::Cow::Owned(
        observations
            .iter()
            .filter(|o| !ranges.iter().any(|r| r.contains(o.seq)))
            .cloned()
            .collect(),
    )
}

fn join_seqs(seqs: &[u64]) -> String {
    seqs.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// sha256 hex over the report's affected rows: one line per edge,
/// `{class}|{source}|{predicate}|{target}|{justification_before}`, lines sorted,
/// seqs comma-joined in the order the edge cited them.
///
/// A pure function of the report, so the preview a caller authorizes and the
/// report the write re-computes digest identically — across runs and across
/// snapshot-cache states.
pub fn report_digest(report: &RetractionAnalysis) -> String {
    let mut lines: Vec<String> = Vec::new();
    for row in &report.lost {
        lines.push(format!(
            "lost|{}|{}|{}|{}",
            row.source,
            row.predicate,
            row.target,
            join_seqs(&row.justification)
        ));
    }
    for row in &report.weakened {
        lines.push(format!(
            "weakened|{}|{}|{}|{}",
            row.source,
            row.predicate,
            row.target,
            join_seqs(&row.justification_before)
        ));
    }
    for row in &report.survived_as_asserted {
        lines.push(format!(
            "survived_as_asserted|{}|{}|{}|{}",
            row.source,
            row.predicate,
            row.target,
            join_seqs(&row.justification_before)
        ));
    }
    lines.sort();
    let mut hash = Sha256::new();
    hash.update(lines.join("\n").as_bytes());
    format!("{:x}", hash.finalize())
}

/// Pin the actual inputs for read-only truth maintenance, not its answer.
/// No cache write and no claims about what changed after these inputs were read.
pub fn tms_preview_base(
    rt: &Runtime,
    ontology: &physis_ontology::Ontology,
    casefile: Option<(&str, &str)>,
) -> anyhow::Result<String> {
    // shortcut: bound the extra exact read to demo-sized worlds; lift the cap
    // when the store exposes a content-addressed snapshot without a reread.
    const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
    let rows = physis_store::log::load_preview_log::<Observation>(
        &rt.paths.observations(),
        MAX_LOG_BYTES,
        false,
    )?;
    anyhow::ensure!(
        rows == rt.snap.observations,
        "loaded observations changed; reload the world"
    );
    let events = physis_store::log::load_preview_log::<physis_kernel::Event>(
        &rt.paths.events(),
        MAX_LOG_BYTES,
        true,
    )?;
    let revision = (!events.is_empty()).then(|| physis_store::revision_for(&events).id.0);
    anyhow::ensure!(
        revision == rt.snap.revision,
        "loaded event revision changed; reload the world"
    );
    let mut hash = Sha256::new();
    serde_json::to_writer(
        &mut hash,
        &(
            "physis.tms/v1",
            physis_query::REASONING_MODE,
            &rt.snap.observations,
            &rt.snap.retracted,
            &rt.snap.edges,
            revision,
            ontology,
            casefile.map(|(path, doc)| (path, crate::flow::sha256_hex(doc.as_bytes()))),
        ),
    )?;
    Ok(format!("tms-v1:{:x}", hash.finalize()))
}

impl Runtime {
    /// The claims a casefile links to this world's observations, or an empty set
    /// when the request names no casefile. Same resolution rules as
    /// `physis.tms`: workspace-relative, must not escape the root, must parse.
    fn retraction_claims(
        &self,
        request: &RetractionRequest,
    ) -> anyhow::Result<Vec<physis_kernel::Relation>> {
        let Some(arg) = request.casefile.as_deref() else {
            return Ok(Vec::new());
        };
        let root = std::fs::canonicalize(&self.tree).context("workspace root is unreadable")?;
        let abs = std::fs::canonicalize(self.tree.join(arg))
            .with_context(|| format!("cannot resolve casefile {arg}"))?;
        anyhow::ensure!(
            abs.starts_with(&root),
            "casefile {arg} resolves outside the workspace"
        );
        let doc =
            std::fs::read_to_string(&abs).with_context(|| format!("cannot read casefile {arg}"))?;
        let report = physis_query::claims::claims_as_edges(&doc, &self.snap)
            .map_err(|why| anyhow::anyhow!("casefile {arg} cannot be linked: {why}"))?;
        Ok(report.edges)
    }

    /// The counterfactual this runtime would authorize: the report the digest is
    /// computed over. Same ontology and same linked claims as [`Self::retract`],
    /// so a preview cannot drift from the write.
    pub fn retraction_preview(
        &self,
        request: &RetractionRequest,
    ) -> anyhow::Result<RetractionAnalysis> {
        let ontology = self.ontology();
        let linked = self.retraction_claims(request)?;
        Ok(if linked.is_empty() {
            physis_query::tms::retraction_analysis(
                &self.snap,
                request.from,
                request.to,
                Some(&ontology),
            )
        } else {
            physis_query::tms::retraction_analysis_with_claims(
                &self.snap,
                &linked,
                request.from,
                request.to,
                Some(&ontology),
            )
        })
    }

    /// The digest the caller must paste back into [`Self::retract`].
    pub fn retraction_digest(&self, request: &RetractionRequest) -> anyhow::Result<String> {
        Ok(report_digest(&self.retraction_preview(request)?))
    }

    /// Record a retraction. Appends one observation; nothing else changes, and
    /// nothing is appended unless the world currently computes the digest the
    /// caller authorized.
    pub fn retract(&self, request: &RetractionRequest) -> anyhow::Result<RetractionRecord> {
        validate(request)?;
        let preview = self.retraction_preview(request)?;
        // The report names the record that already decided this window; the
        // write is refused here rather than at the digest, so the operator is
        // told "already retracted" instead of "digest mismatch" for a range
        // whose answer is in the log. The append predicate re-checks the same
        // overlap under the store lock — this refusal is the preview's half.
        if let Some(cover) = preview.already_retracted {
            bail!(
                "range {}..={} overlaps retraction record seq {} ({}..={}); already \
                 retracted — revoke that record to restore the rows",
                request.from,
                request.to,
                cover.record,
                cover.from,
                cover.to
            );
        }
        anyhow::ensure!(
            preview.truncated == 0,
            "the report is truncated ({} rows over the {} row cap); a truncated \
             preview cannot be authorized",
            preview.truncated,
            physis_query::tms::MAX_ROWS
        );
        let current = report_digest(&preview);
        anyhow::ensure!(
            current == request.digest,
            "digest mismatch: this world authorizes {current}, not {}; nothing was appended",
            request.digest
        );
        let observation = Observation::new(SOURCE, subject_for(request))
            .with_body(serde_json::to_string(request)?)
            .by(&request.authorized_by);
        let appended = physis_store::append_observation_if(&self.paths, observation, |existing| {
            anyhow::ensure!(
                existing
                    .iter()
                    .any(|o| (request.from..=request.to).contains(&o.seq)),
                "range {}..={} names no observation",
                request.from,
                request.to
            );
            // A retraction record is not itself retractable: revoke it, so the
            // log keeps both the decision and its withdrawal. A revoke record
            // is history too — it names no evidence, so there is nothing to
            // withdraw and counting it would make a range lie about its rows.
            if let Some(hit) = existing
                .iter()
                .find(|o| (request.from..=request.to).contains(&o.seq) && is_record(o))
            {
                let why = if hit.source.0 == SOURCE {
                    "revoke it instead of retracting it"
                } else {
                    "a revoke record is history, not evidence, and is not retractable"
                };
                bail!(
                    "range {}..={} contains {} record seq {}; {}",
                    request.from,
                    request.to,
                    hit.source.0,
                    hit.seq,
                    why
                );
            }
            if let Some(prior) = ranges(existing)
                .into_iter()
                .find(|r| r.from <= request.to && request.from <= r.to)
            {
                bail!(
                    "range {}..={} overlaps retraction record seq {} ({}..={}); \
                     already retracted",
                    request.from,
                    request.to,
                    prior.record,
                    prior.from,
                    prior.to
                );
            }
            Ok(true)
        })
        .context("retraction append rejected")?;
        let saved = appended.context("retraction append was refused")?;
        Ok(RetractionRecord {
            seq: saved.seq,
            at: saved.at,
            request: request.clone(),
        })
    }

    /// Read the log's retraction records. A torn log or a malformed record is an
    /// error rather than a silently empty set.
    ///
    /// This is history: a record a revoke withdrew is still returned, because
    /// the log keeps the decision. The live set is [`Snapshot::retracted`].
    pub fn retractions(&self) -> anyhow::Result<Vec<RetractionRecord>> {
        let (observations, truncated) = physis_store::load_observations(&self.paths.observations());
        anyhow::ensure!(
            !truncated,
            "observation log truncated; retraction history incomplete"
        );
        records(&observations)
    }

    /// Read the log's revoke records, in log order.
    pub fn revocations(&self) -> anyhow::Result<Vec<RevokeRecord>> {
        let (observations, truncated) = physis_store::load_observations(&self.paths.observations());
        anyhow::ensure!(
            !truncated,
            "observation log truncated; revoke history incomplete"
        );
        revocations(&observations)
    }

    /// Withdraw a retraction. Appends one `retraction-revoke` observation; the
    /// revoked record's rows return to the fold on the next load, and both rows
    /// stay in the log.
    ///
    /// A revoke is not itself revocable and does not authorize anything about
    /// the world: it names the record whose decision it withdraws. Repeating a
    /// retraction after a revoke is legal and appends a new record — history
    /// keeps all three.
    pub fn revoke(&self, request: &RevokeRequest) -> anyhow::Result<RevokeRecord> {
        validate_revoke(request)?;
        let observation = Observation::new(REVOKE_SOURCE, format!("revoke:{}", request.revoke))
            .with_body(serde_json::to_string(request)?)
            .by(&request.authorized_by);
        let appended = physis_store::append_observation_if(&self.paths, observation, |existing| {
            let Some(target) = existing.iter().find(|o| o.seq == request.revoke) else {
                bail!(
                    "revoke names seq {}, which is not in the log; nothing was appended",
                    request.revoke
                );
            };
            anyhow::ensure!(
                target.source.0 == SOURCE,
                "revoke names seq {} under source `{}`; only a retraction record is \
                 revocable (a revoke is not)",
                request.revoke,
                target.source.0
            );
            // Tolerant on purpose: `revoked_records` shares `ranges`' contract,
            // so a malformed revoke row cannot wedge the write path. The read
            // path reports it.
            if let Some(prior) = existing
                .iter()
                .filter(|o| o.source.0 == REVOKE_SOURCE)
                .filter_map(|o| parse_revoke_row(o).ok())
                .find(|r| r.request.revoke == request.revoke)
            {
                bail!(
                    "retraction record seq {} is already revoked by record seq {}; \
                     already revoked is answered, not appended twice",
                    request.revoke,
                    prior.seq
                );
            }
            Ok(true)
        })
        .context("revoke append rejected")?;
        let saved = appended.context("revoke append was refused")?;
        Ok(RevokeRecord {
            seq: saved.seq,
            at: saved.at,
            request: request.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DiscoverConfig;

    /// A tiny world with a file observation, then one synthetic epistemic claim
    /// whose seq we know: the claim derives a `claim:` entity and two edges, so
    /// withdrawing the row must change the world in a visible way.
    fn world() -> (tempfile::TempDir, Runtime, u64) {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let (rt, _) = Runtime::observe(dir.path(), &DiscoverConfig::default()).unwrap();
        let claim = Observation::new(
            "epistemic",
            "claim:retraction-probe",
        )
        .with_body(
            r#"{"subject":"alpha","object":"alpha","predicate":"IS_CALLED","at":"2026-11-19T00:00:00Z"}"#,
        )
        .by("test");
        let saved = physis_store::append_observation(&rt.paths, claim).expect("claim appended");
        let rt = Runtime::load(dir.path()).unwrap();
        // The epistemic arm names the claim entity after the observation seq,
        // not the subject: `claim:{seq}` is the id the retraction must withdraw.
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

    /// The write half of V1b: the record lands in the log, the row stops
    /// reaching the fold, and the world the fold derives is exactly the world
    /// from before the row existed — the record itself derives nothing.
    #[test]
    fn retraction_withdraws_the_row_from_the_fold_and_keeps_it_in_the_log() {
        let (dir, rt, seq) = world();
        let n = rt.snap.observations.len();

        let mut req = request(seq);
        req.digest = rt.retraction_digest(&req).unwrap();
        let record = rt.retract(&req).expect("authorized retraction is appended");
        assert_eq!(record.request, req);

        let after = Runtime::load(dir.path()).unwrap();
        let claim_id = format!("claim:{seq}");
        assert!(
            !after.snap.entities.contains_key(&claim_id),
            "a retracted row must not derive an entity"
        );
        // The world after the retraction is exactly the world as if the row had
        // never been written, and the record itself adds nothing: compare against
        // a fold of the same log with the row and the record removed.
        let (log, _) = physis_store::load_observations(&rt.paths.observations());
        let without: Vec<Observation> = log
            .iter()
            .filter(|o| o.seq != seq && o.source.0 != SOURCE)
            .cloned()
            .collect();
        let expected = physis_query::build_snapshot(&without, None, None);
        assert_eq!(
            expected.entities.keys().collect::<Vec<_>>(),
            after.snap.entities.keys().collect::<Vec<_>>(),
            "the withdrawal must reproduce the world without the row"
        );
        assert_eq!(
            expected.edges.len(),
            after.snap.edges.len(),
            "the withdrawal must reproduce the edges without the row"
        );
        assert_eq!(
            after.snap.observations.len(),
            n + 1,
            "the record is appended; the retracted row stays in the log"
        );
        assert_eq!(
            after.snap.retracted,
            vec![RetractionRange {
                record: record.seq,
                from: seq,
                to: seq
            }],
            "the world carries the live retraction and the record that made it"
        );
        assert_eq!(
            after.retractions().unwrap().len(),
            1,
            "the read path sees the record"
        );
    }

    /// A preview that does not reproduce is not an authorization: a wrong
    /// digest appends nothing.
    #[test]
    fn digest_mismatch_appends_nothing() {
        let (_dir, rt, seq) = world();
        let n = rt.snap.observations.len();
        let mut req = request(seq);
        req.digest = "a".repeat(64);
        let why = rt.retract(&req).expect_err("a wrong digest is refused");
        assert!(
            why.to_string().contains("digest mismatch"),
            "refusal must name the digest, got: {why}"
        );
        let (loaded, _) = physis_store::load_observations(&rt.paths.observations());
        assert_eq!(loaded.len(), n, "nothing may be appended on a refusal");
    }

    /// A reused digest is a replayed authorization: the second write is refused
    /// by the preview, which names the record that already decided the range —
    /// not by the digest, because "already retracted" is the reason the
    /// operator needs and a digest mismatch would misname it.
    #[test]
    fn a_second_retraction_of_the_same_range_is_refused() {
        let (_dir, rt, seq) = world();
        let mut req = request(seq);
        req.digest = rt.retraction_digest(&req).unwrap();
        let first = rt.retract(&req).expect("first retraction");
        let reloaded = Runtime::load(rt.tree.as_path()).unwrap();
        let why = reloaded
            .retract(&req)
            .expect_err("an already-retracted range is refused");
        let text = format!("{why:#}");
        assert!(
            text.contains("already retracted"),
            "the refusal must say the range is decided, got: {text}"
        );
        assert!(
            text.contains(&format!("record seq {}", first.seq)),
            "the refusal must name the record that decided it, got: {text}"
        );
        assert!(
            reloaded.snap.retracted.contains(&RetractionRange {
                record: first.seq,
                from: seq,
                to: seq
            }),
            "the world must carry the live retraction the refusal is based on"
        );
    }

    /// A retraction record is not itself retractable — the log keeps the
    /// decision, so withdrawing it is a revoke (S3), never a rewrite.
    #[test]
    fn retracting_a_retraction_record_is_refused() {
        let (_dir, rt, seq) = world();
        let mut req = request(seq);
        req.digest = rt.retraction_digest(&req).unwrap();
        let record = rt.retract(&req).expect("first retraction");
        let reloaded = Runtime::load(rt.tree.as_path()).unwrap();
        let mut second = request(record.seq);
        second.digest = reloaded.retraction_digest(&second).unwrap();
        let why = reloaded
            .retract(&second)
            .expect_err("a retraction record is not retractable");
        assert!(
            format!("{why:#}").contains("revoke it instead"),
            "refusal must point at revoke, got: {why:#}"
        );
    }

    /// `as_of` is bitemporal: a cut before the record sees the row, a cut after
    /// it does not. Without the record seq as anchor, one of the two lies.
    #[test]
    fn as_of_honours_the_retraction_only_from_its_record_seq() {
        let (dir, rt, seq) = world();
        let mut req = request(seq);
        req.digest = rt.retraction_digest(&req).unwrap();
        let record = rt.retract(&req).expect("retraction");

        let after = Runtime::load(dir.path()).unwrap();
        let claim_id = format!("claim:{seq}");
        let past = after.snapshot_as_of(seq);
        assert!(
            past.entities.contains_key(&claim_id),
            "at the retracted seq the row was still evidence"
        );
        assert!(past.retracted.is_empty(), "the record did not exist yet");

        let now = after.snapshot_as_of(record.seq);
        assert!(
            !now.entities.contains_key(&claim_id),
            "at the record's seq the row is withdrawn"
        );
        assert_eq!(now.retracted.len(), 1);
    }

    /// A damaged record cannot be honoured, and the loader must not hide
    /// evidence because a row failed to parse: the fold keeps the row while the
    /// read path reports the damage.
    #[test]
    fn a_malformed_retraction_record_is_inert_and_reported() {
        let (dir, rt, _seq) = world();
        physis_store::append_observation(
            &rt.paths,
            Observation::new(SOURCE, "seq:0")
                .with_body("{not json")
                .by("test"),
        )
        .expect("append");
        let (loaded, _) = physis_store::load_observations(&rt.paths.observations());
        assert!(ranges(&loaded).is_empty(), "a bad record retracts nothing");
        let rt = Runtime::load(dir.path()).unwrap();
        let why = rt.retractions().expect_err("the read path reports it");
        assert!(
            why.to_string().contains("invalid retraction record"),
            "got: {why}"
        );
    }

    /// The digest is a pure function of the report, so two folds of the same log
    /// authorize identically — a digest that moved between runs could never be
    /// checked.
    #[test]
    fn the_digest_is_stable_across_loads() {
        let (dir, rt, seq) = world();
        let req = request(seq);
        let first = rt.retraction_digest(&req).unwrap();
        let reloaded = Runtime::load(dir.path()).unwrap();
        assert_eq!(
            first,
            reloaded.retraction_digest(&req).unwrap(),
            "the same world must authorize the same digest"
        );
        assert!(valid_digest(&first));
    }
}
