//! Deterministic decision over a research-loop receipt.
//!
//! `physis.loop.decide` answers the research loop's own "what next?"
//! from the loop's own evidence: the PASS/FAIL/UNVERIFIABLE verdict
//! rows of a receipt in `research/loops/results/`. The ranking is
//! fixed and no model is consulted — the loop gets a machine-checkable
//! decision over its evidence instead of prose.
//!
//! IO is one bounded read: the receipt file the caller names, or the
//! newest `*.jsonl` in the results dir (the same one
//! `research-loop.sh --stop` reads). That is the deliberate exception
//! to the crate law — receipt loading is to the loop what model-file
//! loading is to the embedder.

use std::path::{Path, PathBuf};
use std::{collections::BTreeSet, io::Read};

use serde::{Deserialize, Serialize};

/// The four actions the research loop can take next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopAction {
    /// Every card that ran passed: the loop can stop.
    DeclareDone,
    /// At least one card failed: emit a repair packet for the
    /// failing cards.
    EmitRepairCard,
    /// No failures, but some cards could not be checked: propose a
    /// hypothesis about the blocker.
    ProposeHypothesis,
    /// The receipt is missing, empty, or has no end-of-run summary
    /// row: the census never completed, so run it again.
    ReRunCensus,
}

impl LoopAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            LoopAction::DeclareDone => "declare-done",
            LoopAction::EmitRepairCard => "emit-repair-card",
            LoopAction::ProposeHypothesis => "propose-hypothesis",
            LoopAction::ReRunCensus => "re-run-census",
        }
    }
}

/// Verdict tallies derived from one receipt: verdict rows only; the
/// end-of-run summary row is recorded as a flag, never counted.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReceiptTally {
    pub pass: usize,
    pub fail: usize,
    pub unverifiable: usize,
    pub failing_cards: Vec<String>,
    pub unverifiable_cards: Vec<String>,
    /// The receipt ends with a `{"summary":{...}}` row — its presence
    /// is what separates a completed run from one killed mid-write.
    pub has_summary: bool,
    /// Receipt-declared scope, not proof of current source/artifact identity.
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub validation_error: Option<String>,
}

/// Maximum receipt bytes read, including a possibly incomplete final line.
pub const MAX_RECEIPT_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    version: u32,
    root: String,
    revision: String,
    source_sha256: String,
    source_clean: bool,
    binary: BinaryIdentity,
    freshness_artifacts: Vec<BinaryIdentity>,
    scope: String,
    expected_cards: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BinaryIdentity {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    checked: usize,
    pass: usize,
    fail: usize,
    unverifiable: usize,
}

// Typed fields reject duplicate keys as well as wrong types; parsing Value first
// would silently overwrite duplicate verdict or summary fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptRow {
    #[serde(default, rename = "ts")]
    _ts: Option<String>,
    card: Option<String>,
    verdict: Option<String>,
    #[serde(default)]
    why: Option<String>,
    #[serde(default, rename = "sig")]
    _sig: Option<String>,
    summary: Option<Summary>,
    contract: Option<Contract>,
}

impl ReceiptTally {
    /// Cards that produced a verdict row.
    pub fn cards_ran(&self) -> usize {
        self.pass + self.fail + self.unverifiable
    }
}

/// One decision over a receipt: exactly one action, its confidence,
/// and the evidence it was derived from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopDecision {
    pub action: LoopAction,
    pub confidence: f32,
    pub pass: usize,
    pub fail: usize,
    pub unverifiable: usize,
    pub cards_ran: usize,
    pub has_summary: bool,
    pub failing_cards: Vec<String>,
    pub unverifiable_cards: Vec<String>,
    /// Label of the receipt decided over (workspace-relative when the
    /// caller supplies one).
    pub receipt: String,
    /// Why this action was selected, in one line.
    pub reason: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub validation_error: Option<String>,
}

impl LoopDecision {
    /// The re-run-census decision: no evidence was derivable, so
    /// confidence is 0.0 and the reason says what was missing.
    pub fn re_run(receipt: &str, reason: &str) -> Self {
        Self {
            action: LoopAction::ReRunCensus,
            confidence: 0.0,
            pass: 0,
            fail: 0,
            unverifiable: 0,
            cards_ran: 0,
            has_summary: false,
            failing_cards: Vec::new(),
            unverifiable_cards: Vec::new(),
            receipt: receipt.to_string(),
            reason: reason.to_string(),
            scope: None,
            validation_error: Some(reason.to_string()),
        }
    }
}

/// Tally the verdict rows of one receipt's text.
///
/// One contract, unique known verdicts, then exactly one matching final summary.
/// Invalid or legacy unbound receipts remain history, never mutable authority.
/// Current root/source/artifact checks belong to the controller, not this parser.
pub fn parse_receipt(content: &str) -> ReceiptTally {
    let mut t = ReceiptTally::default();
    let invalid = |mut tally: ReceiptTally, reason: String| {
        tally.has_summary = false;
        tally.validation_error = Some(reason);
        tally
    };
    if content.len() > MAX_RECEIPT_BYTES {
        return invalid(t, "receipt exceeds 1 MiB limit".into());
    }
    let mut required = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (index, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if t.has_summary {
            return invalid(t, "summary must be the final row".into());
        }
        let Ok(row) = serde_json::from_str::<ReceiptRow>(line) else {
            return invalid(t, format!("invalid receipt row {}", index + 1));
        };
        let value: serde_json::Value = serde_json::from_str(line).expect("typed JSON parsed");
        let Some(fields) = value.as_object() else {
            return invalid(t, "receipt row must be an object".into());
        };
        let allowed: &[&str] = if row.contract.is_some() {
            &["contract"]
        } else if row.summary.is_some() {
            &["ts", "summary"]
        } else {
            &["ts", "card", "verdict", "why", "sig"]
        };
        if fields.keys().any(|key| !allowed.contains(&key.as_str()))
            || ["ts", "why", "sig"]
                .iter()
                .any(|key| fields.get(*key).is_some_and(|value| !value.is_string()))
        {
            return invalid(t, "unexpected fields or invalid receipt metadata".into());
        }
        if let Some(c) = row.contract {
            let hex = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
            let scope_ok = c.scope == "static+surface"
                || c.scope
                    .strip_prefix("static+surface+gate/")
                    .is_some_and(|name| {
                        !name.is_empty()
                            && name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                    });
            if t.scope.is_some()
                || !seen.is_empty()
                || row.summary.is_some()
                || row.card.is_some()
                || row.verdict.is_some()
                || c.version != 1
                || !Path::new(&c.root).is_absolute()
                || !Path::new(&c.binary.path).is_absolute()
                || !hex(&c.revision, 40)
                || !hex(&c.source_sha256, 64)
                || !hex(&c.binary.sha256, 64)
                || c.freshness_artifacts.iter().any(|artifact| {
                    !Path::new(&artifact.path).is_absolute() || !hex(&artifact.sha256, 64)
                })
                || !c.source_clean
                || !scope_ok
                || c.expected_cards.is_empty()
                || c.expected_cards.len() > 4096
            {
                return invalid(t, "invalid or dirty receipt contract".into());
            }
            for card in c.expected_cards {
                if card.trim().is_empty() || !required.insert(card) {
                    return invalid(t, "duplicate or empty expected card".into());
                }
            }
            t.scope = Some(c.scope);
            continue;
        }
        if t.scope.is_none() {
            return invalid(
                t,
                "receipt has no source/artifact/scope contract; rerun census".into(),
            );
        }
        if let Some(summary) = row.summary {
            if row.card.is_some()
                || row.verdict.is_some()
                || summary.checked == 0
                || summary.checked != t.cards_ran()
                || summary.pass != t.pass
                || summary.fail != t.fail
                || summary.unverifiable != t.unverifiable
                || required != seen
            {
                return invalid(
                    t,
                    "summary counts or expected-card coverage mismatch".into(),
                );
            }
            t.has_summary = true;
            continue;
        }
        let (Some(card), Some(verdict)) = (row.card, row.verdict) else {
            return invalid(t, "row has neither a contract, verdict nor summary".into());
        };
        if !required.contains(&card) || !seen.insert(card.clone()) {
            return invalid(t, "unexpected or duplicate verdict card".into());
        }
        match verdict.as_str() {
            "PASS" => t.pass += 1,
            "FAIL" => {
                if row.why.as_deref().unwrap_or("").contains("UNATTRIBUTED") {
                    return invalid(t, "unattributed failure requires clean reproduction".into());
                }
                t.fail += 1;
                t.failing_cards.push(card);
            }
            "UNVERIFIABLE" => {
                t.unverifiable += 1;
                t.unverifiable_cards.push(card);
            }
            _ => return invalid(t, "unknown verdict; skipped is not a pass".into()),
        }
    }
    t
}

/// Preserve recorded tallies as advisory evidence. Only the controller can
/// independently bind current root/source/artifact/cards and authorize action.
pub fn decide(tally: &ReceiptTally, receipt: &str) -> LoopDecision {
    if let Some(reason) = &tally.validation_error {
        return LoopDecision::re_run(receipt, reason);
    }
    let ran = tally.cards_ran();
    if ran == 0 || !tally.has_summary || tally.scope.is_none() {
        let reason = if !tally.has_summary {
            "receipt has no end-of-run summary row — the census was killed before it finished"
                .to_string()
        } else {
            "receipt holds no verdict rows — nothing ran".to_string()
        };
        return LoopDecision::re_run(receipt, &reason);
    }
    LoopDecision {
        action: LoopAction::ProposeHypothesis,
        confidence: 0.0,
        pass: tally.pass,
        fail: tally.fail,
        unverifiable: tally.unverifiable,
        cards_ran: ran,
        has_summary: tally.has_summary,
        failing_cards: tally.failing_cards.clone(),
        unverifiable_cards: tally.unverifiable_cards.clone(),
        receipt: receipt.to_string(),
        reason: format!(
            "recorded {} PASS, {} FAIL, {} UNVERIFIABLE in scope {}; current binding unverified; failing cards: {}; unavailable cards: {}",
            tally.pass, tally.fail, tally.unverifiable,
            tally.scope.as_deref().unwrap_or("unbound"),
            tally.failing_cards.join(", "), tally.unverifiable_cards.join(", ")
        ),
        scope: tally.scope.clone(),
        validation_error: None,
    }
}

/// Decide over the receipt at `path` — the one IO this module
/// performs. A missing, unreadable, or empty receipt is the
/// re-run-census decision, not an error: the loop then has no
/// evidence to decide over.
pub fn decide_receipt(path: &Path) -> LoopDecision {
    let label = path.display().to_string();
    let read = || -> std::io::Result<String> {
        if !std::fs::symlink_metadata(path)?.file_type().is_file() {
            return Err(std::io::Error::other("receipt is not a regular file"));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take((MAX_RECEIPT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| std::io::Error::other("receipt is not UTF-8"))
    };
    match read() {
        Err(_) => LoopDecision::re_run(&label, "receipt missing or unreadable"),
        Ok(content) if content.trim().is_empty() => LoopDecision::re_run(&label, "receipt empty"),
        Ok(content) => decide(&parse_receipt(&content), &label),
    }
}

/// The newest receipt in `dir` (`*.jsonl`, by mtime — the same order
/// `research-loop.sh --stop` reads), or None when the dir holds no
/// receipts. Ties on mtime fall back to the lexicographically latest
/// name, which for UTC-stamped receipts is the chronologically
/// latest run.
pub fn newest_receipt(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .max_by(|a, b| mtime(a).cmp(&mtime(b)).then_with(|| a.cmp(b)))
}

fn mtime(p: &Path) -> std::time::SystemTime {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(std::time::UNIX_EPOCH)
}

// —————————————— tests ——————————————

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// One receipt per test, in a private temp dir keyed by pid so
    /// parallel test runs cannot collide.
    struct TempReceipt {
        path: PathBuf,
    }

    impl TempReceipt {
        fn new(name: &str, content: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("physis-loop-decide-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("temp dir");
            let path = dir.join(name);
            fs::write(&path, content).expect("write receipt");
            Self { path }
        }
    }

    impl Drop for TempReceipt {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    fn row(card: &str, verdict: &str) -> String {
        format!(r#"{{"ts":"20261008T000000Z","card":"{card}","verdict":"{verdict}","why":"why"}}"#)
    }

    fn receipt(rows: &[String], summary: bool) -> String {
        let values: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect();
        let cards: BTreeSet<_> = values.iter().filter_map(|r| r["card"].as_str()).collect();
        let mut s = serde_json::json!({"contract": {
            "version":1,"root":"/repo","revision":"a".repeat(40),
            "source_sha256":"b".repeat(64),"source_clean":true,
            "binary":{"path":"/bin/physis","sha256":"c".repeat(64)},
            "freshness_artifacts":[],
            "scope":"static+surface","expected_cards":cards,
        }})
        .to_string();
        s.push('\n');
        s.push_str(&rows.join("\n"));
        if summary {
            s.push('\n');
            let count = |verdict| values.iter().filter(|r| r["verdict"] == verdict).count();
            s.push_str(
                &serde_json::json!({"summary":{
                    "checked":rows.len(),"pass":count("PASS"),
                    "fail":count("FAIL"),"unverifiable":count("UNVERIFIABLE"),
                }})
                .to_string(),
            );
        }
        s
    }

    #[test]
    fn recorded_passes_cannot_declare_current_completion() {
        let t = TempReceipt::new(
            "done.jsonl",
            &receipt(&[row("a", "PASS"), row("b", "PASS")], true),
        );
        let d = decide_receipt(&t.path);
        assert_eq!(d.action, LoopAction::ProposeHypothesis);
        assert_eq!(d.action.as_str(), "propose-hypothesis");
        assert_eq!(d.confidence, 0.0);
        assert_eq!(d.cards_ran, 2);
        assert_eq!(d.pass, 2);
        assert!(d.failing_cards.is_empty());
        assert!(d.unverifiable_cards.is_empty());
        assert!(d.has_summary);
    }

    #[test]
    fn recorded_failures_keep_ids_without_authorizing_repair() {
        let t = TempReceipt::new(
            "repair.jsonl",
            &receipt(
                &[
                    row("a", "PASS"),
                    row("gate/x", "FAIL"),
                    row("gate/y", "FAIL"),
                ],
                true,
            ),
        );
        let d = decide_receipt(&t.path);
        assert_eq!(d.action, LoopAction::ProposeHypothesis);
        assert_eq!(d.confidence, 0.0);
        assert_eq!(
            d.failing_cards,
            vec!["gate/x".to_string(), "gate/y".to_string()]
        );
        assert!(
            d.reason.contains("gate/x"),
            "reason must name the cards: {}",
            d.reason
        );
    }

    #[test]
    fn unverifiable_only_proposes_hypothesis_with_ids() {
        let t = TempReceipt::new(
            "hyp.jsonl",
            &receipt(&[row("a", "PASS"), row("b", "UNVERIFIABLE")], true),
        );
        let d = decide_receipt(&t.path);
        assert_eq!(d.action, LoopAction::ProposeHypothesis);
        assert_eq!(d.action.as_str(), "propose-hypothesis");
        assert_eq!(d.confidence, 0.0);
        assert_eq!(d.unverifiable_cards, vec!["b".to_string()]);
        assert!(
            d.reason.contains("b"),
            "reason must name the cards: {}",
            d.reason
        );
    }

    #[test]
    fn missing_empty_or_unfinished_receipt_reruns_census() {
        // Missing file.
        let d = decide_receipt(Path::new("/nonexistent/physis-receipt.jsonl"));
        assert_eq!(d.action, LoopAction::ReRunCensus);
        assert_eq!(d.action.as_str(), "re-run-census");
        assert!((d.confidence - 0.0).abs() < f32::EPSILON);

        // Empty file.
        let empty = TempReceipt::new("empty.jsonl", "");
        let d = decide_receipt(&empty.path);
        assert_eq!(d.action, LoopAction::ReRunCensus);
        assert!((d.confidence - 0.0).abs() < f32::EPSILON);

        // Verdict rows but no end-of-run summary row: a census killed
        // mid-run must not read as a green one.
        let partial = TempReceipt::new("partial.jsonl", &receipt(&[row("a", "PASS")], false));
        let d = decide_receipt(&partial.path);
        assert_eq!(d.action, LoopAction::ReRunCensus);
        assert!((d.confidence - 0.0).abs() < f32::EPSILON);
        assert!(
            d.reason.contains("summary"),
            "reason must say why: {}",
            d.reason
        );
    }

    #[test]
    fn unknown_verdict_invalidates_the_receipt() {
        let content = receipt(&[row("a", "PASS"), row("b", "SKIP")], true);
        let t = parse_receipt(&content);
        assert_eq!(t.pass, 1);
        assert_eq!(t.cards_ran(), 1);
        assert!(!t.has_summary);
        assert!(t.failing_cards.is_empty());
        assert!(t.validation_error.is_some());
        assert_eq!(decide(&t, "x").action, LoopAction::ReRunCensus);
    }

    #[test]
    fn corrupt_duplicate_partial_and_unattributed_evidence_cannot_close_or_repair() {
        let valid = receipt(&[row("a", "PASS"), row("b", "PASS")], true);
        let header = valid.lines().next().unwrap();
        let cases = [
            valid.replace(&row("b", "PASS"), "not JSON"),
            format!("{valid}\nnot JSON"),
            valid.replace("\"checked\":2", "\"checked\":9"),
            valid.replace(&row("b", "PASS"), &row("a", "PASS")),
            valid.replace(&row("b", "PASS"), ""),
            format!("{valid}\n{}", valid.lines().last().unwrap()),
            format!("{header}\n{{\"card\":\"a\",\"verdict\":\"FAIL\",\"verdict\":\"PASS\"}}\n"),
            receipt(
                &[
                    serde_json::json!({"card":"a","verdict":"FAIL","why":"UNATTRIBUTED fixture"})
                        .to_string(),
                ],
                true,
            ),
            receipt(&[row("a", "PASS")], true)
                .replace("\"source_clean\":true", "\"source_clean\":false"),
            "{\"summary\":{\"checked\":0,\"pass\":0,\"fail\":0,\"unverifiable\":0}}".into(),
            "x".repeat(MAX_RECEIPT_BYTES + 1),
        ];
        for content in cases {
            let tally = parse_receipt(&content);
            assert!(
                tally.validation_error.is_some(),
                "accepted bad receipt: {content}"
            );
            assert_eq!(decide(&tally, "bad").action, LoopAction::ReRunCensus);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_receipt_is_not_read_as_authority() {
        let original = TempReceipt::new("original.jsonl", &receipt(&[row("a", "PASS")], true));
        let link = original.path.with_extension("link");
        std::os::unix::fs::symlink(&original.path, &link).unwrap();
        assert_eq!(decide_receipt(&link).action, LoopAction::ReRunCensus);
        fs::remove_file(link).unwrap();
    }

    #[test]
    fn unvalidated_mixed_evidence_stays_advisory() {
        let both = parse_receipt(&receipt(
            &[row("a", "FAIL"), row("b", "UNVERIFIABLE")],
            true,
        ));
        assert_eq!(decide(&both, "x").action, LoopAction::ProposeHypothesis);
        // A receipt with no cards ran is re-run-census even with a
        // summary row (nothing was checked).
        let none = parse_receipt(&receipt(&[], true));
        assert_eq!(decide(&none, "x").action, LoopAction::ReRunCensus);
    }

    #[test]
    fn plausible_identity_and_card_set_cannot_grant_authority() {
        let valid = receipt(&[row("anything", "PASS")], true);
        for content in [
            valid.replace("/repo", "/wrong-root"),
            valid.replace(&"a".repeat(40), &"d".repeat(40)),
            valid.replace(&"b".repeat(64), &"e".repeat(64)),
            valid.replace(&"c".repeat(64), &"f".repeat(64)),
            valid.replace("static+surface", "static+surface+gate/all"),
        ] {
            let decision = decide(&parse_receipt(&content), "recorded");
            assert_eq!(decision.action, LoopAction::ProposeHypothesis);
            assert_eq!(decision.confidence, 0.0);
            assert_eq!(decision.pass, 1);
        }
    }

    #[test]
    fn newest_receipt_picks_the_latest_jsonl() {
        let dir =
            std::env::temp_dir().join(format!("physis-loop-decide-newest-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let older = dir.join("20261001T000000Z.jsonl");
        let newer = dir.join("20261008T000000Z.jsonl");
        fs::write(&older, "old\n").expect("write older");
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&newer, "new\n").expect("write newer");
        let got = newest_receipt(&dir).expect("newest receipt");
        assert_eq!(got, newer);
        // An empty directory has no newest receipt.
        let none = dir.join("none");
        fs::create_dir_all(&none).expect("empty dir");
        assert!(newest_receipt(&none).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
