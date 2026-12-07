//! Import a `psychopomp.observation/1` export into this store's log.
//!
//! Boundaries this module keeps, each because the alternative has already been
//! measured as wrong somewhere in the Psychopomp programme:
//!
//! * **UTC ingest time is explicit.** The producer's `at` is simulated seconds,
//!   not a wall clock; it is preserved in `props` as `at_seconds` and never used
//!   as the row timestamp. Reading simulated seconds as Unix time would put
//!   every row in 1970.
//! * **Only `OBSERVED` evidence is imported.** A prediction is not a sighting,
//!   and a counterfactual provenance is refused rather than relabelled.
//! * **Deduplication happens under the store's own lock.** The stable key is
//!   `psychopomp:<subject>#<seq>` in `produced_by`; repeats inside one batch and
//!   repeats against the existing log both skip.
//! * **A repeat means the same bytes, not the same key.** A key that already
//!   holds different content is refused as a conflict: overwriting would erase
//!   evidence and silently keeping the old row would hide a producer bug.
//! * **Shape is validated, not authenticated.** Source, subject, digest and
//!   field types must match the producer's own export; nothing here proves who
//!   wrote the file.
//! * **A torn tail is refused, not repaired.** The store already refuses to
//!   append over one; this module does not try to help.
use anyhow::{bail, ensure, Context};
use chrono::{DateTime, Utc};
use physis_kernel::observation::Observation;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;

use crate::log::{append_observations_if, load_observations, StorePaths};
use crate::redact;

/// The only schema this importer understands.
pub const PSYCHOMPOMP_V1: &str = "psychopomp.observation/1";
/// Marker written into `props`, so a consumer can tell where a row came from.
pub const IMPORT_MARKER: &str = "psychopomp.observation/1";
/// Provenances the producer actually emits. An allowlist beats a prefix test:
/// `sim:` is a claim anyone can type.
pub const SOURCES: [&str; 2] = ["sim:v0.2", "sim:turnover/v0.1"];

/// Input ceilings. The producer ships a few rows per episode; these bound a
/// hostile file, not a real one.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_ROWS: usize = 16_384;
const MAX_SUBJECT_BYTES: usize = 256;
const MAX_KIND_BYTES: usize = 64;

#[derive(Debug, Deserialize)]
struct Record {
    schema: String,
    subject: String,
    kind: String,
    at: f64,
    props: serde_json::Map<String, serde_json::Value>,
    provenance: Provenance,
    evidence: String,
    seq: u64,
}

#[derive(Debug, Deserialize, serde::Serialize)]
struct Provenance {
    source: String,
    config_sha256: String,
    seed: i64,
    episode: u64,
}

/// What one import did. Counts are reported, never inferred from a green exit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportReceipt {
    pub rows_read: usize,
    pub rows_appended: usize,
    pub rows_skipped_duplicate: usize,
    pub rows_skipped_in_batch: usize,
    pub dry_run: bool,
    pub ingest_at: Option<DateTime<Utc>>,
}

fn stable_key(subject: &str, seq: u64) -> String {
    format!("psychopomp:{subject}#{seq}")
}

/// Canonical JSON text for a value. `Value` sorts object keys, which is the same
/// text the earlier importer wrote — so a repeat of an already-stored row
/// compares equal instead of looking like a conflict.
fn canonical_json<T: serde::Serialize>(value: &T) -> anyhow::Result<String> {
    Ok(serde_json::to_string(&serde_json::to_value(value)?)?)
}

/// The `props` an imported row carries. Written once here so the importer and
/// its conflict check cannot disagree about what a row means.
fn stored_props(record: &Record) -> anyhow::Result<BTreeMap<String, String>> {
    let mut props = BTreeMap::new();
    props.insert("psychopomp_schema".to_string(), IMPORT_MARKER.to_string());
    props.insert("psychopomp_kind".to_string(), record.kind.clone());
    props.insert("psychopomp_evidence".to_string(), record.evidence.clone());
    props.insert("at_seconds".to_string(), format!("{}", record.at));
    props.insert(
        "psychopomp_props".to_string(),
        canonical_json(&record.props)?,
    );
    props.insert(
        "psychopomp_provenance".to_string(),
        canonical_json(&record.provenance)?,
    );
    Ok(props)
}

fn to_observation(
    record: &Record,
    key: String,
    ingest_at: DateTime<Utc>,
) -> anyhow::Result<Observation> {
    Ok(Observation::new("psychopomp", record.subject.clone())
        .with_body(record.kind.clone())
        .at_ingest(ingest_at)
        .with_produced_by(key)
        .with_props(stored_props(record)?))
}

trait ObservationExt {
    fn at_ingest(self, at: DateTime<Utc>) -> Self;
    fn with_produced_by(self, key: String) -> Self;
    fn with_props(self, props: BTreeMap<String, String>) -> Self;
}

impl ObservationExt for Observation {
    fn at_ingest(mut self, at: DateTime<Utc>) -> Self {
        self.at = at;
        self
    }
    fn with_produced_by(mut self, key: String) -> Self {
        self.produced_by = Some(key);
        self
    }
    fn with_props(mut self, props: BTreeMap<String, String>) -> Self {
        self.props = props;
        self
    }
}

fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_line(line: &str, number: usize) -> anyhow::Result<Record> {
    ensure!(
        line.len() <= MAX_LINE_BYTES,
        "line {number} is longer than {MAX_LINE_BYTES} bytes"
    );
    let record: Record =
        serde_json::from_str(line).with_context(|| format!("line {number} is not a record"))?;
    ensure!(
        record.schema == PSYCHOMPOMP_V1,
        "line {number} declares schema {:?}; this importer understands only {PSYCHOMPOMP_V1:?}",
        record.schema
    );
    ensure!(
        record.evidence == "OBSERVED",
        "line {number} carries evidence {:?}; only OBSERVED rows are evidence",
        record.evidence
    );
    ensure!(
        SOURCES.contains(&record.provenance.source.as_str()),
        "line {number} has unapproved provenance {:?}; approved sources are {SOURCES:?}",
        record.provenance.source
    );
    ensure!(
        is_digest(&record.provenance.config_sha256),
        "line {number} has a malformed config_sha256; expected 64 lowercase hex characters"
    );
    ensure!(
        record.subject.len() <= MAX_SUBJECT_BYTES,
        "line {number} has a subject longer than {MAX_SUBJECT_BYTES} bytes"
    );
    ensure!(
        !record.kind.is_empty()
            && record.kind.len() <= MAX_KIND_BYTES
            && record
                .kind
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "line {number} has an unusable kind {:?}",
        record.kind
    );
    ensure!(
        record.at.is_finite() && record.at >= 0.0,
        "line {number} has an unusable at {:?}; simulated seconds must be finite and nonnegative",
        record.at
    );
    ensure!(
        record.subject == canonical_subject(&record.provenance),
        "line {number} subject {:?} disagrees with its provenance {:?}; the producer's canonical form is episode:<seed>:<episode>",
        record.subject,
        record.provenance
    );
    Ok(record)
}

/// The only subject shape the producer emits, built from typed provenance.
///
/// This also namespaces the row in practice: a repeat of the same episode from
/// another producer cannot collide without claiming the same seed and episode
/// *and* an approved source. A literal `psychopomp:` prefix was considered and
/// dropped — it would have forced every saved replay fixture to be rewritten
/// without adding a refusal this equality does not already give.
fn canonical_subject(p: &Provenance) -> String {
    format!("episode:{}:{}", p.seed, p.episode)
}

/// Refuse a log whose last row has no terminating newline. Its last line parses,
/// so the loader reports a clean prefix; appending to it would glue the new row
/// onto the old one.
fn ensure_terminated(path: &Path) -> anyhow::Result<()> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    ensure!(
        last[0] == b'\n',
        "observation log ends without a newline; append refused rather than gluing rows"
    );
    Ok(())
}

/// A row's meaning, as canonical text: the six props the importer writes.
fn stored_fingerprint(row: &Observation) -> Option<String> {
    if row.props.get("psychopomp_schema").map(String::as_str) != Some(IMPORT_MARKER) {
        return None;
    }
    let mut props = BTreeMap::new();
    for key in [
        "psychopomp_schema",
        "psychopomp_kind",
        "psychopomp_evidence",
        "at_seconds",
        "psychopomp_props",
        "psychopomp_provenance",
    ] {
        props.insert(key.to_string(), row.props.get(key)?.clone());
    }
    serde_json::to_string(&props).ok()
}

/// Build the row, then refuse it if the store's own redaction would change it.
/// A silently rewritten observation is no longer the evidence it cites.
fn observation_for(
    record: &Record,
    key: String,
    ingest_at: DateTime<Utc>,
    number: usize,
) -> anyhow::Result<(Observation, String)> {
    let observation = to_observation(record, key, ingest_at)?;
    let mut scrubbed = observation.clone();
    redact::scrub(&mut scrubbed);
    ensure!(
        scrubbed == observation,
        "line {number} holds credential-shaped text; refused rather than rewritten"
    );
    let fingerprint = stored_fingerprint(&observation).context("built row lost its markers")?;
    Ok((observation, fingerprint))
}

/// Import every record the reader yields. `ingest_at` is the single UTC instant
/// stamped on the rows this call writes; callers pass it rather than reading a
/// clock here, so a test can pin it.
///
/// All validation and conflict detection happens before the append, so a bad
/// batch leaves the log byte-identical. The repeat checks run again inside the
/// store lock, because the pre-filter is only a snapshot.
pub fn import_psychopomp(
    paths: &StorePaths,
    schema: &str,
    reader: impl BufRead,
    dry_run: bool,
    ingest_at: DateTime<Utc>,
) -> anyhow::Result<ImportReceipt> {
    if schema != PSYCHOMPOMP_V1 {
        bail!("unsupported schema {schema:?}; this importer understands only {PSYCHOMPOMP_V1:?}");
    }
    let mut receipt = ImportReceipt {
        dry_run,
        ingest_at: Some(ingest_at),
        ..ImportReceipt::default()
    };
    let mut batch: Vec<(String, String, Observation)> = Vec::new();
    let mut in_batch: HashMap<String, String> = HashMap::new();
    let mut bytes = 0usize;

    for (index, line) in reader.lines().enumerate() {
        let line = line.context("reading import input")?;
        if line.trim().is_empty() {
            continue;
        }
        bytes += line.len() + 1;
        ensure!(
            bytes <= MAX_BYTES,
            "import input exceeds {MAX_BYTES} bytes; split the export"
        );
        receipt.rows_read += 1;
        ensure!(
            receipt.rows_read <= MAX_ROWS,
            "import input exceeds {MAX_ROWS} rows; split the export"
        );
        let record = parse_line(&line, index + 1)?;
        let key = stable_key(&record.subject, record.seq);
        let (observation, fingerprint) =
            observation_for(&record, key.clone(), ingest_at, index + 1)?;
        match in_batch.get(&key) {
            Some(seen) => {
                ensure!(
                    *seen == fingerprint,
                    "key {key} appears twice in this batch with different content; refused as a conflict"
                );
                receipt.rows_skipped_in_batch += 1;
                continue;
            }
            None => {
                in_batch.insert(key.clone(), fingerprint.clone());
            }
        }
        batch.push((key, fingerprint, observation));
    }

    let (existing, truncated) = load_observations(&paths.observations());
    if truncated {
        bail!("observation log has a torn tail; refusing to append over it");
    }
    ensure_terminated(&paths.observations())?;

    let mut stored: HashMap<&str, &Observation> = HashMap::new();
    for row in &existing {
        let Some(key) = row.produced_by.as_deref() else {
            continue;
        };
        ensure!(
            stored.insert(key, row).is_none(),
            "{key} already appears twice in the store; resolve the duplicate before importing"
        );
    }
    let mut pending: Vec<(String, String, Observation)> = Vec::new();
    for (key, fingerprint, observation) in batch {
        match stored.get(key.as_str()) {
            None => pending.push((key, fingerprint, observation)),
            Some(row) => {
                ensure!(
                    stored_fingerprint(row).as_deref() == Some(fingerprint.as_str()),
                    "key {key} already holds different content; refused as a conflict, not overwritten"
                );
                receipt.rows_skipped_duplicate += 1;
            }
        }
    }

    // Only the keys this call actually writes. Judging every key the caller read
    // made a batch that repeats one known row and adds a new one abort forever
    // with "the log changed", and a retry could never converge.
    let keys: Vec<String> = pending.iter().map(|(key, _, _)| key.clone()).collect();
    let fingerprints: HashMap<String, String> = pending
        .iter()
        .map(|(key, fingerprint, _)| (key.clone(), fingerprint.clone()))
        .collect();
    let fresh: Vec<Observation> = pending.into_iter().map(|(_, _, obs)| obs).collect();

    if dry_run || fresh.is_empty() {
        return Ok(receipt);
    }
    // The pre-filter above is advisory; this condition runs inside the store's
    // lock. A concurrent writer that claimed one of our keys aborts the batch
    // (the caller re-runs and converges) unless it wrote different content,
    // which is a conflict rather than a duplicate.
    let appended = append_observations_if(paths, fresh, move |existing| {
        for key in &keys {
            let Some(row) = existing
                .iter()
                .find(|row| row.produced_by.as_deref() == Some(key.as_str()))
            else {
                continue;
            };
            if stored_fingerprint(row).as_deref() == Some(fingerprints[key].as_str()) {
                return Ok(false);
            }
            bail!("key {key} now holds different content; refused as a conflict");
        }
        Ok(true)
    })?;
    let appended = appended
        .context("observation log changed while importing; re-run to recompute duplicates")?;
    receipt.rows_appended = appended.len();
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn store() -> (tempfile::TempDir, StorePaths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StorePaths::new(dir.path());
        (dir, paths)
    }

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-23T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn row(subject: &str, seq: u64) -> String {
        format!(
            r#"{{"schema":"psychopomp.observation/1","subject":"{subject}","kind":"enter_occ","at":6.7,"props":{{"side":"left"}},"provenance":{{"source":"sim:v0.2","config_sha256":"{:0>64}","seed":0,"episode":0}},"evidence":"OBSERVED","seq":{seq}}}"#,
            "a"
        )
    }

    fn import(paths: &StorePaths, body: &str, dry_run: bool) -> anyhow::Result<ImportReceipt> {
        import_psychopomp(
            paths,
            PSYCHOMPOMP_V1,
            Cursor::new(body.to_string()),
            dry_run,
            at(),
        )
    }

    #[test]
    fn a_valid_export_lands_with_typed_props_and_an_explicit_ingest_time() {
        let (_dir, paths) = store();
        let body = format!("{}\n{}", row("episode:0:0", 1), row("episode:0:0", 2));
        let receipt = import(&paths, &body, false).expect("import");
        assert_eq!(receipt.rows_read, 2);
        assert_eq!(receipt.rows_appended, 2);
        let rows = load_observations(&paths.observations()).0;
        assert_eq!(rows[0].at, at());
        assert_eq!(
            rows[0].props.get("at_seconds").map(String::as_str),
            Some("6.7")
        );
        assert_eq!(
            rows[0].props.get("psychopomp_kind").map(String::as_str),
            Some("enter_occ")
        );
        assert_eq!(
            rows[0].produced_by.as_deref(),
            Some("psychopomp:episode:0:0#1")
        );
    }

    #[test]
    fn a_foreign_schema_is_refused_before_anything_is_written() {
        let (_dir, paths) = store();
        let err = import_psychopomp(
            &paths,
            "psychopomp.observation/2",
            Cursor::new(row("a", 1)),
            false,
            at(),
        )
        .expect_err("foreign schema must be refused");
        assert!(format!("{err}").contains("unsupported schema"));
        assert!(!paths.observations().exists());
    }

    #[test]
    fn a_counterfactual_row_is_refused_rather_than_relabelled() {
        let (_dir, paths) = store();
        let body = row("episode:0:0", 1).replace("sim:v0.2", "counterfactual:v0.1");
        let err = import(&paths, &body, false).expect_err("counterfactual refused");
        assert!(format!("{err}").contains("counterfactual"));
    }

    #[test]
    fn a_predicted_row_is_not_evidence() {
        let (_dir, paths) = store();
        let body = row("episode:0:0", 1).replace("\"OBSERVED\"", "\"PREDICTED\"");
        let err = import(&paths, &body, false).expect_err("PREDICTED refused");
        assert!(format!("{err}").contains("OBSERVED"));
    }

    #[test]
    fn duplicates_inside_one_batch_are_skipped() {
        let (_dir, paths) = store();
        let body = format!("{}\n{}", row("episode:0:0", 1), row("episode:0:0", 1));
        let receipt = import(&paths, &body, false).expect("import");
        assert_eq!(receipt.rows_skipped_in_batch, 1);
        assert_eq!(receipt.rows_appended, 1);
    }

    #[test]
    fn re_importing_the_same_export_adds_nothing() {
        let (_dir, paths) = store();
        let body = format!("{}\n{}", row("episode:0:0", 1), row("episode:0:0", 2));
        assert_eq!(
            import(&paths, &body, false).expect("first").rows_appended,
            2
        );
        let second = import(&paths, &body, false).expect("second");
        assert_eq!(second.rows_appended, 0);
        assert_eq!(second.rows_skipped_duplicate, 2);
        assert_eq!(load_observations(&paths.observations()).0.len(), 2);
    }

    /// A batch containing rows the log already has must still land the rows it
    /// does not. The pre-filter is advisory; the in-lock predicate decides, and
    /// it has to judge the rows being appended rather than every key the caller
    /// happened to read.
    #[test]
    fn a_partly_known_batch_appends_only_the_new_rows() {
        let (_dir, paths) = store();
        let first = format!("{}\n{}", row("episode:0:0", 1), row("episode:0:0", 2));
        assert_eq!(
            import(&paths, &first, false).expect("first").rows_appended,
            2
        );
        let second = format!(
            "{}\n{}\n{}",
            row("episode:0:0", 1),
            row("episode:0:0", 2),
            row("episode:0:0", 3)
        );
        let receipt = import(&paths, &second, false).expect("a partly-known batch must import");
        assert_eq!(receipt.rows_appended, 1, "only the unknown row is appended");
        assert_eq!(receipt.rows_skipped_duplicate, 2);
        assert_eq!(load_observations(&paths.observations()).0.len(), 3);
    }

    #[test]
    fn a_torn_tail_is_refused_not_papered_over() {
        let (_dir, paths) = store();
        std::fs::create_dir_all(paths.observations().parent().unwrap()).unwrap();
        std::fs::write(paths.observations(), "{\"seq\":1,\"trunc").unwrap();
        let err = import(&paths, &row("episode:0:0", 1), false).expect_err("torn tail");
        assert!(format!("{err}").contains("torn tail"));
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        let (_dir, paths) = store();
        let receipt = import(&paths, &row("episode:0:0", 1), true).expect("dry run");
        assert_eq!(receipt.rows_read, 1);
        assert_eq!(receipt.rows_appended, 0);
        assert!(receipt.dry_run);
        assert!(!paths.observations().exists());
    }

    #[test]
    fn invalid_records_refuse_the_whole_batch() {
        let (_dir, paths) = store();
        let valid = row("episode:0:0", 1);
        for (field, bad) in [
            (
                "unapproved source",
                valid.replace("sim:v0.2", "sim:unknown"),
            ),
            (
                "subject mismatch",
                valid.replace("episode:0:0", "episode:0:1"),
            ),
            (
                "subject alias",
                valid.replace("episode:0:0", "episode:00:0"),
            ),
            ("missing time", valid.replace("\"at\":6.7,", "")),
            ("negative time", valid.replace("6.7", "-6.7")),
            ("missing seq", valid.replace(",\"seq\":1", "")),
            (
                "provenance type",
                valid.replace("\"seed\":0", "\"seed\":\"0\""),
            ),
            (
                "invalid digest",
                valid.replace(&format!("{:0>64}", "a"), "not-a-digest"),
            ),
            ("props type", valid.replace("{\"side\":\"left\"}", "null")),
            (
                "missing props",
                valid.replace("\"props\":{\"side\":\"left\"},", ""),
            ),
            ("kind", valid.replace("enter_occ", "")),
        ] {
            assert!(
                import(&paths, &format!("{valid}\n{bad}"), false).is_err(),
                "{field}"
            );
            assert!(!paths.observations().exists(), "{field} appended");
        }
    }

    #[test]
    fn changed_duplicate_refuses_without_touching_the_log() {
        let (_dir, paths) = store();
        let valid = row("episode:0:0", 1);
        let changed = valid.replace("left", "right");
        let fresh = row("episode:0:0", 2);
        assert!(import(&paths, &format!("{valid}\n{changed}"), false).is_err());
        assert!(!paths.observations().exists());
        import(&paths, &valid, false).unwrap();
        let original = std::fs::read(paths.observations()).unwrap();
        for dry_run in [false, true] {
            let err = import(&paths, &format!("{fresh}\n{changed}"), dry_run).unwrap_err();
            assert!(format!("{err}").contains("conflict"), "{err}");
            assert_eq!(std::fs::read(paths.observations()).unwrap(), original);
        }
    }

    #[test]
    fn a_valid_unterminated_store_row_is_refused() {
        let (_dir, paths) = store();
        import(&paths, &row("episode:0:0", 1), false).unwrap();
        let mut original = std::fs::read(paths.observations()).unwrap();
        assert_eq!(original.pop(), Some(b'\n'));
        std::fs::write(paths.observations(), &original).unwrap();
        assert!(import(&paths, &row("episode:0:0", 2), false).is_err());
        assert_eq!(std::fs::read(paths.observations()).unwrap(), original);
    }

    #[test]
    fn oversized_lines_refuse_before_writing() {
        let (_dir, paths) = store();
        let body = row("episode:0:0", 1).replace("left", &"x".repeat(64 * 1024));
        assert!(import(&paths, &body, false).is_err());
        assert!(!paths.observations().exists());
    }

    #[test]
    fn a_row_redaction_would_rewrite_is_refused() {
        let (_dir, paths) = store();
        let body = row("episode:0:0", 1).replace("left", "sk-abcdefghijklmnopqrstuvwxyz");
        let err = import(&paths, &body, false).unwrap_err();
        assert!(format!("{err}").contains("credential-shaped"), "{err}");
        assert!(!paths.observations().exists());
    }
}
